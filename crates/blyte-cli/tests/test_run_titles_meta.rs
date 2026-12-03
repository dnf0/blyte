use std::path::Path;
use std::process::Command;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use blyte_cli::dashboard::{
    collect_jobs, diffstat_subprocess_count, resolve_run_title, CommitRecord, Sources,
};
use blyte_cli::live_runs;
use blyte_cli::replay;

static DIFFSTAT_COUNTER_LOCK: Mutex<()> = Mutex::new(());

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn title_code_run_with_commits_prefers_commit_subject_over_generic_task_headers() {
    let task = "\
# MCPDEFER1 Problem

## Scope & Sibling Runs (IMPORTANT)
Do not touch serve.rs.

## Requirements
- Defer MCP tool schemas.
";
    let commits = vec![CommitRecord {
        sha: "abc1234".to_string(),
        subject: "feat(mcp): defer tool schema loading until first call".to_string(),
    }];

    let title = resolve_run_title("MCPDEFER1", false, &commits, None, None, task);
    assert_eq!(
        title,
        "feat(mcp): defer tool schema loading until first call"
    );
}

#[test]
fn title_code_run_with_multiple_commits_skips_trivial_first_commit() {
    let commits = vec![
        CommitRecord {
            sha: "1111111".to_string(),
            subject: "wip".to_string(),
        },
        CommitRecord {
            sha: "2222222".to_string(),
            subject: "fix(replay): propagate model and diffstat fields".to_string(),
        },
    ];

    let title = resolve_run_title("UX3", false, &commits, None, None, "## Problem\nFix it.");
    assert_eq!(title, "fix(replay): propagate model and diffstat fields");
}

#[test]
fn title_research_run_prefers_non_generic_h1_skipping_unverified_banner() {
    let report = "\
> **Not verified.** This run ended with outcome `max_turns` after 20 turns.

# Report

# Latency breakdown of /api/runs polling

## Findings
Polling git diffstat on every request adds 120ms.
";
    let task = "# PERF1_UI Scope & Sibling Runs\n\nInvestigate polling latency.\n";

    let title = resolve_run_title("PERF1_UI", true, &[], Some(report), None, task);
    assert_eq!(title, "Latency breakdown of /api/runs polling");
}

#[test]
fn title_research_run_with_only_generic_report_h1_falls_back_to_cleaned_task() {
    let report = "\
> **Not verified.** Run stopped early.

# Summary

# Audit

# Findings

Details here.
";
    let task = "## Scope & Sibling Runs (IMPORTANT)\nStay in dashboard.rs.\n\n## Objective\nMap every git subprocess spawned during surface polling.\n";

    let title = resolve_run_title("AUDIT1", true, &[], Some(report), None, task);
    assert_eq!(
        title,
        "Map every git subprocess spawned during surface polling."
    );
}

