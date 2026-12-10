//! Resource budget signals and unattended `report_issue` tool behavior in `blyte-agent`.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{BaseCheck, Budget, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_agent::tools::{self, ToolMode, REPORT_ISSUE_SUMMARY_MAX_CHARS};
use blyte_agent::ReportedIssue;
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, Usage};
use serde_json::json;

struct StubShell;

impl Shell for StubShell {
    fn exec(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
        Ok(Output {
            stdout: String::new(),
            stderr: String::new(),
            exit_code: 0,
        })
    }

    fn describe(&self) -> String {
        String::new()
    }
}

struct ScriptedProvider {
    model: String,
    responses: Mutex<Vec<Response>>,
    requests: Mutex<Vec<Request>>,
    clock: Option<Arc<Mutex<Duration>>>,
    advance_after_call: Option<(usize, Duration)>,
}

impl ScriptedProvider {
    fn new(model: &str, responses: Vec<Response>) -> Self {
        Self {
            model: model.to_string(),
            responses: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
            clock: None,
            advance_after_call: None,
        }
    }

    fn with_clock(
        model: &str,
        responses: Vec<Response>,
        clock: Arc<Mutex<Duration>>,
        advance_after_call: (usize, Duration),
    ) -> Self {
        Self {
            model: model.to_string(),
            responses: Mutex::new(responses),
            requests: Mutex::new(Vec::new()),
            clock: Some(clock),
            advance_after_call: Some(advance_after_call),
        }
    }
}

impl Provider for ScriptedProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        let call_num = {
            let mut reqs = self.requests.lock().unwrap();
            reqs.push(req.clone());
            reqs.len()
        };
        if let (Some(clock), Some((target_call, target_elapsed))) =
            (&self.clock, self.advance_after_call)
        {
            if call_num == target_call {
                *clock.lock().unwrap() = target_elapsed;
            }
        }
        let mut resps = self.responses.lock().unwrap();
        Ok(if resps.is_empty() {
            Response {
                text: "done".into(),
                ..Default::default()
            }
        } else {
            resps.remove(0)
        })
    }

    fn model_id(&self) -> String {
        self.model.clone()
    }
}

fn two_turn_responses(usage_turn_1: Usage) -> Vec<Response> {
    vec![
        Response {
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: json!({"command": "true"}),
                signature: None,
            }],
            usage: usage_turn_1,
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]
}

fn last_message_text(req: &Request) -> &str {
    match req.messages.last() {
        Some(Message::User(t)) => t.as_str(),
        Some(Message::ToolResult { content, .. }) => content.as_str(),
        other => panic!("unexpected last message: {other:?}"),
    }
}

#[test]
fn budget_signal_omitted_completely_when_all_limits_are_unlimited() {
    let d = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(
        "gemini/gemini-3.8-flash",
        two_turn_responses(Usage::default()),
    );
    let runner = Runner {
        provider: &p,
        shell: &StubShell,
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
        base_check: BaseCheck::None,
    };
    let mut state = State::new("fix the bug", "");
    state.brief.max_cost_usd = None;

    let (outcome, _) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);

    let reqs = p.requests.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert_eq!(
        reqs[0].messages,
        vec![Message::User("Begin. fix the bug".into())]
    );
    for req in reqs.iter() {
        assert!(!req.system.contains("[budget:"));
        for msg in &req.messages {
            let text = format!("{msg:?}");
            assert!(
                !text.contains("[budget:"),
                "unexpected budget signal in {text}"
            );
        }
    }
}

