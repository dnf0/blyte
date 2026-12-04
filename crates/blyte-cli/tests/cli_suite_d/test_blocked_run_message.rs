use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blyte_cli::requests::{RealPublisher, RequestsState};
use blyte_cli::run_results::report_finished_runs;
use blyte_cli::serve::{generate_token, Surface};
use blyte_cli::session::{EntryBody, PromptRunner, Session};
use serde_json::{json, Value};

struct RecordingRunner {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl RecordingRunner {
    fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                prompts: Arc::clone(&prompts),
            },
            prompts,
        )
    }
}

impl PromptRunner for RecordingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        Ok(())
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_run_files(root: &Path, id: &str, summary: &Value) {
    let start = json!({
        "id": id,
        "request": format!("req-{id}"),
        "base": "main",
        "base_sha": "0000000000000000000000000000000000000000",
        "started_at": now_secs(),
        "research": false,
        "surface": "s00000000000000aa",
    });
    std::fs::write(
        root.join(".wt").join(format!("{id}.start.json")),
        serde_json::to_string_pretty(&start).unwrap() + "\n",
    )
    .unwrap();
    std::fs::write(
        root.join(".wt").join(format!("{id}.json")),
        serde_json::to_string_pretty(summary).unwrap() + "\n",
    )
    .unwrap();
}

fn make_surface(root: PathBuf) -> (Surface, Arc<Mutex<Vec<String>>>) {
    let (runner, prompts) = RecordingRunner::new();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();
    let mcp = Arc::new(blyte_cli::mcp::McpManager::empty_in(&root));
    let surface = Surface {
        surface_id: "s00000000000000aa".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-blocked-run-message-test".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(RequestsState::new()),
        publisher: Arc::new(RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };
    (surface, prompts)
}

fn wait_for_single_prompt(prompts: &Arc<Mutex<Vec<String>>>) -> String {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        let current = prompts.lock().unwrap().clone();
        if !current.is_empty() {
            assert_eq!(current.len(), 1);
            return current.into_iter().next().unwrap();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    panic!("timed out waiting for queued prompt");
}

fn report_and_capture_message(run_id: &str, summary: &Value) -> String {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::create_dir_all(root.join(".wt")).unwrap();
    write_run_files(root, run_id, summary);
    let (surface, prompts) = make_surface(root.to_path_buf());
    report_finished_runs(&surface).unwrap();
    wait_for_single_prompt(&prompts)
}

#[test]
fn blocked_run_with_three_line_final_message_sends_all_four_parts_in_order() {
    let msg = report_and_capture_message(
        "B1",
        &json!({
            "id": "B1",
            "outcome": "blocked",
            "turns": 0,
            "cost_usd": null,
            "seconds": 3,
            "final_message": "setup failed: cargo fetch\nfailed to download crate\nexit status 101",
            "gate_failures": []
        }),
    );

    let expected = [
        "Run B1 did not pass: blocked.",
        "It stopped before any change was made: setup or the check fails on the untouched commit.",
        "setup failed: cargo fetch\nfailed to download crate\nexit status 101",
        "If this is the environment, follow \"A blocked run\" in your process; otherwise tell the user.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
}

#[test]
fn blocked_run_with_30_line_final_message_includes_lines_11_to_30_only() {
    let thirty_lines: Vec<String> = (1..=30).map(|i| format!("line {i}")).collect();
    let msg = report_and_capture_message(
        "B2",
        &json!({
            "id": "B2",
            "outcome": "blocked",
            "turns": 0,
            "cost_usd": null,
            "seconds": 5,
            "final_message": thirty_lines.join("\n"),
            "gate_failures": []
        }),
    );

    let last_twenty: Vec<String> = (11..=30).map(|i| format!("line {i}")).collect();
    let expected = [
        "Run B2 did not pass: blocked.",
        "It stopped before any change was made: setup or the check fails on the untouched commit.",
        &last_twenty.join("\n"),
        "If this is the environment, follow \"A blocked run\" in your process; otherwise tell the user.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
    assert!(!msg.contains("line 10\n"));
    assert!(msg.contains("line 11\n"));
    assert!(msg.contains("line 30\n"));
}

#[test]
fn blocked_run_without_final_message_reports_summary_defect_without_fallback() {
    let msg = report_and_capture_message(
        "R1",
        &json!({
            "id": "R1",
            "outcome": "blocked",
            "turns": 0,
            "cost_usd": null,
            "seconds": 2,
            "error": "error field must not be substituted",
            "gate_failures": ["gate failure must not be substituted"]
        }),
    );

    let expected = [
        "Run R1 did not pass: blocked.",
        "It stopped before any change was made: setup or the check fails on the untouched commit.",
        "(the run's summary has no final_message: read blyte review R1)",
        "If this is the environment, follow \"A blocked run\" in your process; otherwise tell the user.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
    assert!(!msg.contains("error field must not be substituted"));
    assert!(!msg.contains("gate failure must not be substituted"));
}

#[test]
fn blocked_run_with_blank_final_message_reports_summary_defect_without_fallback() {
    let msg = report_and_capture_message(
        "R2",
        &json!({
            "id": "R2",
            "outcome": "blocked",
            "turns": 0,
            "cost_usd": null,
            "seconds": 2,
            "final_message": "   \n\t \n",
            "error": "error field must not be substituted",
            "gate_failures": ["gate failure must not be substituted"]
        }),
    );

    let expected = [
        "Run R2 did not pass: blocked.",
        "It stopped before any change was made: setup or the check fails on the untouched commit.",
        "(the run's summary has no final_message: read blyte review R2)",
        "If this is the environment, follow \"A blocked run\" in your process; otherwise tell the user.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
}

#[test]
fn gate_failed_run_with_gate_failures_keeps_existing_message() {
    let msg = report_and_capture_message(
        "G1",
        &json!({
            "id": "G1",
            "outcome": "gate_failed",
            "turns": 3,
            "cost_usd": 0.15,
            "seconds": 45,
            "final_message": "Tried to fix it.",
            "gate_failures": ["test a failed\ntest b failed"]
        }),
    );

    let expected = [
        "Run G1 did not pass: gate_failed.",
        "test a failed\ntest b failed",
        "Read blyte review G1 and tell the user, or dispatch it again.",
    ]
    .join("\n");
    assert_eq!(msg, expected);
}
