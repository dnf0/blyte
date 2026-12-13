use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use blyte_cli::land::{
    check_landable, expand_check_command, land_worktree_path, merge_pull_request_with_gh,
    run_land_check, update_default_branch, view_pull_request_with_gh, CheckReport, PullRequestInfo,
    CHECK_OUTPUT_TAIL_BYTES,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to run git {}: {e}", args.join(" ")));
    assert!(
        out.status.success(),
        "git {} failed in {}: stdout={} stderr={}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn setup_repo_with_bare_origin(default_branch: &str) -> (tempfile::TempDir, PathBuf, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let base_dir = tmp.path().canonicalize().unwrap();
    let bare = base_dir.join("origin.git");
    let work = base_dir.join("work");

    git(
        &base_dir,
        &[
            "init",
            "--bare",
            "-b",
            default_branch,
            bare.to_str().unwrap(),
        ],
    );
    git(
        &base_dir,
        &["init", "-b", default_branch, work.to_str().unwrap()],
    );
    git(&work, &["config", "user.email", "test@example.com"]);
    git(&work, &["config", "user.name", "Test User"]);
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "initial commit"]);
    git(&work, &["push", "-u", "origin", default_branch]);

    (tmp, bare, work)
}

fn write_executable(path: &Path, content: &str) {
    std::fs::write(path, content).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

fn read_recorded_args(path: &Path) -> Vec<String> {
    let raw = std::fs::read(path).unwrap();
    let mut parts: Vec<String> = raw
        .split(|&b| b == 0)
        .map(|slice| String::from_utf8(slice.to_vec()).unwrap())
        .collect();
    assert_eq!(parts.pop().as_deref(), Some(""));
    parts
}

fn push_commit_from_second_clone(
    bare: &Path,
    branch: &str,
    filename: &str,
    content: &str,
) -> String {
    let clone_tmp = tempfile::tempdir().unwrap();
    let clone_dir = clone_tmp.path().join("clone");
    git(
        clone_tmp.path(),
        &["clone", bare.to_str().unwrap(), clone_dir.to_str().unwrap()],
    );
    git(&clone_dir, &["config", "user.email", "other@example.com"]);
    git(&clone_dir, &["config", "user.name", "Other User"]);
    git(&clone_dir, &["checkout", branch]);
    std::fs::write(clone_dir.join(filename), content).unwrap();
    git(&clone_dir, &["add", filename]);
    git(
        &clone_dir,
        &["commit", "--no-gpg-sign", "-m", "remote commit"],
    );
    git(&clone_dir, &["push", "origin", branch]);
    git(&clone_dir, &["rev-parse", "HEAD"])
}

#[test]
fn view_parses_all_fields() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");

    let args_file = bin_tmp.path().join("gh-args.bin");
    let env_file = bin_tmp.path().join("gh-env.txt");
    let fake_gh = bin_tmp.path().join("gh");
    let json = r#"{
        "number": 42,
        "state": "OPEN",
        "isDraft": false,
        "title": "Add landing helpers",
        "headRefName": "feat/land",
        "headRefOid": "0123456789abcdef0123456789abcdef01234567",
        "baseRefName": "main",
        "mergeable": "MERGEABLE"
    }"#;
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{}'\nprintf '%s' \"$GH_PROMPT_DISABLED\" > '{}'\ncat <<'EOF'\n{json}\nEOF\n",
        args_file.display(),
        env_file.display()
    );
    write_executable(&fake_gh, &script);

    let url = "https://github.com/example/repo/pull/42";
    let info = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();

    assert_eq!(
        info,
        PullRequestInfo {
            number: 42,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "Add landing helpers".to_string(),
            head_ref_name: "feat/land".to_string(),
            head_ref_oid: "0123456789abcdef0123456789abcdef01234567".to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        }
    );
    assert_eq!(
        read_recorded_args(&args_file),
        vec![
            "pr",
            "view",
            url,
            "--json",
            "number,state,isDraft,title,headRefName,headRefOid,baseRefName,mergeable",
        ]
    );
    assert_eq!(std::fs::read_to_string(&env_file).unwrap(), "1");
}

#[test]
fn view_names_a_missing_field() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");

    let fake_gh = bin_tmp.path().join("gh");
    let json = r#"{
        "number": 42,
        "state": "OPEN",
        "isDraft": false,
        "title": "Add landing helpers",
        "headRefName": "feat/land",
        "baseRefName": "main",
        "mergeable": "MERGEABLE"
    }"#;
    let script = format!("#!/bin/sh\ncat <<'EOF'\n{json}\nEOF\n");
    write_executable(&fake_gh, &script);

    let err = view_pull_request_with_gh(
        &work,
        fake_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/42",
    )
    .unwrap_err();
    assert!(
        err.contains("headRefOid"),
        "expected error naming headRefOid, got: {err}"
    );

    let wrong_type_gh = bin_tmp.path().join("gh-wrong-type");
    let wrong_type_json = r#"{
        "number": "42",
        "state": "OPEN",
        "isDraft": false,
        "title": "Add landing helpers",
        "headRefName": "feat/land",
        "headRefOid": "0123456789abcdef0123456789abcdef01234567",
        "baseRefName": "main",
        "mergeable": "MERGEABLE"
    }"#;
    write_executable(
        &wrong_type_gh,
        &format!("#!/bin/sh\ncat <<'EOF'\n{wrong_type_json}\nEOF\n"),
    );
    let type_err = view_pull_request_with_gh(
        &work,
        wrong_type_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/42",
    )
    .unwrap_err();
    assert!(
        type_err.contains("number"),
        "expected error naming number, got: {type_err}"
    );

    let bad_json_gh = bin_tmp.path().join("gh-bad-json");
    write_executable(&bad_json_gh, "#!/bin/sh\necho 'not json'\n");
    let json_err = view_pull_request_with_gh(
        &work,
        bad_json_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/42",
    )
    .unwrap_err();
    assert!(
        json_err.contains("JSON"),
        "expected JSON parse error, got: {json_err}"
    );
}

#[test]
fn view_reports_gh_failure() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");

    let fake_gh = bin_tmp.path().join("gh");
    write_executable(
        &fake_gh,
        "#!/bin/sh\necho 'no pull requests found' >&2\nexit 1\n",
    );

    let err = view_pull_request_with_gh(
        &work,
        fake_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/999",
    )
    .unwrap_err();
    assert!(
        err.contains("no pull requests found"),
        "expected error to contain stderr, got: {err}"
    );

    let missing_gh = bin_tmp.path().join("missing-gh");
    let missing_err = view_pull_request_with_gh(
        &work,
        missing_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/999",
    )
    .unwrap_err();
    assert!(
        missing_err.contains("gh")
            && (missing_err.contains("not installed") || missing_err.contains("not found")),
        "unexpected missing gh error: {missing_err}"
    );

    let auth_gh = bin_tmp.path().join("auth-gh");
    write_executable(
        &auth_gh,
        "#!/bin/sh\necho 'To get started with GitHub CLI, please run: gh auth login' >&2\nexit 4\n",
    );
    let auth_err = view_pull_request_with_gh(
        &work,
        auth_gh.to_str().unwrap(),
        "https://github.com/example/repo/pull/999",
    )
    .unwrap_err();
    assert!(
        auth_err.contains("not signed in") && auth_err.contains("gh"),
        "unexpected auth error: {auth_err}"
    );
}

#[test]
fn check_landable_refuses_closed_draft_conflicting_and_moved_head() {
    let published = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    let moved = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";

    let base = PullRequestInfo {
        number: 17,
        state: "OPEN".to_string(),
        is_draft: false,
        title: "Work".to_string(),
        head_ref_name: "feat/x".to_string(),
        head_ref_oid: published.to_string(),
        base_ref_name: "main".to_string(),
        mergeable: "MERGEABLE".to_string(),
    };

    assert_eq!(check_landable(&base, published), Ok(()));

    let unknown_mergeable = PullRequestInfo {
        mergeable: "UNKNOWN".to_string(),
        ..base.clone()
    };
    assert_eq!(check_landable(&unknown_mergeable, published), Ok(()));

    let closed_draft_conflicting_moved = PullRequestInfo {
        state: "CLOSED".to_string(),
        is_draft: true,
        mergeable: "CONFLICTING".to_string(),
        head_ref_oid: moved.to_string(),
        ..base.clone()
    };
    assert_eq!(
        check_landable(&closed_draft_conflicting_moved, published),
        Err("pull request #17 is not open (state: CLOSED)".to_string())
    );

    let draft_conflicting_moved = PullRequestInfo {
        is_draft: true,
        mergeable: "CONFLICTING".to_string(),
        head_ref_oid: moved.to_string(),
        ..base.clone()
    };
    assert_eq!(
        check_landable(&draft_conflicting_moved, published),
        Err("pull request #17 is a draft".to_string())
    );

    let conflicting_moved = PullRequestInfo {
        mergeable: "CONFLICTING".to_string(),
        head_ref_oid: moved.to_string(),
        ..base.clone()
    };
    assert_eq!(
        check_landable(&conflicting_moved, published),
        Err("pull request #17 conflicts with main".to_string())
    );

    let moved_only = PullRequestInfo {
        head_ref_oid: moved.to_string(),
        ..base
    };
    assert_eq!(
        check_landable(&moved_only, published),
        Err(format!(
            "pull request #17 head {moved} is not the published commit {published}"
        ))
    );
}

#[test]
fn expand_replaces_every_pr_placeholder() {
    assert_eq!(expand_check_command("a {pr} b {pr}", 7), "a 7 b 7");
    assert_eq!(expand_check_command("make check", 7), "make check");
}

#[test]
fn check_runs_in_a_detached_worktree_of_the_commit_and_removes_it() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("uncommitted.txt"), "dirty\n").unwrap();

    let wt_path = blyte_cli::land::land_check_worktree_path(&work);
    let report = run_land_check(
        &work,
        "echo pr={pr}; git rev-parse HEAD; pwd; test ! -e uncommitted.txt",
        12,
        &commit,
    )
    .unwrap();

    assert!(report.passed, "expected pass, got: {report:?}");
    assert_eq!(report.exit_code, Some(0));
    assert!(
        report.output_tail.contains("pr=12"),
        "expected {{pr}} expansion in output, got: {}",
        report.output_tail
    );
    assert!(
        report.output_tail.contains(&commit),
        "expected output to contain commit {commit}, got: {}",
        report.output_tail
    );
    assert!(
        report.output_tail.contains(&wt_path.display().to_string()),
        "expected output to contain {}, got: {}",
        wt_path.display(),
        report.output_tail
    );
    assert!(
        wt_path.exists(),
        "expected reusable worktree {} to remain for reuse",
        wt_path.display()
    );
    assert!(
        !land_worktree_path(&work, 12).exists(),
        "expected no per-pr worktree when reusable lock was available"
    );
    assert!(
        blyte_cli::clean::try_acquire_worktree_lock(&blyte_cli::land::land_check_lock_path(&work))
            .unwrap()
            .is_some(),
        "expected reusable land-check lock to be released"
    );
}

