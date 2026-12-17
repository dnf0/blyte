use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::context::Folded;
use blyte_agent::fs::LocalFs as RealFs;
use blyte_agent::run::{Budget, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, Usage};
use serde_json::json;

struct NoopShell;

impl Shell for NoopShell {
    fn exec(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        Ok(Output {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
        })
    }

    fn describe(&self) -> String {
        "noop".into()
    }
}

const NUDGE_PREFIX: &str =
    "[blyte] You have spent 40 turns without changing any file or running the gate.";
const NUDGE_MARKER: &str =
    "turns without changing any file or running the gate. Stop exploring and decide now: make the change the task asks for, or, if the task needs no code change or the problem cannot be reproduced, stop calling tools and explain why in your reply.";
const LAST_CALL_TEXT: &str = "[blyte] Still no change after the last reminder. Reply now with your conclusion and why, and do not call any tools: the run stops if this reply calls a tool without changing anything.";

struct FakeClock {
    base: Instant,
    offset_ms: AtomicU64,
}

impl FakeClock {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            base: Instant::now(),
            offset_ms: AtomicU64::new(0),
        })
    }

    fn now(&self) -> Instant {
        self.base + Duration::from_millis(self.offset_ms.load(Ordering::SeqCst))
    }

    fn advance(&self, d: Duration) {
        self.offset_ms
            .fetch_add(d.as_millis() as u64, Ordering::SeqCst);
    }
}

struct AlwaysBash {
    requests: Arc<Mutex<Vec<Vec<Message>>>>,
    clock_step: Option<(Arc<FakeClock>, Duration)>,
}

impl Provider for AlwaysBash {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        if let Some((clock, step)) = &self.clock_step {
            clock.advance(*step);
        }
        let turn = {
            let mut reqs = self.requests.lock().unwrap();
            reqs.push(req.messages.clone());
            reqs.len()
        };
        Ok(Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: json!({"command": format!("true # {turn}")}),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: None,
        })
    }

    fn model_id(&self) -> String {
        "stub".into()
    }
}

fn count_user_messages_with(messages: &[Message], needle: &str) -> usize {
    messages
        .iter()
        .filter(|m| matches!(m, Message::User(t) if t.contains(needle)))
        .count()
}

#[test]
fn fix_run_without_progress_nudges_at_41_last_calls_at_56_and_stops_at_57() {
    assert_eq!(Budget::default().max_gate_attempts, 10);
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = AlwaysBash {
        requests: requests.clone(),
        clock_step: None,
    };
    let runner = Runner {
        provider: &provider,
        context: &Folded::default(),
        fs: &RealFs,
        shell: &NoopShell,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 60,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("fix the bug", "true");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert!(report.stalled);

    let reqs = requests.lock().unwrap();
    assert_eq!(
        reqs.len(),
        56,
        "stop must happen at top of turn 57 before the model call"
    );

    let first_nudge = reqs
        .iter()
        .position(|msgs| count_user_messages_with(msgs, NUDGE_PREFIX) > 0)
        .expect("nudge must appear");
    assert_eq!(first_nudge, 40, "nudge must first appear on turn 41");
    assert_eq!(
        count_user_messages_with(&reqs[40], NUDGE_PREFIX),
        1,
        "nudge must appear exactly once in turn 41 request"
    );
    assert_eq!(
        count_user_messages_with(&reqs[40], NUDGE_MARKER),
        1,
        "full nudge wording must match"
    );

    let first_last_call = reqs
        .iter()
        .position(|msgs| count_user_messages_with(msgs, LAST_CALL_TEXT) > 0)
        .expect("last call must appear");
    assert_eq!(
        first_last_call, 55,
        "last call must first appear on turn 56"
    );
    assert_eq!(
        count_user_messages_with(&reqs[55], LAST_CALL_TEXT),
        1,
        "last call must appear exactly once in turn 56 request"
    );
    assert_eq!(
        count_user_messages_with(&reqs[55], NUDGE_PREFIX),
        1,
        "nudge must still appear only once on turn 56"
    );
}

struct StopOnLastCall {
    requests: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl Provider for StopOnLastCall {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let turn = {
            let mut reqs = self.requests.lock().unwrap();
            reqs.push(req.messages.clone());
            reqs.len()
        };
        if count_user_messages_with(&req.messages, LAST_CALL_TEXT) > 0 {
            return Ok(Response {
                text: "No code change is needed because the behaviour is already compliant.".into(),
                tool_calls: Vec::new(),
                usage: Usage::default(),
                finish_reason: None,
            });
        }
        Ok(Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: json!({"command": format!("true # {turn}")}),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: None,
        })
    }

    fn model_id(&self) -> String {
        "stub".into()
    }
}

