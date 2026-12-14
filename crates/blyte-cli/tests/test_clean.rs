use std::path::Path;
use std::process::Command;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=test", "-c", "user.email=test@test.com"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write_file(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn init_repo() -> tempfile::TempDir {
    let t = tempfile::tempdir().unwrap();
    git(t.path(), &["init", "-q", "-b", "main"]);
    write_file(&t.path().join("README.md"), "initial\n");
    git(t.path(), &["add", "."]);
    git(t.path(), &["commit", "-qm", "initial", "--no-gpg-sign"]);
    t
}

fn blyte_output(cwd: &Path, args: &[&str]) -> std::process::Output {
    let env_dir = tempfile::tempdir().unwrap();
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(cwd)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_STATE_DIR", env_dir.path().join("state"))
        .env("BLYTE_GATE_SLOT_DIR", env_dir.path().join("slots"))
        .env("HOME", env_dir.path().join("home"))
        .env("XDG_CONFIG_HOME", env_dir.path().join("home/.config"))
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_API_KEY")
        .env_remove("OLLAMA_HOST")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap()
}

#[test]
fn test_clean_verdict_accepted_unmerged_kept() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T1");
    git(
        root,
        &["worktree", "add", "-b", "wip/T1", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("file.txt"), "some work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T1.start.json"),
        &serde_json::json!({ "id": "T1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );
    write_file(&wt_dir.join("T1.log"), "log content\n");
    write_file(
        &wt_dir.join("T1.report.json"),
        &serde_json::json!({ "turns": 10 }).to_string(),
    );

    // Also place an unrelated directory in .wt to verify it is left alone
    write_file(&wt_dir.join("other_dir/some_file"), "leave me\n");

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("kept .wt/T1 (not merged yet)"),
        "stdout was: {stdout}"
    );
    assert!(stdout.contains("freed 0 B"), "stdout was: {stdout}");
    assert!(
        !stdout.contains("other_dir"),
        "stdout should not mention other_dir: {stdout}"
    );

    // Worktree directory kept
    assert!(wt_path.exists());
    // Record files stay
    assert!(wt_dir.join("T1.start.json").is_file());
    assert!(wt_dir.join("T1.json").is_file());
    assert!(wt_dir.join("T1.verdict.json").is_file());
    assert!(wt_dir.join("T1.log").is_file());
    assert!(wt_dir.join("T1.report.json").is_file());
    // Unrelated directory stays
    assert!(wt_dir.join("other_dir/some_file").is_file());

    // Branch wip/T1 stays
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(branch_check.status.success());
}

#[test]
fn test_clean_cherry_picked_onto_main_deletes_branch() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T2");
    git(
        root,
        &["worktree", "add", "-b", "wip/T2", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("cherry.txt"), "cherry content\n");
    git(&wt_path, &["add", "."]);
    git(
        &wt_path,
        &["commit", "-qm", "feat: cherry", "--no-gpg-sign"],
    );
    let commit_sha = git(&wt_path, &["rev-parse", "HEAD"]);

    // Cherry pick onto main
    git(root, &["cherry-pick", &commit_sha]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T2.start.json"),
        &serde_json::json!({ "id": "T2", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T2.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/T2 (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/T2 (merged)"),
        "stdout was: {stdout}"
    );

    assert!(!wt_path.exists());
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T2"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!branch_check.status.success(), "branch should be deleted");
}

#[test]
fn test_clean_squash_merged_runs_removed_by_merge_tree_check() {
    let repo = init_repo();
    let root = repo.path();

    let s1_path = root.join(".wt/S1");
    git(
        root,
        &["worktree", "add", "-b", "wip/S1", s1_path.to_str().unwrap()],
    );
    write_file(&s1_path.join("s1.txt"), "feature 1\n");
    git(&s1_path, &["add", "."]);
    git(&s1_path, &["commit", "-qm", "feat: s1", "--no-gpg-sign"]);

    let s2_path = root.join(".wt/S2");
    git(
        root,
        &["worktree", "add", "-b", "wip/S2", s2_path.to_str().unwrap()],
    );
    write_file(&s2_path.join("s2.txt"), "feature 2\n");
    git(&s2_path, &["add", "."]);
    git(&s2_path, &["commit", "-qm", "feat: s2", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("S1.start.json"),
        &serde_json::json!({ "id": "S1", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("S1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );
    write_file(
        &wt_dir.join("S2.start.json"),
        &serde_json::json!({ "id": "S2", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("S2.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Create the squash commit directly on main combining both changes
    write_file(&root.join("s1.txt"), "feature 1\n");
    write_file(&root.join("s2.txt"), "feature 2\n");
    git(root, &["add", "."]);
    git(
        root,
        &["commit", "-qm", "squash: s1 and s2", "--no-gpg-sign"],
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/S1 (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/S1 (merged)"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/S2 (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/S2 (merged)"),
        "stdout was: {stdout}"
    );

    assert!(!s1_path.exists());
    assert!(!s2_path.exists());

    let b1 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/S1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!b1.status.success());
    let b2 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/S2"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!b2.status.success());
}

#[test]
fn test_clean_local_non_wip_branch_not_merged_kept() {
    let repo = init_repo();
    let root = repo.path();

    let f1_path = root.join(".wt/F1");
    git(
        root,
        &["worktree", "add", "-b", "wip/F1", f1_path.to_str().unwrap()],
    );

    write_file(&f1_path.join("feat.txt"), "feature\n");
    git(&f1_path, &["add", "."]);
    git(&f1_path, &["commit", "-qm", "feat: f1", "--no-gpg-sign"]);

    // Create a local non-wip branch containing wip/F1's tip, but main does not have it
    git(root, &["branch", "feature/my-feat", "wip/F1"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("F1.start.json"),
        &serde_json::json!({ "id": "F1", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("F1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("kept .wt/F1 (not merged yet)"),
        "stdout was: {stdout}"
    );
    assert!(f1_path.exists(), "worktree should be kept");

    let b1 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/F1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(b1.status.success(), "wip branch should be kept");
    let b2 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/feature/my-feat"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(b2.status.success(), "feature branch should be kept");
}

#[test]
fn test_clean_verdict_redone_removes_worktree_keeps_unmerged_branch() {
    let repo = init_repo();
    let root = repo.path();

    let r1_path = root.join(".wt/R1");
    git(
        root,
        &["worktree", "add", "-b", "wip/R1", r1_path.to_str().unwrap()],
    );

    write_file(&r1_path.join("redone.txt"), "redone\n");
    git(&r1_path, &["add", "."]);
    git(&r1_path, &["commit", "-qm", "feat: r1", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("R1.start.json"),
        &serde_json::json!({ "id": "R1", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("R1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("R1.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );
    write_file(&wt_dir.join("R1.log"), "log content\n");
    write_file(
        &wt_dir.join("R1.report.json"),
        &serde_json::json!({ "turns": 5 }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/R1 (verdict redone,"),
        "stdout was: {stdout}"
    );

    assert!(!r1_path.exists(), "worktree should be removed");
    assert!(wt_dir.join("R1.start.json").is_file());
    assert!(wt_dir.join("R1.json").is_file());
    assert!(wt_dir.join("R1.verdict.json").is_file());
    assert!(wt_dir.join("R1.log").is_file());
    assert!(wt_dir.join("R1.report.json").is_file());

    // Unmerged branch is kept
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/R1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        branch_check.status.success(),
        "unmerged branch wip/R1 must be kept"
    );
}

#[test]
fn test_clean_uncommitted_changes_kept() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T3");
    git(
        root,
        &["worktree", "add", "-b", "wip/T3", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("uncommitted.txt"), "not committed\n");

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T3.start.json"),
        &serde_json::json!({ "id": "T3", "pid": 999999 }).to_string(),
    );

    let out = blyte_output(root, &["clean", "--older-than", "0"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("kept .wt/T3 (uncommitted changes)"),
        "stdout was: {stdout}"
    );

    assert!(wt_path.exists(), "worktree should be kept");
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T3"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(branch_check.status.success(), "branch should be kept");
}

#[test]
fn test_clean_no_verdict_recent_kept_older_than_zero_removed() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T4");
    git(
        root,
        &["worktree", "add", "-b", "wip/T4", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("file.txt"), "work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T4.start.json"),
        &serde_json::json!({ "id": "T4", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T4.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    // 1. blyte clean with default older-than (14 days) should keep it because it finished recently
    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        stdout.contains("kept .wt/T4 (no verdict)"),
        "stdout was: {stdout}"
    );
    assert!(wt_path.exists(), "worktree should still exist");

    // 2. blyte clean --older-than 0 should remove it but keep its branch
    let out = blyte_output(root, &["clean", "--older-than", "0"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        stdout.contains("removed .wt/T4 (finished over 0 days ago,"),
        "stdout was: {stdout}"
    );
    assert!(!wt_path.exists(), "worktree should now be removed");

    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T4"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        branch_check.status.success(),
        "unmerged branch wip/T4 must be kept"
    );
}

#[test]
fn test_clean_dry_run_changes_nothing() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T5");
    git(
        root,
        &["worktree", "add", "-b", "wip/T5", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("file.txt"), "work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T5.start.json"),
        &serde_json::json!({ "id": "T5", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T5.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );

    let out = blyte_output(root, &["clean", "--dry-run"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        stdout.contains("would remove .wt/T5 (verdict redone,"),
        "stdout was: {stdout}"
    );
    assert!(stdout.contains("would free "), "stdout was: {stdout}");

    assert!(wt_path.exists(), "worktree must not be removed in dry-run");
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T5"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(branch_check.status.success(), "branch must still exist");
}

#[test]
fn test_review_verdict_accepted_unmerged_worktree_kept() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T6");
    git(
        root,
        &["worktree", "add", "-b", "wip/T6", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("file.txt"), "work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T6.start.json"),
        &serde_json::json!({ "id": "T6", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T6.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let out = blyte_output(root, &["review", "T6", "--verdict", "accepted"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "review failed: {stdout}");
    assert!(
        stdout.contains("recorded verdict accepted for T6"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("worktree .wt/T6 kept until wip/T6 is merged"),
        "stdout was: {stdout}"
    );
    assert!(!stdout.contains("removed"), "stdout was: {stdout}");

    assert!(wt_path.exists(), "worktree should be kept");
    assert!(
        wt_dir.join("T6.verdict.json").is_file(),
        "verdict file should exist"
    );

    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T6"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(branch_check.status.success(), "branch should be kept");
}

#[test]
fn test_review_verdict_redone_removes_worktree_keeps_branch() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T7");
    git(
        root,
        &["worktree", "add", "-b", "wip/T7", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("file.txt"), "work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T7.start.json"),
        &serde_json::json!({ "id": "T7", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T7.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let out = blyte_output(root, &["review", "T7", "--verdict", "redone"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "review failed: {stdout}");
    assert!(
        stdout.contains("recorded verdict redone for T7"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/T7; branch wip/T7 kept"),
        "stdout was: {stdout}"
    );

    assert!(!wt_path.exists(), "worktree should be removed");
    assert!(
        wt_dir.join("T7.verdict.json").is_file(),
        "verdict file should exist"
    );

    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T7"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(branch_check.status.success(), "branch should be kept");
}

#[test]
fn test_review_verdict_accepted_merged_removes_worktree_deletes_branch() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T8");
    git(
        root,
        &["worktree", "add", "-b", "wip/T8", wt_path.to_str().unwrap()],
    );

    write_file(&wt_path.join("merged.txt"), "merged content\n");
    git(&wt_path, &["add", "."]);
    git(
        &wt_path,
        &["commit", "-qm", "feat: merged", "--no-gpg-sign"],
    );
    let commit_sha = git(&wt_path, &["rev-parse", "HEAD"]);

    // Cherry pick onto main so work is merged
    git(root, &["cherry-pick", &commit_sha]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T8.start.json"),
        &serde_json::json!({ "id": "T8", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("T8.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let out = blyte_output(root, &["review", "T8", "--verdict", "accepted"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "review failed: {stdout}");
    assert!(
        stdout.contains("recorded verdict accepted for T8"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/T8; branch wip/T8 deleted"),
        "stdout was: {stdout}"
    );

    assert!(!wt_path.exists(), "worktree should be removed");
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T8"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!branch_check.status.success(), "branch should be deleted");
}

#[test]
fn test_clean_outcome_no_changes() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/NC1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/NC1",
            wt_path.to_str().unwrap(),
        ],
    );

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("NC1.start.json"),
        &serde_json::json!({ "id": "NC1", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("NC1.json"),
        &serde_json::json!({ "outcome": "no_changes" }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        stdout.contains("removed .wt/NC1 (no changes,"),
        "stdout was: {stdout}"
    );
    assert!(!wt_path.exists(), "worktree should be removed");
}

#[test]
fn test_clean_research_run() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/R1");
    std::fs::create_dir_all(&wt_path).unwrap();
    write_file(&wt_path.join("scratch.txt"), "some notes\n");

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("R1.start.json"),
        &serde_json::json!({ "id": "R1", "pid": 999999, "research": true }).to_string(),
    );
    write_file(&wt_dir.join("R1.report.md"), "# Research Report\n");

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success());
    assert!(
        stdout.contains("removed .wt/R1 (research report,"),
        "stdout was: {stdout}"
    );
    assert!(!wt_path.exists(), "scratch directory should be removed");
}

#[test]
fn test_dispatch_cleans_quietly() {
    let repo = init_repo();
    let root = repo.path();

    // Create a finished worktree with a verdict that should be cleaned up by dispatch
    let wt_old = root.join(".wt/OLD");
    git(
        root,
        &["worktree", "add", "-b", "wip/OLD", wt_old.to_str().unwrap()],
    );

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("OLD.start.json"),
        &serde_json::json!({ "id": "OLD", "pid": 999999 }).to_string(),
    );
    write_file(
        &wt_dir.join("OLD.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );

    write_file(&root.join("task.md"), "implement something\n");

    // Run dispatch for D1 with a non-existent or failing gate, but verify OLD was cleaned
    let out = blyte_output(
        root,
        &[
            "dispatch",
            "D1",
            "task.md",
            "--gate",
            "true",
            "--sandbox",
            "off",
            "--no-base-check",
        ],
    );

    let _ = out;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while wt_old.exists() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!wt_old.exists(), "old worktree should have been removed");
}

/// A local main far behind origin/main (1,292 commits in one repository, 2026-10-01): work merged
/// on the remote counts as merged as of the last fetch.
#[test]
fn test_clean_merged_on_origin_main_only() {
    let repo = init_repo();
    let root = repo.path();

    let wt_path = root.join(".wt/T1");
    git(
        root,
        &["worktree", "add", "-b", "wip/T1", wt_path.to_str().unwrap()],
    );
    write_file(&wt_path.join("file.txt"), "some work\n");
    git(&wt_path, &["add", "."]);
    git(&wt_path, &["commit", "-qm", "feat: work", "--no-gpg-sign"]);
    let tip = git(&wt_path, &["rev-parse", "HEAD"]);

    // origin/main has the work; local main does not.
    git(root, &["update-ref", "refs/remotes/origin/main", &tip]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("T1.start.json"),
        &serde_json::json!({ "id": "T1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/T1 (merged"),
        "stdout was: {stdout}"
    );
    assert!(!wt_path.exists());
}

#[test]
fn test_clean_squash_merged_run_lines_later_changed_on_main() {
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join(".gitignore"), ".wt/\n");
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore .wt", "--no-gpg-sign"]);

    let s1_path = root.join(".wt/S1");
    git(
        root,
        &["worktree", "add", "-b", "wip/S1", s1_path.to_str().unwrap()],
    );
    write_file(
        &s1_path.join("code.rs"),
        "fn hello() {\n    println!(\"hello from S1\");\n}\n",
    );
    git(&s1_path, &["add", "."]);
    git(&s1_path, &["commit", "-qm", "feat: s1", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("S1.start.json"),
        &serde_json::json!({ "id": "S1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("S1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Squash-merge S1 into main
    git(root, &["checkout", "main"]);
    git(root, &["merge", "--squash", "wip/S1"]);
    git(root, &["commit", "-qm", "squash merge S1", "--no-gpg-sign"]);

    // Main changes the same lines again!
    write_file(
        &root.join("code.rs"),
        "fn hello() {\n    println!(\"hello from main later\");\n}\n",
    );
    git(root, &["add", "."]);
    git(
        root,
        &["commit", "-qm", "main: edit code again", "--no-gpg-sign"],
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/S1 (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/S1 (merged)"),
        "stdout was: {stdout}"
    );
    assert!(!s1_path.exists(), "worktree should be removed");
    let b = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/S1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!b.status.success(), "wip/S1 branch should be deleted");
}

#[test]
fn test_clean_unmerged_run_whose_files_main_later_changed_is_kept() {
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join(".gitignore"), ".wt/\n");
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore .wt", "--no-gpg-sign"]);

    write_file(
        &root.join("code.rs"),
        "fn hello() {\n    println!(\"hello\");\n}\n",
    );
    git(root, &["add", "."]);
    git(root, &["commit", "-qm", "init code", "--no-gpg-sign"]);

    let u1_path = root.join(".wt/U1");
    git(
        root,
        &["worktree", "add", "-b", "wip/U1", u1_path.to_str().unwrap()],
    );
    write_file(
        &u1_path.join("code.rs"),
        "fn hello() {\n    println!(\"unmerged work\");\n}\n",
    );
    git(&u1_path, &["add", "."]);
    git(&u1_path, &["commit", "-qm", "feat: u1", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("U1.start.json"),
        &serde_json::json!({ "id": "U1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("U1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Main changes the file, but U1 was never merged
    write_file(
        &root.join("code.rs"),
        "fn hello() {\n    println!(\"completely different on main\");\n}\n",
    );
    git(root, &["add", "."]);
    git(
        root,
        &["commit", "-qm", "main: change code", "--no-gpg-sign"],
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("kept .wt/U1 (not merged yet)"),
        "stdout was: {stdout}"
    );
    assert!(u1_path.exists(), "worktree should be kept");
    let b = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/U1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(b.status.success(), "wip/U1 branch should be kept");
}

#[test]
fn test_clean_cherry_pick_record_squash_commit_blyte_clean_and_quiet() {
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join(".gitignore"), ".wt/\n");
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore .wt", "--no-gpg-sign"]);

    let content = "line 1: initial\nline 2: initial\nline 3: initial\n";
    write_file(&root.join("file.txt"), content);
    git(root, &["add", "file.txt"]);
    git(root, &["commit", "-qm", "initial commit", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    // T1 modifies line 1
    let t1_path = wt_dir.join("T1");
    git(
        root,
        &["worktree", "add", "-b", "wip/T1", t1_path.to_str().unwrap()],
    );
    let t1_content = "line 1: T1 changed\nline 2: initial\nline 3: initial\n";
    write_file(&t1_path.join("file.txt"), t1_content);
    git(&t1_path, &["commit", "-am", "T1 work", "--no-gpg-sign"]);
    let t1_sha = git(&t1_path, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("T1.start.json"),
        &serde_json::json!({ "id": "T1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // T1b modifies line 2
    let t1b_path = wt_dir.join("T1b");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/T1b",
            t1b_path.to_str().unwrap(),
        ],
    );
    let t1b_content = "line 1: initial\nline 2: T1b changed\nline 3: initial\n";
    write_file(&t1b_path.join("file.txt"), t1b_content);
    git(&t1b_path, &["commit", "-am", "T1b work", "--no-gpg-sign"]);
    let t1b_sha = git(&t1b_path, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("T1b.start.json"),
        &serde_json::json!({ "id": "T1b", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1b.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Main changes line 1 and line 2 in the squash commit (so merge-tree conflicts with both!)
    let main_content =
        "line 1: main squash conflict\nline 2: main squash conflict\nline 3: initial\n";
    write_file(&root.join("file.txt"), main_content);
    let commit_msg = format!(
        "Squash merge PR\n\n* feat: T1\n  (cherry picked from commit {t1_sha})\n* feat: T1b\n  (cherry picked from commit {t1b_sha})\n"
    );
    git(root, &["commit", "-am", &commit_msg, "--no-gpg-sign"]);

    // Verify merge-tree conflicts with main for both T1 and T1b
    let mt1 = Command::new("git")
        .args(["merge-tree", "--write-tree", "main", "wip/T1"])
        .current_dir(root)
        .output()
        .unwrap();
    let main_tree = git(root, &["rev-parse", "main^{tree}"]);
    assert!(
        !mt1.status.success()
            || String::from_utf8_lossy(&mt1.stdout)
                .lines()
                .next()
                .unwrap_or("")
                != main_tree
    );

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("removed .wt/T1 (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/T1 (merged)"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/T1b (merged,"),
        "stdout was: {stdout}"
    );
    assert!(
        stdout.contains("deleted branch wip/T1b (merged)"),
        "stdout was: {stdout}"
    );
    assert!(!t1_path.exists());
    assert!(!t1b_path.exists());
}

#[test]
fn test_clean_cherry_pick_record_squash_commit_quiet_clean() {
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join(".gitignore"), ".wt/\n");
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore .wt", "--no-gpg-sign"]);

    let content = "line 1: initial\nline 2: initial\nline 3: initial\n";
    write_file(&root.join("file.txt"), content);
    git(root, &["add", "file.txt"]);
    git(root, &["commit", "-qm", "initial commit", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    // T1 modifies line 1
    let t1_path = wt_dir.join("T1");
    git(
        root,
        &["worktree", "add", "-b", "wip/T1", t1_path.to_str().unwrap()],
    );
    let t1_content = "line 1: T1 changed\nline 2: initial\nline 3: initial\n";
    write_file(&t1_path.join("file.txt"), t1_content);
    git(&t1_path, &["commit", "-am", "T1 work", "--no-gpg-sign"]);
    let t1_sha = git(&t1_path, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("T1.start.json"),
        &serde_json::json!({ "id": "T1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // T1b modifies line 2
    let t1b_path = wt_dir.join("T1b");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/T1b",
            t1b_path.to_str().unwrap(),
        ],
    );
    let t1b_content = "line 1: initial\nline 2: T1b changed\nline 3: initial\n";
    write_file(&t1b_path.join("file.txt"), t1b_content);
    git(&t1b_path, &["commit", "-am", "T1b work", "--no-gpg-sign"]);
    let t1b_sha = git(&t1b_path, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("T1b.start.json"),
        &serde_json::json!({ "id": "T1b", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T1b.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Main changes line 1 and line 2 in the squash commit (so merge-tree conflicts with both!)
    let main_content =
        "line 1: main squash conflict\nline 2: main squash conflict\nline 3: initial\n";
    write_file(&root.join("file.txt"), main_content);
    let commit_msg = format!(
        "Squash merge PR\n\n* feat: T1\n  (cherry picked from commit {t1_sha})\n* feat: T1b\n  (cherry picked from commit {t1b_sha})\n"
    );
    git(root, &["commit", "-am", &commit_msg, "--no-gpg-sign"]);

    blyte_cli::clean::clean_repo(root, 14, false, None, true);

    assert!(!t1_path.exists());
    assert!(!t1b_path.exists());
    let b1 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!b1.status.success(), "wip/T1 branch should be deleted");
    let b2 = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T1b"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(!b2.status.success(), "wip/T1b branch should be deleted");
}

#[test]
fn test_clean_cherry_pick_record_partial_commits_not_merged() {
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join(".gitignore"), ".wt/\n");
    git(root, &["add", ".gitignore"]);
    git(root, &["commit", "-qm", "ignore .wt", "--no-gpg-sign"]);

    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let t2_path = wt_dir.join("T2");
    git(
        root,
        &["worktree", "add", "-b", "wip/T2", t2_path.to_str().unwrap()],
    );

    // Commit 1 on wip/T2
    write_file(&t2_path.join("file1.txt"), "commit 1\n");
    git(&t2_path, &["add", "file1.txt"]);
    git(
        &t2_path,
        &["commit", "-qm", "feat: commit 1", "--no-gpg-sign"],
    );
    let c1_sha = git(&t2_path, &["rev-parse", "HEAD"]);

    // Commit 2 on wip/T2
    write_file(&t2_path.join("file2.txt"), "commit 2\n");
    git(&t2_path, &["add", "file2.txt"]);
    git(
        &t2_path,
        &["commit", "-qm", "feat: commit 2", "--no-gpg-sign"],
    );

    write_file(
        &wt_dir.join("T2.start.json"),
        &serde_json::json!({ "id": "T2", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("T2.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    // Main has only commit 1 in the cherry-pick record, NOT commit 2
    let commit_msg =
        format!("Squash PR with only first commit\n\n(cherry picked from commit {c1_sha})\n");
    write_file(&root.join("other.txt"), "other work\n");
    git(root, &["add", "other.txt"]);
    git(root, &["commit", "-qm", &commit_msg, "--no-gpg-sign"]);

    let out = blyte_output(root, &["clean"]);

    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        stdout.contains("kept .wt/T2 (not merged yet)"),
        "stdout was: {stdout}"
    );
    assert!(t2_path.exists(), "worktree should be kept");
    let b = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/T2"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(b.status.success(), "wip/T2 branch should be kept");
}

#[test]
fn test_discarded_verdicts_remove_dirty_worktrees_on_review_and_clean() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");

    let make_dirty_run = |id: &str| {
        let wt_path = wt_dir.join(id);
        git(
            root,
            &[
                "worktree",
                "add",
                "-b",
                &format!("wip/{id}"),
                wt_path.to_str().unwrap(),
            ],
        );
        write_file(&wt_path.join("README.md"), "dirty modified\n");
        write_file(&wt_path.join("untracked.tmp"), "crash leftover\n");
        write_file(
            &wt_dir.join(format!("{id}.start.json")),
            &serde_json::json!({ "id": id, "pid": 999999 }).to_string(),
        );
        write_file(
            &wt_dir.join(format!("{id}.json")),
            &serde_json::json!({ "outcome": "error" }).to_string(),
        );
        wt_path
    };

    let wt_redone = make_dirty_run("DIRTY_REDONE");
    let out = blyte_output(root, &["review", "DIRTY_REDONE", "--verdict", "redone"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "review redone failed: {stdout}");
    assert!(
        !wt_redone.exists(),
        "redone verdict must remove dirty worktree immediately"
    );

    let wt_dismissed = make_dirty_run("DIRTY_DISMISSED");
    let out = blyte_output(
        root,
        &["review", "DIRTY_DISMISSED", "--verdict", "dismissed"],
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "review dismissed failed: {stdout}");
    assert!(
        !wt_dismissed.exists(),
        "dismissed verdict must remove dirty worktree immediately"
    );

    let wt_clean_redone = make_dirty_run("CLEAN_REDONE");
    write_file(
        &wt_dir.join("CLEAN_REDONE.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );
    let wt_clean_dismissed = make_dirty_run("CLEAN_DISMISSED");
    write_file(
        &wt_dir.join("CLEAN_DISMISSED.verdict.json"),
        &serde_json::json!({ "verdict": "dismissed" }).to_string(),
    );

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        !wt_clean_redone.exists(),
        "clean must remove dirty redone worktree"
    );
    assert!(
        !wt_clean_dismissed.exists(),
        "clean must remove dirty dismissed worktree"
    );
}

#[test]
fn test_clean_removes_landed_and_archived_combine_worktrees_immediately() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();

    let landed_wt = wt_dir.join("combine-req-landed");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-landed",
            landed_wt.to_str().unwrap(),
        ],
    );
    write_file(&landed_wt.join("landed.txt"), "landed\n");
    git(&landed_wt, &["add", "."]);
    git(&landed_wt, &["commit", "-qm", "landed", "--no-gpg-sign"]);
    let landed_head = git(&landed_wt, &["rev-parse", "HEAD"]);
    write_file(
        &combined_dir.join("req-landed.published.json"),
        &serde_json::json!({
            "pushed_commit": landed_head,
            "landed_head": landed_head,
        })
        .to_string(),
    );

    let archived_wt = wt_dir.join("combine-req-archived");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-archived",
            archived_wt.to_str().unwrap(),
        ],
    );
    write_file(&archived_wt.join("archived.txt"), "archived\n");
    git(&archived_wt, &["add", "."]);
    git(
        &archived_wt,
        &["commit", "-qm", "archived", "--no-gpg-sign"],
    );
    write_file(
        &combined_dir.join("req-archived.published.json"),
        &serde_json::json!({
            "archived_at": 1002,
        })
        .to_string(),
    );

    let active_wt = wt_dir.join("combine-req-active");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-active",
            active_wt.to_str().unwrap(),
        ],
    );
    write_file(&active_wt.join("active.txt"), "active\n");
    git(&active_wt, &["add", "."]);
    git(&active_wt, &["commit", "-qm", "active", "--no-gpg-sign"]);

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean failed: {stdout}");
    assert!(
        !landed_wt.exists(),
        "landed combine worktree should be removed immediately; stdout: {stdout}"
    );
    assert!(
        !archived_wt.exists(),
        "archived combine worktree should be removed immediately; stdout: {stdout}"
    );
    assert!(
        active_wt.exists(),
        "active unmerged combine worktree should be kept; stdout: {stdout}"
    );

    let landed_branch = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/blyte/req-landed"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        !landed_branch.status.success(),
        "blyte/req-landed branch should be deleted"
    );
    let archived_branch = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/blyte/req-archived"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        !archived_branch.status.success(),
        "blyte/req-archived branch should be deleted"
    );
}

#[test]
fn test_clean_caches_flag_and_oversized_land_target_pruning() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");

    let land_target = wt_dir.join("land-target");
    let base_target = wt_dir.join("base-check").join("target");
    let sccache_dir = wt_dir.join("sccache");
    write_file(&land_target.join("big.bin"), "1234567890");
    write_file(&base_target.join("cached.bin"), "abcdefghij");
    write_file(&sccache_dir.join("ab/object.bin"), "sccache-entry");

    let clean_no_caches = blyte_output(root, &["clean"]);
    assert!(
        clean_no_caches.status.success(),
        "clean without --caches failed: {}",
        String::from_utf8_lossy(&clean_no_caches.stdout)
    );
    assert!(
        sccache_dir.exists(),
        "clean without --caches must keep .wt/sccache"
    );

    let dry_out = blyte_output(root, &["clean", "--caches", "--dry-run"]);
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    assert!(
        dry_out.status.success(),
        "clean --caches --dry-run failed: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would remove .wt/sccache"),
        "dry-run --caches must report .wt/sccache; stdout: {dry_stdout}"
    );
    assert!(sccache_dir.exists(), "dry-run must not remove .wt/sccache");

    let out = blyte_output(root, &["clean", "--caches"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(out.status.success(), "clean --caches failed: {stdout}");
    assert!(
        !land_target.exists(),
        "--caches must remove .wt/land-target; stdout: {stdout}"
    );
    assert!(
        !base_target.exists(),
        "--caches must remove .wt/base-check/target; stdout: {stdout}"
    );
    assert!(
        !sccache_dir.exists(),
        "--caches must remove .wt/sccache; stdout: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/sccache"),
        "--caches must report removed .wt/sccache; stdout: {stdout}"
    );

    write_file(&land_target.join("oversized.bin"), "0123456789abcdef");
    let (freed_idle, had_err) =
        blyte_cli::clean::clean_caches_with_threshold(root, false, 4, false, true);
    assert!(!had_err);
    assert!(freed_idle > 0, "idle oversized land-target must be pruned");
    assert!(!land_target.exists());

    write_file(&land_target.join("oversized.bin"), "0123456789abcdef");
    let lock_path = wt_dir.join("land-check.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("lock should be acquired");
    let (freed_locked, _) =
        blyte_cli::clean::clean_caches_with_threshold(root, false, 4, false, true);
    assert_eq!(freed_locked, 0, "locked land-target must not be pruned");
    assert!(land_target.exists());
    drop(lock_guard);
}

#[test]
fn test_ephemeral_base_worktree_removed_on_completion() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);

    let shared = blyte_cli::dispatch::BaseWorktreeGuard::acquire(root, &wt_dir, "RUN_1", &head)
        .expect("acquire shared base-check");
    assert!(shared.is_reusable());
    let shared_path = shared.path().to_path_buf();
    assert_eq!(shared_path, wt_dir.join("base-check"));
    assert!(shared_path.exists());

    let ephemeral = blyte_cli::dispatch::BaseWorktreeGuard::acquire(root, &wt_dir, "RUN_2", &head)
        .expect("acquire ephemeral base fallback");
    assert!(!ephemeral.is_reusable());
    let ephemeral_path = ephemeral.path().to_path_buf();
    assert_eq!(ephemeral_path, wt_dir.join("RUN_2.base"));
    assert!(ephemeral_path.exists());

    drop(ephemeral);
    assert!(
        !ephemeral_path.exists(),
        "ephemeral <id>.base worktree must be removed immediately when base check completes"
    );

    drop(shared);
    assert!(
        shared_path.exists(),
        "shared .wt/base-check must persist for warm incremental builds"
    );
}

#[test]
fn test_clean_caches_dry_run_does_not_double_count_or_double_print_oversized_land_target() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let land_target = wt_dir.join("land-target");
    write_file(&land_target.join("oversized.bin"), "0123456789abcdef");
    let expected_size = blyte_cli::clean::dir_size(&land_target);
    assert!(expected_size > 4);

    let stats =
        blyte_cli::clean::clean_repo_with_caches_and_threshold(root, 7, true, None, true, true, 4);
    assert!(!stats.had_errors);
    assert_eq!(
        stats.freed_bytes, expected_size,
        "dry-run with --caches must count oversized .wt/land-target once, not twice"
    );

    let lock_path = wt_dir.join("land-check.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("lock should be acquired");
    let out = blyte_output(root, &["clean", "--caches", "--dry-run"]);
    drop(lock_guard);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        out.status.success(),
        "clean --caches --dry-run failed: {stdout}"
    );
    assert_eq!(
        stdout.matches("kept .wt/land-target (in use)").count(),
        1,
        "locked .wt/land-target must be printed once, not twice: {stdout}"
    );
}

#[test]
fn test_clean_prunes_oversized_base_check_target_when_unlocked_and_preserves_worktree() {
    let repo = init_repo();
    let root = repo.path();
    let base_sha = git(root, &["rev-parse", "HEAD"]);
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let shared = blyte_cli::dispatch::BaseWorktreeGuard::acquire(root, &wt_dir, "BASE1", &base_sha)
        .expect("acquire shared base-check");
    let base_wt = shared.path().to_path_buf();
    assert_eq!(base_wt, wt_dir.join("base-check"));
    drop(shared);

    let base_target = base_wt.join("target");
    write_file(
        &base_target.join("debug").join("artifact.bin"),
        "0123456789abcdef",
    );
    let expected_size = blyte_cli::clean::dir_size(&base_target);
    assert!(expected_size > 8);

    let under_threshold_cfg = blyte_cli::clean::CachePruneConfig {
        base_target_max_bytes: expected_size + 1024,
        ..Default::default()
    };
    let stats_under = blyte_cli::clean::clean_repo_with_cache_config(
        root,
        0,
        false,
        None,
        true,
        false,
        under_threshold_cfg,
    );
    assert!(!stats_under.had_errors);
    assert_eq!(stats_under.freed_bytes, 0);
    assert!(
        base_target.exists(),
        "fresh .wt/base-check/target under size threshold must be kept"
    );
    assert!(
        base_wt.is_dir(),
        ".wt/base-check worktree must never be deleted by normal clean"
    );

    let oversized_cfg = blyte_cli::clean::CachePruneConfig {
        base_target_max_bytes: 8,
        ..Default::default()
    };
    let lock_path = wt_dir.join("base-check.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("acquire base-check lock");

    let (dry_locked_freed, dry_locked_err) =
        blyte_cli::clean::clean_caches_with_config(root, false, oversized_cfg, true, true);
    assert!(!dry_locked_err);
    assert_eq!(dry_locked_freed, 0);

    let stats_locked = blyte_cli::clean::clean_repo_with_cache_config(
        root,
        0,
        false,
        None,
        true,
        false,
        oversized_cfg,
    );
    assert!(!stats_locked.had_errors);
    assert_eq!(stats_locked.freed_bytes, 0);
    assert!(
        base_target.exists(),
        "locked oversized .wt/base-check/target must not be pruned"
    );
    drop(lock_guard);

    let (dry_unlocked_freed, dry_unlocked_err) =
        blyte_cli::clean::clean_caches_with_config(root, false, oversized_cfg, true, true);
    assert!(!dry_unlocked_err);
    assert_eq!(dry_unlocked_freed, expected_size);
    assert!(
        base_target.exists(),
        "dry-run must not remove .wt/base-check/target"
    );

    let stats_pruned = blyte_cli::clean::clean_repo_with_cache_config(
        root,
        0,
        false,
        None,
        true,
        false,
        oversized_cfg,
    );
    assert!(!stats_pruned.had_errors);
    assert_eq!(stats_pruned.freed_bytes, expected_size);
    assert!(
        !base_target.exists(),
        "unlocked oversized .wt/base-check/target must be pruned"
    );
    assert!(
        base_wt.is_dir(),
        ".wt/base-check worktree itself must be preserved after pruning its target/"
    );
}

#[test]
fn test_clean_prunes_stale_base_check_target_when_unlocked_and_preserves_when_locked() {
    let repo = init_repo();
    let root = repo.path();
    let base_sha = git(root, &["rev-parse", "HEAD"]);
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let shared = blyte_cli::dispatch::BaseWorktreeGuard::acquire(root, &wt_dir, "BASE2", &base_sha)
        .expect("acquire shared base-check");
    let base_wt = shared.path().to_path_buf();
    drop(shared);

    let base_target = base_wt.join("target");
    write_file(&base_target.join("debug").join("small.bin"), "small");
    let expected_size = blyte_cli::clean::dir_size(&base_target);

    let now = std::time::SystemTime::now();
    let not_stale_cfg = blyte_cli::clean::CachePruneConfig {
        base_target_max_bytes: blyte_cli::clean::BASE_CHECK_TARGET_AUTO_PRUNE_BYTES,
        base_target_stale_days: blyte_cli::clean::BASE_CHECK_TARGET_STALE_DAYS,
        now: now + std::time::Duration::from_secs(7 * 86400 - 60),
        ..Default::default()
    };
    let (fresh_freed, fresh_err) =
        blyte_cli::clean::clean_caches_with_config(root, false, not_stale_cfg, false, true);
    assert!(!fresh_err);
    assert_eq!(fresh_freed, 0);
    assert!(
        base_target.exists(),
        ".wt/base-check/target modified within 7 days must be preserved"
    );

    let stale_cfg = blyte_cli::clean::CachePruneConfig {
        base_target_max_bytes: blyte_cli::clean::BASE_CHECK_TARGET_AUTO_PRUNE_BYTES,
        base_target_stale_days: blyte_cli::clean::BASE_CHECK_TARGET_STALE_DAYS,
        now: now + std::time::Duration::from_secs(8 * 86400),
        ..Default::default()
    };

    let lock_path = wt_dir.join("base-check.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&lock_path)
        .unwrap()
        .expect("acquire base-check lock");
    let stats_locked = blyte_cli::clean::clean_repo_with_cache_config(
        root, 0, false, None, true, false, stale_cfg,
    );
    assert!(!stats_locked.had_errors);
    assert_eq!(stats_locked.freed_bytes, 0);
    assert!(
        base_target.exists(),
        "locked stale .wt/base-check/target must be preserved"
    );
    drop(lock_guard);

    let stats_pruned = blyte_cli::clean::clean_repo_with_cache_config(
        root, 0, false, None, true, false, stale_cfg,
    );
    assert!(!stats_pruned.had_errors);
    assert_eq!(stats_pruned.freed_bytes, expected_size);
    assert!(
        !base_target.exists(),
        "unlocked stale (>7d) .wt/base-check/target must be pruned"
    );
    assert!(
        base_wt.is_dir(),
        ".wt/base-check worktree itself must be preserved after pruning stale target/"
    );
}

#[test]
fn test_clean_caches_cli_reports_base_check_target_reclaimed_and_in_use() {
    let repo = init_repo();
    let root = repo.path();
    let base_sha = git(root, &["rev-parse", "HEAD"]);
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let shared = blyte_cli::dispatch::BaseWorktreeGuard::acquire(root, &wt_dir, "BASE3", &base_sha)
        .expect("acquire shared base-check");
    let base_wt = shared.path().to_path_buf();
    let base_target = base_wt.join("target");
    write_file(
        &base_target.join("debug").join("artifact.bin"),
        "0123456789abcdef",
    );

    let locked_out = blyte_output(root, &["clean", "--caches", "--dry-run"]);
    let locked_stdout = String::from_utf8_lossy(&locked_out.stdout);
    assert!(
        locked_out.status.success(),
        "clean --caches --dry-run while locked failed: {locked_stdout}"
    );
    assert!(
        locked_stdout.contains("kept .wt/base-check/target (in use)"),
        "expected in-use message for locked .wt/base-check/target: {locked_stdout}"
    );
    drop(shared);

    let dry_out = blyte_output(root, &["clean", "--caches", "--dry-run"]);
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    assert!(
        dry_out.status.success(),
        "clean --caches --dry-run failed: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would remove .wt/base-check/target (cache, "),
        "expected dry-run message for .wt/base-check/target: {dry_stdout}"
    );
    assert!(base_target.exists());

    let clean_out = blyte_output(root, &["clean", "--caches"]);
    let clean_stdout = String::from_utf8_lossy(&clean_out.stdout);
    assert!(
        clean_out.status.success(),
        "clean --caches failed: {clean_stdout}"
    );
    assert!(
        clean_stdout.contains("removed .wt/base-check/target (cache, "),
        "expected removed message for .wt/base-check/target: {clean_stdout}"
    );
    assert!(!base_target.exists());
    assert!(
        base_wt.is_dir(),
        ".wt/base-check worktree itself must be preserved by blyte clean --caches"
    );
}

#[test]
fn test_clean_repo_and_clean_on_review_do_not_remove_dir_all_when_git_worktree_remove_fails() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let run_wt = wt_dir.join("LOCKED1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/LOCKED1",
            run_wt.to_str().unwrap(),
        ],
    );
    write_file(&run_wt.join("work.txt"), "discarded\n");
    git(&run_wt, &["add", "."]);
    git(&run_wt, &["commit", "-qm", "feat: locked", "--no-gpg-sign"]);

    write_file(
        &wt_dir.join("LOCKED1.start.json"),
        &serde_json::json!({ "id": "LOCKED1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("LOCKED1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("LOCKED1.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );

    git(root, &["worktree", "lock", run_wt.to_str().unwrap()]);

    blyte_cli::clean::clean_on_review(root, "LOCKED1");
    assert!(
        run_wt.exists(),
        "clean_on_review must not fall back to remove_dir_all on locked worktree"
    );

    let stats = blyte_cli::clean::clean_repo(root, 7, false, None, true);
    assert!(
        stats.had_errors,
        "clean_repo must surface git worktree remove failure via had_errors"
    );
    assert!(
        run_wt.exists(),
        "clean_repo must not fall back to remove_dir_all on locked worktree"
    );

    git(root, &["worktree", "unlock", run_wt.to_str().unwrap()]);
}

#[test]
fn test_clean_after_land_respects_in_use_locks_live_pids_and_remove_failures() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");

    let run_wt = wt_dir.join("LAND1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/LAND1",
            run_wt.to_str().unwrap(),
        ],
    );
    write_file(&run_wt.join("landed.txt"), "done\n");
    git(&run_wt, &["add", "."]);
    git(&run_wt, &["commit", "-qm", "feat: landed", "--no-gpg-sign"]);

    let combine_wt = wt_dir.join("combine-req-safe");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-safe",
            combine_wt.to_str().unwrap(),
            "wip/LAND1",
        ],
    );
    git(root, &["merge", "--ff-only", "blyte/req-safe"]);

    write_file(
        &wt_dir.join("LAND1.start.json"),
        &serde_json::json!({
            "id": "LAND1",
            "request": "req-safe",
            "pid": 999999,
            "started_at": 1000
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("LAND1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let err_cwds: Result<Vec<std::path::PathBuf>, String> = Err("procfs unavailable".to_string());
    blyte_cli::clean::clean_after_land_with_cwds(root, "req-safe", &err_cwds);
    assert!(
        combine_wt.exists() && run_wt.exists(),
        "clean_after_land must fail closed when process cwds cannot be inspected"
    );

    let in_use_cwds = Ok(vec![combine_wt.clone(), run_wt.clone()]);
    blyte_cli::clean::clean_after_land_with_cwds(root, "req-safe", &in_use_cwds);
    assert!(
        combine_wt.exists() && run_wt.exists(),
        "clean_after_land must keep worktrees that are in use by a process"
    );

    git(root, &["worktree", "lock", combine_wt.to_str().unwrap()]);
    git(root, &["worktree", "lock", run_wt.to_str().unwrap()]);
    let empty_cwds = Ok(Vec::new());
    blyte_cli::clean::clean_after_land_with_cwds(root, "req-safe", &empty_cwds);
    assert!(
        combine_wt.exists() && run_wt.exists(),
        "clean_after_land must keep git-locked worktrees"
    );

    git(root, &["worktree", "unlock", combine_wt.to_str().unwrap()]);
    git(root, &["worktree", "unlock", run_wt.to_str().unwrap()]);

    write_file(
        &wt_dir.join("LAND1.start.json"),
        &serde_json::json!({
            "id": "LAND1",
            "request": "req-safe",
            "pid": std::process::id(),
            "started_at": u64::MAX
        })
        .to_string(),
    );
    blyte_cli::clean::clean_after_land_with_cwds(root, "req-safe", &empty_cwds);
    assert!(
        !combine_wt.exists(),
        "unlocked idle combine worktree should be removed"
    );
    assert!(
        run_wt.exists(),
        "clean_after_land must keep constituent worktree with a live PID"
    );

    let non_wt_combine = wt_dir.join("combine-req-not-wt");
    write_file(&non_wt_combine.join("keep.txt"), "not a git worktree\n");
    blyte_cli::clean::clean_after_land_with_cwds(root, "req-not-wt", &empty_cwds);
    assert!(
        non_wt_combine.exists(),
        "clean_after_land must not fall back to remove_dir_all when git worktree remove fails"
    );
}

#[test]
fn test_clean_superseded_request_respects_locks_in_use_dirty_live_pid_and_current_request() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");

    let run_clean = wt_dir.join("SUP1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/SUP1",
            run_clean.to_str().unwrap(),
        ],
    );
    write_file(&run_clean.join("sup1.txt"), "old work\n");
    git(&run_clean, &["add", "."]);
    git(
        &run_clean,
        &["commit", "-qm", "feat: sup1", "--no-gpg-sign"],
    );

    let run_dirty = wt_dir.join("SUP_DIRTY");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/SUP_DIRTY",
            run_dirty.to_str().unwrap(),
        ],
    );
    write_file(&run_dirty.join("uncommitted.txt"), "wip\n");

    let combine_wt = wt_dir.join("combine-req-old");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-old",
            combine_wt.to_str().unwrap(),
            "wip/SUP1",
        ],
    );

    write_file(
        &wt_dir.join("SUP1.start.json"),
        &serde_json::json!({
            "id": "SUP1",
            "request": "req-old",
            "pid": 999999,
            "started_at": 1000
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("SUP_DIRTY.start.json"),
        &serde_json::json!({
            "id": "SUP_DIRTY",
            "request": "req-old",
            "pid": 999999,
            "started_at": 1000
        })
        .to_string(),
    );

    let err_cwds: Result<Vec<std::path::PathBuf>, String> = Err("procfs unavailable".to_string());
    let w_err = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-old",
        Some("req-new"),
        &err_cwds,
    );
    assert!(!w_err.is_empty());
    assert!(
        combine_wt.exists() && run_clean.exists(),
        "must fail closed when process cwds cannot be inspected"
    );

    let in_use_cwds = Ok(vec![combine_wt.clone(), run_clean.clone()]);
    let w_use = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-old",
        Some("req-new"),
        &in_use_cwds,
    );
    assert!(!w_use.is_empty());
    assert!(
        combine_wt.exists() && run_clean.exists(),
        "must keep worktrees in use by another process"
    );

    git(root, &["worktree", "lock", combine_wt.to_str().unwrap()]);
    git(root, &["worktree", "lock", run_clean.to_str().unwrap()]);
    let empty_cwds = Ok(Vec::new());
    let w_lock = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-old",
        Some("req-new"),
        &empty_cwds,
    );
    assert!(!w_lock.is_empty());
    assert!(
        combine_wt.exists() && run_clean.exists(),
        "must keep git-locked worktrees"
    );

    git(root, &["worktree", "unlock", combine_wt.to_str().unwrap()]);
    git(root, &["worktree", "unlock", run_clean.to_str().unwrap()]);

    let w_self = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-old",
        Some("req-old"),
        &empty_cwds,
    );
    assert!(w_self.is_empty());
    assert!(
        combine_wt.exists() && run_clean.exists(),
        "must skip when superseded_request equals current_request"
    );

    let w_ok = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-old",
        Some("req-new"),
        &empty_cwds,
    );
    assert!(
        !combine_wt.exists(),
        "unlocked combine worktree must be removed"
    );
    assert!(
        !run_clean.exists(),
        "unlocked clean superseded constituent worktree must be removed"
    );
    assert!(
        run_dirty.exists(),
        "constituent worktree with uncommitted changes must be kept"
    );
    assert!(
        w_ok.iter().any(|w| w.contains("uncommitted changes")),
        "keeping dirty worktree must log a warning: {w_ok:?}"
    );
    assert!(
        !blyte_cli::removal_record::path(root, "SUP1").exists(),
        "unmerged superseded run must not write a merged removal record"
    );

    let non_wt_combine = wt_dir.join("combine-req-not-wt");
    write_file(&non_wt_combine.join("keep.txt"), "not a git worktree\n");
    let w_non_wt = blyte_cli::clean::clean_superseded_request_with_cwds(
        root,
        "req-not-wt",
        Some("req-new"),
        &empty_cwds,
    );
    assert!(!w_non_wt.is_empty());
    assert!(
        non_wt_combine.exists(),
        "must not fall back to remove_dir_all when git worktree remove fails"
    );
}

#[test]
fn test_clean_does_not_delete_locked_combine_worktree_and_reports_error() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();

    let locked_wt = wt_dir.join("combine-req-locked");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-locked",
            locked_wt.to_str().unwrap(),
        ],
    );
    write_file(&locked_wt.join("locked.txt"), "locked\n");
    git(&locked_wt, &["add", "."]);
    git(&locked_wt, &["commit", "-qm", "locked", "--no-gpg-sign"]);
    let landed_head = git(&locked_wt, &["rev-parse", "HEAD"]);
    write_file(
        &combined_dir.join("req-locked.published.json"),
        &serde_json::json!({
            "pushed_commit": landed_head,
            "landed_head": landed_head,
        })
        .to_string(),
    );
    git(root, &["worktree", "lock", locked_wt.to_str().unwrap()]);

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "clean should fail when a locked combine worktree cannot be removed; stdout: {stdout}; stderr: {stderr}"
    );
    assert!(
        stderr.contains("error: could not remove"),
        "clean stderr should report removal failure; stderr: {stderr}"
    );
    assert!(
        locked_wt.exists(),
        "locked combine worktree must not be deleted behind git's back"
    );
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/blyte/req-locked"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        branch_check.status.success(),
        "branch of locked combine worktree must not be deleted"
    );
}

#[test]
fn test_clean_keeps_conflict_and_check_failed_combine_worktrees_at_base() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let base = git(root, &["rev-parse", "HEAD"]);

    let conflict_wt = wt_dir.join("combine-req-conflict");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-conflict",
            conflict_wt.to_str().unwrap(),
            &base,
        ],
    );
    write_file(
        &combined_dir.join("req-conflict.json"),
        &serde_json::json!({
            "request": "req-conflict",
            "state": "conflict",
            "branch": "blyte/req-conflict",
            "base": base,
            "runs": [{ "id": "C1", "tip": base }],
            "commits": [],
            "check": "ran",
            "conflicting_run": "C1",
            "conflicting_files": ["a.txt"],
        })
        .to_string(),
    );

    let checkfail_wt = wt_dir.join("combine-req-checkfail");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-checkfail",
            checkfail_wt.to_str().unwrap(),
            &base,
        ],
    );
    write_file(
        &combined_dir.join("req-checkfail.json"),
        &serde_json::json!({
            "request": "req-checkfail",
            "state": "check_failed",
            "branch": "blyte/req-checkfail",
            "base": base,
            "runs": [{ "id": "F1", "tip": base }],
            "commits": [],
            "check": "ran",
            "failing_step": "cargo test",
        })
        .to_string(),
    );

    let dirty_wt = wt_dir.join("combine-req-dirty");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-dirty",
            dirty_wt.to_str().unwrap(),
            &base,
        ],
    );
    write_file(&dirty_wt.join("dirty_done.txt"), "done\n");
    git(&dirty_wt, &["add", "dirty_done.txt"]);
    git(
        &dirty_wt,
        &["commit", "-qm", "dirty merged", "--no-gpg-sign"],
    );
    let dirty_head = git(&dirty_wt, &["rev-parse", "HEAD"]);
    git(root, &["branch", "wip/D1", &dirty_head]);
    git(root, &["merge", "--ff-only", "blyte/req-dirty"]);
    write_file(&dirty_wt.join("untracked.txt"), "wip\n");
    write_file(
        &combined_dir.join("req-dirty.json"),
        &serde_json::json!({
            "request": "req-dirty",
            "state": "combined",
            "branch": "blyte/req-dirty",
            "base": base,
            "runs": [{ "id": "D1", "tip": dirty_head }],
            "commits": [dirty_head],
            "check": "ran",
        })
        .to_string(),
    );

    let merged_wt = wt_dir.join("combine-req-merged");
    let merged_base = git(root, &["rev-parse", "HEAD"]);
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-merged",
            merged_wt.to_str().unwrap(),
            &merged_base,
        ],
    );
    write_file(&merged_wt.join("merged.txt"), "merged\n");
    git(&merged_wt, &["add", "merged.txt"]);
    git(&merged_wt, &["commit", "-qm", "merged", "--no-gpg-sign"]);
    let merged_head = git(&merged_wt, &["rev-parse", "HEAD"]);
    git(root, &["branch", "wip/M1", &merged_head]);
    git(root, &["merge", "--ff-only", "blyte/req-merged"]);
    write_file(
        &combined_dir.join("req-merged.json"),
        &serde_json::json!({
            "request": "req-merged",
            "state": "combined",
            "branch": "blyte/req-merged",
            "base": merged_base,
            "runs": [{ "id": "M1", "tip": merged_head }],
            "commits": [merged_head],
            "check": "ran",
        })
        .to_string(),
    );

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean failed; stdout: {stdout}; stderr: {stderr}"
    );
    assert!(
        conflict_wt.exists(),
        "conflict combine worktree at base must not be removed; stdout: {stdout}"
    );
    assert!(
        checkfail_wt.exists(),
        "check_failed combine worktree at base must not be removed; stdout: {stdout}"
    );
    assert!(
        dirty_wt.exists(),
        "combined worktree with uncommitted changes must not be removed; stdout: {stdout}"
    );
    assert!(
        !merged_wt.exists(),
        "clean merged CombineState::Combined worktree should still be removed; stdout: {stdout}"
    );
    assert!(
        stdout.contains("removed .wt/combine-req-merged (combine worktree (merged)"),
        "expected merged combine worktree removal reason; stdout: {stdout}"
    );

    let stats_zero_idle =
        blyte_cli::clean::clean_repo_with_options(root, 14, false, None, true, 0, Some(Ok(vec![])));
    assert!(!stats_zero_idle.had_errors);
    assert!(
        conflict_wt.exists(),
        "conflict combine worktree must remain kept even with 0 idle days"
    );
    assert!(
        checkfail_wt.exists(),
        "check_failed combine worktree must remain kept even with 0 idle days"
    );
}

#[test]
fn test_low_disk_guard_env_disable_and_auto_prune_on_combine_and_dispatch() {
    let repo = init_repo();
    let root = repo.path();
    write_file(&root.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    git(root, &["add", "-f", "blyte.toml"]);
    git(root, &["commit", "-qm", "add blyte.toml", "--no-gpg-sign"]);
    let base = git(root, &["rev-parse", "HEAD"]);

    git(root, &["checkout", "-qb", "wip/R1"]);
    write_file(&root.join("feature.txt"), "hello\n");
    git(root, &["add", "feature.txt"]);
    git(
        root,
        &["commit", "-qm", "feat: add feature", "--no-gpg-sign"],
    );
    git(root, &["checkout", "-q", "main"]);

    let wt = root.join(".wt");
    write_file(
        &wt.join("R1.start.json"),
        &serde_json::json!({
            "id": "R1",
            "request": "req-disk",
            "base": "main",
            "base_sha": base,
            "started_at": 100,
        })
        .to_string(),
    );
    write_file(
        &wt.join("R1.json"),
        &serde_json::json!({
            "id": "R1",
            "outcome": "verified",
            "branch": "wip/R1",
        })
        .to_string(),
    );

    let land_target = wt.join("land-target");
    let base_target = wt.join("base-check").join("target");
    let sccache = wt.join("sccache");
    write_file(&land_target.join("blob.bin"), "land-cache-bytes");
    write_file(&base_target.join("blob.bin"), "base-cache-bytes");
    write_file(&sccache.join("blob.bin"), "sccache-bytes");

    let run_with_env = |args: &[&str], env_val: &str| {
        let env_dir = tempfile::tempdir().unwrap();
        Command::new(env!("CARGO_BIN_EXE_blyte"))
            .args(args)
            .current_dir(root)
            .env_remove("BLYTE_MODEL_SHELL")
            .env("BLYTE_NO_UPDATE_CHECK", "1")
            .env("BLYTE_SKIP_AUTH_HEALTH_CHECK", "1")
            .env("BLYTE_MIN_FREE_BYTES", env_val)
            .env("BLYTE_ENV_FILE", "")
            .env("BLYTE_STATE_DIR", env_dir.path().join("state"))
            .env("BLYTE_GATE_SLOT_DIR", env_dir.path().join("slots"))
            .env("HOME", env_dir.path().join("home"))
            .env("XDG_CONFIG_HOME", env_dir.path().join("home/.config"))
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap()
    };

    let disabled_combine = run_with_env(&["combine", "req-disk"], "0");
    assert!(
        disabled_combine.status.success(),
        "combine with BLYTE_MIN_FREE_BYTES=0 should succeed; stderr: {}",
        String::from_utf8_lossy(&disabled_combine.stderr)
    );
    assert!(
        land_target.exists() && base_target.exists() && sccache.exists(),
        "BLYTE_MIN_FREE_BYTES=0 must disable low-disk cache pruning"
    );

    std::fs::remove_file(wt.join("combined").join("req-disk.json")).unwrap();
    git(
        root,
        &["worktree", "remove", "--force", ".wt/combine-req-disk"],
    );
    git(root, &["branch", "-D", "blyte/req-disk"]);

    let low_disk_combine = run_with_env(&["combine", "req-disk"], &u64::MAX.to_string());
    let low_stderr = String::from_utf8_lossy(&low_disk_combine.stderr);
    assert!(
        !land_target.exists() && !base_target.exists() && !sccache.exists(),
        "low-disk combine should prune all unlocked build caches; stderr: {low_stderr}"
    );
    assert!(
        low_stderr.contains("blyte: low disk space") && low_stderr.contains("pruned"),
        "low-disk combine should print prune notice to stderr; stderr: {low_stderr}"
    );

    write_file(&land_target.join("blob.bin"), "land-cache-bytes");
    write_file(&base_target.join("blob.bin"), "base-cache-bytes");
    write_file(&sccache.join("blob.bin"), "sccache-bytes");

    let disabled_dispatch = run_with_env(
        &["dispatch", "D0", "missing-task.md", "--gate", "true"],
        "0",
    );
    assert!(!disabled_dispatch.status.success());
    assert!(
        land_target.exists() && base_target.exists() && sccache.exists(),
        "dispatch with BLYTE_MIN_FREE_BYTES=0 must not prune caches"
    );

    let low_disk_dispatch = run_with_env(
        &["dispatch", "D1", "missing-task.md", "--gate", "true"],
        &u64::MAX.to_string(),
    );
    let dispatch_stderr = String::from_utf8_lossy(&low_disk_dispatch.stderr);
    assert!(
        !land_target.exists() && !base_target.exists() && !sccache.exists(),
        "low-disk dispatch should prune unlocked build caches before worktree creation; stderr: {dispatch_stderr}"
    );
    assert!(
        dispatch_stderr.contains("blyte: low disk space") && dispatch_stderr.contains("pruned"),
        "low-disk dispatch should print prune notice to stderr; stderr: {dispatch_stderr}"
    );
    assert!(
        !wt.join("D1").exists(),
        "dispatch must not create a worktree when failing pre-flight"
    );
}

#[test]
fn test_clean_prunes_gitignored_env_and_build_dirs_from_kept_worktree_and_respects_dry_run() {
    let repo = init_repo();
    let root = repo.path();
    write_file(
        &root.join(".gitignore"),
        ".venv/\nvenv/\ntarget/\nnode_modules/\n",
    );
    git(root, &["add", ".gitignore"]);
    git(
        root,
        &["commit", "-qm", "chore: gitignore", "--no-gpg-sign"],
    );

    let wt_path = root.join(".wt/P1");
    git(
        root,
        &["worktree", "add", "-b", "wip/P1", wt_path.to_str().unwrap()],
    );
    write_file(&wt_path.join("src/lib.rs"), "pub fn work() {}\n");
    git(&wt_path, &["add", "src/lib.rs"]);
    git(
        &wt_path,
        &["commit", "-qm", "feat: unmerged work", "--no-gpg-sign"],
    );

    let wt_dir = root.join(".wt");
    write_file(
        &wt_dir.join("P1.start.json"),
        &serde_json::json!({ "id": "P1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("P1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("P1.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );

    let venv_dir = wt_path.join(".venv");
    let venv2_dir = wt_path.join("venv");
    let target_dir = wt_path.join("target");
    let node_modules_dir = wt_path.join("node_modules");
    write_file(&venv_dir.join("lib/pkg.py"), &"a".repeat(2048));
    write_file(&venv2_dir.join("lib/other.py"), &"b".repeat(1024));
    write_file(&target_dir.join("debug/bin"), &"c".repeat(4096));
    write_file(&node_modules_dir.join("pkg/index.js"), &"d".repeat(2048));

    let expected_freed = blyte_cli::clean::dir_size(&venv_dir)
        + blyte_cli::clean::dir_size(&venv2_dir)
        + blyte_cli::clean::dir_size(&target_dir)
        + blyte_cli::clean::dir_size(&node_modules_dir);
    assert!(expected_freed > 0);

    let dry = blyte_output(root, &["clean", "--dry-run"]);
    let dry_stdout = String::from_utf8_lossy(&dry.stdout);
    let dry_stderr = String::from_utf8_lossy(&dry.stderr);
    assert!(
        dry.status.success(),
        "clean --dry-run failed: stdout={dry_stdout} stderr={dry_stderr}"
    );
    assert!(
        dry_stdout.contains("kept .wt/P1 (not merged yet)"),
        "stdout: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would prune .wt/P1/.venv ("),
        "stdout: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would prune .wt/P1/venv ("),
        "stdout: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would prune .wt/P1/target ("),
        "stdout: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would prune .wt/P1/node_modules ("),
        "stdout: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains(&format!(
            "would free {}",
            blyte_cli::clean::format_size(expected_freed)
        )),
        "stdout: {dry_stdout}"
    );
    assert!(venv_dir.is_dir(), "--dry-run must not delete .venv");
    assert!(venv2_dir.is_dir(), "--dry-run must not delete venv");
    assert!(target_dir.is_dir(), "--dry-run must not delete target");
    assert!(
        node_modules_dir.is_dir(),
        "--dry-run must not delete node_modules"
    );

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("kept .wt/P1 (not merged yet)"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("pruned .wt/P1/.venv ("), "stdout: {stdout}");
    assert!(stdout.contains("pruned .wt/P1/venv ("), "stdout: {stdout}");
    assert!(
        stdout.contains("pruned .wt/P1/target ("),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains("pruned .wt/P1/node_modules ("),
        "stdout: {stdout}"
    );
    assert!(
        stdout.contains(&format!(
            "freed {}",
            blyte_cli::clean::format_size(expected_freed)
        )),
        "stdout: {stdout}"
    );

    assert!(!venv_dir.exists(), ".venv must be pruned");
    assert!(!venv2_dir.exists(), "venv must be pruned");
    assert!(!target_dir.exists(), "target must be pruned");
    assert!(!node_modules_dir.exists(), "node_modules must be pruned");
    assert!(wt_path.is_dir(), "kept worktree itself must remain");
    assert_eq!(
        std::fs::read_to_string(wt_path.join("src/lib.rs")).unwrap(),
        "pub fn work() {}\n",
        "tracked files in kept worktree must be preserved"
    );
    let branch_check = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/P1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        branch_check.status.success(),
        "unmerged branch must be preserved"
    );
}

#[test]
fn test_clean_skips_symlinks_tracked_running_edit_and_reserved_cache_worktrees() {
    let repo = init_repo();
    let root = repo.path();
    write_file(&root.join(".gitignore"), ".venv/\ntarget/\n");
    git(root, &["add", ".gitignore"]);
    git(
        root,
        &["commit", "-qm", "chore: gitignore", "--no-gpg-sign"],
    );

    let wt_dir = root.join(".wt");

    let wt_safe = wt_dir.join("SAFE1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/SAFE1",
            wt_safe.to_str().unwrap(),
        ],
    );
    write_file(&wt_safe.join("node_modules/pkg.js"), "tracked-pkg\n");
    git(&wt_safe, &["add", "node_modules/pkg.js"]);
    write_file(&wt_safe.join("target/forced.txt"), "force-tracked\n");
    git(&wt_safe, &["add", "-f", "target/forced.txt"]);
    git(
        &wt_safe,
        &["commit", "-qm", "feat: tracked dirs", "--no-gpg-sign"],
    );
    write_file(&wt_safe.join("venv/unignored.py"), "not ignored\n");

    let external_venv = tempfile::tempdir().unwrap();
    write_file(&external_venv.path().join("keep.py"), "external\n");
    #[cfg(unix)]
    std::os::unix::fs::symlink(external_venv.path(), wt_safe.join(".venv")).unwrap();

    write_file(
        &wt_dir.join("SAFE1.start.json"),
        &serde_json::json!({ "id": "SAFE1", "pid": 999999, "started_at": 1000 }).to_string(),
    );
    write_file(
        &wt_dir.join("SAFE1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let wt_running = wt_dir.join("RUN1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/RUN1",
            wt_running.to_str().unwrap(),
        ],
    );
    write_file(&wt_running.join(".venv/live.py"), &"x".repeat(2048));
    write_file(
        &wt_dir.join("RUN1.start.json"),
        &serde_json::json!({
            "id": "RUN1",
            "pid": std::process::id(),
            "started_at": 1000
        })
        .to_string(),
    );

    let wt_edit = wt_dir.join("EDIT1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/EDIT1",
            wt_edit.to_str().unwrap(),
        ],
    );
    write_file(&wt_edit.join("edit.txt"), "editing\n");
    git(&wt_edit, &["add", "edit.txt"]);
    git(&wt_edit, &["commit", "-qm", "feat: edit", "--no-gpg-sign"]);
    write_file(&wt_edit.join(".venv/edit.py"), &"e".repeat(2048));
    write_file(
        &wt_dir.join("EDIT1.edit.json"),
        &serde_json::json!({
            "id": "EDIT1",
            "base": "main",
            "base_sha": git(root, &["rev-parse", "main"]),
            "started_at": 1000
        })
        .to_string(),
    );

    let wt_base_check = wt_dir.join("base-check");
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            wt_base_check.to_str().unwrap(),
            "HEAD",
        ],
    );
    write_file(&wt_base_check.join(".venv/base.py"), &"b".repeat(2048));
    write_file(&wt_base_check.join("target/base.o"), &"b".repeat(2048));

    let wt_land_check = wt_dir.join("land-check");
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            wt_land_check.to_str().unwrap(),
            "HEAD",
        ],
    );
    write_file(&wt_land_check.join(".venv/land.py"), &"l".repeat(2048));
    write_file(&wt_land_check.join("target/land.o"), &"l".repeat(2048));

    let future_cfg = blyte_cli::clean::CachePruneConfig {
        now: std::time::SystemTime::now() + std::time::Duration::from_secs(7200),
        ..Default::default()
    };
    let stats = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, false, false, future_cfg,
    );
    assert!(!stats.had_errors);
    assert_eq!(
        stats.freed_bytes, 0,
        "none of the protected or non-prunable directories should be pruned"
    );

    #[cfg(unix)]
    {
        assert!(
            wt_safe.join(".venv").symlink_metadata().is_ok(),
            "symlink .venv must not be removed"
        );
        assert!(
            external_venv.path().join("keep.py").is_file(),
            "symlink target must not be touched"
        );
    }
    assert!(
        wt_safe.join("node_modules/pkg.js").is_file(),
        "tracked node_modules must not be pruned"
    );
    assert!(
        wt_safe.join("target/forced.txt").is_file(),
        "gitignored dir containing force-tracked files must not be pruned"
    );
    assert!(
        wt_safe.join("venv/unignored.py").is_file(),
        "untracked non-gitignored venv must not be pruned"
    );
    assert!(
        wt_running.join(".venv/live.py").is_file(),
        "running worktree .venv must not be pruned"
    );
    assert!(
        wt_edit.join(".venv/edit.py").is_file(),
        "open direct-edit worktree .venv must not be pruned"
    );
    assert!(
        wt_base_check.join(".venv/base.py").is_file()
            && wt_base_check.join("target/base.o").is_file(),
        "base-check worktree caches must not be pruned by kept-worktree pruner"
    );
    assert!(
        wt_land_check.join(".venv/land.py").is_file()
            && wt_land_check.join("target/land.o").is_file(),
        "land-check worktree caches must not be pruned by kept-worktree pruner"
    );
}

#[test]
fn test_clean_prunes_idle_manual_and_combine_worktree_caches_only_after_idle_window() {
    let repo = init_repo();
    let root = repo.path();
    write_file(&root.join(".gitignore"), ".venv/\ntarget/\n");
    git(root, &["add", ".gitignore"]);
    git(
        root,
        &["commit", "-qm", "chore: gitignore", "--no-gpg-sign"],
    );

    let wt_dir = root.join(".wt");

    let plan_wt = wt_dir.join("plan-IDLE1");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "feat/plan-idle",
            plan_wt.to_str().unwrap(),
        ],
    );
    write_file(&plan_wt.join("plan.txt"), "unmerged\n");
    git(&plan_wt, &["add", "plan.txt"]);
    git(&plan_wt, &["commit", "-qm", "feat: plan", "--no-gpg-sign"]);
    write_file(&plan_wt.join(".venv/pkg.py"), &"p".repeat(2048));

    let combine_wt = wt_dir.join("combine-req-idle");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-idle",
            combine_wt.to_str().unwrap(),
        ],
    );
    write_file(&combine_wt.join("comb.txt"), "unmerged\n");
    git(&combine_wt, &["add", "comb.txt"]);
    git(
        &combine_wt,
        &["commit", "-qm", "feat: combine", "--no-gpg-sign"],
    );
    write_file(&combine_wt.join("target/out.o"), &"t".repeat(2048));

    let recent_stats = blyte_cli::clean::clean_repo_with_cache_config(
        root,
        14,
        false,
        None,
        true,
        false,
        blyte_cli::clean::CachePruneConfig::default(),
    );
    assert!(!recent_stats.had_errors);
    assert_eq!(
        recent_stats.freed_bytes, 0,
        "recently modified manual/combine worktrees must not be pruned immediately"
    );
    assert!(plan_wt.join(".venv/pkg.py").is_file());
    assert!(combine_wt.join("target/out.o").is_file());

    let combine_lock = wt_dir.join("combine-req-idle.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&combine_lock)
        .unwrap()
        .expect("acquire combine lock");
    let future_cfg = blyte_cli::clean::CachePruneConfig {
        now: std::time::SystemTime::now()
            + std::time::Duration::from_secs(
                blyte_cli::clean::MANUAL_WORKTREE_PRUNE_IDLE_SECS + 60,
            ),
        ..Default::default()
    };
    let locked_stats = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, future_cfg,
    );
    drop(lock_guard);
    assert!(!locked_stats.had_errors);
    assert!(
        !plan_wt.join(".venv").exists(),
        "idle manual worktree .venv should be pruned after idle window"
    );
    assert!(plan_wt.is_dir(), "manual worktree itself must remain");
    assert!(
        combine_wt.join("target/out.o").is_file(),
        "locked combine worktree target must not be pruned"
    );

    let unlocked_stats = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, future_cfg,
    );
    assert!(!unlocked_stats.had_errors);
    assert!(unlocked_stats.freed_bytes > 0);
    assert!(
        !combine_wt.join("target").exists(),
        "unlocked idle combine worktree target should be pruned after idle window"
    );
    assert!(combine_wt.is_dir(), "combine worktree itself must remain");
}

fn set_file_mtime_days_ago(path: &Path, days: u64) {
    let ts = std::time::SystemTime::now() - std::time::Duration::from_secs(days * 86400 + 60);
    let file = std::fs::OpenOptions::new()
        .write(true)
        .open(path)
        .unwrap_or_else(|e| panic!("open {} for set_modified: {e}", path.display()));
    file.set_modified(ts)
        .unwrap_or_else(|e| panic!("set_modified {}: {e}", path.display()));
}

fn backdate_wt_git_admin(wt_path: &Path, days: u64) {
    let git_dir = std::path::PathBuf::from(git(wt_path, &["rev-parse", "--absolute-git-dir"]));
    set_file_mtime_days_ago(&git_dir.join("index"), days);
    set_file_mtime_days_ago(&git_dir.join("HEAD"), days);
}

#[test]
fn test_clean_prunes_caches_on_finished_direct_edit_and_removes_abandoned_edit_start() {
    let repo = init_repo();
    let root = repo.path();
    write_file(&root.join(".gitignore"), ".venv/\ntarget/\n");
    git(root, &["add", ".gitignore"]);
    git(
        root,
        &["commit", "-qm", "chore: gitignore", "--no-gpg-sign"],
    );
    let base = git(root, &["rev-parse", "HEAD"]);
    let wt_dir = root.join(".wt");

    let wt_done = wt_dir.join("EDIT_DONE");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/EDIT_DONE",
            wt_done.to_str().unwrap(),
        ],
    );
    write_file(&wt_done.join("done.txt"), "done\n");
    git(&wt_done, &["add", "done.txt"]);
    git(&wt_done, &["commit", "-qm", "feat: done", "--no-gpg-sign"]);
    write_file(&wt_done.join(".venv/pkg.py"), &"d".repeat(2048));
    write_file(
        &wt_dir.join("EDIT_DONE.start.json"),
        &serde_json::json!({ "id": "EDIT_DONE", "pid": 999999, "kind": "edit" }).to_string(),
    );
    write_file(
        &wt_dir.join("EDIT_DONE.edit.json"),
        &serde_json::json!({ "id": "EDIT_DONE", "base": "main", "base_sha": base, "started_at": 1000 })
            .to_string(),
    );
    write_file(
        &wt_dir.join("EDIT_DONE.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );

    let wt_retry = wt_dir.join("EDIT_RETRY");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/EDIT_RETRY",
            wt_retry.to_str().unwrap(),
        ],
    );
    write_file(&wt_retry.join("retry.txt"), "retry\n");
    git(&wt_retry, &["add", "retry.txt"]);
    git(
        &wt_retry,
        &["commit", "-qm", "feat: retry", "--no-gpg-sign"],
    );
    write_file(&wt_retry.join(".venv/pkg.py"), &"r".repeat(2048));
    write_file(
        &wt_dir.join("EDIT_RETRY.start.json"),
        &serde_json::json!({ "id": "EDIT_RETRY", "pid": 999999, "kind": "edit" }).to_string(),
    );
    write_file(
        &wt_dir.join("EDIT_RETRY.edit.json"),
        &serde_json::json!({ "id": "EDIT_RETRY", "base": "main", "base_sha": base, "started_at": 1000 })
            .to_string(),
    );
    write_file(
        &wt_dir.join("EDIT_RETRY.json"),
        &serde_json::json!({ "outcome": "gate_failed" }).to_string(),
    );

    let wt_abandoned = wt_dir.join("EDIT_ABANDONED");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/EDIT_ABANDONED",
            wt_abandoned.to_str().unwrap(),
        ],
    );
    let abandoned_edit_file = wt_dir.join("EDIT_ABANDONED.edit.json");
    write_file(
        &abandoned_edit_file,
        &serde_json::json!({ "id": "EDIT_ABANDONED", "base": "main", "base_sha": base, "started_at": 1000 })
            .to_string(),
    );
    write_file(&wt_abandoned.join("scratch.txt"), "abandoned\n");
    for name in ["README.md", ".gitignore", "scratch.txt"] {
        let p = wt_abandoned.join(name);
        if p.is_file() {
            set_file_mtime_days_ago(&p, 20);
        }
    }
    set_file_mtime_days_ago(&abandoned_edit_file, 20);
    backdate_wt_git_admin(&wt_abandoned, 20);

    let stats = blyte_cli::clean::clean_repo_with_options(
        root,
        14,
        false,
        None,
        true,
        7,
        Some(Ok(Vec::new())),
    );
    assert!(!stats.had_errors);
    assert!(
        wt_done.is_dir() && !wt_done.join(".venv").exists(),
        "finished direct edit with stale .edit.json must have its .venv pruned"
    );
    assert!(
        wt_retry.join(".venv/pkg.py").is_file(),
        "retryable gate_failed direct edit must retain its .venv"
    );
    assert!(
        !wt_abandoned.exists(),
        "abandoned edit-start worktree older than 14 days must be removed"
    );
    assert!(
        !abandoned_edit_file.exists(),
        "abandoned edit-start .edit.json must be deleted on removal"
    );
}

#[test]
fn test_clean_removes_expired_combine_worktrees_and_idle_unmerged_land_check() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let base = git(root, &["rev-parse", "HEAD"]);

    let conflict_wt = wt_dir.join("combine-req-old-conflict");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-old-conflict",
            conflict_wt.to_str().unwrap(),
            &base,
        ],
    );
    let conflict_rec = combined_dir.join("req-old-conflict.json");
    write_file(
        &conflict_rec,
        &serde_json::json!({
            "request": "req-old-conflict",
            "state": "conflict",
            "branch": "blyte/req-old-conflict",
            "base": base,
            "runs": [{ "id": "C1", "tip": base }],
            "commits": [],
            "check": "ran",
            "conflicting_run": "C1",
            "conflicting_files": ["a.txt"],
        })
        .to_string(),
    );
    set_file_mtime_days_ago(&conflict_rec, 20);
    backdate_wt_git_admin(&conflict_wt, 20);

    let checkfail_wt = wt_dir.join("combine-req-old-checkfail");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-old-checkfail",
            checkfail_wt.to_str().unwrap(),
            &base,
        ],
    );
    let checkfail_rec = combined_dir.join("req-old-checkfail.json");
    write_file(
        &checkfail_rec,
        &serde_json::json!({
            "request": "req-old-checkfail",
            "state": "check_failed",
            "branch": "blyte/req-old-checkfail",
            "base": base,
            "runs": [{ "id": "F1", "tip": base }],
            "commits": [],
            "check": "ran",
            "failing_step": "cargo test",
        })
        .to_string(),
    );
    set_file_mtime_days_ago(&checkfail_rec, 20);
    backdate_wt_git_admin(&checkfail_wt, 20);

    let unpushed_wt = wt_dir.join("combine-req-old-unpushed");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-old-unpushed",
            unpushed_wt.to_str().unwrap(),
            &base,
        ],
    );
    write_file(&unpushed_wt.join("unpushed.txt"), "unpushed\n");
    git(&unpushed_wt, &["add", "unpushed.txt"]);
    git(
        &unpushed_wt,
        &["commit", "-qm", "feat: unpushed", "--no-gpg-sign"],
    );
    let unpushed_head = git(&unpushed_wt, &["rev-parse", "HEAD"]);
    let unpushed_rec = combined_dir.join("req-old-unpushed.json");
    write_file(
        &unpushed_rec,
        &serde_json::json!({
            "request": "req-old-unpushed",
            "state": "combined",
            "branch": "blyte/req-old-unpushed",
            "base": base,
            "runs": [{ "id": "U1", "tip": unpushed_head }],
            "commits": [unpushed_head],
            "check": "ran",
        })
        .to_string(),
    );
    git(root, &["branch", "wip/U1", &unpushed_head]);
    set_file_mtime_days_ago(&unpushed_rec, 20);
    backdate_wt_git_admin(&unpushed_wt, 20);

    let pushed_wt = wt_dir.join("combine-req-old-pushed");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-old-pushed",
            pushed_wt.to_str().unwrap(),
            &base,
        ],
    );
    write_file(&pushed_wt.join("pushed.txt"), "pushed\n");
    git(&pushed_wt, &["add", "pushed.txt"]);
    git(
        &pushed_wt,
        &["commit", "-qm", "feat: pushed", "--no-gpg-sign"],
    );
    let pushed_head = git(&pushed_wt, &["rev-parse", "HEAD"]);
    let pushed_rec = combined_dir.join("req-old-pushed.json");
    write_file(
        &pushed_rec,
        &serde_json::json!({
            "request": "req-old-pushed",
            "state": "combined",
            "branch": "blyte/req-old-pushed",
            "base": base,
            "runs": [{ "id": "P1", "tip": pushed_head }],
            "commits": [pushed_head],
            "check": "ran",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-old-pushed.published.json"),
        &serde_json::json!({
            "pushed_commit": pushed_head,
            "pull_request_url": "https://example.com/pr/1",
        })
        .to_string(),
    );
    git(root, &["branch", "wip/P1", &pushed_head]);
    set_file_mtime_days_ago(&pushed_rec, 20);
    backdate_wt_git_admin(&pushed_wt, 20);

    let land_wt = wt_dir.join("land-check");
    git(
        root,
        &[
            "worktree",
            "add",
            "--detach",
            land_wt.to_str().unwrap(),
            &unpushed_head,
        ],
    );

    let fresh_stats = blyte_cli::clean::clean_repo_with_options(
        root,
        14,
        false,
        None,
        true,
        7,
        Some(Ok(Vec::new())),
    );
    assert!(!fresh_stats.had_errors);
    assert!(
        !conflict_wt.exists(),
        "expired conflict combine worktree must be removed"
    );
    assert!(
        !checkfail_wt.exists(),
        "expired check_failed combine worktree must be removed"
    );
    assert!(
        !unpushed_wt.exists(),
        "expired unpushed combined worktree must be removed"
    );
    assert!(
        pushed_wt.exists(),
        "pushed combined worktree with open PR must be preserved"
    );
    assert!(
        land_wt.exists(),
        "fresh unmerged .wt/land-check must be preserved"
    );

    backdate_wt_git_admin(&land_wt, 8);
    let land_lock = wt_dir.join("land-check.lock");
    let guard = blyte_cli::clean::try_acquire_worktree_lock(&land_lock)
        .unwrap()
        .expect("acquire land-check.lock");
    let locked_stats = blyte_cli::clean::clean_repo_with_options(
        root,
        14,
        false,
        None,
        true,
        7,
        Some(Ok(Vec::new())),
    );
    assert!(!locked_stats.had_errors);
    assert!(
        land_wt.exists(),
        "locked idle .wt/land-check must be preserved"
    );
    drop(guard);

    let idle_stats = blyte_cli::clean::clean_repo_with_options(
        root,
        14,
        false,
        None,
        true,
        7,
        Some(Ok(Vec::new())),
    );
    assert!(!idle_stats.had_errors);
    assert!(
        !land_wt.exists(),
        "unlocked clean unmerged .wt/land-check idle >= 7 days must be removed"
    );
}

#[test]
fn test_clean_sweeps_orphaned_wip_branches_and_preserves_unmerged_accepted() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let branch_exists = |name: &str| {
        Command::new("git")
            .args(["rev-parse", "--verify", &format!("refs/heads/{name}")])
            .current_dir(root)
            .output()
            .unwrap()
            .status
            .success()
    };

    git(root, &["checkout", "-qb", "wip/ORPHAN_MERGED"]);
    write_file(&root.join("merged.txt"), "merged\n");
    git(root, &["add", "merged.txt"]);
    git(root, &["commit", "-qm", "feat: merged", "--no-gpg-sign"]);
    git(root, &["checkout", "-q", "main"]);
    git(root, &["merge", "--ff-only", "wip/ORPHAN_MERGED"]);

    for (name, file) in [
        ("wip/ORPHAN_REDONE", "redone.txt"),
        ("wip/ORPHAN_DISMISSED", "dismissed.txt"),
        ("wip/ORPHAN_NOCHANGES", "nc.txt"),
        ("wip/ORPHAN_ACCEPTED", "accepted.txt"),
        ("wip/ORPHAN_FIXED", "fixed.txt"),
    ] {
        git(root, &["checkout", "-qb", name]);
        write_file(&root.join(file), "work\n");
        git(root, &["add", file]);
        git(
            root,
            &["commit", "-qm", &format!("feat: {name}"), "--no-gpg-sign"],
        );
        git(root, &["checkout", "-q", "main"]);
    }

    write_file(
        &wt_dir.join("ORPHAN_REDONE.verdict.json"),
        &serde_json::json!({ "verdict": "redone" }).to_string(),
    );
    write_file(
        &wt_dir.join("ORPHAN_DISMISSED.verdict.json"),
        &serde_json::json!({ "verdict": "dismissed" }).to_string(),
    );
    write_file(
        &wt_dir.join("ORPHAN_NOCHANGES.json"),
        &serde_json::json!({ "outcome": "no_changes" }).to_string(),
    );
    write_file(
        &wt_dir.join("ORPHAN_ACCEPTED.verdict.json"),
        &serde_json::json!({ "verdict": "accepted" }).to_string(),
    );
    write_file(
        &wt_dir.join("ORPHAN_FIXED.verdict.json"),
        &serde_json::json!({ "verdict": "fixed" }).to_string(),
    );

    let active_wt = wt_dir.join("ACTIVE_WT");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/ACTIVE_WT",
            active_wt.to_str().unwrap(),
        ],
    );
    write_file(&active_wt.join("dirty.txt"), "uncommitted\n");
    write_file(
        &wt_dir.join("ACTIVE_WT.start.json"),
        &serde_json::json!({ "id": "ACTIVE_WT", "pid": std::process::id() }).to_string(),
    );

    let stats = blyte_cli::clean::clean_repo(root, 14, false, None, true);
    assert!(!stats.had_errors);
    assert!(
        !branch_exists("wip/ORPHAN_MERGED"),
        "merged orphaned wip branch must be deleted"
    );
    assert!(
        !branch_exists("wip/ORPHAN_REDONE"),
        "redone orphaned wip branch must be deleted"
    );
    assert!(
        !branch_exists("wip/ORPHAN_DISMISSED"),
        "dismissed orphaned wip branch must be deleted"
    );
    assert!(
        !branch_exists("wip/ORPHAN_NOCHANGES"),
        "no_changes orphaned wip branch must be deleted"
    );
    assert!(
        branch_exists("wip/ORPHAN_ACCEPTED"),
        "unmerged accepted wip branch must be preserved"
    );
    assert!(
        branch_exists("wip/ORPHAN_FIXED"),
        "unmerged fixed wip branch must be preserved"
    );
    assert!(
        branch_exists("wip/ACTIVE_WT"),
        "wip branch with active worktree must be preserved"
    );
}