fn relative_path(from: &Path, to: &Path) -> PathBuf {
    let from_parts: Vec<_> = from.components().collect();
    let to_parts: Vec<_> = to.components().collect();
    let common = from_parts
        .iter()
        .zip(&to_parts)
        .take_while(|(a, b)| a == b)
        .count();
    let mut rel = PathBuf::new();
    for _ in common..from_parts.len() {
        rel.push("..");
    }
    for part in &to_parts[common..] {
        rel.push(part.as_os_str());
    }
    rel
}

#[test]
fn check_works_with_relative_root_path() {
    let cwd = std::env::current_dir().unwrap().canonicalize().unwrap();
    let tmp = tempfile::tempdir().unwrap();
    let mut parent = tmp.path().canonicalize().unwrap();
    while parent.components().count() <= cwd.components().count() {
        parent = parent.join("sub");
    }
    let work = parent.join("repo");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-b", "main"]);
    git(&work, &["config", "user.email", "test@example.com"]);
    git(&work, &["config", "user.name", "Test User"]);
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    git(&work, &["add", "README.md"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "initial commit"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);

    let rel_work = relative_path(&cwd, &work);
    assert!(!rel_work.is_absolute());
    assert_ne!(rel_work, Path::new("."));

    let abs_wt_path = blyte_cli::land::land_check_worktree_path(&work);
    let report = run_land_check(&rel_work, "git rev-parse HEAD; pwd", 77, &commit).unwrap();

    assert!(report.passed, "expected pass, got: {report:?}");
    assert_eq!(report.exit_code, Some(0));
    assert!(
        report.output_tail.contains(&commit),
        "expected output to contain commit {commit}, got: {}",
        report.output_tail
    );
    assert!(
        report
            .output_tail
            .contains(&abs_wt_path.display().to_string()),
        "expected output to contain {}, got: {}",
        abs_wt_path.display(),
        report.output_tail
    );
    assert!(abs_wt_path.exists());
    let worktrees = git(&work, &["worktree", "list"]);
    assert!(
        !worktrees.contains("land-77"),
        "expected worktree list not to contain land-77, got:\n{worktrees}"
    );
    assert!(
        !work.join(&rel_work).exists(),
        "stray nested path created at {}",
        work.join(&rel_work).display()
    );
}

#[test]
fn check_failure_reports_exit_code_and_tail_and_removes_worktree() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let wt_path = land_worktree_path(&work, 23);

    let report = run_land_check(&work, "echo out; echo err >&2; exit 3", 23, &commit).unwrap();

    assert_eq!(
        report,
        CheckReport {
            passed: false,
            exit_code: Some(3),
            output_tail: "out\nerr\n".to_string(),
            output_log: work.join(".wt").join("land-23.check.log"),
        }
    );
    assert!(
        !wt_path.exists(),
        "expected {} to be removed after failure",
        wt_path.display()
    );
}

#[test]
fn check_tail_is_bounded() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);

    let cmd = "python3 -c 'import sys; sys.stdout.write(\"a\" * 9990 + \"TAIL_END!\\n\")'";
    let report = run_land_check(&work, cmd, 34, &commit).unwrap();

    assert!(report.passed);
    assert!(
        report.output_tail.len() <= CHECK_OUTPUT_TAIL_BYTES,
        "tail exceeded limit: {} > {}",
        report.output_tail.len(),
        CHECK_OUTPUT_TAIL_BYTES
    );
    assert_eq!(report.output_tail.len(), CHECK_OUTPUT_TAIL_BYTES);
    assert!(
        report.output_tail.ends_with("TAIL_END!\n"),
        "expected tail to end with marker, got tail ending in: {:?}",
        &report.output_tail[report.output_tail.len().saturating_sub(20)..]
    );

    let utf8_cmd = "python3 -c 'import sys; sys.stdout.write(\"€\" * 2000)'";
    let utf8_report = run_land_check(&work, utf8_cmd, 35, &commit).unwrap();
    assert!(utf8_report.passed);
    assert!(utf8_report.output_tail.len() <= CHECK_OUTPUT_TAIL_BYTES);
    assert!(utf8_report.output_tail.len() >= CHECK_OUTPUT_TAIL_BYTES - 3);
    assert!(utf8_report.output_tail.chars().all(|c| c == '€'));
}

#[test]
fn check_signal_termination_reports_none_exit_code_and_removes_worktree() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let wt_path = land_worktree_path(&work, 36);

    let report = run_land_check(&work, "kill -9 $$", 36, &commit).unwrap();

    assert!(!report.passed);
    assert_eq!(report.exit_code, None);
    assert!(!wt_path.exists());
}

#[test]
fn check_refuses_an_existing_worktree_path() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let wt_path = blyte_cli::land::land_check_worktree_path(&work);
    std::fs::create_dir_all(&wt_path).unwrap();

    let err = run_land_check(&work, "true", 45, &commit).unwrap_err();
    assert!(
        err.contains(&wt_path.display().to_string()),
        "expected error to name {}, got: {err}",
        wt_path.display()
    );
    assert!(
        wt_path.exists(),
        "expected pre-existing directory {} to remain untouched",
        wt_path.display()
    );
}

#[test]
fn check_refuses_an_unknown_commit() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let wt_path = land_worktree_path(&work, 56);
    let unknown = "0000000000000000000000000000000000000000";

    let err = run_land_check(&work, "true", 56, unknown).unwrap_err();
    assert!(!err.is_empty());
    assert!(
        !wt_path.exists(),
        "expected no directory at {} after unknown commit error",
        wt_path.display()
    );
}

#[test]
fn merge_passes_squash_and_head_commit() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");

    let args_file = bin_tmp.path().join("gh-merge-args.bin");
    let env_file = bin_tmp.path().join("gh-merge-env.txt");
    let fake_gh = bin_tmp.path().join("gh");
    let script = format!(
        "#!/bin/sh\nprintf '%s\\0' \"$@\" > '{}'\nprintf '%s' \"$GH_PROMPT_DISABLED\" > '{}'\nexit 0\n",
        args_file.display(),
        env_file.display()
    );
    write_executable(&fake_gh, &script);

    let url = "https://github.com/example/repo/pull/42";
    let commit = "1111111111111111111111111111111111111111";
    merge_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url, commit).unwrap();

    assert_eq!(
        read_recorded_args(&args_file),
        vec![
            "pr",
            "merge",
            url,
            "--squash",
            "--match-head-commit",
            commit
        ]
    );
    assert_eq!(std::fs::read_to_string(&env_file).unwrap(), "1");

    let failing_gh = bin_tmp.path().join("gh-fail");
    write_executable(
        &failing_gh,
        "#!/bin/sh\necho 'head commit does not match' >&2\nexit 1\n",
    );
    let err =
        merge_pull_request_with_gh(&work, failing_gh.to_str().unwrap(), url, commit).unwrap_err();
    assert!(
        err.contains("head commit does not match"),
        "expected stderr in error, got: {err}"
    );

    let missing_gh = bin_tmp.path().join("missing-gh");
    let missing_err =
        merge_pull_request_with_gh(&work, missing_gh.to_str().unwrap(), url, commit).unwrap_err();
    assert!(
        missing_err.contains("gh")
            && (missing_err.contains("not installed") || missing_err.contains("not found")),
        "unexpected missing gh error: {missing_err}"
    );

    let auth_gh = bin_tmp.path().join("auth-gh");
    write_executable(
        &auth_gh,
        "#!/bin/sh\necho 'not logged into any GitHub hosts' >&2\nexit 4\n",
    );
    let auth_err =
        merge_pull_request_with_gh(&work, auth_gh.to_str().unwrap(), url, commit).unwrap_err();
    assert!(
        auth_err.contains("not signed in") && auth_err.contains("gh"),
        "unexpected auth error: {auth_err}"
    );
}

#[test]
fn update_fast_forwards_a_clean_default_branch() {
    let (_tmp, bare, work) = setup_repo_with_bare_origin("main");
    let new_sha = push_commit_from_second_clone(&bare, "main", "remote.txt", "from remote\n");

    let msg = update_default_branch(&work, "main").unwrap();

    assert_eq!(git(&work, &["rev-parse", "HEAD"]), new_sha);
    assert_eq!(
        msg,
        format!(
            "fetched origin/main and fast-forwarded main in {}",
            work.display()
        )
    );
}

