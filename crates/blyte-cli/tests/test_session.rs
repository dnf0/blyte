use std::collections::{BTreeSet, VecDeque};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::approval::{Approval, Approver};
use blyte_cli::session::{
    AnswerError, ApprovalAnswer, Attachment, Entry, EntryBody, PromptRunner, Session,
};

const WAIT: Duration = Duration::from_secs(30);

enum ScriptAction {
    Ok(Vec<EntryBody>),
    Err {
        emit: Vec<EntryBody>,
        message: String,
    },
    Panic {
        emit: Vec<EntryBody>,
        message: String,
    },
    Block {
        entered: mpsc::Sender<()>,
        release: mpsc::Receiver<()>,
        emit: Vec<EntryBody>,
    },
}

struct RecordedCall {
    prompt: String,
    model: String,
}

struct ScriptedRunner {
    actions: VecDeque<ScriptAction>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
    dropped: Option<mpsc::Sender<()>>,
}

impl ScriptedRunner {
    fn new(actions: Vec<ScriptAction>) -> (Self, Arc<Mutex<Vec<RecordedCall>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Self {
            actions: actions.into(),
            calls: Arc::clone(&calls),
            dropped: None,
        };
        (runner, calls)
    }

    fn with_drop_signal(
        actions: Vec<ScriptAction>,
        dropped: mpsc::Sender<()>,
    ) -> (Self, Arc<Mutex<Vec<RecordedCall>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Self {
            actions: actions.into(),
            calls: Arc::clone(&calls),
            dropped: Some(dropped),
        };
        (runner, calls)
    }
}

impl Drop for ScriptedRunner {
    fn drop(&mut self) {
        if let Some(tx) = self.dropped.take() {
            let _ = tx.send(());
        }
    }
}

impl PromptRunner for ScriptedRunner {
    fn run(
        &mut self,
        prompt: &str,
        model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.calls.lock().unwrap().push(RecordedCall {
            prompt: prompt.to_string(),
            model: model.to_string(),
        });
        match self
            .actions
            .pop_front()
            .unwrap_or(ScriptAction::Ok(Vec::new()))
        {
            ScriptAction::Ok(entries) => {
                for body in entries {
                    emit(body);
                }
                Ok(())
            }
            ScriptAction::Err {
                emit: entries,
                message,
            } => {
                for body in entries {
                    emit(body);
                }
                Err(message)
            }
            ScriptAction::Panic {
                emit: entries,
                message,
            } => {
                for body in entries {
                    emit(body);
                }
                panic!("{}", message);
            }
            ScriptAction::Block {
                entered,
                release,
                emit: entries,
            } => {
                let _ = entered.send(());
                let _ = release.recv();
                for body in entries {
                    emit(body);
                }
                Ok(())
            }
        }
    }
}

fn wait_for_entries(session: &Session, expected_count: usize) -> Vec<Entry> {
    let deadline = Instant::now() + WAIT;
    let mut all = Vec::new();
    while all.len() < expected_count {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for {expected_count} entries, got {}: {:?}",
            all.len(),
            all
        );
        let after = all.last().map(|e: &Entry| e.seq).unwrap_or(0);
        let more = session.entries_after(after, remaining);
        all.extend(more);
    }
    all
}

#[test]
fn entries_are_numbered_without_gaps() {
    fn assert_handle_traits<T: Clone + Send + Sync>() {}
    assert_handle_traits::<Session>();

    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![
        EntryBody::Turn {
            n: 1,
            text: "Checking the repository".into(),
            input_tokens: 120,
            output_tokens: 45,
            cost_usd: Some(0.01),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
        EntryBody::ToolStarted {
            name: "read".into(),
            input: "Cargo.toml".into(),
        },
        EntryBody::ToolFinished {
            name: "read".into(),
            summary: "ok (20 lines)".into(),
            is_error: false,
            attachments: Vec::new(),
        },
    ])]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    let seq = session.submit("hello", Vec::new()).unwrap();
    assert_eq!(seq, 1);

    let entries = wait_for_entries(&session, 5);
    assert_eq!(entries.len(), 5);
    let seqs: Vec<u64> = entries.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5]);
    assert!(entries.iter().all(|e| e.ts > 0));

    assert!(matches!(
        entries[0].body,
        EntryBody::UserMessage {
            ref text,
            ref reports,
            queued: false,
            ..
        } if text == "hello" && reports.is_empty()
    ));
    assert!(matches!(entries[1].body, EntryBody::Turn { n: 1, .. }));
    assert!(matches!(entries[2].body, EntryBody::ToolStarted { .. }));
    assert!(matches!(entries[3].body, EntryBody::ToolFinished { .. }));
    assert!(matches!(
        entries[4].body,
        EntryBody::Idle {
            turns: 1,
            cost_usd: Some(c),
            ..
        } if (c - 0.01).abs() < 1e-12
    ));
}

#[test]
fn entry_json_shape() {
    let entry = Entry {
        seq: 7,
        ts: 1_700_000_000,
        body: EntryBody::Turn {
            n: 2,
            text: "done".into(),
            input_tokens: 300,
            output_tokens: 50,
            cost_usd: Some(0.0025),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
    };
    let val = serde_json::to_value(&entry).unwrap();
    let obj = val.as_object().unwrap();
    let keys: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = [
        "seq",
        "ts",
        "kind",
        "n",
        "text",
        "input_tokens",
        "output_tokens",
        "cost_usd",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);
    assert_eq!(obj.get("kind").unwrap(), "turn");
    assert_eq!(obj.get("seq").unwrap(), 7);
    assert_eq!(obj.get("ts").unwrap(), 1_700_000_000);
    assert_eq!(obj.get("n").unwrap(), 2);
    assert_eq!(obj.get("text").unwrap(), "done");
    assert_eq!(obj.get("input_tokens").unwrap(), 300);
    assert_eq!(obj.get("output_tokens").unwrap(), 50);
    assert_eq!(obj.get("cost_usd").unwrap(), 0.0025);
}

#[test]
fn messages_sent_while_busy_run_in_order() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Block {
            entered: entered_tx,
            release: release_rx,
            emit: Vec::new(),
        },
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    let s1 = session.submit("first", Vec::new()).unwrap();
    assert_eq!(s1, 1);

    entered_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for runner to enter");

    let s2 = session.submit("second", Vec::new()).unwrap();
    let s3 = session.submit("third", Vec::new()).unwrap();
    assert_eq!(s2, 2);
    assert_eq!(s3, 3);

    let mid_info = session.info();
    assert!(mid_info.busy);
    assert_eq!(mid_info.queued, 2);

    let early = session.entries_after(0, Duration::ZERO);
    assert_eq!(early.len(), 3);
    assert!(matches!(
        early[0].body,
        EntryBody::UserMessage { queued: false, .. }
    ));
    assert!(matches!(
        early[1].body,
        EntryBody::UserMessage { queued: true, .. }
    ));
    assert!(matches!(
        early[2].body,
        EntryBody::UserMessage { queued: true, .. }
    ));

    release_tx.send(()).unwrap();

    let all = wait_for_entries(&session, 6);
    assert_eq!(all.len(), 6);
    let idle_count = all
        .iter()
        .filter(|e| matches!(e.body, EntryBody::Idle { .. }))
        .count();
    assert_eq!(idle_count, 3);

    let final_info = session.info();
    assert!(!final_info.busy);
    assert_eq!(final_info.queued, 0);
    assert_eq!(final_info.last_seq, 6);

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(recorded, vec!["first", "second", "third"]);
}

#[test]
fn blank_message_is_refused() {
    let (runner, calls) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    assert_eq!(
        session.submit("", Vec::new()),
        Err("a message needs text".to_string())
    );
    assert_eq!(
        session.submit("   \n\t  ", Vec::new()),
        Err("a message needs text".to_string())
    );
    assert_eq!(session.info().last_seq, 0);
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn attachments_are_appended_to_the_prompt() {
    let (runner, calls) = ScriptedRunner::new(vec![ScriptAction::Ok(Vec::new())]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    session
        .submit(
            "Compare these",
            vec![
                Attachment {
                    run: "run-01".into(),
                    text: "Findings A".into(),
                },
                Attachment {
                    run: "run-02".into(),
                    text: "Findings B".into(),
                },
            ],
        )
        .unwrap();

    let entries = wait_for_entries(&session, 2);
    assert!(matches!(
        &entries[0].body,
        EntryBody::UserMessage { text, reports, queued: false, .. }
            if text == "Compare these" && reports == &vec!["run-01".to_string(), "run-02".to_string()]
    ));

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].prompt,
        "Compare these\n\nResearch report run-01:\nFindings A\n\nResearch report run-02:\nFindings B"
    );
}

#[test]
fn runner_error_becomes_error_then_idle() {
    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Err {
        emit: vec![EntryBody::Turn {
            n: 1,
            text: "attempt".into(),
            input_tokens: 10,
            output_tokens: 5,
            cost_usd: Some(0.005),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }],
        message: "provider returned 503".into(),
    }]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("try it", Vec::new()).unwrap();

    let entries = wait_for_entries(&session, 4);
    assert!(matches!(entries[0].body, EntryBody::UserMessage { .. }));
    assert!(matches!(entries[1].body, EntryBody::Turn { n: 1, .. }));
    assert_eq!(
        entries[2].body,
        EntryBody::Error {
            message: "provider returned 503".into()
        }
    );
    assert!(matches!(
        entries[3].body,
        EntryBody::Idle {
            turns: 1,
            cost_usd: Some(c),
            ..
        } if (c - 0.005).abs() < 1e-12
    ));
}

#[test]
fn runner_panic_becomes_error_then_idle_and_the_next_prompt_runs() {
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Panic {
            emit: Vec::new(),
            message: "unexpected boom".into(),
        },
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "recovered".into(),
            input_tokens: 20,
            output_tokens: 10,
            cost_usd: Some(0.002),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }]),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("crash", Vec::new()).unwrap();
    let after_first = wait_for_entries(&session, 3);
    assert_eq!(
        after_first[1].body,
        EntryBody::Error {
            message: "unexpected boom".into()
        }
    );
    assert!(matches!(
        after_first[2].body,
        EntryBody::Idle { turns: 0, .. }
    ));

    session.submit("next", Vec::new()).unwrap();
    let all = wait_for_entries(&session, 6);
    assert!(matches!(
        all[3].body,
        EntryBody::UserMessage { ref text, .. } if text == "next"
    ));
    assert!(matches!(
        all[4].body,
        EntryBody::Turn { ref text, .. } if text == "recovered"
    ));
    assert!(matches!(
        all[5].body,
        EntryBody::Idle {
            turns: 1,
            cost_usd: Some(c),
            ..
        } if (c - 0.002).abs() < 1e-12
    ));

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(recorded, vec!["crash", "next"]);
}

#[test]
fn entries_after_waits_for_a_new_entry() {
    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(Vec::new())]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let empty_start = Instant::now();
    let empty = session.entries_after(0, Duration::from_millis(300));
    let empty_elapsed = empty_start.elapsed();
    assert!(empty.is_empty());
    assert!(
        empty_elapsed >= Duration::from_millis(300),
        "expected >= 300ms wait, got {:?}",
        empty_elapsed
    );

    let last_seq = session.info().last_seq;
    let submitter = session.clone();
    let handle = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(200));
        submitter.submit("wake up", Vec::new()).unwrap();
    });

    let wait_start = Instant::now();
    let received = session.entries_after(last_seq, WAIT);
    let wait_elapsed = wait_start.elapsed();
    handle.join().unwrap();

    assert!(!received.is_empty());
    assert!(
        wait_elapsed < Duration::from_secs(15),
        "expected wakeup well before {WAIT:?} timeout, got {wait_elapsed:?}"
    );
    assert!(matches!(
        received[0].body,
        EntryBody::UserMessage { ref text, .. } if text == "wake up"
    ));
}

#[test]
fn idle_sums_turn_costs() {
    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![
        EntryBody::Turn {
            n: 1,
            text: "one".into(),
            input_tokens: 100,
            output_tokens: 50,
            cost_usd: Some(0.0125),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
        EntryBody::Turn {
            n: 2,
            text: "two".into(),
            input_tokens: 200,
            output_tokens: 75,
            cost_usd: Some(0.0275),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
    ])]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("sum costs", Vec::new()).unwrap();

    let entries = wait_for_entries(&session, 4);
    match entries[3].body {
        EntryBody::Idle {
            turns,
            cost_usd: Some(total),
            ..
        } => {
            assert_eq!(turns, 2);
            assert!((total - 0.04).abs() < 1e-12, "got {total}");
        }
        ref other => panic!("expected Idle with summed cost, got {other:?}"),
    }
}

#[test]
fn idle_cost_is_none_when_a_turn_has_no_price() {
    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![
        EntryBody::Turn {
            n: 1,
            text: "priced".into(),
            input_tokens: 100,
            output_tokens: 50,
            cost_usd: Some(0.01),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
        EntryBody::Turn {
            n: 2,
            text: "unpriced".into(),
            input_tokens: 100,
            output_tokens: 50,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
    ])]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("missing price", Vec::new()).unwrap();

    let entries = wait_for_entries(&session, 4);
    assert!(matches!(
        entries[3].body,
        EntryBody::Idle {
            turns: 2,
            cost_usd: None,
            ..
        }
    ));
}

#[test]
fn set_effort_rules() {
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let info0 = session.info();
    assert_eq!(info0.model, "gemini-4-neon");
    assert_eq!(info0.effort, None);
    assert!(info0.effort_supported);

    session.set_effort(Some("high")).unwrap();
    let info1 = session.info();
    assert_eq!(info1.model, "gemini-4-neon");
    assert_eq!(info1.effort.as_deref(), Some("high"));
    assert!(info1.effort_supported);

    let after_high = session.entries_after(0, Duration::ZERO);
    assert_eq!(after_high.len(), 1);
    assert_eq!(
        after_high[0].body,
        EntryBody::EffortChanged {
            effort: Some("high".into())
        }
    );

    session.submit("with high", Vec::new()).unwrap();
    wait_for_entries(&session, 3);

    session.set_effort(None).unwrap();
    let info2 = session.info();
    assert_eq!(info2.model, "gemini-4-neon");
    assert_eq!(info2.effort, None);
    assert!(info2.effort_supported);

    let after_none = session.entries_after(3, Duration::ZERO);
    assert_eq!(after_none.len(), 1);
    assert_eq!(
        after_none[0].body,
        EntryBody::EffortChanged { effort: None }
    );

    session.submit("without effort", Vec::new()).unwrap();
    wait_for_entries(&session, 6);

    let models_seen: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.model.clone())
        .collect();
    assert_eq!(models_seen, vec!["gemini-4-neon-high", "gemini-4-neon"]);

    assert_eq!(
        session.set_effort(Some("turbo")),
        Err("effort must be low, medium or high".to_string())
    );

    let (anth_runner, _) = ScriptedRunner::new(Vec::new());
    let anth_session = Session::start(Box::new(anth_runner), "claude-sonnet-4-6".into());
    assert!(!anth_session.info().effort_supported);
    assert_eq!(
        anth_session.set_effort(Some("high")),
        Err("claude-sonnet-4-6 does not take an effort setting".to_string())
    );
    assert_eq!(
        anth_session.set_effort(Some("xhigh")),
        Err("effort must be low, medium or high".to_string())
    );
}

#[test]
fn set_model_keeps_or_drops_effort() {
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    assert!(session.set_model("   ").is_err());

    session.set_effort(Some("medium")).unwrap();
    session.set_model("gemini-4-argon").unwrap();

    let kept_info = session.info();
    assert_eq!(kept_info.model, "gemini-4-argon");
    assert_eq!(kept_info.effort.as_deref(), Some("medium"));
    assert!(kept_info.effort_supported);

    let entries_after_keep = session.entries_after(0, Duration::ZERO);
    assert_eq!(entries_after_keep.len(), 2);
    assert_eq!(
        entries_after_keep[1].body,
        EntryBody::ModelChanged {
            model: "gemini-4-argon".into()
        }
    );

    session.submit("prompt 1", Vec::new()).unwrap();
    wait_for_entries(&session, 4);

    session.set_model("claude-sonnet-4-6").unwrap();
    let dropped_info = session.info();
    assert_eq!(dropped_info.model, "claude-sonnet-4-6");
    assert_eq!(dropped_info.effort, None);
    assert!(!dropped_info.effort_supported);

    let entries_after_drop = session.entries_after(4, Duration::ZERO);
    assert_eq!(entries_after_drop.len(), 2);
    assert_eq!(
        entries_after_drop[0].body,
        EntryBody::ModelChanged {
            model: "claude-sonnet-4-6".into()
        }
    );
    assert_eq!(
        entries_after_drop[1].body,
        EntryBody::EffortChanged { effort: None }
    );

    session.submit("prompt 2", Vec::new()).unwrap();
    wait_for_entries(&session, 8);

    let models_seen: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.model.clone())
        .collect();
    assert_eq!(
        models_seen,
        vec!["gemini-4-argon-medium", "claude-sonnet-4-6"]
    );
}

#[test]
fn decision_with_a_message_submits_it() {
    let (runner, calls) = ScriptedRunner::new(vec![ScriptAction::Ok(Vec::new())]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let seq_without = session
        .record_decision("run-1", "accept", Some("looks good"), None)
        .unwrap();
    assert_eq!(seq_without, 1);

    let only_decision = session.entries_after(0, Duration::ZERO);
    assert_eq!(only_decision.len(), 1);
    assert_eq!(
        only_decision[0].body,
        EntryBody::Decision {
            run: "run-1".into(),
            action: "accept".into(),
            note: Some("looks good".into()),
        }
    );
    assert!(calls.lock().unwrap().is_empty());

    let seq_with = session
        .record_decision(
            "run-2",
            "send_back",
            Some("missing edge case"),
            Some("Please address missing edge case in run-2"),
        )
        .unwrap();
    assert_eq!(seq_with, 2);

    let all = wait_for_entries(&session, 4);
    assert_eq!(
        all[1].body,
        EntryBody::Decision {
            run: "run-2".into(),
            action: "send_back".into(),
            note: Some("missing edge case".into()),
        }
    );
    assert!(matches!(
        &all[2].body,
        EntryBody::UserMessage { text, reports, queued: false, .. }
            if text == "Please address missing edge case in run-2" && reports.is_empty()
    ));
    assert!(matches!(all[3].body, EntryBody::Idle { .. }));

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].prompt,
        "Please address missing edge case in run-2"
    );
}

