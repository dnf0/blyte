//! Tests for Task DB1: the Plans view answers quickly (2026-10-07).
//!
//! 1. /api/plans?running=1 builds and returns only plans with at least one running task.
//! 2. Unfiltered /api/plans returns all plans.
//! 3. is_merged cache avoids redundant git calls for the same (root, branch, head).
//! 4. index.html polls /api/plans?running=1 and replaces setInterval with setTimeout.

use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use blyte_cli::dashboard::{self, Sources};
use blyte_cli::plans::{
    clear_is_merged_cache, collect_plans, collect_plans_filtered, collect_plans_with_options,
    is_merged, is_merged_git_call_count, reset_is_merged_git_call_count, CollectPlansOptions,
};

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    write(&dir.join("README.md"), "init\n");
    git(dir, &["add", "."]);
    git(dir, &["commit", "-qm", "init", "--no-gpg-sign"]);
}

#[test]
fn running_only_returns_exactly_the_running_plan_and_equals_unfiltered_entry() {
    let t = tempfile::tempdir().unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    // Repo 1: Plan 1 has a running job (live PID)
    let r1 = t.path().join("repos/r1");
    std::fs::create_dir_all(&r1).unwrap();
    git(&r1, &["init", "-q", "-b", "main"]);
    write(
        &r1.join("docs/plans/plan1.md"),
        "# Plan 1\n\n### Task 1.1: Work\nDo work.\n",
    );
    git(&r1, &["add", "."]);
    git(&r1, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let wt1 = r1.join(".wt");
    write(
        &wt1.join("job-1.start.json"),
        &serde_json::json!({
            "id": "job-1",
            "pid": std::process::id(), // live PID => running
            "started_at": now - 300,
            "plan": "docs/plans/plan1.md",
            "plan_task": "Task 1.1",
            "gate": "true",
            "task_file": "/nonexistent",
        })
        .to_string(),
    );
    write(&wt1.join("job-1.log"), "[Turn 1] running\n");

    // Repo 2: Plan 2 has a finished job (dead PID + verified report)
    let r2 = t.path().join("repos/r2");
    std::fs::create_dir_all(&r2).unwrap();
    git(&r2, &["init", "-q", "-b", "main"]);
    write(
        &r2.join("docs/plans/plan2.md"),
        "# Plan 2\n\n### Task 2.1: Work\nDo work.\n",
    );
    git(&r2, &["add", "."]);
    git(&r2, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let wt2 = r2.join(".wt");
    write(
        &wt2.join("job-2.start.json"),
        &serde_json::json!({
            "id": "job-2",
            "pid": 999999, // dead PID
            "started_at": now - 200,
            "plan": "docs/plans/plan2.md",
            "plan_task": "Task 2.1",
            "gate": "true",
            "task_file": "/nonexistent",
        })
        .to_string(),
    );
    write(&wt2.join("job-2.log"), "[Turn 1] done\n");
    write(
        &wt2.join("job-2.report.json"),
        r#"{"outcome":"verified","cost_usd":0.15,"turns":1,"gate_attempts":1}"#,
    );

    // Repo 3: Plan 3 has a finished job (dead PID + verified report)
    let r3 = t.path().join("repos/r3");
    std::fs::create_dir_all(&r3).unwrap();
    git(&r3, &["init", "-q", "-b", "main"]);
    write(
        &r3.join("docs/plans/plan3.md"),
        "# Plan 3\n\n### Task 3.1: Work\nDo work.\n",
    );
    git(&r3, &["add", "."]);
    git(&r3, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let wt3 = r3.join(".wt");
    write(
        &wt3.join("job-3.start.json"),
        &serde_json::json!({
            "id": "job-3",
            "pid": 999999, // dead PID
            "started_at": now - 100,
            "plan": "docs/plans/plan3.md",
            "plan_task": "Task 3.1",
            "gate": "true",
            "task_file": "/nonexistent",
        })
        .to_string(),
    );
    write(&wt3.join("job-3.log"), "[Turn 1] done\n");
    write(
        &wt3.join("job-3.report.json"),
        r#"{"outcome":"verified","cost_usd":0.25,"turns":2,"gate_attempts":1}"#,
    );

    let src = Sources {
        roots: vec![t.path().join("repos")],
        runs_dirs: vec![],
        hours: 24,
    };

    // 1. collect_plans with running-only option returns exactly the running one
    let filtered_v = collect_plans_filtered(&src, now, true);
    let filtered_plans = filtered_v["plans"].as_array().expect("array of plans");
    assert_eq!(
        filtered_plans.len(),
        1,
        "running-only should return exactly 1 plan: {filtered_v:#?}"
    );
    assert_eq!(filtered_plans[0]["title"], "Plan 1");
    assert_eq!(filtered_plans[0]["stats"]["running"], 1);

    // Also test collect_plans_with_options helper
    let opts_v = collect_plans_with_options(&src, now, CollectPlansOptions { running_only: true });
    assert_eq!(filtered_v["plans"], opts_v["plans"]);

    // Also test HTTP route /api/plans?running=1
    let (code_f, ctype_f, body_f) = dashboard::route("/api/plans?running=1", &src);
    assert_eq!(code_f, 200);
    assert_eq!(ctype_f, "application/json");
    let route_filtered: serde_json::Value = serde_json::from_slice(&body_f).unwrap();
    let route_filtered_plans = route_filtered["plans"].as_array().expect("array of plans");
    assert_eq!(route_filtered_plans.len(), 1);
    assert_eq!(route_filtered_plans[0]["title"], "Plan 1");

    // 2. The unfiltered call still returns all three
    let unfiltered_v = collect_plans(&src, now);
    let unfiltered_plans = unfiltered_v["plans"].as_array().expect("array of plans");
    assert_eq!(
        unfiltered_plans.len(),
        3,
        "unfiltered should return all 3 plans: {unfiltered_v:#?}"
    );

    // Also test HTTP route /api/plans without running=1
    let (code_u, ctype_u, body_u) = dashboard::route("/api/plans", &src);
    assert_eq!(code_u, 200);
    assert_eq!(ctype_u, "application/json");
    let route_unfiltered: serde_json::Value = serde_json::from_slice(&body_u).unwrap();
    let route_unfiltered_plans = route_unfiltered["plans"]
        .as_array()
        .expect("array of plans");
    assert_eq!(route_unfiltered_plans.len(), 3);

    // 3. The running-only plan JSON equals that plan's entry from the unfiltered call
    let matching_unfiltered_entry = unfiltered_plans
        .iter()
        .find(|p| p["key"] == filtered_plans[0]["key"])
        .expect("running plan must exist in unfiltered list");
    assert_eq!(&filtered_plans[0], matching_unfiltered_entry);
}

#[test]
fn is_merged_cache_runs_git_once_per_head_and_runs_again_on_changed_head() {
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    write(&repo.join("file.txt"), "init\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "initial commit", "--no-gpg-sign"]);

    // Create a feature branch with a commit
    let branch = "wip/job-x";
    git(&repo, &["checkout", "-qb", branch]);
    write(&repo.join("file.txt"), "feature 1\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "feat 1", "--no-gpg-sign"]);
    let head1 = git(&repo, &["rev-parse", "HEAD"]);

    clear_is_merged_cache();
    reset_is_merged_git_call_count();

    // Call 1: First call for head1 runs git
    let res1 = is_merged(&repo, branch, &head1);
    assert!(!res1, "head1 should not be merged into main yet");
    assert_eq!(is_merged_git_call_count(), 1, "git ran once for head1");

    // Call 2: Second call for the same (root, branch, head1) should hit cache and NOT run git
    let res2 = is_merged(&repo, branch, &head1);
    assert!(!res2);
    assert_eq!(
        is_merged_git_call_count(),
        1,
        "second call for head1 should be cached (git ran once)"
    );

    // Create a new commit on the branch
    write(&repo.join("file.txt"), "feature 2\n");
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "feat 2", "--no-gpg-sign"]);
    let head2 = git(&repo, &["rev-parse", "HEAD"]);
    assert_ne!(head1, head2);

    // Call 3: Changed head runs git again
    let res3 = is_merged(&repo, branch, &head2);
    assert!(!res3, "head2 should not be merged yet");
    assert_eq!(
        is_merged_git_call_count(),
        2,
        "changed head should run git again"
    );

    // Call 4: Repeated call for head2 is cached
    let res4 = is_merged(&repo, branch, &head2);
    assert!(!res4);
    assert_eq!(
        is_merged_git_call_count(),
        2,
        "repeated call for head2 should be cached"
    );
}

#[test]
fn index_html_polls_running_plans_and_does_not_use_set_interval_for_fetches() {
    let page = include_str!("../assets/dashboard/index.html");

    // Must fetch /api/plans?running=1
    assert!(
        page.contains("/api/plans?running=1"),
        "index.html must fetch /api/plans?running=1"
    );

    // Must NOT contain setInterval(fetchPlans or setInterval(fetchJobs
    assert!(
        !page.contains("setInterval(fetchPlans"),
        "index.html must not contain setInterval(fetchPlans"
    );
    assert!(
        !page.contains("setInterval(fetchJobs"),
        "index.html must not contain setInterval(fetchJobs"
    );

    // Must use setTimeout for scheduling subsequent fetches
    assert!(
        page.contains("setTimeout(fetchPlans, 5000)"),
        "index.html should schedule fetchPlans via setTimeout"
    );
    assert!(
        page.contains("setTimeout(fetchJobs, 5000)"),
        "index.html should schedule fetchJobs via setTimeout"
    );
}

#[test]
fn plan_cmd_running_and_no_commits_are_not_merged() {
    let t = tempfile::tempdir().unwrap();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    let plan_rel = "docs/plans/plan1.md";
    let plan_text = "# Plan 1\n\n### Task 1.1: Work\nDo work.\n";

    let r1 = t.path().join("r1");
    std::fs::create_dir_all(&r1).unwrap();
    git(&r1, &["init", "-q", "-b", "main"]);
    write(&r1.join(plan_rel), plan_text);
    git(&r1, &["add", "."]);
    git(&r1, &["commit", "-qm", "init", "--no-gpg-sign"]);
    git(&r1, &["branch", "wip/job-1"]);

    let wt = r1.join(".wt");

    // 1. Still running: live pid, wip/job-1 at HEAD with no commits beyond it, no summary.
    write(
        &wt.join("job-1.start.json"),
        &serde_json::json!({
            "id": "job-1",
            "pid": std::process::id(),
            "started_at": now - 300,
            "plan": plan_rel,
            "plan_task": "Task 1.1",
            "gate": "true",
            "task_file": "/nonexistent",
        })
        .to_string(),
    );

    let rows = blyte_cli::plan_cmd::statuses(&r1, plan_rel, plan_text).unwrap();
    assert_eq!(rows[0].state, "running");
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel])
        .current_dir(&r1)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("running") && !stdout.contains("merged"),
        "expected running, not merged, got:\n{stdout}"
    );

    // 2. No commits: dead pid, summary with outcome: "no_changes" and commits: [].
    write(
        &wt.join("job-1.start.json"),
        &serde_json::json!({
            "id": "job-1",
            "pid": 999999,
            "started_at": now - 300,
            "plan": plan_rel,
            "plan_task": "Task 1.1",
            "gate": "true",
            "task_file": "/nonexistent",
        })
        .to_string(),
    );
    write(
        &wt.join("job-1.json"),
        &serde_json::json!({
            "id": "job-1",
            "outcome": "no_changes",
            "commits": [],
        })
        .to_string(),
    );

    let rows = blyte_cli::plan_cmd::statuses(&r1, plan_rel, plan_text).unwrap();
    assert_eq!(rows[0].state, "review");
    assert_eq!(rows[0].outcome.as_deref(), Some("no_changes"));
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel])
        .current_dir(&r1)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("review") && !stdout.contains("merged"),
        "expected review, not merged, got:\n{stdout}"
    );

    // 3. Merged: summary with one commit, and wip/job-1 merged into HEAD.
    git(&r1, &["checkout", "-q", "wip/job-1"]);
    write(&r1.join("work.txt"), "done\n");
    git(&r1, &["add", "work.txt"]);
    git(&r1, &["commit", "-qm", "do work", "--no-gpg-sign"]);
    let sha = git(&r1, &["rev-parse", "HEAD"]);
    git(&r1, &["checkout", "-q", "main"]);
    git(&r1, &["merge", "-q", "--ff-only", "wip/job-1"]);
    write(
        &wt.join("job-1.json"),
        &serde_json::json!({
            "id": "job-1",
            "outcome": "verified",
            "commits": [{"sha": sha, "subject": "do work"}],
        })
        .to_string(),
    );

    let rows = blyte_cli::plan_cmd::statuses(&r1, plan_rel, plan_text).unwrap();
    assert_eq!(rows[0].state, "merged");
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel])
        .current_dir(&r1)
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("merged"), "expected merged, got:\n{stdout}");
}

