//! Cancelling an active turn aborts in-flight provider calls and retry backoff sleeps promptly.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{BaseCheck, Budget, Event, Outcome, Runner};
use blyte_agent::shell::{Output, Shell};
use blyte_agent::state::State;
use blyte_provider::anthropic::Anthropic;
use blyte_provider::gemini::Gemini;
use blyte_provider::ollama::Ollama;
use blyte_provider::openai::OpenAi;
use blyte_provider::{Provider, ProviderError, Request, Response};

struct FastShell;

impl Shell for FastShell {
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

#[derive(Clone)]
struct BlockingProvider {
    entered: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
    block_for: Duration,
}

impl BlockingProvider {
    fn new(block_for: Duration) -> Self {
        Self {
            entered: Arc::new((Mutex::new(false), Condvar::new())),
            release: Arc::new((Mutex::new(false), Condvar::new())),
            block_for,
        }
    }

    fn wait_until_entered(&self, timeout: Duration) -> bool {
        let (lock, cv) = &*self.entered;
        let guard = lock.lock().unwrap();
        let (guard, _) = cv
            .wait_timeout_while(guard, timeout, |started| !*started)
            .unwrap();
        *guard
    }

    fn release_worker(&self) {
        let (lock, cv) = &*self.release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
}

impl Provider for BlockingProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        unreachable!("Runner must invoke complete_streaming")
    }

    fn complete_streaming(
        &self,
        _req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        {
            let (lock, cv) = &*self.entered;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let (lock, cv) = &*self.release;
        let guard = lock.lock().unwrap();
        let _ = cv
            .wait_timeout_while(guard, self.block_for, |done| !*done)
            .unwrap();
        on_text("late text");
        Ok(Response {
            text: "late text".to_string(),
            ..Default::default()
        })
    }

    fn model_id(&self) -> String {
        "blocking-mock".to_string()
    }

    fn clone_handle(&self) -> Option<Arc<dyn Provider + Send + Sync>> {
        Some(Arc::new(self.clone()))
    }
}

#[derive(Clone)]
struct LateDeltaProvider {
    cancel_seen: Arc<(Mutex<bool>, Condvar)>,
}

impl Provider for LateDeltaProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        unreachable!("Runner must invoke complete_streaming")
    }

    fn complete_streaming(
        &self,
        _req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        on_text("hello");
        let (lock, cv) = &*self.cancel_seen;
        let guard = lock.lock().unwrap();
        let _ = cv
            .wait_timeout_while(guard, Duration::from_secs(5), |done| !*done)
            .unwrap();
        on_text(" secret-late-delta");
        Ok(Response {
            text: "hello secret-late-delta".to_string(),
            ..Default::default()
        })
    }

    fn model_id(&self) -> String {
        "late-delta-mock".to_string()
    }

    fn clone_handle(&self) -> Option<Arc<dyn Provider + Send + Sync>> {
        Some(Arc::new(self.clone()))
    }
}

#[derive(Clone)]
struct RateLimitedProvider {
    calls: Arc<AtomicU32>,
}

impl Provider for RateLimitedProvider {
    fn complete(&self, _req: &Request) -> Result<Response, ProviderError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::Api {
            status: 429,
            body: r#"{"error":{"details":[{"retryDelay":"30s"}]}}"#.to_string(),
        })
    }

    fn model_id(&self) -> String {
        "rate-limited-mock".to_string()
    }

    fn clone_handle(&self) -> Option<Arc<dyn Provider + Send + Sync>> {
        Some(Arc::new(self.clone()))
    }
}

fn conversation_state(goal: &str) -> State {
    let mut state = State::new(goal, "");
    state.brief.instructions = Some("converse".to_string());
    state.runtime.conversation = Some(Vec::new());
    state
}

