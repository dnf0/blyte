use std::io::{BufRead, BufReader, Cursor, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::AtomicBool;
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_cli::cli::SurfaceArgs;
use blyte_cli::http::Request;
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::{
    build_reload_args, generate_token, route, OpenCodes, Surface, TOKEN_HEADER,
};
use blyte_cli::session::{EntryBody, PromptRunner, Session};
use blyte_cli::surface_registry::{live_entries, RegistryEntry, SurfaceState};
use blyte_cli::surface_start::surface_log_path_for_id;
use blyte_cli::surface_version::{BinaryFingerprint, SurfaceRuntimeInfo};
use blyte_cli::surfaces_cmd::{
    load_picker_candidates, pick_launch_action, should_run_picker, LaunchAction, StoppedSurface,
};

struct BlockingRunner {
    started: mpsc::Sender<()>,
    release: Arc<Mutex<Option<mpsc::Receiver<()>>>>,
}

impl PromptRunner for BlockingRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let _ = self.started.send(());
        if let Some(rx) = self.release.lock().unwrap().take() {
            let _ = rx.recv_timeout(Duration::from_secs(10));
        }
        Ok(())
    }
}

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let run = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    run(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    run(&["add", "README.md"]);
    run(&["commit", "-q", "-m", "init"]);
}

fn parse_surface_stdout(stdout: &str) -> (String, u16, String, PathBuf) {
    let url_line = stdout
        .lines()
        .find(|line| line.starts_with("blyte: surface "))
        .unwrap_or_else(|| panic!("missing surface URL line in stdout:\n{stdout}"));
    let rest = url_line.strip_prefix("blyte: surface ").unwrap();
    let (name, url) = rest.split_once(" at ").unwrap();
    let after_host = url.strip_prefix("http://127.0.0.1:").unwrap();
    let (port_str, token) = after_host.split_once("/#token=").unwrap();
    let port: u16 = port_str.parse().unwrap();

    let log_line = stdout
        .lines()
        .find(|line| line.starts_with("blyte: log at "))
        .unwrap_or_else(|| panic!("missing log line in stdout:\n{stdout}"));
    let log_path = PathBuf::from(log_line.strip_prefix("blyte: log at ").unwrap().trim());
    (name.to_string(), port, token.to_string(), log_path)
}

fn http_json(
    method: &str,
    port: u16,
    path: &str,
    token: Option<&str>,
    body: &str,
) -> Result<(u16, serde_json::Value), String> {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).map_err(|e| format!("connect: {e}"))?;
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut req = format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    if let Some(tok) = token {
        req.push_str(&format!("{TOKEN_HEADER}: {tok}\r\n"));
    }
    if !body.is_empty() {
        req.push_str("Content-Type: application/json\r\n");
        req.push_str(&format!("Content-Length: {}\r\n", body.len()));
    }
    req.push_str("Connection: close\r\n\r\n");
    req.push_str(body);
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write: {e}"))?;
    let mut raw = String::new();
    stream
        .read_to_string(&mut raw)
        .map_err(|e| format!("read: {e}"))?;
    let (head, resp_body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed response: {raw}"))?;
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("bad status line: {head}"))?;
    let json = serde_json::from_str(resp_body).unwrap_or(serde_json::Value::Null);
    Ok((status, json))
}

fn blyte_cmd_xdg(cwd: &Path, home: &Path, xdg_state: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    cmd.current_dir(cwd)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("XDG_STATE_HOME", xdg_state)
        .env_remove("BLYTE_STATE_DIR")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::null());
    cmd
}

struct StopAllGuard {
    cwd: PathBuf,
    home: PathBuf,
    xdg_state: PathBuf,
}

impl Drop for StopAllGuard {
    fn drop(&mut self) {
        let _ = blyte_cmd_xdg(&self.cwd, &self.home, &self.xdg_state)
            .args(["stop", "--all", "--force"])
            .output();
    }
}

fn sample_entry(id: &str, name: &str, port: u16) -> RegistryEntry {
    RegistryEntry {
        id: id.to_string(),
        name: name.to_string(),
        root: PathBuf::from("/tmp/demo"),
        branch: Some("main".to_string()),
        pid: 4242,
        port,
        started_at: 1000,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: SurfaceRuntimeInfo {
            version: "0.83.1".to_string(),
            binary_fingerprint: BinaryFingerprint {
                path: PathBuf::from("/usr/local/bin/blyte"),
                size: 100,
                modified_secs: 1,
                modified_nanos: 0,
                inode: Some(1),
            },
            boot_id: "b000000000000001".to_string(),
        },
    }
}

