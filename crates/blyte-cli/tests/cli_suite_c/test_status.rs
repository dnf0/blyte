//! `blyte status` shows what a running dispatch is doing: until a dispatch exited the
//! orchestrator could not tell progress from a loop (2026-09-27).

use std::path::Path;
use std::process::Command;

use blyte_cli::dispatch::parse_log;

fn git(dir: &Path, args: &[&str]) {
    assert!(Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    std::fs::write(d.path().join("f.txt"), "a\n").unwrap();
    git(d.path(), &["add", "."]);
    git(
        d.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "i",
            "--no-gpg-sign",
        ],
    );
    d
}

fn blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join(".xdg-config"))
        .env_remove("BLYTE_CONFIG")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap()
}

#[test]
fn the_log_parser_reads_turns_tools_and_gates() {
    let log = "[Turn 1] \n\x1b[31m● bash cargo test -> exit 101\x1b[0m\n[Turn 2] \n● edit src/lib.rs -> edited src/lib.rs\n✗ Gate failed (attempt 1): boom\n[Turn 3] done\n✓ Gate passed (attempt 2)\n";
    let p = parse_log(log);
    assert_eq!(p.turn, 3);
    assert_eq!(
        p.last_tool.as_deref(),
        Some("edit src/lib.rs -> edited src/lib.rs")
    );
    assert_eq!(p.gate_attempts, 2);
    assert!(p.gate_passed);
    let empty = parse_log("");
    assert_eq!((empty.turn, empty.gate_attempts), (0, 0));
    assert!(empty.last_tool.is_none());
}