#[test]
fn dropping_last_handle_stops_worker_after_prompt_in_progress() {
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (dropped_tx, dropped_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::with_drop_signal(
        vec![
            ScriptAction::Block {
                entered: entered_tx,
                release: release_rx,
                emit: Vec::new(),
            },
            ScriptAction::Ok(Vec::new()),
        ],
        dropped_tx,
    );

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    let clone = session.clone();
    session.submit("in progress", Vec::new()).unwrap();
    entered_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for runner to enter");
    session.submit("queued after drop", Vec::new()).unwrap();

    drop(session);
    assert!(dropped_rx.recv_timeout(Duration::from_millis(100)).is_err());

    drop(clone);
    assert!(dropped_rx.recv_timeout(Duration::from_millis(100)).is_err());

    release_tx.send(()).unwrap();
    dropped_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for runner to drop");

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(recorded, vec!["in progress"]);
}

#[test]
fn approval_ask_blocks_until_answered_yes_and_no() {
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let approver = session.approver();
    let (done_tx, done_rx) = mpsc::channel();
    let cmd1 = "git push origin main && echo '<script>alert(1)</script>'";
    let reason1 = "publish verified commits";
    let t1 = std::thread::spawn(move || {
        let decision = approver.ask(cmd1, reason1);
        let _ = done_tx.send(decision);
    });

    let req1_entries = wait_for_entries(&session, 1);
    let id1 = match &req1_entries[0].body {
        EntryBody::ApprovalRequested {
            id,
            command,
            reason,
        } => {
            assert_eq!(command, cmd1);
            assert_eq!(reason, reason1);
            id.clone()
        }
        other => panic!("expected ApprovalRequested, got {other:?}"),
    };

    assert!(done_rx.recv_timeout(Duration::from_millis(120)).is_err());

    let ans1_seq = session.answer_approval(&id1, ApprovalAnswer::Yes).unwrap();
    assert_eq!(ans1_seq, 2);
    let outcome1 = done_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for first approval outcome");
    assert_eq!(outcome1, Approval::Approved);
    t1.join().unwrap();

    let after_ans1 = wait_for_entries(&session, 2);
    assert_eq!(
        after_ans1[1].body,
        EntryBody::ApprovalAnswered {
            id: id1.clone(),
            command: cmd1.to_string(),
            answer: "yes".to_string(),
        }
    );

    let approver2 = session.approver();
    let (done2_tx, done2_rx) = mpsc::channel();
    let t2 = std::thread::spawn(move || {
        let decision = approver2.ask(cmd1, "run a second time");
        let _ = done2_tx.send(decision);
    });

    let req2_entries = wait_for_entries(&session, 3);
    let id2 = match &req2_entries[2].body {
        EntryBody::ApprovalRequested {
            id,
            command,
            reason,
        } => {
            assert_ne!(id, &id1);
            assert_eq!(command, cmd1);
            assert_eq!(reason, "run a second time");
            id.clone()
        }
        other => panic!("expected second ApprovalRequested, got {other:?}"),
    };

    assert!(done2_rx.recv_timeout(Duration::from_millis(120)).is_err());

    let ans2_seq = session.answer_approval(&id2, ApprovalAnswer::No).unwrap();
    assert_eq!(ans2_seq, 4);
    let outcome2 = done2_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for second approval outcome");
    assert_eq!(outcome2, Approval::Denied);
    t2.join().unwrap();

    let all = wait_for_entries(&session, 4);
    assert_eq!(
        all[3].body,
        EntryBody::ApprovalAnswered {
            id: id2,
            command: cmd1.to_string(),
            answer: "no".to_string(),
        }
    );
}

#[test]
fn approval_stop_run_and_shutdown_give_denied() {
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let approver = session.approver();
    let (done_tx, done_rx) = mpsc::channel();
    let t1 = std::thread::spawn(move || {
        let _ = done_tx.send(approver.ask("rm -rf /tmp/demo", "clean up"));
    });

    let entries = wait_for_entries(&session, 1);
    let id = match &entries[0].body {
        EntryBody::ApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected ApprovalRequested, got {other:?}"),
    };

    assert!(done_rx.recv_timeout(Duration::from_millis(80)).is_err());

    session.stop_run();
    assert_eq!(
        done_rx
            .recv_timeout(WAIT)
            .expect("timed out waiting for approval denial on stop_run"),
        Approval::Denied
    );
    t1.join().unwrap();

    let after_stop = wait_for_entries(&session, 2);
    assert_eq!(
        after_stop[1].body,
        EntryBody::ApprovalAnswered {
            id: id.clone(),
            command: "rm -rf /tmp/demo".to_string(),
            answer: "no".to_string(),
        }
    );
    assert_eq!(
        session.answer_approval(&id, ApprovalAnswer::Yes),
        Err(AnswerError::AlreadyAnswered)
    );

    let approver_shutdown = session.approver();
    let (shutdown_tx, shutdown_rx) = mpsc::channel();
    let t2 = std::thread::spawn(move || {
        let _ = shutdown_tx.send(approver_shutdown.ask("curl https://example.com", "fetch"));
    });

    wait_for_entries(&session, 3);
    assert!(shutdown_rx.recv_timeout(Duration::from_millis(80)).is_err());

    drop(session);
    assert_eq!(
        shutdown_rx
            .recv_timeout(WAIT)
            .expect("timed out waiting for approval denial on session drop"),
        Approval::Denied
    );
    t2.join().unwrap();
}

#[test]
fn approval_second_answer_refused_and_first_stands() {
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    assert_eq!(
        session.answer_approval("no-such-id", ApprovalAnswer::Yes),
        Err(AnswerError::NotFound)
    );

    let approver = session.approver();
    let (done_tx, done_rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let _ = done_tx.send(approver.ask("cargo publish --dry-run", "check package"));
    });

    let entries = wait_for_entries(&session, 1);
    let id = match &entries[0].body {
        EntryBody::ApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected ApprovalRequested, got {other:?}"),
    };

    assert_eq!(session.answer_approval(&id, ApprovalAnswer::Yes), Ok(2));
    assert_eq!(
        session.answer_approval(&id, ApprovalAnswer::No),
        Err(AnswerError::AlreadyAnswered)
    );
    assert_eq!(
        done_rx
            .recv_timeout(WAIT)
            .expect("timed out waiting for approval outcome"),
        Approval::Approved
    );
    t.join().unwrap();

    let all = session.entries_after(0, Duration::ZERO);
    assert_eq!(all.len(), 2);
    assert_eq!(
        all[1].body,
        EntryBody::ApprovalAnswered {
            id,
            command: "cargo publish --dry-run".to_string(),
            answer: "yes".to_string(),
        }
    );
}

static GLOBAL_POLICY_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn approval_allow_file_rule_never_creates_pending_approval() {
    struct EnvAndApprovalGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for EnvAndApprovalGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let allow_path = xdg.path().join("blyte").join("allow-unsandboxed");
    std::fs::create_dir_all(allow_path.parent().unwrap()).unwrap();
    std::fs::write(&allow_path, "echo allowed\n").unwrap();

    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = EnvAndApprovalGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: root.path().to_path_buf(),
        sandbox: "on".to_string(),
        ..Default::default()
    };
    let _agent_runner = blyte_cli::session::AgentRunner::new(&cfg, session.approver());

    let shell = blyte_agent::shell::LocalShell::new();
    let fs = blyte_agent::fs::LocalFs;

    let allowed_out = blyte_agent::tools::execute(
        root.path(),
        &shell,
        &fs,
        "bash",
        &serde_json::json!({
            "command": "echo allowed by file",
            "unsandboxed": true,
            "reason": "covered by allow file",
        }),
    );
    assert!(!allowed_out.is_error, "{}", allowed_out.content);
    assert!(allowed_out.content.contains("allowed by file"));
    assert!(
        session.entries_after(0, Duration::ZERO).is_empty(),
        "allow-file command must not create a pending approval"
    );

    let session_for_answer = session.clone();
    let answer_thread = std::thread::spawn(move || {
        let requested = wait_for_entries(&session_for_answer, 1);
        let id = match &requested[0].body {
            EntryBody::ApprovalRequested {
                id,
                command,
                reason,
            } => {
                assert_eq!(command, "echo needs_manual_approval");
                assert_eq!(reason, "not covered by allow file");
                id.clone()
            }
            other => panic!("expected ApprovalRequested, got {other:?}"),
        };
        session_for_answer
            .answer_approval(&id, ApprovalAnswer::Yes)
            .unwrap();
    });

    let asked_out = blyte_agent::tools::execute(
        root.path(),
        &shell,
        &fs,
        "bash",
        &serde_json::json!({
            "command": "echo needs_manual_approval",
            "unsandboxed": true,
            "reason": "not covered by allow file",
        }),
    );
    answer_thread.join().unwrap();
    assert!(!asked_out.is_error, "{}", asked_out.content);
    assert!(asked_out.content.contains("needs_manual_approval"));

    let entries = session.entries_after(0, Duration::ZERO);
    assert_eq!(entries.len(), 2);
    assert!(matches!(
        &entries[0].body,
        EntryBody::ApprovalRequested { command, .. } if command == "echo needs_manual_approval"
    ));
    assert!(matches!(
        &entries[1].body,
        EntryBody::ApprovalAnswered { command, answer, .. }
            if command == "echo needs_manual_approval" && answer == "yes"
    ));
}

#[test]
fn agent_runner_run_keeps_surface_approver_instead_of_tty() {
    struct PolicyGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for PolicyGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp_base = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(tmp_base).unwrap();
    let root = tempfile::tempdir_in(tmp_base).unwrap();
    let xdg = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(root.path())
        .status()
        .unwrap()
        .success());

    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = PolicyGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: root.path().to_path_buf(),
        sandbox: "on".to_string(),
        ..Default::default()
    };
    let mut agent_runner = blyte_cli::session::AgentRunner::new(&cfg, session.approver());
    let _ = agent_runner.run("hello", "unknown-model-for-test", &|_| {});

    let shell = blyte_agent::shell::LocalShell::new();
    let fs = blyte_agent::fs::LocalFs;

    let session_yes = session.clone();
    let answer_yes = std::thread::spawn(move || {
        let requested = wait_for_entries(&session_yes, 1);
        let id = match &requested[0].body {
            EntryBody::ApprovalRequested {
                id,
                command,
                reason,
            } => {
                assert!(command.starts_with("write "), "{command}");
                assert!(command.ends_with("src/outside.rs"), "{command}");
                assert!(
                    reason.contains("outside the directories this conversation may write"),
                    "{reason}"
                );
                id.clone()
            }
            other => panic!("expected ApprovalRequested on surface, got {other:?}"),
        };
        session_yes
            .answer_approval(&id, ApprovalAnswer::Yes)
            .unwrap();
    });

    let approved_out = blyte_agent::tools::execute(
        root.path(),
        &shell,
        &fs,
        "write",
        &serde_json::json!({
            "path": "src/outside.rs",
            "content": "approved\n",
        }),
    );
    answer_yes.join().unwrap();
    assert!(!approved_out.is_error, "{}", approved_out.content);
    assert_eq!(
        std::fs::read_to_string(root.path().join("src/outside.rs")).unwrap(),
        "approved\n"
    );

    let session_no = session.clone();
    let answer_no = std::thread::spawn(move || {
        let requested = wait_for_entries(&session_no, 3);
        let id = match &requested[2].body {
            EntryBody::ApprovalRequested { id, command, .. } => {
                assert!(command.ends_with("src/denied.rs"), "{command}");
                id.clone()
            }
            other => panic!("expected ApprovalRequested on surface, got {other:?}"),
        };
        session_no.answer_approval(&id, ApprovalAnswer::No).unwrap();
    });

    let denied_out = blyte_agent::tools::execute(
        root.path(),
        &shell,
        &fs,
        "write",
        &serde_json::json!({
            "path": "src/denied.rs",
            "content": "denied\n",
        }),
    );
    answer_no.join().unwrap();
    assert!(denied_out.is_error, "{}", denied_out.content);
    assert!(!root.path().join("src/denied.rs").exists());
}

#[test]
fn entries_are_written_as_they_are_pushed() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("sessions").join("entries.jsonl");

    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![
        EntryBody::Turn {
            n: 1,
            text: "working".into(),
            input_tokens: 100,
            output_tokens: 40,
            cost_usd: Some(0.004),
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        },
        EntryBody::ToolStarted {
            name: "read".into(),
            input: "README.md".into(),
        },
        EntryBody::ToolFinished {
            name: "read".into(),
            summary: "ok".into(),
            is_error: false,
            attachments: Vec::new(),
        },
    ])]);

    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner)
    })
    .unwrap();

    let reader_session = session.clone();
    let reader_log = log_path.clone();
    let reader = std::thread::spawn(move || {
        let mut after = 0u64;
        let mut seen = Vec::new();
        let deadline = Instant::now() + WAIT;
        while seen.len() < 6 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out; seen={seen:?}");
            let batch = reader_session.entries_after(after, remaining);
            if batch.is_empty() {
                continue;
            }
            let disk = std::fs::read_to_string(&reader_log).unwrap();
            let disk_entries: Vec<Entry> = disk
                .lines()
                .map(|line| serde_json::from_str::<Entry>(line).unwrap())
                .collect();
            for entry in batch {
                assert!(
                    disk_entries.iter().any(|d| d == &entry),
                    "entry seq {} returned by entries_after before it was flushed to disk",
                    entry.seq
                );
                after = entry.seq;
                seen.push(entry);
            }
        }
        seen
    });

    session.submit("hello", Vec::new()).unwrap();
    session.record_error("side note");

    let seen = reader.join().unwrap();
    assert_eq!(seen.len(), 6);
    let final_disk = std::fs::read_to_string(&log_path).unwrap();
    let parsed: Vec<Entry> = final_disk
        .lines()
        .map(|l| serde_json::from_str::<Entry>(l).unwrap())
        .collect();
    assert_eq!(parsed, seen);
}

#[test]
fn a_restart_loads_entries_and_continues_numbering() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let (runner1, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![EntryBody::Turn {
        n: 1,
        text: "first reply".into(),
        input_tokens: 50,
        output_tokens: 20,
        cost_usd: Some(0.001),
        cached_tokens: None,
        thinking_tokens: None,
        first_event_ms: None,
        first_output_ms: None,
        total_ms: None,
        retries: None,
        retry_wait_ms: None,
    }])]);
    let session1 = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner1)
    })
    .unwrap();
    session1.submit("before restart", Vec::new()).unwrap();
    let before = wait_for_entries(&session1, 3);
    assert_eq!(
        before.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3]
    );
    drop(session1);

    let (runner2, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![EntryBody::Turn {
        n: 1,
        text: "after reply".into(),
        input_tokens: 60,
        output_tokens: 25,
        cost_usd: Some(0.002),
        cached_tokens: None,
        thinking_tokens: None,
        first_event_ms: None,
        first_output_ms: None,
        total_ms: None,
        retries: None,
        retry_wait_ms: None,
    }])]);
    let session2 = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner2)
    })
    .unwrap();

    let loaded = session2.entries_after(0, Duration::ZERO);
    assert_eq!(loaded.len(), 4);
    assert_eq!(&loaded[..3], &before[..]);
    assert_eq!(loaded[3].seq, 4);
    assert_eq!(
        loaded[3].body,
        EntryBody::Error {
            message: blyte_cli::session::RESTART_NOTICE_TEXT.to_string(),
        }
    );
    assert_eq!(session2.info().last_seq, 4);

    let next_seq = session2.submit("after restart", Vec::new()).unwrap();
    assert_eq!(next_seq, 5);
    let all = wait_for_entries(&session2, 7);
    assert_eq!(
        all.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4, 5, 6, 7]
    );
    assert_eq!(
        all[3].body,
        EntryBody::Error {
            message:
                "blyte restarted: the entries above are from before; the model does not remember them"
                    .to_string(),
        }
    );

    let disk_lines: Vec<Entry> = std::fs::read_to_string(&log_path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Entry>(l).unwrap())
        .collect();
    assert_eq!(disk_lines, all);
}

#[test]
fn a_cut_off_last_line_is_dropped_and_reported() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::UserMessage {
            text: "hello".into(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: None,
            event_kind: None,
            interrupt: false,
        },
    };
    let e2 = Entry {
        seq: 2,
        ts: 1_700_000_002,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let raw = format!(
        "{}\n{}\n{{\"seq\":3,\"ts\":1700000003,\"kind\":\"turn\",\"text\":\"cut off",
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e2).unwrap(),
    );
    std::fs::write(&log_path, raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();

    let stderr_text = String::from_utf8(err_buf).unwrap();
    assert!(
        stderr_text.contains("entries.jsonl"),
        "expected stderr to name the file, got: {stderr_text}"
    );
    assert!(
        stderr_text.contains("3"),
        "expected stderr to name line 3, got: {stderr_text}"
    );

    let entries = session.entries_after(0, Duration::ZERO);
    assert_eq!(entries.len(), 3);
    assert_eq!(entries[0], e1);
    assert_eq!(entries[1], e2);
    assert_eq!(entries[2].seq, 3);
    assert_eq!(
        entries[2].body,
        EntryBody::Error {
            message: blyte_cli::session::RESTART_NOTICE_TEXT.to_string(),
        }
    );
    drop(session);

    let mut err_buf2 = Vec::new();
    let (runner2, _) = ScriptedRunner::new(Vec::new());
    let session2 = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path),
        &mut err_buf2,
        |_| Box::new(runner2),
    )
    .unwrap();
    assert!(
        err_buf2.is_empty(),
        "expected clean reload after truncation, got: {}",
        String::from_utf8_lossy(&err_buf2)
    );
    assert_eq!(session2.entries_after(0, Duration::ZERO).len(), 4);
}

#[test]
fn a_bad_line_in_the_middle_stops_the_start_naming_the_line() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::UserMessage {
            text: "first".into(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: None,
            event_kind: None,
            interrupt: false,
        },
    };
    let e3 = Entry {
        seq: 3,
        ts: 1_700_000_003,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let raw = format!(
        "{}\n{{not valid json\n{}\n",
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e3).unwrap(),
    );
    std::fs::write(&log_path, raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let result = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    );
    let err = match result {
        Ok(_) => panic!("expected bad line in the middle to fail startup"),
        Err(err) => err,
    };
    assert!(
        err.contains("entries.jsonl"),
        "expected error to name the file, got: {err}"
    );
    assert!(
        err.contains("2"),
        "expected error to name line 2, got: {err}"
    );
}

#[test]
fn a_loaded_approval_request_is_not_live() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::UserMessage {
            text: "do something risky".into(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: None,
            event_kind: None,
            interrupt: false,
        },
    };
    let e2 = Entry {
        seq: 2,
        ts: 1_700_000_002,
        body: EntryBody::ApprovalRequested {
            id: "approval-1".into(),
            command: "rm -rf /tmp/old".into(),
            reason: "outside sandbox".into(),
        },
    };
    let raw = format!(
        "{}\n{}\n",
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e2).unwrap(),
    );
    std::fs::write(&log_path, raw).unwrap();

    let (runner, _) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![EntryBody::Turn {
        n: 1,
        text: "still responsive".into(),
        input_tokens: 10,
        output_tokens: 5,
        cost_usd: Some(0.001),
        cached_tokens: None,
        thinking_tokens: None,
        first_event_ms: None,
        first_output_ms: None,
        total_ms: None,
        retries: None,
        retry_wait_ms: None,
    }])]);
    let session =
        Session::start_with_log("gemini-4-neon".into(), Some(log_path), |_| Box::new(runner))
            .unwrap();

    let loaded = session.entries_after(0, Duration::ZERO);
    assert_eq!(loaded.len(), 4);
    assert_eq!(loaded[1], e2);
    assert_eq!(
        loaded[2].body,
        EntryBody::ApprovalAnswered {
            id: "approval-1".into(),
            command: "rm -rf /tmp/old".into(),
            answer: "no".into(),
        }
    );
    assert_eq!(
        loaded[3].body,
        EntryBody::Error {
            message: blyte_cli::session::RESTART_NOTICE_TEXT.to_string(),
        }
    );

    assert_eq!(
        session.answer_approval("approval-1", ApprovalAnswer::Yes),
        Err(AnswerError::NotFound)
    );
    assert_eq!(
        session.answer_approval("approval-1", ApprovalAnswer::No),
        Err(AnswerError::NotFound)
    );

    session.submit("new prompt", Vec::new()).unwrap();
    let after_prompt = wait_for_entries(&session, 7);
    assert!(matches!(after_prompt[6].body, EntryBody::Idle { .. }));

    let approver = session.approver();
    let (done_tx, done_rx) = mpsc::channel();
    let t = std::thread::spawn(move || {
        let _ = done_tx.send(approver.ask("echo fresh", "fresh approval"));
    });
    let with_new_approval = wait_for_entries(&session, 8);
    let new_id = match &with_new_approval[7].body {
        EntryBody::ApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected ApprovalRequested, got {other:?}"),
    };
    assert_ne!(new_id, "approval-1");
    session
        .answer_approval(&new_id, ApprovalAnswer::Yes)
        .unwrap();
    assert_eq!(
        done_rx
            .recv_timeout(WAIT)
            .expect("timed out waiting for fresh approval outcome"),
        Approval::Approved
    );
    t.join().unwrap();
}

