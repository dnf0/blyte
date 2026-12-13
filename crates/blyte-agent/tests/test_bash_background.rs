use std::sync::{mpsc, Arc, Mutex, MutexGuard};
use std::time::Duration;

use blyte_agent::approval::{Approval, ApprovalConfig, Approver, NoApprover};
use blyte_agent::fs::LocalFs;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools::{
    execute, execute_with_timeout_for_tool_mode, set_approval, specs_for_tool_mode,
    BackgroundBashCompletion, BackgroundBashGuard, CallbackBackgroundBash, ToolMode,
};
use serde_json::json;

static APPROVAL_LOCK: Mutex<()> = Mutex::new(());

struct ApprovalGuard {
    _lock: MutexGuard<'static, ()>,
}

impl ApprovalGuard {
    fn acquire(config: Option<ApprovalConfig>) -> Self {
        let lock = APPROVAL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_approval(config);
        Self { _lock: lock }
    }
}

impl Drop for ApprovalGuard {
    fn drop(&mut self) {
        set_approval(None);
    }
}

struct RecordingApprover {
    verdict: Approval,
    calls: Mutex<Vec<(String, String)>>,
}

impl RecordingApprover {
    fn new(verdict: Approval) -> Arc<Self> {
        Arc::new(Self {
            verdict,
            calls: Mutex::new(Vec::new()),
        })
    }

    fn recorded(&self) -> Vec<(String, String)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Approver for RecordingApprover {
    fn ask(&self, command: &str, reason: &str) -> Approval {
        self.calls
            .lock()
            .unwrap()
            .push((command.into(), reason.into()));
        self.verdict
    }
}

#[test]
fn bash_background_returns_immediately_and_notifies_on_exit() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = tempfile::tempdir().unwrap();
    let gate = dir.path().join("release.gate");
    let (tx, rx) = mpsc::channel::<BackgroundBashCompletion>();

    let handler = Arc::new(
        CallbackBackgroundBash::new(move |done| {
            let _ = tx.send(done);
        })
        .with_output_dir(log_dir.path().to_path_buf()),
    );
    let _bg_guard = BackgroundBashGuard::enter(Some(handler));

    let cmd = format!(
        "echo bg-started; while [ ! -f '{}' ]; do sleep 0.02; done; echo bg-stdout-tail; echo bg-stderr-tail >&2",
        gate.display()
    );
    let out = execute(
        dir.path(),
        &LocalShell::new(),
        &LocalFs,
        "bash",
        &json!({"command": cmd, "background": true}),
    );
    assert!(!out.is_error, "{}", out.content);
    assert!(
        out.content.contains("started background command bg-1"),
        "got: {}",
        out.content
    );
    assert!(out.content.contains("output: "), "got: {}", out.content);
    assert!(
        out.content.contains("You will be notified when it exits."),
        "got: {}",
        out.content
    );

    assert!(
        rx.recv_timeout(Duration::from_millis(80)).is_err(),
        "background command must still be running when bash returns"
    );

    std::fs::write(&gate, "go").unwrap();

    let completion = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("timed out waiting for background bash completion");
    assert_eq!(completion.job_id, "bg-1");
    assert_eq!(completion.exit_code, 0);
    assert!(!completion.unsandboxed);
    assert!(
        completion.output_tail.contains("bg-started"),
        "tail: {}",
        completion.output_tail
    );
    assert!(
        completion.output_tail.contains("bg-stdout-tail"),
        "tail: {}",
        completion.output_tail
    );
    assert!(
        completion.output_tail.contains("bg-stderr-tail"),
        "tail: {}",
        completion.output_tail
    );
    let log_body = std::fs::read_to_string(&completion.output_path).unwrap();
    assert!(log_body.contains("bg-stdout-tail"), "log: {log_body}");
    assert!(log_body.contains("bg-stderr-tail"), "log: {log_body}");