#[test]
fn status_of_a_finished_dispatch_reports_its_outcome() {
    let r = repo();
    std::fs::write(r.path().join("task.md"), "x").unwrap();
    blyte(
        r.path(),
        &[
            "dispatch",
            "T1",
            "task.md",
            "--gate",
            "true",
            "--sandbox",
            "off",
        ],
    );
    assert!(r.path().join(".wt/T1.start.json").exists());
    let out = blyte(r.path(), &["status", "T1", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["state"], "finished");
    assert_eq!(v["outcome"], "error"); // no API key in the test environment
    for k in [
        "elapsed_s",
        "turn",
        "last_tool",
        "gate_attempts",
        "gate_passed",
        "cost_usd",
        "final_message",
    ] {
        assert!(v.get(k).is_some(), "{k} missing");
    }
}

#[test]
fn an_unknown_id_is_an_error() {
    let r = repo();
    assert_eq!(blyte(r.path(), &["status", "nope"]).status.code(), Some(2));
}

#[test]
fn corrupt_report_json_exits_nonzero_and_names_file() {
    let r = repo();
    let wt = r.path().join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(
        wt.join("X.start.json"),
        r#"{"id":"X","pid":99999999,"started_at":1700000000}"#,
    )
    .unwrap();
    let report_path = wt.join("X.report.json");
    std::fs::write(&report_path, "not json").unwrap();

    let out = blyte(r.path(), &["status", "X"]);
    assert_ne!(
        out.status.code(),
        Some(0),
        "expected non-zero exit for corrupt report, stdout: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stderr.contains("X.report.json"),
        "expected error naming report file, stderr: {stderr}"
    );
    assert!(
        !stdout.contains("state: dead") && !stdout.contains("state: finished"),
        "corrupt report must not be reported as dead or finished, stdout: {stdout}"
    );
}

#[test]
fn unreadable_report_or_log_exits_nonzero_and_names_file() {
    let r = repo();
    let wt = r.path().join(".wt");
    std::fs::create_dir_all(&wt).unwrap();

    std::fs::write(
        wt.join("RDIR.start.json"),
        r#"{"id":"RDIR","pid":99999999,"started_at":1700000000}"#,
    )
    .unwrap();
    std::fs::create_dir_all(wt.join("RDIR.report.json")).unwrap();
    let out_report = blyte(r.path(), &["status", "RDIR"]);
    assert_ne!(out_report.status.code(), Some(0));
    let stderr_report = String::from_utf8_lossy(&out_report.stderr);
    let stdout_report = String::from_utf8_lossy(&out_report.stdout);
    assert!(
        stderr_report.contains("RDIR.report.json"),
        "stderr: {stderr_report}"
    );
    assert!(
        !stdout_report.contains("state: dead"),
        "stdout: {stdout_report}"
    );

    std::fs::write(
        wt.join("LDIR.start.json"),
        r#"{"id":"LDIR","pid":99999999,"started_at":1700000000}"#,
    )
    .unwrap();
    std::fs::create_dir_all(wt.join("LDIR.log")).unwrap();
    let out_log = blyte(r.path(), &["status", "LDIR"]);
    assert_ne!(out_log.status.code(), Some(0));
    let stderr_log = String::from_utf8_lossy(&out_log.stderr);
    let stdout_log = String::from_utf8_lossy(&out_log.stdout);
    assert!(stderr_log.contains("LDIR.log"), "stderr: {stderr_log}");
    assert!(!stdout_log.contains("state: dead"), "stdout: {stdout_log}");
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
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

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn create_branch_commit(dir: &Path, branch: &str, file: &str, content: &str, msg: &str) -> String {
    let prev = git_stdout(dir, &["rev-parse", "--abbrev-ref", "HEAD"]);
    git_stdout(dir, &["checkout", "-qb", branch]);
    std::fs::write(dir.join(file), content).unwrap();
    git_stdout(dir, &["add", file]);
    git_stdout(dir, &["commit", "-qm", msg, "--no-gpg-sign"]);
    let sha = git_stdout(dir, &["rev-parse", "HEAD"]);
    git_stdout(dir, &["checkout", "-q", &prev]);
    sha
}

#[test]
fn workspace_status_json_in_git_repo_includes_all_sections_and_respects_all_and_days() {
    let r = repo();
    let root = r.path();
    let base_sha = git_stdout(root, &["rev-parse", "HEAD"]);
    let wt = root.join(".wt");
    let combined_dir = wt.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let now = now_secs();

    let live_pid = std::process::id();
    std::fs::write(
        wt.join("RUN1.start.json"),
        serde_json::json!({
            "id": "RUN1",
            "pid": live_pid,
            "started_at": now.saturating_sub(60),
            "request": "req-active",
            "research": false,
            "base_sha": base_sha,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(wt.join("RUN1.task.md"), "Huge task prose for RUN1").unwrap();
    std::fs::write(
        wt.join("RUN1.log"),
        "[Turn 2]\n● edit src/lib.rs -> edited src/lib.rs\n",
    )
    .unwrap();

    let fin1_tip = create_branch_commit(
        root,
        "wip/FIN1",
        "fin1.txt",
        "fin1\n",
        "feat: implement fin1",
    );
    let combined_tip = create_branch_commit(
        root,
        "blyte/req-combined",
        "fin1-combined.txt",
        "fin1\n",
        "feat: implement fin1",
    );
    std::fs::write(
        wt.join("FIN1.start.json"),
        serde_json::json!({
            "id": "FIN1",
            "pid": 99999999,
            "started_at": now.saturating_sub(300),
            "request": "req-combined",
            "research": false,
            "base_sha": base_sha,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(wt.join("FIN1.task.md"), "Very long task prompt").unwrap();
    std::fs::write(
        wt.join("FIN1.report.json"),
        serde_json::json!({
            "outcome": "verified",
            "turns": 5,
            "cost_usd": 0.42,
            "duration_seconds": 30.0,
            "final_message": "Very long final message that should be omitted",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN1.json"),
        serde_json::json!({
            "id": "FIN1",
            "branch": "wip/FIN1",
            "outcome": "verified",
            "seconds": 30,
            "final_message": "Very long final message that should be omitted",
            "commits": [{"sha": fin1_tip, "subject": "feat: implement fin1"}],
            "changed_files": ["fin1.txt", "fin1_test.txt"],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN1.checks.json"),
        serde_json::json!({
            "ts": now.saturating_sub(270),
            "flags": ["added comments"],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN1.verdict.json"),
        serde_json::json!({
            "verdict": "accepted",
            "notes": "looks good",
            "ts": now.saturating_sub(260),
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN1.hold.json"),
        serde_json::json!({
            "note": "wait for QA",
            "ts": now.saturating_sub(250),
        })
        .to_string(),
    )
    .unwrap();

    let fin2_tip = create_branch_commit(
        root,
        "wip/FIN2",
        "fin2.txt",
        "fin2\n",
        "feat: implement fin2",
    );
    let ready_combined_tip = create_branch_commit(
        root,
        "blyte/req-ready",
        "fin2-combined.txt",
        "fin2\n",
        "feat: implement fin2",
    );
    std::fs::write(
        wt.join("FIN2.start.json"),
        serde_json::json!({
            "id": "FIN2",
            "pid": 99999999,
            "started_at": now.saturating_sub(250),
            "request": "req-ready",
            "research": false,
            "base_sha": base_sha,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(wt.join("FIN2.task.md"), "Task for FIN2").unwrap();
    std::fs::write(
        wt.join("FIN2.report.json"),
        serde_json::json!({
            "outcome": "verified",
            "turns": 3,
            "cost_usd": 0.20,
            "duration_seconds": 15.0,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN2.json"),
        serde_json::json!({
            "id": "FIN2",
            "branch": "wip/FIN2",
            "outcome": "verified",
            "seconds": 15,
            "commits": [{"sha": fin2_tip, "subject": "feat: implement fin2"}],
            "changed_files": ["fin2.txt"],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("FIN2.checks.json"),
        serde_json::json!({
            "ts": now.saturating_sub(230),
            "flags": [],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        combined_dir.join("req-ready.json"),
        serde_json::json!({
            "request": "req-ready",
            "state": "combined",
            "branch": "blyte/req-ready",
            "base": base_sha,
            "runs": [{"id": "FIN2", "tip": fin2_tip}],
            "commits": [ready_combined_tip],
            "check": "ran",
        })
        .to_string(),
    )
    .unwrap();

    let old_started = now.saturating_sub(10 * 86_400);
    std::fs::write(
        wt.join("OLD1.start.json"),
        serde_json::json!({
            "id": "OLD1",
            "pid": 99999999,
            "started_at": old_started,
            "research": true,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(wt.join("OLD1.task.md"), "Old research question").unwrap();
    std::fs::write(
        wt.join("OLD1.report.json"),
        serde_json::json!({
            "outcome": "verified",
            "turns": 3,
            "cost_usd": 0.15,
            "duration_seconds": 12.0,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("OLD1.json"),
        serde_json::json!({
            "id": "OLD1",
            "outcome": "verified",
            "seconds": 12,
            "commits": [],
            "changed_files": [],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(wt.join("OLD1.report.md"), "# Huge research report\n").unwrap();

    let ed1_dir = wt.join("ED1");
    std::fs::create_dir_all(&ed1_dir).unwrap();
    std::fs::write(
        wt.join("ED1.edit.json"),
        serde_json::json!({
            "id": "ED1",
            "base": "HEAD",
            "base_sha": base_sha,
            "started_at": now.saturating_sub(120),
        })
        .to_string(),
    )
    .unwrap();

    std::fs::write(
        wt.join("ED_DONE.edit.json"),
        serde_json::json!({
            "id": "ED_DONE",
            "base": "HEAD",
            "base_sha": base_sha,
            "started_at": now.saturating_sub(500),
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("ED_DONE.json"),
        serde_json::json!({
            "id": "ED_DONE",
            "outcome": "verified",
            "seconds": 5,
        })
        .to_string(),
    )
    .unwrap();

    std::fs::write(
        combined_dir.join("req-combined.json"),
        serde_json::json!({
            "request": "req-combined",
            "state": "combined",
            "branch": "blyte/req-combined",
            "base": base_sha,
            "runs": [{"id": "FIN1", "tip": fin1_tip}],
            "commits": [combined_tip],
            "check": "ran",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        combined_dir.join("req-combined.published.json"),
        serde_json::json!({
            "pushed_commit": combined_tip,
            "pull_request_url": "https://example.test/pr/42",
        })
        .to_string(),
    )
    .unwrap();

    std::fs::write(
        combined_dir.join("req-conflict.json"),
        serde_json::json!({
            "request": "req-conflict",
            "state": "conflict",
            "branch": "blyte/req-conflict",
            "base": base_sha,
            "runs": [{"id": "C1", "tip": base_sha}, {"id": "C2", "tip": base_sha}],
            "commits": [],
            "check": "ran",
            "conflicting_run": "C2",
            "conflicting_files": ["src/lib.rs"],
            "output_tail": "huge conflict output tail",
        })
        .to_string(),
    )
    .unwrap();

    std::fs::write(
        combined_dir.join("req-archived.json"),
        serde_json::json!({
            "request": "req-archived",
            "state": "combined",
            "branch": "blyte/req-archived",
            "base": base_sha,
            "runs": [{"id": "A1", "tip": base_sha}],
            "commits": [base_sha],
            "check": "ran",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        combined_dir.join("req-archived.published.json"),
        serde_json::json!({
            "archived_at": now.saturating_sub(100),
        })
        .to_string(),
    )
    .unwrap();

    std::fs::write(
        combined_dir.join("req-landed.json"),
        serde_json::json!({
            "request": "req-landed",
            "state": "combined",
            "branch": "blyte/req-landed",
            "base": base_sha,
            "runs": [{"id": "L1", "tip": base_sha}],
            "commits": [base_sha],
            "check": "ran",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        combined_dir.join("req-landed.published.json"),
        serde_json::json!({
            "landed_head": base_sha,
        })
        .to_string(),
    )
    .unwrap();

    let out = blyte(root, &["status", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["in_git_repo"], true);
    assert!(v["repo"].as_str().is_some_and(|s| !s.is_empty()));

    let running = v["running"].as_array().unwrap();
    assert_eq!(running.len(), 1);
    let r0 = &running[0];
    assert_eq!(r0["id"], "RUN1");
    assert_eq!(r0["request"], "req-active");
    assert_eq!(r0["research"], false);
    assert_eq!(r0["turns"], 2);
    assert_eq!(r0["gate_running"], false);
    assert_eq!(r0["last_tool"], "edit src/lib.rs -> edited src/lib.rs");
    assert!(r0.get("elapsed_s").is_some());
    assert!(r0.get("model").is_some());
    assert!(r0.get("gate_attempts").is_some());
    assert!(r0.get("activity").is_some());
    assert!(r0.get("task").is_none());

    let edits = v["open_edits"].as_array().unwrap();
    assert_eq!(
        edits.len(),
        1,
        "finished edit must not appear in open_edits"
    );
    assert_eq!(edits[0]["id"], "ED1");
    assert_eq!(edits[0]["base"], "HEAD");
    assert_eq!(edits[0]["base_sha"], base_sha);
    assert!(edits[0]["started_at"].as_u64().is_some());
    assert!(edits[0]["path"]
        .as_str()
        .is_some_and(|p| p.ends_with("/.wt/ED1")));

    let requests = v["requests"].as_array().unwrap();
    let req_names: Vec<&str> = requests
        .iter()
        .filter_map(|item| item["request"].as_str())
        .collect();
    assert!(req_names.contains(&"req-active"), "requests: {req_names:?}");
    assert!(
        req_names.contains(&"req-combined"),
        "requests: {req_names:?}"
    );
    assert!(req_names.contains(&"req-ready"), "requests: {req_names:?}");
    assert!(
        req_names.contains(&"req-conflict"),
        "requests: {req_names:?}"
    );
    assert!(!req_names.contains(&"req-archived"));
    assert!(!req_names.contains(&"req-landed"));

    let ready = requests
        .iter()
        .find(|item| item["request"] == "req-ready")
        .unwrap();
    assert_eq!(ready["state"], "combined");
    assert_eq!(ready["branch"], "blyte/req-ready");
    assert_eq!(ready["commit_count"], 1);
    assert_eq!(ready["runs"], serde_json::json!(["FIN2"]));
    assert!(ready.get("suggested_body").is_none());
    assert!(ready.get("output_tail").is_none());

    let combined = requests
        .iter()
        .find(|item| item["request"] == "req-combined")
        .unwrap();
    assert_eq!(combined["state"], "waiting");
    assert_eq!(combined["branch"], "blyte/req-combined");
    assert_eq!(combined["commit_count"], 1);
    assert_eq!(combined["pushed"], true);
    assert_eq!(combined["pull_request_url"], "https://example.test/pr/42");
    assert!(combined.get("suggested_body").is_none());
    assert!(combined.get("output_tail").is_none());

    let conflict = requests
        .iter()
        .find(|item| item["request"] == "req-conflict")
        .unwrap();
    assert_eq!(conflict["state"], "conflict");
    assert_eq!(conflict["conflicting_run"], "C2");
    assert_eq!(
        conflict["conflicting_files"],
        serde_json::json!(["src/lib.rs"])
    );
    assert!(conflict.get("output_tail").is_none());

    let runs = v["runs"].as_array().unwrap();
    let run_ids: Vec<&str> = runs.iter().filter_map(|item| item["id"].as_str()).collect();
    assert_eq!(run_ids, vec!["FIN2", "FIN1"]);
    let fin = runs.iter().find(|item| item["id"] == "FIN1").unwrap();
    assert_eq!(fin["request"], "req-combined");
    assert_eq!(fin["research"], false);
    assert_eq!(fin["outcome"], "verified");
    assert_eq!(fin["verdict"], "accepted");
    assert_eq!(fin["flags"], serde_json::json!(["added comments"]));
    assert_eq!(fin["hold"]["note"], "wait for QA");
    assert_eq!(fin["commit_count"], 1);
    assert_eq!(fin["changed_files_count"], 2);
    assert_eq!(fin["turns"], 5);
    assert_eq!(fin["cost_usd"], 0.42);
    assert!(fin["started_at"].as_u64().is_some());
    assert!(fin["finished_at"].as_u64().is_some());
    assert!(fin.get("task").is_none());
    assert!(fin.get("report").is_none());
    assert!(fin.get("final_message").is_none());

    let out_all = blyte(root, &["status", "--json", "--all"]);
    assert_eq!(
        out_all.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_all.stderr)
    );
    let v_all: serde_json::Value = serde_json::from_slice(&out_all.stdout).unwrap();
    let all_req_names: Vec<&str> = v_all["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["request"].as_str())
        .collect();
    assert!(all_req_names.contains(&"req-archived"));
    assert!(all_req_names.contains(&"req-landed"));
    let all_run_ids: Vec<&str> = v_all["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(all_run_ids.contains(&"FIN1"));
    assert!(all_run_ids.contains(&"OLD1"));

    let out_days = blyte(root, &["status", "--json", "--days", "15"]);
    assert_eq!(out_days.status.code(), Some(0));
    let v_days: serde_json::Value = serde_json::from_slice(&out_days.stdout).unwrap();
    let days_run_ids: Vec<&str> = v_days["runs"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert!(days_run_ids.contains(&"OLD1"));
    let days_req_names: Vec<&str> = v_days["requests"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["request"].as_str())
        .collect();
    assert!(!days_req_names.contains(&"req-archived"));
    assert!(!days_req_names.contains(&"req-landed"));
}

#[test]
fn workspace_status_text_renders_sections_and_handles_empty_workspace() {
    let r = repo();
    let root = r.path();

    let empty = blyte(root, &["status"]);
    assert_eq!(empty.status.code(), Some(0));
    assert_eq!(
        String::from_utf8_lossy(&empty.stdout),
        "no active runs, edits, or requests\n"
    );

    let wt = root.join(".wt");
    let combined_dir = wt.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let base_sha = git_stdout(root, &["rev-parse", "HEAD"]);
    let now = now_secs();

    std::fs::create_dir_all(wt.join("ED1")).unwrap();
    std::fs::write(
        wt.join("ED1.edit.json"),
        serde_json::json!({
            "id": "ED1",
            "base": "HEAD",
            "base_sha": base_sha,
            "started_at": now.saturating_sub(30),
        })
        .to_string(),
    )
    .unwrap();

    let only_edit = blyte(root, &["status"]);
    assert_eq!(only_edit.status.code(), Some(0));
    let only_edit_out = String::from_utf8_lossy(&only_edit.stdout);
    assert!(only_edit_out.contains("Open edits (1):"), "{only_edit_out}");
    assert!(only_edit_out.contains("ED1"), "{only_edit_out}");
    assert!(!only_edit_out.contains("Running"), "{only_edit_out}");
    assert!(!only_edit_out.contains("Requests"), "{only_edit_out}");
    assert!(!only_edit_out.contains("Recent runs"), "{only_edit_out}");

    std::fs::write(
        wt.join("LIVE1.start.json"),
        serde_json::json!({
            "id": "LIVE1",
            "pid": std::process::id(),
            "started_at": now.saturating_sub(20),
            "research": false,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        combined_dir.join("req-c.json"),
        serde_json::json!({
            "request": "req-c",
            "state": "conflict",
            "branch": "blyte/req-c",
            "base": base_sha,
            "runs": [{"id": "A", "tip": base_sha}],
            "commits": [],
            "check": "ran",
            "conflicting_run": "A",
            "conflicting_files": ["f.txt"],
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("DONE1.start.json"),
        serde_json::json!({
            "id": "DONE1",
            "pid": 99999999,
            "started_at": now.saturating_sub(100),
            "research": false,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("DONE1.report.json"),
        serde_json::json!({
            "outcome": "verified",
            "turns": 2,
            "cost_usd": 0.10,
            "duration_seconds": 10.0,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        wt.join("DONE1.json"),
        serde_json::json!({
            "id": "DONE1",
            "outcome": "verified",
            "seconds": 10,
            "commits": [],
            "changed_files": ["f.txt"],
        })
        .to_string(),
    )
    .unwrap();

    let full = blyte(root, &["status"]);
    assert_eq!(full.status.code(), Some(0));
    let text = String::from_utf8_lossy(&full.stdout);
    assert!(text.contains("Running (1):"), "{text}");
    assert!(text.contains("LIVE1"), "{text}");
    assert!(text.contains("Open edits (1):"), "{text}");
    assert!(text.contains("ED1"), "{text}");
    assert!(text.contains("Requests (1):"), "{text}");
    assert!(text.contains("req-c [conflict]"), "{text}");
    assert!(text.contains("Recent runs (1):"), "{text}");
    assert!(text.contains("DONE1"), "{text}");
}

#[test]
fn workspace_status_json_in_non_git_folder_reports_in_place_runs_without_mutating_state() {
    let dir = tempfile::tempdir().unwrap();
    let state_dir = tempfile::tempdir().unwrap();

    let empty_out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["status", "--json"])
        .current_dir(dir.path())
        .env("BLYTE_STATE_DIR", state_dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join(".xdg-config"))
        .env_remove("BLYTE_CONFIG")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert_eq!(
        empty_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&empty_out.stderr)
    );
    let empty_v: serde_json::Value = serde_json::from_slice(&empty_out.stdout).unwrap();
    assert_eq!(empty_v["in_git_repo"], false);
    assert_eq!(empty_v["running"], serde_json::json!([]));
    assert_eq!(empty_v["open_edits"], serde_json::json!([]));
    assert_eq!(empty_v["requests"], serde_json::json!([]));
    assert_eq!(empty_v["runs"], serde_json::json!([]));
    assert!(
        !state_dir.path().join("folders").exists(),
        "read-only status must not create folder store"
    );

    let records_dir = blyte_cli::surface_dir::run_store(state_dir.path(), dir.path()).unwrap();
    let now = now_secs();

    std::fs::write(records_dir.join("IP1.task.md"), "in-place active task").unwrap();
    std::fs::write(
        records_dir.join("IP1.start.json"),
        serde_json::json!({
            "id": "IP1",
            "pid": std::process::id(),
            "started_at": now.saturating_sub(30),
            "research": false,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        records_dir.join("IP1.log"),
        "[Turn 1]\n● write note.txt -> wrote note.txt\n",
    )
    .unwrap();

    std::fs::write(records_dir.join("IP2.task.md"), "in-place finished task").unwrap();
    std::fs::write(
        records_dir.join("IP2.log"),
        "[Turn 1]\n● write note.txt -> wrote note.txt\n",
    )
    .unwrap();
    std::fs::write(
        records_dir.join("IP2.start.json"),
        serde_json::json!({
            "id": "IP2",
            "pid": 99999999,
            "started_at": now.saturating_sub(200),
            "research": false,
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(
        records_dir.join("IP2.json"),
        serde_json::json!({
            "id": "IP2",
            "outcome": "finished",
            "seconds": 15,
            "turns": 3,
            "cost_usd": 0.08,
            "changed_files": ["note.txt"],
            "final_message": "done",
        })
        .to_string(),
    )
    .unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["status", "--json"])
        .current_dir(dir.path())
        .env("BLYTE_STATE_DIR", state_dir.path())
        .env("XDG_CONFIG_HOME", dir.path().join(".xdg-config"))
        .env_remove("BLYTE_CONFIG")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["in_git_repo"], false);
    assert_eq!(v["open_edits"], serde_json::json!([]));
    assert_eq!(v["requests"], serde_json::json!([]));

    let running = v["running"].as_array().unwrap();
    assert_eq!(running.len(), 1);
    assert_eq!(running[0]["id"], "IP1");
    assert_eq!(running[0]["turns"], 1);
    assert_eq!(running[0]["last_tool"], "write note.txt -> wrote note.txt");

    let runs = v["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "IP2");
    assert_eq!(runs[0]["outcome"], "finished");
    assert_eq!(runs[0]["changed_files_count"], 1);
    assert_eq!(runs[0]["turns"], 3);
    assert!(runs[0].get("task").is_none());
    assert!(runs[0].get("final_message").is_none());
}

#[test]
fn workspace_status_ignores_stale_open_edit_with_missing_worktree() {
    let r = repo();
    let root = r.path();
    let wt = root.join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    let base_sha = git_stdout(root, &["rev-parse", "HEAD"]);
    let now = now_secs();

    std::fs::write(
        wt.join("ED_MISSING.edit.json"),
        serde_json::json!({
            "id": "ED_MISSING",
            "base": "HEAD",
            "base_sha": base_sha,
            "started_at": now.saturating_sub(30),
        })
        .to_string(),
    )
    .unwrap();

    let out_only_stale = blyte(root, &["status", "--json"]);
    assert_eq!(
        out_only_stale.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out_only_stale.stderr)
    );
    let v_only_stale: serde_json::Value = serde_json::from_slice(&out_only_stale.stdout).unwrap();
    assert_eq!(v_only_stale["open_edits"], serde_json::json!([]));

    let text_only_stale = blyte(root, &["status"]);
    assert_eq!(
        text_only_stale.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&text_only_stale.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&text_only_stale.stdout),
        "no active runs, edits, or requests\n"
    );

    std::fs::create_dir_all(wt.join("ED_LIVE")).unwrap();
    std::fs::write(
        wt.join("ED_LIVE.edit.json"),
        serde_json::json!({
            "id": "ED_LIVE",
            "base": "HEAD",
            "base_sha": base_sha,
            "started_at": now.saturating_sub(10),
        })
        .to_string(),
    )
    .unwrap();

    let out = blyte(root, &["status", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let edits = v["open_edits"].as_array().unwrap();
    assert_eq!(edits.len(), 1, "open_edits: {edits:?}");
    assert_eq!(edits[0]["id"], "ED_LIVE");
}

#[test]
fn workspace_status_surfaces_standalone_combine_merge_check_error() {
    let r = repo();
    let root = r.path();
    let wt = root.join(".wt");
    let combined_dir = wt.join("combined");
    std::fs::create_dir_all(&combined_dir).unwrap();
    let base_sha = git_stdout(root, &["rev-parse", "HEAD"]);
    let run_tip = create_branch_commit(
        root,
        "wip/BADRUN",
        "badrun.txt",
        "badrun\n",
        "feat: unmerged commit",
    );
    let combined_tip = create_branch_commit(
        root,
        "blyte/req-broken-merge",
        "badrun-combined.txt",
        "badrun\n",
        "feat: unmerged combined commit",
    );

    std::fs::write(wt.join("BADRUN.start.json"), "{ not valid json").unwrap();
    std::fs::write(
        combined_dir.join("req-broken-merge.json"),
        serde_json::json!({
            "request": "req-broken-merge",
            "state": "combined",
            "branch": "blyte/req-broken-merge",
            "base": base_sha,
            "runs": [{"id": "BADRUN", "tip": run_tip}],
            "commits": [combined_tip],
            "check": "ran",
        })
        .to_string(),
    )
    .unwrap();

    let out = blyte(root, &["status", "--json"]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let requests = v["requests"].as_array().unwrap();
    let broken = requests
        .iter()
        .find(|item| item["request"] == "req-broken-merge")
        .expect("standalone request should be present");
    assert_eq!(broken["state"], "error");
    let err = broken["error"]
        .as_str()
        .expect("error message should be populated");
    assert!(
        err.contains("BADRUN.start.json"),
        "error should name unreadable/corrupt start record: {err}"
    );
}
