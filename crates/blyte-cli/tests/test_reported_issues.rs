//! End-to-end persistence and review display for unattended `report_issue` friction logs.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn init_repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    git(d.path(), &["config", "user.name", "t"]);
    git(d.path(), &["config", "user.email", "t@t"]);
    std::fs::write(d.path().join("f.txt"), "initial\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-qm", "init", "--no-gpg-sign"]);
    d
}

fn model_server<F>(handler: F) -> u16
where
    F: Fn(usize) -> String + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let counter = Arc::new(AtomicUsize::new(0));
    std::thread::spawn(move || {
        for mut s in listener.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(30)));
            let mut buf = vec![0u8; 65536];
            let mut got = Vec::new();
            loop {
                let n = s.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    break;
                }
                got.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&got);
                if let Some(i) = text.find("\r\n\r\n") {
                    let len = text[..i]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if got.len() >= i + 4 + len {
                        break;
                    }
                }
            }
            let n = counter.fetch_add(1, Ordering::SeqCst) + 1;
            let body = handler(n);
            let _ = write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
        }
    });
    port
}

fn blyte_cmd(repo_dir: &Path, home: &Path, xdg_state: &Path, port: Option<u16>) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    cmd.current_dir(repo_dir)
        .env("HOME", home)
        .env("XDG_CONFIG_HOME", home)
        .env("XDG_STATE_HOME", xdg_state)
        .env("BLYTE_STATE_DIR", home.join("state"))
        .env("BLYTE_GATE_SLOT_DIR", home.join("slots"))
        .env("BLYTE_GATE_SLOTS", "16")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_USAGE_LOG", "off")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_SKIP_AUTH_HEALTH_CHECK", "1")
        .env("BLYTE_MODEL_TIMEOUT_SECS", "45")
        .env("BLYTE_RETRY_DELAY_MS", "10")
        .env_remove(blyte_agent::shell::MODEL_SHELL_ENV)
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_HOST")
        .env_remove("OLLAMA_API_KEY");
    if let Some(port) = port {
        cmd.env("OPENAI_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
            .env("OPENAI_API_KEY", "test")
            .env("BLYTE_MODEL", "openai/gemini-3.8-flash");
    }
    cmd
}

