use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use blyte_agent::approval::{Approval, Approver, LandDetails, NoApprover};
use blyte_agent::fs::LocalFs;
use blyte_agent::shell::{Output, Shell};
use blyte_agent::tools::{execute, set_blyte_started_by, set_land_tool, specs, LandTool};
use serde_json::json;

static LAND_LOCK: Mutex<()> = Mutex::new(());

struct LandSeamGuard {
    _lock: MutexGuard<'static, ()>,
}

impl LandSeamGuard {
    fn acquire(tool: Option<Arc<dyn LandTool>>) -> Self {
        let lock = LAND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_blyte_started_by(None);
        set_land_tool(tool);
        Self { _lock: lock }
    }
}

impl Drop for LandSeamGuard {
    fn drop(&mut self) {
        set_land_tool(None);
        set_blyte_started_by(None);
    }
}

struct UnusedShell;

impl Shell for UnusedShell {
    fn exec(&self, _: &str, _: &Path, _: Duration) -> Result<Output, String> {
        panic!("shell must not be called by land");
    }

    fn describe(&self) -> String {
        String::new()
    }
}

struct RecordingLandTool {
    calls: Mutex<Vec<String>>,
    response: Mutex<Result<String, String>>,
}

impl RecordingLandTool {
    fn returning(response: Result<String, String>) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            response: Mutex::new(response),
        }
    }

    fn set_response(&self, response: Result<String, String>) {
        *self.response.lock().unwrap() = response;
    }

    fn recorded(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl LandTool for RecordingLandTool {
    fn land(&self, request: &str) -> Result<String, String> {
        self.calls.lock().unwrap().push(request.to_string());
        self.response.lock().unwrap().clone()
    }
}

fn git_tempdir() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let status = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(status.success(), "git init failed");
    dir
}

#[test]
fn land_is_not_listed_without_seam_and_listed_with_request_only_with_seam() {
    {
        let _g = LandSeamGuard::acquire(None);
        let all = specs();
        assert!(!all.iter().any(|t| t.name == "land"));
    }

    {
        let tool = Arc::new(RecordingLandTool::returning(Ok("merged".to_string())));
        let _g = LandSeamGuard::acquire(Some(tool));
        let all = specs();
        let land = all
            .iter()
            .find(|t| t.name == "land")
            .expect("land must be listed when seam is registered");
        assert_eq!(
            land.description,
            "Start landing the pull request of a request you published into the default branch in the background. Validates the pull request, then runs the repository's landing check and asks the user in the background; returns immediately and notifies you when it merges or fails. Do not wait for it or claim the pull request is merged until notified."
        );
        let props = land.parameters["properties"].as_object().unwrap();
        let keys: Vec<&str> = props.keys().map(String::as_str).collect();
        assert_eq!(keys, vec!["request"]);
        assert_eq!(props["request"]["type"], json!("string"));
        assert_eq!(land.parameters["required"], json!(["request"]));
        for spec in &all {
            assert!(
                !spec.parameters.to_string().contains("additionalProperties"),
                "{} must not declare additionalProperties",
                spec.name
            );
        }
    }
}

#[test]
fn land_refuses_without_tool() {
    let dir = git_tempdir();
    let _g = LandSeamGuard::acquire(None);
    let out = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "req-1"}),
    );
    assert!(out.is_error);
    assert_eq!(out.content, "the land tool is not available here");
}

#[test]
fn land_refuses_without_a_git_repository() {
    let dir = tempfile::tempdir().unwrap();
    let tool = Arc::new(RecordingLandTool::returning(Ok("merged".to_string())));
    let _g = LandSeamGuard::acquire(Some(tool.clone()));
    let out = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "req-1"}),
    );
    assert!(out.is_error);
    assert!(
        out.content.contains("this folder is not a git repository"),
        "{}",
        out.content
    );
    assert!(tool.recorded().is_empty());
}

#[test]
fn land_refuses_peer_turn() {
    let dir = git_tempdir();
    let tool = Arc::new(RecordingLandTool::returning(Ok("merged".to_string())));
    let _g = LandSeamGuard::acquire(Some(tool.clone()));

    set_blyte_started_by(Some("other-surface".to_string()));
    let peer = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "req-1"}),
    );
    assert!(peer.is_error);
    assert_eq!(
        peer.content,
        "cannot land during a turn started by another surface (other-surface)"
    );
    assert!(tool.recorded().is_empty());
}

#[test]
fn land_refuses_bad_arguments() {
    let dir = git_tempdir();
    let tool = Arc::new(RecordingLandTool::returning(Ok("merged".to_string())));
    let _g = LandSeamGuard::acquire(Some(tool.clone()));

    let non_object = execute(dir.path(), &UnusedShell, &LocalFs, "land", &json!("req-1"));
    assert!(non_object.is_error);
    assert_eq!(non_object.content, "land arguments must be an object");

    let extra_field = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "req-1", "title": "extra"}),
    );
    assert!(extra_field.is_error);
    assert_eq!(extra_field.content, "land does not accept field title");

    let missing_request = execute(dir.path(), &UnusedShell, &LocalFs, "land", &json!({}));
    assert!(missing_request.is_error);
    assert_eq!(missing_request.content, "land needs a non-empty request");

    let numeric_request = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": 42}),
    );
    assert!(numeric_request.is_error);
    assert_eq!(numeric_request.content, "land needs a non-empty request");

    let blank_request = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "   \t\n "}),
    );
    assert!(blank_request.is_error);
    assert_eq!(blank_request.content, "land needs a non-empty request");

    assert!(tool.recorded().is_empty());
}

#[test]
fn land_passes_request_and_returns_tool_result() {
    let dir = git_tempdir();
    let tool = Arc::new(RecordingLandTool::returning(Ok("merged".to_string())));
    let _g = LandSeamGuard::acquire(Some(tool.clone()));

    let ok = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": " req-1 "}),
    );
    assert!(!ok.is_error, "{}", ok.content);
    assert_eq!(ok.content, "merged");

    tool.set_response(Err("the user declined".to_string()));
    let err = execute(
        dir.path(),
        &UnusedShell,
        &LocalFs,
        "land",
        &json!({"request": "req-2"}),
    );
    assert!(err.is_error);
    assert_eq!(err.content, "the user declined");

    assert_eq!(tool.recorded(), vec![" req-1 ", "req-2"]);
}

#[test]
fn no_approver_returns_unavailable_for_ask_land() {
    let details = LandDetails {
        request: "req-1".to_string(),
        pull_request_url: "https://example.test/org/repo/pull/7".to_string(),
        number: 7,
        title: "Add feature".to_string(),
        branch: "blyte/req-1".to_string(),
        base: "main".to_string(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
        check_command: "cargo test".to_string(),
    };
    assert_eq!(NoApprover.ask_land(&details), Approval::Unavailable);
}

#[test]
fn land_details_round_trip_and_reject_unknown_fields() {
    let details = LandDetails {
        request: "req-1".to_string(),
        pull_request_url: "https://example.test/org/repo/pull/7".to_string(),
        number: 7,
        title: "Add feature".to_string(),
        branch: "blyte/req-1".to_string(),
        base: "main".to_string(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
        check_command: "cargo test".to_string(),
    };
    let serialized = serde_json::to_string(&details).unwrap();
    let round_tripped: LandDetails = serde_json::from_str(&serialized).unwrap();
    assert_eq!(round_tripped, details);

    let mut value = serde_json::to_value(&details).unwrap();
    value
        .as_object_mut()
        .unwrap()
        .insert("extra".to_string(), json!("nope"));
    assert!(serde_json::from_value::<LandDetails>(value).is_err());
}