#[test]
fn title_no_commit_run_skips_generic_headings_and_strips_id_prefixes() {
    let task_with_id_heading = "\
# MCPDEFER1 Problem

## Scope & Sibling Runs (IMPORTANT)
A sibling run is editing serve.rs. Do not touch it.

## Objective
- MCPDEFER1: Lazy-load deferred MCP tool definitions on demand.

## Requirements
- Keep startup fast.
";
    assert_eq!(
        resolve_run_title("MCPDEFER1", false, &[], None, None, task_with_id_heading),
        "Lazy-load deferred MCP tool definitions on demand."
    );

    let task_with_task_prefix = "\
## Requirements
Task R42: Compute diffstat once per commit tip.
";
    assert_eq!(
        resolve_run_title("R42", false, &[], None, None, task_with_task_prefix),
        "Compute diffstat once per commit tip."
    );

    let task_with_space_prefix = "\
# UX3_TITLES_META Scope & Sibling Runs (IMPORTANT)

UX3_TITLES_META Improve review card titles and expose telemetry.
";
    assert_eq!(
        resolve_run_title(
            "UX3_TITLES_META",
            false,
            &[],
            None,
            None,
            task_with_space_prefix
        ),
        "Improve review card titles and expose telemetry."
    );

    let long_line = format!("## Problem\n{}", "a".repeat(160));
    let truncated = resolve_run_title("LONG1", false, &[], None, None, &long_line);
    assert_eq!(truncated.chars().count(), 120);

    let task_with_leading_task_h2 = "\
## Task

Implement meaningful review card titles and run telemetry.

## Requirements
- Keep backward compatibility.
";
    assert_eq!(
        resolve_run_title("UX3", false, &[], None, None, task_with_leading_task_h2),
        "Implement meaningful review card titles and run telemetry."
    );

    let task_with_leading_task_h1 = "\
# Task

Add cached git diffstat computation.
";
    assert_eq!(
        resolve_run_title("UX3", false, &[], None, None, task_with_leading_task_h1),
        "Add cached git diffstat computation."
    );

    let task_with_scope_before_task_section = "\
## Scope & Sibling Runs (IMPORTANT)
Do not edit serve.rs.

## Task
Expose model and gate attempts on replay runs.
";
    assert_eq!(
        resolve_run_title(
            "UX3",
            false,
            &[],
            None,
            None,
            task_with_scope_before_task_section
        ),
        "Expose model and gate attempts on replay runs."
    );
}

#[test]
fn title_prefers_substantive_plan_task_and_keeps_explicit_task_quotes() {
    let task = "## Problem\nFallback body line.\n";
    assert_eq!(
        resolve_run_title(
            "T7",
            false,
            &[],
            None,
            Some("Task T7: Cache git diffstat by tip sha"),
            task,
        ),
        "Cache git diffstat by tip sha"
    );

    assert_eq!(
        resolve_run_title("T7", false, &[], None, Some("Task T7"), task),
        "Fallback body line."
    );

    let explicit_task = "# Generic Header\nTask: \"Explicitly quoted task title\"\nMore details.\n";
    assert_eq!(
        resolve_run_title("T8", false, &[], None, None, explicit_task),
        "Explicitly quoted task title"
    );
}