#[test]
fn a_complete_bad_last_line_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");
    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    // The bad line ends in a newline, so it was written whole: not a cut-off write.
    let raw = format!(
        "{}\n{{not valid json\n",
        serde_json::to_string(&e1).unwrap()
    );
    std::fs::write(&log_path, &raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let result = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    );
    let err = match result {
        Ok(_) => panic!("expected a complete bad last line to fail startup"),
        Err(err) => err,
    };
    assert!(err.contains("entries.jsonl"), "got: {err}");
    assert!(err.contains("line 2"), "got: {err}");
    assert_eq!(std::fs::read_to_string(&log_path).unwrap(), raw);
}

#[test]
fn a_failed_write_shows_one_notice_on_the_page() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();

    session.fail_log_writes("disk full");

    let seq1 = session
        .record_decision("run-1", "accept", Some("first"), None)
        .unwrap();
    let seq2 = session
        .record_decision("run-2", "accept", Some("second"), None)
        .unwrap();
    let seq3 = session
        .record_decision("run-3", "accept", Some("third"), None)
        .unwrap();
    assert_eq!(seq1, 1);
    assert_eq!(seq2, 3);
    assert_eq!(seq3, 4);

    let entries = session.entries_after(0, Duration::ZERO);
    assert_eq!(entries.len(), 4);
    assert_eq!(
        entries.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 4]
    );

    let notices: Vec<&str> = entries
        .iter()
        .filter_map(|e| match &e.body {
            EntryBody::Error { message } if message.contains("could not save") => {
                Some(message.as_str())
            }
            _ => None,
        })
        .collect();
    assert_eq!(notices.len(), 1, "entries: {entries:?}");
    assert_eq!(
        notices[0],
        format!(
            "blyte: could not save this session's entries to {}: disk full; entries from here on may be missing after a restart",
            log_path.display()
        )
    );

    let decisions: Vec<&str> = entries
        .iter()
        .filter_map(|e| match &e.body {
            EntryBody::Decision { run, .. } => Some(run.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(decisions, vec!["run-1", "run-2", "run-3"]);
    assert!(std::fs::read_to_string(&log_path).unwrap().is_empty());
}

#[test]
fn a_gap_in_the_saved_entries_is_shown_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::UserMessage {
            text: "one".into(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: None,
            event_kind: None,
            interrupt: false,
        },
    };
    let e2 = Entry {
        seq: 2,
        ts: 1_700_000_002,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let e5 = Entry {
        seq: 5,
        ts: 1_700_000_005,
        body: EntryBody::Idle {
            turns: 1,
            cost_usd: Some(0.01),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let l1 = serde_json::to_string(&e1).unwrap();
    let l2 = serde_json::to_string(&e2).unwrap();
    let l5 = serde_json::to_string(&e5).unwrap();
    let raw = format!("{l1}\n{l2}\n{l5}\n");
    std::fs::write(&log_path, &raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();

    let loaded = session.entries_after(0, Duration::ZERO);
    assert_eq!(loaded.len(), 5);
    assert_eq!(
        loaded.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![1, 2, 3, 5, 6]
    );
    assert_eq!(loaded[0], e1);
    assert_eq!(loaded[1], e2);
    assert_eq!(
        loaded[2],
        Entry {
            seq: 3,
            ts: 1_700_000_005,
            body: EntryBody::Error {
                message: "blyte: 2 entries were not saved here".to_string(),
            },
        }
    );
    assert_eq!(loaded[3], e5);
    assert_eq!(loaded[4].seq, 6);
    assert_eq!(
        loaded[4].body,
        EntryBody::Error {
            message: blyte_cli::session::RESTART_NOTICE_TEXT.to_string(),
        }
    );

    let after_2 = session.entries_after(2, Duration::ZERO);
    assert_eq!(
        after_2.iter().map(|e| e.seq).collect::<Vec<_>>(),
        vec![3, 5, 6]
    );

    let disk = std::fs::read_to_string(&log_path).unwrap();
    let disk_lines: Vec<&str> = disk.lines().collect();
    assert_eq!(disk_lines.len(), 4);
    assert_eq!(disk_lines[0], l1);
    assert_eq!(disk_lines[1], l2);
    assert_eq!(disk_lines[2], l5);
    let restart_on_disk: Entry = serde_json::from_str(disk_lines[3]).unwrap();
    assert_eq!(restart_on_disk.seq, 6);
}

#[test]
fn a_missing_first_entry_is_shown_at_load() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e2 = Entry {
        seq: 2,
        ts: 1_700_000_002,
        body: EntryBody::UserMessage {
            text: "second".into(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: None,
            event_kind: None,
            interrupt: false,
        },
    };
    let e3 = Entry {
        seq: 3,
        ts: 1_700_000_003,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let l2 = serde_json::to_string(&e2).unwrap();
    let l3 = serde_json::to_string(&e3).unwrap();
    std::fs::write(&log_path, format!("{l2}\n{l3}\n")).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();

    let loaded = session.entries_after(0, Duration::ZERO);
    assert_eq!(loaded.len(), 4);
    assert_eq!(
        loaded[0],
        Entry {
            seq: 1,
            ts: 1_700_000_002,
            body: EntryBody::Error {
                message: "blyte: 1 entry was not saved here".to_string(),
            },
        }
    );
    assert_eq!(loaded[1], e2);
    assert_eq!(loaded[2], e3);
    assert_eq!(loaded[3].seq, 4);
    assert_eq!(
        loaded[3].body,
        EntryBody::Error {
            message: blyte_cli::session::RESTART_NOTICE_TEXT.to_string(),
        }
    );

    let disk = std::fs::read_to_string(&log_path).unwrap();
    let disk_lines: Vec<&str> = disk.lines().collect();
    assert_eq!(disk_lines.len(), 3);
    assert_eq!(disk_lines[0], l2);
    assert_eq!(disk_lines[1], l3);
}

#[test]
fn entries_out_of_order_stop_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let e3 = Entry {
        seq: 3,
        ts: 1_700_000_003,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let e2 = Entry {
        seq: 2,
        ts: 1_700_000_002,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let raw = format!(
        "{}\n{}\n{}\n",
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e3).unwrap(),
        serde_json::to_string(&e2).unwrap(),
    );
    std::fs::write(&log_path, &raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let result = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    );
    let err = match result {
        Ok(_) => panic!("expected out-of-order entries to fail startup"),
        Err(err) => err,
    };
    assert!(err.contains("entries.jsonl"), "got: {err}");
    assert!(err.contains("line 3"), "got: {err}");
    assert!(err.contains("seq 2 does not follow seq 3"), "got: {err}");
    assert_eq!(std::fs::read_to_string(&log_path).unwrap(), raw);
}

#[test]
fn a_repeated_seq_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e1 = Entry {
        seq: 1,
        ts: 1_700_000_001,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let raw = format!(
        "{}\n{}\n",
        serde_json::to_string(&e1).unwrap(),
        serde_json::to_string(&e1).unwrap(),
    );
    std::fs::write(&log_path, &raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let result = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    );
    let err = match result {
        Ok(_) => panic!("expected repeated seq to fail startup"),
        Err(err) => err,
    };
    assert!(err.contains("entries.jsonl"), "got: {err}");
    assert!(err.contains("line 2"), "got: {err}");
    assert!(err.contains("seq 1 does not follow seq 1"), "got: {err}");
    assert_eq!(std::fs::read_to_string(&log_path).unwrap(), raw);
}

#[test]
fn seq_zero_stops_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let e0 = Entry {
        seq: 0,
        ts: 1_700_000_000,
        body: EntryBody::Idle {
            turns: 0,
            cost_usd: Some(0.0),
            seconds: None,
            first_output_seconds: None,
        },
    };
    let raw = format!("{}\n", serde_json::to_string(&e0).unwrap());
    std::fs::write(&log_path, &raw).unwrap();

    let mut err_buf = Vec::new();
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let result = Session::start_with_log_io(
        "gemini-4-neon".into(),
        Some(log_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    );
    let err = match result {
        Ok(_) => panic!("expected seq 0 to fail startup"),
        Err(err) => err,
    };
    assert!(err.contains("entries.jsonl"), "got: {err}");
    assert!(err.contains("line 1"), "got: {err}");
    assert!(err.contains("seq 0 does not follow seq 0"), "got: {err}");
    assert_eq!(std::fs::read_to_string(&log_path).unwrap(), raw);
}

struct TimedStreamingRunner {
    steps: VecDeque<TimedStep>,
}

enum TimedStep {
    StreamedTurn {
        delay_to_first_delta: Duration,
        delay_after_first_delta: Duration,
        entries: Vec<EntryBody>,
    },
    ToolBeforeTurn {
        delay_to_tool: Duration,
        delay_after_tool: Duration,
        tool_started: Box<EntryBody>,
        after: Vec<EntryBody>,
    },
    ErrorWithoutOutput {
        delay: Duration,
        message: String,
    },
}

impl PromptRunner for TimedStreamingRunner {
    fn run(
        &mut self,
        prompt: &str,
        model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.run_with_first_output(prompt, model, emit, &|_| {})
    }

    fn run_with_first_output(
        &mut self,
        _prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
        on_first_output: &(dyn Fn(Instant) + Sync),
    ) -> Result<(), String> {
        match self.steps.pop_front().expect("unexpected extra prompt") {
            TimedStep::StreamedTurn {
                delay_to_first_delta,
                delay_after_first_delta,
                entries,
            } => {
                std::thread::sleep(delay_to_first_delta);
                on_first_output(Instant::now());
                std::thread::sleep(delay_after_first_delta);
                for body in entries {
                    emit(body);
                }
                Ok(())
            }
            TimedStep::ToolBeforeTurn {
                delay_to_tool,
                delay_after_tool,
                tool_started,
                after,
            } => {
                std::thread::sleep(delay_to_tool);
                emit(*tool_started);
                std::thread::sleep(delay_after_tool);
                for body in after {
                    emit(body);
                }
                Ok(())
            }
            TimedStep::ErrorWithoutOutput { delay, message } => {
                std::thread::sleep(delay);
                Err(message)
            }
        }
    }
}

#[test]
fn idle_entry_records_how_long_the_reply_took() {
    let runner = TimedStreamingRunner {
        steps: VecDeque::from([
            TimedStep::StreamedTurn {
                delay_to_first_delta: Duration::from_millis(150),
                delay_after_first_delta: Duration::from_millis(250),
                entries: vec![EntryBody::Turn {
                    n: 1,
                    text: "done".into(),
                    input_tokens: 100,
                    output_tokens: 50,
                    cost_usd: Some(0.01),
                    cached_tokens: None,
                    thinking_tokens: None,
                    first_event_ms: None,
                    first_output_ms: None,
                    total_ms: None,
                    retries: None,
                    retry_wait_ms: None,
                }],
            },
            TimedStep::ErrorWithoutOutput {
                delay: Duration::from_millis(150),
                message: "no output".into(),
            },
        ]),
    };

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("first", Vec::new()).unwrap();
    let entries = wait_for_entries(&session, 3);
    match entries[2].body {
        EntryBody::Idle {
            seconds: Some(s),
            first_output_seconds: Some(f),
            ..
        } => {
            assert!(s >= 0.3, "expected seconds >= 0.3, got {s}");
            assert!(f >= 0.1, "expected first_output_seconds >= 0.1, got {f}");
            assert!(f < s, "expected first_output_seconds ({f}) < seconds ({s})");
        }
        ref other => panic!("expected Idle with reply timings, got {other:?}"),
    }

    session.submit("second", Vec::new()).unwrap();
    let all = wait_for_entries(&session, 6);
    match all[5].body {
        EntryBody::Idle {
            seconds: Some(s),
            first_output_seconds: None,
            ..
        } => {
            assert!(s >= 0.1, "expected seconds >= 0.1, got {s}");
        }
        ref other => {
            panic!("expected Idle with seconds and no first_output_seconds, got {other:?}")
        }
    }
}

#[test]
fn idle_entry_records_first_output_on_tool_started() {
    let runner = TimedStreamingRunner {
        steps: VecDeque::from([TimedStep::ToolBeforeTurn {
            delay_to_tool: Duration::from_millis(150),
            delay_after_tool: Duration::from_millis(250),
            tool_started: Box::new(EntryBody::ToolStarted {
                name: "read".into(),
                input: "Cargo.toml".into(),
            }),
            after: vec![
                EntryBody::ToolFinished {
                    name: "read".into(),
                    summary: "ok".into(),
                    is_error: false,
                    attachments: Vec::new(),
                },
                EntryBody::Turn {
                    n: 1,
                    text: "checked".into(),
                    input_tokens: 100,
                    output_tokens: 40,
                    cost_usd: Some(0.01),
                    cached_tokens: None,
                    thinking_tokens: None,
                    first_event_ms: None,
                    first_output_ms: None,
                    total_ms: None,
                    retries: None,
                    retry_wait_ms: None,
                },
            ],
        }]),
    };

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("inspect", Vec::new()).unwrap();
    let entries = wait_for_entries(&session, 5);
    match entries[4].body {
        EntryBody::Idle {
            seconds: Some(s),
            first_output_seconds: Some(f),
            ..
        } => {
            assert!(s >= 0.3, "expected seconds >= 0.3, got {s}");
            assert!(f >= 0.1, "expected first_output_seconds >= 0.1, got {f}");
            assert!(f < s, "expected first_output_seconds ({f}) < seconds ({s})");
        }
        ref other => panic!("expected Idle with tool-start first_output timing, got {other:?}"),
    }
}

#[test]
fn idle_entry_without_times_still_reads() {
    let line = r#"{"seq":1,"ts":1,"kind":"idle","turns":1,"cost_usd":0.01}"#;
    let entry: Entry = serde_json::from_str(line).unwrap();
    assert_eq!(
        entry,
        Entry {
            seq: 1,
            ts: 1,
            body: EntryBody::Idle {
                turns: 1,
                cost_usd: Some(0.01),
                seconds: None,
                first_output_seconds: None,
            },
        }
    );

    let encoded: serde_json::Value = serde_json::to_value(&entry).unwrap();
    let obj = encoded.as_object().unwrap();
    assert!(!obj.contains_key("seconds"), "unexpected key in {encoded}");
    assert!(
        !obj.contains_key("first_output_seconds"),
        "unexpected key in {encoded}"
    );
}

#[test]
fn surface_page_shows_reply_time() {
    let html = blyte_cli::serve::surface_page_html();
    assert!(html.contains("first_output_seconds"));
    assert!(html.contains("first output"));
}

#[test]
fn turn_entry_without_metrics_still_parses_and_new_fields_round_trip() {
    let legacy_line = r#"{"seq":2,"ts":1700000001,"kind":"turn","n":1,"text":"hello","input_tokens":1200,"output_tokens":300,"cost_usd":0.02}"#;
    let legacy: Entry = serde_json::from_str(legacy_line).unwrap();
    assert_eq!(
        legacy,
        Entry {
            seq: 2,
            ts: 1_700_000_001,
            body: EntryBody::Turn {
                n: 1,
                text: "hello".to_string(),
                input_tokens: 1200,
                output_tokens: 300,
                cost_usd: Some(0.02),
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            },
        }
    );
    let legacy_val = serde_json::to_value(&legacy).unwrap();
    let legacy_obj = legacy_val.as_object().unwrap();
    for omitted in [
        "cached_tokens",
        "thinking_tokens",
        "first_event_ms",
        "first_output_ms",
        "total_ms",
        "retries",
        "retry_wait_ms",
    ] {
        assert!(
            !legacy_obj.contains_key(omitted),
            "expected legacy turn without {omitted} to omit it: {legacy_val}"
        );
    }

    let full = Entry {
        seq: 3,
        ts: 1_700_000_002,
        body: EntryBody::Turn {
            n: 2,
            text: "done".to_string(),
            input_tokens: 245_000,
            output_tokens: 1_400,
            cost_usd: Some(0.15),
            cached_tokens: Some(230_000),
            thinking_tokens: Some(600),
            first_event_ms: Some(1_250),
            first_output_ms: Some(18_200),
            total_ms: Some(24_000),
            retries: Some(1),
            retry_wait_ms: Some(2_000),
        },
    };
    let serialized = serde_json::to_string(&full).unwrap();
    let round_tripped: Entry = serde_json::from_str(&serialized).unwrap();
    assert_eq!(round_tripped, full);
}

#[test]
fn session_caches_model_discovery_and_exposes_input_token_limit() {
    let (runner, _calls) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-2.5-pro".into());
    let calls = std::sync::atomic::AtomicUsize::new(0);

    let first = session
        .discovered_models_cached(|| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            vec![
                (
                    "gemini".to_string(),
                    Ok(vec![blyte_provider::ModelInfo {
                        id: "gemini-2.5-pro".to_string(),
                        display_name: "Gemini 2.5 Pro".to_string(),
                        description: None,
                        provider: "gemini".to_string(),
                        input_token_limit: Some(1_048_576),
                    }]),
                ),
                (
                    "anthropic".to_string(),
                    Ok(vec![blyte_provider::ModelInfo {
                        id: "claude-sonnet-4-6".to_string(),
                        display_name: "Claude Sonnet 4.6".to_string(),
                        description: None,
                        provider: "anthropic".to_string(),
                        input_token_limit: None,
                    }]),
                ),
                (
                    "openai".to_string(),
                    Err(blyte_provider::ProviderError::Auth("missing key".into())),
                ),
            ]
        })
        .unwrap();

    let second = session
        .discovered_models_cached(|| {
            calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Vec::new()
        })
        .unwrap();

    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(first.len(), second.len());

    let response = blyte_cli::serve::build_models_response(&second);
    assert_eq!(response.status, 200);
    let body: serde_json::Value = serde_json::from_slice(&response.body).unwrap();
    let models = body["models"].as_array().unwrap();
    assert_eq!(models.len(), 2);
    assert_eq!(models[0]["id"], "gemini-2.5-pro");
    assert_eq!(models[0]["input_token_limit"], 1_048_576);
    assert_eq!(models[1]["id"], "claude-sonnet-4-6");
    assert!(models[1]["input_token_limit"].is_null());
    let unavailable = body["unavailable"].as_array().unwrap();
    assert_eq!(unavailable.len(), 1);
    assert_eq!(unavailable[0]["provider"], "openai");
}

#[test]
fn session_discovered_models_cached_errors_when_cache_mutex_is_poisoned() {
    let (runner, _calls) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-2.5-pro".into());

    let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _ = session.discovered_models_cached(|| panic!("simulated discovery panic"));
    }));
    assert!(panicked.is_err());

    let err = session
        .discovered_models_cached(Vec::new)
        .expect_err("poisoned models cache must return error");
    assert!(
        err.contains("models cache mutex is poisoned"),
        "unexpected error: {err}"
    );
}

#[test]
fn user_message_source_event_kind_and_interrupt_backward_compat_and_round_trip() {
    let legacy_json = r#"{"seq":1,"ts":1700000000,"kind":"user_message","text":"legacy hello","reports":[],"queued":false}"#;
    let legacy: Entry = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(
        legacy,
        Entry {
            seq: 1,
            ts: 1_700_000_000,
            body: EntryBody::UserMessage {
                text: "legacy hello".to_string(),
                reports: Vec::new(),
                queued: false,
                attachments: Vec::new(),
                pastes: Vec::new(),
                source: None,
                event_kind: None,
                interrupt: false,
            },
        }
    );
    let legacy_val = serde_json::to_value(&legacy).unwrap();
    let legacy_obj = legacy_val.as_object().unwrap();
    for omitted in ["source", "event_kind", "interrupt"] {
        assert!(
            !legacy_obj.contains_key(omitted),
            "expected legacy user_message to omit {omitted}: {legacy_val}"
        );
    }

    let harness = Entry {
        seq: 2,
        ts: 1_700_000_001,
        body: EntryBody::UserMessage {
            text: "Request req-1 is combined on branch blyte/combined/req-1.".to_string(),
            reports: Vec::new(),
            queued: true,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: Some(blyte_cli::session::MessageSource::Harness),
            event_kind: Some("combine_ok".to_string()),
            interrupt: false,
        },
    };
    let harness_val = serde_json::to_value(&harness).unwrap();
    assert_eq!(harness_val["source"], "harness");
    assert_eq!(harness_val["event_kind"], "combine_ok");
    assert!(!harness_val.as_object().unwrap().contains_key("interrupt"));
    let harness_rt: Entry = serde_json::from_value(harness_val).unwrap();
    assert_eq!(harness_rt, harness);

    let review_action = Entry {
        seq: 3,
        ts: 1_700_000_002,
        body: EntryBody::UserMessage {
            text: "Please fix edge case".to_string(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: Some(blyte_cli::session::MessageSource::ReviewAction),
            event_kind: Some("send_back".to_string()),
            interrupt: false,
        },
    };
    let review_val = serde_json::to_value(&review_action).unwrap();
    assert_eq!(review_val["source"], "review_action");
    assert_eq!(review_val["event_kind"], "send_back");
    let review_rt: Entry = serde_json::from_value(review_val).unwrap();
    assert_eq!(review_rt, review_action);

    let interrupted = Entry {
        seq: 4,
        ts: 1_700_000_003,
        body: EntryBody::UserMessage {
            text: "stop and switch".to_string(),
            reports: Vec::new(),
            queued: false,
            attachments: Vec::new(),
            pastes: Vec::new(),
            source: Some(blyte_cli::session::MessageSource::Human),
            event_kind: None,
            interrupt: true,
        },
    };
    let int_val = serde_json::to_value(&interrupted).unwrap();
    assert_eq!(int_val["source"], "human");
    assert_eq!(int_val["interrupt"], true);
    let int_rt: Entry = serde_json::from_value(int_val).unwrap();
    assert_eq!(int_rt, interrupted);
}

#[test]
fn session_tags_harness_events_review_actions_and_interrupts() {
    let (runner, _) = ScriptedRunner::new(vec![
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);
    let session = Session::start(Box::new(runner), "gemini-2.5-pro".into());

    let seq_harness = session
        .queue_harness_event(
            "req-1",
            "Request req-1 is combined on branch blyte/combined/req-1.",
            Some("combine_ok"),
        )
        .unwrap();
    let seq_decision = session
        .record_decision("r1", "send_back", Some("note"), Some("fix typo"))
        .unwrap();
    assert!(seq_decision > seq_harness);

    let seq_interrupt = session
        .submit_with_attachments_and_interrupt(
            "urgent steer",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            true,
        )
        .unwrap();
    assert!(seq_interrupt > seq_decision);

    let entries = session.entries_after(0, Duration::from_secs(1));
    let mut saw_harness = false;
    let mut saw_review = false;
    let mut saw_interrupt = false;
    for e in entries {
        if let EntryBody::UserMessage {
            source,
            event_kind,
            interrupt,
            text,
            ..
        } = e.body
        {
            if e.seq == seq_harness {
                assert_eq!(source, Some(blyte_cli::session::MessageSource::Harness));
                assert_eq!(event_kind.as_deref(), Some("combine_ok"));
                assert!(!interrupt);
                saw_harness = true;
            } else if text == "fix typo" {
                assert_eq!(
                    source,
                    Some(blyte_cli::session::MessageSource::ReviewAction)
                );
                assert_eq!(event_kind.as_deref(), Some("send_back"));
                assert!(!interrupt);
                saw_review = true;
            } else if e.seq == seq_interrupt {
                assert_eq!(source, Some(blyte_cli::session::MessageSource::Human));
                assert_eq!(event_kind, None);
                assert!(interrupt);
                saw_interrupt = true;
            }
        }
    }
    assert!(saw_harness);
    assert!(saw_review);
    assert!(saw_interrupt);
}

#[test]
fn entries_after_binary_search_handles_empty_zero_middle_end_and_past_end() {
    let (runner, _) = ScriptedRunner::new(vec![
        ScriptAction::Ok(vec![
            EntryBody::Turn {
                n: 1,
                text: "reply 1".into(),
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            },
            EntryBody::Turn {
                n: 2,
                text: "reply 2".into(),
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            },
        ]),
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 3,
            text: "reply 3".into(),
            input_tokens: 1,
            output_tokens: 1,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }]),
    ]);
    let session = Session::start(Box::new(runner), "gemini-2.5-pro".into());

    assert!(session.entries_after(0, Duration::ZERO).is_empty());
    assert!(session.entries_after(5, Duration::ZERO).is_empty());

    session.submit("first", Vec::new()).unwrap();
    session.submit("second", Vec::new()).unwrap();

    let deadline = Instant::now() + Duration::from_secs(2);
    let all = loop {
        let entries = session.entries_after(0, Duration::from_millis(20));
        if entries.len() >= 7 {
            break entries;
        }
        assert!(Instant::now() < deadline, "timed out waiting for entries");
    };
    let seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, vec![1, 2, 3, 4, 5, 6, 7]);

    let mid: Vec<u64> = session
        .entries_after(3, Duration::ZERO)
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(mid, vec![4, 5, 6, 7]);

    let last_only: Vec<u64> = session
        .entries_after(6, Duration::ZERO)
        .into_iter()
        .map(|e| e.seq)
        .collect();
    assert_eq!(last_only, vec![7]);

    assert!(session.entries_after(7, Duration::ZERO).is_empty());
    assert!(session.entries_after(999, Duration::ZERO).is_empty());
}

