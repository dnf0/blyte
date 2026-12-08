//! `folded`: an append-only conversation, bounded by folding its oldest half into
//! harness-written digests once it passes a token budget.

use blyte_agent::context::{ContextStrategy, Conversational, Folded, IMAGE_TOKEN_ESTIMATE};
use blyte_agent::state::State;
use blyte_provider::{Message, UserPart};
use serde_json::json;

fn call(n: usize) -> Message {
    Message::ToolCall {
        id: format!("c{n}"),
        name: "bash".into(),
        arguments: json!({"command": format!("grep -rn thing{n} src")}),
        signature: Some(format!("sig{n}")),
    }
}

fn result(n: usize, body: &str) -> Message {
    Message::ToolResult {
        id: format!("c{n}"),
        name: "bash".into(),
        content: body.into(),
        is_error: false,
        images: Vec::new(),
    }
}

/// Opening message, then `n` turns of: model text, a call, its result.
fn history(n: usize, result_chars: usize) -> Vec<Message> {
    let mut h = vec![Message::User("Begin. fix it".into())];
    for i in 1..=n {
        h.push(Message::Assistant(format!("checking thing{i}")));
        h.push(call(i));
        h.push(result(i, &"x".repeat(result_chars)));
    }
    h
}

fn digests(msgs: &[Message]) -> Vec<String> {
    msgs.iter()
        .filter_map(|m| match m {
            Message::User(t) if t.starts_with("## Earlier turns, folded") => Some(t.clone()),
            _ => None,
        })
        .collect()
}

fn approx_tokens(msgs: &[Message]) -> usize {
    msgs.iter()
        .map(|m| match m {
            Message::User(t) | Message::Assistant(t) => t.len(),
            Message::UserParts(parts) => parts
                .iter()
                .map(|p| match p {
                    UserPart::Text(t) => t.len(),
                    UserPart::Image { .. } => IMAGE_TOKEN_ESTIMATE * 4,
                })
                .sum(),
            Message::ToolCall { arguments, .. } => arguments.to_string().len(),
            Message::ToolResult { content, .. } => content.len(),
        })
        .sum::<usize>()
        / 4
}

#[test]
fn below_the_budget_it_is_exactly_conversational() {
    let st = State::new("fix it", "");
    let h = history(5, 100);
    let folded = Folded {
        budget_tokens: 48_000,
    };
    assert_eq!(folded.build(&st, &h), Conversational.build(&st, &h));
}

#[test]
fn over_the_budget_old_turns_become_digests_and_the_opening_stays() {
    let st = State::new("fix it", "");
    let h = history(200, 400); // ~20k tokens of results
    let out = Folded {
        budget_tokens: 4_000,
    }
    .build(&st, &h);
    assert!(matches!(&out[0], Message::User(t) if t == "Begin. fix it"));
    let d = digests(&out);
    assert!(!d.is_empty(), "expected at least one fold");
    assert!(matches!(&out[1], Message::User(t) if t.starts_with("## Earlier turns, folded")));
    let tail_tokens = approx_tokens(&out[1 + d.len()..]);
    assert!(
        tail_tokens <= 4_000 + 200,
        "verbatim tail {tail_tokens} tokens"
    );
    assert!(out.len() < h.len());
}

#[test]
fn a_call_is_never_separated_from_its_result() {
    let st = State::new("fix it", "");
    let out = Folded {
        budget_tokens: 3_000,
    }
    .build(&st, &history(150, 300));
    let tail_start = 1 + digests(&out).len();
    assert!(
        !matches!(out[tail_start], Message::ToolResult { .. }),
        "the tail must not open with an orphaned result"
    );
    for (i, m) in out.iter().enumerate() {
        if let Message::ToolResult { id, .. } = m {
            match &out[i - 1] {
                Message::ToolCall { id: cid, .. } => assert_eq!(cid, id),
                other => panic!("result {id} not preceded by its call: {other:?}"),
            }
        }
    }
}