#[test]
fn blyte_plan_removal_record_reasons_determine_merged_and_ready() {
    let plan_rel = "docs/plans/two.md";
    let plan_text = "\
# Two Task Plan

### Task A: first

Do A.

### Task B: second

**Depends on:** A

Do B.
";

    for reason in ["merged", "merged_into", "merged_through", "session_merged"] {
        let tmp = tempfile::tempdir().unwrap();
        let r1 = tmp.path().join("r1");
        init_repo(&r1);
        write(&r1.join(plan_rel), plan_text);
        let wt = r1.join(".wt");
        write(
            &wt.join("A.start.json"),
            &serde_json::json!({
                "id": "A",
                "pid": 999_999,
                "started_at": 1_700_000_000u64,
                "plan": plan_rel,
                "plan_task": "Task A",
            })
            .to_string(),
        );
        write(
            &wt.join("A.json"),
            &serde_json::json!({
                "id": "A",
                "outcome": "verified",
                "commits": [{"sha": "abc1234", "subject": "work"}],
            })
            .to_string(),
        );
        write(
            &wt.join("A.removed.json"),
            &serde_json::json!({
                "id": "A",
                "reason": reason,
                "detail": serde_json::Value::Null,
                "removed_at": 1_795_000_000u64,
            })
            .to_string(),
        );

        let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
            .args(["plan", plan_rel, "--json"])
            .current_dir(&r1)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "reason {reason}: stderr={}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(rows[0]["id"], "A", "reason {reason}");
        assert_eq!(rows[0]["state"], "merged", "reason {reason}");
        assert_eq!(rows[1]["id"], "B", "reason {reason}");
        assert_eq!(rows[1]["state"], "ready", "reason {reason}");

        let text_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
            .args(["plan", plan_rel])
            .current_dir(&r1)
            .output()
            .unwrap();
        assert!(text_out.status.success());
        let stdout = String::from_utf8_lossy(&text_out.stdout);
        assert!(
            stdout.contains("A  merged") && stdout.contains("B  ready"),
            "reason {reason}, got:\n{stdout}"
        );
    }

    let tmp = tempfile::tempdir().unwrap();
    let r1 = tmp.path().join("r1");
    init_repo(&r1);
    write(&r1.join(plan_rel), plan_text);
    let wt = r1.join(".wt");
    write(
        &wt.join("A.start.json"),
        &serde_json::json!({
            "id": "A",
            "pid": 999_999,
            "started_at": 1_700_000_000u64,
            "plan": plan_rel,
            "plan_task": "Task A",
        })
        .to_string(),
    );
    write(
        &wt.join("A.json"),
        &serde_json::json!({
            "id": "A",
            "outcome": "verified",
            "commits": [{"sha": "abc1234", "subject": "work"}],
        })
        .to_string(),
    );
    write(
        &wt.join("A.removed.json"),
        &serde_json::json!({
            "id": "A",
            "reason": "older_than",
            "detail": "14",
            "removed_at": 1_795_000_000u64,
        })
        .to_string(),
    );

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel, "--json"])
        .current_dir(&r1)
        .output()
        .unwrap();
    assert!(out.status.success());
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows[0]["id"], "A");
    assert_eq!(rows[0]["state"], "review");
    assert_eq!(rows[1]["id"], "B");
    assert_ne!(rows[1]["state"], "ready");
    assert_eq!(rows[1]["state"], "waiting");
}

