//! Integration tests for the `blyte issues` CLI subcommand.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn blyte_issues(cwd: &Path, home: &Path, xdg_state: Option<&Path>, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    cmd.arg("issues")
        .args(args)
        .current_dir(cwd)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_USAGE_LOG", "off")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove(blyte_agent::shell::MODEL_SHELL_ENV);
    match xdg_state {
        Some(dir) => {
            cmd.env("XDG_STATE_HOME", dir);
        }
        None => {
            cmd.env_remove("XDG_STATE_HOME");
        }
    }
    cmd.output().unwrap()
}

fn write_issues_file(xdg_state: &Path, lines: &[String]) -> PathBuf {
    let path = xdg_state.join("blyte").join("issues.jsonl");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut content = lines.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    std::fs::write(&path, content).unwrap();
    path
}

fn issue_line(
    ts: u64,
    repo: &str,
    run_id: &str,
    category: &str,
    summary: &str,
    turn: usize,
) -> String {
    serde_json::json!({
        "ts": ts,
        "repo": repo,
        "run_id": run_id,
        "category": category,
        "summary": summary,
        "turn": turn,
    })
    .to_string()
}

#[test]
fn missing_and_empty_issues_log_exit_zero_in_human_and_json_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();

    let out = blyte_issues(tmp.path(), &home, Some(&xdg), &[]);
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out.stdout).unwrap().trim(),
        "No reported issues."
    );
    assert!(out.stderr.is_empty());

    let out_json = blyte_issues(tmp.path(), &home, Some(&xdg), &["--json"]);
    assert_eq!(out_json.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out_json.stdout).unwrap();
    assert_eq!(v["total"], 0);
    assert_eq!(v["by_category"]["task"], 0);
    assert_eq!(v["by_category"]["environment"], 0);
    assert_eq!(v["by_category"]["tool"], 0);
    assert_eq!(v["by_category"]["gate"], 0);
    assert_eq!(v["issues"], serde_json::json!([]));

    write_issues_file(&xdg, &[String::new(), "   ".to_string()]);
    let out_empty = blyte_issues(tmp.path(), &home, Some(&xdg), &[]);
    assert_eq!(out_empty.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out_empty.stdout).unwrap().trim(),
        "No reported issues."
    );
    assert!(out_empty.stderr.is_empty());
}

#[test]
fn falls_back_to_home_local_state_when_xdg_state_home_unset() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let fallback_path = home.join(".local/state/blyte/issues.jsonl");
    std::fs::create_dir_all(fallback_path.parent().unwrap()).unwrap();
    std::fs::write(
        &fallback_path,
        format!(
            "{}\n",
            issue_line(
                1_700_000_001,
                "/work/demo",
                "RUN1",
                "tool",
                "grep timed out",
                2
            )
        ),
    )
    .unwrap();

    let out = blyte_issues(tmp.path(), &home, None, &[]);
    assert_eq!(out.status.code(), Some(0));
    let stdout = String::from_utf8(out.stdout).unwrap();
    assert!(stdout.contains("task: 0 · environment: 0 · tool: 1 · gate: 0"));
    assert!(stdout.contains("[tool] demo RUN1 (turn 2): grep timed out"));
}