    let fail_out = execute(
        dir.path(),
        &LocalShell::new(),
        &LocalFs,
        "bash",
        &json!({"command": "echo failing-tail >&2; exit 7", "background": true}),
    );
    assert!(!fail_out.is_error, "{}", fail_out.content);
    let failed = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("timed out waiting for failing background bash completion");
    assert_eq!(failed.job_id, "bg-2");
    assert_eq!(failed.exit_code, 7);
    assert!(
        failed.output_tail.contains("failing-tail"),
        "tail: {}",
        failed.output_tail
    );
}

#[test]
fn bash_background_unsandboxed_enforces_approval_before_spawning() {
    let dir = tempfile::tempdir().unwrap();
    let log_dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel::<BackgroundBashCompletion>();

    let handler = Arc::new(
        CallbackBackgroundBash::new(move |done| {
            let _ = tx.send(done);
        })
        .with_output_dir(log_dir.path().to_path_buf()),
    );
    let _bg_guard = BackgroundBashGuard::enter(Some(handler));

    {
        let _g = ApprovalGuard::acquire(None);
        let out = execute(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({
                "command": "echo should-not-run",
                "unsandboxed": true,
                "reason": "test",
                "background": true
            }),
        );
        assert!(out.is_error);
        assert_eq!(
            out.content,
            "this run cannot run commands outside the sandbox"
        );
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
    }

    {
        let approver = RecordingApprover::new(Approval::Approved);
        let _g = ApprovalGuard::acquire(Some(ApprovalConfig {
            approver: approver.clone(),
            rules: vec![],
        }));
        let out = execute(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({
                "command": "echo missing-reason",
                "unsandboxed": true,
                "reason": "   ",
                "background": true
            }),
        );
        assert!(out.is_error);
        assert_eq!(
            out.content,
            "give a one-line reason with an unsandboxed command"
        );
        assert!(approver.recorded().is_empty());
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
    }

    {
        let marker = dir.path().join("denied.marker");
        let approver = RecordingApprover::new(Approval::Denied);
        let _g = ApprovalGuard::acquire(Some(ApprovalConfig {
            approver: approver.clone(),
            rules: vec![],
        }));
        let cmd = format!("touch '{}'", marker.display());
        let out = execute(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({
                "command": cmd,
                "unsandboxed": true,
                "reason": "install tool",
                "background": true
            }),
        );
        assert!(out.is_error);
        assert_eq!(
            out.content,
            "the user refused this command; it was not run. Do not try to run it another way."
        );
        assert_eq!(approver.recorded().len(), 1);
        assert!(!marker.exists(), "denied command must never be spawned");
        assert!(rx.recv_timeout(Duration::from_millis(80)).is_err());
    }

    {
        let approver = RecordingApprover::new(Approval::Approved);
        let _g = ApprovalGuard::acquire(Some(ApprovalConfig {
            approver: approver.clone(),
            rules: vec![],
        }));
        let out = execute(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({
                "command": "echo approved-bg-output",
                "unsandboxed": true,
                "reason": "install binary",
                "background": true
            }),
        );
        assert!(!out.is_error, "{}", out.content);
        assert_eq!(
            approver.recorded(),
            vec![("echo approved-bg-output".into(), "install binary".into())]
        );
        assert!(
            out.content
                .starts_with("started outside the sandbox (approved by the user)\n"),
            "got: {}",
            out.content
        );
        let done = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("timed out waiting for approved background bash");
        assert!(done.unsandboxed);
        assert_eq!(done.exit_code, 0);
        assert!(done.output_tail.contains("approved-bg-output"));
    }

    {
        let approver = RecordingApprover::new(Approval::Denied);
        let _g = ApprovalGuard::acquire(Some(ApprovalConfig {
            approver: approver.clone(),
            rules: vec!["echo allowed-rule".into()],
        }));
        let out = execute(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({
                "command": "echo allowed-rule ok",
                "unsandboxed": true,
                "reason": "preapproved command",
                "background": true
            }),
        );
        assert!(!out.is_error, "{}", out.content);
        assert!(approver.recorded().is_empty());
        assert!(
            out.content.starts_with(
                "started outside the sandbox (allowed by rule \"echo allowed-rule\")\n"
            ),
            "got: {}",
            out.content
        );
        let done = rx
            .recv_timeout(Duration::from_secs(5))
            .expect("timed out waiting for rule-allowed background bash");
        assert!(done.unsandboxed);
        assert_eq!(done.exit_code, 0);
        assert!(done.output_tail.contains("allowed-rule ok"));
    }
}

