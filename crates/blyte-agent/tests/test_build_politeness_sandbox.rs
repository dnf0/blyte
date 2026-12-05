use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

#[cfg(target_os = "macos")]
use blyte_agent::sandbox::Profile;
use blyte_agent::sandbox::{default_allowed, default_sandbox_net, sccache_sandbox_paths};
use blyte_agent::shell::{nice_command, LocalShell, Shell, BACKGROUND_NICE_PRIORITY};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct SccacheEnvGuard {
    sccache_dir: Option<OsString>,
    sccache_uds: Option<OsString>,
}

impl SccacheEnvGuard {
    fn set(dir: Option<&Path>, uds: Option<&Path>) -> Self {
        let prev = Self {
            sccache_dir: std::env::var_os("SCCACHE_DIR"),
            sccache_uds: std::env::var_os("SCCACHE_SERVER_UDS"),
        };
        match dir {
            Some(p) => std::env::set_var("SCCACHE_DIR", p),
            None => std::env::remove_var("SCCACHE_DIR"),
        }
        match uds {
            Some(p) => std::env::set_var("SCCACHE_SERVER_UDS", p),
            None => std::env::remove_var("SCCACHE_SERVER_UDS"),
        }
        prev
    }
}

impl Drop for SccacheEnvGuard {
    fn drop(&mut self) {
        match &self.sccache_dir {
            Some(v) => std::env::set_var("SCCACHE_DIR", v),
            None => std::env::remove_var("SCCACHE_DIR"),
        }
        match &self.sccache_uds {
            Some(v) => std::env::set_var("SCCACHE_SERVER_UDS", v),
            None => std::env::remove_var("SCCACHE_SERVER_UDS"),
        }
    }
}

#[cfg(unix)]
#[test]
fn nice_command_lowers_child_niceness_on_unix() {
    let probe = "import os; print(os.getpriority(os.PRIO_PROCESS, 0))";

    let unwrapped = nice_command("python3", 0);
    assert_eq!(unwrapped.get_program(), "python3");
    let negative = nice_command("python3", -5);
    assert_eq!(negative.get_program(), "python3");

    let mut cmd = nice_command("python3", BACKGROUND_NICE_PRIORITY);
    cmd.args(["-c", probe]);
    let out = cmd.output().expect("spawn python3 nice probe");
    assert!(out.status.success(), "{out:?}");
    let nice_val: i32 = String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse()
        .expect("numeric nice output");
    assert!(
        nice_val >= BACKGROUND_NICE_PRIORITY,
        "expected child nice >= {BACKGROUND_NICE_PRIORITY}, got {nice_val}"
    );

    let ws = tempfile::tempdir().unwrap();
    let shell = LocalShell::new().with_nice(Some(BACKGROUND_NICE_PRIORITY));
    let shell_out = shell
        .exec(
            &format!("python3 -c '{probe}'"),
            ws.path(),
            Duration::from_secs(15),
        )
        .unwrap();
    assert_eq!(shell_out.exit_code, 0, "{}", shell_out.merged());
    let shell_nice: i32 = shell_out
        .stdout
        .trim()
        .parse()
        .expect("numeric LocalShell nice output");
    assert!(
        shell_nice >= BACKGROUND_NICE_PRIORITY,
        "expected LocalShell nice >= {BACKGROUND_NICE_PRIORITY}, got {shell_nice}"
    );

    if blyte_agent::sandbox::available() {
        let sb = default_sandbox_net(ws.path(), &[], true).unwrap();
        let sandboxed_shell = LocalShell::sandboxed(sb.profile)
            .with_tmpdir(sb.tmpdir)
            .with_nice(Some(BACKGROUND_NICE_PRIORITY));
        let sb_out = sandboxed_shell
            .exec(
                &format!("python3 -c '{probe}'"),
                ws.path(),
                Duration::from_secs(15),
            )
            .unwrap();
        if sb_out.exit_code == 71 && sb_out.merged().contains("Operation not permitted") {
            return;
        }
        assert_eq!(sb_out.exit_code, 0, "{}", sb_out.merged());
        let sb_nice: i32 = sb_out
            .stdout
            .trim()
            .parse()
            .expect("numeric sandboxed LocalShell nice output");
        assert!(
            sb_nice >= BACKGROUND_NICE_PRIORITY,
            "expected sandboxed LocalShell nice >= {BACKGROUND_NICE_PRIORITY}, got {sb_nice}"
        );
    }
}

