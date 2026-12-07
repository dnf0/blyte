use std::path::Path;
use std::process::Command;

use blyte_cli::combine::{combine_in, CombineRecord, CombineState};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(gate: &str) -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-b", "main"]);
    git(root, &["config", "user.name", "Test User"]);
    git(root, &["config", "user.email", "test@example.com"]);
    std::fs::write(
        root.join("blyte.toml"),
        format!("[dispatch]\ngate = \"\"\"\n{gate}\n\"\"\"\n"),
    )
    .unwrap();
    std::fs::write(root.join("shared.txt"), "base line\n").unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "--no-gpg-sign", "-m", "initial"]);
    let base_sha = git(root, &["rev-parse", "HEAD"]);
    (dir, base_sha)
}

fn create_run_branch(
    root: &Path,
    id: &str,
    request: &str,
    base_ref: &str,
    started_at: u64,
    commits: &[(&str, &str, &str)],
) -> String {
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let run_wt = wt_dir.join(id);
    let branch = format!("wip/{id}");
    let base_sha = git(root, &["rev-parse", &format!("{base_ref}^{{commit}}")]);
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            run_wt.to_str().unwrap(),
            &base_sha,
        ],
    );
    for (file, content, msg) in commits {
        let file_path = run_wt.join(file);
        if let Some(parent) = file_path.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        std::fs::write(&file_path, content).unwrap();
        git(&run_wt, &["add", file]);
        git(&run_wt, &["commit", "--no-gpg-sign", "-m", msg]);
    }
    let tip = git(&run_wt, &["rev-parse", "HEAD"]);
    let start_json = serde_json::json!({
        "id": id,
        "request": request,
        "base": base_ref,
        "base_sha": base_sha,
        "started_at": started_at,
        "research": false,
    });
    std::fs::write(
        wt_dir.join(format!("{id}.start.json")),
        serde_json::to_string_pretty(&start_json).unwrap(),
    )
    .unwrap();
    let summary_json = serde_json::json!({
        "id": id,
        "branch": branch,
        "outcome": "verified",
    });
    std::fs::write(
        wt_dir.join(format!("{id}.json")),
        serde_json::to_string_pretty(&summary_json).unwrap(),
    )
    .unwrap();
    tip
}

