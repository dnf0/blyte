use std::path::Path;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blyte_cli::clean::{run_process_alive, CleanContext, KeptReason};
use blyte_cli::live_runs;
use blyte_cli::wait::wait_in;

fn dead_pid() -> u32 {
    let mut child = Command::new("true").spawn().unwrap();
    let pid = child.id();
    let status = child.wait().unwrap();
    assert!(status.success());
    pid
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_file(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn git(dir: &Path, args: &[&str]) {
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
}

fn init_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    write_file(&d.path().join("README.md"), "initial\n");
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-qm", "initial", "--no-gpg-sign"]);
    d
}

fn run_blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    let home = dir.join("_home");
    std::fs::create_dir_all(&home).unwrap();
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("OLLAMA_API_KEY")
        .env_remove("BLYTE_ENV_FILE")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap()
}

#[test]
fn run_process_alive_checks_pid_and_dispatch_pid() {
    let live = std::process::id();
    let dead = dead_pid();

    assert_eq!(
        run_process_alive(&serde_json::json!({"pid": dead, "dispatch_pid": live})),
        Ok(true)
    );
    assert_eq!(
        run_process_alive(&serde_json::json!({"pid": dead, "dispatch_pid": dead})),
        Ok(false)
    );
    assert_eq!(
        run_process_alive(&serde_json::json!({"pid": live})),
        Ok(true)
    );
    assert_eq!(
        run_process_alive(&serde_json::json!({"pid": dead})),
        Ok(false)
    );

    let err_neither = run_process_alive(&serde_json::json!({"id": "T1"})).unwrap_err();
    assert_eq!(
        err_neither,
        "start record has neither \"pid\" nor \"dispatch_pid\""
    );

    let err_bad_dispatch =
        run_process_alive(&serde_json::json!({"pid": live, "dispatch_pid": "x"})).unwrap_err();
    assert_eq!(
        err_bad_dispatch,
        "start record field \"dispatch_pid\" is not an integer"
    );

    let err_null_dispatch =
        run_process_alive(&serde_json::json!({"pid": dead, "dispatch_pid": null})).unwrap_err();
    assert_eq!(
        err_null_dispatch,
        "start record field \"dispatch_pid\" is not an integer"
    );

    let err_bad_pid =
        run_process_alive(&serde_json::json!({"pid": "x", "dispatch_pid": live})).unwrap_err();
    assert_eq!(err_bad_pid, "start record field \"pid\" is not an integer");
}

#[test]
fn wait_treats_live_dispatch_pid_as_running_and_both_dead_as_dead() {
    let live = std::process::id();
    let dead = dead_pid();

    let dir = tempfile::tempdir().unwrap();
    let wt = dir.path().join(".wt");
    write_file(
        &wt.join("T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": live,
            "started_at": now_secs(),
        })
        .to_string(),
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = wait_in(
        &wt,
        &["T1".to_string()],
        false,
        Duration::from_millis(80),
        Duration::from_millis(10),
        Duration::ZERO,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 2, "stderr: {}", String::from_utf8_lossy(&err));
    let stdout = String::from_utf8_lossy(&out);
    assert!(
        !stdout.contains("dead"),
        "expected no dead line while dispatch_pid is alive, got: {stdout}"
    );

    write_file(
        &wt.join("T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": dead,
            "started_at": now_secs(),
        })
        .to_string(),
    );

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let code2 = wait_in(
        &wt,
        &["T1".to_string()],
        false,
        Duration::from_secs(2),
        Duration::from_millis(10),
        Duration::ZERO,
        &mut out2,
        &mut err2,
    );
    assert_eq!(code2, 0, "stderr: {}", String::from_utf8_lossy(&err2));
    assert_eq!(String::from_utf8_lossy(&out2), "T1 dead - -\n");
}