#[test]
fn test_clean_prunes_stale_land_target_and_sccache_sweeps_passed_and_truncates_clean_log() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let land_target = wt_dir.join("land-target");
    let sccache_dir = wt_dir.join("sccache");
    let passed_dir = wt_dir.join("passed");
    write_file(&land_target.join("debug/bin.o"), &"a".repeat(2048));
    write_file(&sccache_dir.join("cache.o"), &"s".repeat(2048));

    let now = std::time::SystemTime::now();
    let now_secs = blyte_cli::clean::unix_timestamp_secs(now).unwrap();
    write_file(
        &passed_dir.join("fresh.key.json"),
        &serde_json::json!({ "tree": "fresh", "key": "key", "ts": now_secs }).to_string(),
    );
    write_file(
        &passed_dir.join("expired.key.json"),
        &serde_json::json!({
            "tree": "expired",
            "key": "key",
            "ts": now_secs - blyte_cli::passed_trees::MAX_AGE_SECS - 120
        })
        .to_string(),
    );

    let clean_log = wt_dir.join("clean.log");
    let mut big_log = String::new();
    for i in 0..25_000 {
        big_log.push_str(&format!(
            "line-{i:05}-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"
        ));
    }
    assert!(big_log.len() as u64 > blyte_cli::clean::CLEAN_LOG_MAX_BYTES);
    write_file(&clean_log, &big_log);

    let day6_cfg = blyte_cli::clean::CachePruneConfig {
        now: now + std::time::Duration::from_secs(6 * 86400),
        ..Default::default()
    };
    let stats_day6 = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, day6_cfg,
    );
    assert!(!stats_day6.had_errors);
    assert!(
        land_target.exists(),
        ".wt/land-target modified 6 days ago must be preserved"
    );
    assert!(
        sccache_dir.exists(),
        ".wt/sccache modified 6 days ago must be preserved"
    );
    assert!(
        passed_dir.join("fresh.key.json").is_file(),
        "fresh .wt/passed entry must be preserved"
    );
    assert!(
        !passed_dir.join("expired.key.json").exists(),
        "expired .wt/passed entry must be swept"
    );
    let truncated_log = std::fs::read_to_string(&clean_log).unwrap();
    assert!(
        (truncated_log.len() as u64) <= blyte_cli::clean::CLEAN_LOG_MAX_BYTES,
        ".wt/clean.log must be truncated to <= 1 MiB, got {} bytes",
        truncated_log.len()
    );
    assert!(
        truncated_log.ends_with("line-24999-xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx\n"),
        ".wt/clean.log truncation must retain the latest tail lines"
    );

    let day8_cfg = blyte_cli::clean::CachePruneConfig {
        now: now + std::time::Duration::from_secs(8 * 86400),
        ..Default::default()
    };
    let land_lock = wt_dir.join("land-check.lock");
    let lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&land_lock)
        .unwrap()
        .expect("acquire land-check.lock");
    let stats_day8_locked = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, day8_cfg,
    );
    assert!(!stats_day8_locked.had_errors);
    assert!(
        land_target.exists(),
        "locked stale .wt/land-target must be preserved"
    );
    drop(lock_guard);

    let stats_day8 = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, day8_cfg,
    );
    assert!(!stats_day8.had_errors);
    assert!(
        !land_target.exists(),
        "unlocked .wt/land-target idle > 7 days must be pruned"
    );
    assert!(
        sccache_dir.exists(),
        ".wt/sccache idle 8 days (< 14 days) must still be preserved"
    );

    let day15_cfg = blyte_cli::clean::CachePruneConfig {
        now: now + std::time::Duration::from_secs(15 * 86400),
        ..Default::default()
    };
    let stats_day15 = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, day15_cfg,
    );
    assert!(!stats_day15.had_errors);
    assert!(
        !sccache_dir.exists(),
        ".wt/sccache idle > 14 days must be pruned automatically"
    );
}