#[test]
fn earlier_folds_are_identical_on_the_next_turn() {
    let st = State::new("fix it", "");
    let f = Folded {
        budget_tokens: 3_000,
    };
    let short = f.build(&st, &history(120, 300));
    let long = f.build(&st, &history(160, 300));
    let (ds, dl) = (digests(&short), digests(&long));
    assert!(!ds.is_empty());
    assert!(dl.len() >= ds.len());
    assert_eq!(
        &dl[..ds.len()],
        &ds[..],
        "a later turn must not rewrite earlier digests"
    );
    assert_eq!(short[0], long[0]);
}

#[test]
fn digests_summarise_actions_deterministically() {
    let st = State::new("fix it", "");
    let out = Folded {
        budget_tokens: 2_000,
    }
    .build(&st, &history(100, 300));
    let first = &digests(&out)[0];
    assert!(first.contains("`bash` `grep -rn thing1 src`"), "{first}");
    assert!(first.contains("you said: checking thing1"), "{first}");
    assert_eq!(
        out,
        Folded {
            budget_tokens: 2_000
        }
        .build(&st, &history(100, 300)),
        "same history, same output"
    );
}

#[test]
fn recent_calls_keep_their_thought_signatures() {
    let st = State::new("fix it", "");
    let out = Folded {
        budget_tokens: 3_000,
    }
    .build(&st, &history(150, 300));
    let last_call = out
        .iter()
        .rev()
        .find_map(|m| match m {
            Message::ToolCall { signature, .. } => Some(signature.clone()),
            _ => None,
        })
        .expect("a call in the tail");
    assert_eq!(last_call, Some("sig150".into()));
    assert_eq!(
        Folded::default().budget_tokens,
        blyte_agent::context::DEFAULT_FOLD_BUDGET
    );
    assert_eq!(Folded::default().budget_tokens, 200_000);
}

#[test]
fn resolve_fold_budget_clamps_default_to_three_quarters_context_window() {
    use blyte_agent::context::{resolve_fold_budget, DEFAULT_FOLD_BUDGET};

    assert_eq!(
        resolve_fold_budget(None, DEFAULT_FOLD_BUDGET, Some(1_048_576)),
        200_000
    );
    assert_eq!(
        resolve_fold_budget(None, DEFAULT_FOLD_BUDGET, Some(200_000)),
        150_000
    );
    assert_eq!(
        resolve_fold_budget(None, DEFAULT_FOLD_BUDGET, Some(128_000)),
        96_000
    );
    assert_eq!(
        resolve_fold_budget(None, DEFAULT_FOLD_BUDGET, None),
        200_000
    );
    assert_eq!(
        resolve_fold_budget(Some(150_000), DEFAULT_FOLD_BUDGET, Some(128_000)),
        150_000
    );
    assert_eq!(
        resolve_fold_budget(Some(12_000), DEFAULT_FOLD_BUDGET, Some(1_048_576)),
        12_000
    );
    assert_eq!(
        resolve_fold_budget(None, DEFAULT_FOLD_BUDGET, Some(u64::MAX)),
        DEFAULT_FOLD_BUDGET
    );
}

#[test]
fn digest_preserves_multiline_user_and_assistant_content() {
    let multiline_user = "Follow these requirements:\n1. Keep API backwards compatible\n\n\n\n2. Update tests\n3. Verify clippy";
    let multiline_assistant = "Plan:\n- Inspect parser\n- Fix edge case\n- Run tests";
    let long_user = format!("Header\n{}", "u".repeat(1_800));
    let long_assistant = format!("Summary\n{}", "a".repeat(600));
    let parts_user = Message::UserParts(vec![
        UserPart::Text("Line one\n\n\nLine two".into()),
        UserPart::Image {
            mime_type: "image/png".into(),
            data: std::sync::Arc::from("PAYLOAD"),
        },
    ]);

    let d = blyte_agent::context::digest(
        &[
            Message::User(multiline_user.into()),
            Message::Assistant(multiline_assistant.into()),
            parts_user,
            Message::User(long_user),
            Message::Assistant(long_assistant),
        ],
        2,
        6,
    );
    let Message::User(text) = d else {
        panic!("expected User digest message");
    };
    assert!(
        text.contains("Follow these requirements:\n1. Keep API backwards compatible\n\n2. Update tests\n3. Verify clippy"),
        "expected multi-line user text with collapsed blank lines, got:\n{text}"
    );
    assert!(
        text.contains("you said: Plan:\n- Inspect parser\n- Fix edge case\n- Run tests"),
        "expected multi-line assistant text, got:\n{text}"
    );
    assert!(
        text.contains("Line one\n\nLine two [image image/png]"),
        "expected multi-line UserParts text preserved, got:\n{text}"
    );
    assert!(
        text.contains(&format!(
            "Header\n{}...",
            "u".repeat(1_500 - "Header\n".len())
        )),
        "expected user text capped at 1500 chars"
    );
    assert!(
        text.contains(&format!(
            "Summary\n{}...",
            "a".repeat(400 - "Summary\n".len())
        )),
        "expected assistant text capped at 400 chars"
    );
}