#[test]
fn blyte_plan_fails_on_corrupt_run_files_and_works_without_wt_dir() {
    let plan_rel = "docs/plans/two.md";
    let plan_text = "\
# Two Task Plan

### Task A: first

Do A.

### Task B: second

**Depends on:** A

Do B.
";

    let tmp_empty = tempfile::tempdir().unwrap();
    let r_empty = tmp_empty.path().join("r_empty");
    init_repo(&r_empty);
    write(&r_empty.join(plan_rel), plan_text);
    assert!(!r_empty.join(".wt").exists());
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel, "--json"])
        .current_dir(&r_empty)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let rows: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(rows[0]["state"], "ready");
    assert_eq!(rows[1]["state"], "waiting");

    let tmp_wt_file = tempfile::tempdir().unwrap();
    let r_wt_file = tmp_wt_file.path().join("r_wt_file");
    init_repo(&r_wt_file);
    write(&r_wt_file.join(plan_rel), plan_text);
    write(&r_wt_file.join(".wt"), "not a directory");
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", plan_rel])
        .current_dir(&r_wt_file)
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        ".wt as regular file: expected non-zero exit, stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(".wt"),
        ".wt as regular file: expected stderr to name .wt, got:\n{stderr}"
    );

    let valid_start = serde_json::json!({
        "id": "X",
        "pid": 999_999,
        "started_at": 1_700_000_000u64,
        "plan": plan_rel,
        "plan_task": "Task A",
    })
    .to_string();

    for corrupt_name in ["X.start.json", "X.verdict.json", "X.json", "X.removed.json"] {
        let tmp = tempfile::tempdir().unwrap();
        let r = tmp.path().join("r");
        init_repo(&r);
        write(&r.join(plan_rel), plan_text);
        let wt = r.join(".wt");
        if corrupt_name != "X.start.json" {
            write(&wt.join("X.start.json"), &valid_start);
        }
        write(&wt.join(corrupt_name), "{not valid json");

        let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
            .args(["plan", plan_rel])
            .current_dir(&r)
            .output()
            .unwrap();
        assert!(
            !out.status.success(),
            "{corrupt_name}: expected non-zero exit, stdout={}",
            String::from_utf8_lossy(&out.stdout)
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(corrupt_name),
            "{corrupt_name}: expected stderr to name file, got:\n{stderr}"
        );
    }
}