#[test]
fn cancel_aborts_blocking_mock_provider_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let provider = BlockingProvider::new(Duration::from_secs(15));
    let cancel = Arc::new(AtomicBool::new(false));
    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let turns = Arc::new(AtomicU32::new(0));

    let deltas_ev = Arc::clone(&deltas);
    let turns_ev = Arc::clone(&turns);
    let on_event = move |ev: Event<'_>| match ev {
        Event::TextDelta { delta, .. } => deltas_ev.lock().unwrap().push(delta.to_string()),
        Event::Turn { .. } => {
            turns_ev.fetch_add(1, Ordering::SeqCst);
        }
        _ => {}
    };

    let cancel_trigger = Arc::clone(&cancel);
    let provider_trigger = provider.clone();
    let trigger = std::thread::spawn(move || {
        assert!(
            provider_trigger.wait_until_entered(Duration::from_secs(2)),
            "provider call did not start"
        );
        std::thread::sleep(Duration::from_millis(50));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let runner = Runner {
        provider: &provider,
        shell: &FastShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = conversation_state("cancel blocking mock");
    let started = Instant::now();
    let (outcome, report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    let elapsed = started.elapsed();

    provider.release_worker();
    trigger.join().unwrap();

    assert_eq!(outcome, Outcome::Finished);
    assert!(
        elapsed < Duration::from_millis(500),
        "expected cancellation in < 500ms, took {elapsed:?}"
    );
    assert!(deltas.lock().unwrap().is_empty());
    assert_eq!(turns.load(Ordering::SeqCst), 0);
    assert_eq!(report.tool_calls, 0);
    assert!(state.runtime.conversation.is_some());
}

#[test]
fn cancel_aborts_stalled_http_provider_before_headers_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");

    let accepted = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));

    let server_accepted = Arc::clone(&accepted);
    let server_release = Arc::clone(&release);
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        {
            let (lock, cv) = &*server_accepted;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        let (lock, cv) = &*server_release;
        let guard = lock.lock().unwrap();
        let _ = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |done| !*done)
            .unwrap();
    });

    let provider = OpenAi::new("test-key").with_base_url(format!("http://{addr}"));
    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_trigger = Arc::clone(&cancel);
    let trigger_accepted = Arc::clone(&accepted);
    let trigger = std::thread::spawn(move || {
        let (lock, cv) = &*trigger_accepted;
        let guard = lock.lock().unwrap();
        let (guard, _) = cv
            .wait_timeout_while(guard, Duration::from_secs(2), |ready| !*ready)
            .unwrap();
        assert!(*guard, "mock HTTP server did not accept request");
        std::thread::sleep(Duration::from_millis(50));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let runner = Runner {
        provider: &provider,
        shell: &FastShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = conversation_state("cancel stalled HTTP server");
    let started = Instant::now();
    let (outcome, _report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    let elapsed = started.elapsed();

    {
        let (lock, cv) = &*release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    trigger.join().unwrap();
    server.join().unwrap();

    assert_eq!(outcome, Outcome::Finished);
    assert!(
        elapsed < Duration::from_millis(500),
        "expected HTTP cancellation in < 500ms, took {elapsed:?}"
    );
}

#[test]
fn cancel_discards_late_streaming_deltas_after_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let cancel_seen = Arc::new((Mutex::new(false), Condvar::new()));
    let provider = LateDeltaProvider {
        cancel_seen: Arc::clone(&cancel_seen),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));
    let turns = Arc::new(AtomicU32::new(0));

    let cancel_ev = Arc::clone(&cancel);
    let cancel_seen_ev = Arc::clone(&cancel_seen);
    let deltas_ev = Arc::clone(&deltas);
    let turns_ev = Arc::clone(&turns);
    let on_event = move |ev: Event<'_>| match ev {
        Event::TextDelta { delta, .. } => {
            deltas_ev.lock().unwrap().push(delta.to_string());
            cancel_ev.store(true, Ordering::SeqCst);
            let (lock, cv) = &*cancel_seen_ev;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        Event::Turn { .. } => {
            turns_ev.fetch_add(1, Ordering::SeqCst);
        }
        _ => {}
    };

    let runner = Runner {
        provider: &provider,
        shell: &FastShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = conversation_state("discard late deltas");
    let started = Instant::now();
    let (outcome, _report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    let elapsed = started.elapsed();

    assert_eq!(outcome, Outcome::Finished);
    assert!(
        elapsed < Duration::from_millis(500),
        "expected cancellation in < 500ms, took {elapsed:?}"
    );
    let emitted = deltas.lock().unwrap().join("");
    assert_eq!(
        emitted, "hello",
        "expected initial delta before cancel and no late delta after cancel"
    );
    assert_eq!(turns.load(Ordering::SeqCst), 0);
}

#[test]
fn cancel_aborts_retry_backoff_sleep_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let calls = Arc::new(AtomicU32::new(0));
    let provider = RateLimitedProvider {
        calls: Arc::clone(&calls),
    };
    let cancel = Arc::new(AtomicBool::new(false));
    let retry_started = Arc::new((Mutex::new(false), Condvar::new()));

    let retry_started_ev = Arc::clone(&retry_started);
    let on_event = move |ev: Event<'_>| {
        if matches!(ev, Event::Retry { .. }) {
            let (lock, cv) = &*retry_started_ev;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
    };

    let cancel_trigger = Arc::clone(&cancel);
    let retry_started_trigger = Arc::clone(&retry_started);
    let trigger = std::thread::spawn(move || {
        let (lock, cv) = &*retry_started_trigger;
        let guard = lock.lock().unwrap();
        let (guard, _) = cv
            .wait_timeout_while(guard, Duration::from_secs(2), |started| !*started)
            .unwrap();
        assert!(*guard, "expected Event::Retry before backoff sleep");
        std::thread::sleep(Duration::from_millis(50));
        cancel_trigger.store(true, Ordering::SeqCst);
    });

    let runner = Runner {
        provider: &provider,
        shell: &FastShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = conversation_state("cancel during retry backoff");
    let started = Instant::now();
    let (outcome, report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    let elapsed = started.elapsed();

    trigger.join().unwrap();

    assert_eq!(outcome, Outcome::Finished);
    assert!(
        elapsed < Duration::from_millis(500),
        "expected retry sleep cancellation in < 500ms, took {elapsed:?}"
    );
    assert_eq!(report.provider_retries, 1);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn cancel_aborts_stalled_http_provider_mid_sse_stream_immediately() {
    let dir = tempfile::tempdir().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");

    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let server_release = Arc::clone(&release);
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let mut buf = [0u8; 1024];
        let _ = stream.read(&mut buf);
        let headers =
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\n\r\n";
        let first_chunk = "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\n";
        let _ = stream.write_all(headers.as_bytes());
        let _ = stream.write_all(first_chunk.as_bytes());
        let _ = stream.flush();
        let (lock, cv) = &*server_release;
        let guard = lock.lock().unwrap();
        let _ = cv
            .wait_timeout_while(guard, Duration::from_secs(15), |done| !*done)
            .unwrap();
        let late_chunk = "data: {\"choices\":[{\"delta\":{\"content\":\" late-after-cancel\"}}]}\n\ndata: [DONE]\n\n";
        let _ = stream.write_all(late_chunk.as_bytes());
        let _ = stream.flush();
    });

    let provider = OpenAi::new("test-key").with_base_url(format!("http://{addr}"));
    let cancel = Arc::new(AtomicBool::new(false));
    let deltas = Arc::new(Mutex::new(Vec::<String>::new()));

    let cancel_ev = Arc::clone(&cancel);
    let deltas_ev = Arc::clone(&deltas);
    let on_event = move |ev: Event<'_>| {
        if let Event::TextDelta { delta, .. } = ev {
            deltas_ev.lock().unwrap().push(delta.to_string());
            cancel_ev.store(true, Ordering::SeqCst);
        }
    };

    let runner = Runner {
        provider: &provider,
        shell: &FastShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = conversation_state("cancel stalled HTTP SSE stream");
    let started = Instant::now();
    let (outcome, _report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    let elapsed = started.elapsed();

    {
        let (lock, cv) = &*release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    server.join().unwrap();

    assert_eq!(outcome, Outcome::Finished);
    assert!(
        elapsed < Duration::from_millis(500),
        "expected mid-SSE cancellation in < 500ms, took {elapsed:?}"
    );
    let emitted = deltas.lock().unwrap().join("");
    assert_eq!(emitted, "partial");
}

#[test]
fn real_providers_expose_clone_handle_for_cancellable_calls() {
    assert!(OpenAi::new("test-key").clone_handle().is_some());
    assert!(Anthropic::new("test-key").clone_handle().is_some());
    assert!(Gemini::new_api_key("test-key").clone_handle().is_some());
    assert!(Ollama::from_env_or_default()
        .with_api_root("http://127.0.0.1:1")
        .clone_handle()
        .is_some());
}