#[test]
fn approx_tokens_counts_an_image_as_the_fixed_estimate() {
    let data: std::sync::Arc<str> = std::sync::Arc::from("A".repeat(1024 * 1024));
    let text = "look at this screenshot";
    let msg = Message::UserParts(vec![
        UserPart::Text(text.into()),
        UserPart::Image {
            mime_type: "image/png".into(),
            data,
        },
    ]);
    assert_eq!(
        blyte_agent::context::approx_tokens(&msg),
        text.len() / 4 + IMAGE_TOKEN_ESTIMATE
    );
}

#[test]
fn digest_names_an_image_without_its_data() {
    let st = State::new("fix it", "");
    let secret_b64 = "SECRETBASE64PAYLOADDATA1234567890";
    let mut h = vec![
        Message::User("Begin. fix it".into()),
        Message::UserParts(vec![
            UserPart::Text("see attached".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: std::sync::Arc::from(secret_b64),
            },
        ]),
    ];
    for i in 1..=20 {
        h.push(Message::Assistant(format!("checking thing{i}")));
        h.push(call(i));
        h.push(result(i, &"x".repeat(400)));
    }
    let out = Folded {
        budget_tokens: 1_500,
    }
    .build(&st, &h);
    let all_digests = digests(&out);
    assert!(!all_digests.is_empty(), "expected at least one fold");
    let first = &all_digests[0];
    assert!(first.contains("see attached"), "{first}");
    assert!(first.contains("[image image/png]"), "{first}");
    assert!(!first.contains(secret_b64), "{first}");
}