#[test]
fn incremental_redaction_redacts_newly_added_secrets_across_turns() {
    use blyte_agent::context::Folded;
    use blyte_agent::fs::LocalFs;
    use blyte_agent::run::{BaseCheck, Budget, RunSessionCache, Runner};
    use blyte_agent::shell::LocalShell;
    use blyte_agent::state::State;
    use blyte_provider::{Message, Provider, ProviderError, Request, Response, Usage};

    struct CapturingProvider {
        seen_requests: Arc<Mutex<Vec<Vec<Message>>>>,
    }

    impl Provider for CapturingProvider {
        fn model_id(&self) -> String {
            "fake/capturing".into()
        }

        fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
            self.seen_requests
                .lock()
                .unwrap()
                .push(req.messages.clone());
            Ok(Response {
                text: "acknowledged".into(),
                tool_calls: Vec::new(),
                usage: Usage::default(),
                finish_reason: Some("stop".into()),
            })
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let provider = CapturingProvider {
        seen_requests: Arc::clone(&seen),
    };
    let shell = LocalShell::new();
    let fs = LocalFs;
    let context = Folded {
        budget_tokens: 100_000,
    };
    let cache = Arc::new(RunSessionCache::new());
    let _guard = RunSessionCache::install(Arc::clone(&cache));

    let secret1 = concat!("gh", "p_", "1234567890abcdef1234567890abcdef1234");
    let secret2 = concat!("sk", "-ant-", "api03-1234567890abcdef1234567890abcdef");
    let secret3 = concat!("gh", "p_", "fedcba0987654321fedcba0987654321fedc");
    let secret4 = concat!("gh", "p_", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");

    let mut state = State::new("initial", "");
    state.runtime.conversation = Some(vec![Message::User(format!("first secret {secret1}"))]);

    let runner = Runner {
        provider: &provider,
        shell: &shell,
        fs: &fs,
        context: &context,
        root: tmp.path().to_path_buf(),
        budget: Budget {
            max_turns: 1,
            ..Budget::default()
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let _ = runner.run(&mut state);
    let prefix_after_first = state.runtime.redacted_prefix_len();
    assert!(prefix_after_first >= 2);

    state
        .runtime
        .conversation
        .as_mut()
        .unwrap()
        .push(Message::User(format!("second secret {secret2}")));
    let _ = runner.run(&mut state);
    let prefix_after_second = state.runtime.redacted_prefix_len();
    assert!(prefix_after_second > prefix_after_first);

    let mut other_state = State::new("second conversation", "");
    other_state.runtime.conversation =
        Some(vec![Message::User(format!("other conv secret {secret3}"))]);
    let _ = runner.run(&mut other_state);

    state.runtime.conversation = Some(vec![
        Message::User(format!("replaced secret {secret4}")),
        Message::Assistant("ok".into()),
        Message::User("follow up".into()),
        Message::Assistant("done".into()),
    ]);
    let _ = runner.run(&mut state);

    let reqs = seen.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    let rendered_turn2 = format!("{:?}", reqs[1]);
    assert!(
        !rendered_turn2.contains(secret1),
        "secret1 leaked: {rendered_turn2}"
    );
    assert!(
        !rendered_turn2.contains(secret2),
        "secret2 leaked: {rendered_turn2}"
    );
    assert!(
        rendered_turn2.contains("[redacted"),
        "expected redaction marker in {rendered_turn2}"
    );

    let rendered_other = format!("{:?}", reqs[2]);
    assert!(
        !rendered_other.contains(secret3),
        "secret3 leaked across conversations sharing RunSessionCache: {rendered_other}"
    );

    let rendered_replaced = format!("{:?}", reqs[3]);
    assert!(
        !rendered_replaced.contains(secret4),
        "secret4 leaked after conversation replacement: {rendered_replaced}"
    );
}

#[test]
fn session_live_stream_broadcasts_redacted_deltas_clears_on_cancel_and_keeps_jsonl_clean() {
    use blyte_cli::session::StreamEvent;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Condvar;

    struct StreamingTestRunner {
        turn_index: usize,
        mid_turn_reached: Arc<(Mutex<bool>, Condvar)>,
        release_turn: Arc<(Mutex<bool>, Condvar)>,
        cancel_reached: Arc<(Mutex<bool>, Condvar)>,
        cancelled_flag: Arc<AtomicBool>,
    }

    impl PromptRunner for StreamingTestRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            unreachable!("Session must call run_with_stream")
        }

        fn run_with_stream(
            &mut self,
            _prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
            _on_first_output: &(dyn Fn(Instant) + Sync),
            on_text_delta: &(dyn Fn(&str, &str) + Sync),
        ) -> Result<(), String> {
            self.turn_index += 1;
            if self.turn_index == 1 {
                let p1 = concat!("gh", "p_1234567890abcd");
                let p2 = "ef1234567890abcdef1234";
                on_text_delta("hello ", "hello ");
                on_text_delta(&format!("key={p1}"), &format!("hello key={p1}"));
                on_text_delta(&format!("{p2} end"), &format!("hello key={p1}{p2} end"));

                let (lock, cv) = &*self.mid_turn_reached;
                *lock.lock().unwrap() = true;
                cv.notify_all();

                let (rlock, rcv) = &*self.release_turn;
                let mut rel = rlock.lock().unwrap();
                while !*rel {
                    rel = rcv.wait(rel).unwrap();
                }

                emit(EntryBody::ToolStarted {
                    name: "read".into(),
                    input: "Cargo.toml".into(),
                });
                emit(EntryBody::Turn {
                    n: 1,
                    text: "hello key=[redacted github token] end".into(),
                    input_tokens: 10,
                    output_tokens: 5,
                    cost_usd: None,
                    cached_tokens: None,
                    thinking_tokens: None,
                    first_event_ms: None,
                    first_output_ms: None,
                    total_ms: None,
                    retries: None,
                    retry_wait_ms: None,
                });
                Ok(())
            } else {
                on_text_delta("partial before cancel", "partial before cancel");
                let (lock, cv) = &*self.cancel_reached;
                *lock.lock().unwrap() = true;
                cv.notify_all();

                while !self.cancelled_flag.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err("cancelled".into())
            }
        }

        fn set_cancel_flag(&mut self, flag: Arc<AtomicBool>) {
            let target = Arc::clone(&self.cancelled_flag);
            std::thread::spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    std::thread::sleep(Duration::from_millis(5));
                }
                target.store(true, Ordering::Release);
            });
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let mid_turn_reached = Arc::new((Mutex::new(false), Condvar::new()));
    let release_turn = Arc::new((Mutex::new(false), Condvar::new()));
    let cancel_reached = Arc::new((Mutex::new(false), Condvar::new()));
    let cancelled_flag = Arc::new(AtomicBool::new(false));

    let runner = StreamingTestRunner {
        turn_index: 0,
        mid_turn_reached: Arc::clone(&mid_turn_reached),
        release_turn: Arc::clone(&release_turn),
        cancel_reached: Arc::clone(&cancel_reached),
        cancelled_flag: Arc::clone(&cancelled_flag),
    };

    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner)
    })
    .unwrap();

    let (initial_snapshot, sub) = session.subscribe_stream().unwrap();
    assert!(initial_snapshot.is_none());

    session.submit("first turn", Vec::new()).unwrap();

    {
        let (lock, cv) = &*mid_turn_reached;
        let mut reached = lock.lock().unwrap();
        while !*reached {
            reached = cv.wait(reached).unwrap();
        }
    }

    let draft = session
        .streaming_draft()
        .unwrap()
        .expect("expected active streaming_draft mid-turn");
    assert!(draft.text.contains("hello "));
    assert!(draft.text.contains("[redacted github token]"));
    assert!(!draft.text.contains("ghp_1234567890abcd"));

    let mut received = Vec::new();
    while let Ok(ev) = sub.recv_timeout(Duration::from_millis(50)) {
        received.push(ev);
    }
    assert!(matches!(
        received.first(),
        Some(StreamEvent::TurnStart { .. })
    ));
    assert!(
        received
            .iter()
            .any(|ev| matches!(ev, StreamEvent::TextDelta { text, .. } if text.contains("[redacted github token]"))),
        "expected redacted text_delta before turn end, got: {received:?}"
    );
    assert!(
        !received
            .iter()
            .any(|ev| matches!(ev, StreamEvent::TurnEnd { .. })),
        "turn_end must not fire while turn is still active"
    );
    for ev in &received {
        if let StreamEvent::TextDelta { delta, text, .. } = ev {
            assert!(!delta.contains("ghp_1234567890abcd"));
            assert!(!text.contains("ghp_1234567890abcd"));
        }
    }

    {
        let (lock, cv) = &*release_turn;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let mut saw_tool_start = false;
    let mut saw_turn_end = false;
    let deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < deadline && !saw_turn_end {
        if let Ok(ev) = sub.recv_timeout(Duration::from_millis(50)) {
            match ev {
                StreamEvent::ToolStart { tool, .. } if tool == "read" => saw_tool_start = true,
                StreamEvent::TurnEnd { .. } => saw_turn_end = true,
                _ => {}
            }
        }
    }
    assert!(saw_tool_start, "expected ToolStart stream event");
    assert!(saw_turn_end, "expected TurnEnd stream event");
    assert!(session.streaming_draft().unwrap().is_none());

    let disk = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        !disk.contains("text_delta"),
        "entries.jsonl must not contain streaming chunks: {disk}"
    );

    session.submit("second turn to cancel", Vec::new()).unwrap();
    {
        let (lock, cv) = &*cancel_reached;
        let mut reached = lock.lock().unwrap();
        while !*reached {
            reached = cv.wait(reached).unwrap();
        }
    }
    assert!(session.streaming_draft().unwrap().is_some());
    session.cancel_active_turn().unwrap();

    let mut saw_cancel_end = false;
    let cancel_deadline = Instant::now() + Duration::from_secs(2);
    while Instant::now() < cancel_deadline && !saw_cancel_end {
        if let Ok(StreamEvent::TurnEnd { .. }) = sub.recv_timeout(Duration::from_millis(50)) {
            saw_cancel_end = true;
        }
    }
    assert!(saw_cancel_end, "expected TurnEnd after cancellation");
    assert!(session.streaming_draft().unwrap().is_none());
}

#[test]
fn turn_telemetry_accumulates_replays_after_restart_and_resets_on_context_reset() {
    let dir = tempfile::tempdir().unwrap();
    let log_path = dir.path().join("entries.jsonl");

    let (runner1, _) = ScriptedRunner::new(vec![
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "first".into(),
            input_tokens: 42_000,
            output_tokens: 100,
            cost_usd: None,
            cached_tokens: Some(36_000),
            thinking_tokens: None,
            first_event_ms: Some(500),
            first_output_ms: Some(800),
            total_ms: Some(1_500),
            retries: None,
            retry_wait_ms: None,
        }]),
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 2,
            text: "second".into(),
            input_tokens: 10_000,
            output_tokens: 100,
            cost_usd: None,
            cached_tokens: Some(12_000),
            thinking_tokens: None,
            first_event_ms: Some(1_200),
            first_output_ms: None,
            total_ms: Some(1_900),
            retries: None,
            retry_wait_ms: None,
        }]),
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "post-reset".into(),
            input_tokens: 20_000,
            output_tokens: 50,
            cost_usd: None,
            cached_tokens: Some(10_000),
            thinking_tokens: None,
            first_event_ms: Some(600),
            first_output_ms: Some(700),
            total_ms: Some(1_100),
            retries: None,
            retry_wait_ms: None,
        }]),
    ]);

    let session1 = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner1)
    })
    .unwrap();

    let empty_ctx = session1.context_snapshot();
    assert_eq!(empty_ctx.cached_tokens, None);
    assert_eq!(empty_ctx.cache_hit_pct, None);
    assert_eq!(empty_ctx.session_cache_hit_pct, None);
    assert_eq!(empty_ctx.session_input_tokens, 0);
    assert_eq!(empty_ctx.session_cached_tokens, 0);
    assert_eq!(empty_ctx.last_ttft_ms, None);
    assert_eq!(empty_ctx.avg_ttft_ms, None);
    assert_eq!(empty_ctx.ttft_samples, 0);

    session1.submit("one", Vec::new()).unwrap();
    wait_for_entries(&session1, 3);
    let snap1 = session1.context_snapshot();
    assert_eq!(snap1.input_tokens, 42_000);
    assert_eq!(snap1.cached_tokens, Some(36_000));
    assert_eq!(snap1.cache_hit_pct, Some(86));
    assert_eq!(snap1.session_cache_hit_pct, Some(86));
    assert_eq!(snap1.session_input_tokens, 42_000);
    assert_eq!(snap1.session_cached_tokens, 36_000);
    assert_eq!(snap1.last_ttft_ms, Some(800));
    assert_eq!(snap1.avg_ttft_ms, Some(800));
    assert_eq!(snap1.ttft_samples, 1);

    session1.submit("two", Vec::new()).unwrap();
    wait_for_entries(&session1, 6);
    let snap2 = session1.context_snapshot();
    assert_eq!(snap2.input_tokens, 10_000);
    assert_eq!(snap2.cached_tokens, Some(12_000));
    assert_eq!(snap2.cache_hit_pct, Some(100));
    assert_eq!(snap2.session_input_tokens, 52_000);
    assert_eq!(snap2.session_cached_tokens, 48_000);
    assert_eq!(snap2.session_cache_hit_pct, Some(92));
    assert_eq!(snap2.last_ttft_ms, Some(1_200));
    assert_eq!(snap2.avg_ttft_ms, Some(1_000));
    assert_eq!(snap2.ttft_samples, 2);

    session1.clear_context().unwrap();
    let after_reset = session1.context_snapshot();
    assert_eq!(after_reset.input_tokens, 0);
    assert_eq!(after_reset.cached_tokens, None);
    assert_eq!(after_reset.cache_hit_pct, None);
    assert_eq!(after_reset.session_cache_hit_pct, None);
    assert_eq!(after_reset.session_input_tokens, 0);
    assert_eq!(after_reset.session_cached_tokens, 0);
    assert_eq!(after_reset.last_ttft_ms, None);
    assert_eq!(after_reset.avg_ttft_ms, None);
    assert_eq!(after_reset.ttft_samples, 0);

    session1.submit("three", Vec::new()).unwrap();
    wait_for_entries(&session1, 10);
    drop(session1);

    let (runner2, _) = ScriptedRunner::new(Vec::new());
    let session2 = Session::start_with_log("gemini-4-neon".into(), Some(log_path), |_| {
        Box::new(runner2)
    })
    .unwrap();
    let replayed = session2.context_snapshot();
    assert_eq!(replayed.input_tokens, 20_000);
    assert_eq!(replayed.cached_tokens, Some(10_000));
    assert_eq!(replayed.cache_hit_pct, Some(50));
    assert_eq!(replayed.session_input_tokens, 20_000);
    assert_eq!(replayed.session_cached_tokens, 10_000);
    assert_eq!(replayed.session_cache_hit_pct, Some(50));
    assert_eq!(replayed.last_ttft_ms, Some(700));
    assert_eq!(replayed.avg_ttft_ms, Some(700));
    assert_eq!(replayed.ttft_samples, 1);
}

