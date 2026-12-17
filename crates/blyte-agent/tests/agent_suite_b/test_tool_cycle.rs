use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::Duration;

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{BaseCheck, Budget, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall};
use serde_json::json;

struct StaticCommandShell;

impl Shell for StaticCommandShell {
    fn exec(&self, command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        let trimmed = command.trim();
        if trimmed == "git status --short" {
            return Ok(Output {
                stdout: " M crates/blyte-agent/src/run.rs\n".into(),
                stderr: String::new(),
                exit_code: 0,
            });
        }
        if trimmed == "git log -n 1 --oneline" {
            return Ok(Output {
                stdout: "d46a008 initial commit\n".into(),
                stderr: String::new(),
                exit_code: 0,
            });
        }
        if trimmed == "cargo test" {
            return Ok(Output {
                stdout: "test result: FAILED. 1 failed\n".into(),
                stderr: String::new(),
                exit_code: 1,
            });
        }
        Ok(Output {
            stdout: format!("ran: {trimmed}\n"),
            stderr: String::new(),
            exit_code: 0,
        })
    }

    fn describe(&self) -> String {
        "static".into()
    }
}

struct ChangingOutputShell {
    counter: AtomicUsize,
}

impl Shell for ChangingOutputShell {
    fn exec(&self, command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        let n = self.counter.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Output {
            stdout: format!("{}: tick {n}\n", command.trim()),
            stderr: String::new(),
            exit_code: 0,
        })
    }

    fn describe(&self) -> String {
        "changing".into()
    }
}

struct RepeatingBashProvider {
    commands: Vec<&'static str>,
    requests: Mutex<Vec<Request>>,
    reply_on_warning: bool,
}

impl RepeatingBashProvider {
    fn new(commands: Vec<&'static str>) -> Self {
        Self {
            commands,
            requests: Mutex::new(Vec::new()),
            reply_on_warning: false,
        }
    }

    fn replying_on_warning(commands: Vec<&'static str>) -> Self {
        Self {
            commands,
            requests: Mutex::new(Vec::new()),
            reply_on_warning: true,
        }
    }
}

impl Provider for RepeatingBashProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let mut reqs = self.requests.lock().unwrap();
        reqs.push(req.clone());
        let turn_idx = reqs.len() - 1;
        drop(reqs);

        if self.reply_on_warning
            && req.messages.iter().any(|m| {
                matches!(
                    m,
                    Message::User(text)
                        if text.contains("[blyte]") && text.contains("repeated the exact same")
                )
            })
        {
            return Ok(Response {
                text: "Stopping the loop and replying to the user.".into(),
                ..Default::default()
            });
        }

        let cmd = self.commands[turn_idx % self.commands.len()];
        Ok(Response {
            tool_calls: vec![ToolCall {
                id: format!("c{}", turn_idx + 1),
                name: "bash".into(),
                arguments: json!({"command": cmd}),
                signature: None,
            }],
            ..Default::default()
        })
    }

    fn model_id(&self) -> String {
        "scripted".into()
    }
}

fn count_cycle_warnings(messages: &[Message]) -> usize {
    messages
        .iter()
        .filter(|m| {
            matches!(
                m,
                Message::User(text)
                    if text.contains("[blyte]") && text.contains("repeated the exact same")
            )
        })
        .count()
}