#[test]
fn cached_fold_plan_and_digests_match_across_growing_and_mutated_history() {
    let st = State::new("refactor", "");
    let strategy = Folded {
        budget_tokens: 1_200,
    };

    let mut h = vec![Message::User("Begin. refactor".into())];
    for i in 1..=35 {
        h.push(Message::Assistant(format!("step {i}")));
        h.push(call(i));
        h.push(result(i, &"z".repeat(450)));

        let (expected_built, expected_folds) = strategy.build_with_folds_uncached(&h);
        let plan_only = strategy.folds(&h);
        let built_only = strategy.build(&st, &h);
        let (built_combined, plan_combined) = strategy.build_with_folds(&st, &h);

        assert_eq!(plan_only, expected_folds, "plan mismatch at i={i}");
        assert_eq!(built_only, expected_built, "build mismatch at i={i}");
        assert_eq!(
            plan_combined, expected_folds,
            "combined plan mismatch at i={i}"
        );
        assert_eq!(
            built_combined, expected_built,
            "combined build mismatch at i={i}"
        );
        assert_eq!(
            digests(&built_combined).len(),
            plan_combined.len(),
            "digest count mismatch at i={i}"
        );
    }

    let before_mutation = strategy.build(&st, &h);
    let mut mutated = h.clone();
    mutated[2] = Message::ToolCall {
        id: "c1".into(),
        name: "read".into(),
        arguments: serde_json::json!({"path": "mutated_file.rs"}),
        signature: Some("sig1".into()),
    };
    let (expected_mutated_built, expected_mutated_folds) =
        strategy.build_with_folds_uncached(&mutated);
    let (after_mutation, after_mutation_folds) = strategy.build_with_folds(&st, &mutated);
    assert_eq!(after_mutation, expected_mutated_built);
    assert_eq!(after_mutation_folds, expected_mutated_folds);
    assert_eq!(strategy.folds(&mutated), expected_mutated_folds);
    assert_eq!(strategy.build(&st, &mutated), expected_mutated_built);
    assert_ne!(before_mutation, after_mutation);
    let mutated_digests = digests(&after_mutation);
    assert!(
        mutated_digests
            .iter()
            .any(|d| d.contains("mutated_file.rs")),
        "expected mutated file in refreshed digest: {mutated_digests:?}"
    );

    let rewound = &h[..25];
    let (expected_rewound_built, expected_rewound_folds) =
        strategy.build_with_folds_uncached(rewound);
    let (rewound_built, rewound_folds) = strategy.build_with_folds(&st, rewound);
    assert_eq!(rewound_built, expected_rewound_built);
    assert_eq!(rewound_folds, expected_rewound_folds);
    assert_eq!(strategy.folds(rewound), expected_rewound_folds);
    assert_eq!(strategy.build(&st, rewound), expected_rewound_built);

    let shared_opening = Message::User("Begin. shared".into());
    let shared_reply = Message::Assistant("initial shared step".into());
    let mut session_a = vec![shared_opening.clone(), shared_reply.clone()];
    let mut session_b = vec![shared_opening, shared_reply];
    for i in 1..=25 {
        session_a.push(Message::Assistant(format!("session A step {i}")));
        session_a.push(call(i));
        session_a.push(result(i, &"a".repeat(450)));

        session_b.push(Message::Assistant(format!("session B step {i}")));
        session_b.push(call(100 + i));
        session_b.push(result(100 + i, &"b".repeat(450)));

        let (exp_a_built, exp_a_folds) = strategy.build_with_folds_uncached(&session_a);
        let (a_built, a_folds) = strategy.build_with_folds(&st, &session_a);
        assert_eq!(a_built, exp_a_built, "session A build mismatch at i={i}");
        assert_eq!(a_folds, exp_a_folds, "session A folds mismatch at i={i}");
        assert_eq!(strategy.folds(&session_a), exp_a_folds);
        assert_eq!(strategy.build(&st, &session_a), exp_a_built);

        let (exp_b_built, exp_b_folds) = strategy.build_with_folds_uncached(&session_b);
        let (b_built, b_folds) = strategy.build_with_folds(&st, &session_b);
        assert_eq!(b_built, exp_b_built, "session B build mismatch at i={i}");
        assert_eq!(b_folds, exp_b_folds, "session B folds mismatch at i={i}");
        assert_eq!(strategy.folds(&session_b), exp_b_folds);
        assert_eq!(strategy.build(&st, &session_b), exp_b_built);
    }
}

#[test]
fn approx_tokens_and_digest_handle_tool_result_images() {
    use blyte_provider::ImagePart;

    let secret_b64 = "SECRETTOOLSCREENSHOTBASE64DATA9876543210";
    let tool_msg = Message::ToolResult {
        id: "c1".into(),
        name: "browser_screenshot".into(),
        content: "captured viewport".into(),
        is_error: false,
        images: vec![
            ImagePart::new("image/png", secret_b64),
            ImagePart::new("image/webp", secret_b64),
        ],
    };
    assert_eq!(
        blyte_agent::context::approx_tokens(&tool_msg),
        "captured viewport".len() / 4 + 2 * IMAGE_TOKEN_ESTIMATE
    );

    let st = State::new("inspect ui", "");
    let mut h = vec![
        Message::User("Begin. inspect ui".into()),
        Message::ToolCall {
            id: "c0".into(),
            name: "browser_screenshot".into(),
            arguments: json!({"url": "https://example.com"}),
            signature: None,
        },
        Message::ToolResult {
            id: "c0".into(),
            name: "browser_screenshot".into(),
            content: "captured viewport".into(),
            is_error: false,
            images: vec![ImagePart::new("image/png", secret_b64)],
        },
    ];
    for i in 1..=20 {
        h.push(Message::Assistant(format!("checking thing{i}")));
        h.push(call(i));
        h.push(result(i, &"x".repeat(400)));
    }
    let out = Folded {
        budget_tokens: 1_500,
    }
    .build(&st, &h);
    let all_digests = digests(&out);
    assert!(!all_digests.is_empty(), "expected at least one fold");
    let first = &all_digests[0];
    assert!(first.contains("browser_screenshot"), "{first}");
    assert!(first.contains("[1 image(s)]"), "{first}");
    assert!(!first.contains(secret_b64), "{first}");
}