#[cfg(unix)]
fn write_executable_script(path: &Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    write(path, body);
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

#[test]
fn blyte_plan_run_dry_run_prints_waves_and_base_flags() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/waves.md";
    let plan_text = "\
# Wave Plan

### Task T1: foundation a
Depends on: none

Build A.

### Task T2: foundation b
Depends on: none

Build B.

### Task T3: dependent on a
Depends on: T1

Build C.

### Task T4: dependent on b
Depends on: T2

Build D.
";
    write(&repo.join(plan_rel), plan_text);

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args([
            "plan",
            "--run",
            "--dry-run",
            "--max-parallel",
            "3",
            plan_rel,
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("max-parallel=3"), "stdout:\n{stdout}");
    assert!(stdout.contains("plan: wave 1: T1, T2"), "stdout:\n{stdout}");
    assert!(stdout.contains("plan: wave 2: T3, T4"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("blyte dispatch T1 --plan docs/plans/waves.md --plan-task \"Task T1\"\n"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("blyte dispatch T2 --plan docs/plans/waves.md --plan-task \"Task T2\"\n"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains(
            "blyte dispatch T3 --plan docs/plans/waves.md --plan-task \"Task T3\" --base wip/T1"
        ),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains(
            "blyte dispatch T4 --plan docs/plans/waves.md --plan-task \"Task T4\" --base wip/T2"
        ),
        "stdout:\n{stdout}"
    );
    assert!(!repo.join(".wt").exists());
}

#[test]
fn blyte_plan_run_rejects_cycles_unknown_deps_and_unmerged_multi_parent() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let cycle_plan = "docs/plans/cycle.md";
    write(
        &repo.join(cycle_plan),
        "\
# Cycle

### Task A: one
Depends on: B

### Task B: two
Depends on: A
",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", "--run", cycle_plan])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("cycle"), "stderr:\n{stderr}");

    let unknown_plan = "docs/plans/unknown.md";
    write(
        &repo.join(unknown_plan),
        "\
# Unknown

### Task A: one
Depends on: Z99
",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", "--run", unknown_plan])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("Z99"), "stderr:\n{stderr}");

    let multi_parent_plan = "docs/plans/multi.md";
    write(
        &repo.join(multi_parent_plan),
        "\
# Multi Parent

### Task T1: left
Depends on: none

### Task T2: right
Depends on: none

### Task T3: join
Depends on: T1, T2
",
    );
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", "--run", "--dry-run", multi_parent_plan])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("T3")
            && stderr.contains("T1")
            && stderr.contains("T2")
            && stderr.contains("HEAD"),
        "stderr:\n{stderr}"
    );
}