#[test]
fn replay_and_live_runs_expose_meta_and_cache_git_diffstat_without_repeat_subprocesses() {
    let _guard = DIFFSTAT_COUNTER_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-meta");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);

    write_file(&repo.join("src.txt"), "line 1\nline 2\nline 3\n");
    git(&repo, &["add", "src.txt"]);
    git(&repo, &["commit", "-q", "-m", "initial commit"]);
    let base_sha = git(&repo, &["rev-parse", "HEAD"]);

    write_file(
        &repo.join("src.txt"),
        "line 1\nline 2 modified\nline 3\nline 4\nline 5\n",
    );
    git(&repo, &["add", "src.txt"]);
    git(
        &repo,
        &[
            "commit",
            "-q",
            "-m",
            "feat(meta): expose model, gate attempts, and diffstat",
        ],
    );
    let tip_sha = git(&repo, &["rev-parse", "--short", "HEAD"]);

    let t = now();
    let started_at = t - 300;
    let wt = repo.join(".wt");
    let task_path = dir.path().join("tasks/UX3.md");
    write_file(
        &task_path,
        "# UX3 Problem\n\n## Scope & Sibling Runs (IMPORTANT)\nDo not edit serve.rs.\n",
    );
    write_file(
        &wt.join("UX3.start.json"),
        &format!(
            r#"{{"id":"UX3","pid":999999,"started_at":{started_at},"task_file":"{}","base_sha":"{base_sha}","research":false}}"#,
            task_path.display()
        ),
    );
    write_file(
        &wt.join("UX3.log"),
        "[Turn 6] \n✓ Gate passed (attempt 2)\n",
    );
    write_file(
        &wt.join("UX3.report.json"),
        r#"{"outcome":"verified","cost_usd":0.22,"turns":6,"gate_attempts":2,"model_id":"claude-sonnet-4-6","gate_failures":[]}"#,
    );
    write_file(
        &wt.join("UX3.json"),
        &format!(
            r#"{{"outcome":"verified","seconds":95,"commits":[{{"sha":"{tip_sha}","subject":"feat(meta): expose model, gate attempts, and diffstat"}}],"changed_files":["src.txt"]}}"#
        ),
    );
    write_file(
        &wt.join("UX3.checks.json"),
        &format!(r#"{{"ts":{},"flags":[],"fallbacks":[]}}"#, t - 200),
    );

    let before = diffstat_subprocess_count();
    let live1 = live_runs::collect(&repo, t, 7).unwrap();
    let after_first = diffstat_subprocess_count();
    assert_eq!(live1.runs.len(), 1);
    assert!(
        after_first > before,
        "first poll should compute git diffstat once"
    );

    let run = &live1.runs[0];
    assert_eq!(
        run.title,
        "feat(meta): expose model, gate attempts, and diffstat"
    );
    assert_eq!(run.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(run.gate_attempts, Some(2));
    assert_eq!(run.insertions, Some(3));
    assert_eq!(run.deletions, Some(1));

    let json = serde_json::to_value(run).unwrap();
    let obj = json.as_object().unwrap();
    assert_eq!(
        obj.get("model").and_then(|v| v.as_str()),
        Some("claude-sonnet-4-6")
    );
    assert_eq!(obj.get("gate_attempts").and_then(|v| v.as_u64()), Some(2));
    assert_eq!(obj.get("insertions").and_then(|v| v.as_u64()), Some(3));
    assert_eq!(obj.get("deletions").and_then(|v| v.as_u64()), Some(1));

    let live2 = live_runs::collect(&repo, t + 5, 7).unwrap();
    let after_second = diffstat_subprocess_count();
    assert_eq!(
        after_second, after_first,
        "repeated poll with unchanged tip must hit in-memory diffstat cache with zero git calls"
    );
    assert_eq!(live2.runs[0].insertions, Some(3));
    assert_eq!(live2.runs[0].deletions, Some(1));

    let src = Sources {
        roots: vec![repo.clone()],
        runs_dirs: Vec::new(),
        hours: 24,
    };
    let jobs = collect_jobs(&src, t + 10);
    let after_jobs = diffstat_subprocess_count();
    assert_eq!(after_jobs, after_first);
    assert_eq!(jobs.len(), 1);
    assert_eq!(
        jobs[0].title,
        "feat(meta): expose model, gate attempts, and diffstat"
    );
    assert_eq!(jobs[0].insertions, Some(3));
    assert_eq!(jobs[0].deletions, Some(1));
}

#[test]
fn replay_json_reads_recorded_summary_meta_and_omits_absent_optional_fields() {
    let _guard = DIFFSTAT_COUNTER_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let t = now();
    let wt = dir.path().join("repos/repo-a/.wt");

    write_file(
        &wt.join("WITH_META.start.json"),
        &format!(
            r#"{{"id":"WITH_META","pid":999999,"started_at":{}}}"#,
            t - 200
        ),
    );
    write_file(&wt.join("WITH_META.log"), "[Turn 3] \n");
    write_file(
        &wt.join("WITH_META.json"),
        r#"{"outcome":"verified","seconds":45,"model":"gpt-5.4","gate_attempts":3,"insertions":42,"deletions":17,"commits":[{"sha":"deadbeef","subject":"feat: explicit summary diffstat"}]}"#,
    );

    write_file(
        &wt.join("NO_META.start.json"),
        &format!(
            r#"{{"id":"NO_META","pid":999999,"started_at":{}}}"#,
            t - 100
        ),
    );
    write_file(&wt.join("NO_META.log"), "[Turn 1] \n");
    write_file(
        &wt.join("NO_META.json"),
        r#"{"outcome":"verified","seconds":15}"#,
    );

    let before = diffstat_subprocess_count();
    let rep = replay::collect(
        &Sources {
            roots: vec![dir.path().join("repos")],
            runs_dirs: Vec::new(),
            hours: 24,
        },
        t,
        7,
    );
    assert_eq!(
        diffstat_subprocess_count(),
        before,
        "explicit summary insertions/deletions must not spawn git"
    );
    assert_eq!(rep.runs.len(), 2);

    let with_meta = rep.runs.iter().find(|r| r.id == "WITH_META").unwrap();
    assert_eq!(with_meta.title, "feat: explicit summary diffstat");
    assert_eq!(with_meta.model.as_deref(), Some("gpt-5.4"));
    assert_eq!(with_meta.gate_attempts, Some(3));
    assert_eq!(with_meta.insertions, Some(42));
    assert_eq!(with_meta.deletions, Some(17));

    let no_meta = rep.runs.iter().find(|r| r.id == "NO_META").unwrap();
    assert_eq!(no_meta.model, None);
    assert_eq!(no_meta.gate_attempts, None);
    assert_eq!(no_meta.insertions, None);
    assert_eq!(no_meta.deletions, None);
    let no_meta_val = serde_json::to_value(no_meta).unwrap();
    let no_meta_obj = no_meta_val.as_object().unwrap();
    assert!(!no_meta_obj.contains_key("model"));
    assert!(!no_meta_obj.contains_key("gate_attempts"));
    assert!(!no_meta_obj.contains_key("insertions"));
    assert!(!no_meta_obj.contains_key("deletions"));
}

#[test]
fn research_and_running_runs_resolve_titles_through_live_runs_and_replay() {
    let _guard = DIFFSTAT_COUNTER_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-live");
    let wt = repo.join(".wt");
    let t = now();

    let research_task = dir.path().join("tasks/RES1.md");
    write_file(
        &research_task,
        "## Scope & Sibling Runs (IMPORTANT)\nRead only.\n\n## Problem\nAudit worktree cleanup.\n",
    );
    write_file(
        &wt.join("RES1.start.json"),
        &format!(
            r#"{{"id":"RES1","pid":999999,"started_at":{},"task_file":"{}","research":true}}"#,
            t - 400,
            research_task.display()
        ),
    );
    write_file(&wt.join("RES1.log"), "[Turn 4] \n");
    write_file(
        &wt.join("RES1.json"),
        r#"{"outcome":"verified","seconds":120,"model":"gemini-2.5-pro"}"#,
    );
    write_file(
        &wt.join("RES1.report.md"),
        "> **Not verified.** Partial findings.\n\n# Worktree cleanup race conditions\n\nBody.\n",
    );

    let running_task = dir.path().join("tasks/RUN1.md");
    write_file(
        &running_task,
        "## Scope & Sibling Runs (IMPORTANT)\nDo not edit serve.rs.\n\n## Objective\nRUN1: Stream diffstat telemetry on review cards.\n",
    );
    let me = std::process::id();
    write_file(
        &wt.join("RUN1.start.json"),
        &format!(
            r#"{{"id":"RUN1","pid":{me},"started_at":{},"task_file":"{}","research":false}}"#,
            t - 30,
            running_task.display()
        ),
    );
    write_file(
        &wt.join("RUN1.log"),
        "[Turn 2] \n✗ Gate failed (attempt 1)\n● bash\n",
    );

    let live = live_runs::collect(&repo, t, 7).unwrap();
    assert_eq!(live.runs.len(), 1);
    assert_eq!(live.runs[0].id, "RES1");
    assert_eq!(live.runs[0].title, "Worktree cleanup race conditions");
    assert_eq!(live.runs[0].model.as_deref(), Some("gemini-2.5-pro"));

    assert_eq!(live.running.len(), 1);
    assert_eq!(live.running[0].id, "RUN1");
    assert_eq!(
        live.running[0].title,
        "Stream diffstat telemetry on review cards."
    );
    assert_eq!(live.running[0].gate_attempts, Some(1));
    let running_json = serde_json::to_value(&live.running[0]).unwrap();
    assert!(!running_json.as_object().unwrap().contains_key("model"));
    assert_eq!(
        running_json
            .as_object()
            .unwrap()
            .get("gate_attempts")
            .and_then(|v| v.as_u64()),
        Some(1)
    );
}