#[test]
fn replying_without_tools_after_last_call_stops_normally_without_stalling() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = StopOnLastCall {
        requests: requests.clone(),
    };
    let runner = Runner {
        provider: &provider,
        context: &Folded::default(),
        fs: &RealFs,
        shell: &NoopShell,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 60,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("fix the bug", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::Verified);
    assert!(!report.stalled);
    assert_eq!(
        report.final_message.as_deref(),
        Some("No code change is needed because the behaviour is already compliant.")
    );
}

struct WriteOnTurn3ThenBash {
    requests: Arc<Mutex<Vec<Vec<Message>>>>,
}

impl Provider for WriteOnTurn3ThenBash {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let turn = {
            let mut reqs = self.requests.lock().unwrap();
            reqs.push(req.messages.clone());
            reqs.len()
        };
        let call = if turn == 3 {
            ToolCall {
                id: "c1".into(),
                name: "write".into(),
                arguments: json!({"path": "changed.txt", "content": "done\n"}),
                signature: None,
            }
        } else {
            ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: json!({"command": format!("true # {turn}")}),
                signature: None,
            }
        };
        Ok(Response {
            text: String::new(),
            tool_calls: vec![call],
            usage: Usage::default(),
            finish_reason: None,
        })
    }

    fn model_id(&self) -> String {
        "stub".into()
    }
}

#[test]
fn successful_write_disables_no_progress_nudge_and_stop() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = WriteOnTurn3ThenBash {
        requests: requests.clone(),
    };
    let runner = Runner {
        provider: &provider,
        context: &Folded::default(),
        fs: &RealFs,
        shell: &NoopShell,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 60,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("fix the bug", "true");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert!(!report.stalled);
    assert_eq!(report.outcome_turns, 60);

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 60);
    for msgs in reqs.iter() {
        assert_eq!(count_user_messages_with(msgs, NUDGE_MARKER), 0);
        assert_eq!(count_user_messages_with(msgs, LAST_CALL_TEXT), 0);
    }
}

#[test]
fn research_run_never_receives_no_progress_nudge_or_stops() {
    let dir = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = AlwaysBash {
        requests: requests.clone(),
        clock_step: None,
    };
    let runner = Runner {
        provider: &provider,
        context: &Folded::default(),
        fs: &RealFs,
        shell: &NoopShell,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 60,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: true,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("investigate the repo", "");
    let (outcome, report) = runner.run(&mut state);

    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert!(!report.stalled);

    let reqs = requests.lock().unwrap();
    assert_eq!(reqs.len(), 60);
    for msgs in reqs.iter() {
        assert_eq!(count_user_messages_with(msgs, NUDGE_MARKER), 0);
        assert_eq!(count_user_messages_with(msgs, LAST_CALL_TEXT), 0);
    }
}

#[test]
fn time_fraction_triggers_nudge_early_and_last_call_before_end() {
    let dir = tempfile::tempdir().unwrap();
    let clock = FakeClock::new();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let provider = AlwaysBash {
        requests: requests.clone(),
        clock_step: Some((Arc::clone(&clock), Duration::from_secs(20))),
    };
    let runner = Runner {
        provider: &provider,
        context: &Folded::default(),
        fs: &RealFs,
        shell: &NoopShell,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 200,
            max_gate_attempts: 1,
            max_duration: Some(Duration::from_secs(600)),
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };

    let mut state = State::new("fix the bug", "true");
    let (outcome, report) = runner.run_with_clock(&mut state, &|| clock.now());

    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert!(report.stalled);

    let reqs = requests.lock().unwrap();
    let first_nudge_turn = reqs
        .iter()
        .position(|msgs| count_user_messages_with(msgs, NUDGE_MARKER) > 0)
        .map(|idx| idx + 1)
        .expect("nudge must appear");
    assert!(
        (9..=20).contains(&first_nudge_turn),
        "expected time-triggered nudge on turn in 9..=20, got turn {first_nudge_turn}"
    );
    assert_eq!(
        count_user_messages_with(&reqs[first_nudge_turn - 1], NUDGE_MARKER),
        1,
        "nudge must appear exactly once"
    );

    let first_last_call_turn = reqs
        .iter()
        .position(|msgs| count_user_messages_with(msgs, LAST_CALL_TEXT) > 0)
        .map(|idx| idx + 1)
        .expect("last call must appear before the run ends");
    assert!(
        first_last_call_turn > first_nudge_turn,
        "last call (turn {first_last_call_turn}) must appear after nudge (turn {first_nudge_turn})"
    );
    assert!(
        first_last_call_turn < first_nudge_turn + 15,
        "expected time-triggered last call before turn {}, got turn {first_last_call_turn}",
        first_nudge_turn + 15
    );
    assert_eq!(
        count_user_messages_with(reqs.last().unwrap(), NUDGE_MARKER),
        1,
        "nudge must still appear only once at the end of the run"
    );
    assert_eq!(
        count_user_messages_with(reqs.last().unwrap(), LAST_CALL_TEXT),
        1,
        "last call must appear exactly once"
    );
}