#[test]
fn dispatch_persists_redacted_issues_appends_jsonl_and_review_prints_section() {
    let repo = init_repo();
    let home = tempfile::tempdir().unwrap();
    let xdg_state = tempfile::tempdir().unwrap();
    let task_file = repo.path().join("task.md");
    std::fs::write(&task_file, "Update f.txt and report any friction.\n").unwrap();

    let secret = ["sk-", "ant-", "api03-", "1234567890abcdef1234567890abcdef"].concat();
    let turn1_args = serde_json::json!({
        "category": "gate",
        "summary": format!("flaky gate step leaked {secret}")
    })
    .to_string();
    let turn1 = serde_json::json!({
        "id": "r1",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_issue_1",
                    "type": "function",
                    "function": {
                        "name": "report_issue",
                        "arguments": turn1_args
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
    .to_string();
    let turn2 = serde_json::json!({
        "id": "r2",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": null,
                "tool_calls": [{
                    "id": "call_commit",
                    "type": "function",
                    "function": {
                        "name": "bash",
                        "arguments": "{\"command\":\"echo done >> f.txt && git add f.txt && git commit -m update --no-gpg-sign\"}"
                    }
                }]
            },
            "finish_reason": "tool_calls"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
    .to_string();
    let turn3 = serde_json::json!({
        "id": "r3",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "done"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
    })
    .to_string();

    let port = model_server(move |n| match n {
        1 => turn1.clone(),
        2 => turn2.clone(),
        _ => turn3.clone(),
    });

    let out = blyte_cmd(repo.path(), home.path(), xdg_state.path(), Some(port))
        .args([
            "dispatch",
            "ISS1",
            task_file.to_str().unwrap(),
            "--gate",
            "true",
            "--no-base-check",
            "--sandbox",
            "off",
        ])
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let summary_path = repo.path().join(".wt/ISS1.json");
    let summary_raw = std::fs::read_to_string(&summary_path).unwrap();
    assert!(
        !summary_raw.contains(&secret),
        "raw secret leaked into .wt/ISS1.json: {summary_raw}"
    );
    let summary: serde_json::Value = serde_json::from_str(&summary_raw).unwrap();
    let issues = summary["issues"].as_array().expect("issues array present");
    assert_eq!(issues.len(), 1);
    assert_eq!(issues[0]["category"], "gate");
    assert_eq!(issues[0]["turn"], 1);
    let summary_text = issues[0]["summary"].as_str().unwrap();
    assert!(summary_text.contains("flaky gate step leaked"));
    assert!(summary_text.contains("[redacted"));

    let jsonl_path = xdg_state.path().join("blyte/issues.jsonl");
    let jsonl_raw = std::fs::read_to_string(&jsonl_path).expect("issues.jsonl created");
    assert!(
        !jsonl_raw.contains(&secret),
        "raw secret leaked into issues.jsonl: {jsonl_raw}"
    );
    let lines: Vec<&str> = jsonl_raw.lines().collect();
    assert_eq!(lines.len(), 1, "expected 1 jsonl line, got: {jsonl_raw}");
    let entry: serde_json::Value = serde_json::from_str(lines[0]).unwrap();
    assert!(entry["ts"].as_u64().unwrap() > 1_700_000_000);
    assert_eq!(entry["run_id"], "ISS1");
    assert_eq!(entry["category"], "gate");
    assert_eq!(entry["turn"], 1);
    assert_eq!(entry["summary"], summary_text);
    assert!(entry["repo"].as_str().is_some_and(|r| !r.is_empty()));

    let review_out = blyte_cmd(repo.path(), home.path(), xdg_state.path(), None)
        .args(["review", "ISS1"])
        .output()
        .unwrap();
    assert_eq!(
        review_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    let review_stdout = String::from_utf8_lossy(&review_out.stdout);
    assert!(
        review_stdout.contains("== reported issues\n"),
        "missing reported issues header:\n{review_stdout}"
    );
    let expected_line = format!("[gate] (turn 1) {summary_text}");
    assert!(
        review_stdout.contains(&expected_line),
        "missing issue line `{expected_line}`:\n{review_stdout}"
    );
}

#[test]
fn review_omits_reported_issues_section_for_legacy_summary_without_issues() {
    let repo = init_repo();
    let home = tempfile::tempdir().unwrap();
    let xdg_state = tempfile::tempdir().unwrap();
    git(
        repo.path(),
        &["worktree", "add", "-q", "-b", "wip/LEGACY1", ".wt/LEGACY1"],
    );
    std::fs::write(
        repo.path().join(".wt/LEGACY1.json"),
        serde_json::json!({
            "id": "LEGACY1",
            "outcome": "verified",
            "turns": 2,
            "final_message": "all good"
        })
        .to_string(),
    )
    .unwrap();

    let review_out = blyte_cmd(repo.path(), home.path(), xdg_state.path(), None)
        .args(["review", "LEGACY1"])
        .output()
        .unwrap();
    assert_eq!(
        review_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&review_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&review_out.stdout);
    assert!(
        !stdout.contains("== reported issues"),
        "unexpected reported issues section:\n{stdout}"
    );
    assert!(!xdg_state.path().join("blyte/issues.jsonl").exists());
}

#[test]
fn review_fails_loudly_on_corrupt_summary_json_even_when_report_exists() {
    let repo = init_repo();
    let home = tempfile::tempdir().unwrap();
    let xdg_state = tempfile::tempdir().unwrap();
    git(
        repo.path(),
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "wip/CORRUPT1",
            ".wt/CORRUPT1",
        ],
    );
    std::fs::write(
        repo.path().join(".wt/CORRUPT1.report.json"),
        serde_json::json!({
            "outcome": "verified",
            "turns": 1
        })
        .to_string(),
    )
    .unwrap();
    let summary_path = repo.path().join(".wt/CORRUPT1.json");
    std::fs::write(&summary_path, "{corrupt json").unwrap();

    let review_out = blyte_cmd(repo.path(), home.path(), xdg_state.path(), None)
        .args(["review", "CORRUPT1"])
        .output()
        .unwrap();
    assert_eq!(review_out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&review_out.stderr);
    assert!(
        stderr.contains("CORRUPT1.json"),
        "expected summary filename in stderr: {stderr}"
    );
}

#[test]
fn review_fails_loudly_on_malformed_issues_field_in_summary() {
    let repo = init_repo();
    let home = tempfile::tempdir().unwrap();
    let xdg_state = tempfile::tempdir().unwrap();
    git(
        repo.path(),
        &["worktree", "add", "-q", "-b", "wip/BADISS1", ".wt/BADISS1"],
    );
    std::fs::write(
        repo.path().join(".wt/BADISS1.json"),
        serde_json::json!({
            "id": "BADISS1",
            "outcome": "verified",
            "turns": 1,
            "issues": "not-an-array"
        })
        .to_string(),
    )
    .unwrap();

    let review_out = blyte_cmd(repo.path(), home.path(), xdg_state.path(), None)
        .args(["review", "BADISS1"])
        .output()
        .unwrap();
    assert_eq!(review_out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&review_out.stderr);
    assert!(
        stderr.contains("issues") && stderr.contains("BADISS1.json"),
        "expected issues field and summary filename in stderr: {stderr}"
    );
}
