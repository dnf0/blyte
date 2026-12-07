use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{Budget, Event, Outcome, Runner, MAX_PROVIDER_RETRIES};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::{Provider, ProviderError, Request, Response, ToolCall, Usage};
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
    steps: Mutex<Vec<Result<Response, ProviderError>>>,
}

impl ScriptedProvider {
    fn new(steps: Vec<Result<Response, ProviderError>>) -> Self {
        Self {
            steps: Mutex::new(steps),
        }
    }
}

impl Provider for ScriptedProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        let mut steps = self.steps.lock().unwrap();
        if steps.is_empty() {
            Ok(Response {
                text: "done".into(),
                ..Default::default()
            })
        } else {
            steps.remove(0)
        }
    }

    fn model_id(&self) -> String {
        "scripted-live-events".into()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RecordedEvent {
    Turn(u32),
    ToolStart {
        name: String,
        input: String,
    },
    Tool {
        name: String,
        input: String,
    },
    Retry {
        attempt: u32,
        max: u32,
        wait_ms: u64,
        reason: String,
    },
    Other,
}

fn record(event: Event<'_>) -> RecordedEvent {
    match event {
        Event::Turn { n, .. } => RecordedEvent::Turn(n),
        Event::ToolStart { name, input } => RecordedEvent::ToolStart {
            name: name.to_string(),
            input,
        },
        Event::Tool { name, input, .. } => RecordedEvent::Tool {
            name: name.to_string(),
            input,
        },
        Event::Retry {
            attempt,
            max,
            wait_ms,
            reason,
        } => RecordedEvent::Retry {
            attempt,
            max,
            wait_ms,
            reason,
        },
        Event::FirstOutput { .. }
        | Event::TextDelta { .. }
        | Event::GateStart { .. }
        | Event::GateSlotWait { .. }
        | Event::Gate { .. }
        | Event::RolledBack { .. } => RecordedEvent::Other,
    }
}

fn run_with_events(
    provider: &ScriptedProvider,
    root: &std::path::Path,
) -> (Outcome, blyte_agent::run::RunReport, Vec<RecordedEvent>) {
    let events = Mutex::new(Vec::new());
    let on_event = |e: Event<'_>| {
        events.lock().unwrap().push(record(e));
    };
    let runner = Runner {
        provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: root.to_path_buf(),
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
    let mut state = State::new("live events test", "");
    let (outcome, report) = runner.run(&mut state);
    let collected = events.into_inner().unwrap();
    (outcome, report, collected)
}

#[test]
fn tool_start_precedes_each_tool() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("note.txt"), "hello\nworld\n").unwrap();

    let provider = ScriptedProvider::new(vec![
        Ok(Response {
            text: "running two tools".into(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "bash".into(),
                    arguments: json!({"command": "echo alpha"}),
                    signature: None,
                },
                ToolCall {
                    id: "c2".into(),
                    name: "read".into(),
                    arguments: json!({"path": "note.txt", "start_line": 1, "end_line": 2}),
                    signature: None,
                },
            ],
            usage: Usage::default(),
            finish_reason: None,
        }),
        Ok(Response {
            text: "all done".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: None,
        }),
    ]);

    let (outcome, _report, events) = run_with_events(&provider, dir.path());
    assert_eq!(outcome, Outcome::Verified);

    let tool_events: Vec<&RecordedEvent> = events
        .iter()
        .filter(|e| {
            matches!(
                e,
                RecordedEvent::ToolStart { .. } | RecordedEvent::Tool { .. }
            )
        })
        .collect();
    assert_eq!(tool_events.len(), 4, "events: {events:?}");

    match (tool_events[0], tool_events[1]) {
        (
            RecordedEvent::ToolStart {
                name: n1,
                input: i1,
            },
            RecordedEvent::Tool {
                name: n2,
                input: i2,
            },
        ) => {
            assert_eq!(n1, "bash");
            assert_eq!(n1, n2);
            assert_eq!(i1, i2);
        }
        other => panic!("expected ToolStart then Tool for first call, got {other:?}"),
    }

    match (tool_events[2], tool_events[3]) {
        (
            RecordedEvent::ToolStart {
                name: n1,
                input: i1,
            },
            RecordedEvent::Tool {
                name: n2,
                input: i2,
            },
        ) => {
            assert_eq!(n1, "read");
            assert_eq!(n1, n2);
            assert_eq!(i1, i2);
        }
        other => panic!("expected ToolStart then Tool for second call, got {other:?}"),
    }
}