#[test]
fn update_leaves_another_branch() {
    let (_tmp, bare, work) = setup_repo_with_bare_origin("main");
    git(&work, &["checkout", "-b", "feat/other"]);
    let before_head = git(&work, &["rev-parse", "HEAD"]);
    let new_sha = push_commit_from_second_clone(&bare, "main", "remote.txt", "from remote\n");

    let msg = update_default_branch(&work, "main").unwrap();

    assert_eq!(git(&work, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(git(&work, &["rev-parse", "origin/main"]), new_sha);
    assert_eq!(
        msg,
        format!(
            "fetched origin/main; {} is on feat/other, left as it was",
            work.display()
        )
    );
}

#[test]
fn update_leaves_uncommitted_changes() {
    let (_tmp, bare, work) = setup_repo_with_bare_origin("main");
    let before_head = git(&work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("dirty.txt"), "local change\n").unwrap();
    let new_sha = push_commit_from_second_clone(&bare, "main", "remote.txt", "from remote\n");

    let msg = update_default_branch(&work, "main").unwrap();

    assert_eq!(git(&work, &["rev-parse", "HEAD"]), before_head);
    assert_eq!(git(&work, &["rev-parse", "origin/main"]), new_sha);
    assert_eq!(
        msg,
        format!(
            "fetched origin/main; {} has uncommitted changes, left as it was",
            work.display()
        )
    );
}

#[test]
fn update_reports_fetch_failure() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    git(&work, &["remote", "remove", "origin"]);

    let err = update_default_branch(&work, "main").unwrap_err();
    assert!(
        err.contains("origin") || err.contains("fetch"),
        "expected fetch error, got: {err}"
    );
}

#[test]
fn update_reports_fast_forward_failure_on_diverged_default_branch() {
    let (_tmp, bare, work) = setup_repo_with_bare_origin("main");
    std::fs::write(work.join("local.txt"), "local\n").unwrap();
    git(&work, &["add", "local.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "local commit"]);
    let _remote_sha = push_commit_from_second_clone(&bare, "main", "remote.txt", "remote\n");

    let err = update_default_branch(&work, "main").unwrap_err();
    assert!(
        err.contains("merge --ff-only"),
        "expected ff-only error, got: {err}"
    );
}

#[test]
fn check_is_not_given_the_harness_keys_or_blyte_variables() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);

    std::env::set_var("OPENROUTER_API_KEY", "land-check-key-value");
    std::env::set_var("BLYTE_LAND_CHECK_PROBE", "land-check-probe-value");
    std::env::set_var("BLYTE_SESSION", "land-check-session");

    let report = run_land_check(
        &work,
        "echo key=[$OPENROUTER_API_KEY] probe=[$BLYTE_LAND_CHECK_PROBE] session=[$BLYTE_SESSION]",
        31,
        &commit,
    )
    .unwrap();

    std::env::remove_var("OPENROUTER_API_KEY");
    std::env::remove_var("BLYTE_LAND_CHECK_PROBE");
    std::env::remove_var("BLYTE_SESSION");

    assert_eq!(
        report.output_tail,
        "key=[] probe=[] session=[land-check-session]\n"
    );
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ directory")
        .parent()
        .expect("repository root")
        .to_path_buf()
}

struct LandShFixture {
    _tmp: tempfile::TempDir,
    main_root: PathBuf,
    wt_dir: PathBuf,
    bin_dir: PathBuf,
    log_file: PathBuf,
}

fn setup_land_sh_fixture() -> LandShFixture {
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().canonicalize().unwrap();
    let main_root = base.join("repo");
    let bin_dir = base.join("bin");
    let log_file = base.join("cargo_env.log");
    let pass_script = base.join("pass_test.sh");

    std::fs::create_dir_all(main_root.join("scripts")).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let real_root = repo_root();
    std::fs::copy(
        real_root.join("scripts/land.sh"),
        main_root.join("scripts/land.sh"),
    )
    .unwrap();
    std::fs::copy(
        real_root.join("scripts/test-parallel.py"),
        main_root.join("scripts/test-parallel.py"),
    )
    .unwrap();
    let mut land_perms = std::fs::metadata(main_root.join("scripts/land.sh"))
        .unwrap()
        .permissions();
    land_perms.set_mode(0o755);
    std::fs::set_permissions(main_root.join("scripts/land.sh"), land_perms).unwrap();

    std::fs::write(main_root.join(".gitignore"), ".wt/\n").unwrap();
    std::fs::write(main_root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    git(&main_root, &["init", "-b", "main"]);
    git(&main_root, &["config", "user.email", "test@example.com"]);
    git(&main_root, &["config", "user.name", "Test User"]);
    git(&main_root, &["add", "."]);
    git(&main_root, &["commit", "--no-gpg-sign", "-m", "initial"]);
    let head_sha = git(&main_root, &["rev-parse", "HEAD"]);

    let wt_dir = main_root.join(".wt/land-42");
    git(
        &main_root,
        &[
            "worktree",
            "add",
            "--detach",
            wt_dir.to_str().unwrap(),
            &head_sha,
        ],
    );

    write_executable(
        &pass_script,
        "#!/bin/sh\necho 'test result: ok. 1 passed'\n",
    );

    let gh_json = format!(
        r#"{{"state":"OPEN","isDraft":false,"title":"feat: test land","headRefName":"feat/test","headRefOid":"{head_sha}","baseRefName":"main","mergeable":"MERGEABLE"}}"#
    );
    write_executable(
        &bin_dir.join("gh"),
        &format!("#!/bin/sh\nprintf '%s\\n' '{gh_json}'\n"),
    );
    write_executable(
        &bin_dir.join("jq"),
        "#!/bin/sh\nexec python3 -c 'import json, sys; data = json.load(sys.stdin); key = sys.argv[2].lstrip(\".\"); val = data[key]; print(str(val).lower() if isinstance(val, bool) else val)' \"$@\"\n",
    );
    write_executable(&bin_dir.join("cargo-deny"), "#!/bin/sh\nexit 0\n");
    write_executable(&bin_dir.join("mkdocs"), "#!/bin/sh\nexit 0\n");

    let artifact_json = format!(
        r#"{{"reason":"compiler-artifact","executable":"{}","profile":{{"test":true}},"manifest_path":"{}"}}"#,
        pass_script.display(),
        wt_dir.join("Cargo.toml").display()
    );
    let cargo_stub = format!(
        "#!/bin/sh\nset -eu\nprintf '%s\\t%s\\n' \"$1\" \"${{CARGO_TARGET_DIR:-}}\" >> '{}'\nif [ \"$1\" = \"clippy\" ] && [ -n \"${{CARGO_TARGET_DIR:-}}\" ]; then\n  mkdir -p \"$CARGO_TARGET_DIR\"\n  printf 'warm\\n' > \"$CARGO_TARGET_DIR/warm.marker\"\nfi\nif [ \"$1\" = \"test\" ]; then\n  printf '%s\\n' '{}'\n  printf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\nfi\nexit 0\n",
        log_file.display(),
        artifact_json
    );
    write_executable(&bin_dir.join("cargo"), &cargo_stub);

    LandShFixture {
        _tmp: tmp,
        main_root,
        wt_dir,
        bin_dir,
        log_file,
    }
}

fn run_land_sh_check(
    fixture: &LandShFixture,
    cwd: &Path,
    cargo_target_dir: Option<&str>,
) -> std::process::Output {
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![fixture.bin_dir.clone()];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).expect("join PATH");

    let mut cmd = Command::new("bash");
    cmd.args(["scripts/land.sh", "--check", "42"])
        .current_dir(cwd)
        .env("PATH", joined_path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("BLYTE_LAND_TREE_VERIFIED");
    match cargo_target_dir {
        Some(val) => {
            cmd.env("CARGO_TARGET_DIR", val);
        }
        None => {
            cmd.env_remove("CARGO_TARGET_DIR");
        }
    }
    cmd.output().expect("run scripts/land.sh")
}

fn read_cargo_env_log(path: &Path) -> Vec<(String, String)> {
    std::fs::read_to_string(path)
        .expect("read cargo_env.log")
        .lines()
        .map(|line| {
            let (cmd, target) = line.split_once('\t').expect("tab-delimited cargo log");
            (cmd.to_string(), target.to_string())
        })
        .collect()
}

#[test]
fn land_sh_defaults_cargo_target_dir_when_unset_or_empty() {
    let fixture = setup_land_sh_fixture();
    let expected_target = fixture
        .main_root
        .join(".wt/land-target")
        .to_string_lossy()
        .into_owned();

    let out = run_land_sh_check(&fixture, &fixture.wt_dir, None);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let entries = read_cargo_env_log(&fixture.log_file);
    let cmds: Vec<&str> = entries.iter().map(|(c, _)| c.as_str()).collect();
    assert_eq!(cmds, vec!["deny", "fmt", "clippy", "test", "doc"]);
    for (cmd, target) in &entries {
        assert_eq!(
            target, &expected_target,
            "unexpected CARGO_TARGET_DIR for cargo {cmd}"
        );
    }
    assert!(fixture
        .main_root
        .join(".wt/land-target/warm.marker")
        .exists());

    std::fs::remove_file(&fixture.log_file).unwrap();
    let empty_out = run_land_sh_check(&fixture, &fixture.wt_dir, Some(""));
    let empty_stdout = String::from_utf8_lossy(&empty_out.stdout);
    let empty_stderr = String::from_utf8_lossy(&empty_out.stderr);
    assert_eq!(
        empty_out.status.code(),
        Some(0),
        "stdout: {empty_stdout}\nstderr: {empty_stderr}"
    );
    let empty_entries = read_cargo_env_log(&fixture.log_file);
    assert_eq!(
        empty_entries
            .iter()
            .map(|(c, _)| c.as_str())
            .collect::<Vec<_>>(),
        vec!["deny", "fmt", "clippy", "test", "doc"]
    );
    for (cmd, target) in &empty_entries {
        assert_eq!(
            target, &expected_target,
            "unexpected CARGO_TARGET_DIR with empty env for cargo {cmd}"
        );
    }

    std::fs::remove_file(&fixture.log_file).unwrap();
    let main_out = run_land_sh_check(&fixture, &fixture.main_root, None);
    let main_stdout = String::from_utf8_lossy(&main_out.stdout);
    let main_stderr = String::from_utf8_lossy(&main_out.stderr);
    assert_eq!(
        main_out.status.code(),
        Some(0),
        "stdout: {main_stdout}\nstderr: {main_stderr}"
    );
}

#[test]
fn land_sh_preserves_explicit_cargo_target_dir() {
    let fixture = setup_land_sh_fixture();
    let custom_dir = fixture
        .main_root
        .parent()
        .unwrap()
        .join("custom-cargo-target");
    let custom_str = custom_dir.to_string_lossy().into_owned();

    let out = run_land_sh_check(&fixture, &fixture.wt_dir, Some(&custom_str));
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let entries = read_cargo_env_log(&fixture.log_file);
    let cmds: Vec<&str> = entries.iter().map(|(c, _)| c.as_str()).collect();
    assert_eq!(cmds, vec!["deny", "fmt", "clippy", "test", "doc"]);
    for (cmd, target) in &entries {
        assert_eq!(
            target, &custom_str,
            "expected explicit CARGO_TARGET_DIR for cargo {cmd}"
        );
    }
    assert!(custom_dir.join("warm.marker").exists());
    assert!(!fixture.main_root.join(".wt/land-target").exists());
}

#[test]
fn check_reuses_land_check_worktree_preserving_ignored_artifacts() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    std::fs::write(work.join(".gitignore"), "target/\n").unwrap();
    git(&work, &["add", ".gitignore"]);
    git(
        &work,
        &["commit", "--no-gpg-sign", "-m", "chore: ignore target"],
    );
    let commit1 = git(&work, &["rev-parse", "HEAD"]);

    let report1 = run_land_check(&work, "git rev-parse HEAD; pwd", 101, &commit1).unwrap();
    assert!(report1.passed);

    let wt_path = blyte_cli::land::land_check_worktree_path(&work);
    let target_stamp = wt_path.join("target/cached.bin");
    std::fs::create_dir_all(target_stamp.parent().unwrap()).unwrap();
    std::fs::write(&target_stamp, "warm\n").unwrap();
    let untracked = wt_path.join("stray.tmp");
    std::fs::write(&untracked, "dirty\n").unwrap();

    std::fs::write(work.join("second.txt"), "two\n").unwrap();
    git(&work, &["add", "second.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "feat: second"]);
    let commit2 = git(&work, &["rev-parse", "HEAD"]);

    let report2 = run_land_check(&work, "git rev-parse HEAD; pwd", 102, &commit2).unwrap();
    assert!(report2.passed);
    assert!(report2.output_tail.contains(&commit2));
    assert!(report2.output_tail.contains(&wt_path.display().to_string()));
    assert!(
        target_stamp.is_file(),
        "expected ignored build artifact to persist in reused .wt/land-check"
    );
    assert!(
        !untracked.exists(),
        "expected untracked file to be cleaned in reused .wt/land-check"
    );
}

#[test]
fn check_waits_for_land_check_lock_and_reuses_land_check_worktree() {
    use std::time::{Duration, Instant};

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let lock_path = blyte_cli::land::land_check_lock_path(&work);
    let guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("should acquire land-check lock");

    let work_clone = work.clone();
    let commit_clone = commit.clone();
    let handle = std::thread::spawn(move || {
        run_land_check(&work_clone, "git rev-parse HEAD; pwd", 88, &commit_clone)
    });

    let wait_probe = Instant::now() + Duration::from_millis(120);
    while Instant::now() < wait_probe {
        assert!(
            !handle.is_finished(),
            "run_land_check must wait while land-check.lock is held"
        );
        assert!(
            !land_worktree_path(&work, 88).exists(),
            "must not create ephemeral fallback worktree while waiting for land-check.lock"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    drop(guard);

    let report = handle.join().unwrap().unwrap();
    let wt_path = blyte_cli::land::land_check_worktree_path(&work);
    assert!(report.passed);
    assert!(
        report.output_tail.contains(&wt_path.display().to_string()),
        "expected reusable worktree {}, got: {}",
        wt_path.display(),
        report.output_tail
    );
    assert!(
        !land_worktree_path(&work, 88).exists(),
        "expected no per-pr ephemeral worktree"
    );
    assert!(
        blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
            .unwrap()
            .is_some(),
        "expected reusable land-check lock to be released"
    );
}

#[test]
fn concurrent_run_land_check_calls_serialize_and_reuse_land_check_worktree() {
    use std::time::{Duration, Instant};

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit1 = git(&work, &["rev-parse", "HEAD"]);
    std::fs::write(work.join("second.txt"), "two\n").unwrap();
    git(&work, &["add", "second.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "feat: second"]);
    let commit2 = git(&work, &["rev-parse", "HEAD"]);

    std::fs::create_dir_all(work.join(".wt")).unwrap();
    let entered1 = work.join(".wt/entered-201");
    let release1 = work.join(".wt/release-201");
    let entered2 = work.join(".wt/entered-202");
    let overlap_file = work.join(".wt/overlap-detected");
    let active_file = work.join(".wt/active-check");

    let cmd1 = format!(
        "python3 -u -c 'import os, pathlib, subprocess, sys, time\nactive = pathlib.Path({active:?})\nif active.exists():\n    pathlib.Path({overlap:?}).write_text(\"overlap1\\n\")\nactive.write_text(\"201\")\npathlib.Path({entered:?}).write_text(\"entered\\n\")\ndeadline = time.time() + 30\nwhile not pathlib.Path({release:?}).exists() and time.time() < deadline:\n    time.sleep(0.02)\nhead = subprocess.check_output([\"git\", \"rev-parse\", \"HEAD\"], text=True).strip()\nprint(\"HEAD=\" + head)\nprint(\"PWD=\" + os.getcwd())\nactive.unlink()\n'",
        active = active_file.to_string_lossy(),
        overlap = overlap_file.to_string_lossy(),
        entered = entered1.to_string_lossy(),
        release = release1.to_string_lossy(),
    );
    let cmd2 = format!(
        "python3 -u -c 'import os, pathlib, subprocess\nactive = pathlib.Path({active:?})\nif active.exists():\n    pathlib.Path({overlap:?}).write_text(\"overlap2\\n\")\nactive.write_text(\"202\")\npathlib.Path({entered:?}).write_text(\"entered\\n\")\nhead = subprocess.check_output([\"git\", \"rev-parse\", \"HEAD\"], text=True).strip()\nprint(\"HEAD=\" + head)\nprint(\"PWD=\" + os.getcwd())\nactive.unlink()\n'",
        active = active_file.to_string_lossy(),
        overlap = overlap_file.to_string_lossy(),
        entered = entered2.to_string_lossy(),
    );

    let work1 = work.clone();
    let c1 = commit1.clone();
    let h1 = std::thread::spawn(move || run_land_check(&work1, &cmd1, 201, &c1));

    let deadline = Instant::now() + Duration::from_secs(20);
    while !entered1.exists() {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for first land check to enter"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let work2 = work.clone();
    let c2 = commit2.clone();
    let h2 = std::thread::spawn(move || run_land_check(&work2, &cmd2, 202, &c2));

    let probe_deadline = Instant::now() + Duration::from_millis(150);
    while Instant::now() < probe_deadline {
        assert!(
            !entered2.exists(),
            "second land check must not start while first holds land-check.lock"
        );
        assert!(
            !land_worktree_path(&work, 202).exists(),
            "second land check must wait for .wt/land-check instead of creating .wt/land-202"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    std::fs::write(&release1, "go\n").unwrap();

    let report1 = h1.join().unwrap().unwrap();
    let report2 = h2.join().unwrap().unwrap();
    let wt_path = blyte_cli::land::land_check_worktree_path(&work);

    assert!(
        !overlap_file.exists(),
        "concurrent land checks overlapped: {:?}",
        std::fs::read_to_string(&overlap_file)
    );
    assert!(report1.passed, "first check failed: {report1:?}");
    assert!(report2.passed, "second check failed: {report2:?}");
    assert!(report1.output_tail.contains(&format!("HEAD={commit1}")));
    assert!(report2.output_tail.contains(&format!("HEAD={commit2}")));
    assert!(report1.output_tail.contains(&wt_path.display().to_string()));
    assert!(report2.output_tail.contains(&wt_path.display().to_string()));
    assert!(!land_worktree_path(&work, 201).exists());
    assert!(!land_worktree_path(&work, 202).exists());
    assert!(
        blyte_cli::clean::try_acquire_worktree_lock(&blyte_cli::land::land_check_lock_path(&work))
            .unwrap()
            .is_some(),
        "land-check lock must be released after both checks finish"
    );
}

#[test]
fn clean_keeps_locked_land_check_and_base_check_worktrees() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);

    let land_wt = blyte_cli::land::land_check_worktree_path(&work);
    let base_wt = work.join(".wt/base-check");
    git(
        &work,
        &[
            "worktree",
            "add",
            "--detach",
            land_wt.to_str().unwrap(),
            &commit,
        ],
    );
    git(
        &work,
        &[
            "worktree",
            "add",
            "--detach",
            base_wt.to_str().unwrap(),
            &commit,
        ],
    );

    let _land_lock =
        blyte_cli::clean::try_acquire_worktree_lock(&blyte_cli::land::land_check_lock_path(&work))
            .unwrap()
            .expect("land lock");
    let _base_lock = blyte_cli::clean::try_acquire_worktree_lock(&work.join(".wt/base-check.lock"))
        .unwrap()
        .expect("base lock");

    blyte_cli::clean::clean_repo_with_options(&work, 0, false, None, true, 0, Some(Ok(Vec::new())));

    assert!(
        land_wt.is_dir(),
        "locked .wt/land-check must not be removed"
    );
    assert!(
        base_wt.is_dir(),
        "locked .wt/base-check must not be removed"
    );
}

#[test]
fn land_sh_skips_duplicate_fmt_lint_tests_when_tree_verified() {
    let fixture = setup_land_sh_fixture();
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![fixture.bin_dir.clone()];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).expect("join PATH");

    let mkdocs_log = fixture.main_root.parent().unwrap().join("mkdocs.log");
    let gh_log = fixture.main_root.parent().unwrap().join("gh.log");
    let head_sha = git(&fixture.main_root, &["rev-parse", "HEAD"]);
    let gh_json = format!(
        r#"{{"state":"OPEN","isDraft":false,"title":"feat(land): skip dupes","headRefName":"feat/test","headRefOid":"{head_sha}","baseRefName":"main","mergeable":"MERGEABLE"}}"#
    );
    write_executable(
        &fixture.bin_dir.join("mkdocs"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexit 0\n",
            mkdocs_log.display()
        ),
    );
    write_executable(
        &fixture.bin_dir.join("gh"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nprintf '%s\\n' '{gh_json}'\n",
            gh_log.display()
        ),
    );

    let out = Command::new("bash")
        .args(["scripts/land.sh", "--check", "42"])
        .current_dir(&fixture.wt_dir)
        .env("PATH", joined_path)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("BLYTE_LAND_TREE_VERIFIED", "1")
        .output()
        .expect("run scripts/land.sh with BLYTE_LAND_TREE_VERIFIED=1");

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let entries = read_cargo_env_log(&fixture.log_file);
    let cmds: Vec<&str> = entries.iter().map(|(c, _)| c.as_str()).collect();
    assert_eq!(cmds, vec!["deny", "doc"]);
    assert!(gh_log.is_file(), "expected pull request title check to run");
    assert!(
        mkdocs_log.is_file(),
        "expected mkdocs build --strict to run"
    );
}

#[test]
fn land_records_passed_trees_and_sets_tree_verified_only_when_workspace_covered() {
    let (_tmp, bare, work) = setup_repo_with_bare_origin("main");
    let full_gate = "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings\npython3 scripts/test-changed.py";
    std::fs::write(
        work.join("blyte.toml"),
        format!("[dispatch]\ngate = {:?}\n", full_gate),
    )
    .unwrap();
    git(&work, &["add", "-f", "blyte.toml"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "chore: config"]);
    git(&work, &["push", "origin", "main"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let tree = blyte_cli::passed_trees::tree_of(&work, &commit).unwrap();
    let gate_key =
        blyte_cli::passed_trees::check_key(full_gate, &std::collections::BTreeMap::new());
    let now = blyte_cli::passed_trees::now_secs();

    assert!(!blyte_cli::land::tree_verified_for_land(&work, &commit));

    let dot_git = work.join(".git");
    blyte_cli::passed_trees::record_passed_in_main(&work, Some(&dot_git), &tree, &gate_key)
        .unwrap();
    assert!(
        !blyte_cli::land::tree_verified_for_land(&work, &commit),
        "partial package-only gate without workspace marker must not mark tree verified"
    );

    let report_unverified = run_land_check(
        &work,
        "printf 'verified=[%s]\\n' \"${BLYTE_LAND_TREE_VERIFIED:-}\"",
        201,
        &commit,
    )
    .unwrap();
    assert!(report_unverified.passed);
    assert_eq!(report_unverified.output_tail, "verified=[]\n");

    assert!(
        blyte_cli::passed_trees::has_passed_in_main(
            &work,
            &tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
            now
        )
        .unwrap(),
        "passing land check must record workspace passed tree"
    );
    assert!(
        blyte_cli::passed_trees::has_passed_in_main(&work, &tree, &gate_key, now).unwrap(),
        "passing land check must record dispatch gate passed tree"
    );
    assert!(blyte_cli::land::tree_verified_for_land(&work, &commit));

    let report_verified = run_land_check(
        &work,
        "printf 'verified=[%s]\\n' \"${BLYTE_LAND_TREE_VERIFIED:-}\"",
        202,
        &commit,
    )
    .unwrap();
    assert!(report_verified.passed);
    assert_eq!(report_verified.output_tail, "verified=[1]\n");

    let new_sha = push_commit_from_second_clone(&bare, "main", "remote_land.txt", "landed\n");
    let _ = update_default_branch(&work, "main").unwrap();
    let new_tree = blyte_cli::passed_trees::tree_of(&work, &new_sha).unwrap();
    assert!(
        blyte_cli::passed_trees::has_passed_in_main(
            &work,
            &new_tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
            now
        )
        .unwrap(),
        "update_default_branch must record passed tree for fast-forwarded HEAD"
    );
}

#[test]
fn tree_verified_for_land_requires_fmt_clippy_and_workspace_tests() {
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo clippy --workspace"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo doc --workspace"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check\ncargo test --workspace --all-targets"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo clippy --all-targets -- -D warnings\ncargo test --workspace --all-targets"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings\ncargo test --workspace"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings\npython3 scripts/test-changed.py"
    ));
    assert!(blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings\ncargo test --workspace --all-targets"
    ));
    assert!(blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check && cargo clippy --all-targets -- -D warnings && python3 scripts/test-parallel.py -- --workspace --all-targets"
    ));

    for incomplete_gate in [
        "cargo fmt --all --check\npython3 scripts/test-changed.py",
        "cargo clippy --all-targets -- -D warnings\npython3 scripts/test-changed.py",
        "cargo clippy --workspace",
        "cargo doc --workspace",
    ] {
        let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
        std::fs::write(
            work.join("blyte.toml"),
            format!("[dispatch]\ngate = {:?}\n", incomplete_gate),
        )
        .unwrap();
        git(&work, &["add", "-f", "blyte.toml"]);
        git(&work, &["commit", "--no-gpg-sign", "-m", "chore: config"]);
        let commit = git(&work, &["rev-parse", "HEAD"]);
        let tree = blyte_cli::passed_trees::tree_of(&work, &commit).unwrap();
        let gate_key =
            blyte_cli::passed_trees::check_key(incomplete_gate, &std::collections::BTreeMap::new());
        let dot_git = work.join(".git");
        blyte_cli::passed_trees::record_passed_in_main(&work, Some(&dot_git), &tree, &gate_key)
            .unwrap();
        blyte_cli::passed_trees::record_passed_in_main(
            &work,
            Some(&dot_git),
            &tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
        )
        .unwrap();
        assert!(
            !blyte_cli::land::tree_verified_for_land(&work, &commit),
            "incomplete gate {incomplete_gate:?} must never mark tree verified for land"
        );
    }
}

#[test]
fn resolve_main_checkout_and_record_land_passed_error_when_main_checkout_missing() {
    let non_git = tempfile::tempdir().unwrap();
    let err = blyte_cli::land::resolve_main_checkout(non_git.path())
        .expect_err("non-git directory must fail to resolve main checkout");
    assert!(
        err.contains("cannot resolve main checkout"),
        "unexpected error: {err}"
    );
    let rec_err = blyte_cli::land::record_land_passed(non_git.path(), "HEAD")
        .expect_err("non-git directory must fail record_land_passed");
    assert!(
        rec_err.contains("HEAD^{tree}"),
        "unexpected record_land_passed error: {rec_err}"
    );

    let (tmp, bare, _work) = setup_repo_with_bare_origin("main");
    let bare_wt = tmp.path().join("bare-linked-wt");
    git(
        &bare,
        &["worktree", "add", bare_wt.to_str().unwrap(), "main"],
    );
    let bare_err = blyte_cli::land::resolve_main_checkout(&bare_wt)
        .expect_err("linked worktree of bare repo must fail to resolve main checkout");
    assert!(
        bare_err.contains("main checkout"),
        "unexpected error for bare-repo worktree: {bare_err}"
    );
    let bare_rec_err = blyte_cli::land::record_land_passed(&bare_wt, "HEAD")
        .expect_err("record_land_passed must fail when main checkout cannot be resolved");
    assert!(
        bare_rec_err.contains("main checkout"),
        "unexpected error for bare-repo record_land_passed: {bare_rec_err}"
    );
}

#[test]
fn test_changed_record_workspace_passed_is_read_by_passed_trees_and_land() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let full_gate = "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings\npython3 scripts/test-changed.py";
    std::fs::write(
        work.join("blyte.toml"),
        format!("[dispatch]\ngate = {:?}\n", full_gate),
    )
    .unwrap();
    git(&work, &["add", "-f", "blyte.toml"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "chore: config"]);
    std::fs::create_dir_all(work.join(".wt")).unwrap();

    let wt_dir = work.join(".wt").join("linked-check");
    git(
        &work,
        &[
            "worktree",
            "add",
            "-b",
            "feat/linked",
            wt_dir.to_str().unwrap(),
            "HEAD",
        ],
    );

    let commit = git(&wt_dir, &["rev-parse", "HEAD"]);
    let tree = blyte_cli::passed_trees::tree_of(&wt_dir, &commit).unwrap();
    let gate_key =
        blyte_cli::passed_trees::check_key(full_gate, &std::collections::BTreeMap::new());
    let dot_git = work.join(".git");
    blyte_cli::passed_trees::record_passed_in_main(&work, Some(&dot_git), &tree, &gate_key)
        .unwrap();

    assert!(!blyte_cli::land::tree_verified_for_land(&wt_dir, &commit));

    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .join("scripts/test-changed.py");
    let py_call = r#"
import importlib.util, pathlib, sys
spec = importlib.util.spec_from_file_location("test_changed", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
mod.record_workspace_passed(pathlib.Path(sys.argv[2]))
"#;

    std::fs::write(wt_dir.join("dirty.txt"), "uncommitted\n").unwrap();
    let dirty_out = Command::new("python3")
        .args([
            "-B",
            "-c",
            py_call,
            script.to_str().unwrap(),
            wt_dir.to_str().unwrap(),
        ])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(dirty_out.status.success());
    let now = blyte_cli::passed_trees::now_secs();
    assert!(
        !blyte_cli::passed_trees::has_passed(
            &wt_dir,
            &tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
            now
        )
        .unwrap(),
        "dirty worktree must not record workspace passed marker"
    );

    std::fs::remove_file(wt_dir.join("dirty.txt")).unwrap();
    let clean_out = Command::new("python3")
        .args([
            "-B",
            "-c",
            py_call,
            script.to_str().unwrap(),
            wt_dir.to_str().unwrap(),
        ])
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .unwrap();
    assert!(
        clean_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&clean_out.stderr)
    );

    assert!(
        blyte_cli::passed_trees::has_passed(
            &wt_dir,
            &tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
            now
        )
        .unwrap(),
        "passed_trees::has_passed must read file written by scripts/test-changed.py"
    );
    assert!(
        blyte_cli::passed_trees::has_passed(
            &work,
            &tree,
            blyte_cli::land::WORKSPACE_PASSED_KEY,
            now
        )
        .unwrap(),
        "main checkout must see workspace marker recorded from linked worktree"
    );
    assert!(
        blyte_cli::land::tree_verified_for_land(&wt_dir, &commit),
        "tree_verified_for_land must activate after record_workspace_passed"
    );
    assert!(blyte_cli::land::tree_verified_for_land(&work, &commit));
}

#[test]
fn run_land_check_strips_inherited_tree_verified_when_tree_is_unverified() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    assert!(!blyte_cli::land::tree_verified_for_land(&work, &commit));

    struct RestoreEnv {
        prev: Option<std::ffi::OsString>,
    }
    impl Drop for RestoreEnv {
        fn drop(&mut self) {
            match &self.prev {
                Some(v) => std::env::set_var(blyte_cli::land::LAND_TREE_VERIFIED_ENV, v),
                None => std::env::remove_var(blyte_cli::land::LAND_TREE_VERIFIED_ENV),
            }
        }
    }
    let _restore = RestoreEnv {
        prev: std::env::var_os(blyte_cli::land::LAND_TREE_VERIFIED_ENV),
    };
    std::env::set_var(blyte_cli::land::LAND_TREE_VERIFIED_ENV, "1");

    let report = run_land_check(
        &work,
        "printf 'verified=[%s]\\n' \"${BLYTE_LAND_TREE_VERIFIED:-}\"",
        205,
        &commit,
    )
    .unwrap();
    assert!(report.passed);
    assert_eq!(
        report.output_tail, "verified=[]\n",
        "inherited BLYTE_LAND_TREE_VERIFIED=1 must be stripped when tree_verified is false"
    );
}

#[test]
fn gate_clippy_rejects_package_scoped_flags() {
    assert!(!blyte_cli::land::gate_covers_fmt_and_clippy(
        "cargo fmt --all --check\ncargo clippy -p blyte --all-targets -- -D warnings"
    ));
    assert!(!blyte_cli::land::gate_covers_fmt_and_clippy(
        "cargo fmt --all --check\ncargo clippy --package blyte --all-targets -- -D warnings"
    ));
    assert!(!blyte_cli::land::gate_covers_fmt_and_clippy(
        "cargo fmt --all --check\ncargo clippy --package=blyte --all-targets -- -D warnings"
    ));
    assert!(!blyte_cli::land::gate_covers_workspace(
        "cargo fmt --all --check\ncargo clippy -p blyte --all-targets -- -D warnings\ncargo test --workspace --all-targets"
    ));
    assert!(blyte_cli::land::gate_covers_fmt_and_clippy(
        "cargo fmt --all --check\ncargo clippy --all-targets -- -D warnings"
    ));
}

#[test]
fn parse_land_check_timeout_defaults_parses_and_rejects_invalid_values() {
    use std::time::Duration;

    assert_eq!(
        blyte_cli::land::parse_land_check_timeout(None).unwrap(),
        Duration::from_secs(blyte_cli::land::DEFAULT_LAND_CHECK_TIMEOUT_SECS)
    );
    assert_eq!(
        blyte_cli::land::parse_land_check_timeout(Some("   ")).unwrap(),
        Duration::from_secs(blyte_cli::land::DEFAULT_LAND_CHECK_TIMEOUT_SECS)
    );
    assert_eq!(
        blyte_cli::land::parse_land_check_timeout(Some("45")).unwrap(),
        Duration::from_secs(45)
    );
    assert!(blyte_cli::land::parse_land_check_timeout(Some("0")).is_err());
    assert!(blyte_cli::land::parse_land_check_timeout(Some("-5")).is_err());
    assert!(blyte_cli::land::parse_land_check_timeout(Some("not-a-number")).is_err());
}

#[test]
fn run_land_check_runs_dispatch_setup_and_exports_dispatch_env() {
    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    std::fs::write(
        work.join("blyte.toml"),
        r#"[dispatch]
setup = "echo \"setup_ok|$BLYTE_MAIN_CHECKOUT|$CUSTOM_LAND_VAR\" > setup_marker.txt"

[dispatch.env]
CUSTOM_LAND_VAR = "from-dispatch-env"
CARGO_BUILD_JOBS = "2"
RUSTC_WRAPPER = "custom-wrapper-from-dispatch"
"#,
    )
    .unwrap();
    git(&work, &["add", "-f", "blyte.toml"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "chore: config"]);
    let commit1 = git(&work, &["rev-parse", "HEAD"]);

    let report1 = run_land_check(
        &work,
        "cat setup_marker.txt; echo \"check_env=$CUSTOM_LAND_VAR|jobs=$CARGO_BUILD_JOBS|wrapper=$RUSTC_WRAPPER\"",
        301,
        &commit1,
    )
    .unwrap();
    assert!(report1.passed, "expected pass, got: {report1:?}");
    let expected_setup_line = format!("setup_ok|{}|from-dispatch-env", work.display());
    assert!(
        report1.output_tail.contains(&expected_setup_line),
        "expected setup marker line {expected_setup_line:?}, got: {}",
        report1.output_tail
    );
    assert!(
        report1
            .output_tail
            .contains("check_env=from-dispatch-env|jobs=2|wrapper=custom-wrapper-from-dispatch"),
        "expected exported [dispatch].env values, got: {}",
        report1.output_tail
    );
    assert!(
        blyte_cli::land::land_check_setup_log_path(&work, 301).is_file(),
        "expected setup log to be written"
    );

    std::fs::write(work.join("second.txt"), "second\n").unwrap();
    git(&work, &["add", "second.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "feat: second"]);
    let commit2 = git(&work, &["rev-parse", "HEAD"]);

    let report2 = run_land_check(
        &work,
        "cat setup_marker.txt; echo \"check_env=$CUSTOM_LAND_VAR\"",
        302,
        &commit2,
    )
    .unwrap();
    assert!(
        report2.passed,
        "expected reused worktree pass, got: {report2:?}"
    );
    assert!(
        report2.output_tail.contains(&expected_setup_line),
        "expected setup to re-establish marker in reused worktree, got: {}",
        report2.output_tail
    );

    std::fs::write(
        work.join("blyte.toml"),
        "[dispatch]\nsetup = \"echo broken-setup >&2; exit 7\"\n",
    )
    .unwrap();
    git(&work, &["add", "-f", "blyte.toml"]);
    git(
        &work,
        &["commit", "--no-gpg-sign", "-m", "chore: bad setup"],
    );
    let bad_commit = git(&work, &["rev-parse", "HEAD"]);

    let lock_path = blyte_cli::land::land_check_lock_path(&work);
    let setup_err = run_land_check(&work, "true", 303, &bad_commit).unwrap_err();
    assert!(
        setup_err.contains("setup failed") && setup_err.contains("broken-setup"),
        "expected setup failure message, got: {setup_err}"
    );
    assert!(
        blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
            .unwrap()
            .is_some(),
        "reusable land-check lock must be released when setup fails"
    );
}

#[test]
fn run_land_check_streams_to_log_with_bounded_tail() {
    use std::time::{Duration, Instant};

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let release_file = work.join(".wt/release-stream-check");
    std::fs::create_dir_all(work.join(".wt")).unwrap();
    let log_path = blyte_cli::land::land_check_log_path(&work, 304);

    let cmd = format!(
        "python3 -u -c 'import os, sys, time\nsys.stdout.write(\"STREAM_LIVE_MARKER\\n\")\nsys.stdout.flush()\ndeadline = time.time() + 30\nwhile not os.path.exists({:?}) and time.time() < deadline:\n    time.sleep(0.02)\nsys.stdout.write(\"x\" * 100000 + \"\\nFINAL_BOUNDED_MARKER\\n\")\nsys.stdout.flush()'",
        release_file.to_string_lossy()
    );

    let work_clone = work.clone();
    let commit_clone = commit.clone();
    let handle = std::thread::spawn(move || run_land_check(&work_clone, &cmd, 304, &commit_clone));

    let deadline = Instant::now() + Duration::from_secs(25);
    let mut saw_live_before_exit = false;
    while Instant::now() < deadline {
        if let Ok(contents) = std::fs::read_to_string(&log_path) {
            if contents.contains("STREAM_LIVE_MARKER") {
                saw_live_before_exit = !handle.is_finished();
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    std::fs::write(&release_file, "go\n").unwrap();
    let report = handle.join().unwrap().unwrap();

    assert!(
        saw_live_before_exit,
        "expected STREAM_LIVE_MARKER to be streamed to {} before check exited",
        log_path.display()
    );
    assert!(report.passed);
    assert!(
        report.output_tail.len() <= CHECK_OUTPUT_TAIL_BYTES,
        "tail must be bounded to {CHECK_OUTPUT_TAIL_BYTES} bytes, got {}",
        report.output_tail.len()
    );
    assert!(!report.output_tail.contains("STREAM_LIVE_MARKER"));
    assert!(report.output_tail.contains("FINAL_BOUNDED_MARKER"));

    let full_log = std::fs::read_to_string(&report.output_log).unwrap();
    assert!(full_log.len() > 100_000);
    assert!(full_log.contains("STREAM_LIVE_MARKER"));
    assert!(full_log.contains("FINAL_BOUNDED_MARKER"));
}

#[test]
fn run_land_check_kills_hung_process_group_on_timeout_and_releases_lock() {
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    let commit = git(&work, &["rev-parse", "HEAD"]);
    let pid_file = work.join(".wt/hung-grandchild.pid");
    std::fs::create_dir_all(work.join(".wt")).unwrap();

    let cmd = format!(
        "echo HUNG_CHECK_OUTPUT_LINE; sleep 60 & echo $! > '{}'; wait",
        pid_file.display()
    );
    let started = Instant::now();
    let err = blyte_cli::land::run_land_check_with_timeout(
        &work,
        &cmd,
        305,
        &commit,
        Duration::from_millis(300),
    )
    .unwrap_err();
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(30),
        "timed-out land check should not wait for 60s child sleep, took {elapsed:?}"
    );
    assert!(
        err.contains("timed out"),
        "expected timeout error, got: {err}"
    );
    assert!(
        err.contains(blyte_cli::land::LAND_CHECK_TIMEOUT_ENV),
        "expected error to mention {}, got: {err}",
        blyte_cli::land::LAND_CHECK_TIMEOUT_ENV
    );
    assert!(
        err.contains("HUNG_CHECK_OUTPUT_LINE"),
        "expected streamed tail in timeout error, got: {err}"
    );
    assert!(
        blyte_cli::clean::try_acquire_worktree_lock(&blyte_cli::land::land_check_lock_path(&work))
            .unwrap()
            .is_some(),
        "reusable land-check lock must be released after timeout"
    );

    let pid_text = std::fs::read_to_string(&pid_file).expect("grandchild pid file should exist");
    let pid: i32 = pid_text.trim().parse().expect("valid grandchild pid");
    let still_alive = Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(
        !still_alive,
        "grandchild process {pid} must be terminated when process group times out"
    );

    let lock_path = blyte_cli::land::land_check_lock_path(&work);
    let _held = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("should acquire land-check lock");
    let lock_wait_err = blyte_cli::land::run_land_check_with_timeout(
        &work,
        "true",
        306,
        &commit,
        Duration::from_millis(200),
    )
    .unwrap_err();
    assert!(
        lock_wait_err.contains("timed out")
            && lock_wait_err.contains("waiting for another landing operation"),
        "expected lock-wait timeout error, got: {lock_wait_err}"
    );
    assert!(
        !land_worktree_path(&work, 306).exists(),
        "no ephemeral worktree must be created when waiting for land-check lock times out"
    );
}

#[test]
fn run_land_check_errors_when_main_checkout_cannot_be_resolved() {
    let (tmp, bare, _work) = setup_repo_with_bare_origin("main");
    let bare_wt = tmp.path().join("bare-linked-wt");
    git(
        &bare,
        &["worktree", "add", bare_wt.to_str().unwrap(), "main"],
    );
    git(&bare_wt, &["config", "user.email", "test@example.com"]);
    git(&bare_wt, &["config", "user.name", "Test User"]);
    std::fs::write(
        bare_wt.join("blyte.toml"),
        "[dispatch]\nsetup = \"touch setup_should_not_run.txt\"\n",
    )
    .unwrap();
    git(&bare_wt, &["add", "-f", "blyte.toml"]);
    git(
        &bare_wt,
        &["commit", "--no-gpg-sign", "-m", "chore: config"],
    );
    let commit = git(&bare_wt, &["rev-parse", "HEAD"]);

    let err = run_land_check(&bare_wt, "touch check_should_not_run.txt", 307, &commit)
        .expect_err("linked worktree of bare repo must fail run_land_check");
    assert!(
        err.contains("cannot resolve main checkout") && err.contains("has no main checkout"),
        "expected missing main checkout error, got: {err}"
    );
    assert!(
        err.contains(&bare_wt.display().to_string()) && !err.contains(".wt/land-check"),
        "expected main checkout error for root before creating worktree, got: {err}"
    );
    let reusable_wt = bare_wt.join(".wt/land-check");
    assert!(
        !reusable_wt.exists(),
        "reusable worktree must not be created when main checkout cannot be resolved"
    );
    assert!(
        !reusable_wt.join("setup_should_not_run.txt").exists(),
        "setup must not run when main checkout cannot be resolved"
    );
    assert!(
        !reusable_wt.join("check_should_not_run.txt").exists(),
        "check command must not run when main checkout cannot be resolved"
    );

    let lock_path = blyte_cli::land::land_check_lock_path(&bare_wt);
    assert!(
        !lock_path.exists(),
        "reusable land-check lock must not be created when main checkout cannot be resolved"
    );
    let _held = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("reusable land-check lock must be released after main checkout error");
    let ephemeral_wt = land_worktree_path(&bare_wt, 308);
    let eph_err = run_land_check(&bare_wt, "touch check_should_not_run.txt", 308, &commit)
        .expect_err("ephemeral land check on bare-repo worktree must fail");
    assert!(
        eph_err.contains("cannot resolve main checkout")
            && eph_err.contains("has no main checkout"),
        "expected missing main checkout error for ephemeral worktree, got: {eph_err}"
    );
    assert!(
        !ephemeral_wt.exists(),
        "ephemeral worktree must be removed when main checkout resolution fails"
    );
}

static GH_USER_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvGuard {
    saved: Vec<(String, Option<std::ffi::OsString>)>,
}

impl EnvGuard {
    fn new(keys: &[&str]) -> Self {
        let saved = keys
            .iter()
            .map(|&k| (k.to_string(), std::env::var_os(k)))
            .collect();
        Self { saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.saved.iter().rev() {
            match v {
                Some(val) => std::env::set_var(k, val),
                None => std::env::remove_var(k),
            }
        }
    }
}

#[test]
fn gh_user_resolves_token_for_view_merge_publish_and_redacts_errors() {
    let _lock = GH_USER_ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::new(&["GH_TOKEN", "BLYTE_CONFIG", "XDG_CONFIG_HOME"]);

    let bin_tmp = tempfile::tempdir().unwrap();
    let empty_xdg = bin_tmp.path().join("empty-xdg");
    std::fs::create_dir_all(&empty_xdg).unwrap();
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("BLYTE_CONFIG");
    std::env::set_var("XDG_CONFIG_HOME", &empty_xdg);

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    git(&work, &["remote", "set-head", "origin", "main"]);
    std::fs::write(work.join("blyte.toml"), "[surface]\ngh_user = \"dnf0\"\n").unwrap();
    git(&work, &["checkout", "-b", "feat/gh-user"]);
    std::fs::write(work.join("feature.txt"), "feature\n").unwrap();
    git(&work, &["add", "feature.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "feat: feature"]);

    let log_file = bin_tmp.path().join("gh-calls.log");
    let fake_gh = bin_tmp.path().join("gh");
    let token = "mock-secret-token-dnf0-xyz";
    let pr_json = r#"{"number":77,"state":"OPEN","isDraft":false,"title":"feat: test","headRefName":"feat/gh-user","headRefOid":"0123456789abcdef0123456789abcdef01234567","baseRefName":"main","mergeable":"MERGEABLE"}"#;
    let script = format!(
        r#"#!/bin/sh
printf '%s|%s|%s\n' "$*" "${{GH_PROMPT_DISABLED:-}}" "${{GH_TOKEN:-}}" >> '{log}'
if [ "$1" = "auth" ] && [ "$2" = "token" ] && [ "$3" = "--user" ] && [ "$4" = "dnf0" ]; then
  printf '%s\n' '{token}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{pr_json}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "merge" ]; then
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  printf 'https://github.com/dnf0/repo/pull/77\n'
  exit 0
fi
echo "unexpected gh args: $*" >&2
exit 1
"#,
        log = log_file.display(),
        token = token,
        pr_json = pr_json
    );
    write_executable(&fake_gh, &script);

    let url = "https://github.com/dnf0/repo/pull/77";
    let commit = "0123456789abcdef0123456789abcdef01234567";

    let info = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info.number, 77);
    merge_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url, commit).unwrap();
    let opened_url = blyte_cli::publish::open_pull_request_with_gh(
        &work,
        "feat/gh-user",
        "feat: test gh_user",
        "body",
        fake_gh.as_os_str(),
    )
    .unwrap();
    assert_eq!(opened_url, url);

    let lines: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(lines.len(), 6, "expected 3 auth+op pairs, got: {lines:?}");
    assert_eq!(lines[0], "auth token --user dnf0|1|");
    assert!(
        lines[1].starts_with("pr view ") && lines[1].ends_with(&format!("|1|{token}")),
        "unexpected pr view log: {}",
        lines[1]
    );
    assert_eq!(lines[2], "auth token --user dnf0|1|");
    assert!(
        lines[3].starts_with("pr merge ") && lines[3].ends_with(&format!("|1|{token}")),
        "unexpected pr merge log: {}",
        lines[3]
    );
    assert_eq!(lines[4], "auth token --user dnf0|1|");
    assert!(
        lines[5].starts_with("pr create ") && lines[5].ends_with(&format!("|1|{token}")),
        "unexpected pr create log: {}",
        lines[5]
    );

    let leak_gh = bin_tmp.path().join("gh-leak");
    let leak_token = "mock-secret-token-dnf0-never-leak";
    let leak_script = format!(
        r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "token" ]; then
  printf '%s\n' '{leak_token}'
  exit 0
fi
echo "github rejected bearer $GH_TOKEN for request" >&2
exit 1
"#
    );
    write_executable(&leak_gh, &leak_script);

    let view_err = view_pull_request_with_gh(&work, leak_gh.to_str().unwrap(), url).unwrap_err();
    assert!(
        !view_err.contains(leak_token),
        "pr view error leaked resolved token: {view_err}"
    );
    assert!(
        view_err.contains("[redacted GH_TOKEN]"),
        "expected redacted marker in pr view error: {view_err}"
    );

    let merge_err =
        merge_pull_request_with_gh(&work, leak_gh.to_str().unwrap(), url, commit).unwrap_err();
    assert!(
        !merge_err.contains(leak_token),
        "pr merge error leaked resolved token: {merge_err}"
    );
    assert!(
        merge_err.contains("[redacted GH_TOKEN]"),
        "expected redacted marker in pr merge error: {merge_err}"
    );
}

#[test]
fn gh_user_auth_token_failure_and_empty_output_return_actionable_error() {
    let _lock = GH_USER_ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::new(&["GH_TOKEN", "BLYTE_CONFIG", "XDG_CONFIG_HOME"]);

    let bin_tmp = tempfile::tempdir().unwrap();
    let empty_xdg = bin_tmp.path().join("empty-xdg");
    std::fs::create_dir_all(&empty_xdg).unwrap();
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("BLYTE_CONFIG");
    std::env::set_var("XDG_CONFIG_HOME", &empty_xdg);

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    std::fs::write(work.join("blyte.toml"), "[surface]\ngh_user = \"dnf0\"\n").unwrap();

    let url = "https://github.com/dnf0/repo/pull/77";
    let commit = "0123456789abcdef0123456789abcdef01234567";
    let downstream_sentinel = bin_tmp.path().join("downstream-ran");

    let fail_gh = bin_tmp.path().join("gh-auth-fail");
    write_executable(
        &fail_gh,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "token" ]; then
  echo 'stdout-secret-must-not-appear'
  echo 'failed to find account "dnf0" for host "github.com"' >&2
  exit 1
fi
touch '{}'
exit 0
"#,
            downstream_sentinel.display()
        ),
    );

    let view_err = view_pull_request_with_gh(&work, fail_gh.to_str().unwrap(), url).unwrap_err();
    assert!(
        view_err.contains("dnf0") && view_err.contains("gh auth login"),
        "expected actionable error naming dnf0 and gh auth login, got: {view_err}"
    );
    assert!(
        !view_err.contains("stdout-secret-must-not-appear"),
        "auth token failure must never include stdout: {view_err}"
    );
    assert!(
        !downstream_sentinel.exists(),
        "downstream gh pr view must not run after auth token failure"
    );

    let merge_err =
        merge_pull_request_with_gh(&work, fail_gh.to_str().unwrap(), url, commit).unwrap_err();
    assert!(
        merge_err.contains("dnf0") && merge_err.contains("gh auth login"),
        "expected actionable merge error naming dnf0 and gh auth login, got: {merge_err}"
    );
    assert!(
        !downstream_sentinel.exists(),
        "downstream gh pr merge must not run after auth token failure"
    );

    let empty_gh = bin_tmp.path().join("gh-auth-empty");
    write_executable(
        &empty_gh,
        &format!(
            r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "token" ]; then
  printf '   \n'
  exit 0
fi
touch '{}'
exit 0
"#,
            downstream_sentinel.display()
        ),
    );

    let empty_err = view_pull_request_with_gh(&work, empty_gh.to_str().unwrap(), url).unwrap_err();
    assert!(
        empty_err.contains("dnf0")
            && empty_err.contains("empty")
            && empty_err.contains("gh auth login"),
        "expected empty token error naming dnf0 and gh auth login, got: {empty_err}"
    );
    assert!(
        !downstream_sentinel.exists(),
        "downstream gh must not run when auth token returns empty output"
    );
}

#[test]
fn gh_user_unset_or_explicit_gh_token_never_calls_gh_auth_token() {
    let _lock = GH_USER_ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::new(&["GH_TOKEN", "BLYTE_CONFIG", "XDG_CONFIG_HOME"]);

    let bin_tmp = tempfile::tempdir().unwrap();
    let empty_xdg = bin_tmp.path().join("empty-xdg");
    std::fs::create_dir_all(&empty_xdg).unwrap();
    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("BLYTE_CONFIG");
    std::env::set_var("XDG_CONFIG_HOME", &empty_xdg);

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");

    let log_file = bin_tmp.path().join("no-auth-calls.log");
    let fake_gh = bin_tmp.path().join("gh");
    let pr_json = r#"{"number":88,"state":"OPEN","isDraft":false,"title":"feat: default","headRefName":"feat/default","headRefOid":"0123456789abcdef0123456789abcdef01234567","baseRefName":"main","mergeable":"MERGEABLE"}"#;
    write_executable(
        &fake_gh,
        &format!(
            r#"#!/bin/sh
printf '%s|%s\n' "$*" "${{GH_TOKEN:-}}" >> '{}'
if [ "$1" = "auth" ]; then
  echo "gh auth must not be called" >&2
  exit 99
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{pr_json}'
  exit 0
fi
exit 0
"#,
            log_file.display()
        ),
    );

    let url = "https://github.com/example/repo/pull/88";
    let commit = "0123456789abcdef0123456789abcdef01234567";

    let info = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info.number, 88);
    merge_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url, commit).unwrap();

    let lines: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(lines.len(), 2, "expected only 2 gh calls, got: {lines:?}");
    assert!(lines[0].starts_with("pr view ") && lines[0].ends_with('|'));
    assert!(lines[1].starts_with("pr merge ") && lines[1].ends_with('|'));

    std::fs::write(work.join("blyte.toml"), "[surface]\ngh_user = \"dnf0\"\n").unwrap();
    std::env::set_var("GH_TOKEN", "explicit-env-token-999");

    let info2 = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info2.number, 88);
    let lines_after: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        lines_after.len(),
        3,
        "explicit GH_TOKEN must bypass gh auth token, got: {lines_after:?}"
    );
    assert!(
        lines_after[2].starts_with("pr view ")
            && lines_after[2].ends_with("|explicit-env-token-999"),
        "expected explicit GH_TOKEN to be preserved, got: {}",
        lines_after[2]
    );
}