#[test]
fn blyte_plan_run_all_already_verified_exits_zero_without_dispatching() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/done.md";
    write(
        &repo.join(plan_rel),
        "\
# Done

### Task T1: one
Depends on: none

### Task T2: two
Depends on: T1
",
    );
    write(
        &repo.join(".wt/T1.json"),
        r#"{"id":"T1","outcome":"verified","seconds":5,"cost_usd":0.10}"#,
    );
    write(
        &repo.join(".wt/T2.json"),
        r#"{"id":"T2","outcome":"verified","seconds":7,"cost_usd":0.20}"#,
    );

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["plan", "--run", plan_rel])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "stderr={}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("all 2 tasks already verified"),
        "stdout:\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn blyte_plan_run_resumes_skipping_verified_wave_1_and_dispatches_wave_2() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/resume.md";
    let plan_text = "\
# Resume Plan

### Task T1: wave 1 a
Depends on: none

Do T1.

### Task T2: wave 1 b
Depends on: none

Do T2.

### Task T3: wave 2 a
Depends on: T1

Do T3.

### Task T4: wave 2 b
Depends on: T2

Do T4.
";
    write(&repo.join(plan_rel), plan_text);
    write(
        &repo.join(".wt/T1.json"),
        r#"{"id":"T1","outcome":"verified","seconds":10,"cost_usd":0.30}"#,
    );
    write(
        &repo.join(".wt/T2.json"),
        r#"{"id":"T2","outcome":"verified","seconds":11,"cost_usd":0.35}"#,
    );

    let calls_dir = tmp.path().join("calls");
    std::fs::create_dir_all(&calls_dir).unwrap();
    let fake_bin = tmp.path().join("fake-blyte.sh");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/bin/sh\nset -e\nid=\"$2\"\nprintf '%s\\n' \"$*\" > \"{}/$id.args\"\nmkdir -p .wt\nprintf '{{\"id\":\"%s\",\"outcome\":\"verified\",\"seconds\":4,\"cost_usd\":0.15}}\\n' \"$id\" > \".wt/$id.json\"\n",
            calls_dir.display()
        ),
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = blyte_cli::plan_cmd::run_plan_dag(
        &repo,
        plan_rel,
        plan_text,
        blyte_cli::plan_cmd::PlanRunOptions {
            max_parallel: 4,
            dry_run: false,
        },
        &fake_bin,
        &mut out,
        &mut err,
    );
    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(code, 0, "stdout:\n{stdout}\nstderr:\n{stderr}");

    assert!(!calls_dir.join("T1.args").exists());
    assert!(!calls_dir.join("T2.args").exists());
    let t3_args = std::fs::read_to_string(calls_dir.join("T3.args")).unwrap();
    let t4_args = std::fs::read_to_string(calls_dir.join("T4.args")).unwrap();
    assert_eq!(
        t3_args.trim(),
        "dispatch T3 --plan docs/plans/resume.md --plan-task Task T3 --base wip/T1"
    );
    assert_eq!(
        t4_args.trim(),
        "dispatch T4 --plan docs/plans/resume.md --plan-task Task T4 --base wip/T2"
    );
    assert!(
        stdout.contains("plan: skipping already verified: T1, T2"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("plan: wave 1: dispatching T3, T4 in parallel"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("plan: T3 verified (4s, $0.15)"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("plan: 4 passed, 0 failed, 0 skipped"),
        "stdout:\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn blyte_plan_run_allows_multi_parent_when_all_parents_merged_into_head() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/merged-multi.md";
    let plan_text = "\
# Merged Multi Parent

### Task T1: left
Depends on: none

### Task T2: right
Depends on: none

### Task T3: join
Depends on: T1, T2
";
    write(&repo.join(plan_rel), plan_text);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-qm", "add plan", "--no-gpg-sign"]);

    for id in ["T1", "T2"] {
        git(&repo, &["checkout", "-qb", &format!("wip/{id}")]);
        write(&repo.join(format!("{id}.txt")), "done\n");
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", id, "--no-gpg-sign"]);
        let sha = git(&repo, &["rev-parse", "HEAD"]);
        git(&repo, &["checkout", "-q", "main"]);
        git(
            &repo,
            &[
                "merge",
                "-q",
                "--no-ff",
                &format!("wip/{id}"),
                "-m",
                id,
                "--no-gpg-sign",
            ],
        );
        write(
            &repo.join(format!(".wt/{id}.json")),
            &serde_json::json!({
                "id": id,
                "outcome": "verified",
                "commits": [{"sha": sha, "subject": id}],
            })
            .to_string(),
        );
    }

    let calls_dir = tmp.path().join("calls");
    std::fs::create_dir_all(&calls_dir).unwrap();
    let fake_bin = tmp.path().join("fake-blyte.sh");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/bin/sh\nset -e\nid=\"$2\"\nprintf '%s\\n' \"$*\" > \"{}/$id.args\"\nmkdir -p .wt\nprintf '{{\"id\":\"%s\",\"outcome\":\"verified\",\"seconds\":3,\"cost_usd\":0.10}}\\n' \"$id\" > \".wt/$id.json\"\n",
            calls_dir.display()
        ),
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = blyte_cli::plan_cmd::run_plan_dag(
        &repo,
        plan_rel,
        plan_text,
        blyte_cli::plan_cmd::PlanRunOptions::default(),
        &fake_bin,
        &mut out,
        &mut err,
    );
    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(code, 0, "stdout:\n{stdout}\nstderr:\n{stderr}");

    assert!(!calls_dir.join("T1.args").exists());
    assert!(!calls_dir.join("T2.args").exists());
    let t3_args = std::fs::read_to_string(calls_dir.join("T3.args")).unwrap();
    assert_eq!(
        t3_args.trim(),
        "dispatch T3 --plan docs/plans/merged-multi.md --plan-task Task T3"
    );
}

#[cfg(unix)]
#[test]
fn blyte_plan_run_failure_propagation_skips_dependents_and_lets_inflight_finish() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/failure.md";
    let plan_text = "\
# Failure Plan

### Task T1: fails fast
Depends on: none

Fail.

### Task T2: succeeds slowly
Depends on: none

Succeed.

### Task T3: depends on failed
Depends on: T1

Should skip.

### Task T4: transitive dependent
Depends on: T3

Should also skip.
";
    write(&repo.join(plan_rel), plan_text);

    let calls_dir = tmp.path().join("calls");
    std::fs::create_dir_all(&calls_dir).unwrap();
    let fake_bin = tmp.path().join("fake-blyte.sh");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/bin/sh\nset -e\nid=\"$2\"\nprintf '%s\\n' \"$*\" > \"{}/$id.args\"\nmkdir -p .wt\nif [ \"$id\" = \"T1\" ]; then\n  printf '{{\"id\":\"T1\",\"outcome\":\"gate_failed\",\"seconds\":2,\"cost_usd\":0.12}}\\n' > .wt/T1.json\n  exit 1\nfi\nsleep 0.2\nprintf '{{\"id\":\"%s\",\"outcome\":\"verified\",\"seconds\":5,\"cost_usd\":0.25}}\\n' \"$id\" > \".wt/$id.json\"\n",
            calls_dir.display()
        ),
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = blyte_cli::plan_cmd::run_plan_dag(
        &repo,
        plan_rel,
        plan_text,
        blyte_cli::plan_cmd::PlanRunOptions {
            max_parallel: 4,
            dry_run: false,
        },
        &fake_bin,
        &mut out,
        &mut err,
    );
    let stdout = String::from_utf8(out).unwrap();
    let stderr = String::from_utf8(err).unwrap();
    assert_eq!(code, 1, "stdout:\n{stdout}\nstderr:\n{stderr}");

    assert!(calls_dir.join("T1.args").exists());
    assert!(calls_dir.join("T2.args").exists());
    assert!(!calls_dir.join("T3.args").exists());
    assert!(!calls_dir.join("T4.args").exists());

    assert!(
        stdout.contains("plan: T1 gate_failed (2s, $0.12)"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("plan: T2 verified (5s, $0.25)"),
        "stdout:\n{stdout}"
    );
    assert!(stdout.contains("plan: summary"), "stdout:\n{stdout}");
    assert!(stdout.contains("T1    failed"), "stdout:\n{stdout}");
    assert!(stdout.contains("T2    passed"), "stdout:\n{stdout}");
    assert!(
        stdout.contains("T3    skipped  dependency T1 failed"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("T4    skipped  dependency T3 skipped"),
        "stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("plan: 1 passed, 1 failed, 2 skipped"),
        "stdout:\n{stdout}"
    );
}

#[cfg(unix)]
#[test]
fn blyte_plan_run_bounds_max_parallel_and_unblocks_immediately() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);

    let plan_rel = "docs/plans/parallel.md";
    let plan_text = "\
# Parallel Plan

### Task T1: fast root
Depends on: none

### Task T2: slow root
Depends on: none

### Task T3: child of T1
Depends on: T1
";
    write(&repo.join(plan_rel), plan_text);

    let events_file = tmp.path().join("events.log");
    let fake_bin = tmp.path().join("fake-blyte.sh");
    write_executable_script(
        &fake_bin,
        &format!(
            "#!/bin/sh\nset -e\nid=\"$2\"\nprintf 'start %s\\n' \"$id\" >> \"{0}\"\nmkdir -p .wt\nif [ \"$id\" = \"T2\" ]; then\n  sleep 0.35\nelse\n  sleep 0.05\nfi\nprintf '{{\"id\":\"%s\",\"outcome\":\"verified\",\"seconds\":1,\"cost_usd\":0.05}}\\n' \"$id\" > \".wt/$id.json\"\nprintf 'end %s\\n' \"$id\" >> \"{0}\"\n",
            events_file.display()
        ),
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = blyte_cli::plan_cmd::run_plan_dag(
        &repo,
        plan_rel,
        plan_text,
        blyte_cli::plan_cmd::PlanRunOptions {
            max_parallel: 4,
            dry_run: false,
        },
        &fake_bin,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&err));
    let events = std::fs::read_to_string(&events_file).unwrap();
    let lines: Vec<&str> = events.lines().collect();
    let start_t3 = lines.iter().position(|&l| l == "start T3").unwrap();
    let end_t2 = lines.iter().position(|&l| l == "end T2").unwrap();
    assert!(
        start_t3 < end_t2,
        "expected T3 to start as soon as T1 verified before slow T2 ended; events:\n{events}"
    );

    let repo2 = tmp.path().join("repo2");
    init_repo(&repo2);
    let cap_plan = "docs/plans/cap.md";
    let cap_text = "\
# Cap Plan

### Task A: a
Depends on: none

### Task B: b
Depends on: none

### Task C: c
Depends on: none

### Task D: d
Depends on: none
";
    write(&repo2.join(cap_plan), cap_text);

    let active_dir = tmp.path().join("active");
    std::fs::create_dir_all(&active_dir).unwrap();
    let peak_log = tmp.path().join("peak.log");
    let cap_bin = tmp.path().join("cap-blyte.sh");
    write_executable_script(
        &cap_bin,
        &format!(
            "#!/bin/sh\nset -e\nid=\"$2\"\ntouch \"{0}/$id\"\ncount=$(ls -1 \"{0}\" | wc -l | tr -d ' ')\nprintf '%s\\n' \"$count\" >> \"{1}\"\nsleep 0.1\nmkdir -p .wt\nprintf '{{\"id\":\"%s\",\"outcome\":\"verified\",\"seconds\":1}}\\n' \"$id\" > \".wt/$id.json\"\nrm -f \"{0}/$id\"\n",
            active_dir.display(),
            peak_log.display()
        ),
    );

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code2 = blyte_cli::plan_cmd::run_plan_dag(
        &repo2,
        cap_plan,
        cap_text,
        blyte_cli::plan_cmd::PlanRunOptions {
            max_parallel: 2,
            dry_run: false,
        },
        &cap_bin,
        &mut out2,
        &mut err2,
    );
    assert_eq!(code2, 0, "stderr={}", String::from_utf8_lossy(&err2));
    let counts: Vec<usize> = std::fs::read_to_string(&peak_log)
        .unwrap()
        .lines()
        .map(|l| l.trim().parse::<usize>().unwrap())
        .collect();
    assert_eq!(counts.len(), 4);
    assert!(
        counts.iter().all(|&c| c <= 2),
        "max_parallel=2 exceeded: {counts:?}"
    );
}

#[cfg(unix)]
#[test]
fn blyte_plan_run_fails_loudly_when_current_dir_is_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    init_repo(&repo);
    let plan_rel = "docs/plans/p.md";
    write(
        &repo.join(plan_rel),
        "# Plan\n\n### Task T1: one\nDepends on: none\n",
    );
    let gone = tmp.path().join("gone");
    std::fs::create_dir_all(&gone).unwrap();

    let out = Command::new("sh")
        .args([
            "-c",
            "rmdir \"$1\" && exec \"$2\" plan --run \"$3\"",
            "sh",
            gone.to_str().unwrap(),
            env!("CARGO_BIN_EXE_blyte"),
            repo.join(plan_rel).to_str().unwrap(),
        ])
        .current_dir(&gone)
        .env_remove(blyte_cli::config::CONFIG_ENV)
        .output()
        .unwrap();

    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("current working directory"),
        "expected error naming current working directory, got:\n{stderr}"
    );
}