#[test]
fn detached_startup_exits_prints_url_and_xdg_log_and_keeps_server_alive() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("detach-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let _guard = StopAllGuard {
        cwd: repo.clone(),
        home: home.clone(),
        xdg_state: xdg_state.clone(),
    };

    let out = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("--no-open")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "expected detached launch to exit 0\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );

    let (name, port, token, log_path) = parse_surface_stdout(&stdout);
    assert_eq!(name, "detach-repo");

    let (status, health) = http_json("GET", port, "/api/health", None, "").unwrap();
    assert_eq!(status, 200);
    let surface_id = health["surface_id"].as_str().unwrap().to_string();
    assert!(!surface_id.is_empty());

    let expected_log = surface_log_path_for_id(&xdg_state.join("blyte"), &surface_id);
    assert_eq!(log_path, expected_log);
    assert!(
        log_path.is_file(),
        "expected log file at {}",
        log_path.display()
    );
    let log_text = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        log_text.contains(&format!(
            "blyte: surface {name} at http://127.0.0.1:{port}/"
        )),
        "expected startup line in log:\n{log_text}"
    );

    let (session_status, session) =
        http_json("GET", port, "/api/session", Some(&token), "").unwrap();
    assert_eq!(session_status, 200);
    assert_eq!(session["surface_name"], name);

    let stop_out = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("stop")
        .output()
        .unwrap();
    assert!(
        stop_out.status.success(),
        "expected blyte stop to succeed:\n{}",
        String::from_utf8_lossy(&stop_out.stderr)
    );
    let reg_dir = xdg_state.join("blyte").join("surfaces");
    assert!(live_entries(&reg_dir).unwrap().entries.is_empty());
}

#[test]
fn detached_startup_propagates_child_failure_and_exits_nonzero() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("fail-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let out = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["--no-open", "--resume", "does-not-exist"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("exited before starting"),
        "expected child failure detail on stderr:\n{stderr}"
    );
}

#[test]
fn foreground_flag_keeps_surface_attached_until_stopped() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("fg-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let mut child = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["--foreground", "--no-open", "--port", "0"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let (port, token) = loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "foreground surface exited before printing URL");
        if let Some(rest) = line.trim().strip_prefix("blyte: surface ") {
            let (_, url) = rest.split_once(" at ").unwrap();
            let after_host = url.strip_prefix("http://127.0.0.1:").unwrap();
            let (port_str, tok) = after_host.split_once("/#token=").unwrap();
            break (port_str.parse::<u16>().unwrap(), tok.to_string());
        }
    };

    assert!(
        child.try_wait().unwrap().is_none(),
        "foreground process must stay attached"
    );

    let (status, _) = http_json("POST", port, "/api/stop", None, "{}").unwrap();
    assert_eq!(status, 403);

    let (status, _) = http_json("POST", port, "/api/stop", Some("wrong-token"), "{}").unwrap();
    assert_eq!(status, 403);

    let (status, body) = http_json("POST", port, "/api/stop", Some(&token), "{}").unwrap();
    assert_eq!(status, 202);
    assert_eq!(body["stopping"], true);

    let deadline = Instant::now() + Duration::from_secs(10);
    let exit_status = loop {
        if let Some(status) = child.try_wait().unwrap() {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "foreground surface did not exit after POST /api/stop"
        );
        std::thread::sleep(Duration::from_millis(25));
    };
    assert!(exit_status.success());
}

#[test]
fn post_api_stop_refuses_active_turn_with_409_and_accepts_force() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("busy-repo");
    init_repo(&repo);
    let fake_bin = tmp.path().join("blyte-bin");
    std::fs::write(&fake_bin, b"#!/bin/sh\n").unwrap();

    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let runner = BlockingRunner {
        started: started_tx,
        release: Arc::new(Mutex::new(Some(release_rx))),
    };

    let runtime = SurfaceRuntimeInfo::from_binary("0.83.1", &fake_bin, "boot-stop-1").unwrap();
    let session = Session::start(Box::new(runner), "m1".to_string());
    let mcp = Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo));
    let surface = Surface {
        surface_id: "s00000000000000d1".to_string(),
        surface_name: "stop-test".to_string(),
        root: repo,
        repo: "stop-test".to_string(),
        session,
        session_id: "sess-stop-test".to_string(),
        started_at: 1_700_000_000,
        runtime,
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };

    let _ = surface.session.submit("do work", Vec::new()).unwrap();
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("blocking turn did not start");

    let unauth = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/stop".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
        },
        100,
    );
    assert_eq!(unauth.status, 403);

    let get_resp = route(
        &surface,
        &Request {
            method: "GET".to_string(),
            path: "/api/stop".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: Vec::new(),
        },
        100,
    );
    assert_eq!(get_resp.status, 405);

    let busy_resp = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/stop".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: b"{}".to_vec(),
        },
        100,
    );
    assert_eq!(busy_resp.status, 409);

    let force_resp = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/stop".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: br#"{"force":true}"#.to_vec(),
        },
        100,
    );
    assert_eq!(force_resp.status, 202);
    let force_json: serde_json::Value = serde_json::from_slice(&force_resp.body).unwrap();
    assert_eq!(force_json["stopping"], true);

    let _ = release_tx.send(());
}

