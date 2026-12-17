//! The model is told once, ten turns before the end, to save its work: runs ran out of turns
//! without writing their report or committing (2026-10-01).

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{Budget, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::{Provider, ProviderError, Request, Response, ToolCall};
use serde_json::json;

struct StubShell;

impl Shell for StubShell {
    fn exec(&self, command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        let exit_code = if command.trim().starts_with("true") {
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

/// Asks for a tool call every turn and records, per call, whether the request carried the warning.
struct Busy {
    seen: Mutex<Vec<bool>>,
}

impl Provider for Busy {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let text = format!("{:?}", req.messages);
        let mut seen = self.seen.lock().unwrap();
        seen.push(text.contains("You have 10 turns left of 30"));
        Ok(Response {
            tool_calls: vec![ToolCall {
                id: format!("c{}", seen.len()),
                name: "bash".into(),
                arguments: json!({"command": format!("true # {}", seen.len())}),
                signature: None,
            }],
            ..Default::default()
        })
    }
    fn model_id(&self) -> String {
        "gemini/gemini-3.8-flash".into()
    }
}

#[test]
fn the_warning_arrives_once_ten_turns_before_the_end() {
    let d = tempfile::tempdir().unwrap();
    let p = Busy {
        seen: Mutex::new(Vec::new()),
    };
    let r = Runner {
        provider: &p,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 30,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut st = State::new("g", "true");
    let (outcome, _) = r.run(&mut st);
    assert_eq!(outcome, Outcome::BudgetExhausted);
    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 30);
    let first = seen.iter().position(|s| *s).expect("the warning was sent");
    assert_eq!(first, 20, "the 21st call is the first with ten turns left");
}

struct FinishAfter {
    tool_turns: usize,
    seen_warnings: Mutex<Vec<bool>>,
}

impl Provider for FinishAfter {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let text = format!("{:?}", req.messages);
        let mut seen = self.seen_warnings.lock().unwrap();
        let call_num = seen.len();
        seen.push(text.contains("turns left"));
        if call_num < self.tool_turns {
            Ok(Response {
                tool_calls: vec![ToolCall {
                    id: format!("u{call_num}"),
                    name: "write".into(),
                    arguments: json!({"path": "progress.txt", "content": format!("step {call_num}\n")}),
                    signature: None,
                }],
                ..Default::default()
            })
        } else {
            Ok(Response {
                text: "done".into(),
                ..Default::default()
            })
        }
    }
    fn model_id(&self) -> String {
        "gemini/gemini-3.8-flash".into()
    }
}

struct AlwaysOkShell;

impl Shell for AlwaysOkShell {
    fn exec(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        Ok(Output {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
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

#[test]
fn unlimited_turns_runs_without_cap_or_turn_wrap_up() {
    let d = tempfile::tempdir().unwrap();
    let p = FinishAfter {
        tool_turns: 35,
        seen_warnings: Mutex::new(Vec::new()),
    };
    let r = Runner {
        provider: &p,
        shell: &AlwaysOkShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut st = State::new("g", "true");
    let (outcome, _) = r.run(&mut st);
    assert_eq!(outcome, Outcome::Verified);
    let seen = p.seen_warnings.lock().unwrap();
    assert_eq!(seen.len(), 36);
    assert!(
        seen.iter().all(|w| !w),
        "unlimited turn budget must not emit turn wrap-up warnings"
    );
}

#[test]
fn explicit_caps_still_stop_with_budget_exhausted() {
    let d = tempfile::tempdir().unwrap();
    let p0 = Busy {
        seen: Mutex::new(Vec::new()),
    };
    let r0 = Runner {
        provider: &p0,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 0,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut st0 = State::new("g", "true");
    let (outcome0, _) = r0.run(&mut st0);
    assert_eq!(outcome0, Outcome::BudgetExhausted);
    assert_eq!(p0.seen.lock().unwrap().len(), 0);

    let p = Busy {
        seen: Mutex::new(Vec::new()),
    };
    let r = Runner {
        provider: &p,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 3,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut st = State::new("g", "true");
    let (outcome, _) = r.run(&mut st);
    assert_eq!(outcome, Outcome::BudgetExhausted);
    assert_eq!(p.seen.lock().unwrap().len(), 3);

    let p2 = Busy {
        seen: Mutex::new(Vec::new()),
    };
    let r2 = Runner {
        provider: &p2,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: Some(Duration::ZERO),
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut st2 = State::new("g", "true");
    let (outcome2, _) = r2.run(&mut st2);
    assert_eq!(outcome2, Outcome::BudgetExhausted);
    assert_eq!(p2.seen.lock().unwrap().len(), 0);
}