#[test]
fn sccache_sandbox_allows_only_repo_local_cache_and_keeps_isolation() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(tmp_base).unwrap();
    let main_repo = tempfile::tempdir_in(tmp_base).unwrap();

    let git = |args: &[&str]| {
        let status = Command::new("git")
            .args(args)
            .current_dir(main_repo.path())
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test User"]);
    std::fs::write(main_repo.path().join("README.md"), "init\n").unwrap();
    git(&["add", "README.md"]);
    git(&["commit", "--no-gpg-sign", "-q", "-m", "init"]);

    let wt_a = main_repo.path().join(".wt/TASK_A");
    let wt_b = main_repo.path().join(".wt/TASK_B");
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "task-a",
        wt_a.to_str().unwrap(),
    ]);
    git(&[
        "worktree",
        "add",
        "-q",
        "-b",
        "task-b",
        wt_b.to_str().unwrap(),
    ]);

    let sccache_dir = main_repo.path().join(".wt/sccache");
    std::fs::create_dir_all(&sccache_dir).unwrap();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let main_canon = canon(main_repo.path());
    let wt_canon = canon(&main_repo.path().join(".wt"));
    let wt_b_canon = canon(&wt_b);
    let sccache_canon = canon(&sccache_dir);

    {
        let _guard = SccacheEnvGuard::set(None, None);
        assert!(sccache_sandbox_paths(&wt_a).is_empty());
        let allowed = default_allowed(&wt_a);
        assert!(
            !allowed.iter().any(|p| canon(p) == sccache_canon),
            "unset SCCACHE_DIR must not grant .wt/sccache: {allowed:?}"
        );
    }

    {
        let outside = tmp_base.join("outside-sccache");
        let _guard = SccacheEnvGuard::set(Some(&outside), None);
        assert!(sccache_sandbox_paths(&wt_a).is_empty());
        let allowed = default_allowed(&wt_a);
        assert!(
            !allowed.iter().any(|p| canon(p) == canon(&outside)),
            "outside SCCACHE_DIR must never be granted: {allowed:?}"
        );
        assert!(
            !allowed.iter().any(|p| canon(p) == sccache_canon),
            "mismatched SCCACHE_DIR must not grant .wt/sccache: {allowed:?}"
        );
    }

    {
        let sock = sccache_dir.join("s-12345678.sock");
        let _guard = SccacheEnvGuard::set(Some(&sccache_dir), Some(&sock));
        assert_eq!(sccache_sandbox_paths(&wt_a), vec![sccache_canon.clone()]);

        let allowed = default_allowed(&wt_a);
        assert!(
            allowed.iter().any(|p| canon(p) == sccache_canon),
            "repo-local SCCACHE_DIR must be allowed: {allowed:?}"
        );
        assert!(
            !allowed.iter().any(|p| canon(p) == wt_canon),
            ".wt parent must not be broadly allowed: {allowed:?}"
        );
        assert!(
            !allowed.iter().any(|p| canon(p) == wt_b_canon),
            "sibling worktree must not be allowed: {allowed:?}"
        );
        assert!(
            !allowed.iter().any(|p| canon(p) == main_canon),
            "main checkout root must not be allowed from linked worktree: {allowed:?}"
        );

        #[cfg(target_os = "macos")]
        {
            let offline_sb = default_sandbox_net(&wt_a, &[], false).unwrap();
            let Profile::Seatbelt(ref sbpl) = offline_sb.profile else {
                panic!("expected macOS Seatbelt profile");
            };
            let sccache_rule = format!(
                r#"(allow file-write* (subpath "{}"))"#,
                sccache_canon.display()
            );
            let wt_rule = format!(r#"(allow file-write* (subpath "{}"))"#, wt_canon.display());
            let wt_b_rule = format!(
                r#"(allow file-write* (subpath "{}"))"#,
                wt_b_canon.display()
            );
            assert!(
                sbpl.contains(&sccache_rule),
                "missing sccache rule in {sbpl}"
            );
            assert!(
                !sbpl.contains(&wt_rule),
                "unexpected broad .wt rule in {sbpl}"
            );
            assert!(
                !sbpl.contains(&wt_b_rule),
                "unexpected sibling worktree rule in {sbpl}"
            );
            assert!(
                sbpl.contains(r#"(allow network-outbound (remote unix-socket))"#),
                "offline profile must still allow unix sockets for sccache: {sbpl}"
            );
            assert!(
                sbpl.contains(r#"(deny file-read-data (subpath ""#) && sbpl.contains(".ssh"),
                "credential read denials must remain intact: {sbpl}"
            );

            if blyte_agent::sandbox::available() {
                let shell = LocalShell::sandboxed(offline_sb.profile.clone());
                let cache_probe = sccache_canon.join("probe.txt");
                let ok_write = shell
                    .exec(
                        &format!("printf 'ok' > '{}'", cache_probe.display()),
                        &wt_a,
                        Duration::from_secs(15),
                    )
                    .unwrap();
                if ok_write.exit_code == 71 && ok_write.merged().contains("Operation not permitted")
                {
                    return;
                }
                assert_eq!(
                    ok_write.exit_code,
                    0,
                    "sandbox must allow writes inside .wt/sccache: {}",
                    ok_write.merged()
                );

                let sibling_escape = wt_b_canon.join("escape.txt");
                let blocked_sibling = shell
                    .exec(
                        &format!("printf 'nope' > '{}'", sibling_escape.display()),
                        &wt_a,
                        Duration::from_secs(15),
                    )
                    .unwrap();
                assert_ne!(
                    blocked_sibling.exit_code, 0,
                    "sandbox must still block writes to sibling worktree"
                );
                assert!(!sibling_escape.exists());

                let wt_parent_escape = wt_canon.join("escape.txt");
                let blocked_parent = shell
                    .exec(
                        &format!("printf 'nope' > '{}'", wt_parent_escape.display()),
                        &wt_a,
                        Duration::from_secs(15),
                    )
                    .unwrap();
                assert_ne!(
                    blocked_parent.exit_code, 0,
                    "sandbox must still block writes directly under .wt/"
                );
                assert!(!wt_parent_escape.exists());
            }
        }
    }
}