#[test]
fn surface_conversation_period_1_bash_loop_warns_at_3_and_stops_at_5() {
    let dir = tempfile::tempdir().unwrap();
    let provider = RepeatingBashProvider::new(vec!["git status --short"]);
    let runner = Runner {
        provider: &provider,
        shell: &StaticCommandShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("check status", "");
    state.brief.instructions = Some("Surface instructions.\n".into());
    state.runtime.conversation = Some(Vec::new());

    let (outcome, report) = runner.run(&mut state);

    assert!(report.stalled, "expected report.stalled to be true");
    assert_eq!(report.outcome_turns, 5);
    match &outcome {
        Outcome::Error(msg) => {
            assert!(
                msg.contains("stopped: repeated identical tool-call cycle detected"),
                "unexpected error message: {msg}"
            );
            assert!(msg.contains("bash"), "error should name tool: {msg}");
            assert_eq!(report.final_message.as_deref(), Some(msg.as_str()));
        }
        other => panic!("expected Outcome::Error, got {other:?}"),
    }

    let reqs = provider.requests.lock().unwrap();
    assert_eq!(reqs.len(), 5);
    assert_eq!(count_cycle_warnings(&reqs[0].messages), 0);
    assert_eq!(count_cycle_warnings(&reqs[1].messages), 0);
    assert_eq!(count_cycle_warnings(&reqs[2].messages), 0);
    assert_eq!(
        count_cycle_warnings(&reqs[3].messages),
        1,
        "Stage 1 warning must appear after 3 identical turns"
    );
    assert_eq!(
        count_cycle_warnings(&reqs[4].messages),
        1,
        "Stage 1 warning must only be injected once per loop"
    );

    let history = state.runtime.conversation.as_deref().unwrap();
    let call_ids: Vec<&str> = history
        .iter()
        .filter_map(|m| match m {
            Message::ToolCall { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    let result_ids: Vec<&str> = history
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult { id, .. } => Some(id.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(call_ids, result_ids);
}

#[test]
fn surface_conversation_period_2_git_status_log_cycle_warns_at_6_and_stops_at_10() {
    let dir = tempfile::tempdir().unwrap();
    let provider = RepeatingBashProvider::new(vec!["git status --short", "git log -n 1 --oneline"]);
    let runner = Runner {
        provider: &provider,
        shell: &StaticCommandShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("check git", "");
    state.brief.instructions = Some("Surface instructions.\n".into());
    state.runtime.conversation = Some(Vec::new());

    let (outcome, report) = runner.run(&mut state);

    assert!(report.stalled);
    assert_eq!(report.outcome_turns, 10);
    match &outcome {
        Outcome::Error(msg) => {
            assert!(
                msg.contains("stopped: repeated identical tool-call cycle detected"),
                "unexpected error message: {msg}"
            );
            assert!(msg.contains("bash -> bash"), "expected cycle tools: {msg}");
        }
        other => panic!("expected Outcome::Error, got {other:?}"),
    }

    let reqs = provider.requests.lock().unwrap();
    assert_eq!(reqs.len(), 10);
    for (idx, req) in reqs[..6].iter().enumerate() {
        assert_eq!(
            count_cycle_warnings(&req.messages),
            0,
            "turn {} should not have a cycle warning",
            idx + 1
        );
    }
    for (idx, req) in reqs[6..].iter().enumerate() {
        assert_eq!(
            count_cycle_warnings(&req.messages),
            1,
            "turn {} should carry exactly one Stage 1 warning",
            idx + 7
        );
    }
}

#[test]
fn heeding_stage_1_warning_finishes_cleanly_without_stalling() {
    let dir = tempfile::tempdir().unwrap();
    let provider = RepeatingBashProvider::replying_on_warning(vec!["git status --short"]);
    let runner = Runner {
        provider: &provider,
        shell: &StaticCommandShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("check status", "");
    state.brief.instructions = Some("Surface instructions.\n".into());
    state.runtime.conversation = Some(Vec::new());

    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Finished);
    assert!(!report.stalled);
    assert_eq!(report.outcome_turns, 4);
    assert_eq!(
        report.final_message.as_deref(),
        Some("Stopping the loop and replying to the user.")
    );
}

#[test]
fn polling_same_bash_command_with_changing_output_does_not_trip() {
    let dir = tempfile::tempdir().unwrap();
    let provider = RepeatingBashProvider::new(vec!["poll-status"]);
    let shell = ChangingOutputShell {
        counter: AtomicUsize::new(0),
    };
    let runner = Runner {
        provider: &provider,
        shell: &shell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 8,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("poll until done", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert!(!report.stalled);
    assert_eq!(report.outcome_turns, 8);
    let reqs = provider.requests.lock().unwrap();
    for req in reqs.iter() {
        assert_eq!(count_cycle_warnings(&req.messages), 0);
    }
}

struct EditTestLoopProvider {
    requests: Mutex<Vec<Request>>,
}

impl Provider for EditTestLoopProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let mut reqs = self.requests.lock().unwrap();
        reqs.push(req.clone());
        let turn = reqs.len();
        drop(reqs);

        if turn == 13 {
            return Ok(Response {
                text: "done".into(),
                ..Default::default()
            });
        }
        let call = if turn % 2 == 1 {
            ToolCall {
                id: format!("c{turn}"),
                name: "write".into(),
                arguments: json!({"path": "lib.rs", "content": format!("// attempt {turn}\n")}),
                signature: None,
            }
        } else {
            ToolCall {
                id: format!("c{turn}"),
                name: "bash".into(),
                arguments: json!({"command": "cargo test"}),
                signature: None,
            }
        };
        Ok(Response {
            tool_calls: vec![call],
            ..Default::default()
        })
    }

    fn model_id(&self) -> String {
        "scripted".into()
    }
}

#[test]
fn edit_test_cycle_resets_detector_and_never_trips() {
    let dir = tempfile::tempdir().unwrap();
    let provider = EditTestLoopProvider {
        requests: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &provider,
        shell: &StaticCommandShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 20,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("fix test", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert!(!report.stalled);
    assert_eq!(report.outcome_turns, 13);
    let reqs = provider.requests.lock().unwrap();
    for req in reqs.iter() {
        assert_eq!(count_cycle_warnings(&req.messages), 0);
    }
}

#[test]
fn cycle_breaker_applies_in_implementer_and_research_modes() {
    for research in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let provider = RepeatingBashProvider::new(vec!["git status --short"]);
        let runner = Runner {
            provider: &provider,
            shell: &StaticCommandShell,
            fs: &LocalFs,
            context: &Conversational,
            root: dir.path().to_path_buf(),
            budget: Budget {
                max_turns: 30,
                max_gate_attempts: 1,
                max_duration: None,
            },
            rollback: false,
            on_event: None,
            research,
            claim_check: false,
            base_check: BaseCheck::None,
        };

        let mut state = State::new("investigate", "");
        let (outcome, report) = runner.run(&mut state);

        assert!(report.stalled, "research={research}: expected stalled");
        assert_eq!(report.outcome_turns, 5, "research={research}");
        assert!(
            matches!(outcome, Outcome::Error(ref msg) if msg.contains("bash")),
            "research={research}: unexpected outcome {outcome:?}"
        );
    }
}