#[test]
fn status_reports_running_reviewing_until_summary_exists() {
    let live = std::process::id();
    let dead = dead_pid();
    let repo = init_repo();
    let wt = repo.path().join(".wt");

    write_file(
        &wt.join("T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": live,
            "started_at": now_secs(),
        })
        .to_string(),
    );
    write_file(
        &wt.join("T1.report.json"),
        &serde_json::json!({
            "outcome": "verified",
            "cost_usd": 0.12,
            "final_message": "implemented",
            "duration_seconds": 10.0,
        })
        .to_string(),
    );

    let json_out = run_blyte(repo.path(), &["status", "T1", "--json"]);
    assert_eq!(
        json_out.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&json_out.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&json_out.stdout).unwrap();
    assert_eq!(parsed["state"], "running");
    assert_eq!(parsed["phase"], "reviewing");

    let human_out = run_blyte(repo.path(), &["status", "T1"]);
    assert_eq!(human_out.status.code(), Some(0));
    let human_text = String::from_utf8_lossy(&human_out.stdout);
    assert!(
        human_text.contains("state: running reviewing\n"),
        "expected 'state: running reviewing', got:\n{human_text}"
    );

    write_file(
        &wt.join("T1.json"),
        &serde_json::json!({"outcome": "verified", "turns": 2}).to_string(),
    );

    let finished_out = run_blyte(repo.path(), &["status", "T1", "--json"]);
    assert_eq!(finished_out.status.code(), Some(0));
    let finished: serde_json::Value = serde_json::from_slice(&finished_out.stdout).unwrap();
    assert_eq!(finished["state"], "finished");
    assert!(
        finished.get("phase").is_none(),
        "finished status must not have a phase field: {finished}"
    );
}

#[test]
fn clean_keeps_run_whose_dispatch_pid_is_alive() {
    let live = std::process::id();
    let dead = dead_pid();
    let repo = init_repo();
    let root = repo.path();
    git(root, &["worktree", "add", "-q", "-b", "wip/T1", ".wt/T1"]);

    write_file(
        &root.join(".wt/T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": live,
            "started_at": now_secs(),
        })
        .to_string(),
    );

    assert_eq!(
        CleanContext::new(root).check_removable("T1", 14),
        Err(KeptReason::Running)
    );
}

#[test]
fn live_runs_lists_run_with_dead_pid_and_live_dispatch_pid() {
    let live = std::process::id();
    let dead = dead_pid();
    let repo = init_repo();
    let root = repo.path();
    let now = now_secs();

    let records_dir = root.join(".wt");
    write_file(
        &records_dir.join("T1.task.md"),
        "# Review round\n\nDetails.\n",
    );
    write_file(
        &records_dir.join("T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": live,
            "started_at": now.saturating_sub(30),
        })
        .to_string(),
    );
    write_file(&records_dir.join("T1.log"), "== turn 3\n");

    let collected = live_runs::collect_in_place(root, &records_dir, now, 7).unwrap();
    assert_eq!(collected.running.len(), 1);
    assert_eq!(collected.running[0].id, "T1");
    assert!(collected.skipped.is_empty());
}

#[test]
fn dispatch_refuses_reuse_when_dispatch_pid_is_alive_and_names_live_pid() {
    let live = std::process::id();
    let dead = dead_pid();
    let repo = init_repo();
    let root = repo.path();

    write_file(&root.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    write_file(&root.join("task.md"), "do task\n");
    write_file(
        &root.join(".wt/T1.start.json"),
        &serde_json::json!({
            "id": "T1",
            "pid": dead,
            "dispatch_pid": live,
            "started_at": now_secs(),
        })
        .to_string(),
    );

    let out = run_blyte(root, &["dispatch", "T1", "task.md"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = format!(
        "error: run T1 is still running (pid {live}). Wait for it to finish, or dispatch with a new ID."
    );
    assert!(
        stderr.contains(&expected),
        "expected stderr to contain:\n{expected}\ngot:\n{stderr}"
    );
}
