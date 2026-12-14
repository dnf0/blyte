use clap::{CommandFactory, Parser};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn fast_import(dir: &Path, script: &str) {
    let mut child = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(script.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git fast-import failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn git(dir: &Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

fn write_file(path: &Path, content: &str) {
    if let Some(p) = path.parent() {
        fs::create_dir_all(p).unwrap();
    }
    fs::write(path, content).unwrap();
}

fn setup_repo_with_runs(merged_ids: &[&str], unmerged_ids: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    git(root, &["init", "-q", "-b", "main"]);
    let mut script = String::from(
        "commit refs/heads/main\nmark :1\ncommitter Test User <test@example.com> 1700000000 +0000\ndata 4\ninit\nM 100644 inline README.md\ndata 6\nhello\n\n",
    );
    let mut next_mark = 2usize;
    let mut main_mark = 1usize;

    for id in merged_ids {
        let br_mark = next_mark;
        next_mark += 1;
        let msg = format!("feat: {id}");
        let body = format!("work {id}\n");
        script.push_str(&format!(
            "commit refs/heads/wip/{id}\nmark :{br_mark}\ncommitter Test User <test@example.com> 1700000000 +0000\ndata {}\n{msg}\nfrom :{main_mark}\nM 100644 inline {id}.txt\ndata {}\n{body}\n",
            msg.len(),
            body.len()
        ));
        let merge_mark = next_mark;
        next_mark += 1;
        script.push_str(&format!(
            "commit refs/heads/main\nmark :{merge_mark}\ncommitter Test User <test@example.com> 1700000000 +0000\ndata 5\nmerge\nfrom :{main_mark}\nmerge :{br_mark}\nM 100644 inline {id}.txt\ndata {}\n{body}\n",
            body.len()
        ));
        main_mark = merge_mark;
    }

    for id in unmerged_ids {
        let br_mark = next_mark;
        next_mark += 1;
        let msg = format!("feat: {id}");
        let body = format!("unmerged work {id}\n");
        script.push_str(&format!(
            "commit refs/heads/wip/{id}\nmark :{br_mark}\ncommitter Test User <test@example.com> 1700000000 +0000\ndata {}\n{msg}\nfrom :{main_mark}\nM 100644 inline {id}.txt\ndata {}\n{body}\n",
            msg.len(),
            body.len()
        ));
    }

    fast_import(root, &script);

    let wt_dir = root.join(".wt");
    for id in merged_ids {
        let wt_path = wt_dir.join(id);
        let branch = format!("wip/{id}");
        git(
            root,
            &["worktree", "add", "-q", wt_path.to_str().unwrap(), &branch],
        );
        write_file(
            &wt_dir.join(format!("{id}.start.json")),
            &serde_json::json!({ "id": id, "pid": 999999 }).to_string(),
        );
        write_file(
            &wt_dir.join(format!("{id}.json")),
            &serde_json::json!({ "outcome": "verified" }).to_string(),
        );
        write_file(
            &wt_dir.join(format!("{id}.verdict.json")),
            &serde_json::json!({ "verdict": "accepted" }).to_string(),
        );
    }

    for id in unmerged_ids {
        let wt_path = wt_dir.join(id);
        let branch = format!("wip/{id}");
        git(
            root,
            &["worktree", "add", "-q", wt_path.to_str().unwrap(), &branch],
        );
        write_file(
            &wt_dir.join(format!("{id}.start.json")),
            &serde_json::json!({ "id": id, "pid": 999999 }).to_string(),
        );
        write_file(
            &wt_dir.join(format!("{id}.json")),
            &serde_json::json!({ "outcome": "verified" }).to_string(),
        );
    }

    dir
}

#[test]
fn test_clean_quiet_skip_keeps_skipped_and_prints_nothing_to_stdout() {
    let repo = setup_repo_with_runs(&["A", "B", "C"], &[]);
    let root = repo.path();

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["clean", "--quiet", "--skip", "B"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "expected empty stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!root.join(".wt/A").exists(), "A should be removed");
    assert!(root.join(".wt/B").exists(), "B should be kept");
    assert!(!root.join(".wt/C").exists(), "C should be removed");
}

#[test]
fn test_clean_quiet_live_lock_exits_zero_and_removes_nothing() {
    let repo = setup_repo_with_runs(&["A"], &[]);
    let root = repo.path();

    let lock_path = root.join(".wt/clean.lock");
    let _guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("should acquire clean.lock");

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["clean", "--quiet"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();

    assert_eq!(out.status.code(), Some(0));
    assert!(out.stdout.is_empty());
    assert!(
        root.join(".wt/A").exists(),
        "A should not be removed while live lock is held"
    );
    assert!(
        lock_path.exists(),
        "live process lock should remain in place"
    );
}

#[test]
fn test_clean_quiet_unlocked_stale_lock_file_runs_and_releases_lock() {
    let repo = setup_repo_with_runs(&["A"], &[]);
    let root = repo.path();

    let mut child = Command::new("true").spawn().unwrap();
    let dead_pid = child.id();
    let _ = child.wait();

    let lock_path = root.join(".wt/clean.lock");
    write_file(&lock_path, &format!("{dead_pid}\n"));

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["clean", "--quiet"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();

    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.stdout.is_empty());
    assert!(
        !root.join(".wt/A").exists(),
        "A should be removed after acquiring unlocked lock file"
    );
    assert!(
        !blyte_cli::clean::is_worktree_lock_active(&lock_path).unwrap(),
        "clean.lock must not remain locked after clean exits"
    );
}

#[test]
fn test_clean_quiet_rejects_all_and_dry_run_and_hides_flags_in_help() {
    assert!(
        blyte_cli::cli::Cli::try_parse_from(["blyte", "clean", "--quiet", "--all"]).is_ok(),
        "expected --quiet --all to be accepted"
    );
    for bad_args in [
        &["blyte", "clean", "--quiet", "--dry-run"][..],
        &["blyte", "clean", "--skip", "A", "--all"][..],
        &["blyte", "clean", "--skip", "A", "--dry-run"][..],
    ] {
        assert!(
            blyte_cli::cli::Cli::try_parse_from(bad_args).is_err(),
            "expected {:?} to be rejected",
            bad_args
        );
    }

    let mut cmd = blyte_cli::cli::Cli::command();
    let help_text = cmd
        .find_subcommand_mut("clean")
        .unwrap()
        .render_help()
        .to_string();
    assert!(
        !help_text.contains("--quiet"),
        "--quiet should be hidden from --help: {help_text}"
    );
    assert!(
        !help_text.contains("--skip"),
        "--skip should be hidden from --help: {help_text}"
    );
}

#[test]
fn test_review_accepted_removes_another_merged_run_in_background() {
    let repo = setup_repo_with_runs(&["M1"], &["R1"]);
    let root = repo.path();
    let wt_r1 = root.join(".wt/R1");

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["review", "R1", "--verdict", "accepted"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "review failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    let wt_m1 = root.join(".wt/M1");
    let deadline = Instant::now() + Duration::from_secs(60);
    while wt_m1.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }

    assert!(
        !wt_m1.exists(),
        ".wt/M1 should be removed within 60 s by the background clean"
    );
    assert!(
        wt_r1.exists(),
        ".wt/R1 should still exist since it is not merged"
    );
}

#[test]
fn test_spawn_background_clean_debounce_suppresses_rapid_duplicate_spawns_while_explicit_clean_runs(
) {
    let repo = setup_repo_with_runs(&["M1"], &["R1"]);
    let root = repo.path();

    assert!(blyte_cli::clean::try_claim_background_clean_slot(root, 1_000).unwrap());
    assert!(!blyte_cli::clean::try_claim_background_clean_slot(root, 1_010).unwrap());
    assert!(!blyte_cli::clean::try_claim_background_clean_slot(root, 1_059).unwrap());
    assert!(blyte_cli::clean::try_claim_background_clean_slot(root, 1_060).unwrap());

    let now_secs = blyte_cli::clean::unix_timestamp_secs(std::time::SystemTime::now()).unwrap();
    assert!(blyte_cli::clean::try_claim_background_clean_slot(root, now_secs).unwrap());

    let wt_m1 = root.join(".wt/M1");
    let clean_log = root.join(".wt/clean.log");
    blyte_cli::clean::spawn_background_clean(root, None);
    assert!(
        !clean_log.exists(),
        "debounced spawn_background_clean must not open .wt/clean.log"
    );

    let review_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["review", "R1", "--verdict", "accepted"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove(blyte_agent::shell::MODEL_SHELL_ENV)
        .output()
        .unwrap();
    assert!(
        review_out.status.success(),
        "review --verdict accepted failed: {}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    std::thread::sleep(Duration::from_millis(50));
    assert!(
        !clean_log.exists(),
        "debounced review must not spawn background clean or create .wt/clean.log"
    );
    assert!(wt_m1.exists(), "debounced review must not remove .wt/M1");

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["clean"])
        .current_dir(root)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "explicit clean failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !wt_m1.exists(),
        "explicit blyte clean must run immediately regardless of background debounce"
    );
}

#[test]
fn test_is_check_worktree_locked_errors_on_unresolvable_paths() {
    let tmp = tempfile::tempdir().unwrap();
    let missing_root = tmp.path().join("no-such-root");
    let existing_dir = tmp.path().join("existing");
    std::fs::create_dir_all(&existing_dir).unwrap();

    let err = blyte_cli::clean::is_check_worktree_locked(&missing_root, &existing_dir)
        .expect_err("missing root must fail");
    assert!(
        err.contains(&missing_root.display().to_string()),
        "error must name missing root, got: {err}"
    );

    let missing_wt = tmp.path().join("no-such-wt");
    let err = blyte_cli::clean::is_check_worktree_locked(&existing_dir, &missing_wt)
        .expect_err("missing worktree path must fail");
    assert!(
        err.contains(&missing_wt.display().to_string()),
        "error must name missing worktree path, got: {err}"
    );

    #[cfg(unix)]
    {
        let root_with_broken_wt = tmp.path().join("broken-wt-repo");
        std::fs::create_dir_all(&root_with_broken_wt).unwrap();
        let broken_wt = root_with_broken_wt.join(".wt");
        std::os::unix::fs::symlink(tmp.path().join("missing-wt-target"), &broken_wt).unwrap();
        let err = blyte_cli::clean::is_check_worktree_locked(&root_with_broken_wt, &existing_dir)
            .expect_err("broken .wt symlink must fail");
        assert!(
            err.contains(".wt"),
            "error must name broken .wt directory, got: {err}"
        );
    }
}

#[test]
fn test_try_acquire_worktree_lock_validates_path_and_prevents_stale_lock_race() {
    let err = blyte_cli::clean::try_acquire_worktree_lock(Path::new(""))
        .err()
        .expect("empty path must fail");
    assert!(
        err.contains("parent"),
        "error must name missing parent, got: {err}"
    );

    let err = blyte_cli::clean::try_acquire_worktree_lock(Path::new("orphan.lock"))
        .err()
        .expect("path without parent dir must fail");
    assert!(
        err.contains("parent"),
        "error must name missing parent, got: {err}"
    );

    let err = blyte_cli::clean::try_acquire_worktree_lock(Path::new("/"))
        .err()
        .expect("root path without file name must fail");
    assert!(
        err.contains("parent") || err.contains("file name"),
        "error must name missing parent or file name, got: {err}"
    );

    #[cfg(unix)]
    {
        use std::ffi::OsStr;
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let bad_name = OsStr::from_bytes(b"bad-\xff.lock");
        let bad_path = tmp.path().join(bad_name);
        let err = blyte_cli::clean::try_acquire_worktree_lock(&bad_path)
            .err()
            .expect("non-UTF-8 file name must fail");
        assert!(
            err.contains("UTF-8"),
            "error must name non-UTF-8 file name, got: {err}"
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let lock_path = tmp.path().join(".wt/land-check.lock");
    write_file(&lock_path, "999999\n");

    let active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let max_active = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let acquired_total = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let after_barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
    let mut handles = Vec::new();
    for _ in 0..8 {
        let lp = lock_path.clone();
        let active = active.clone();
        let max_active = max_active.clone();
        let acquired_total = acquired_total.clone();
        let barrier = barrier.clone();
        let after_barrier = after_barrier.clone();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            let guard = blyte_cli::clean::try_acquire_worktree_lock(&lp).unwrap();
            if guard.is_some() {
                let cur = active.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                max_active.fetch_max(cur, std::sync::atomic::Ordering::SeqCst);
                acquired_total.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            }
            after_barrier.wait();
            if guard.is_some() {
                active.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
            drop(guard);
        }));
    }
    for h in handles {
        h.join().unwrap();
    }
    assert_eq!(
        max_active.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "at most one contender may hold the lock concurrently"
    );
    assert_eq!(
        acquired_total.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "exactly one contender should acquire the stale lock during simultaneous contention"
    );
    assert!(
        !blyte_cli::clean::is_worktree_lock_active(&lock_path).unwrap(),
        "lock must be inactive after guard drops"
    );
}

#[test]
fn test_unix_timestamp_secs_errors_before_epoch() {
    let before = std::time::UNIX_EPOCH - Duration::from_secs(1);
    let err = blyte_cli::clean::unix_timestamp_secs(before)
        .expect_err("time before Unix epoch must fail");
    assert!(
        err.contains("Unix epoch"),
        "error must name Unix epoch, got: {err}"
    );
}

#[test]
fn test_try_claim_background_clean_slot_respects_flock_clean_lock() {
    let repo = setup_repo_with_runs(&["A"], &[]);
    let root = repo.path();
    let lock_path = root.join(".wt/clean.lock");

    let guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("should acquire clean.lock");
    assert!(
        !blyte_cli::clean::try_claim_background_clean_slot(root, 10_000).unwrap(),
        "background clean slot must not be claimed while clean.lock is held"
    );
    drop(guard);

    assert!(
        blyte_cli::clean::try_claim_background_clean_slot(root, 10_000).unwrap(),
        "background clean slot must be claimable once clean.lock is released"
    );
}

#[test]
fn test_combine_acquires_combine_lock_and_clean_recognizes_combine_worktree_lock() {
    let repo = setup_repo_with_runs(&["A"], &[]);
    let root = repo.path();
    let combine_wt = root.join(".wt/combine-req-lock");
    std::fs::create_dir_all(&combine_wt).unwrap();
    let combine_lock = root.join(".wt/combine-req-lock.lock");

    let guard = blyte_cli::clean::try_acquire_worktree_lock(&combine_lock)
        .unwrap()
        .expect("should acquire combine-req-lock.lock");
    assert!(
        blyte_cli::clean::is_check_worktree_locked(root, &combine_wt).unwrap(),
        "clean must recognize active .wt/combine-<req>.lock"
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = blyte_cli::combine::combine_in(root, "req-lock", &mut out, &mut err);
    assert_eq!(code, 2);
    let stderr = String::from_utf8_lossy(&err);
    assert!(
        stderr.contains("already running"),
        "combine must refuse when .wt/combine-<req>.lock is held, got: {stderr}"
    );

    drop(guard);
    assert!(
        !blyte_cli::clean::is_check_worktree_locked(root, &combine_wt).unwrap(),
        "combine worktree lock must report inactive once released"
    );
}

#[test]
fn test_clean_all_quiet_sweeps_registered_idle_repos_silently() {
    let state_dir = tempfile::tempdir().unwrap();
    let repo_a = setup_repo_with_runs(&["A1"], &[]);
    let repo_b = setup_repo_with_runs(&["B1"], &[]);

    write_file(
        &state_dir.path().join("repos"),
        &format!("{}\n{}\n", repo_a.path().display(), repo_b.path().display()),
    );

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["clean", "--all", "--quiet"])
        .current_dir(repo_a.path())
        .env("BLYTE_STATE_DIR", state_dir.path())
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();

    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.stdout.is_empty(),
        "expected empty stdout, got: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!repo_a.path().join(".wt/A1").exists());
    assert!(!repo_b.path().join(".wt/B1").exists());
}