#[test]
fn run_land_check_passes_resolved_gh_token_and_redacts_tail() {
    let _lock = GH_USER_ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::new(&["GH_TOKEN", "BLYTE_CONFIG", "XDG_CONFIG_HOME", "PATH"]);

    let bin_tmp = tempfile::tempdir().unwrap();
    let empty_xdg = bin_tmp.path().join("empty-xdg");
    let bin_dir = bin_tmp.path().join("bin");
    std::fs::create_dir_all(&empty_xdg).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let token = "land-check-secret-token-dnf0";
    write_executable(
        &bin_dir.join("gh"),
        &format!(
            r#"#!/bin/sh
if [ "$1" = "auth" ] && [ "$2" = "token" ] && [ "$3" = "--user" ] && [ "$4" = "dnf0" ]; then
  printf '%s\n' '{token}'
  exit 0
fi
echo "unexpected gh invocation: $*" >&2
exit 1
"#
        ),
    );

    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).unwrap();

    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("BLYTE_CONFIG");
    std::env::set_var("XDG_CONFIG_HOME", &empty_xdg);
    std::env::set_var("PATH", joined_path);

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    std::fs::write(work.join("blyte.toml"), "[surface]\ngh_user = \"dnf0\"\n").unwrap();
    git(&work, &["add", "-f", "blyte.toml"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "chore: gh_user"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);

    let captured = bin_tmp.path().join("captured-token.txt");
    let report = run_land_check(
        &work,
        &format!("printf '%s' \"$GH_TOKEN\" > '{}'", captured.display()),
        401,
        &commit,
    )
    .unwrap();
    assert!(report.passed, "expected land_check pass, got: {report:?}");
    assert_eq!(std::fs::read_to_string(&captured).unwrap(), token);

    let fail_report =
        run_land_check(&work, "echo \"err=$GH_TOKEN\"; exit 1", 402, &commit).unwrap();
    assert!(!fail_report.passed);
    assert!(
        !fail_report.output_tail.contains(token),
        "land_check output_tail leaked GH_TOKEN: {}",
        fail_report.output_tail
    );
    assert!(
        fail_report.output_tail.contains("[redacted GH_TOKEN]"),
        "expected redacted marker in land_check output_tail: {}",
        fail_report.output_tail
    );
}