#[test]
fn retry_event_is_emitted_before_the_retry() {
    std::env::set_var("BLYTE_RETRY_DELAY_MS", "1");
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![
        Err(ProviderError::Api {
            status: 429,
            body: "rate limited".into(),
        }),
        Ok(Response {
            text: "recovered".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: None,
        }),
    ]);

    let (outcome, report, events) = run_with_events(&provider, dir.path());
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.provider_retries, 1);

    let retry_positions: Vec<(usize, &RecordedEvent)> = events
        .iter()
        .enumerate()
        .filter(|(_, e)| matches!(e, RecordedEvent::Retry { .. }))
        .collect();
    assert_eq!(retry_positions.len(), 1, "events: {events:?}");

    let (retry_idx, retry_event) = retry_positions[0];
    match retry_event {
        RecordedEvent::Retry {
            attempt,
            max,
            wait_ms,
            reason,
        } => {
            assert_eq!(*attempt, 1);
            assert_eq!(*max, MAX_PROVIDER_RETRIES);
            assert_eq!(*wait_ms, 1);
            assert!(!reason.is_empty());
        }
        _ => unreachable!(),
    }

    let first_turn_idx = events
        .iter()
        .position(|e| matches!(e, RecordedEvent::Turn(_)))
        .expect("expected at least one Turn event");
    assert!(
        retry_idx < first_turn_idx,
        "expected Retry ({retry_idx}) before first Turn ({first_turn_idx}); events: {events:?}"
    );
}

#[test]
fn no_retry_event_without_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let provider = ScriptedProvider::new(vec![Ok(Response {
        text: "clean finish".into(),
        tool_calls: vec![],
        usage: Usage::default(),
        finish_reason: None,
    })]);

    let (outcome, report, events) = run_with_events(&provider, dir.path());
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.provider_retries, 0);
    assert!(
        !events
            .iter()
            .any(|e| matches!(e, RecordedEvent::Retry { .. })),
        "unexpected Retry event in {events:?}"
    );
    assert!(events.iter().any(|e| matches!(e, RecordedEvent::Turn(1))));
}

struct DelayedStreamProvider {
    total_delay: Duration,
    first_data_ms: u64,
    completed_at: Mutex<Option<std::time::Instant>>,
}

impl Provider for DelayedStreamProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        let entered = std::time::Instant::now();
        while entered.elapsed() < self.total_delay {
            std::thread::sleep(self.total_delay.saturating_sub(entered.elapsed()));
        }
        *self.completed_at.lock().unwrap() = Some(std::time::Instant::now());
        Ok(Response {
            text: "streamed reply".into(),
            tool_calls: vec![],
            usage: Usage {
                input: 10,
                output: 20,
                thinking: 5,
                cached: 0,
                cache_write: 0,
            },
            finish_reason: Some("STOP".into()),
        })
    }

    fn model_id(&self) -> String {
        "delayed-stream".into()
    }

    fn last_stream_timing(&self) -> Option<blyte_provider::StreamTiming> {
        Some(blyte_provider::StreamTiming {
            first_data_ms: Some(self.first_data_ms),
            first_output_ms: None,
            max_gap_ms: 10,
            data_events: 2,
        })
    }
}

#[test]
fn emits_first_output_before_turn_using_stream_timing() {
    let dir = tempfile::tempdir().unwrap();
    let provider = DelayedStreamProvider {
        total_delay: Duration::from_millis(80),
        first_data_ms: 40,
        completed_at: Mutex::new(None),
    };
    let observed = Mutex::new((
        Vec::<&'static str>::new(),
        None::<std::time::Instant>,
        None::<std::time::Instant>,
    ));
    let on_event = |e: Event<'_>| {
        let mut guard = observed.lock().unwrap();
        match e {
            Event::FirstOutput { at } => {
                guard.0.push("first_output");
                guard.1 = Some(at);
            }
            Event::Turn { .. } => {
                guard.0.push("turn");
                guard.2 = Some(std::time::Instant::now());
            }
            _ => {}
        }
    };
    let runner = Runner {
        provider: &provider,
        shell: &StubShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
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
    let mut state = State::new("stream test", "");
    let before_run = std::time::Instant::now();
    let (outcome, _) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);

    let (order, first_output_at, turn_emitted_at) = observed.into_inner().unwrap();
    assert_eq!(order, vec!["first_output", "turn"]);
    let first_at = first_output_at.expect("expected FirstOutput instant");
    let turn_at = turn_emitted_at.expect("expected Turn instant");
    let completed_at = provider
        .completed_at
        .lock()
        .unwrap()
        .expect("expected provider completion instant");
    assert!(
        first_at >= before_run + Duration::from_millis(provider.first_data_ms),
        "expected FirstOutput ({first_at:?}) to reflect first_data_ms from call start ({before_run:?})"
    );
    assert!(
        first_at < completed_at,
        "expected FirstOutput ({first_at:?}) to be recorded before provider returned ({completed_at:?})"
    );
    assert!(
        first_at < turn_at,
        "expected FirstOutput ({first_at:?}) to precede Turn emission ({turn_at:?})"
    );
}

struct StreamingChunkProvider {
    chunks: Vec<String>,
    first_chunk_seen: Arc<std::sync::Condvar>,
    first_chunk_gate: Arc<Mutex<bool>>,
    release_second: Arc<(Mutex<bool>, std::sync::Condvar)>,
    call_count: Mutex<usize>,
}