#[test]
fn advancing_main_combines_onto_latest_base_with_both_runs() {
    let (dir, c1) = init_repo("test -f main_c2.txt && test -f a.txt && test -f b.txt");
    let root = dir.path();

    create_run_branch(
        root,
        "RunA",
        "req-advance",
        "main",
        100,
        &[("a.txt", "alpha\n", "add a")],
    );

    std::fs::write(root.join("main_c2.txt"), "from c2\n").unwrap();
    git(root, &["add", "main_c2.txt"]);
    git(root, &["commit", "--no-gpg-sign", "-m", "advance main"]);
    let c2 = git(root, &["rev-parse", "HEAD"]);
    assert_ne!(c1, c2);

    create_run_branch(
        root,
        "RunB",
        "req-advance",
        "main",
        200,
        &[("b.txt", "beta\n", "add b")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-advance", &mut out, &mut err);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-advance.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Combined);
    assert_eq!(record.base, c2);
    assert_eq!(record.commits.len(), 2);
    let ids: Vec<&str> = record.runs.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["RunA", "RunB"]);

    let subjects = git(
        root,
        &["log", "--reverse", "--format=%s", "blyte/req-advance"],
    );
    assert_eq!(subjects, "initial\nadvance main\nadd a\nadd b");

    let combine_wt = root.join(".wt/combine-req-advance");
    assert!(combine_wt.join("main_c2.txt").exists());
    assert!(combine_wt.join("a.txt").exists());
    assert!(combine_wt.join("b.txt").exists());

    let tip_before = git(root, &["rev-parse", "blyte/req-advance"]);
    out.clear();
    err.clear();
    assert_eq!(combine_in(root, "req-advance", &mut out, &mut err), 0);
    assert_eq!(git(root, &["rev-parse", "blyte/req-advance"]), tip_before);
}

#[test]
fn stacked_run_on_sibling_wip_branch_combines_cleanly_without_duplicates() {
    let (dir, c1) = init_repo("test -f a.txt && test -f b.txt");
    let root = dir.path();

    create_run_branch(
        root,
        "RunA",
        "req-stacked",
        "main",
        100,
        &[("a.txt", "line1\n", "add a")],
    );
    create_run_branch(
        root,
        "RunB",
        "req-stacked",
        "wip/RunA",
        200,
        &[
            ("a.txt", "line1\nline2\n", "extend a"),
            ("b.txt", "beta\n", "add b"),
        ],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-stacked", &mut out, &mut err);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-stacked.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Combined);
    assert_eq!(record.base, c1);
    assert_eq!(record.commits.len(), 3);
    let ids: Vec<&str> = record.runs.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["RunA", "RunB"]);

    let subjects = git(
        root,
        &[
            "log",
            "--reverse",
            "--format=%s",
            &format!("{c1}..blyte/req-stacked"),
        ],
    );
    assert_eq!(subjects, "add a\nextend a\nadd b");

    let combine_wt = root.join(".wt/combine-req-stacked");
    assert_eq!(
        std::fs::read_to_string(combine_wt.join("a.txt")).unwrap(),
        "line1\nline2\n"
    );
    assert_eq!(
        std::fs::read_to_string(combine_wt.join("b.txt")).unwrap(),
        "beta\n"
    );
}

#[test]
fn stacked_run_by_commit_sha_orders_after_parent_even_after_parent_advances() {
    let (dir, c1) = init_repo("test -f a.txt && test -f a2.txt && test -f b.txt");
    let root = dir.path();

    let a1 = create_run_branch(
        root,
        "RunA",
        "req-sha-stack",
        "main",
        200,
        &[("a.txt", "v1\n", "add a")],
    );

    create_run_branch(
        root,
        "RunB",
        "req-sha-stack",
        &a1,
        100,
        &[
            ("a.txt", "v1\nfrom b\n", "b extends a"),
            ("b.txt", "b\n", "add b"),
        ],
    );

    let run_a_wt = root.join(".wt/RunA");
    std::fs::write(run_a_wt.join("a2.txt"), "extra from a\n").unwrap();
    git(&run_a_wt, &["add", "a2.txt"]);
    git(&run_a_wt, &["commit", "--no-gpg-sign", "-m", "add a2"]);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-sha-stack", &mut out, &mut err);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-sha-stack.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Combined);
    assert_eq!(record.base, c1);
    let ids: Vec<&str> = record.runs.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, vec!["RunA", "RunB"]);
    assert_eq!(record.commits.len(), 4);

    let subjects = git(
        root,
        &[
            "log",
            "--reverse",
            "--format=%s",
            &format!("{c1}..blyte/req-sha-stack"),
        ],
    );
    assert_eq!(subjects, "add a\nadd a2\nb extends a\nadd b");
}

#[test]
fn branch_containing_parent_commit_with_root_base_sha_deduplicates_commits() {
    let (dir, c1) = init_repo("test -f a.txt && test -f b.txt");
    let root = dir.path();

    let a1 = create_run_branch(
        root,
        "RunA",
        "req-dedup",
        "main",
        100,
        &[("a.txt", "alpha\n", "add a")],
    );
    create_run_branch(
        root,
        "RunB",
        "req-dedup",
        &a1,
        200,
        &[("b.txt", "beta\n", "add b")],
    );

    let start_b = serde_json::json!({
        "id": "RunB",
        "request": "req-dedup",
        "base": "main",
        "base_sha": c1,
        "started_at": 200,
        "research": false,
    });
    std::fs::write(
        root.join(".wt/RunB.start.json"),
        serde_json::to_string_pretty(&start_b).unwrap(),
    )
    .unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-dedup", &mut out, &mut err);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-dedup.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Combined);
    assert_eq!(record.base, c1);
    assert_eq!(record.commits.len(), 2);

    let subjects = git(
        root,
        &[
            "log",
            "--reverse",
            "--format=%s",
            &format!("{c1}..blyte/req-dedup"),
        ],
    );
    assert_eq!(subjects, "add a\nadd b");
}

