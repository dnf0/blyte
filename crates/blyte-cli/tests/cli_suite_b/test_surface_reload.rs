use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blyte_cli::cli::{Cli, Command as CliCommand, RebuildArgs};
use blyte_cli::reload::{
    find_blyte_workspace_root, run_rebuild_with, CommandOutcome, CommandRunner,
    SystemCommandRunner, REBUILD_CARGO_ARGS,
};
use blyte_cli::surface_registry::{write_entry, RegistryEntry, SurfaceState};
use blyte_cli::surface_version::{BinaryFingerprint, SurfaceRuntimeInfo};
use clap::Parser;

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedCall {
    interactive: bool,
    program: String,
    args: Vec<String>,
    cwd: PathBuf,
}

struct MockRunner {
    install_exit_code: i32,
    version_stdout: String,
    calls: Mutex<Vec<RecordedCall>>,
}

impl MockRunner {
    fn succeeding(version: &str) -> Self {
        Self {
            install_exit_code: 0,
            version_stdout: version.to_string(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn failing(exit_code: i32) -> Self {
        Self {
            install_exit_code: exit_code,
            version_stdout: String::new(),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl CommandRunner for MockRunner {
    fn run_interactive(&self, program: &str, args: &[&str], cwd: &Path) -> Result<i32, String> {
        self.calls.lock().unwrap().push(RecordedCall {
            interactive: true,
            program: program.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_path_buf(),
        });
        Ok(self.install_exit_code)
    }

    fn run_capture(
        &self,
        program: &str,
        args: &[&str],
        cwd: &Path,
    ) -> Result<CommandOutcome, String> {
        self.calls.lock().unwrap().push(RecordedCall {
            interactive: false,
            program: program.to_string(),
            args: args.iter().map(|s| s.to_string()).collect(),
            cwd: cwd.to_path_buf(),
        });
        Ok(CommandOutcome {
            success: true,
            exit_code: Some(0),
            stdout: self.version_stdout.clone(),
            stderr: String::new(),
        })
    }
}

fn create_mock_blyte_checkout(root: &Path) {
    let cli_dir = root.join("crates/blyte-cli");
    std::fs::create_dir_all(&cli_dir).unwrap();
    std::fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/blyte-cli\"]\n",
    )
    .unwrap();
    std::fs::write(
        cli_dir.join("Cargo.toml"),
        "[package]\nname = \"blyte\"\nversion = \"0.104.0\"\n",
    )
    .unwrap();
}

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

struct MockSurfaceServer {
    port: u16,
    reload_count: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockSurfaceServer {
    fn start(surface_id: &str, token: &str, initial_boot: &str, next_boot: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();

        let reload_count = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let reload_count_clone = Arc::clone(&reload_count);
        let stop_clone = Arc::clone(&stop);
        let surface_id = surface_id.to_string();
        let token = token.to_string();
        let initial_boot = initial_boot.to_string();
        let next_boot = next_boot.to_string();

        let handle = thread::spawn(move || {
            while !stop_clone.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let first_line = req.lines().next().unwrap_or("");
                        let has_token = req
                            .lines()
                            .any(|l| l.eq_ignore_ascii_case(&format!("x-blyte-token: {token}")));

                        let (status, body) = if first_line.starts_with("GET /api/health ") {
                            (
                                "200 OK",
                                format!("{{\"ok\":true,\"surface_id\":\"{surface_id}\"}}"),
                            )
                        } else if first_line.starts_with("POST /api/reload ") {
                            if has_token {
                                reload_count_clone.fetch_add(1, Ordering::SeqCst);
                                ("200 OK", "{\"reloading\":true}".to_string())
                            } else {
                                (
                                    "401 Unauthorized",
                                    "{\"error\":\"unauthorized\"}".to_string(),
                                )
                            }
                        } else if first_line.starts_with("GET /api/session ") {
                            if has_token {
                                let boot = if reload_count_clone.load(Ordering::SeqCst) > 0 {
                                    &next_boot
                                } else {
                                    &initial_boot
                                };
                                (
                                    "200 OK",
                                    format!(
                                        "{{\"boot_id\":\"{boot}\",\"version\":\"0.104.0 (rebuilt)\"}}"
                                    ),
                                )
                            } else {
                                (
                                    "401 Unauthorized",
                                    "{\"error\":\"unauthorized\"}".to_string(),
                                )
                            }
                        } else {
                            ("404 Not Found", "{\"error\":\"not found\"}".to_string())
                        };

                        let resp = format!(
                            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                            body.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.flush();
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            port,
            reload_count,
            stop,
            handle: Some(handle),
        }
    }

    fn reload_count(&self) -> usize {
        self.reload_count.load(Ordering::SeqCst)
    }
}

impl Drop for MockSurfaceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct MockSurfaceRegistration<'a> {
    xdg_state: &'a Path,
    id: &'a str,
    name: &'a str,
    repo_root: &'a Path,
    port: u16,
    token: &'a str,
    boot_id: &'a str,
    binary_path: &'a Path,
    stale: bool,
}

fn register_mock_surface(spec: MockSurfaceRegistration<'_>) {
    let blyte_state = spec.xdg_state.join("blyte");
    let registry_dir = blyte_state.join("surfaces");
    let token_dir = blyte_state.join("surface");
    std::fs::create_dir_all(&token_dir).unwrap();
    std::fs::write(
        token_dir.join(format!("{}.token", spec.id)),
        format!("{}\n", spec.token),
    )
    .unwrap();

    let mut fingerprint = BinaryFingerprint::from_path(spec.binary_path).unwrap();
    if spec.stale {
        fingerprint.size = fingerprint.size.saturating_add(123);
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let entry = RegistryEntry {
        id: spec.id.to_string(),
        name: spec.name.to_string(),
        root: spec.repo_root.to_path_buf(),
        branch: Some("main".to_string()),
        pid: std::process::id(),
        port: spec.port,
        started_at: now,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: SurfaceRuntimeInfo {
            version: "0.104.0 (old)".to_string(),
            binary_fingerprint: fingerprint,
            boot_id: spec.boot_id.to_string(),
        },
    };
    write_entry(&registry_dir, &entry).unwrap();
}

#[test]
fn cli_parses_rebuild_with_and_without_reload() {
    let plain = Cli::try_parse_from(["blyte", "rebuild"]).expect("should parse rebuild");
    assert_eq!(
        plain.command,
        Some(CliCommand::Rebuild(RebuildArgs { reload: false }))
    );

    let with_reload = Cli::try_parse_from(["blyte", "rebuild", "--reload"])
        .expect("should parse rebuild --reload");
    assert_eq!(
        with_reload.command,
        Some(CliCommand::Rebuild(RebuildArgs { reload: true }))
    );
}

#[test]
fn rebuild_fails_cleanly_outside_a_blyte_checkout() {
    let tmp = tempfile::tempdir().unwrap();
    let other_repo = tmp.path().join("other-rust-repo");
    std::fs::create_dir_all(other_repo.join("crates/blyte-cli")).unwrap();
    std::fs::write(
        other_repo.join("Cargo.toml"),
        "[workspace]\nmembers = [\"crates/blyte-cli\"]\n",
    )
    .unwrap();
    std::fs::write(
        other_repo.join("crates/blyte-cli/Cargo.toml"),
        "[package]\nname = \"not-blyte\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();

    assert!(find_blyte_workspace_root(tmp.path()).is_err());
    assert!(find_blyte_workspace_root(&other_repo).is_err());

    let runner = MockRunner::succeeding("blyte 0.104.0\n");
    let mut reloaded = false;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_rebuild_with(
        &other_repo,
        true,
        &runner,
        |_, _, _| {
            reloaded = true;
            0
        },
        &mut out,
        &mut err,
    );

    assert_eq!(code, 1);
    assert!(!reloaded, "must not reload outside a blyte checkout");
    assert!(
        runner.calls().is_empty(),
        "must not invoke cargo outside a blyte checkout"
    );
    let stderr = String::from_utf8_lossy(&err);
    assert!(
        stderr.contains("not inside a blyte Cargo workspace"),
        "expected clear error message, got: {stderr}"
    );

    let bin_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("rebuild")
        .current_dir(tmp.path())
        .output()
        .expect("run blyte rebuild");
    assert!(!bin_out.status.success());
    let bin_err = String::from_utf8_lossy(&bin_out.stderr);
    assert!(
        bin_err.contains("not inside a blyte Cargo workspace"),
        "expected clear CLI error message, got: {bin_err}"
    );
}

#[test]
fn rebuild_runs_cargo_install_in_mock_checkout_and_prints_version() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("blyte-checkout");
    create_mock_blyte_checkout(&repo);
    let nested = repo.join("crates/blyte-cli");

    let runner = MockRunner::succeeding("blyte 0.104.0 (abc1234)\n");
    let mut reloaded = false;
    let mut out = Vec::new();
    let mut err = Vec::new();

    let code = run_rebuild_with(
        &nested,
        false,
        &runner,
        |_, _, _| {
            reloaded = true;
            0
        },
        &mut out,
        &mut err,
    );

    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));
    assert!(!reloaded, "rebuild without --reload must not reload");

    let calls = runner.calls();
    assert_eq!(calls.len(), 2);
    assert!(calls[0].interactive);
    assert_eq!(calls[0].program, "cargo");
    assert_eq!(
        calls[0].args,
        REBUILD_CARGO_ARGS
            .iter()
            .map(|s| s.to_string())
            .collect::<Vec<_>>()
    );
    assert_eq!(calls[0].cwd, repo.canonicalize().unwrap());

    assert!(!calls[1].interactive);
    assert_eq!(calls[1].args, vec!["--version"]);

    let stdout = String::from_utf8_lossy(&out);
    assert!(
        stdout.contains("blyte 0.104.0 (abc1234)"),
        "expected installed version in stdout, got: {stdout}"
    );
}

#[test]
fn rebuild_with_reload_invokes_reloader_only_when_install_succeeds() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("blyte-checkout");
    create_mock_blyte_checkout(&repo);

    let ok_runner = MockRunner::succeeding("blyte 0.104.0 (newbuild)\n");
    let mut ok_reloaded_root: Option<PathBuf> = None;
    let mut out = Vec::new();
    let mut err = Vec::new();
    let ok_code = run_rebuild_with(
        &repo,
        true,
        &ok_runner,
        |root, out, _err| {
            ok_reloaded_root = Some(root.to_path_buf());
            let _ = writeln!(out, "blyte: reloaded surface mock");
            0
        },
        &mut out,
        &mut err,
    );
    assert_eq!(ok_code, 0);
    assert_eq!(ok_reloaded_root, Some(repo.canonicalize().unwrap()));
    let stdout = String::from_utf8_lossy(&out);
    assert!(stdout.contains("blyte 0.104.0 (newbuild)"));
    assert!(stdout.contains("reloaded surface mock"));

    let fail_runner = MockRunner::failing(101);
    let mut fail_reloaded = false;
    let mut fail_out = Vec::new();
    let mut fail_err = Vec::new();
    let fail_code = run_rebuild_with(
        &repo,
        true,
        &fail_runner,
        |_, _, _| {
            fail_reloaded = true;
            0
        },
        &mut fail_out,
        &mut fail_err,
    );
    assert_eq!(fail_code, 101);
    assert!(!fail_reloaded, "must not reload when cargo install fails");
    assert_eq!(fail_runner.calls().len(), 1);
    let fail_stderr = String::from_utf8_lossy(&fail_err);
    assert!(
        fail_stderr.contains("exit code 101"),
        "expected install failure in stderr, got: {fail_stderr}"
    );
}

#[test]
fn rebuild_cli_end_to_end_reloads_only_stale_surfaces_and_skips_on_install_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("blyte-repo");
    create_mock_blyte_checkout(&repo);
    let canonical_repo = repo.canonicalize().unwrap();

    let fake_bin = tmp.path().join("fake-bin");
    let install_root = tmp.path().join("cargo-install-root");
    let install_bin = install_root.join("bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    std::fs::create_dir_all(&install_bin).unwrap();

    let installed_blyte = install_bin.join("blyte");
    write_executable(
        &installed_blyte,
        "#!/bin/sh\nprintf 'blyte 0.104.0 (rebuilt)\\n'\n",
    );

    let cargo_args_log = tmp.path().join("cargo-args.log");
    let fake_cargo = fake_bin.join("cargo");
    write_executable(
        &fake_cargo,
        &format!(
            "#!/bin/sh\n\
             printf '%s\\n' \"$PWD\" > '{log}'\n\
             printf '%s\\n' \"$@\" >> '{log}'\n\
             if [ \"$FAKE_CARGO_FAIL\" = \"1\" ]; then\n\
               printf 'simulated compile error\\n' >&2\n\
               exit 1\n\
             fi\n\
             exit 0\n",
            log = cargo_args_log.display()
        ),
    );

    let xdg_state = tmp.path().join("xdg-state");
    let stale_surface = MockSurfaceServer::start(
        "s0000000000000001",
        "tok-stale-1",
        "boot-old-1",
        "boot-new-1",
    );
    let fresh_surface = MockSurfaceServer::start(
        "s0000000000000002",
        "tok-fresh-2",
        "boot-old-2",
        "boot-new-2",
    );

    register_mock_surface(MockSurfaceRegistration {
        xdg_state: &xdg_state,
        id: "s0000000000000001",
        name: "stale-app",
        repo_root: &canonical_repo,
        port: stale_surface.port,
        token: "tok-stale-1",
        boot_id: "boot-old-1",
        binary_path: &installed_blyte,
        stale: true,
    });
    register_mock_surface(MockSurfaceRegistration {
        xdg_state: &xdg_state,
        id: "s0000000000000002",
        name: "fresh-app",
        repo_root: &canonical_repo,
        port: fresh_surface.port,
        token: "tok-fresh-2",
        boot_id: "boot-old-2",
        binary_path: &installed_blyte,
        stale: false,
    });

    let path_env = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    let fail_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["rebuild", "--reload"])
        .current_dir(&repo)
        .env("PATH", &path_env)
        .env("CARGO_INSTALL_ROOT", &install_root)
        .env("XDG_STATE_HOME", &xdg_state)
        .env_remove("BLYTE_STATE_DIR")
        .env("FAKE_CARGO_FAIL", "1")
        .output()
        .expect("run failing blyte rebuild --reload");

    assert!(!fail_out.status.success());
    assert_eq!(
        stale_surface.reload_count(),
        0,
        "stale surface must not reload when cargo install fails"
    );
    assert_eq!(fresh_surface.reload_count(), 0);

    let ok_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["rebuild", "--reload"])
        .current_dir(&repo)
        .env("PATH", &path_env)
        .env("CARGO_INSTALL_ROOT", &install_root)
        .env("XDG_STATE_HOME", &xdg_state)
        .env_remove("BLYTE_STATE_DIR")
        .env_remove("FAKE_CARGO_FAIL")
        .output()
        .expect("run blyte rebuild --reload");

    let stdout = String::from_utf8_lossy(&ok_out.stdout);
    let stderr = String::from_utf8_lossy(&ok_out.stderr);
    assert!(
        ok_out.status.success(),
        "blyte rebuild --reload failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("blyte 0.104.0 (rebuilt)"),
        "expected installed version in stdout: {stdout}"
    );
    assert!(
        stdout.contains("reloaded surface stale-app"),
        "expected reloaded stale surface in stdout: {stdout}"
    );
    assert_eq!(
        stale_surface.reload_count(),
        1,
        "stale surface should have been reloaded once"
    );
    assert_eq!(
        fresh_surface.reload_count(),
        0,
        "up-to-date surface should not have been reloaded"
    );

    let cargo_log = std::fs::read_to_string(&cargo_args_log).unwrap();
    let lines: Vec<&str> = cargo_log.lines().collect();
    assert_eq!(lines[0], canonical_repo.to_string_lossy());
    assert_eq!(
        &lines[1..],
        &[
            "install",
            "--path",
            "crates/blyte-cli",
            "--locked",
            "--force"
        ]
    );
}

#[test]
fn find_blyte_workspace_root_fails_when_start_path_cannot_be_canonicalized() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("blyte-checkout");
    create_mock_blyte_checkout(&repo);
    let missing = repo.join("does-not-exist");

    let err = find_blyte_workspace_root(&missing)
        .expect_err("nonexistent path must fail canonicalization instead of falling back");
    assert!(
        err.contains("failed to resolve workspace path"),
        "expected canonicalization failure message, got: {err}"
    );
    assert!(
        err.contains(&missing.display().to_string()),
        "expected missing path in error message, got: {err}"
    );

    let runner = MockRunner::succeeding("blyte 0.104.0\n");
    let mut reloaded = false;
    let mut out = Vec::new();
    let mut err_buf = Vec::new();
    let code = run_rebuild_with(
        &missing,
        true,
        &runner,
        |_, _, _| {
            reloaded = true;
            0
        },
        &mut out,
        &mut err_buf,
    );
    assert_eq!(code, 1);
    assert!(
        !reloaded,
        "must not reload when start path cannot be resolved"
    );
    assert!(
        runner.calls().is_empty(),
        "must not invoke cargo when start path cannot be resolved"
    );
    let stderr = String::from_utf8_lossy(&err_buf);
    assert!(
        stderr.contains("failed to resolve workspace path") && stderr.contains("does-not-exist"),
        "expected path resolution error in stderr, got: {stderr}"
    );
}

#[cfg(unix)]
#[test]
fn system_command_runner_reports_signal_termination() {
    let tmp = tempfile::tempdir().unwrap();
    let runner = SystemCommandRunner;
    let err = runner
        .run_interactive("sh", &["-c", "kill -TERM $$"], tmp.path())
        .expect_err("signal-terminated child must return Err instead of exit code 1");
    assert!(
        err.contains("terminated by signal 15"),
        "expected signal termination details in error, got: {err}"
    );
    assert!(
        err.contains("sh -c kill -TERM $$"),
        "expected command name in error, got: {err}"
    );

    let repo = tmp.path().join("blyte-repo");
    create_mock_blyte_checkout(&repo);
    let fake_bin = tmp.path().join("fake-bin");
    std::fs::create_dir_all(&fake_bin).unwrap();
    write_executable(&fake_bin.join("cargo"), "#!/bin/sh\nkill -TERM $$\n");

    let path_env = format!(
        "{}:{}",
        fake_bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("rebuild")
        .current_dir(&repo)
        .env("PATH", &path_env)
        .output()
        .expect("run blyte rebuild with signaled cargo");
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("terminated by signal 15"),
        "expected signal termination in rebuild stderr, got: {stderr}"
    );
}