impl Provider for StreamingChunkProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        unreachable!("Runner must invoke complete_streaming")
    }

    fn complete_streaming(
        &self,
        _req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        let mut count = self.call_count.lock().unwrap();
        *count += 1;
        let call = *count;
        drop(count);

        if call == 1 {
            let mut full = String::new();
            for (idx, chunk) in self.chunks.iter().enumerate() {
                on_text(chunk);
                full.push_str(chunk);
                if idx == 0 {
                    let mut seen = self.first_chunk_gate.lock().unwrap();
                    *seen = true;
                    self.first_chunk_seen.notify_all();
                    drop(seen);

                    let (lock, cv) = &*self.release_second;
                    let mut released = lock.lock().unwrap();
                    while !*released {
                        released = cv.wait(released).unwrap();
                    }
                }
            }
            Ok(Response {
                text: full,
                tool_calls: vec![ToolCall {
                    id: "c1".into(),
                    name: "read".into(),
                    arguments: serde_json::json!({"path": "a.txt"}),
                    signature: None,
                }],
                usage: Usage::default(),
                finish_reason: Some("tool_calls".into()),
            })
        } else {
            on_text("done");
            Ok(Response {
                text: "done".into(),
                tool_calls: Vec::new(),
                usage: Usage::default(),
                finish_reason: Some("stop".into()),
            })
        }
    }

    fn model_id(&self) -> String {
        "streaming-chunk-provider".into()
    }
}

#[test]
fn emits_redacted_text_deltas_before_turn_and_tool_execution() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();

    let secret_part_1 = concat!("gh", "p_1234567890abcd");
    let secret_part_2 = "ef1234567890abcdef1234";
    let full_secret = format!("{secret_part_1}{secret_part_2}");

    let first_chunk_seen = Arc::new(std::sync::Condvar::new());
    let first_chunk_gate = Arc::new(Mutex::new(false));
    let release_second = Arc::new((Mutex::new(false), std::sync::Condvar::new()));

    let provider = Arc::new(StreamingChunkProvider {
        chunks: vec![
            "Working on it... ".into(),
            format!("token {secret_part_1}"),
            format!("{secret_part_2} ok"),
        ],
        first_chunk_seen: Arc::clone(&first_chunk_seen),
        first_chunk_gate: Arc::clone(&first_chunk_gate),
        release_second: Arc::clone(&release_second),
        call_count: Mutex::new(0),
    });

    let timeline: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let timeline_for_thread = Arc::clone(&timeline);
    let provider_for_thread = Arc::clone(&provider);
    let root = dir.path().to_path_buf();

    let handle = std::thread::spawn(move || {
        let on_event = |e: Event<'_>| {
            let mut log = timeline_for_thread.lock().unwrap();
            match e {
                Event::TextDelta { delta, text, .. } => {
                    log.push(("text_delta".into(), format!("{delta}||{text}")));
                }
                Event::ToolStart { name, .. } => {
                    log.push(("tool_start".into(), name.into()));
                }
                Event::Turn { text, .. } => {
                    log.push(("turn".into(), text.into()));
                }
                _ => {}
            }
        };
        let runner = Runner {
            provider: provider_for_thread.as_ref(),
            shell: &StubShell,
            fs: &LocalFs,
            context: &Conversational,
            root,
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
        let mut state = State::new("stream deltas", "");
        let (outcome, _) = runner.run(&mut state);
        assert_eq!(outcome, Outcome::Verified);
    });

    {
        let mut seen = first_chunk_gate.lock().unwrap();
        while !*seen {
            seen = first_chunk_seen.wait(seen).unwrap();
        }
    }

    let mid_events = timeline.lock().unwrap().clone();
    assert!(
        mid_events
            .iter()
            .any(|(kind, payload)| kind == "text_delta" && payload.contains("Working on it...")),
        "expected first text_delta before provider returned, got: {mid_events:?}"
    );
    assert!(
        !mid_events
            .iter()
            .any(|(kind, _)| kind == "tool_start" || kind == "turn"),
        "expected no tool_start or turn before provider finished, got: {mid_events:?}"
    );

    {
        let (lock, cv) = &*release_second;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    handle.join().unwrap();

    let events = timeline.lock().unwrap().clone();
    for (kind, payload) in &events {
        if kind == "text_delta" {
            assert!(
                !payload.contains(&full_secret),
                "{kind} leaked full secret: {payload}"
            );
            assert!(
                !payload.contains(secret_part_1),
                "{kind} leaked secret prefix across chunks: {payload}"
            );
        }
    }
    let first_delta_idx = events
        .iter()
        .position(|(k, _)| k == "text_delta")
        .expect("expected text_delta");
    let tool_idx = events
        .iter()
        .position(|(k, _)| k == "tool_start")
        .expect("expected tool_start");
    let first_turn_idx = events
        .iter()
        .position(|(k, _)| k == "turn")
        .expect("expected turn");
    assert!(first_delta_idx < tool_idx);
    assert!(first_delta_idx < first_turn_idx);
    assert!(
        events
            .iter()
            .any(|(k, p)| k == "text_delta" && p.contains("[redacted github token]")),
        "expected redacted placeholder in text_delta stream, got: {events:?}"
    );
}
