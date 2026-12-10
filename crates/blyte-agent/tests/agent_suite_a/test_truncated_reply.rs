use std::collections::VecDeque;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{Budget, Event, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall};
use serde_json::json;

struct StubShell;

impl Shell for StubShell {
    fn exec(&self, command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        let exit_code = if command.lines().any(|l| l.trim() == "true") {
            0
        } else {
            1
        };
        Ok(Output {
            stdout: String::new(),
            stderr: String::new(),
            exit_code,
        })
    }

    fn exec_host(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        self.exec(command, cwd, timeout)
    }

    fn describe(&self) -> String {
        String::new()
    }

    fn available_binaries(
        &self,
        _cwd: &Path,
        _candidates: &[&'static str],
    ) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
}

struct ScriptedProvider {
    replies: Mutex<VecDeque<Response>>,
    requests: Mutex<Vec<Request>>,
}

impl ScriptedProvider {
    fn new(replies: Vec<Response>) -> Self {
        Self {
            replies: Mutex::new(replies.into()),
            requests: Mutex::new(Vec::new()),
        }
    }
}

impl Provider for ScriptedProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.requests.lock().unwrap().push(req.clone());
        Ok(self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("scripted provider ran out of replies"))
    }

    fn model_id(&self) -> String {
        "scripted".into()
    }
}

const TOOL_TRUNCATED_NOTE: &str = "Your last reply hit the output token limit before finishing its tool calls, so those calls were not run. Split large edits or replies into smaller steps.";
const TEXT_TRUNCATED_NOTE: &str =
    "Your last reply hit the output token limit. Continue from where you stopped.";

#[test]
fn max_tokens_reply_skips_tool_call_and_adds_harness_note() {
    let d = tempfile::tempdir().unwrap();
    let target = d.path().join("cutoff.txt");
    let provider = ScriptedProvider::new(vec![
        Response {
            text: "partial text".into(),
            tool_calls: vec![ToolCall {
                id: "call_1".into(),
                name: "write".into(),
                arguments: json!({
                    "path": "cutoff.txt",
                    "content": "half written",
                }),
                signature: None,
            }],
            finish_reason: Some("MAX_TOKENS".into()),
            ..Default::default()
        },
        Response {
            text: "done now".into(),
            finish_reason: Some("STOP".into()),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 5,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("goal", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert!(
        !target.exists(),
        "truncated write tool call must not execute"
    );
    assert_eq!(report.truncated_turns, 1);
    assert_eq!(report.tool_calls, 0);
    assert_eq!(report.final_message.as_deref(), Some("done now"));

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| matches!(m, Message::User(s) if s.starts_with(TOOL_TRUNCATED_NOTE))),
        "expected second request to contain harness note, got {:?}",
        requests[1].messages
    );
    assert!(
        !requests[1]
            .messages
            .iter()
            .any(|m| matches!(m, Message::Assistant(_) | Message::ToolCall { .. })),
        "partial text and tool calls must not be in history: {:?}",
        requests[1].messages
    );
}

#[test]
fn continuation_reply_does_not_run_gate_until_normal_reply() {
    let d = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![
        Response {
            text: "still going...".into(),
            finish_reason: Some("CONTINUATION".into()),
            ..Default::default()
        },
        Response {
            text: "finished".into(),
            finish_reason: Some("STOP".into()),
            ..Default::default()
        },
    ]);

    let events = Mutex::new(Vec::new());
    let on_event = |e: Event<'_>| match e {
        Event::Turn { n, .. } => events.lock().unwrap().push(format!("turn:{n}")),
        Event::GateStart { attempt } => {
            events.lock().unwrap().push(format!("gate_start:{attempt}"))
        }
        Event::Gate { attempt, .. } => events.lock().unwrap().push(format!("gate:{attempt}")),
        _ => {}
    };

    let runner = Runner {
        provider: &provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 5,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("goal", "true");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.truncated_turns, 1);
    assert_eq!(report.gate_attempts, 1);
    assert_eq!(report.gate_turns, vec![2]);
    assert_eq!(report.final_message.as_deref(), Some("finished"));
    assert_eq!(
        *events.lock().unwrap(),
        vec!["turn:1", "turn:2", "gate_start:1", "gate:1"]
    );
}