#[test]
fn blyte_stop_cli_current_folder_named_all_and_unknown_error() {
    let tmp = tempfile::tempdir().unwrap();
    let repo_a = tmp.path().join("alpha-repo");
    let repo_b = tmp.path().join("beta-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo_a);
    init_repo(&repo_b);

    let _guard = StopAllGuard {
        cwd: repo_a.clone(),
        home: home.clone(),
        xdg_state: xdg_state.clone(),
    };
    let reg_dir = xdg_state.join("blyte").join("surfaces");

    let start_a = blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .args(["--no-open", "--name", "alpha-one"])
        .output()
        .unwrap();
    assert!(start_a.status.success());

    let start_b = blyte_cmd_xdg(&repo_b, &home, &xdg_state)
        .args(["--no-open", "--name", "beta-two"])
        .output()
        .unwrap();
    assert!(start_b.status.success());
    assert_eq!(live_entries(&reg_dir).unwrap().entries.len(), 2);

    let unknown = blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .args(["stop", "no-such-surface"])
        .output()
        .unwrap();
    assert!(!unknown.status.success());
    assert!(String::from_utf8_lossy(&unknown.stderr).contains("no running surface named"));

    let stop_cwd = blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .arg("stop")
        .output()
        .unwrap();
    assert!(
        stop_cwd.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&stop_cwd.stderr)
    );
    assert!(String::from_utf8_lossy(&stop_cwd.stdout).contains("stopped surface alpha-one"));
    let remaining = live_entries(&reg_dir).unwrap().entries;
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].name, "beta-two");

    let stop_named = blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .args(["stop", "beta-two"])
        .output()
        .unwrap();
    assert!(stop_named.status.success());
    assert!(String::from_utf8_lossy(&stop_named.stdout).contains("stopped surface beta-two"));
    assert!(live_entries(&reg_dir).unwrap().entries.is_empty());

    assert!(blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .args(["--no-open", "--name", "alpha-three"])
        .output()
        .unwrap()
        .status
        .success());
    assert!(blyte_cmd_xdg(&repo_b, &home, &xdg_state)
        .args(["--no-open", "--name", "beta-four"])
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(live_entries(&reg_dir).unwrap().entries.len(), 2);

    let stop_all = blyte_cmd_xdg(&repo_a, &home, &xdg_state)
        .args(["stop", "--all"])
        .output()
        .unwrap();
    assert!(stop_all.status.success());
    let stop_all_out = String::from_utf8_lossy(&stop_all.stdout);
    assert!(stop_all_out.contains("alpha-three"));
    assert!(stop_all_out.contains("beta-four"));
    assert!(live_entries(&reg_dir).unwrap().entries.is_empty());
}