#[test]
fn budget_signal_shows_only_configured_dimensions_and_keeps_system_prompt_stable() {
    let d = tempfile::tempdir().unwrap();

    let base = Instant::now();
    let clock = Arc::new(Mutex::new(Duration::ZERO));
    let p_time = ScriptedProvider::with_clock(
        "gemini/gemini-3.8-flash",
        two_turn_responses(Usage::default()),
        Arc::clone(&clock),
        (1, Duration::from_secs(4 * 60 + 12)),
    );
    let r_time = Runner {
        provider: &p_time,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: Budget::UNLIMITED_TURNS,
            max_gate_attempts: 1,
            max_duration: Some(Duration::from_secs(30 * 60)),
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut st_time = State::new("task", "");
    let (outcome, _) = r_time.run_with_clock(&mut st_time, &|| base + *clock.lock().unwrap());
    assert_eq!(outcome, Outcome::Verified);
    let reqs_time = p_time.requests.lock().unwrap();
    assert_eq!(reqs_time[0].system, reqs_time[1].system);
    assert!(!reqs_time[0].system.contains("[budget:"));
    assert!(last_message_text(&reqs_time[0]).ends_with("\n[budget: 0s / 30m]"));
    assert!(last_message_text(&reqs_time[1]).ends_with("\n[budget: 4m12s / 30m]"));
    assert!(!last_message_text(&reqs_time[1]).contains("turn "));
    assert!(!last_message_text(&reqs_time[1]).contains('$'));

    let p_turns = ScriptedProvider::new(
        "gemini/gemini-3.8-flash",
        two_turn_responses(Usage::default()),
    );
    let r_turns = Runner {
        provider: &p_turns,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 100,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut st_turns = State::new("task", "");
    let (outcome, _) = r_turns.run(&mut st_turns);
    assert_eq!(outcome, Outcome::Verified);
    let reqs_turns = p_turns.requests.lock().unwrap();
    assert!(last_message_text(&reqs_turns[0]).ends_with("\n[budget: turn 1 / 100]"));
    assert!(last_message_text(&reqs_turns[1]).ends_with("\n[budget: turn 2 / 100]"));
    assert!(!last_message_text(&reqs_turns[1]).contains('$'));
    assert!(!last_message_text(&reqs_turns[1]).contains(" / 30m"));

    let usage_cost = Usage {
        input: 100_000,
        cached: 0,
        cache_write: 0,
        output: 10_000,
        thinking: 0,
    };
    let p_cost = ScriptedProvider::new("gemini/gemini-3.8-flash", two_turn_responses(usage_cost));
    let r_cost = Runner {
        provider: &p_cost,
        shell: &StubShell,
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
        base_check: BaseCheck::None,
    };
    let mut st_cost = State::new("task", "");
    st_cost.brief.max_cost_usd = Some(25.0);
    let (outcome, _) = r_cost.run(&mut st_cost);
    assert_eq!(outcome, Outcome::Verified);
    let reqs_cost = p_cost.requests.lock().unwrap();
    assert!(last_message_text(&reqs_cost[0]).ends_with("\n[budget: $0.00 / $25.00]"));
    assert!(last_message_text(&reqs_cost[1]).ends_with("\n[budget: $0.11 / $25.00]"));
    assert!(!last_message_text(&reqs_cost[1]).contains("turn "));

    let clock_all = Arc::new(Mutex::new(Duration::ZERO));
    let p_all = ScriptedProvider::with_clock(
        "gemini/gemini-3.8-flash",
        two_turn_responses(usage_cost),
        Arc::clone(&clock_all),
        (1, Duration::from_secs(4 * 60 + 12)),
    );
    let r_all = Runner {
        provider: &p_all,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 100,
            max_gate_attempts: 1,
            max_duration: Some(Duration::from_secs(30 * 60)),
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut st_all = State::new("task", "");
    st_all.brief.max_cost_usd = Some(25.0);
    let (outcome, _) = r_all.run_with_clock(&mut st_all, &|| base + *clock_all.lock().unwrap());
    assert_eq!(outcome, Outcome::Verified);
    let reqs_all = p_all.requests.lock().unwrap();
    assert_eq!(reqs_all[0].system, reqs_all[1].system);
    assert!(!reqs_all[0].system.contains("[budget:"));
    assert!(
        last_message_text(&reqs_all[0])
            .ends_with("\n[budget: 0s / 30m · $0.00 / $25.00 · turn 1 / 100]"),
        "got: {}",
        last_message_text(&reqs_all[0])
    );
    assert!(
        last_message_text(&reqs_all[1])
            .ends_with("\n[budget: 4m12s / 30m · $0.11 / $25.00 · turn 2 / 100]"),
        "got: {}",
        last_message_text(&reqs_all[1])
    );
}

#[test]
fn report_issue_is_exposed_only_in_implementer_and_research_modes() {
    let impl_names: Vec<String> = tools::specs_for_tool_mode(ToolMode::Implementer)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    let research_names: Vec<String> = tools::specs_for_tool_mode(ToolMode::Research)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    let conv_names: Vec<String> = tools::specs_for_tool_mode(ToolMode::Conversation)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();

    assert!(
        impl_names.iter().any(|n| n == "report_issue"),
        "{impl_names:?}"
    );
    assert!(
        research_names.iter().any(|n| n == "report_issue"),
        "{research_names:?}"
    );
    assert!(
        !conv_names.iter().any(|n| n == "report_issue"),
        "{conv_names:?}"
    );
}

#[test]
fn report_issue_records_redacted_issues_bounds_summary_and_rejects_invalid_categories() {
    let d = tempfile::tempdir().unwrap();
    let secret = ["sk-", "ant-", "api03-", "1234567890abcdef1234567890abcdef"].concat();
    let long_summary = format!("{} tail", "x".repeat(REPORT_ISSUE_SUMMARY_MAX_CHARS + 50));

    let p = ScriptedProvider::new(
        "gemini/gemini-3.8-flash",
        vec![
            Response {
                tool_calls: vec![
                    ToolCall {
                        id: "c1".into(),
                        name: "report_issue".into(),
                        arguments: json!({
                            "category": "environment",
                            "summary": format!("missing dep while using key {secret}")
                        }),
                        signature: None,
                    },
                    ToolCall {
                        id: "c2".into(),
                        name: "report_issue".into(),
                        arguments: json!({
                            "category": "invalid_cat",
                            "summary": "should fail"
                        }),
                        signature: None,
                    },
                    ToolCall {
                        id: "c3".into(),
                        name: "report_issue".into(),
                        arguments: json!({
                            "category": "gate",
                            "summary": ""
                        }),
                        signature: None,
                    },
                ],
                ..Default::default()
            },
            Response {
                tool_calls: vec![ToolCall {
                    id: "c4".into(),
                    name: "report_issue".into(),
                    arguments: json!({
                        "category": "tool",
                        "summary": long_summary
                    }),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "done".into(),
                ..Default::default()
            },
        ],
    );

    let runner = Runner {
        provider: &p,
        shell: &StubShell,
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
        base_check: BaseCheck::None,
    };
    let mut state = State::new("implement feature", "");
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);

    assert_eq!(report.issues.len(), 2);
    assert_eq!(report.issues[0].category, "environment");
    assert_eq!(report.issues[0].turn, 1);
    assert!(
        !report.issues[0].summary.contains(&secret),
        "secret must be redacted: {}",
        report.issues[0].summary
    );
    assert!(
        report.issues[0].summary.contains("[redacted"),
        "expected redaction marker in: {}",
        report.issues[0].summary
    );

    assert_eq!(
        report.issues[1],
        ReportedIssue {
            category: "tool".to_string(),
            summary: "x".repeat(REPORT_ISSUE_SUMMARY_MAX_CHARS),
            turn: 2,
        }
    );

    let reqs = p.requests.lock().unwrap();
    let turn2_results: Vec<(&str, &str, bool)> = reqs[1]
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult {
                id,
                content,
                is_error,
                ..
            } => Some((id.as_str(), content.as_str(), *is_error)),
            _ => None,
        })
        .collect();
    assert_eq!(
        turn2_results[0],
        (
            "c1",
            "Recorded issue (environment). Continue if you can, or stop if blocked.",
            false
        )
    );
    assert!(turn2_results[1].2, "invalid category must error");
    assert!(
        turn2_results[1].1.contains("unknown report_issue category"),
        "unexpected error: {}",
        turn2_results[1].1
    );
    assert!(turn2_results[2].2, "empty summary must error");
}

#[test]
fn report_issue_works_in_research_mode_and_is_refused_in_conversation_mode() {
    let d = tempfile::tempdir().unwrap();

    let p_research = ScriptedProvider::new(
        "gemini/gemini-3.8-flash",
        vec![
            Response {
                tool_calls: vec![ToolCall {
                    id: "r1".into(),
                    name: "report_issue".into(),
                    arguments: json!({
                        "category": "task",
                        "summary": "task references missing module"
                    }),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "finished research".into(),
                ..Default::default()
            },
        ],
    );
    let r_research = Runner {
        provider: &p_research,
        shell: &StubShell,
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
        research: true,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut st_research = State::new("investigate", "");
    let (outcome, report) = r_research.run(&mut st_research);
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(
        report.issues,
        vec![ReportedIssue {
            category: "task".into(),
            summary: "task references missing module".into(),
            turn: 1,
        }]
    );

    let p_conv = ScriptedProvider::new(
        "gemini/gemini-3.8-flash",
        vec![
            Response {
                tool_calls: vec![ToolCall {
                    id: "conv1".into(),
                    name: "report_issue".into(),
                    arguments: json!({
                        "category": "task",
                        "summary": "should not be allowed"
                    }),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "ok".into(),
                ..Default::default()
            },
        ],
    );
    let r_conv = Runner {
        provider: &p_conv,
        shell: &StubShell,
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
        base_check: BaseCheck::None,
    };
    let mut st_conv = State::new("chat", "");
    st_conv.brief.instructions = Some("Conversation instructions.\n".into());
    st_conv.runtime.conversation = Some(Vec::new());
    let (outcome, report) = r_conv.run(&mut st_conv);
    assert_eq!(outcome, Outcome::Finished);
    assert!(report.issues.is_empty());

    let reqs = p_conv.requests.lock().unwrap();
    assert!(
        !reqs[0].tools.iter().any(|t| t.name == "report_issue"),
        "conversation request must not advertise report_issue"
    );
    assert!(reqs[1].messages.iter().any(|m| matches!(
        m,
        Message::ToolResult {
            id,
            content,
            is_error: true,
            ..
        } if id == "conv1" && content.contains("unknown tool: report_issue")
    )));
}

#[test]
fn budget_signal_errors_when_max_cost_set_for_model_with_unknown_pricing() {
    let d = tempfile::tempdir().unwrap();
    let p = ScriptedProvider::new(
        "unknown/unpriced-model",
        two_turn_responses(Usage::default()),
    );
    let runner = Runner {
        provider: &p,
        shell: &StubShell,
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
        base_check: BaseCheck::None,
    };
    let mut state = State::new("task", "");
    state.brief.max_cost_usd = Some(10.0);

    let (outcome, _) = runner.run(&mut state);
    match outcome {
        Outcome::Error(msg) => {
            assert!(
                msg.contains("unknown/unpriced-model"),
                "error should name model: {msg}"
            );
            assert!(
                msg.contains("pricing"),
                "error should mention pricing: {msg}"
            );
        }
        other => panic!("expected Outcome::Error for unknown pricing, got {other:?}"),
    }
    assert!(
        p.requests.lock().unwrap().is_empty(),
        "provider must not be called when max_cost_usd pricing is unknown"
    );
}
