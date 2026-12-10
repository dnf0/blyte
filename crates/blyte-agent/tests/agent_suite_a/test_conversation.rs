use std::sync::Mutex;

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{Budget, Outcome, Runner};
use blyte_agent::shell::LocalShell;
use blyte_agent::state::{Runtime, State};
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, UserPart};
use serde_json::json;

struct Scripted {
    script: Mutex<Vec<Response>>,
    seen: Mutex<Vec<Request>>,
}

impl Provider for Scripted {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.seen.lock().unwrap().push(req.clone());
        let mut s = self.script.lock().unwrap();
        Ok(if s.is_empty() {
            Response::default()
        } else {
            s.remove(0)
        })
    }

    fn model_id(&self) -> String {
        "scripted".into()
    }
}

#[test]
fn second_prompt_continues_the_conversation() {
    let d = tempfile::tempdir().unwrap();
    let p = Scripted {
        script: Mutex::new(vec![
            Response {
                text: "Which file?".into(),
                ..Default::default()
            },
            Response {
                text: "Got it.".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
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
    let mut state = State::new("first", "");
    state.runtime.conversation = Some(Vec::new());

    let (outcome1, _) = runner.run(&mut state);
    assert_eq!(outcome1, Outcome::Verified);

    state.brief.goal = "src/a.rs".into();
    let (outcome2, _) = runner.run(&mut state);
    assert_eq!(outcome2, Outcome::Verified);

    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].messages,
        vec![
            Message::User("Begin. first\n[budget: turn 1 / 5]".into()),
            Message::Assistant("Which file?".into()),
            Message::User("src/a.rs\n[budget: turn 1 / 5]".into()),
        ]
    );
}

#[test]
fn system_prompt_is_stable_across_prompts() {
    let d = tempfile::tempdir().unwrap();
    let p = Scripted {
        script: Mutex::new(vec![
            Response {
                text: "Which file?".into(),
                ..Default::default()
            },
            Response {
                text: "Got it.".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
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
    let mut state = State::new("first", "");
    state.runtime.conversation = Some(Vec::new());

    runner.run(&mut state);
    state.brief.goal = "src/a.rs".into();
    runner.run(&mut state);

    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[1].system, seen[0].system);
    assert!(seen[1].system.contains("first"));
    assert!(!seen[1].system.contains("src/a.rs"));
}

#[test]
fn without_conversation_each_run_is_fresh() {
    let d = tempfile::tempdir().unwrap();
    let p = Scripted {
        script: Mutex::new(vec![
            Response {
                text: "Which file?".into(),
                ..Default::default()
            },
            Response {
                text: "Got it.".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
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
    let mut state = State::new("first", "");
    assert_eq!(state.runtime.conversation, None);

    runner.run(&mut state);
    state.brief.goal = "src/a.rs".into();
    runner.run(&mut state);

    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].messages,
        vec![Message::User(
            "Begin. src/a.rs\n[budget: turn 1 / 5]".into()
        )]
    );
    assert_eq!(state.runtime.conversation, None);
}

#[test]
fn conversation_is_stored_after_budget_exhausted() {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("a.txt"), "hello\n").unwrap();
    let p = Scripted {
        script: Mutex::new(vec![Response {
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        }]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: d.path().to_path_buf(),
        budget: Budget {
            max_turns: 1,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut state = State::new("read a file", "");
    state.runtime.conversation = Some(Vec::new());

    let (outcome, _) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::BudgetExhausted);

    let conv = state
        .runtime
        .conversation
        .as_ref()
        .expect("conversation should be Some");
    assert_eq!(conv.len(), 3);
    assert_eq!(
        conv[0],
        Message::User("Begin. read a file\n[budget: turn 1 / 1]".into())
    );
    assert!(matches!(&conv[1], Message::ToolCall { id, name, .. } if id == "c1" && name == "read"));
    assert!(
        matches!(&conv[2], Message::ToolResult { id, name, content, .. } if id == "c1" && name == "read" && content.contains("hello"))
    );
}

#[test]
fn serialized_runtime_without_conversation_is_unchanged() {
    let val = serde_json::to_value(Runtime::default()).unwrap();
    assert!(val.get("conversation").is_none());
    assert!(val.get("conversation_goal").is_none());
    assert!(val.get("pending_user_parts").is_none());
    assert_eq!(val, json!({"rollbacks": 0}));
}

#[test]
fn pending_user_parts_are_sent_with_the_next_prompt_only() {
    let d = tempfile::tempdir().unwrap();
    let p = Scripted {
        script: Mutex::new(vec![
            Response {
                text: "I see the image.".into(),
                ..Default::default()
            },
            Response {
                text: "Follow-up answered.".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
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
    let image = UserPart::Image {
        mime_type: "image/png".into(),
        data: std::sync::Arc::from("QUJD"),
    };
    let mut state = State::new("look at this", "");
    state.runtime.conversation = Some(Vec::new());
    state.runtime.pending_user_parts.push(image.clone());

    let serialized = serde_json::to_value(&state.runtime).unwrap();
    assert!(serialized.get("pending_user_parts").is_none());

    let (outcome1, _) = runner.run(&mut state);
    assert_eq!(outcome1, Outcome::Verified);
    assert!(state.runtime.pending_user_parts.is_empty());

    state.brief.goal = "and now?".into();
    let (outcome2, _) = runner.run(&mut state);
    assert_eq!(outcome2, Outcome::Verified);

    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    let expected_first = Message::UserParts(vec![
        UserPart::Text("Begin. look at this".into()),
        image,
        UserPart::Text("[budget: turn 1 / 5]".into()),
    ]);
    assert_eq!(seen[0].messages.last(), Some(&expected_first));
    assert_eq!(
        seen[1].messages,
        vec![
            expected_first,
            Message::Assistant("I see the image.".into()),
            Message::User("and now?\n[budget: turn 1 / 5]".into()),
        ]
    );
}

#[test]
fn runner_propagates_tool_outcome_images_into_tool_result_messages() {
    use blyte_agent::tools::{self, McpToolAccess, ToolOutcome};
    use blyte_provider::{ImagePart, ToolSpec};
    use std::path::Path;
    use std::sync::Arc;

    struct ScreenshotMcp;
    impl McpToolAccess for ScreenshotMcp {
        fn tool_specs(&self) -> Vec<ToolSpec> {
            vec![ToolSpec {
                name: "mcp__browser__screenshot".into(),
                description: "Take a screenshot".into(),
                parameters: json!({"type": "object"}),
            }]
        }

        fn execute(
            &self,
            name: &str,
            _args: &serde_json::Value,
            _root: &Path,
        ) -> Option<ToolOutcome> {
            if name == "mcp__browser__screenshot" {
                Some(ToolOutcome::ok_with_images(
                    "screenshot captured",
                    vec![ImagePart::new("image/png", "QUJD")],
                ))
            } else {
                None
            }
        }
    }

    let prev_local = tools::mcp_tools_override();
    tools::set_mcp_tools(Some(Arc::new(ScreenshotMcp)));

    let dir = tempfile::tempdir().unwrap();
    let p = Scripted {
        script: Mutex::new(vec![
            Response {
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "mcp__browser__screenshot".into(),
                    arguments: json!({}),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "Looks good.".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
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
    let mut state = State::new("check page", "");
    state.brief.instructions = Some("Test instructions.\n".into());
    state.runtime.conversation = Some(Vec::new());

    let (outcome, _) = runner.run(&mut state);
    tools::restore_mcp_tools_override(prev_local);

    assert_eq!(outcome, Outcome::Finished);
    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(
        seen[1].messages.last(),
        Some(&Message::ToolResult {
            id: "c1".into(),
            name: "mcp__browser__screenshot".into(),
            content: "screenshot captured".into(),
            is_error: false,
            images: vec![ImagePart::new("image/png", "QUJD")],
        })
    );
}

#[test]
fn conversation_mode_omits_budget_signal_even_with_limits() {
    let dir = tempfile::tempdir().unwrap();
    let p = Scripted {
        replies: Mutex::new(vec![Response {
            text: "hi".into(),
            ..Default::default()
        }]),
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &p,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 1000,
            max_gate_attempts: 1,
            max_duration: Some(std::time::Duration::from_secs(3600)),
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    let mut state = State::new("hello", "");
    state.brief.instructions = Some("Test surface instructions.\n".into());
    state.runtime.conversation = Some(Vec::new());

    let (outcome, _) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Finished);
    let seen = p.seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    for msg in &seen[0].messages {
        if let Message::User(text) = msg {
            assert!(
                !text.contains("[budget:"),
                "conversation mode must not append [budget:] signal: {text:?}"
            );
        }
    }
}