#[test]
fn different_bases_editing_same_line_surfaces_conflict() {
    let (dir, _c1) = init_repo("true");
    let root = dir.path();

    create_run_branch(
        root,
        "RunA",
        "req-diff-conflict",
        "main",
        100,
        &[("shared.txt", "edited by RunA\n", "RunA edits shared")],
    );

    std::fs::write(root.join("main_c2.txt"), "advance\n").unwrap();
    git(root, &["add", "main_c2.txt"]);
    git(root, &["commit", "--no-gpg-sign", "-m", "advance main"]);

    create_run_branch(
        root,
        "RunB",
        "req-diff-conflict",
        "main",
        200,
        &[("shared.txt", "edited by RunB\n", "RunB edits shared")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-diff-conflict", &mut out, &mut err);
    assert_eq!(code, 1, "stderr: {}", String::from_utf8_lossy(&err));

    let err_str = String::from_utf8(err).unwrap();
    assert!(!err_str.contains("different base commits"), "{err_str}");

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-diff-conflict.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Conflict);
    assert_eq!(record.conflicting_run.as_deref(), Some("RunB"));
    assert_eq!(record.conflicting_files, vec!["shared.txt".to_string()]);
}

#[test]
fn stacked_and_advancing_runs_combine_onto_latest_main_in_order() {
    let (dir, _c1) =
        init_repo("test -f main_c2.txt && test -f a.txt && test -f b.txt && test -f c.txt");
    let root = dir.path();

    create_run_branch(
        root,
        "RunA",
        "req-mixed",
        "main",
        100,
        &[("a.txt", "line1\n", "add a")],
    );
    create_run_branch(
        root,
        "RunB",
        "req-mixed",
        "wip/RunA",
        200,
        &[
            ("a.txt", "line1\nline2\n", "extend a"),
            ("b.txt", "b\n", "add b"),
        ],
    );

    std::fs::write(root.join("main_c2.txt"), "c2\n").unwrap();
    git(root, &["add", "main_c2.txt"]);
    git(root, &["commit", "--no-gpg-sign", "-m", "advance main"]);
    let c2 = git(root, &["rev-parse", "HEAD"]);

    create_run_branch(
        root,
        "RunC",
        "req-mixed",
        "main",
        150,
        &[("c.txt", "c\n", "add c")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-mixed", &mut out, &mut err);
    assert_eq!(code, 0, "stderr: {}", String::from_utf8_lossy(&err));

    let record: CombineRecord = serde_json::from_str(
        &std::fs::read_to_string(root.join(".wt/combined/req-mixed.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(record.state, CombineState::Combined);
    assert_eq!(record.base, c2);
    assert_eq!(record.commits.len(), 4);

    let ids: Vec<&str> = record.runs.iter().map(|r| r.id.as_str()).collect();
    let pos_a = ids.iter().position(|&id| id == "RunA").unwrap();
    let pos_b = ids.iter().position(|&id| id == "RunB").unwrap();
    assert!(pos_a < pos_b, "expected RunA before RunB: {ids:?}");

    let combine_wt = root.join(".wt/combine-req-mixed");
    assert_eq!(
        std::fs::read_to_string(combine_wt.join("a.txt")).unwrap(),
        "line1\nline2\n"
    );
    assert!(combine_wt.join("b.txt").exists());
    assert!(combine_wt.join("c.txt").exists());
    assert!(combine_wt.join("main_c2.txt").exists());
}

#[test]
fn unrelated_orphan_bases_fail_with_error() {
    let (dir, _c1) = init_repo("true");
    let root = dir.path();

    create_run_branch(
        root,
        "RunA",
        "req-orphan",
        "main",
        100,
        &[("a.txt", "a\n", "add a")],
    );

    git(root, &["checkout", "--orphan", "orphan"]);
    git(root, &["rm", "-rf", "."]);
    std::fs::write(root.join("orphan.txt"), "root\n").unwrap();
    git(root, &["add", "orphan.txt"]);
    git(root, &["commit", "--no-gpg-sign", "-m", "orphan root"]);
    git(root, &["checkout", "main"]);

    create_run_branch(
        root,
        "RunB",
        "req-orphan",
        "orphan",
        200,
        &[("b.txt", "b\n", "add b")],
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = combine_in(root, "req-orphan", &mut out, &mut err);
    assert_eq!(code, 2);
    let err_str = String::from_utf8(err).unwrap();
    assert!(
        err_str.contains("RunA") && err_str.contains("RunB") && err_str.contains("unrelated"),
        "{err_str}"
    );
    assert!(!root.join(".wt/combined/req-orphan.json").exists());
}