#[test]
fn gh_users_maps_origin_owner_and_explicit_gh_user_overrides() {
    let _lock = GH_USER_ENV_LOCK.lock().unwrap();
    let _env = EnvGuard::new(&["GH_TOKEN", "BLYTE_CONFIG", "XDG_CONFIG_HOME", "PATH"]);

    let bin_tmp = tempfile::tempdir().unwrap();
    let xdg_dir = bin_tmp.path().join("xdg");
    let blyte_xdg = xdg_dir.join("blyte");
    let bin_dir = bin_tmp.path().join("bin");
    std::fs::create_dir_all(&blyte_xdg).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    std::fs::write(
        blyte_xdg.join("config.toml"),
        r#"
[surface.gh_users]
dnf0 = "dnf0"
acme-corp = "work-acct"
"#,
    )
    .unwrap();

    let log_file = bin_tmp.path().join("gh-calls.log");
    let fake_gh = bin_dir.join("gh");
    let token_dnf0 = "mock-token-for-dnf0-mapped";
    let token_work = "mock-token-for-work-mapped";
    let token_override = "mock-token-for-explicit-override";
    let pr_json = r#"{"number":91,"state":"OPEN","isDraft":false,"title":"feat: mapped","headRefName":"feat/mapped","headRefOid":"0123456789abcdef0123456789abcdef01234567","baseRefName":"main","mergeable":"MERGEABLE"}"#;
    let script = format!(
        r#"#!/bin/sh
printf '%s|%s|%s\n' "$*" "${{GH_PROMPT_DISABLED:-}}" "${{GH_TOKEN:-}}" >> '{log}'
if [ "$1" = "auth" ] && [ "$2" = "token" ] && [ "$3" = "--user" ]; then
  case "$4" in
    dnf0) printf '%s\n' '{token_dnf0}'; exit 0 ;;
    work-acct) printf '%s\n' '{token_work}'; exit 0 ;;
    override-acct) printf '%s\n' '{token_override}'; exit 0 ;;
    *) echo "unexpected gh user: $4" >&2; exit 1 ;;
  esac
