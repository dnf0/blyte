//! On macOS blyte's shell refuses writes outside an allow-list: a model once spent 50 minutes
//! deleting a host cache after a gate failure, and a prompt is not enforcement.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use blyte_agent::sandbox::{
    conversation_allowed, default_allowed, profile, state_blyte_dir, surface_message_path_for_id,
    surface_token_path_for_id, validate_surface_id,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct XdgStateGuard {
    prev: Option<OsString>,
}

impl XdgStateGuard {
    fn set(path: &Path) -> Self {
        let prev = std::env::var_os("XDG_STATE_HOME");
        std::env::set_var("XDG_STATE_HOME", path);
        Self { prev }
    }
}

impl Drop for XdgStateGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
    }
}

#[test]
fn the_profile_denies_writes_then_allows_the_listed_paths() {
    let p = profile(&[PathBuf::from("/tmp/ws-\"q\"")]);
    assert!(
        p.starts_with("(version 1)(allow default)(deny file-write*)"),
        "{p}"
    );
    assert!(
        p.contains(r#"(allow file-write* (subpath "/tmp/ws-\"q\""))"#),
        "{p}"
    );
    assert!(p.contains(r#"(literal "/dev/null")"#), "{p}");
}

#[test]
fn the_default_allow_list_covers_the_workspace_and_its_git_directory() {
    let d = tempfile::tempdir().unwrap();
    std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(d.path())
        .status()
        .unwrap();
    let allowed = default_allowed(d.path());
    let canon = |p: &std::path::Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let root = canon(d.path());
    assert!(allowed.iter().any(|p| canon(p) == root), "{allowed:?}");
    assert!(
        allowed.iter().any(|p| canon(p) == root.join(".git")),
        "{allowed:?}"
    );
}

#[test]
fn conversation_allowed_contains_wt_tasks_and_temp_not_root_git_or_wt() {
    let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(tmp_base).unwrap();
    let d = tempfile::tempdir_in(tmp_base).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(d.path())
        .status()
        .unwrap()
        .success());
    let tasks = d.path().join(".wt/tasks");
    let scratch = d.path().join(".wt/scratch");
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();

    let allowed = conversation_allowed(d.path()).unwrap();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let root = canon(d.path());
    let tasks_canon = canon(&tasks);
    let scratch_canon = canon(&scratch);
    let git_canon = canon(&d.path().join(".git"));
    let wt_canon = canon(&d.path().join(".wt"));

    assert!(
        allowed.iter().any(|p| canon(p) == tasks_canon),
        "{allowed:?}"
    );
    assert!(
        allowed.iter().any(|p| canon(p) == scratch_canon),
        "{allowed:?}"
    );
    // When the checkout itself is under the system temp directory, that directory contains the
    // repository and must not be writable; anywhere else it stays allowed.
    let has_system_tmp = allowed
        .iter()
        .any(|p| p == Path::new("/tmp") || p == Path::new("/private/tmp"));
    assert_eq!(
        has_system_tmp,
        !root.starts_with("/private/tmp") && !root.starts_with("/tmp"),
        "{allowed:?}"
    );
    assert!(!allowed.iter().any(|p| canon(p) == root), "{allowed:?}");
    assert!(
        !allowed.iter().any(|p| canon(p) == git_canon),
        "{allowed:?}"
    );
    assert!(!allowed.iter().any(|p| canon(p) == wt_canon), "{allowed:?}");
}

#[test]
fn conversation_allowed_in_linked_worktree_uses_main_wt_tasks() {
    let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(tmp_base).unwrap();
    let main_repo = tempfile::tempdir_in(tmp_base).unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["config", "user.email", "test@example.com"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["config", "user.name", "Test User"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    std::fs::write(main_repo.path().join("README.md"), "init\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["add", "README.md"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["commit", "--no-gpg-sign", "-q", "-m", "init"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());

    let linked = main_repo.path().join(".wt/linked");
    assert!(std::process::Command::new("git")
        .args(["worktree", "add", "-q", "-b", "linked"])
        .arg(&linked)
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    let main_tasks = main_repo.path().join(".wt/tasks");
    let main_scratch = main_repo.path().join(".wt/scratch");
    std::fs::create_dir_all(&main_tasks).unwrap();
    std::fs::create_dir_all(&main_scratch).unwrap();

    let allowed = conversation_allowed(&linked).unwrap();
    let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    let main_root = canon(main_repo.path());
    let linked_root = canon(&linked);
    let main_tasks_canon = canon(&main_tasks);
    let main_scratch_canon = canon(&main_scratch);
    let git_common = canon(&main_repo.path().join(".git"));
    let wt_canon = canon(&main_repo.path().join(".wt"));

    assert!(
        allowed.iter().any(|p| canon(p) == main_tasks_canon),
        "{allowed:?}"
    );
    assert!(
        allowed.iter().any(|p| canon(p) == main_scratch_canon),
        "{allowed:?}"
    );
    assert!(
        !allowed.iter().any(|p| canon(p) == main_root),
        "{allowed:?}"
    );
    assert!(
        !allowed.iter().any(|p| canon(p) == linked_root),
        "{allowed:?}"
    );
    assert!(
        !allowed.iter().any(|p| canon(p) == git_common),
        "{allowed:?}"
    );
    assert!(!allowed.iter().any(|p| canon(p) == wt_canon), "{allowed:?}");
    assert!(
        !allowed
            .iter()
            .any(|p| canon(p) == linked_root.join(".wt/tasks")),
        "{allowed:?}"
    );
    assert!(
        !allowed
            .iter()
            .any(|p| canon(p) == linked_root.join(".wt/scratch")),
        "{allowed:?}"
    );
}

#[test]
fn validate_surface_id_accepts_valid_and_rejects_malformed() {
    assert!(validate_surface_id("s0123456789abcdef").is_ok());
    assert!(validate_surface_id("sffffffffffffffff").is_ok());
    assert!(validate_surface_id("s0000000000000000").is_ok());

    for bad in [
        "",
        "s123",
        "S0123456789abcdef",
        "s0123456789ABCDEF",
        "s0123456789abcde/",
        "../s0123456789abcdef",
        "s0123456789abcdef0",
        "0123456789abcdef0",
    ] {
        let err = validate_surface_id(bad).unwrap_err();
        assert_eq!(err, format!("invalid surface id: {bad}"));
    }
}

#[test]
fn surface_token_path_for_id_uses_surface_dir_and_rejects_invalid_id() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _guard = XdgStateGuard::set(tmp.path());

    let path = surface_token_path_for_id("s0123456789abcdef").unwrap();
    assert!(
        path.ends_with(Path::new("surface/s0123456789abcdef.token")),
        "{}",
        path.display()
    );
    assert_eq!(
        path,
        tmp.path()
            .join("blyte")
            .join("surface")
            .join("s0123456789abcdef.token")
    );

    let err = surface_token_path_for_id("bad-id").unwrap_err();
    assert_eq!(err, "invalid surface id: bad-id");
}

#[test]
fn surface_message_path_is_next_to_the_token() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _guard = XdgStateGuard::set(tmp.path());

    let token_path = surface_token_path_for_id("s0123456789abcdef").unwrap();
    let msg_path = surface_message_path_for_id("s0123456789abcdef").unwrap();
    assert_eq!(
        msg_path.file_name().and_then(|n| n.to_str()),
        Some("s0123456789abcdef.message")
    );
    assert_eq!(msg_path.parent(), token_path.parent());
}

#[test]
fn surface_message_path_rejects_an_invalid_id() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let _guard = XdgStateGuard::set(tmp.path());

    let token_err = surface_token_path_for_id("../x").unwrap_err();
    let msg_err = surface_message_path_for_id("../x").unwrap_err();
    assert_eq!(msg_err, token_err);
}

struct StateEnvGuard {
    prev_blyte: Option<OsString>,
    prev_xdg: Option<OsString>,
    prev_home: Option<OsString>,
}

impl StateEnvGuard {
    fn set(blyte: Option<&std::ffi::OsStr>, xdg: Option<&Path>, home: Option<&Path>) -> Self {
        let prev_blyte = std::env::var_os("BLYTE_STATE_DIR");
        let prev_xdg = std::env::var_os("XDG_STATE_HOME");
        let prev_home = std::env::var_os("HOME");
        match blyte {
            Some(v) => std::env::set_var("BLYTE_STATE_DIR", v),
            None => std::env::remove_var("BLYTE_STATE_DIR"),
        }
        match xdg {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
        match home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
        Self {
            prev_blyte,
            prev_xdg,
            prev_home,
        }
    }
}

impl Drop for StateEnvGuard {
    fn drop(&mut self) {
        match &self.prev_blyte {
            Some(v) => std::env::set_var("BLYTE_STATE_DIR", v),
            None => std::env::remove_var("BLYTE_STATE_DIR"),
        }
        match &self.prev_xdg {
            Some(v) => std::env::set_var("XDG_STATE_HOME", v),
            None => std::env::remove_var("XDG_STATE_HOME"),
        }
        match &self.prev_home {
            Some(v) => std::env::set_var("HOME", v),
            None => std::env::remove_var("HOME"),
        }
    }
}

#[test]
fn state_blyte_dir_prefers_blyte_state_dir() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let blyte = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let _guard = StateEnvGuard::set(
        Some(blyte.path().as_os_str()),
        Some(xdg.path()),
        Some(home.path()),
    );

    assert_eq!(state_blyte_dir(), Some(blyte.path().to_path_buf()));
}

#[test]
fn an_empty_blyte_state_dir_is_ignored() {
    let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let xdg = tempfile::tempdir().unwrap();
    let home = tempfile::tempdir().unwrap();
    let _guard = StateEnvGuard::set(
        Some(std::ffi::OsStr::new("")),
        Some(xdg.path()),
        Some(home.path()),
    );

    assert_eq!(state_blyte_dir(), Some(xdg.path().join("blyte")));
}

#[cfg(target_os = "macos")]
mod macos {
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    use blyte_agent::sandbox::{
        conversation_profile, conversation_sandbox, profile, research_sandbox,
    };
    use blyte_agent::shell::{LocalShell, Shell};

    #[test]
    fn a_sandboxed_command_can_write_inside_and_not_outside() {
        let inside = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        // A profile with only `inside` allowed (no temp dirs), so `outside` is refused.
        let sh = LocalShell::sandboxed(profile(&[inside.path().to_path_buf()]));
        let ok = sh
            .exec("echo hi > ok.txt", inside.path(), Duration::from_secs(30))
            .unwrap();
        if ok.exit_code == 71 && ok.merged().contains("Operation not permitted") {
            // Nested sandboxing is not permitted in this environment (e.g. running under an enclosing sandbox).
            return;
        }
        assert_eq!(ok.exit_code, 0, "{}", ok.merged());
        let target: PathBuf = outside.path().join("no.txt");
        let denied = sh
            .exec(
                &format!("echo hi > {}", target.display()),
                inside.path(),
                Duration::from_secs(30),
            )
            .unwrap();
        assert_ne!(denied.exit_code, 0);
        assert!(
            !target.exists(),
            "the write outside the allow-list must not happen"
        );
    }

    #[test]
    fn conversation_profile_writes_only_in_wt_tasks_not_root_git_or_wt_passed() {
        let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(tmp_base).unwrap();
        let repo = tempfile::tempdir_in(tmp_base).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        let tasks = repo.path().join(".wt/tasks");
        let passed = repo.path().join(".wt/passed");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::create_dir_all(&passed).unwrap();

        let sh = LocalShell::sandboxed(conversation_profile(repo.path(), &[]).unwrap());
        let ok_file = tasks.join("task.md");
        let ok = sh
            .exec(
                &format!("echo ok > '{}'", ok_file.display()),
                repo.path(),
                Duration::from_secs(30),
            )
            .unwrap();
        if ok.exit_code == 71 && ok.merged().contains("Operation not permitted") {
            return;
        }
        assert_eq!(ok.exit_code, 0, "{}", ok.merged());
        assert!(ok_file.exists());

        for denied_path in [
            repo.path().join("root.txt"),
            repo.path().join(".git/forged"),
            passed.join("forged.json"),
        ] {
            let r = sh
                .exec(
                    &format!("echo no > '{}'", denied_path.display()),
                    repo.path(),
                    Duration::from_secs(30),
                )
                .unwrap();
            assert_ne!(
                r.exit_code,
                0,
                "write to {} must fail",
                denied_path.display()
            );
            assert!(
                !denied_path.exists(),
                "{} must not be created",
                denied_path.display()
            );
        }
    }

    #[test]
    fn conversation_profile_under_system_temp_dir_writes_only_in_wt_tasks_and_private_tmpdir() {
        let repo = tempfile::tempdir().unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        let tasks = repo.path().join(".wt/tasks");
        let passed = repo.path().join(".wt/passed");
        std::fs::create_dir_all(&tasks).unwrap();
        std::fs::create_dir_all(&passed).unwrap();

        let sb = conversation_sandbox(repo.path(), &[]).unwrap();
        let private_tmp = sb
            .tmpdir
            .clone()
            .expect("repo under system temp dir must get a private TMPDIR");
        let sh = LocalShell::sandboxed(sb.profile).with_tmpdir(sb.tmpdir);

        let ok_file = tasks.join("x");
        let ok = sh
            .exec(
                &format!("echo ok > '{}'", ok_file.display()),
                repo.path(),
                Duration::from_secs(30),
            )
            .unwrap();
        if ok.exit_code == 71 && ok.merged().contains("Operation not permitted") {
            return;
        }
        assert_eq!(ok.exit_code, 0, "{}", ok.merged());
        assert!(ok_file.exists());

        let tmp_write = sh
            .exec(
                r#"echo tmp > "$TMPDIR/probe.txt" && printf '%s' "$TMPDIR""#,
                repo.path(),
                Duration::from_secs(30),
            )
            .unwrap();
        assert_eq!(tmp_write.exit_code, 0, "{}", tmp_write.merged());
        assert_eq!(
            PathBuf::from(tmp_write.stdout.trim())
                .canonicalize()
                .unwrap(),
            private_tmp.canonicalize().unwrap()
        );
        assert!(private_tmp.join("probe.txt").exists());

        for denied_path in [
            repo.path().join("root.txt"),
            repo.path().join(".git/forged"),
            passed.join("forged.json"),
        ] {
            let r = sh
                .exec(
                    &format!("echo no > '{}'", denied_path.display()),
                    repo.path(),
                    Duration::from_secs(30),
                )
                .unwrap();
            assert_ne!(
                r.exit_code,
                0,
                "write to {} must fail",
                denied_path.display()
            );
            assert!(
                !denied_path.exists(),
                "{} must not be created",
                denied_path.display()
            );
        }
    }

    #[test]
    fn conversation_profile_allows_writes_in_wt_scratch_and_refuses_other_wt_and_src() {
        let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(tmp_base).unwrap();
        let repo = tempfile::tempdir_in(tmp_base).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());
        std::fs::create_dir_all(repo.path().join("src")).unwrap();
        std::fs::create_dir_all(repo.path().join(".wt/other")).unwrap();

        let sh = LocalShell::sandboxed(conversation_profile(repo.path(), &[]).unwrap());
        let ok_file = repo.path().join(".wt/scratch/fixture/probe.txt");
        let ok = sh
            .exec(
                &format!(
                    "mkdir -p '{}' && echo ok > '{}'",
                    ok_file.parent().unwrap().display(),
                    ok_file.display()
                ),
                repo.path(),
                Duration::from_secs(30),
            )
            .unwrap();
        if ok.exit_code == 71 && ok.merged().contains("Operation not permitted") {
            return;
        }
        assert_eq!(ok.exit_code, 0, "{}", ok.merged());
        assert_eq!(std::fs::read_to_string(&ok_file).unwrap(), "ok\n");

        for denied_path in [
            repo.path().join(".wt/other/forged.txt"),
            repo.path().join("src/forged.rs"),
        ] {
            let r = sh
                .exec(
                    &format!("echo no > '{}'", denied_path.display()),
                    repo.path(),
                    Duration::from_secs(30),
                )
                .unwrap();
            assert_ne!(
                r.exit_code,
                0,
                "write to {} must fail",
                denied_path.display()
            );
            assert!(
                !denied_path.exists(),
                "{} must not be created",
                denied_path.display()
            );
        }
    }

    #[test]
    fn research_sandbox_reads_wt_scratch_and_refuses_other_wt_and_env() {
        let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(tmp_base).unwrap();
        let repo = tempfile::tempdir_in(tmp_base).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(repo.path())
            .status()
            .unwrap()
            .success());

        let ws = repo.path().join(".wt/R1");
        let scratch = repo.path().join(".wt/scratch/bench");
        let surfaces = repo.path().join(".wt/surfaces/s1");
        let tasks = repo.path().join(".wt/tasks");
        let src = repo.path().join("src");
        for dir in [&ws, &scratch, &surfaces, &tasks, &src] {
            std::fs::create_dir_all(dir).unwrap();
        }
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&ws)
            .status()
            .unwrap()
            .success());
        std::fs::write(src.join("lib.rs"), "pub fn from_src() {}\n").unwrap();
        std::fs::write(scratch.join("fixture.rs"), "pub fn from_scratch() {}\n").unwrap();
        std::fs::write(scratch.join(".env"), "SCRATCH_ENV_SECRET=1\n").unwrap();
        std::fs::write(surfaces.join("entries.jsonl"), "surface_secret_data\n").unwrap();
        std::fs::write(tasks.join("T1.md"), "task_secret_data\n").unwrap();
        std::fs::write(repo.path().join(".wt/OTHER.log"), "other_log_secret\n").unwrap();

        let sb = research_sandbox(&ws, &[repo.path().to_path_buf()], &[]).unwrap();
        let sh = LocalShell::sandboxed(sb.profile).with_tmpdir(sb.tmpdir);

        let scratch_res = sh
            .exec(
                &format!("cat '{}'", scratch.join("fixture.rs").display()),
                &ws,
                Duration::from_secs(30),
            )
            .unwrap();
        if scratch_res.exit_code == 71 && scratch_res.merged().contains("Operation not permitted") {
            return;
        }
        assert_eq!(scratch_res.exit_code, 0, "{}", scratch_res.merged());
        assert!(
            scratch_res.stdout.contains("from_scratch"),
            "{}",
            scratch_res.merged()
        );

        let src_res = sh
            .exec(
                &format!("cat '{}'", src.join("lib.rs").display()),
                &ws,
                Duration::from_secs(30),
            )
            .unwrap();
        assert_eq!(src_res.exit_code, 0, "{}", src_res.merged());
        assert!(src_res.stdout.contains("from_src"), "{}", src_res.merged());

        let report_res = sh
            .exec(
                "echo '# Report' > report.md && cat report.md",
                &ws,
                Duration::from_secs(30),
            )
            .unwrap();
        assert_eq!(report_res.exit_code, 0, "{}", report_res.merged());
        assert!(
            report_res.stdout.contains("# Report"),
            "{}",
            report_res.merged()
        );

        for (denied, secret) in [
            (surfaces.join("entries.jsonl"), "surface_secret_data"),
            (tasks.join("T1.md"), "task_secret_data"),
            (repo.path().join(".wt/OTHER.log"), "other_log_secret"),
            (scratch.join(".env"), "SCRATCH_ENV_SECRET"),
        ] {
            let res = sh
                .exec(
                    &format!("cat '{}'", denied.display()),
                    &ws,
                    Duration::from_secs(30),
                )
                .unwrap();
            assert_ne!(
                res.exit_code,
                0,
                "read of {} must fail: {}",
                denied.display(),
                res.merged()
            );
            assert!(
                !res.merged().contains(secret),
                "read of {} leaked secret: {}",
                denied.display(),
                res.merged()
            );
        }

        let write_scratch = sh
            .exec(
                &format!("echo forged > '{}'", scratch.join("forged.txt").display()),
                &ws,
                Duration::from_secs(30),
            )
            .unwrap();
        assert_ne!(write_scratch.exit_code, 0, "{}", write_scratch.merged());
        assert!(!scratch.join("forged.txt").exists());
    }
}