#[test]
fn bash_background_false_and_default_preserve_synchronous_behavior() {
    let dir = tempfile::tempdir().unwrap();
    let (tx, rx) = mpsc::channel::<BackgroundBashCompletion>();
    let handler = Arc::new(CallbackBackgroundBash::new(move |done| {
        let _ = tx.send(done);
    }));
    let _bg_guard = BackgroundBashGuard::enter(Some(handler));

    let default_out = execute(
        dir.path(),
        &LocalShell::new(),
        &LocalFs,
        "bash",
        &json!({"command": "echo sync-default"}),
    );
    assert!(!default_out.is_error, "{}", default_out.content);
    assert_eq!(default_out.content, "exit 0\nsync-default");

    let explicit_false = execute(
        dir.path(),
        &LocalShell::new(),
        &LocalFs,
        "bash",
        &json!({"command": "echo sync-false", "background": false}),
    );
    assert!(!explicit_false.is_error, "{}", explicit_false.content);
    assert_eq!(explicit_false.content, "exit 0\nsync-false");

    assert!(
        rx.recv_timeout(Duration::from_millis(80)).is_err(),
        "synchronous bash calls must not invoke the background completion callback"
    );
}

#[test]
fn bash_background_is_gated_to_conversation_mode_with_handler() {
    let dir = tempfile::tempdir().unwrap();

    {
        let _bg_guard = BackgroundBashGuard::enter(None);
        let conv_specs = specs_for_tool_mode(ToolMode::Conversation).unwrap();
        let bash_spec = conv_specs.iter().find(|s| s.name == "bash").unwrap();
        let props = bash_spec.parameters["properties"].as_object().unwrap();
        assert!(!props.contains_key("background"));

        let out = execute_with_timeout_for_tool_mode(
            dir.path(),
            &LocalShell::new(),
            &LocalFs,
            "bash",
            &json!({"command": "echo nope", "background": true}),
            Duration::from_secs(5),
            ToolMode::Conversation,
        );
        assert!(out.is_error);
        assert!(
            out.content.contains("notification sink"),
            "got: {}",
            out.content
        );
    }

    {
        let _g = ApprovalGuard::acquire(Some(ApprovalConfig {
            approver: Arc::new(NoApprover),
            rules: vec![],
        }));
        let handler = Arc::new(CallbackBackgroundBash::new(|_| {}));
        let _bg_guard = BackgroundBashGuard::enter(Some(handler));

        let conv_specs = specs_for_tool_mode(ToolMode::Conversation).unwrap();
        let conv_bash = conv_specs.iter().find(|s| s.name == "bash").unwrap();
        let conv_props = conv_bash.parameters["properties"].as_object().unwrap();
        assert_eq!(conv_props["background"]["type"], "boolean");
        assert_eq!(conv_props["unsandboxed"]["type"], "boolean");
        assert!(
            conv_bash.description.contains("background: true"),
            "desc: {}",
            conv_bash.description
        );

        for mode in [ToolMode::Implementer, ToolMode::Research] {
            let specs = specs_for_tool_mode(mode).unwrap();
            let bash = specs.iter().find(|s| s.name == "bash").unwrap();
            let props = bash.parameters["properties"].as_object().unwrap();
            assert!(
                !props.contains_key("background"),
                "background must not be exposed in {mode:?}"
            );
            let out = execute_with_timeout_for_tool_mode(
                dir.path(),
                &LocalShell::new(),
                &LocalFs,
                "bash",
                &json!({"command": "echo nope", "background": true}),
                Duration::from_secs(5),
                mode,
            );
            assert!(out.is_error);
            assert!(
                out.content.contains("interactive surfaces"),
                "mode={mode:?}, got: {}",
                out.content
            );
        }
    }
}