fi
if [ "$1" = "pr" ] && [ "$2" = "view" ]; then
  printf '%s\n' '{pr_json}'
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "merge" ]; then
  exit 0
fi
if [ "$1" = "pr" ] && [ "$2" = "create" ]; then
  printf 'https://github.com/dnf0/verve/pull/91\n'
  exit 0
fi
echo "unexpected gh args: $*" >&2
exit 1
"#,
        log = log_file.display(),
        token_dnf0 = token_dnf0,
        token_work = token_work,
        token_override = token_override,
        pr_json = pr_json
    );
    write_executable(&fake_gh, &script);

    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).unwrap();

    std::env::remove_var("GH_TOKEN");
    std::env::remove_var("BLYTE_CONFIG");
    std::env::set_var("XDG_CONFIG_HOME", &xdg_dir);
    std::env::set_var("PATH", joined_path);

    let (_tmp, _bare, work) = setup_repo_with_bare_origin("main");
    git(&work, &["remote", "set-head", "origin", "main"]);
    git(&work, &["checkout", "-b", "feat/mapped"]);
    std::fs::write(work.join("mapped.txt"), "mapped\n").unwrap();
    git(&work, &["add", "mapped.txt"]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "feat: mapped"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            "git@github-dnf0:DNF0/verve.git",
        ],
    );

    let url = "https://github.com/dnf0/verve/pull/91";
    let info = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info.number, 91);
    merge_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url, &commit).unwrap();
    let opened = blyte_cli::publish::open_pull_request_with_gh(
        &work,
        "feat/mapped",
        "feat: mapped owner",
        "body",
        fake_gh.as_os_str(),
    )
    .unwrap();
    assert_eq!(opened, url);

    let captured = bin_tmp.path().join("captured-land-check-token.txt");
    let report = run_land_check(
        &work,
        &format!("printf '%s' \"$GH_TOKEN\" > '{}'", captured.display()),
        91,
        &commit,
    )
    .unwrap();
    assert!(report.passed, "expected land_check pass, got: {report:?}");
    assert_eq!(std::fs::read_to_string(&captured).unwrap(), token_dnf0);

    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/Acme-Corp/service.git",
        ],
    );
    let info_work = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info_work.number, 91);

    let captured_work = bin_tmp.path().join("captured-work-token.txt");
    let report_work = run_land_check(
        &work,
        &format!("printf '%s' \"$GH_TOKEN\" > '{}'", captured_work.display()),
        92,
        &commit,
    )
    .unwrap();
    assert!(report_work.passed);
    assert_eq!(std::fs::read_to_string(&captured_work).unwrap(), token_work);

    std::fs::write(
        work.join("blyte.toml"),
        "[surface]\ngh_user = \"override-acct\"\n",
    )
    .unwrap();
    let info_override = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info_override.number, 91);

    let captured_override = bin_tmp.path().join("captured-override-token.txt");
    let report_override = run_land_check(
        &work,
        &format!(
            "printf '%s' \"$GH_TOKEN\" > '{}'",
            captured_override.display()
        ),
        93,
        &commit,
    )
    .unwrap();
    assert!(report_override.passed);
    assert_eq!(
        std::fs::read_to_string(&captured_override).unwrap(),
        token_override
    );

    let lines: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert!(
        lines.iter().any(|l| l == "auth token --user dnf0|1|"),
        "expected gh auth token --user dnf0 call, got: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("pr create ") && l.ends_with(&format!("|1|{token_dnf0}"))),
        "expected pr create with dnf0 token, got: {lines:?}"
    );
    assert!(
        lines.iter().any(|l| l == "auth token --user work-acct|1|"),
        "expected gh auth token --user work-acct call, got: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("pr view ") && l.ends_with(&format!("|1|{token_work}"))),
        "expected pr view with work-acct token, got: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l == "auth token --user override-acct|1|"),
        "expected explicit gh_user override auth token call, got: {lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("pr view ") && l.ends_with(&format!("|1|{token_override}"))),
        "expected pr view with override token, got: {lines:?}"
    );

    std::fs::remove_file(work.join("blyte.toml")).unwrap();
    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/unmapped-org/repo.git",
        ],
    );
    let before_unmapped = lines.len();
    let info_unmapped = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info_unmapped.number, 91);
    let lines_after_unmapped: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        lines_after_unmapped.len(),
        before_unmapped + 1,
        "unmapped origin owner must not call gh auth token, got: {lines_after_unmapped:?}"
    );
    assert!(
        lines_after_unmapped.last().unwrap().starts_with("pr view ")
            && lines_after_unmapped.last().unwrap().ends_with("|1|"),
        "expected pr view with empty GH_TOKEN for unmapped owner, got: {:?}",
        lines_after_unmapped.last()
    );

    git(
        &work,
        &[
            "remote",
            "set-url",
            "origin",
            "https://github.com/acme-corp/service.git",
        ],
    );
    std::env::set_var("GH_TOKEN", "env-token-wins");
    let before_env = lines_after_unmapped.len();
    let info_env = view_pull_request_with_gh(&work, fake_gh.to_str().unwrap(), url).unwrap();
    assert_eq!(info_env.number, 91);
    let lines_after_env: Vec<String> = std::fs::read_to_string(&log_file)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        lines_after_env.len(),
        before_env + 1,
        "explicit GH_TOKEN must bypass gh auth token even when gh_users matches, got: {lines_after_env:?}"
    );
    assert!(
        lines_after_env
            .last()
            .unwrap()
            .ends_with("|1|env-token-wins"),
        "expected env GH_TOKEN to be preserved, got: {:?}",
        lines_after_env.last()
    );
}