#[test]
fn yolo_mode_auto_approves_ask_and_mcp_but_refuses_during_tell_turns() {
    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    assert!(!session.is_yolo());

    let approver = session.approver();
    let (done_tx, done_rx) = mpsc::channel();
    let approver_bg = Arc::clone(&approver);
    let t = std::thread::spawn(move || {
        let _ = done_tx.send(approver_bg.ask("git push", "needs network"));
    });
    let with_req = wait_for_entries(&session, 1);
    let approval_id = match &with_req[0].body {
        EntryBody::ApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected ApprovalRequested when yolo is off, got {other:?}"),
    };
    session
        .answer_approval(&approval_id, ApprovalAnswer::Yes)
        .unwrap();
    assert_eq!(done_rx.recv_timeout(WAIT).unwrap(), Approval::Approved);
    t.join().unwrap();
    let count_before_yolo = session.entries_after(0, Duration::ZERO).len();

    let mcp_details = blyte_agent::approval::McpToolDetails {
        server: "github".to_string(),
        tool: "create_issue".to_string(),
        args_summary: r#"{"title":"hi"}"#.to_string(),
        policy: "ask".to_string(),
    };
    session.set_yolo(true);
    assert!(session.is_yolo());
    assert_eq!(
        approver.ask("git push origin main", "needs network"),
        Approval::Approved
    );
    assert_eq!(approver.ask_mcp_tool(&mcp_details), Approval::Approved);
    assert_eq!(
        session.entries_after(0, Duration::ZERO).len(),
        count_before_yolo,
        "yolo auto-approval must not emit blocking ApprovalRequested entries"
    );

    blyte_agent::tools::set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_ask = approver.ask("git push", "peer requested");
    let tell_mcp = approver.ask_mcp_tool(&mcp_details);
    blyte_agent::tools::set_blyte_started_by(None);
    assert_eq!(
        tell_ask,
        Approval::Denied,
        "inter-surface tell turn must refuse unsandboxed approval even with yolo on"
    );
    assert_eq!(
        tell_mcp,
        Approval::Denied,
        "inter-surface tell turn must refuse MCP approval even with yolo on"
    );

    let (tell_result_tx, tell_result_rx) = mpsc::channel();
    struct PeerApprovalRunner {
        approver: Arc<dyn Approver>,
        tx: mpsc::Sender<(Approval, Approval)>,
    }
    impl PromptRunner for PeerApprovalRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            let a1 = self.approver.ask("rm -rf /tmp/x", "from peer");
            let a2 = self
                .approver
                .ask_mcp_tool(&blyte_agent::approval::McpToolDetails {
                    server: "github".to_string(),
                    tool: "delete_repo".to_string(),
                    args_summary: "{}".to_string(),
                    policy: "ask".to_string(),
                });
            let _ = self.tx.send((a1, a2));
            Ok(())
        }
    }
    let peer_session = Session::start_with_log("gemini-4-neon".into(), None, |approver| {
        Box::new(PeerApprovalRunner {
            approver,
            tx: tell_result_tx,
        })
    })
    .unwrap();
    peer_session.set_yolo(true);
    let _ = peer_session
        .submit_peer("other-surface", "repo-a", "please run it")
        .unwrap();
    let (peer_ask, peer_mcp) = tell_result_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for peer turn approvals");
    assert_eq!(peer_ask, Approval::Denied);
    assert_eq!(peer_mcp, Approval::Denied);
}

#[test]
fn permission_modes_ask_trusted_and_auto_matrix_and_peer_turn_refusal() {
    use blyte_cli::config::PermissionMode;

    let (runner, _) = ScriptedRunner::new(Vec::new());
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    assert_eq!(session.permission_mode(), PermissionMode::Ask);
    assert!(!session.is_yolo());

    let approver = session.approver();
    let mcp_details = blyte_agent::approval::McpToolDetails {
        server: "github".to_string(),
        tool: "create_issue".to_string(),
        args_summary: r#"{"title":"hi"}"#.to_string(),
        policy: "ask".to_string(),
    };
    let land_details = blyte_agent::approval::LandDetails {
        request: "req-1".to_string(),
        pull_request_url: "https://github.com/example/repo/pull/1".to_string(),
        number: 1,
        title: "feat: demo".to_string(),
        branch: "blyte/req-1".to_string(),
        base: "main".to_string(),
        commit: "abc123".to_string(),
        check_command: "true".to_string(),
    };
    let publish_details = blyte_agent::approval::PublishDetails {
        request: "req-1".to_string(),
        remote_url: "https://github.com/example/repo.git".to_string(),
        branch: "blyte/req-1".to_string(),
        base: "main".to_string(),
        commit: "abc123".to_string(),
        commits: vec!["feat: demo".to_string()],
        title: "feat: demo".to_string(),
        body: "Body".to_string(),
    };

    session.set_permission_mode(PermissionMode::Trusted);
    assert_eq!(session.permission_mode(), PermissionMode::Trusted);
    assert!(!session.is_yolo());

    assert_eq!(
        approver.ask("cargo install ripgrep", "needs network"),
        Approval::Approved
    );
    assert_eq!(
        approver.ask("write /tmp/outside.txt", "outside sandbox"),
        Approval::Approved
    );
    assert!(blyte_cli::session::approve_start_surface_for_tell(
        approver.as_ref(),
        std::path::Path::new("/tmp/peer-repo"),
    )
    .is_ok());
    assert_eq!(approver.ask_publish(&publish_details), Approval::Approved);
    assert!(
        session.entries_after(0, Duration::ZERO).is_empty(),
        "Trusted mode must auto-approve bash, writes, tell folder-start, and publish without prompting"
    );

    let (mcp_tx, mcp_rx) = mpsc::channel();
    let approver_mcp = Arc::clone(&approver);
    let mcp_clone = mcp_details.clone();
    let t_mcp = std::thread::spawn(move || {
        let _ = mcp_tx.send(approver_mcp.ask_mcp_tool(&mcp_clone));
    });
    let with_mcp = wait_for_entries(&session, 1);
    let mcp_approval_id = match &with_mcp[0].body {
        EntryBody::McpToolApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected McpToolApprovalRequested in Trusted mode, got {other:?}"),
    };
    session
        .answer_approval(&mcp_approval_id, ApprovalAnswer::No)
        .unwrap();
    assert_eq!(mcp_rx.recv_timeout(WAIT).unwrap(), Approval::Denied);
    t_mcp.join().unwrap();

    let (land_tx, land_rx) = mpsc::channel();
    let approver_land = Arc::clone(&approver);
    let land_clone = land_details.clone();
    let t_land = std::thread::spawn(move || {
        let _ = land_tx.send(approver_land.ask_land(&land_clone));
    });
    let entries_before_land = session.entries_after(0, Duration::ZERO).len();
    let with_land = wait_for_entries(&session, entries_before_land + 1);
    let land_approval_id = match &with_land.last().unwrap().body {
        EntryBody::LandApprovalRequested { id, .. } => id.clone(),
        other => panic!("expected LandApprovalRequested in Trusted mode, got {other:?}"),
    };
    session
        .answer_approval(&land_approval_id, ApprovalAnswer::Yes)
        .unwrap();
    assert_eq!(land_rx.recv_timeout(WAIT).unwrap(), Approval::Approved);
    t_land.join().unwrap();

    let count_before_auto = session.entries_after(0, Duration::ZERO).len();
    session.set_permission_mode(PermissionMode::Auto);
    assert_eq!(session.permission_mode(), PermissionMode::Auto);
    assert!(session.is_yolo());
    assert_eq!(
        approver.ask("git push origin main", "needs network"),
        Approval::Approved
    );
    assert_eq!(approver.ask_publish(&publish_details), Approval::Approved);
    assert_eq!(approver.ask_mcp_tool(&mcp_details), Approval::Approved);
    assert_eq!(approver.ask_land(&land_details), Approval::Approved);
    assert_eq!(
        session.entries_after(0, Duration::ZERO).len(),
        count_before_auto,
        "Auto mode must auto-approve all direct-turn approvals without prompting"
    );

    for mode in [
        PermissionMode::Ask,
        PermissionMode::Trusted,
        PermissionMode::Auto,
    ] {
        session.set_permission_mode(mode);
        blyte_agent::tools::set_blyte_started_by(Some("peer-surface".to_string()));
        let a_cmd = approver.ask("git push", "from peer");
        let a_pub = approver.ask_publish(&publish_details);
        let a_mcp = approver.ask_mcp_tool(&mcp_details);
        let a_land = approver.ask_land(&land_details);
        let a_tell = blyte_cli::session::approve_start_surface_for_tell(
            approver.as_ref(),
            std::path::Path::new("/tmp/peer-repo"),
        );
        blyte_agent::tools::set_blyte_started_by(None);
        assert_eq!(a_cmd, Approval::Denied, "peer ask denied in {mode:?}");
        assert_eq!(a_pub, Approval::Denied, "peer publish denied in {mode:?}");
        assert_eq!(a_mcp, Approval::Denied, "peer mcp denied in {mode:?}");
        assert_eq!(a_land, Approval::Denied, "peer land denied in {mode:?}");
        assert!(
            a_tell.is_err(),
            "peer tell folder-start refused in {mode:?}"
        );
    }
}

#[test]
fn submit_shell_quiet_skips_model_while_non_quiet_wakes_model() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (runner, calls) = ScriptedRunner::new(vec![ScriptAction::Ok(vec![EntryBody::Turn {
        n: 1,
        text: "saw shell output".to_string(),
        input_tokens: 10,
        output_tokens: 5,
        cost_usd: None,
        cached_tokens: None,
        thinking_tokens: None,
        first_event_ms: None,
        first_output_ms: None,
        total_ms: None,
        retries: None,
        retry_wait_ms: None,
    }])]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());

    let quiet_sub = session
        .submit_shell(root.clone(), "echo quiet-only", None, false, false)
        .unwrap();
    let quiet_res = match quiet_sub {
        blyte_cli::session::ShellSubmission::Completed(res) => res,
        blyte_cli::session::ShellSubmission::Queued(_) => panic!("expected immediate completion"),
    };
    assert_eq!(quiet_res.exit_code, 0);
    assert!(quiet_res.output.contains("quiet-only"));
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(calls.lock().unwrap().len(), 0);
    assert!(!session.info().busy);

    let wake_sub = session
        .submit_shell(root, "echo wake-up", None, true, false)
        .unwrap();
    let wake_res = match wake_sub {
        blyte_cli::session::ShellSubmission::Completed(res) => res,
        blyte_cli::session::ShellSubmission::Queued(_) => panic!("expected immediate completion"),
    };
    assert_eq!(wake_res.exit_code, 0);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if !session.info().busy && calls.lock().unwrap().len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(calls.lock().unwrap().len(), 1);
    let entries = session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, .. }
            if command == "echo quiet-only" && output.contains("quiet-only")
    )));
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, .. }
            if command == "echo wake-up" && output.contains("wake-up")
    )));
}

#[test]
fn submit_shell_queues_while_busy_and_interrupts_when_requested() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![ScriptAction::Block {
        entered: entered_tx,
        release: release_rx,
        emit: vec![EntryBody::Turn {
            n: 1,
            text: "first done".to_string(),
            input_tokens: 1,
            output_tokens: 1,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }],
    }]);
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    session.submit("slow turn", Vec::new()).unwrap();
    entered_rx.recv_timeout(WAIT).unwrap();

    let queued = session
        .submit_shell(root.clone(), "echo after-turn", None, false, false)
        .unwrap();
    match queued {
        blyte_cli::session::ShellSubmission::Queued(q) => {
            assert!(q.queued);
            assert_eq!(q.command, "echo after-turn");
            assert!(q.quiet);
        }
        blyte_cli::session::ShellSubmission::Completed(_) => panic!("expected queued submission"),
    }
    assert!(session.info().queued >= 1);

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    while session.info().busy && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert_eq!(calls.lock().unwrap().len(), 1);
    let entries = session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, exit_code, .. }
            if command == "echo after-turn" && *exit_code == 0 && output.contains("after-turn")
    )));

    struct CancellableBlockingRunner {
        started: mpsc::Sender<()>,
        cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    }
    impl PromptRunner for CancellableBlockingRunner {
        fn set_cancel_flag(&mut self, cancel: Arc<std::sync::atomic::AtomicBool>) {
            self.cancel = Some(cancel);
        }
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            let _ = self.started.send(());
            let deadline = Instant::now() + WAIT;
            while Instant::now() < deadline {
                if self
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(std::sync::atomic::Ordering::SeqCst))
                {
                    return Err("interrupted".to_string());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        }
    }
    let (cancel_started_tx, cancel_started_rx) = mpsc::channel();
    let cancel_session = Session::start(
        Box::new(CancellableBlockingRunner {
            started: cancel_started_tx,
            cancel: None,
        }),
        "gemini-4-neon".to_string(),
    );
    cancel_session.submit("long turn", Vec::new()).unwrap();
    cancel_started_rx.recv_timeout(WAIT).unwrap();

    let interrupted = cancel_session
        .submit_shell(root, "echo urgent-shell", None, false, true)
        .unwrap();
    match interrupted {
        blyte_cli::session::ShellSubmission::Completed(res) => {
            assert_eq!(res.exit_code, 0);
            assert!(res.output.contains("urgent-shell"));
        }
        blyte_cli::session::ShellSubmission::Queued(_) => {
            panic!("expected interrupt shell to execute immediately")
        }
    }
}

#[test]
fn live_reload_agents_md_across_session_turns() {
    struct EnvAndPolicyGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for EnvAndPolicyGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    struct RecordingAgentRunner {
        inner: blyte_cli::session::AgentRunner,
        turns: Arc<Mutex<Vec<(bool, usize, String)>>>,
    }

    impl PromptRunner for RecordingAgentRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            let changed = self.inner.refresh_instructions()?;
            let instructions = self
                .inner
                .instructions()
                .expect("conversation instructions set");
            self.turns.lock().unwrap().push((
                changed,
                instructions.as_ptr() as usize,
                instructions.to_string(),
            ));
            emit(EntryBody::Turn {
                n: 1,
                text: "ok".to_string(),
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            });
            Ok(())
        }
    }

    fn bump_mtime(path: &std::path::Path, seconds_ahead: u64) {
        let meta = std::fs::metadata(path).unwrap();
        let next = meta
            .modified()
            .unwrap()
            .checked_add(Duration::from_secs(seconds_ahead))
            .unwrap();
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(next).unwrap();
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = EnvAndPolicyGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: repo.path().to_path_buf(),
        sandbox: "on".to_string(),
        ..Default::default()
    };
    let turns = Arc::new(Mutex::new(Vec::new()));
    let turns_ref = Arc::clone(&turns);
    let session = Session::start_with_log("gemini-4-neon".into(), None, move |approver| {
        let inner = blyte_cli::session::AgentRunner::try_new(&cfg, approver).unwrap();
        Box::new(RecordingAgentRunner {
            inner,
            turns: turns_ref,
        })
    })
    .unwrap();

    let submit_and_wait = |prompt: &str, expected_turns: usize| {
        session.submit(prompt, Vec::new()).unwrap();
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if turns.lock().unwrap().len() >= expected_turns && !session.info().busy {
                return turns.lock().unwrap()[expected_turns - 1].clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for turn {expected_turns}");
    };

    let repo_agents = repo.path().join("AGENTS.md");
    let user_agents = xdg.path().join("blyte").join("AGENTS.md");
    std::fs::create_dir_all(user_agents.parent().unwrap()).unwrap();

    let (changed1, ptr1, text1) = submit_and_wait("turn 1", 1);
    assert!(!changed1);
    assert!(!text1.contains("## Repository rules"));
    assert!(!text1.contains("## User rules"));

    let (changed2, ptr2, text2) = submit_and_wait("turn 2", 2);
    assert!(!changed2);
    assert_eq!(ptr2, ptr1);
    assert_eq!(text2, text1);

    std::fs::write(&repo_agents, "SESSION_REPO_RULE_V1\n").unwrap();
    let (changed3, ptr3, text3) = submit_and_wait("turn 3", 3);
    assert!(changed3);
    assert!(text3.contains("## Repository rules"));
    assert!(text3.contains("SESSION_REPO_RULE_V1"));

    let (changed4, ptr4, text4) = submit_and_wait("turn 4", 4);
    assert!(!changed4);
    assert_eq!(ptr4, ptr3);
    assert_eq!(text4, text3);

    std::fs::write(&repo_agents, "SESSION_REPO_RULE_V2\n").unwrap();
    bump_mtime(&repo_agents, 2);
    let (changed5, _, text5) = submit_and_wait("turn 5", 5);
    assert!(changed5);
    assert!(text5.contains("SESSION_REPO_RULE_V2"));
    assert!(!text5.contains("SESSION_REPO_RULE_V1"));

    std::fs::write(&user_agents, "SESSION_USER_RULE_V1\n").unwrap();
    let (changed6, _, text6) = submit_and_wait("turn 6", 6);
    assert!(changed6);
    assert!(text6.contains("## User rules"));
    assert!(text6.contains("SESSION_USER_RULE_V1"));
    assert!(text6.contains("SESSION_REPO_RULE_V2"));

    std::fs::write(&user_agents, "SESSION_USER_RULE_V2\n").unwrap();
    bump_mtime(&user_agents, 2);
    let (changed7, _, text7) = submit_and_wait("turn 7", 7);
    assert!(changed7);
    assert!(text7.contains("SESSION_USER_RULE_V2"));
    assert!(!text7.contains("SESSION_USER_RULE_V1"));

    std::fs::remove_file(&repo_agents).unwrap();
    let (changed8, _, text8) = submit_and_wait("turn 8", 8);
    assert!(changed8);
    assert!(!text8.contains("## Repository rules"));
    assert!(!text8.contains("SESSION_REPO_RULE_V2"));
    assert!(text8.contains("SESSION_USER_RULE_V2"));

    std::fs::remove_file(&user_agents).unwrap();
    let (changed9, ptr9, text9) = submit_and_wait("turn 9", 9);
    assert!(changed9);
    assert!(!text9.contains("## User rules"));
    assert!(!text9.contains("SESSION_USER_RULE_V2"));

    let (changed10, ptr10, text10) = submit_and_wait("turn 10", 10);
    assert!(!changed10);
    assert_eq!(ptr10, ptr9);
    assert_eq!(text10, text9);
}