#[test]
fn test_clean_auto_archives_cold_run_and_protects_ineligible_runs() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(wt_dir.join("tasks")).unwrap();
    std::fs::create_dir_all(wt_dir.join("combined")).unwrap();

    for &ext in blyte_cli::clean::RUN_ARTIFACT_EXTENSIONS {
        if ext == "hold.json" {
            continue;
        }
        let path = wt_dir.join(format!("COLD1.{ext}"));
        let content = match ext {
            "start.json" => serde_json::json!({
                "id": "COLD1",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
            })
            .to_string(),
            "json" | "report.json" => serde_json::json!({
                "id": "COLD1",
                "outcome": "verified",
            })
            .to_string(),
            _ => format!("sidecar-{ext}"),
        };
        write_file(&path, &content);
        set_file_mtime_days_ago(&path, 20);
    }
    let cold_task = wt_dir.join("tasks/COLD1.md");
    write_file(&cold_task, "# cold task\n");
    set_file_mtime_days_ago(&cold_task, 20);

    let active_wt = wt_dir.join("WITH_WT");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "wip/WITH_WT",
            active_wt.to_str().unwrap(),
        ],
    );
    write_file(&active_wt.join("dirty.txt"), "uncommitted\n");
    write_file(
        &wt_dir.join("WITH_WT.start.json"),
        &serde_json::json!({ "id": "WITH_WT", "pid": 999999, "started_at": 1_700_000_000u64 })
            .to_string(),
    );
    write_file(
        &wt_dir.join("WITH_WT.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("WITH_WT.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("WITH_WT.json"), 20);

    write_file(
        &wt_dir.join("LIVE1.start.json"),
        &serde_json::json!({
            "id": "LIVE1",
            "pid": std::process::id(),
            "started_at": 1_700_000_000u64,
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("LIVE1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("LIVE1.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("LIVE1.json"), 20);

    write_file(
        &wt_dir.join("HELD1.start.json"),
        &serde_json::json!({ "id": "HELD1", "pid": 999999, "started_at": 1_700_000_000u64 })
            .to_string(),
    );
    write_file(
        &wt_dir.join("HELD1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    write_file(
        &wt_dir.join("HELD1.hold.json"),
        &serde_json::json!({ "note": "keep", "ts": 1_700_000_000u64 }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("HELD1.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("HELD1.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("HELD1.hold.json"), 20);

    write_file(
        &wt_dir.join("OPEN_REQ.start.json"),
        &serde_json::json!({
            "id": "OPEN_REQ",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
            "request": "req-open-start",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("OPEN_REQ.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("OPEN_REQ.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("OPEN_REQ.json"), 20);

    write_file(
        &wt_dir.join("OPEN_COMB.start.json"),
        &serde_json::json!({
            "id": "OPEN_COMB",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("OPEN_COMB.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("OPEN_COMB.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("OPEN_COMB.json"), 20);
    let head = git(root, &["rev-parse", "HEAD"]);
    write_file(
        &wt_dir.join("combined/req-comb-open.json"),
        &serde_json::json!({
            "request": "req-comb-open",
            "branch": "blyte/req-comb-open",
            "base": head,
            "runs": [{ "id": "OPEN_COMB", "tip": head }],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("combined/req-comb-open.published.json"),
        &serde_json::json!({
            "pushed_commit": head,
            "pull_request_url": "https://example.com/pr/1",
        })
        .to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("combined/req-comb-open.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("combined/req-comb-open.published.json"), 20);

    write_file(
        &wt_dir.join("RECENT1.start.json"),
        &serde_json::json!({ "id": "RECENT1", "pid": 999999, "started_at": 1_700_000_000u64 })
            .to_string(),
    );
    write_file(
        &wt_dir.join("RECENT1.json"),
        &serde_json::json!({ "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("RECENT1.start.json"), 2);
    set_file_mtime_days_ago(&wt_dir.join("RECENT1.json"), 2);

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("archived 1 cold run into .wt/archive/"),
        "expected archival summary line in stdout: {stdout}"
    );

    let archived_dir = blyte_cli::clean::find_archived_run_dir(&wt_dir, "COLD1")
        .expect("COLD1 should be archived");
    assert!(archived_dir.starts_with(wt_dir.join("archive")));
    assert_eq!(
        archived_dir.file_name().and_then(|n| n.to_str()),
        Some("COLD1")
    );
    for &ext in blyte_cli::clean::RUN_ARTIFACT_EXTENSIONS {
        if ext == "hold.json" {
            continue;
        }
        assert!(
            !wt_dir.join(format!("COLD1.{ext}")).exists(),
            "flat COLD1.{ext} should be moved"
        );
        assert!(
            archived_dir.join(format!("COLD1.{ext}")).is_file(),
            "archived COLD1.{ext} should exist"
        );
    }
    assert!(!cold_task.exists(), ".wt/tasks/COLD1.md should be moved");
    assert!(
        archived_dir.join("tasks/COLD1.md").is_file(),
        "archived tasks/COLD1.md should exist"
    );

    for protected in [
        "WITH_WT",
        "LIVE1",
        "HELD1",
        "OPEN_REQ",
        "OPEN_COMB",
        "RECENT1",
    ] {
        assert!(
            wt_dir.join(format!("{protected}.start.json")).is_file(),
            "ineligible run {protected} must remain in flat .wt"
        );
        assert!(
            blyte_cli::clean::find_archived_run_dir(&wt_dir, protected).is_none(),
            "ineligible run {protected} must not be archived"
        );
    }
    assert!(
        wt_dir.join("combined/req-comb-open.json").is_file(),
        "open request must remain in .wt/combined"
    );
}

#[test]
fn test_clean_archives_completed_requests_after_constituent_runs_archived() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);

    let setup_run = |id: &str, request: &str, days: u64, held: bool| {
        let start = wt_dir.join(format!("{id}.start.json"));
        let summary = wt_dir.join(format!("{id}.json"));
        write_file(
            &start,
            &serde_json::json!({
                "id": id,
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "request": request,
            })
            .to_string(),
        );
        write_file(
            &summary,
            &serde_json::json!({ "id": id, "outcome": "verified" }).to_string(),
        );
        set_file_mtime_days_ago(&start, days);
        set_file_mtime_days_ago(&summary, days);
        if held {
            let hold = wt_dir.join(format!("{id}.hold.json"));
            write_file(&hold, r#"{"note":"hold","ts":1700000000}"#);
            set_file_mtime_days_ago(&hold, days);
        }
    };

    setup_run("LAND_R1", "req-landed", 20, false);
    write_file(
        &combined_dir.join("req-landed.json"),
        &serde_json::json!({
            "request": "req-landed",
            "branch": "blyte/req-landed",
            "base": head,
            "runs": [{ "id": "LAND_R1", "tip": head }],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-landed.attempt.json"),
        &serde_json::json!({
            "runs": [{ "id": "LAND_R1", "tip": head }],
            "result": "combined",
            "reported": true,
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-landed.published.json"),
        &serde_json::json!({ "landed_head": head }).to_string(),
    );
    for ext in ["json", "attempt.json", "published.json"] {
        set_file_mtime_days_ago(&combined_dir.join(format!("req-landed.{ext}")), 20);
    }

    setup_run("ARC_R1", "req-archived", 20, false);
    write_file(
        &combined_dir.join("req-archived.json"),
        &serde_json::json!({
            "request": "req-archived",
            "branch": "blyte/req-archived",
            "base": head,
            "runs": [{ "id": "ARC_R1", "tip": head }],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-archived.published.json"),
        &serde_json::json!({ "archived_at": 1_700_000_000u64 }).to_string(),
    );
    for ext in ["json", "published.json"] {
        set_file_mtime_days_ago(&combined_dir.join(format!("req-archived.{ext}")), 20);
    }

    setup_run("PART_OLD", "req-partial", 20, false);
    setup_run("PART_HELD", "req-partial", 20, true);
    write_file(
        &combined_dir.join("req-partial.json"),
        &serde_json::json!({
            "request": "req-partial",
            "branch": "blyte/req-partial",
            "base": head,
            "runs": [
                { "id": "PART_OLD", "tip": head },
                { "id": "PART_HELD", "tip": head },
            ],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-partial.published.json"),
        &serde_json::json!({ "landed_head": head }).to_string(),
    );
    for ext in ["json", "published.json"] {
        set_file_mtime_days_ago(&combined_dir.join(format!("req-partial.{ext}")), 20);
    }

    let stats1 = blyte_cli::clean::clean_repo(root, 14, false, None, true);
    assert!(!stats1.had_errors);
    assert_eq!(stats1.archived_runs, 3);
    assert_eq!(stats1.archived_requests, 2);

    assert!(blyte_cli::clean::find_archived_run_dir(&wt_dir, "LAND_R1").is_some());
    assert!(blyte_cli::clean::find_archived_run_dir(&wt_dir, "ARC_R1").is_some());
    assert!(blyte_cli::clean::find_archived_run_dir(&wt_dir, "PART_OLD").is_some());
    assert!(
        wt_dir.join("PART_HELD.start.json").is_file(),
        "held constituent run must remain in flat .wt"
    );

    assert!(!combined_dir.join("req-landed.json").exists());
    assert!(!combined_dir.join("req-landed.attempt.json").exists());
    assert!(!combined_dir.join("req-landed.published.json").exists());
    assert!(!combined_dir.join("req-archived.json").exists());
    assert!(!combined_dir.join("req-archived.published.json").exists());

    assert!(
        combined_dir.join("req-partial.json").is_file()
            && combined_dir.join("req-partial.published.json").is_file(),
        "completed request must not be archived while a constituent run remains in flat .wt"
    );

    let archive_root = wt_dir.join("archive");
    let month_dir = std::fs::read_dir(&archive_root)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .find(|p| p.is_dir())
        .expect("archive month dir");
    let archived_combined = month_dir.join("combined");
    assert!(archived_combined.join("req-landed.json").is_file());
    assert!(archived_combined.join("req-landed.attempt.json").is_file());
    assert!(archived_combined
        .join("req-landed.published.json")
        .is_file());
    assert!(archived_combined.join("req-archived.json").is_file());
    assert!(archived_combined
        .join("req-archived.published.json")
        .is_file());

    std::fs::remove_file(wt_dir.join("PART_HELD.hold.json")).unwrap();
    let stats2 = blyte_cli::clean::clean_repo(root, 14, false, None, true);
    assert!(!stats2.had_errors);
    assert_eq!(stats2.archived_runs, 1);
    assert_eq!(stats2.archived_requests, 1);
    assert!(!combined_dir.join("req-partial.json").exists());
    assert!(!combined_dir.join("req-partial.published.json").exists());
    assert!(archived_combined.join("req-partial.json").is_file());
    assert!(archived_combined
        .join("req-partial.published.json")
        .is_file());
}

#[test]
fn test_clean_sweeps_old_transient_logs_and_stale_combine_locks() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    let old_logs = [
        "bash-old1.log",
        "land-10.check.log",
        "land-10.setup.log",
        "init-42.setup.log",
        "combine-req1.setup.log",
    ];
    let recent_logs = [
        "bash-new1.log",
        "land-11.check.log",
        "land-11.setup.log",
        "init-43.setup.log",
        "combine-req2.setup.log",
    ];

    for name in old_logs {
        let p = wt_dir.join(name);
        write_file(&p, "old transient log payload\n");
        set_file_mtime_days_ago(&p, 20);
    }
    for name in recent_logs {
        let p = wt_dir.join(name);
        write_file(&p, "recent transient log payload\n");
        set_file_mtime_days_ago(&p, 2);
    }

    let stale_lock = wt_dir.join("combine-stale.lock");
    write_file(&stale_lock, "999999\n");
    set_file_mtime_days_ago(&stale_lock, 20);

    let recent_lock = wt_dir.join("combine-recent.lock");
    write_file(&recent_lock, "999999\n");
    set_file_mtime_days_ago(&recent_lock, 2);

    let active_lock_path = wt_dir.join("combine-active.lock");
    let _active_lock_guard = blyte_cli::clean::try_acquire_worktree_lock(&active_lock_path)
        .unwrap()
        .expect("acquire active combine lock");
    set_file_mtime_days_ago(&active_lock_path, 20);

    let haswt_dir = wt_dir.join("combine-haswt");
    std::fs::create_dir_all(&haswt_dir).unwrap();
    let haswt_lock = wt_dir.join("combine-haswt.lock");
    write_file(&haswt_lock, "999999\n");
    set_file_mtime_days_ago(&haswt_lock, 20);

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("removed 6 old transient logs/locks"),
        "expected swept transient summary in stdout: {stdout}"
    );

    for name in old_logs {
        assert!(!wt_dir.join(name).exists(), "{name} should be swept");
    }
    assert!(!stale_lock.exists(), "stale combine lock should be swept");

    for name in recent_logs {
        assert!(wt_dir.join(name).is_file(), "recent {name} must be kept");
    }
    assert!(recent_lock.is_file(), "recent combine lock must be kept");
    assert!(
        active_lock_path.is_file(),
        "actively locked combine lock must be kept"
    );
    assert!(
        haswt_lock.is_file(),
        "combine lock whose combine-<req> worktree exists must be kept"
    );
}

#[test]
fn test_clean_dry_run_leaves_cold_runs_requests_and_logs_untouched() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("DRY1.start.json"),
        &serde_json::json!({
            "id": "DRY1",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
            "request": "req-dry",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("DRY1.json"),
        &serde_json::json!({ "id": "DRY1", "outcome": "verified" }).to_string(),
    );
    set_file_mtime_days_ago(&wt_dir.join("DRY1.start.json"), 20);
    set_file_mtime_days_ago(&wt_dir.join("DRY1.json"), 20);

    write_file(
        &combined_dir.join("req-dry.json"),
        &serde_json::json!({
            "request": "req-dry",
            "branch": "blyte/req-dry",
            "base": head,
            "runs": [{ "id": "DRY1", "tip": head }],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-dry.published.json"),
        &serde_json::json!({ "landed_head": head }).to_string(),
    );
    set_file_mtime_days_ago(&combined_dir.join("req-dry.json"), 20);
    set_file_mtime_days_ago(&combined_dir.join("req-dry.published.json"), 20);

    let old_log = wt_dir.join("bash-dry.log");
    write_file(&old_log, "dry log\n");
    set_file_mtime_days_ago(&old_log, 20);

    let out = blyte_output(root, &["clean", "--dry-run"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean --dry-run failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("would archive 1 cold run and 1 completed request into .wt/archive/"),
        "expected dry-run archive report in stdout: {stdout}"
    );
    assert!(
        stdout.contains("would remove 1 old transient log/lock"),
        "expected dry-run transient sweep report in stdout: {stdout}"
    );

    assert!(
        !wt_dir.join("archive").exists(),
        "--dry-run must not create .wt/archive"
    );
    assert!(wt_dir.join("DRY1.start.json").is_file());
    assert!(wt_dir.join("DRY1.json").is_file());
    assert!(combined_dir.join("req-dry.json").is_file());
    assert!(combined_dir.join("req-dry.published.json").is_file());
    assert!(old_log.is_file());
}

#[test]
fn test_status_and_review_cold_read_fallback_finds_archived_run() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();

    write_file(
        &wt_dir.join("ARCH_CODE.start.json"),
        &serde_json::json!({
            "id": "ARCH_CODE",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_CODE.json"),
        &serde_json::json!({
            "id": "ARCH_CODE",
            "outcome": "verified",
            "turns": 3,
            "cost_usd": 0.12,
            "final_message": "implemented feature cleanly",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_CODE.report.json"),
        &serde_json::json!({
            "outcome": "verified",
            "turns": 3,
            "cost_usd": 0.12,
            "duration_seconds": 45.0,
            "final_message": "implemented feature cleanly",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_CODE.log"),
        "[Turn 3]\n● bash cargo test -> exit 0\n✓ Gate passed\n",
    );
    for ext in ["start.json", "json", "report.json", "log"] {
        set_file_mtime_days_ago(&wt_dir.join(format!("ARCH_CODE.{ext}")), 20);
    }

    write_file(
        &wt_dir.join("ARCH_RES.start.json"),
        &serde_json::json!({
            "id": "ARCH_RES",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
            "research": true,
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_RES.json"),
        &serde_json::json!({
            "id": "ARCH_RES",
            "outcome": "verified",
            "final_message": "research complete",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_RES.report.json"),
        &serde_json::json!({
            "outcome": "verified",
            "turns": 2,
            "final_message": "research complete",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("ARCH_RES.report.md"),
        "# Findings\nArchived research findings body.\n",
    );
    for ext in ["start.json", "json", "report.json", "report.md"] {
        set_file_mtime_days_ago(&wt_dir.join(format!("ARCH_RES.{ext}")), 20);
    }

    let clean_out = blyte_output(root, &["clean"]);
    assert!(
        clean_out.status.success(),
        "clean failed: {}",
        String::from_utf8_lossy(&clean_out.stderr)
    );
    assert!(!wt_dir.join("ARCH_CODE.start.json").exists());
    assert!(!wt_dir.join("ARCH_RES.start.json").exists());

    let status_out = blyte_output(root, &["status", "ARCH_CODE", "--json"]);
    let status_stdout = String::from_utf8_lossy(&status_out.stdout);
    let status_stderr = String::from_utf8_lossy(&status_out.stderr);
    assert!(
        status_out.status.success(),
        "blyte status ARCH_CODE failed: stdout={status_stdout} stderr={status_stderr}"
    );
    let status_val: serde_json::Value = serde_json::from_str(&status_stdout).unwrap();
    assert_eq!(status_val["id"], "ARCH_CODE");
    assert_eq!(status_val["state"], "finished");
    assert_eq!(status_val["turn"], 3);
    assert_eq!(status_val["gate_passed"], true);
    assert_eq!(status_val["outcome"], "verified");
    assert_eq!(status_val["final_message"], "implemented feature cleanly");

    let review_code_out = blyte_output(root, &["review", "ARCH_CODE"]);
    let review_code_stdout = String::from_utf8_lossy(&review_code_out.stdout);
    let review_code_stderr = String::from_utf8_lossy(&review_code_out.stderr);
    assert!(
        review_code_out.status.success(),
        "blyte review ARCH_CODE failed: stdout={review_code_stdout} stderr={review_code_stderr}"
    );
    assert!(
        review_code_stdout.contains("outcome: verified"),
        "{review_code_stdout}"
    );
    assert!(
        review_code_stdout.contains("final_message: implemented feature cleanly"),
        "{review_code_stdout}"
    );
    assert!(
        review_code_stdout.contains("(worktree removed)"),
        "{review_code_stdout}"
    );
    assert!(
        !wt_dir.join("ARCH_CODE.checks.json").exists(),
        "read-only review fallback must not write checks file back into flat .wt"
    );

    let review_res_out = blyte_output(root, &["review", "ARCH_RES"]);
    let review_res_stdout = String::from_utf8_lossy(&review_res_out.stdout);
    let review_res_stderr = String::from_utf8_lossy(&review_res_out.stderr);
    assert!(
        review_res_out.status.success(),
        "blyte review ARCH_RES failed: stdout={review_res_stdout} stderr={review_res_stderr}"
    );
    assert!(
        review_res_stdout.contains("Archived research findings body."),
        "{review_res_stdout}"
    );
    assert!(
        !wt_dir.join("ARCH_RES.checks.json").exists(),
        "read-only review fallback must not write checks file back into flat .wt"
    );
}

#[cfg(unix)]
fn set_path_mtime_days_ago(path: &Path, days: u64) {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let now_secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as libc::time_t;
    let target = now_secs - (days as libc::time_t * 86_400 + 60);
    let times = [
        libc::timespec {
            tv_sec: target,
            tv_nsec: 0,
        },
        libc::timespec {
            tv_sec: target,
            tv_nsec: 0,
        },
    ];
    let c_path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: `c_path` is a valid NUL-terminated C string and `times` is a 2-element timespec array.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    assert_eq!(
        rc,
        0,
        "utimensat failed on {}: {}",
        path.display(),
        std::io::Error::last_os_error()
    );
}

#[test]
fn test_clean_keeps_newly_archived_runs_and_requests_during_grace_window_then_expires() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let combined_dir = wt_dir.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let head = git(root, &["rev-parse", "HEAD"]);

    write_file(
        &wt_dir.join("GRACE1.start.json"),
        &serde_json::json!({
            "id": "GRACE1",
            "pid": 999999,
            "started_at": 1_700_000_000u64,
            "request": "req-grace",
        })
        .to_string(),
    );
    write_file(
        &wt_dir.join("GRACE1.json"),
        &serde_json::json!({ "id": "GRACE1", "outcome": "verified" }).to_string(),
    );
    write_file(&wt_dir.join("GRACE1.log"), "archived run log payload\n");
    for ext in ["start.json", "json", "log"] {
        set_file_mtime_days_ago(&wt_dir.join(format!("GRACE1.{ext}")), 20);
    }

    write_file(
        &combined_dir.join("req-grace.json"),
        &serde_json::json!({
            "request": "req-grace",
            "branch": "blyte/req-grace",
            "base": head,
            "runs": [{ "id": "GRACE1", "tip": head }],
            "commits": [],
            "state": "combined",
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-grace.attempt.json"),
        &serde_json::json!({
            "runs": [{ "id": "GRACE1", "tip": head }],
            "result": "combined",
            "reported": true,
        })
        .to_string(),
    );
    write_file(
        &combined_dir.join("req-grace.published.json"),
        &serde_json::json!({ "landed_head": head }).to_string(),
    );
    for ext in ["json", "attempt.json", "published.json"] {
        set_file_mtime_days_ago(&combined_dir.join(format!("req-grace.{ext}")), 20);
    }

    let t0 = std::time::SystemTime::now();
    let cfg_t0 = blyte_cli::clean::CachePruneConfig {
        now: t0,
        ..Default::default()
    };
    let stats_t0 =
        blyte_cli::clean::clean_repo_with_cache_config(root, 14, false, None, true, false, cfg_t0);
    assert!(!stats_t0.had_errors);
    assert_eq!(stats_t0.archived_runs, 1);
    assert_eq!(stats_t0.archived_requests, 1);
    assert_eq!(stats_t0.expired_archive_entries, 0);

    let archived_run = blyte_cli::clean::find_archived_run_dir(&wt_dir, "GRACE1")
        .expect("newly archived run must be kept during 3-day grace window");
    let month_dir = archived_run.parent().unwrap().to_path_buf();
    let archived_combined = month_dir.join("combined");
    for ext in ["json", "attempt.json", "published.json"] {
        assert!(
            archived_combined.join(format!("req-grace.{ext}")).is_file(),
            "newly archived combined file req-grace.{ext} must be kept during grace window"
        );
    }

    let cfg_day2 = blyte_cli::clean::CachePruneConfig {
        now: t0 + std::time::Duration::from_secs(2 * 86_400),
        ..Default::default()
    };
    let stats_day2 = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, cfg_day2,
    );
    assert!(!stats_day2.had_errors);
    assert_eq!(stats_day2.expired_archive_entries, 0);
    assert!(archived_run.is_dir());
    assert!(archived_combined.join("req-grace.published.json").is_file());

    let cfg_day3 = blyte_cli::clean::CachePruneConfig {
        now: t0
            + std::time::Duration::from_secs(blyte_cli::clean::ARCHIVE_RETENTION_DAYS * 86_400 + 5),
        ..Default::default()
    };
    let stats_day3 = blyte_cli::clean::clean_repo_with_cache_config(
        root, 14, false, None, true, false, cfg_day3,
    );
    assert!(!stats_day3.had_errors);
    assert_eq!(stats_day3.expired_archive_entries, 4);
    assert!(stats_day3.freed_bytes > 0);
    assert!(
        !wt_dir.join("archive").exists(),
        ".wt/archive must be removed once all expired entries and empty month dirs are deleted"
    );
}

#[cfg(unix)]
#[test]
fn test_clean_cli_expires_archive_entries_and_respects_dry_run() {
    let repo = init_repo();
    let root = repo.path();
    let wt_dir = root.join(".wt");
    let archive_root = wt_dir.join("archive");

    let old_month = archive_root.join("2026-01");
    let expired_run = old_month.join("EXPIRED1");
    write_file(&expired_run.join("EXPIRED1.log"), "expired run log bytes\n");
    set_path_mtime_days_ago(&expired_run, 5);

    let old_combined = old_month.join("combined");
    let old_req_json = old_combined.join("req-old.json");
    let old_req_pub = old_combined.join("req-old.published.json");
    write_file(&old_req_json, r#"{"request":"req-old"}"#);
    write_file(&old_req_pub, r#"{"landed_head":"deadbeef"}"#);
    set_path_mtime_days_ago(&old_req_json, 5);
    set_path_mtime_days_ago(&old_req_pub, 5);

    let expired_reuse = archive_root.join("REUSED1-1700000000");
    write_file(
        &expired_reuse.join("REUSED1.log"),
        "expired id-reuse archive bytes\n",
    );
    set_path_mtime_days_ago(&expired_reuse, 5);

    let fresh_month = archive_root.join("2026-02");
    let fresh_run = fresh_month.join("FRESH1");
    write_file(&fresh_run.join("FRESH1.log"), "fresh run log bytes\n");
    set_path_mtime_days_ago(&fresh_run, 1);

    let dry_out = blyte_output(root, &["clean", "--dry-run"]);
    let dry_stdout = String::from_utf8_lossy(&dry_out.stdout);
    let dry_stderr = String::from_utf8_lossy(&dry_out.stderr);
    assert!(
        dry_out.status.success(),
        "clean --dry-run failed: stdout={dry_stdout} stderr={dry_stderr}"
    );
    assert!(
        dry_stdout.contains("would remove 4 expired archive entries ("),
        "expected dry-run archive expiry report: {dry_stdout}"
    );
    assert!(
        dry_stdout.contains("would free ") && !dry_stdout.contains("would free 0 B"),
        "expected non-zero dry-run freed bytes: {dry_stdout}"
    );
    assert!(expired_run.is_dir());
    assert!(old_req_json.is_file());
    assert!(old_req_pub.is_file());
    assert!(expired_reuse.is_dir());
    assert!(fresh_run.is_dir());

    let out = blyte_output(root, &["clean"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        out.status.success(),
        "clean failed: stdout={stdout} stderr={stderr}"
    );
    assert!(
        stdout.contains("removed 4 expired archive entries ("),
        "expected archive expiry report: {stdout}"
    );
    assert!(
        stdout.contains("freed ") && !stdout.contains("freed 0 B"),
        "expected non-zero freed bytes: {stdout}"
    );
    assert!(!expired_run.exists());
    assert!(!old_combined.exists());
    assert!(!old_month.exists());
    assert!(!expired_reuse.exists());
    assert!(fresh_run.is_dir());
    assert!(archive_root.is_dir());
}