#[test]
fn normal_stop_behaves_as_before() {
    let d = tempfile::tempdir().unwrap();
    let target = d.path().join("written.txt");
    let provider = ScriptedProvider::new(vec![
        Response {
            text: "writing file".into(),
            tool_calls: vec![ToolCall {
                id: "call_1".into(),
                name: "write".into(),
                arguments: json!({
                    "path": "written.txt",
                    "content": "hello",
                }),
                signature: None,
            }],
            finish_reason: Some("STOP".into()),
            ..Default::default()
        },
        Response {
            text: "all done".into(),
            finish_reason: Some("STOP".into()),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 5,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("goal", "true");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "hello");
    assert_eq!(report.truncated_turns, 0);
    assert_eq!(report.tool_calls, 1);
    assert_eq!(report.gate_attempts, 1);
    assert_eq!(report.final_message.as_deref(), Some("all done"));
}

#[test]
fn other_provider_truncation_reasons_and_normal_stops() {
    for reason in ["max_tokens", "length", "incomplete"] {
        let d = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![
            Response {
                text: "cut off".into(),
                finish_reason: Some(reason.into()),
                ..Default::default()
            },
            Response {
                text: "ok".into(),
                finish_reason: Some("end_turn".into()),
                ..Default::default()
            },
        ]);
        let runner = Runner {
            provider: &provider,
            shell: &StubShell,
            fs: &LocalFs,
            context: &Conversational,
            root: d.path().to_path_buf(),
            budget: Budget {
                max_turns: 5,
                max_gate_attempts: 1,
                max_duration: None,
            },
            rollback: false,
            on_event: None,
            research: false,
            claim_check: false,
            base_check: blyte_agent::run::BaseCheck::None,
        };
        let mut state = State::new("goal", "");
        let (outcome, report) = runner.run(&mut state);
        assert_eq!(outcome, Outcome::Verified, "reason: {reason}");
        assert_eq!(report.truncated_turns, 1, "reason: {reason}");
        assert_eq!(report.final_message.as_deref(), Some("ok"));
    }

    for normal in [
        "STOP",
        "end_turn",
        "stop",
        "tool_use",
        "tool_calls",
        "completed",
    ] {
        let d = tempfile::tempdir().unwrap();
        let provider = ScriptedProvider::new(vec![Response {
            text: "complete".into(),
            finish_reason: Some(normal.into()),
            ..Default::default()
        }]);
        let runner = Runner {
            provider: &provider,
            shell: &StubShell,
            fs: &LocalFs,
            context: &Conversational,
            root: d.path().to_path_buf(),
            budget: Budget {
                max_turns: 5,
                max_gate_attempts: 1,
                max_duration: None,
            },
            rollback: false,
            on_event: None,
            research: false,
            claim_check: false,
            base_check: blyte_agent::run::BaseCheck::None,
        };
        let mut state = State::new("goal", "");
        let (outcome, report) = runner.run(&mut state);
        assert_eq!(outcome, Outcome::Verified, "normal: {normal}");
        assert_eq!(report.truncated_turns, 0, "normal: {normal}");
    }
}

#[test]
fn text_only_truncated_reply_preserves_text_and_nudges_continue() {
    let d = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![
        Response {
            text: "first half of detailed answer".into(),
            finish_reason: Some("MAX_TOKENS".into()),
            ..Default::default()
        },
        Response {
            text: "second half of detailed answer".into(),
            finish_reason: Some("STOP".into()),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 5,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("goal", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.truncated_turns, 1);
    assert_eq!(
        report.final_message.as_deref(),
        Some("second half of detailed answer")
    );

    let requests = provider.requests.lock().unwrap();
    assert_eq!(requests.len(), 2);
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| matches!(m, Message::Assistant(s) if s == "first half of detailed answer")),
        "expected partial assistant text to be preserved in history, got {:?}",
        requests[1].messages
    );
    assert!(
        requests[1]
            .messages
            .iter()
            .any(|m| matches!(m, Message::User(s) if s.starts_with(TEXT_TRUNCATED_NOTE))),
        "expected continue nudge in history, got {:?}",
        requests[1].messages
    );
}

#[test]
fn consecutive_truncations_stop_with_error_and_normal_turn_resets_counter() {
    let d = tempfile::tempdir().unwrap();
    let stuck_replies = (0..6)
        .map(|i| Response {
            text: format!("cut {i}"),
            finish_reason: Some("MAX_TOKENS".into()),
            ..Default::default()
        })
        .collect();
    let stuck_provider = ScriptedProvider::new(stuck_replies);
    let stuck_runner = Runner {
        provider: &stuck_provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 10,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut state = State::new("goal", "");
    let (outcome, report) = stuck_runner.run(&mut state);
    match outcome {
        Outcome::Error(msg) => assert!(msg.contains("consecutive"), "{msg}"),
        other => panic!("expected error after consecutive truncations, got {other:?}"),
    }
    assert_eq!(
        report.truncated_turns,
        blyte_agent::run::MAX_CONSECUTIVE_TRUNCATIONS
    );

    let mut mixed_replies = Vec::new();
    for i in 0..3 {
        mixed_replies.push(Response {
            text: format!("part a {i}"),
            finish_reason: Some("MAX_TOKENS".into()),
            ..Default::default()
        });
    }
    mixed_replies.push(Response {
        text: "reading".into(),
        tool_calls: vec![ToolCall {
            id: "c1".into(),
            name: "write".into(),
            arguments: json!({"path": "ok.txt", "content": "hi"}),
            signature: None,
        }],
        finish_reason: Some("STOP".into()),
        ..Default::default()
    });
    for i in 0..3 {
        mixed_replies.push(Response {
            text: format!("part b {i}"),
            finish_reason: Some("MAX_TOKENS".into()),
            ..Default::default()
        });
    }
    mixed_replies.push(Response {
        text: "all done".into(),
        finish_reason: Some("STOP".into()),
        ..Default::default()
    });
    let mixed_provider = ScriptedProvider::new(mixed_replies);
    let mixed_runner = Runner {
        provider: &mixed_provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 12,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut state2 = State::new("goal", "");
    let (outcome2, report2) = mixed_runner.run(&mut state2);
    assert_eq!(outcome2, Outcome::Verified);
    assert_eq!(report2.truncated_turns, 6);
}