#[test]
fn agent_runner_run_surfaces_genuine_agents_md_read_error_on_next_turn() {
    struct EnvAndPolicyGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for EnvAndPolicyGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = EnvAndPolicyGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    let repo_agents = repo.path().join("AGENTS.md");
    std::fs::write(&repo_agents, "INITIAL_VALID_RULE\n").unwrap();

    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: repo.path().to_path_buf(),
        sandbox: "on".to_string(),
        ..Default::default()
    };
    let session = Session::start_with_log("gemini-4-neon".into(), None, move |approver| {
        Box::new(blyte_cli::session::AgentRunner::try_new(&cfg, approver).unwrap())
    })
    .unwrap();

    std::fs::write(&repo_agents, [0xff, 0xfe, 0xfd]).unwrap();
    let meta = std::fs::metadata(&repo_agents).unwrap();
    let next = meta
        .modified()
        .unwrap()
        .checked_add(Duration::from_secs(2))
        .unwrap();
    std::fs::OpenOptions::new()
        .write(true)
        .open(&repo_agents)
        .unwrap()
        .set_modified(next)
        .unwrap();

    session
        .submit("trigger live reload error", Vec::new())
        .unwrap();
    let entries = wait_for_entries(&session, 3);
    let err_msg = entries
        .iter()
        .find_map(|e| match &e.body {
            EntryBody::Error { message } => Some(message.as_str()),
            _ => None,
        })
        .expect("expected genuine AGENTS.md read error to surface on session");
    assert!(err_msg.contains("failed to read"), "{err_msg}");
    assert!(err_msg.contains("AGENTS.md"), "{err_msg}");
}

#[test]
fn live_reload_agents_md_worktree_fallback_create_and_delete() {
    struct EnvAndPolicyGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for EnvAndPolicyGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let main_repo = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = EnvAndPolicyGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "chore: init",
        ])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = wt_parent.path().join("wt");
    assert!(std::process::Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "wip/live-reload",
            wt_path.to_str().unwrap(),
        ])
        .current_dir(main_repo.path())
        .status()
        .unwrap()
        .success());

    let main_agents = main_repo.path().join("AGENTS.md");
    let wt_agents = wt_path.join("AGENTS.md");
    std::fs::write(&main_agents, "MAIN_WORKTREE_RULE\n").unwrap();

    let approver: Arc<dyn Approver> = Arc::new(blyte_agent::approval::NoApprover);
    let mut runner = blyte_cli::session::AgentRunner::try_new(
        &blyte_cli::repl::ReplConfig {
            repo_root: wt_path.clone(),
            sandbox: "on".to_string(),
            ..Default::default()
        },
        approver,
    )
    .unwrap();

    assert!(runner
        .instructions()
        .unwrap()
        .contains("MAIN_WORKTREE_RULE"));
    assert!(!runner.refresh_instructions().unwrap());

    std::fs::write(&wt_agents, "WORKTREE_OVERRIDE_RULE\n").unwrap();
    assert!(runner.refresh_instructions().unwrap());
    assert!(runner
        .instructions()
        .unwrap()
        .contains("WORKTREE_OVERRIDE_RULE"));
    assert!(!runner
        .instructions()
        .unwrap()
        .contains("MAIN_WORKTREE_RULE"));

    std::fs::remove_file(&wt_agents).unwrap();
    assert!(runner.refresh_instructions().unwrap());
    assert!(runner
        .instructions()
        .unwrap()
        .contains("MAIN_WORKTREE_RULE"));
    assert!(!runner
        .instructions()
        .unwrap()
        .contains("WORKTREE_OVERRIDE_RULE"));

    std::fs::remove_file(&main_agents).unwrap();
    assert!(runner.refresh_instructions().unwrap());
    assert!(!runner
        .instructions()
        .unwrap()
        .contains("## Repository rules"));
}

#[test]
fn cancel_active_handles_idle_active_turn_and_running_shell_command() {
    use blyte_cli::session::{CancelKind, CancelResult};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct BlockingCancellableRunner {
        started: mpsc::Sender<()>,
        cancel: Option<Arc<AtomicBool>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl PromptRunner for BlockingCancellableRunner {
        fn set_cancel_flag(&mut self, cancel: Arc<AtomicBool>) {
            self.cancel = Some(cancel);
        }

        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.calls.lock().unwrap().push(prompt.to_string());
            let _ = self.started.send(());
            let deadline = Instant::now() + WAIT;
            while Instant::now() < deadline {
                if self
                    .cancel
                    .as_ref()
                    .is_some_and(|c| c.load(Ordering::SeqCst))
                {
                    return Err("cancelled".to_string());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let (started_tx, started_rx) = mpsc::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let session = Session::start(
        Box::new(BlockingCancellableRunner {
            started: started_tx,
            cancel: None,
            calls: Arc::clone(&calls),
        }),
        "gemini-4-neon".to_string(),
    );

    assert_eq!(
        session.cancel_active().unwrap(),
        CancelResult {
            cancelled: false,
            kind: CancelKind::None,
        }
    );

    session.submit("long running turn", Vec::new()).unwrap();
    started_rx.recv_timeout(WAIT).unwrap();
    assert!(session.info().busy);

    assert_eq!(
        session.cancel_active().unwrap(),
        CancelResult {
            cancelled: true,
            kind: CancelKind::Turn,
        }
    );
    let turn_deadline = Instant::now() + WAIT;
    while session.info().busy && Instant::now() < turn_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert_eq!(calls.lock().unwrap().len(), 1);

    let session_for_shell = session.clone();
    let root_for_shell = root.clone();
    let shell_started = Instant::now();
    let shell_handle = std::thread::spawn(move || {
        session_for_shell.submit_shell(root_for_shell, "sleep 30", None, true, false)
    });

    let busy_deadline = Instant::now() + WAIT;
    while !session.info().busy && Instant::now() < busy_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.info().busy);

    let shell_cancel = session.cancel_active().unwrap();
    assert_eq!(
        shell_cancel,
        CancelResult {
            cancelled: true,
            kind: CancelKind::Shell,
        }
    );

    let shell_res = shell_handle.join().unwrap().unwrap();
    let elapsed = shell_started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "expected cancelled shell command to exit promptly, took {elapsed:?}"
    );
    match shell_res {
        blyte_cli::session::ShellSubmission::Completed(res) => {
            assert_eq!(res.exit_code, 130);
            assert!(!res.timed_out);
            assert!(
                res.output.contains("[cancelled]"),
                "expected [cancelled] in output, got: {:?}",
                res.output
            );
        }
        blyte_cli::session::ShellSubmission::Queued(_) => {
            panic!("expected shell command to complete with cancelled result");
        }
    }

    let idle_deadline = Instant::now() + WAIT;
    while session.info().busy && Instant::now() < idle_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert_eq!(
        calls.lock().unwrap().len(),
        1,
        "cancelled ! shell command must not wake the model"
    );
    assert_eq!(
        session.cancel_active().unwrap(),
        CancelResult {
            cancelled: false,
            kind: CancelKind::None,
        }
    );
}

#[test]
fn unread_reply_state_persists_across_resume_and_clears_on_seen_or_submit() {
    use blyte_cli::surface_registry::SurfaceState;

    struct QuickReplyRunner;

    impl PromptRunner for QuickReplyRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            emit(EntryBody::Turn {
                n: 1,
                text: format!("reply to {prompt}"),
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            });
            Ok(())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let log_path = tmp.path().join("entries.jsonl");

    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(QuickReplyRunner)
    })
    .unwrap();
    assert_eq!(session.info().state, SurfaceState::Idle);

    session.submit("hello unseen", Vec::new()).unwrap();
    let entries = wait_for_entries(&session, 3);
    assert!(matches!(
        entries.last().map(|e| &e.body),
        Some(EntryBody::Idle { .. })
    ));
    assert_eq!(session.info().state, SurfaceState::Replied);
    drop(session);

    let resumed = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(QuickReplyRunner)
    })
    .unwrap();
    assert_eq!(
        resumed.info().state,
        SurfaceState::Replied,
        "unread reply must persist across resume/reload"
    );

    resumed.mark_seen();
    assert_eq!(resumed.info().state, SurfaceState::Idle);
    drop(resumed);

    let resumed_after_seen =
        Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
            Box::new(QuickReplyRunner)
        })
        .unwrap();
    assert_eq!(
        resumed_after_seen.info().state,
        SurfaceState::Idle,
        "mark_seen must persist Idle across subsequent resume"
    );

    resumed_after_seen
        .submit("second unseen", Vec::new())
        .unwrap();
    let target_len = resumed_after_seen.entries_after(0, Duration::ZERO).len() + 2;
    let _ = wait_for_entries(&resumed_after_seen, target_len);
    assert_eq!(resumed_after_seen.info().state, SurfaceState::Replied);

    let shell_res = resumed_after_seen
        .submit_shell(tmp.path().to_path_buf(), "true", None, false, false)
        .unwrap();
    assert!(matches!(
        shell_res,
        blyte_cli::session::ShellSubmission::Completed(_)
    ));
    assert_eq!(resumed_after_seen.info().state, SurfaceState::Idle);
    drop(resumed_after_seen);

    let resumed_after_shell =
        Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
            Box::new(QuickReplyRunner)
        })
        .unwrap();
    assert_eq!(
        resumed_after_shell.info().state,
        SurfaceState::Idle,
        "submitting a shell command must clear unread reply across resume"
    );
    drop(resumed_after_shell);

    let legacy_dir = tempfile::tempdir().unwrap();
    let legacy_log = legacy_dir.path().join("entries.jsonl");
    std::fs::write(
        &legacy_log,
        "{\"seq\":1,\"ts\":1,\"kind\":\"idle\",\"turns\":1,\"cost_usd\":null}\n",
    )
    .unwrap();
    let legacy_session = Session::start_with_log("gemini-4-neon".into(), Some(legacy_log), |_| {
        Box::new(QuickReplyRunner)
    })
    .unwrap();
    assert_eq!(
        legacy_session.info().state,
        SurfaceState::Idle,
        "legacy surface dir without notification_state.json must resume as Idle"
    );
}

#[test]
fn cancel_queued_removes_chat_and_shell_items_emits_entry_and_replays_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let log_path = tmp.path().join("entries.jsonl");
    let sentinel = root.join("cancelled_shell_must_not_exist");

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Block {
            entered: entered_tx,
            release: release_rx,
            emit: vec![EntryBody::Turn {
                n: 1,
                text: "first done".into(),
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            }],
        },
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "third done".into(),
            input_tokens: 10,
            output_tokens: 5,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }]),
    ]);

    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(runner)
    })
    .unwrap();

    let s1 = session.submit("first running", Vec::new()).unwrap();
    assert_eq!(s1, 1);
    entered_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for first turn to start");

    assert_eq!(
        session.cancel_queued(s1),
        Ok(false),
        "already running turn must return Ok(false)"
    );
    assert_eq!(
        session.cancel_queued(999_999),
        Ok(false),
        "unknown seq must return Ok(false)"
    );

    let s2 = session.submit("second cancelled", Vec::new()).unwrap();
    let s3 = session.submit("third kept", Vec::new()).unwrap();
    assert_eq!(s2, 2);
    assert_eq!(s3, 3);

    let shell_cmd = format!("touch {}", sentinel.display());
    let queued_shell = match session
        .submit_shell(root.clone(), &shell_cmd, None, true, false)
        .unwrap()
    {
        blyte_cli::session::ShellSubmission::Queued(q) => q,
        blyte_cli::session::ShellSubmission::Completed(_) => {
            panic!("expected shell command to be queued while busy")
        }
    };
    assert!(queued_shell.seq > 0);
    assert_eq!(session.info().queued, 3);

    let waiter_session = session.clone();
    let after_before_cancel = session.info().last_seq;
    let waiter =
        std::thread::spawn(move || waiter_session.entries_after(after_before_cancel, WAIT));
    std::thread::sleep(Duration::from_millis(40));

    assert_eq!(session.cancel_queued(s2), Ok(true));
    assert_eq!(session.info().queued, 2);
    assert_eq!(
        session.cancel_queued(s2),
        Ok(false),
        "second cancel of same seq must return Ok(false)"
    );

    let woken = waiter.join().unwrap();
    assert!(
        woken
            .iter()
            .any(|e| e.body == EntryBody::QueuedCancelled { seq: s2 }),
        "long-poll waiter must receive QueuedCancelled for seq {s2}: {woken:?}"
    );

    assert_eq!(session.cancel_queued(queued_shell.seq), Ok(true));
    assert_eq!(session.info().queued, 1);
    assert_eq!(session.cancel_queued(queued_shell.seq), Ok(false));

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    while (session.info().busy || session.info().queued > 0) && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert_eq!(session.info().queued, 0);

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(recorded, vec!["first running", "third kept"]);
    assert!(
        !sentinel.exists(),
        "cancelled queued shell command must never execute"
    );

    let entries = session.entries_after(0, Duration::ZERO);
    assert!(
        entries
            .iter()
            .all(|e| !matches!(e.body, EntryBody::ShellCommand { .. })),
        "cancelled shell must not produce ShellCommand entry: {entries:?}"
    );
    let cancel_entries: Vec<&Entry> = entries
        .iter()
        .filter(|e| matches!(e.body, EntryBody::QueuedCancelled { .. }))
        .collect();
    assert_eq!(cancel_entries.len(), 2);
    assert_eq!(
        cancel_entries[0].body,
        EntryBody::QueuedCancelled { seq: s2 }
    );
    assert_eq!(
        cancel_entries[1].body,
        EntryBody::QueuedCancelled {
            seq: queued_shell.seq
        }
    );

    let wire = serde_json::to_value(cancel_entries[0]).unwrap();
    assert_eq!(wire["kind"], "queued_cancelled");
    assert_eq!(wire["seq"], cancel_entries[0].seq);
    assert_eq!(wire["target_seq"], s2);
    let roundtrip: Entry = serde_json::from_value(wire).unwrap();
    assert_eq!(&roundtrip, cancel_entries[0]);

    let replayed_msgs = blyte_cli::session::replay_conversation_from_entries(&entries);
    assert!(
        !replayed_msgs
            .iter()
            .any(|m| matches!(m, blyte_provider::Message::User(t) if t == "second cancelled")),
        "cancelled queued user message must be excluded from conversation replay: {replayed_msgs:?}"
    );
    assert!(
        replayed_msgs
            .iter()
            .any(|m| matches!(m, blyte_provider::Message::User(t) if t == "third kept")),
        "kept queued user message must remain in conversation replay: {replayed_msgs:?}"
    );

    drop(session);
    let (runner_after_reload, _) = ScriptedRunner::new(Vec::new());
    let reloaded = Session::start_with_log("gemini-4-neon".into(), Some(log_path), |_| {
        Box::new(runner_after_reload)
    })
    .unwrap();
    let reloaded_entries = reloaded.entries_after(0, Duration::ZERO);
    assert!(
        reloaded_entries
            .iter()
            .any(|e| e.body == EntryBody::QueuedCancelled { seq: s2 }),
        "reloaded transcript must preserve QueuedCancelled entries: {reloaded_entries:?}"
    );
}