#[cfg(unix)]
#[test]
fn detached_surface_live_reload_reexecs_with_foreground() {
    let args = SurfaceArgs::default();
    let cfg = ReplConfig::default();
    let reload_args = build_reload_args("s0000000000000001", 18123, &args, &cfg, &[], "m1", false);
    assert!(reload_args.iter().any(|a| a == "--foreground"));

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("reload-detached");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let _guard = StopAllGuard {
        cwd: repo.clone(),
        home: home.clone(),
        xdg_state: xdg_state.clone(),
    };

    let out = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("--no-open")
        .output()
        .unwrap();
    assert!(out.status.success());
    let (_, port, token, _) = parse_surface_stdout(&String::from_utf8_lossy(&out.stdout));

    let (st1, s1) = http_json("GET", port, "/api/session", Some(&token), "").unwrap();
    assert_eq!(st1, 200);
    let boot1 = s1["boot_id"].as_str().unwrap().to_string();
    let (_, h1) = http_json("GET", port, "/api/health", None, "").unwrap();
    let id1 = h1["surface_id"].as_str().unwrap().to_string();

    let reload_out = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("reload")
        .output()
        .unwrap();
    assert!(
        reload_out.status.success(),
        "stderr:\n{}",
        String::from_utf8_lossy(&reload_out.stderr)
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    let boot2 = loop {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for detached surface reload"
        );
        if let Ok((200, val)) = http_json("GET", port, "/api/session", Some(&token), "") {
            if let Some(b) = val["boot_id"].as_str() {
                if !b.is_empty() && b != boot1 {
                    break b.to_string();
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    let (_, h2) = http_json("GET", port, "/api/health", None, "").unwrap();
    let id2 = h2["surface_id"].as_str().unwrap().to_string();

    assert_ne!(boot1, boot2);
    assert_eq!(id1, id2);
}

#[test]
fn picker_should_run_respects_tty_and_flags() {
    assert!(should_run_picker(true, None, false, false));
    assert!(!should_run_picker(false, None, false, false));
    assert!(!should_run_picker(true, Some("demo"), false, false));
    assert!(!should_run_picker(true, None, true, false));
    assert!(!should_run_picker(true, None, false, true));
}

#[test]
fn picker_with_running_surface_defaults_to_open_and_supports_new_and_stop() {
    let e1 = sample_entry("s0000000000000001", "alpha", 18001);
    let e2 = sample_entry("s0000000000000002", "beta", 18002);

    let mut out = Vec::new();
    let act = pick_launch_action(
        std::slice::from_ref(&e1),
        &[],
        &mut Cursor::new("\n"),
        &mut out,
    )
    .unwrap();
    assert_eq!(act, LaunchAction::OpenRunning(e1.clone()));
    let prompt_text = String::from_utf8(out).unwrap();
    assert!(prompt_text.contains("already running"));

    let mut out = Vec::new();
    let act = pick_launch_action(
        std::slice::from_ref(&e1),
        &[],
        &mut Cursor::new("n\n"),
        &mut out,
    )
    .unwrap();
    assert_eq!(act, LaunchAction::StartNew);

    let mut out = Vec::new();
    let act = pick_launch_action(
        std::slice::from_ref(&e1),
        &[],
        &mut Cursor::new("s\n"),
        &mut out,
    )
    .unwrap();
    assert_eq!(act, LaunchAction::StopRunning(e1.clone()));

    let mut out = Vec::new();
    let act = pick_launch_action(
        std::slice::from_ref(&e1),
        &[],
        &mut Cursor::new("q\n"),
        &mut out,
    )
    .unwrap();
    assert_eq!(act, LaunchAction::Cancel);

    let both = vec![e1.clone(), e2.clone()];
    let mut out = Vec::new();
    let act = pick_launch_action(&both, &[], &mut Cursor::new("2\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::OpenRunning(e2.clone()));

    let mut out = Vec::new();
    let act = pick_launch_action(&both, &[], &mut Cursor::new("s 2\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::StopRunning(e2));
}

#[test]
fn picker_with_stopped_surfaces_offers_resume_or_fresh() {
    let stopped = vec![
        StoppedSurface {
            id: "s0000000000000010".to_string(),
            name: "recent-one".to_string(),
            last_used: 2000,
            last_message: Some("fix tests".to_string()),
        },
        StoppedSurface {
            id: "s0000000000000011".to_string(),
            name: "older-two".to_string(),
            last_used: 1000,
            last_message: None,
        },
    ];

    let mut out = Vec::new();
    let act = pick_launch_action(&[], &stopped, &mut Cursor::new("\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::Resume("s0000000000000010".to_string()));
    let prompt_text = String::from_utf8(out).unwrap();
    assert!(prompt_text.contains("recent-one"));

    let mut out = Vec::new();
    let act = pick_launch_action(&[], &stopped, &mut Cursor::new("2\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::Resume("s0000000000000011".to_string()));

    let mut out = Vec::new();
    let act = pick_launch_action(&[], &stopped, &mut Cursor::new("n\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::StartNew);

    let mut out = Vec::new();
    let act = pick_launch_action(&[], &stopped, &mut Cursor::new("q\n"), &mut out).unwrap();
    assert_eq!(act, LaunchAction::Cancel);
}

#[test]
fn non_tty_bare_blyte_bypasses_picker_even_when_surface_already_running() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("nontty-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let _guard = StopAllGuard {
        cwd: repo.clone(),
        home: home.clone(),
        xdg_state: xdg_state.clone(),
    };
    let reg_dir = xdg_state.join("blyte").join("surfaces");

    let first = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("--no-open")
        .output()
        .unwrap();
    assert!(first.status.success());

    let second = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("--no-open")
        .output()
        .unwrap();
    assert!(second.status.success());
    let stdout = String::from_utf8_lossy(&second.stdout);
    assert!(stdout.contains("blyte: surface "));
    assert_eq!(live_entries(&reg_dir).unwrap().entries.len(), 2);
}

#[test]
fn load_picker_candidates_errors_when_registry_dir_is_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("picker-reg-err");
    init_repo(&repo);
    let state_dir = tmp.path().join("state");
    std::fs::create_dir_all(&state_dir).unwrap();
    let bad_reg_dir = tmp.path().join("not-a-dir");
    std::fs::write(&bad_reg_dir, "blocking-file").unwrap();

    let err = load_picker_candidates(&bad_reg_dir, &state_dir, &repo)
        .expect_err("expected error when registry dir cannot be read");
    assert!(
        err.contains(&bad_reg_dir.display().to_string()),
        "error should name the unreadable registry path: {err}"
    );
}

#[test]
fn load_picker_candidates_errors_when_stopped_surface_record_is_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("picker-stopped-err");
    init_repo(&repo);
    let reg_dir = tmp.path().join("surfaces");
    let state_dir = tmp.path().join("state");
    std::fs::create_dir_all(&reg_dir).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();

    let bad_surface_dir = repo.join(".wt").join("surfaces").join("s0000000000000099");
    std::fs::create_dir_all(&bad_surface_dir).unwrap();
    let bad_record = bad_surface_dir.join("surface.json");
    std::fs::write(&bad_record, "{not valid json").unwrap();

    let (running, stopped, unreadable) =
        load_picker_candidates(&reg_dir, &state_dir, &repo).unwrap();
    assert!(running.is_empty());
    assert!(stopped.is_empty());
    assert_eq!(unreadable.len(), 1);
    assert!(
        unreadable[0]
            .path
            .display()
            .to_string()
            .contains("surface.json"),
        "expected unreadable path to name surface.json: {:?}",
        unreadable[0]
    );
}

#[test]
fn blyte_stop_errors_when_no_surfaces_running_and_stops_surface_by_id() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("stop-id-repo");
    let home = tmp.path().join("home");
    let xdg_state = tmp.path().join("xdg-state");
    std::fs::create_dir_all(&home).unwrap();
    init_repo(&repo);

    let _guard = StopAllGuard {
        cwd: repo.clone(),
        home: home.clone(),
        xdg_state: xdg_state.clone(),
    };
    let reg_dir = xdg_state.join("blyte").join("surfaces");

    let stop_none = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .arg("stop")
        .output()
        .unwrap();
    assert!(
        !stop_none.status.success(),
        "expected blyte stop with no running surfaces to exit non-zero"
    );
    let stop_none_err = String::from_utf8_lossy(&stop_none.stderr);
    assert!(
        stop_none_err.contains("no running surface for"),
        "expected missing running surface error:\n{stop_none_err}"
    );

    let stop_unknown_empty = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["stop", "missing-id"])
        .output()
        .unwrap();
    assert!(
        !stop_unknown_empty.status.success(),
        "expected blyte stop <unknown> with no running surfaces to exit non-zero"
    );
    let stop_unknown_err = String::from_utf8_lossy(&stop_unknown_empty.stderr);
    assert!(
        stop_unknown_err.contains("no running surface named missing-id"),
        "expected missing named surface error:\n{stop_unknown_err}"
    );

    let stop_all_empty = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["stop", "--all"])
        .output()
        .unwrap();
    assert!(
        stop_all_empty.status.success(),
        "expected blyte stop --all with no running surfaces to exit 0:\n{}",
        String::from_utf8_lossy(&stop_all_empty.stderr)
    );
    assert!(String::from_utf8_lossy(&stop_all_empty.stdout).contains("no surfaces are running"));

    let start = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["--no-open", "--name", "by-id-surface"])
        .output()
        .unwrap();
    assert!(start.status.success());
    let (_, port, _, _) = parse_surface_stdout(&String::from_utf8_lossy(&start.stdout));
    let (health_status, health) = http_json("GET", port, "/api/health", None, "").unwrap();
    assert_eq!(health_status, 200);
    let surface_id = health["surface_id"].as_str().unwrap().to_string();
    assert!(!surface_id.is_empty());

    let stop_by_id = blyte_cmd_xdg(&repo, &home, &xdg_state)
        .args(["stop", &surface_id])
        .output()
        .unwrap();
    assert!(
        stop_by_id.status.success(),
        "expected blyte stop <id> to succeed:\n{}",
        String::from_utf8_lossy(&stop_by_id.stderr)
    );
    assert!(String::from_utf8_lossy(&stop_by_id.stdout).contains("stopped surface by-id-surface"));
    assert!(live_entries(&reg_dir).unwrap().entries.is_empty());
}