#[test]
fn filters_by_category_repo_since_and_limit_and_emits_json() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    let repo_alpha = tmp.path().join("alpha-repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();
    std::fs::create_dir_all(&repo_alpha).unwrap();
    let repo_alpha_canon = std::fs::canonicalize(&repo_alpha).unwrap();
    let repo_alpha_str = repo_alpha_canon.to_string_lossy().into_owned();

    write_issues_file(
        &xdg,
        &[
            issue_line(1_000, &repo_alpha_str, "A1", "task", "unclear task spec", 1),
            issue_line(
                2_000,
                "/virtual/beta-repo",
                "B1",
                "environment",
                "missing python3",
                2,
            ),
            issue_line(
                3_000,
                &repo_alpha_str,
                "A2",
                "gate",
                "flaky integration test",
                5,
            ),
            issue_line(
                4_000,
                "/virtual/beta-repo",
                "B2",
                "gate",
                "slow clippy step",
                3,
            ),
            issue_line(
                5_000,
                &repo_alpha_str,
                "A3",
                "tool",
                "read tool truncated output",
                4,
            ),
        ],
    );

    let out_all = blyte_issues(tmp.path(), &home, Some(&xdg), &[]);
    assert_eq!(out_all.status.code(), Some(0));
    let stdout = String::from_utf8(out_all.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines[0], "task: 1 · environment: 1 · tool: 1 · gate: 2");
    assert_eq!(
        lines[1],
        "[tool] alpha-repo A3 (turn 4): read tool truncated output"
    );
    assert_eq!(lines[2], "[gate] beta-repo B2 (turn 3): slow clippy step");
    assert_eq!(
        lines[3],
        "[gate] alpha-repo A2 (turn 5): flaky integration test"
    );
    assert_eq!(
        lines[4],
        "[environment] beta-repo B1 (turn 2): missing python3"
    );
    assert_eq!(lines[5], "[task] alpha-repo A1 (turn 1): unclear task spec");

    let out_cat = blyte_issues(
        tmp.path(),
        &home,
        Some(&xdg),
        &["--category", "gate", "--json"],
    );
    assert_eq!(out_cat.status.code(), Some(0));
    let v_cat: serde_json::Value = serde_json::from_slice(&out_cat.stdout).unwrap();
    assert_eq!(v_cat["total"], 2);
    assert_eq!(v_cat["by_category"]["gate"], 2);
    assert_eq!(v_cat["by_category"]["task"], 0);
    let ids: Vec<&str> = v_cat["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["B2", "A2"]);

    let out_repo_canon = blyte_issues(
        tmp.path(),
        &home,
        Some(&xdg),
        &["--repo", repo_alpha.to_str().unwrap(), "--json"],
    );
    assert_eq!(out_repo_canon.status.code(), Some(0));
    let v_repo_canon: serde_json::Value = serde_json::from_slice(&out_repo_canon.stdout).unwrap();
    assert_eq!(v_repo_canon["total"], 3);
    let alpha_ids: Vec<&str> = v_repo_canon["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(alpha_ids, vec!["A3", "A2", "A1"]);

    let out_repo_exact = blyte_issues(
        tmp.path(),
        &home,
        Some(&xdg),
        &["--repo", "/virtual/beta-repo", "--json"],
    );
    assert_eq!(out_repo_exact.status.code(), Some(0));
    let v_repo_exact: serde_json::Value = serde_json::from_slice(&out_repo_exact.stdout).unwrap();
    assert_eq!(v_repo_exact["total"], 2);
    let beta_ids: Vec<&str> = v_repo_exact["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(beta_ids, vec!["B2", "B1"]);

    let out_since = blyte_issues(
        tmp.path(),
        &home,
        Some(&xdg),
        &["--since", "3000", "--json"],
    );
    assert_eq!(out_since.status.code(), Some(0));
    let v_since: serde_json::Value = serde_json::from_slice(&out_since.stdout).unwrap();
    assert_eq!(v_since["total"], 3);
    let since_ids: Vec<&str> = v_since["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(since_ids, vec!["A3", "B2", "A2"]);

    let out_limit = blyte_issues(tmp.path(), &home, Some(&xdg), &["--limit", "2", "--json"]);
    assert_eq!(out_limit.status.code(), Some(0));
    let v_limit: serde_json::Value = serde_json::from_slice(&out_limit.stdout).unwrap();
    assert_eq!(v_limit["total"], 5);
    assert_eq!(v_limit["by_category"]["gate"], 2);
    let limited_ids: Vec<&str> = v_limit["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["run_id"].as_str().unwrap())
        .collect();
    assert_eq!(limited_ids, vec!["A3", "B2"]);

    let out_limit_human = blyte_issues(tmp.path(), &home, Some(&xdg), &["--limit", "2"]);
    assert_eq!(out_limit_human.status.code(), Some(0));
    let limit_stdout = String::from_utf8(out_limit_human.stdout).unwrap();
    assert!(limit_stdout.contains("(showing 2 of 5 issues)"));
}

#[test]
fn tolerates_blank_lines_and_reports_skipped_malformed_lines_to_stderr() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();

    write_issues_file(
        &xdg,
        &[
            String::new(),
            issue_line(1_500, "/repos/svc", "OK1", "task", "valid first entry", 1),
            "{\"ts\": 1600, \"repo\": \"/repos/svc\", \"run_id\": \"TRUNC".to_string(),
            "   ".to_string(),
            "not json at all".to_string(),
            issue_line(2_500, "/repos/svc", "OK2", "gate", "valid second entry", 3),
        ],
    );

    let out = blyte_issues(tmp.path(), &home, Some(&xdg), &["--json"]);
    assert_eq!(out.status.code(), Some(0));
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["total"], 2);
    assert_eq!(v["issues"][0]["run_id"], "OK2");
    assert_eq!(v["issues"][1]["run_id"], "OK1");

    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(
        stderr.contains("2 malformed lines"),
        "expected skipped line count in stderr, got: {stderr}"
    );
}

#[test]
fn clear_removes_log_and_succeeds_when_missing() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();

    let out_missing = blyte_issues(tmp.path(), &home, Some(&xdg), &["--clear"]);
    assert_eq!(out_missing.status.code(), Some(0));
    let missing_stdout = String::from_utf8(out_missing.stdout).unwrap();
    assert!(!missing_stdout.trim().is_empty());

    let log_path = write_issues_file(
        &xdg,
        &[issue_line(
            1_000,
            "/repos/app",
            "R1",
            "tool",
            "tool hiccup",
            2,
        )],
    );
    assert!(log_path.exists());

    let out_clear = blyte_issues(tmp.path(), &home, Some(&xdg), &["--clear"]);
    assert_eq!(out_clear.status.code(), Some(0));
    let clear_stdout = String::from_utf8(out_clear.stdout).unwrap();
    assert!(clear_stdout.contains("Cleared"));
    assert!(!log_path.exists());

    let out_after = blyte_issues(tmp.path(), &home, Some(&xdg), &[]);
    assert_eq!(out_after.status.code(), Some(0));
    assert_eq!(
        String::from_utf8(out_after.stdout).unwrap().trim(),
        "No reported issues."
    );
}

#[test]
fn unknown_category_returns_clear_nonzero_error() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let xdg = tmp.path().join("xdg");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&xdg).unwrap();

    let out = blyte_issues(tmp.path(), &home, Some(&xdg), &["--category", "bogus"]);
    assert_ne!(out.status.code(), Some(0));
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert!(stderr.contains("bogus"), "stderr: {stderr}");
    assert!(
        stderr.contains("task")
            && stderr.contains("environment")
            && stderr.contains("tool")
            && stderr.contains("gate"),
        "expected valid categories in stderr: {stderr}"
    );
}