#[test]
fn yolo_toggle_updates_conversation_instructions_on_next_turn() {
    struct EnvAndPolicyGuard {
        _lock: std::sync::MutexGuard<'static, ()>,
        prev_xdg: Option<std::ffi::OsString>,
        prev_approval: Option<blyte_agent::approval::ApprovalConfig>,
        prev_scope: Option<blyte_agent::tools::WriteScope>,
    }

    impl Drop for EnvAndPolicyGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_write_scope(self.prev_scope.take());
            blyte_agent::tools::set_approval(self.prev_approval.take());
            match &self.prev_xdg {
                Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
                None => std::env::remove_var("XDG_CONFIG_HOME"),
            }
        }
    }

    struct YoloRecordingRunner {
        inner: blyte_cli::session::AgentRunner,
        turns: Arc<Mutex<Vec<(bool, String)>>>,
    }

    impl PromptRunner for YoloRecordingRunner {
        fn set_permission_mode_flag(&mut self, mode: Arc<std::sync::atomic::AtomicU8>) {
            self.inner.set_permission_mode_flag(mode);
        }

        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            let changed = self.inner.refresh_instructions()?;
            let instructions = self
                .inner
                .instructions()
                .expect("conversation instructions set")
                .to_string();
            self.turns.lock().unwrap().push((changed, instructions));
            emit(EntryBody::Turn {
                n: 1,
                text: "ok".to_string(),
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            });
            Ok(())
        }
    }

    let lock = GLOBAL_POLICY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let repo = tempfile::tempdir().unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap()
        .success());
    let xdg = tempfile::tempdir().unwrap();
    let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
    let prev_approval = blyte_agent::tools::approval();
    let prev_scope = blyte_agent::tools::write_scope();
    std::env::set_var("XDG_CONFIG_HOME", xdg.path());
    let _guard = EnvAndPolicyGuard {
        _lock: lock,
        prev_xdg,
        prev_approval,
        prev_scope,
    };

    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: repo.path().to_path_buf(),
        sandbox: "on".to_string(),
        ..Default::default()
    };
    let turns = Arc::new(Mutex::new(Vec::new()));
    let turns_ref = Arc::clone(&turns);
    let session = Session::start_with_log("gemini-4-neon".into(), None, move |approver| {
        let inner = blyte_cli::session::AgentRunner::try_new(&cfg, approver).unwrap();
        Box::new(YoloRecordingRunner {
            inner,
            turns: turns_ref,
        })
    })
    .unwrap();

    let submit_and_wait = |prompt: &str, expected_turns: usize| {
        session.submit(prompt, Vec::new()).unwrap();
        let deadline = Instant::now() + WAIT;
        while Instant::now() < deadline {
            if turns.lock().unwrap().len() >= expected_turns && !session.info().busy {
                return turns.lock().unwrap()[expected_turns - 1].clone();
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("timed out waiting for turn {expected_turns}");
    };

    let (changed1, text1) = submit_and_wait("turn 1 ask", 1);
    assert!(!changed1);
    assert!(text1.contains(blyte_cli::conversation_text::SANDBOX_ON_PARAGRAPH));
    assert!(text1.contains("needs the user's approval"));
    assert!(!text1.contains(blyte_cli::conversation_text::TRUSTED_MODE_PARAGRAPH));
    assert!(!text1.contains(blyte_cli::conversation_text::AUTO_MODE_PARAGRAPH));

    session.set_permission_mode(blyte_cli::config::PermissionMode::Trusted);
    let (changed2, text2) = submit_and_wait("turn 2 trusted", 2);
    assert!(changed2);
    assert!(text2.contains(blyte_cli::conversation_text::TRUSTED_MODE_PARAGRAPH));
    assert!(!text2.contains(blyte_cli::conversation_text::AUTO_MODE_PARAGRAPH));
    assert!(!text2.contains("needs the user's approval"));

    session.set_yolo(true);
    let (changed3, text3) = submit_and_wait("turn 3 auto", 3);
    assert!(changed3);
    assert!(text3.contains(blyte_cli::conversation_text::AUTO_MODE_PARAGRAPH));
    assert!(!text3.contains(blyte_cli::conversation_text::TRUSTED_MODE_PARAGRAPH));
    assert!(!text3.contains("needs the user's approval"));

    let (changed4, text4) = submit_and_wait("turn 4 auto unchanged", 4);
    assert!(!changed4);
    assert_eq!(text4, text3);

    session.set_yolo(false);
    let (changed5, text5) = submit_and_wait("turn 5 ask again", 5);
    assert!(changed5);
    assert_eq!(text5, text1);
    assert!(text5.contains(blyte_cli::conversation_text::SANDBOX_ON_PARAGRAPH));
    assert!(!text5.contains(blyte_cli::conversation_text::AUTO_MODE_PARAGRAPH));
    assert!(!text5.contains(blyte_cli::conversation_text::TRUSTED_MODE_PARAGRAPH));
}

#[test]
fn shell_wake_model_inlines_redacted_output_without_duplication_while_quiet_records_silently() {
    use blyte_cli::conversation_store::ConversationStore;
    use blyte_cli::session::{
        AgentRunner, ShellCommandRecord, ShellSubmission, SHELL_CONTEXT_MAX_OUTPUT_BYTES,
    };

    struct ShellHistoryRunner {
        inner: AgentRunner,
        followup_prompts: Arc<Mutex<Vec<String>>>,
        recorded_shell_calls: Arc<Mutex<Vec<String>>>,
    }

    impl PromptRunner for ShellHistoryRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.followup_prompts
                .lock()
                .unwrap()
                .push(prompt.to_string());
            emit(EntryBody::Turn {
                n: 1,
                text: "handled shell followup".to_string(),
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            });
            Ok(())
        }

        fn record_shell_command(&mut self, record: &ShellCommandRecord<'_>) -> Result<(), String> {
            let ctx = blyte_cli::session::build_redacted_shell_context(
                record.root,
                record.command,
                record.exit_code,
                record.output,
                record.truncated,
                record.timed_out,
                None,
                record.mcp,
            )?;
            self.recorded_shell_calls.lock().unwrap().push(ctx);
            self.inner.record_shell_command(record)
        }

        fn redact_shell_followup_text(&self, root: &std::path::Path, text: String) -> String {
            self.inner.redact_shell_followup_text(root, text)
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let secret = "inline-shell-secret-987654321";
    std::fs::write(root.join(".env"), format!("SHELL_SECRET={secret}\n")).unwrap();

    let store_path = tmp.path().join("conversation.json");
    let store = ConversationStore::new_for_fresh(store_path.clone()).unwrap();
    let cfg = blyte_cli::repl::ReplConfig {
        repo_root: root.clone(),
        sandbox: "off".to_string(),
        ..Default::default()
    };

    let followup_prompts = Arc::new(Mutex::new(Vec::new()));
    let recorded_shell_calls = Arc::new(Mutex::new(Vec::new()));
    let fp_ref = Arc::clone(&followup_prompts);
    let rec_ref = Arc::clone(&recorded_shell_calls);

    let session = Session::start_with("gemini-4-neon".to_string(), move |approver| {
        let inner =
            AgentRunner::try_new_with_conversation(&cfg, approver, Some(store), None).unwrap();
        Box::new(ShellHistoryRunner {
            inner,
            followup_prompts: fp_ref,
            recorded_shell_calls: rec_ref,
        })
    });

    let wake_cmd = format!(
        "echo \"stdout-marker secret={secret}\" && echo \"stderr-marker secret={secret}\" >&2"
    );
    let wake_res = match session
        .submit_shell(root.clone(), &wake_cmd, None, true, false)
        .unwrap()
    {
        ShellSubmission::Completed(res) => res,
        ShellSubmission::Queued(_) => panic!("expected immediate shell completion"),
    };
    assert_eq!(wake_res.exit_code, 0);
    assert!(!wake_res.output.contains(secret));

    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if !session.info().busy && followup_prompts.lock().unwrap().len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    {
        let prompts = followup_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("completed"), "prompt={}", prompts[0]);
        assert!(prompts[0].contains("exit code 0"), "prompt={}", prompts[0]);
        assert!(
            prompts[0].contains("stdout-marker"),
            "stdout missing from inline follow-up prompt: {}",
            prompts[0]
        );
        assert!(
            prompts[0].contains("stderr-marker"),
            "stderr missing from inline follow-up prompt: {}",
            prompts[0]
        );
        assert!(
            prompts[0].contains("[redacted SHELL_SECRET]"),
            "redaction marker missing: {}",
            prompts[0]
        );
        assert!(
            !prompts[0].contains(secret),
            "secret leaked into inline follow-up prompt: {}",
            prompts[0]
        );
        assert!(
            !prompts[0].contains("in the conversation above"),
            "follow-up prompt should embed output directly: {}",
            prompts[0]
        );
    }
    assert!(
        recorded_shell_calls.lock().unwrap().is_empty(),
        "wake_model = true must not duplicate shell output via record_shell_command"
    );

    let fail_cmd = "echo \"boom-stderr\" >&2 && exit 4";
    let fail_res = match session
        .submit_shell(root.clone(), fail_cmd, None, true, false)
        .unwrap()
    {
        ShellSubmission::Completed(res) => res,
        ShellSubmission::Queued(_) => panic!("expected immediate shell completion"),
    };
    assert_eq!(fail_res.exit_code, 4);

    let deadline2 = Instant::now() + WAIT;
    while Instant::now() < deadline2 {
        if !session.info().busy && followup_prompts.lock().unwrap().len() == 2 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    {
        let prompts = followup_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 2);
        assert!(prompts[1].contains("failed"), "prompt={}", prompts[1]);
        assert!(prompts[1].contains("exit code 4"), "prompt={}", prompts[1]);
        assert!(
            prompts[1].contains("boom-stderr"),
            "failing stderr missing from inline follow-up prompt: {}",
            prompts[1]
        );
    }
    assert!(recorded_shell_calls.lock().unwrap().is_empty());

    let big_cmd =
        "python3 -c 'print(\"INLINE_HEAD\"); print(\"x\" * 80000); print(\"INLINE_TAIL\")'";
    let big_res = match session
        .submit_shell(root.clone(), big_cmd, None, true, false)
        .unwrap()
    {
        ShellSubmission::Completed(res) => res,
        ShellSubmission::Queued(_) => panic!("expected immediate shell completion"),
    };
    assert_eq!(big_res.exit_code, 0);

    let deadline3 = Instant::now() + WAIT;
    while Instant::now() < deadline3 {
        if !session.info().busy && followup_prompts.lock().unwrap().len() == 3 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    {
        let prompts = followup_prompts.lock().unwrap();
        assert_eq!(prompts.len(), 3);
        assert!(prompts[2].contains("INLINE_HEAD"));
        assert!(prompts[2].contains("INLINE_TAIL"));
        assert!(prompts[2].contains("bytes elided ...]"));
        assert!(prompts[2].contains("[output truncated]"));
        assert!(
            prompts[2].len() < SHELL_CONTEXT_MAX_OUTPUT_BYTES + 1024,
            "inline follow-up prompt must stay bounded to SHELL_CONTEXT_MAX_OUTPUT_BYTES, got {} bytes",
            prompts[2].len()
        );
    }
    assert!(recorded_shell_calls.lock().unwrap().is_empty());

    let quiet_cmd = format!("echo \"quiet-stdout secret={secret}\" && echo \"quiet-stderr\" >&2");
    let quiet_res = match session
        .submit_shell(root, &quiet_cmd, None, false, false)
        .unwrap()
    {
        ShellSubmission::Completed(res) => res,
        ShellSubmission::Queued(_) => panic!("expected immediate quiet shell completion"),
    };
    assert_eq!(quiet_res.exit_code, 0);
    std::thread::sleep(Duration::from_millis(80));
    assert!(!session.info().busy);
    assert_eq!(
        followup_prompts.lock().unwrap().len(),
        3,
        "quiet !! command must not trigger a model follow-up turn"
    );

    let recorded = recorded_shell_calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert!(recorded[0].contains("quiet-stdout"));
    assert!(recorded[0].contains("quiet-stderr"));
    assert!(recorded[0].contains("[redacted SHELL_SECRET]"));
    assert!(!recorded[0].contains(secret));

    let (_store2, loaded_opt) = ConversationStore::load(store_path).unwrap();
    let loaded = loaded_opt.expect("quiet command must persist into conversation store");
    assert_eq!(loaded.messages.len(), 1);
    match &loaded.messages[0] {
        blyte_provider::Message::User(text) => {
            assert!(text.contains("quiet-stdout"));
            assert!(text.contains("quiet-stderr"));
            assert!(!text.contains(secret));
        }
        other => panic!("expected Message::User for quiet shell command, got {other:?}"),
    }
}

#[test]
fn entries_tail_and_before_paginate_ordered_slices_and_handle_boundaries() {
    let (runner, _) = ScriptedRunner::new(vec![
        ScriptAction::Ok(vec![
            EntryBody::Turn {
                n: 1,
                text: "reply 1".into(),
                input_tokens: 10,
                output_tokens: 5,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            },
            EntryBody::ToolStarted {
                name: "read".into(),
                input: "a.rs".into(),
            },
            EntryBody::ToolFinished {
                name: "read".into(),
                summary: "ok".into(),
                is_error: false,
                attachments: Vec::new(),
            },
        ]),
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "reply 2".into(),
            input_tokens: 12,
            output_tokens: 6,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }]),
        ScriptAction::Ok(vec![EntryBody::Turn {
            n: 1,
            text: "reply 3".into(),
            input_tokens: 14,
            output_tokens: 7,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }]),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    let (empty_tail, empty_has_more, empty_last_seq) = session.entries_tail(10);
    assert!(empty_tail.is_empty());
    assert!(!empty_has_more);
    assert_eq!(empty_last_seq, 0);

    let (empty_before, empty_before_more) = session.entries_before(10, 10);
    assert!(empty_before.is_empty());
    assert!(!empty_before_more);

    session.submit("first", Vec::new()).unwrap();
    wait_for_entries(&session, 5);
    session.submit("second", Vec::new()).unwrap();
    wait_for_entries(&session, 8);
    session.submit("third", Vec::new()).unwrap();
    let all = wait_for_entries(&session, 11);
    let all_seqs: Vec<u64> = all.iter().map(|e| e.seq).collect();
    assert_eq!(all_seqs, (1..=11).collect::<Vec<u64>>());

    let (tail_zero, has_more_zero, last_seq_zero) = session.entries_tail(0);
    assert!(tail_zero.is_empty());
    assert!(has_more_zero);
    assert_eq!(last_seq_zero, 11);

    let (tail_4, has_more_4, last_seq_4) = session.entries_tail(4);
    assert_eq!(
        tail_4.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        vec![8, 9, 10, 11]
    );
    assert!(has_more_4);
    assert_eq!(last_seq_4, 11);

    let (tail_exact, has_more_exact, last_seq_exact) = session.entries_tail(11);
    assert_eq!(
        tail_exact.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        all_seqs
    );
    assert!(!has_more_exact);
    assert_eq!(last_seq_exact, 11);

    let (tail_over, has_more_over, last_seq_over) = session.entries_tail(100);
    assert_eq!(
        tail_over.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        all_seqs
    );
    assert!(!has_more_over);
    assert_eq!(last_seq_over, 11);

    let (page2, page2_more) = session.entries_before(8, 4);
    assert_eq!(
        page2.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        vec![4, 5, 6, 7]
    );
    assert!(page2_more);

    let (page3, page3_more) = session.entries_before(4, 4);
    assert_eq!(
        page3.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        vec![1, 2, 3]
    );
    assert!(!page3_more);

    let (exact_boundary, exact_boundary_more) = session.entries_before(4, 3);
    assert_eq!(
        exact_boundary.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        vec![1, 2, 3]
    );
    assert!(!exact_boundary_more);

    let (before_first, before_first_more) = session.entries_before(1, 5);
    assert!(before_first.is_empty());
    assert!(!before_first_more);

    let (before_zero, before_zero_more) = session.entries_before(0, 5);
    assert!(before_zero.is_empty());
    assert!(!before_zero_more);

    let (before_beyond, before_beyond_more) = session.entries_before(999, 3);
    assert_eq!(
        before_beyond.iter().map(|e| e.seq).collect::<Vec<u64>>(),
        vec![9, 10, 11]
    );
    assert!(before_beyond_more);

    let (before_zero_limit, before_zero_limit_more) = session.entries_before(5, 0);
    assert!(before_zero_limit.is_empty());
    assert!(before_zero_limit_more);
}

#[test]
fn human_messages_prioritize_ahead_of_queued_peer_messages_while_preserving_fifo_and_interrupts() {
    use blyte_cli::session::{peer_prompt, PeerDelivery};

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Block {
            entered: entered_tx,
            release: release_rx,
            emit: Vec::new(),
        },
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("initial busy turn", Vec::new()).unwrap();
    entered_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for initial turn to start");

    assert_eq!(
        session.submit_peer("peer-a", "repo-a", "peer 1").unwrap(),
        PeerDelivery::Delivered
    );
    assert_eq!(
        session.submit_peer("peer-b", "repo-b", "peer 2").unwrap(),
        PeerDelivery::Delivered
    );
    let human1_seq = session.submit("human 1", Vec::new()).unwrap();
    let human2_seq = session.submit("human 2", Vec::new()).unwrap();
    assert_eq!(
        session.submit_peer("peer-c", "repo-c", "peer 3").unwrap(),
        PeerDelivery::Delivered
    );
    let human_cancelled_seq = session.submit("human cancelled", Vec::new()).unwrap();
    let interrupt_seq = session
        .submit_with_attachments_and_interrupt(
            "urgent interrupt",
            Vec::new(),
            Vec::new(),
            Vec::new(),
            true,
        )
        .unwrap();
    let human3_seq = session.submit("human 3", Vec::new()).unwrap();

    assert!(human1_seq < human2_seq);
    assert!(human2_seq < human_cancelled_seq);
    assert!(human_cancelled_seq < interrupt_seq);
    assert!(interrupt_seq < human3_seq);
    assert_eq!(session.info().queued, 8);

    let peer2_seq = session
        .entries_after(0, Duration::ZERO)
        .into_iter()
        .find_map(|e| match e.body {
            EntryBody::PeerMessage { text, .. } if text == "peer 2" => Some(e.seq),
            _ => None,
        })
        .expect("peer 2 entry seq");

    assert_eq!(session.cancel_queued(human_cancelled_seq), Ok(true));
    assert_eq!(session.cancel_queued(peer2_seq), Ok(true));
    assert_eq!(session.info().queued, 6);

    release_tx.send(()).unwrap();

    let deadline = Instant::now() + WAIT;
    while (session.info().busy || session.info().queued > 0 || calls.lock().unwrap().len() < 7)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert_eq!(session.info().queued, 0);

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(
        recorded,
        vec![
            "initial busy turn".to_string(),
            "urgent interrupt".to_string(),
            "human 1".to_string(),
            "human 2".to_string(),
            "human 3".to_string(),
            peer_prompt("peer-a", "repo-a", "peer 1"),
            peer_prompt("peer-c", "repo-c", "peer 3"),
        ]
    );
}

#[test]
fn update_summary_persists_redacted_partial_updates_bounds_emits_sse_and_survives_reload() {
    use blyte_agent::shell::Shell;
    use blyte_agent::tools::{
        blyte_started_by, execute_with_timeout_for_tool_mode, set_blyte_started_by,
        specs_for_tool_mode, SummaryToolAccess, SummaryToolsGuard, ToolMode,
    };
    use blyte_cli::session::{
        summary_path_for_log, StreamEvent, SurfaceSummary, SurfaceSummaryToolAccess,
        SUMMARY_MAX_GOAL_CHARS, SUMMARY_MAX_LIST_ITEMS,
    };

    struct StubShell;
    impl Shell for StubShell {
        fn exec(
            &self,
            _command: &str,
            _cwd: &std::path::Path,
            _timeout: Duration,
        ) -> Result<blyte_agent::shell::Output, String> {
            Ok(blyte_agent::shell::Output {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }

        fn describe(&self) -> String {
            "stub".to_string()
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let env_secret = "summary-secret-token-9876543210";
    let github_secret = format!("{}_{}", "ghp", "1234567890abcdef1234567890abcdef1234");
    std::fs::write(repo.join(".env"), format!("SUMMARY_SECRET={env_secret}\n")).unwrap();

    let surface_dir = tmp.path().join("surface");
    std::fs::create_dir_all(&surface_dir).unwrap();
    let log_path = surface_dir.join("entries.jsonl");
    let summary_path = summary_path_for_log(&log_path);
    assert_eq!(summary_path, surface_dir.join("summary.json"));

    let (peer_tx, peer_rx) = mpsc::channel();
    struct PeerSummaryCheckRunner {
        repo: std::path::PathBuf,
        store: Option<blyte_cli::session::SurfaceSummaryStore>,
        tx: mpsc::Sender<(bool, bool, String)>,
    }
    impl PromptRunner for PeerSummaryCheckRunner {
        fn set_summary_store(&mut self, store: blyte_cli::session::SurfaceSummaryStore) {
            self.store = Some(store);
        }

        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            let store = self.store.clone().expect("summary store attached");
            let access: Arc<dyn SummaryToolAccess> = Arc::new(SurfaceSummaryToolAccess::new(store));
            let _guard = SummaryToolsGuard::enter(Some(access));
            let exposed = specs_for_tool_mode(ToolMode::Conversation)
                .unwrap()
                .iter()
                .any(|s| s.name == "update_summary");
            let outcome = execute_with_timeout_for_tool_mode(
                &self.repo,
                &StubShell,
                &blyte_agent::fs::LocalFs,
                "update_summary",
                &serde_json::json!({ "goal": "peer overwrite" }),
                Duration::from_secs(5),
                ToolMode::Conversation,
            );
            let _ = self.tx.send((exposed, outcome.is_error, outcome.content));
            Ok(())
        }
    }

    let repo_for_peer = repo.clone();
    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(PeerSummaryCheckRunner {
            repo: repo_for_peer,
            store: None,
            tx: peer_tx,
        })
    })
    .unwrap();

    assert_eq!(session.summary().unwrap(), SurfaceSummary::default());
    assert_eq!(session.summary_updated_at().unwrap(), None);
    assert!(!summary_path.exists());

    let (_draft, stream_sub) = session.subscribe_stream().unwrap();
    let prev_started = blyte_started_by();
    set_blyte_started_by(None);

    let access: Arc<dyn SummaryToolAccess> =
        Arc::new(SurfaceSummaryToolAccess::new(session.summary_store()));
    let _guard = SummaryToolsGuard::enter(Some(access));

    let conv_names: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(conv_names.iter().any(|n| n == "update_summary"));

    for mode in [ToolMode::Implementer, ToolMode::Research] {
        let names: Vec<String> = specs_for_tool_mode(mode)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(
            !names.iter().any(|n| n == "update_summary"),
            "update_summary must not be exposed in {mode:?}"
        );
        let outcome = execute_with_timeout_for_tool_mode(
            &repo,
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "update_summary",
            &serde_json::json!({ "goal": "should fail" }),
            Duration::from_secs(5),
            mode,
        );
        assert!(outcome.is_error);
        assert!(outcome.content.contains("unknown tool"));
    }

    let long_goal = format!(
        "Ship summary backend using {env_secret} and {github_secret} {}",
        "a".repeat(600)
    );
    let mut many_in_progress = vec![
        format!("Audit token {env_secret}"),
        "   ".to_string(),
        format!("Rotate {github_secret}"),
    ];
    for idx in 0..15 {
        many_in_progress.push(format!("Task {idx}"));
    }

    let first_outcome = execute_with_timeout_for_tool_mode(
        &repo,
        &StubShell,
        &blyte_agent::fs::LocalFs,
        "update_summary",
        &serde_json::json!({
            "goal": long_goal,
            "in_progress": many_in_progress,
            "done": ["Landed initial setup"],
            "next": [format!("Verify {env_secret} redaction")]
        }),
        Duration::from_secs(5),
        ToolMode::Conversation,
    );
    assert!(!first_outcome.is_error, "{}", first_outcome.content);
    assert_eq!(first_outcome.content, "Summary updated.");

    let first_ev = stream_sub
        .recv_timeout(WAIT)
        .expect("expected SummaryUpdated stream event");
    let first_ts = match first_ev {
        StreamEvent::SummaryUpdated {
            updated_at: Some(ts),
        } => ts,
        other => panic!("expected SummaryUpdated with timestamp, got {other:?}"),
    };

    let after_first = session.summary().unwrap();
    assert_eq!(after_first.updated_at, Some(first_ts));
    assert_eq!(after_first.goal.chars().count(), SUMMARY_MAX_GOAL_CHARS);
    assert!(!after_first.goal.contains(env_secret));
    assert!(!after_first.goal.contains(&github_secret));
    assert_eq!(after_first.in_progress.len(), SUMMARY_MAX_LIST_ITEMS);
    assert!(!after_first.in_progress[0].contains(env_secret));
    assert!(!after_first.in_progress[1].contains(&github_secret));
    assert_eq!(after_first.done, vec!["Landed initial setup".to_string()]);
    assert_eq!(after_first.next.len(), 1);
    assert!(!after_first.next[0].contains(env_secret));

    let raw_disk = std::fs::read_to_string(&summary_path).unwrap();
    assert!(!raw_disk.contains(env_secret));
    assert!(!raw_disk.contains(&github_secret));
    let parsed_disk: SurfaceSummary = serde_json::from_str(&raw_disk).unwrap();
    assert_eq!(parsed_disk, after_first);

    let partial_outcome = execute_with_timeout_for_tool_mode(
        &repo,
        &StubShell,
        &blyte_agent::fs::LocalFs,
        "update_summary",
        &serde_json::json!({
            "done": ["Landed initial setup", "Wired summary API"],
            "in_progress": []
        }),
        Duration::from_secs(5),
        ToolMode::Conversation,
    );
    assert!(!partial_outcome.is_error, "{}", partial_outcome.content);
    assert_eq!(partial_outcome.content, "Summary updated.");

    let after_partial = session.summary().unwrap();
    assert_eq!(after_partial.goal, after_first.goal);
    assert!(after_partial.in_progress.is_empty());
    assert_eq!(
        after_partial.done,
        vec![
            "Landed initial setup".to_string(),
            "Wired summary API".to_string()
        ]
    );
    assert_eq!(after_partial.next, after_first.next);
    assert!(after_partial.updated_at.is_some());

    drop(_guard);
    set_blyte_started_by(prev_started);

    session
        .submit_peer("other-surface", "other-repo", "please update summary")
        .unwrap();
    let (peer_exposed, peer_is_err, peer_content) = peer_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for peer turn");
    assert!(
        !peer_exposed,
        "update_summary must not be exposed during incoming peer tell turns"
    );
    assert!(peer_is_err);
    assert!(
        peer_content.contains("inter-surface"),
        "expected inter-surface refusal, got: {peer_content}"
    );
    assert_eq!(session.summary().unwrap(), after_partial);

    drop(session);
    let (reload_runner, _) = ScriptedRunner::new(Vec::new());
    let reloaded = Session::start_with_log("gemini-4-neon".into(), Some(log_path), |_| {
        Box::new(reload_runner)
    })
    .unwrap();
    assert_eq!(reloaded.summary().unwrap(), after_partial);
}

#[test]
fn burst_shell_followups_coalesce_into_single_model_turn_and_respect_size_cap() {
    use blyte_cli::session::{ShellSubmission, SHELL_FOLLOWUP_COALESCED_MAX_BYTES};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();

    let (entered1_tx, entered1_rx) = mpsc::channel();
    let (release1_tx, release1_rx) = mpsc::channel();
    let (entered2_tx, entered2_rx) = mpsc::channel();
    let (release2_tx, release2_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Block {
            entered: entered1_tx,
            release: release1_rx,
            emit: Vec::new(),
        },
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Block {
            entered: entered2_tx,
            release: release2_rx,
            emit: Vec::new(),
        },
        ScriptAction::Ok(Vec::new()),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("initial busy turn", Vec::new()).unwrap();
    entered1_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for initial turn");

    for cmd in [
        "echo first-burst-output",
        "echo second-burst-output",
        "echo third-burst-fail >&2 && exit 2",
    ] {
        match session
            .submit_shell(root.clone(), cmd, None, true, false)
            .unwrap()
        {
            ShellSubmission::Queued(q) => {
                assert!(q.queued);
                assert!(!q.quiet);
            }
            ShellSubmission::Completed(_) => panic!("expected queued shell command for {cmd}"),
        }
    }
    match session
        .submit_shell(root.clone(), "echo quiet-fourth-output", None, false, false)
        .unwrap()
    {
        ShellSubmission::Queued(q) => {
            assert!(q.queued);
            assert!(q.quiet);
        }
        ShellSubmission::Completed(_) => panic!("expected queued quiet shell command"),
    }

    release1_tx.send(()).unwrap();

    let deadline = Instant::now() + WAIT;
    while (session.info().busy || session.info().queued > 0 || calls.lock().unwrap().len() < 2)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(!session.info().busy);
    assert_eq!(session.info().queued, 0);

    {
        let recorded = calls.lock().unwrap();
        assert_eq!(
            recorded.len(),
            2,
            "expected 3 back-to-back ! shell commands to coalesce into 1 model turn, got: {:?}",
            recorded.iter().map(|c| &c.prompt).collect::<Vec<_>>()
        );
        let coalesced = &recorded[1].prompt;
        assert!(coalesced.contains("echo first-burst-output"), "{coalesced}");
        assert!(coalesced.contains("first-burst-output"), "{coalesced}");
        assert!(
            coalesced.contains("echo second-burst-output"),
            "{coalesced}"
        );
        assert!(coalesced.contains("second-burst-output"), "{coalesced}");
        assert!(coalesced.contains("echo third-burst-fail"), "{coalesced}");
        assert!(coalesced.contains("third-burst-fail"), "{coalesced}");
        assert!(coalesced.contains("exit code 2"), "{coalesced}");
        assert_eq!(
            coalesced.matches("\n\n---\n\n").count(),
            2,
            "expected two --- separators across 3 coalesced shell commands: {coalesced}"
        );
        assert!(
            coalesced.contains("Inspect the failure"),
            "coalesced followup containing a failed command should keep failure guidance: {coalesced}"
        );
        assert!(
            !coalesced.contains("quiet-fourth-output"),
            "quiet !! command must not be included in wake-model followup: {coalesced}"
        );
    }

    let entries = session.entries_after(0, Duration::ZERO);
    let shell_count = entries
        .iter()
        .filter(|e| matches!(e.body, EntryBody::ShellCommand { .. }))
        .count();
    assert_eq!(shell_count, 4);

    session.submit("second busy turn", Vec::new()).unwrap();
    entered2_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for second blocking turn");

    for (head, ch, tail) in [
        ("CAP_HEAD_1", "a", "CAP_TAIL_1"),
        ("CAP_HEAD_2", "b", "CAP_TAIL_2"),
    ] {
        let cmd =
            format!("python3 -c 'print(\"{head}\"); print(\"{ch}\" * 50000); print(\"{tail}\")'");
        assert!(matches!(
            session
                .submit_shell(root.clone(), &cmd, None, true, false)
                .unwrap(),
            ShellSubmission::Queued(_)
        ));
    }

    release2_tx.send(()).unwrap();

    let deadline2 = Instant::now() + WAIT;
    while (session.info().busy || session.info().queued > 0 || calls.lock().unwrap().len() < 4)
        && Instant::now() < deadline2
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(!session.info().busy);
    assert_eq!(session.info().queued, 0);

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 4);
    let capped = &recorded[3].prompt;
    assert!(
        capped.len() <= SHELL_FOLLOWUP_COALESCED_MAX_BYTES,
        "coalesced shell followup must stay bounded at <= {SHELL_FOLLOWUP_COALESCED_MAX_BYTES} bytes, got {}",
        capped.len()
    );
    assert!(
        capped.contains("CAP_HEAD_1"),
        "missing head: {}",
        &capped[..capped.len().min(200)]
    );
    assert!(capped.contains("CAP_TAIL_2"), "missing tail");
    assert!(capped.contains("bytes elided ...]"));
}

#[test]
fn typed_human_message_prioritizes_ahead_of_queued_shell_followup_and_peer_tell() {
    use blyte_cli::session::{peer_prompt, PeerDelivery, ShellSubmission};

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let gate = root.join("shell2.gate");

    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let (runner, calls) = ScriptedRunner::new(vec![
        ScriptAction::Block {
            entered: entered_tx,
            release: release_rx,
            emit: Vec::new(),
        },
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
        ScriptAction::Ok(Vec::new()),
    ]);

    let session = Session::start(Box::new(runner), "gemini-4-neon".into());
    session.submit("initial busy turn", Vec::new()).unwrap();
    entered_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for initial turn");

    assert!(matches!(
        session
            .submit_shell(root.clone(), "echo shell-one-output", None, true, false)
            .unwrap(),
        ShellSubmission::Queued(_)
    ));
    let blocking_shell = format!(
        "while [ ! -f '{}' ]; do sleep 0.01; done; echo shell-two-output",
        gate.display()
    );
    assert!(matches!(
        session
            .submit_shell(root.clone(), &blocking_shell, None, true, false)
            .unwrap(),
        ShellSubmission::Queued(_)
    ));

    release_tx.send(()).unwrap();

    let wait_shell1 = Instant::now() + WAIT;
    loop {
        assert!(
            Instant::now() < wait_shell1,
            "timed out waiting for first shell command entry"
        );
        let entries = session.entries_after(0, Duration::from_millis(20));
        if entries.iter().any(|e| {
            matches!(
                &e.body,
                EntryBody::ShellCommand { command, .. } if command == "echo shell-one-output"
            )
        }) {
            break;
        }
    }

    assert_eq!(
        session
            .submit_peer("peer-a", "repo-a", "peer status update")
            .unwrap(),
        PeerDelivery::Delivered
    );
    session.submit("Is github down?", Vec::new()).unwrap();
    session.submit("Second human question", Vec::new()).unwrap();

    std::fs::write(&gate, "go").unwrap();

    let deadline = Instant::now() + WAIT;
    while (session.info().busy || session.info().queued > 0 || calls.lock().unwrap().len() < 5)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(!session.info().busy);
    assert_eq!(session.info().queued, 0);

    let recorded: Vec<String> = calls
        .lock()
        .unwrap()
        .iter()
        .map(|c| c.prompt.clone())
        .collect();
    assert_eq!(recorded.len(), 5, "recorded calls: {recorded:?}");
    assert_eq!(recorded[0], "initial busy turn");
    assert_eq!(recorded[1], "Is github down?");
    assert_eq!(recorded[2], "Second human question");
    assert!(
        recorded[3].contains("shell-one-output"),
        "expected coalesced shell-one output in turn 4: {}",
        recorded[3]
    );
    assert!(
        recorded[3].contains("shell-two-output"),
        "expected coalesced shell-two output in turn 4: {}",
        recorded[3]
    );
    assert!(
        recorded[3].contains("\n\n---\n\n"),
        "expected separator in coalesced shell followup: {}",
        recorded[3]
    );
    assert_eq!(
        recorded[4],
        peer_prompt("peer-a", "repo-a", "peer status update")
    );
}

#[test]
fn surface_session_bash_background_unblocks_chat_and_delivers_harness_completion() {
    use blyte_agent::fs::LocalFs;
    use blyte_agent::shell::LocalShell;
    use blyte_agent::tools::{execute_with_timeout_for_tool_mode, specs_for_tool_mode, ToolMode};
    use blyte_cli::session::MessageSource;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let gate = root.join("bg_bash.gate");

    let recorded_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let tool_output: Arc<Mutex<Option<(bool, String, bool)>>> = Arc::new(Mutex::new(None));

    struct BgBashRunner {
        root: std::path::PathBuf,
        gate: std::path::PathBuf,
        prompts: Arc<Mutex<Vec<String>>>,
        tool_output: Arc<Mutex<Option<(bool, String, bool)>>>,
    }

    impl PromptRunner for BgBashRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            if prompt == "start long task" {
                let specs = specs_for_tool_mode(ToolMode::Conversation)?;
                let bash_spec = specs
                    .iter()
                    .find(|s| s.name == "bash")
                    .expect("bash spec missing");
                let has_bg_param = bash_spec.parameters["properties"]
                    .get("background")
                    .is_some();
                let cmd = format!(
                    "echo surface-bg-started; while [ ! -f '{}' ]; do sleep 0.02; done; echo surface-bg-finished; echo surface-bg-err >&2",
                    self.gate.display()
                );
                let out = execute_with_timeout_for_tool_mode(
                    &self.root,
                    &LocalShell::new(),
                    &LocalFs,
                    "bash",
                    &serde_json::json!({"command": cmd, "background": true}),
                    Duration::from_secs(5),
                    ToolMode::Conversation,
                );
                *self.tool_output.lock().unwrap() =
                    Some((has_bg_param, out.content.clone(), out.is_error));
                emit(EntryBody::Turn {
                    n: 1,
                    text: out.content,
                    input_tokens: 10,
                    output_tokens: 5,
                    cost_usd: None,
                    cached_tokens: None,
                    thinking_tokens: None,
                    first_event_ms: None,
                    first_output_ms: None,
                    total_ms: None,
                    retries: None,
                    retry_wait_ms: None,
                });
            } else {
                emit(EntryBody::Turn {
                    n: 1,
                    text: format!("ack: {prompt}"),
                    input_tokens: 10,
                    output_tokens: 5,
                    cost_usd: None,
                    cached_tokens: None,
                    thinking_tokens: None,
                    first_event_ms: None,
                    first_output_ms: None,
                    total_ms: None,
                    retries: None,
                    retry_wait_ms: None,
                });
            }
            Ok(())
        }
    }

    let runner = BgBashRunner {
        root: root.clone(),
        gate: gate.clone(),
        prompts: Arc::clone(&recorded_prompts),
        tool_output: Arc::clone(&tool_output),
    };
    let session = Session::start(Box::new(runner), "gemini-4-neon".into());

    session.submit("start long task", Vec::new()).unwrap();

    let deadline = Instant::now() + WAIT;
    while (session.info().busy || tool_output.lock().unwrap().is_none())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy, "turn should finish immediately");
    let (has_bg_param, started_text, is_error) = tool_output
        .lock()
        .unwrap()
        .clone()
        .expect("bash tool should have run");
    assert!(has_bg_param, "surface bash spec must advertise background");
    assert!(!is_error, "unexpected error: {started_text}");
    assert!(
        started_text.contains("started background command sh-"),
        "got: {started_text}"
    );

    let active_bg = session.background_shells().unwrap();
    assert_eq!(active_bg.len(), 1, "expected 1 running background shell");
    let job_id = active_bg[0].job_id.clone();

    session
        .submit("followup while running", Vec::new())
        .unwrap();
    let deadline_followup = Instant::now() + WAIT;
    while (session.info().busy || recorded_prompts.lock().unwrap().len() < 2)
        && Instant::now() < deadline_followup
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        recorded_prompts.lock().unwrap()[1],
        "followup while running"
    );
    assert_eq!(
        session.background_shells().unwrap().len(),
        1,
        "background command should still be running after unblocked followup"
    );

    std::fs::write(&gate, "done").unwrap();

    let deadline_done = Instant::now() + WAIT;
    while (session.info().busy || recorded_prompts.lock().unwrap().len() < 3)
        && Instant::now() < deadline_done
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!session.info().busy);
    assert!(session.background_shells().unwrap().is_empty());

    let prompts = recorded_prompts.lock().unwrap().clone();
    assert_eq!(prompts.len(), 3, "prompts: {prompts:?}");
    let completion_prompt = &prompts[2];
    assert!(
        completion_prompt.contains(&format!("Background command {job_id} completed (exit 0")),
        "prompt: {completion_prompt}"
    );
    assert!(
        completion_prompt.contains("surface-bg-finished"),
        "prompt: {completion_prompt}"
    );
    assert!(
        completion_prompt.contains("surface-bg-err"),
        "prompt: {completion_prompt}"
    );
    assert!(
        completion_prompt.contains("output file: "),
        "prompt: {completion_prompt}"
    );

    let entries = session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::UserMessage {
            source: Some(MessageSource::Harness),
            event_kind: Some(kind),
            text,
            ..
        } if kind == "bash_ok" && text.contains(&job_id) && text.contains("surface-bg-finished")
    )));
}

#[test]
fn surface_session_kill_background_shell_cancels_background_bash() {
    use blyte_agent::fs::LocalFs;
    use blyte_agent::shell::LocalShell;
    use blyte_agent::tools::{execute_with_timeout_for_tool_mode, ToolMode};
    use blyte_cli::session::MessageSource;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().to_path_buf();
    let prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    struct KillBgRunner {
        root: std::path::PathBuf,
        prompts: Arc<Mutex<Vec<String>>>,
    }

    impl PromptRunner for KillBgRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.prompts.lock().unwrap().push(prompt.to_string());
            if prompt == "start sleeper" {
                let out = execute_with_timeout_for_tool_mode(
                    &self.root,
                    &LocalShell::new(),
                    &LocalFs,
                    "bash",
                    &serde_json::json!({"command": "sleep 60", "background": true}),
                    Duration::from_secs(5),
                    ToolMode::Conversation,
                );
                assert!(!out.is_error, "{}", out.content);
            }
            emit(EntryBody::Turn {
                n: 1,
                text: "ok".into(),
                input_tokens: 1,
                output_tokens: 1,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            });
            Ok(())
        }
    }

    let session = Session::start(
        Box::new(KillBgRunner {
            root,
            prompts: Arc::clone(&prompts),
        }),
        "gemini-4-neon".into(),
    );
    session.submit("start sleeper", Vec::new()).unwrap();

    let deadline = Instant::now() + WAIT;
    while (session.info().busy || session.background_shells().unwrap().is_empty())
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    let job_id = session.background_shells().unwrap()[0].job_id.clone();
    session.kill_background_shell(&job_id).unwrap();

    let deadline_done = Instant::now() + WAIT;
    while (session.info().busy || prompts.lock().unwrap().len() < 2)
        && Instant::now() < deadline_done
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(session.background_shells().unwrap().is_empty());
    let entries = session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::UserMessage {
            source: Some(MessageSource::Harness),
            event_kind: Some(kind),
            text,
            ..
        } if kind == "bash_failed" && text.contains(&job_id) && text.contains("was cancelled")
    )));
}
