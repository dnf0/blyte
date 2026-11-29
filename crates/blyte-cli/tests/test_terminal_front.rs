use std::io::{self, BufRead, Cursor, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::approval::{Approval, Approver, LandDetails, PublishDetails};
use blyte_cli::session::{
    ApprovalAnswer, Entry, EntryBody, PromptRunner, Session, SurfaceApprover,
};
use blyte_cli::terminal_front::{render_entry, run_terminal_front, TerminalOptions};

type Flag = Arc<(Mutex<bool>, Condvar)>;

struct ScriptedRunner {
    outcomes: Mutex<Vec<Result<(), String>>>,
    gate: Option<Flag>,
    started: Option<Flag>,
    seen: Arc<Mutex<Vec<String>>>,
}

impl ScriptedRunner {
    fn ok_all() -> (Self, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                outcomes: Mutex::new(Vec::new()),
                gate: None,
                started: None,
                seen: Arc::clone(&seen),
            },
            seen,
        )
    }

    fn with_outcomes(outcomes: Vec<Result<(), String>>) -> (Self, Arc<Mutex<Vec<String>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                outcomes: Mutex::new(outcomes),
                gate: None,
                started: None,
                seen: Arc::clone(&seen),
            },
            seen,
        )
    }

    fn gated_first() -> (Self, Flag, Flag, Arc<Mutex<Vec<String>>>) {
        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                outcomes: Mutex::new(Vec::new()),
                gate: Some(Arc::clone(&gate)),
                started: Some(Arc::clone(&started)),
                seen: Arc::clone(&seen),
            },
            started,
            gate,
            seen,
        )
    }
}

impl PromptRunner for ScriptedRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let first_call = {
            let mut seen = self.seen.lock().unwrap();
            let is_first = seen.is_empty();
            seen.push(prompt.to_string());
            is_first
        };
        if first_call {
            if let Some(ref started) = self.started {
                let (lock, cv) = &**started;
                *lock.lock().unwrap() = true;
                cv.notify_all();
            }
            if let Some(ref gate) = self.gate {
                let (lock, cv) = &**gate;
                let mut open = lock.lock().unwrap();
                while !*open {
                    open = cv.wait(open).unwrap();
                }
            }
        }
        let outcome = {
            let mut outcomes = self.outcomes.lock().unwrap();
            if outcomes.is_empty() {
                Ok(())
            } else {
                outcomes.remove(0)
            }
        };
        if outcome.is_ok() {
            emit(EntryBody::Turn {
                n: 1,
                text: format!("reply: {prompt}"),
                input_tokens: 0,
                output_tokens: 0,
                cost_usd: None,
            });
        }
        outcome
    }
}

struct ApprovingRunner {
    approver: Arc<SurfaceApprover>,
    result: Arc<Mutex<Option<Approval>>>,
}

impl PromptRunner for ApprovingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let decision = self
            .approver
            .ask("curl https://example.com", "fetch remote data");
        *self.result.lock().unwrap() = Some(decision);
        emit(EntryBody::Turn {
            n: 1,
            text: format!("done: {prompt}"),
            input_tokens: 0,
            output_tokens: 0,
            cost_usd: None,
        });
        Ok(())
    }
}

#[derive(Clone)]
struct SharedWriter {
    buf: Arc<Mutex<Vec<u8>>>,
}

impl SharedWriter {
    fn new() -> Self {
        Self {
            buf: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn text(&self) -> String {
        String::from_utf8(self.buf.lock().unwrap().clone()).unwrap()
    }
}

impl Write for SharedWriter {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.buf.lock().unwrap().extend_from_slice(data);
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct ChannelBufRead {
    rx: mpsc::Receiver<Vec<u8>>,
    buf: Vec<u8>,
    pos: usize,
}

impl ChannelBufRead {
    fn new() -> (mpsc::Sender<Vec<u8>>, Self) {
        let (tx, rx) = mpsc::channel();
        (
            tx,
            Self {
                rx,
                buf: Vec::new(),
                pos: 0,
            },
        )
    }
}

impl Read for ChannelBufRead {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let available = self.fill_buf()?;
        let n = available.len().min(out.len());
        out[..n].copy_from_slice(&available[..n]);
        self.consume(n);
        Ok(n)
    }
}

impl BufRead for ChannelBufRead {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        while self.pos >= self.buf.len() {
            match self.rx.recv() {
                Ok(chunk) => {
                    self.buf = chunk;
                    self.pos = 0;
                }
                Err(_) => {
                    self.buf.clear();
                    self.pos = 0;
                    return Ok(&[]);
                }
            }
        }
        Ok(&self.buf[self.pos..])
    }

    fn consume(&mut self, amt: usize) {
        self.pos = (self.pos + amt).min(self.buf.len());
    }
}

struct FailingReader;

impl Read for FailingReader {
    fn read(&mut self, _buf: &mut [u8]) -> io::Result<usize> {
        Err(io::Error::other("broken input stream"))
    }
}

impl BufRead for FailingReader {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        Err(io::Error::other("broken input stream"))
    }

    fn consume(&mut self, _amt: usize) {}
}

fn default_options(input_is_terminal: bool) -> TerminalOptions {
    TerminalOptions {
        input_is_terminal,
        settle: Duration::from_millis(50),
        take_interrupt: Arc::new(|| false),
        runs_working: Arc::new(|| Ok(0)),
    }
}

fn ready_terminal_options() -> (TerminalOptions, Arc<AtomicBool>) {
    let ready = Arc::new(AtomicBool::new(false));
    let ready_flag = Arc::clone(&ready);
    let options = TerminalOptions {
        input_is_terminal: true,
        settle: Duration::from_millis(50),
        take_interrupt: Arc::new(move || {
            ready_flag.store(true, Ordering::SeqCst);
            false
        }),
        runs_working: Arc::new(|| Ok(0)),
    };
    (options, ready)
}

fn wait_until<F>(timeout: Duration, mut pred: F)
where
    F: FnMut() -> bool,
{
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("timed out waiting for condition");
}

#[test]
fn render_land_approval_card_matches_spec() {
    let entry = Entry {
        seq: 1,
        ts: 0,
        body: EntryBody::LandApprovalRequested {
            id: "approval-1".to_string(),
            command: "land req-475".to_string(),
            reason: "Add terminal front end".to_string(),
            land: LandDetails {
                request: "req-475".to_string(),
                pull_request_url: "https://github.com/example/repo/pull/475".to_string(),
                number: 475,
                title: "Add terminal front end".to_string(),
                branch: "blyte/req-475".to_string(),
                base: "main".to_string(),
                commit: "13a10fe364df0000".to_string(),
                check_command: "cargo test".to_string(),
            },
        },
    };

    assert_eq!(
        render_entry(&entry).as_deref(),
        Some(
            "MERGE PULL REQUEST #475\n\
             Add terminal front end\n\
             https://github.com/example/repo/pull/475\n\
             blyte/req-475 -> main, commit 13a10fe364df\n\
             Landing check passed: cargo test"
        )
    );
}

#[test]
fn render_entry_empty_turn_successful_tool_and_idle_unknowns() {
    let empty_turn = Entry {
        seq: 1,
        ts: 0,
        body: EntryBody::Turn {
            n: 1,
            text: String::new(),
            input_tokens: 10,
            output_tokens: 0,
            cost_usd: None,
        },
    };
    assert_eq!(render_entry(&empty_turn), None);

    let ok_tool = Entry {
        seq: 2,
        ts: 0,
        body: EntryBody::ToolFinished {
            name: "shell".to_string(),
            summary: "ok".to_string(),
            is_error: false,
        },
    };
    assert_eq!(render_entry(&ok_tool), None);

    let idle_unknown = Entry {
        seq: 3,
        ts: 0,
        body: EntryBody::Idle {
            turns: 2,
            cost_usd: None,
            seconds: None,
            first_output_seconds: None,
        },
    };
    assert_eq!(
        render_entry(&idle_unknown).as_deref(),
        Some("[2 turn(s), cost unknown, time unknown]")
    );
}

#[test]
fn render_entry_remaining_variants() {
    let long_input = format!("{}\nsecond line", "x".repeat(120));
    let tool_start = Entry {
        seq: 1,
        ts: 0,
        body: EntryBody::ToolStarted {
            name: "shell".to_string(),
            input: long_input,
        },
    };
    assert_eq!(
        render_entry(&tool_start).as_deref(),
        Some(format!("  shell: {}", "x".repeat(100)).as_str())
    );

    let tool_err = Entry {
        seq: 2,
        ts: 0,
        body: EntryBody::ToolFinished {
            name: "shell".to_string(),
            summary: "exit 1".to_string(),
            is_error: true,
        },
    };
    assert_eq!(
        render_entry(&tool_err).as_deref(),
        Some("  shell failed: exit 1")
    );

    let retry = Entry {
        seq: 3,
        ts: 0,
        body: EntryBody::Retry {
            attempt: 2,
            max: 5,
            wait_ms: 1500,
            reason: "rate limited".to_string(),
        },
    };
    assert_eq!(
        render_entry(&retry).as_deref(),
        Some("  retry 2/5 in 1500 ms: rate limited")
    );

    let idle_known = Entry {
        seq: 4,
        ts: 0,
        body: EntryBody::Idle {
            turns: 3,
            cost_usd: Some(0.01234),
            seconds: Some(4.56),
            first_output_seconds: Some(0.5),
        },
    };
    assert_eq!(
        render_entry(&idle_known).as_deref(),
        Some("[3 turn(s), USD 0.0123, 4.6 s]")
    );

    let model = Entry {
        seq: 5,
        ts: 0,
        body: EntryBody::ModelChanged {
            model: "claude-sonnet".to_string(),
        },
    };
    assert_eq!(
        render_entry(&model).as_deref(),
        Some("model: claude-sonnet")
    );

    let effort_some = Entry {
        seq: 6,
        ts: 0,
        body: EntryBody::EffortChanged {
            effort: Some("high".to_string()),
        },
    };
    assert_eq!(render_entry(&effort_some).as_deref(), Some("effort: high"));

    let effort_none = Entry {
        seq: 7,
        ts: 0,
        body: EntryBody::EffortChanged { effort: None },
    };
    assert_eq!(
        render_entry(&effort_none).as_deref(),
        Some("effort: default")
    );

    let decision_with_note = Entry {
        seq: 8,
        ts: 0,
        body: EntryBody::Decision {
            run: "R1".to_string(),
            action: "accept".to_string(),
            note: Some("looks solid".to_string()),
        },
    };
    assert_eq!(
        render_entry(&decision_with_note).as_deref(),
        Some("  decision on R1: accept (looks solid)")
    );

    let decision_no_note = Entry {
        seq: 9,
        ts: 0,
        body: EntryBody::Decision {
            run: "R2".to_string(),
            action: "reject".to_string(),
            note: None,
        },
    };
    assert_eq!(
        render_entry(&decision_no_note).as_deref(),
        Some("  decision on R2: reject")
    );

    let peer = Entry {
        seq: 10,
        ts: 0,
        body: EntryBody::PeerMessage {
            from_name: "api".to_string(),
            from_repository: "org/api".to_string(),
            text: "endpoint ready".to_string(),
            queued: false,
            held: false,
        },
    };
    assert_eq!(
        render_entry(&peer).as_deref(),
        Some("[from api (org/api)] endpoint ready")
    );

    let sandbox_approval = Entry {
        seq: 11,
        ts: 0,
        body: EntryBody::ApprovalRequested {
            id: "approval-1".to_string(),
            command: "cargo install ripgrep".to_string(),
            reason: "needs network".to_string(),
        },
    };
    assert_eq!(
        render_entry(&sandbox_approval).as_deref(),
        Some("RUN OUTSIDE THE SANDBOX\ncargo install ripgrep\nneeds network")
    );

    let publish_approval = Entry {
        seq: 12,
        ts: 0,
        body: EntryBody::PublishApprovalRequested {
            id: "approval-2".to_string(),
            command: "publish req-1".to_string(),
            reason: "Open PR".to_string(),
            publish: PublishDetails {
                request: "req-1".to_string(),
                remote_url: "https://github.com/example/repo".to_string(),
                branch: "blyte/req-1".to_string(),
                base: "main".to_string(),
                commit: "abcdef0123456789".to_string(),
                commits: vec!["abcdef0123456789".to_string()],
                title: "Open PR".to_string(),
                body: "Body".to_string(),
            },
        },
    };
    assert_eq!(
        render_entry(&publish_approval).as_deref(),
        Some(
            "OPEN PULL REQUEST\n\
             Open PR\n\
             blyte/req-1 -> main, commit abcdef012345\n\
             https://github.com/example/repo"
        )
    );

    let answered = Entry {
        seq: 13,
        ts: 0,
        body: EntryBody::ApprovalAnswered {
            id: "approval-1".to_string(),
            command: "cargo install ripgrep".to_string(),
            answer: "yes".to_string(),
        },
    };
    assert_eq!(
        render_entry(&answered).as_deref(),
        Some("approval yes: cargo install ripgrep")
    );
}

#[test]
fn piped_input_sends_message_prints_reply_and_returns_zero() {
    let (runner, seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"hello\n".to_vec())),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0);
    assert_eq!(seen.lock().unwrap().clone(), vec!["hello".to_string()]);
    assert!(text.contains("> hello"), "output was: {text}");
    assert!(text.contains("reply: hello"), "output was: {text}");
}

#[test]
fn piped_input_runner_failure_prints_error_and_returns_one() {
    let (runner, _seen) = ScriptedRunner::with_outcomes(vec![Err("turn failed".to_string())]);
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"fail me\n".to_vec())),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 1);
    assert!(text.contains("error: "), "output was: {text}");
    assert!(text.contains("error: turn failed"), "output was: {text}");
}

#[test]
fn piped_input_runs_working_error_prints_message_and_returns_one() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let options = TerminalOptions {
        input_is_terminal: false,
        settle: Duration::from_millis(50),
        take_interrupt: Arc::new(|| false),
        runs_working: Arc::new(|| Err("boom".to_string())),
    };

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"hello\n".to_vec())),
        &mut out,
        options,
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 1);
    assert!(
        text.contains("error: cannot tell whether runs are working: boom"),
        "output was: {text}"
    );
}

#[test]
fn piped_input_waits_until_runs_working_reaches_zero() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let options = TerminalOptions {
        input_is_terminal: false,
        settle: Duration::from_millis(50),
        take_interrupt: Arc::new(|| false),
        runs_working: Arc::new(move || {
            let n = calls_ref.fetch_add(1, Ordering::SeqCst) + 1;
            if n <= 3 {
                Ok(1)
            } else {
                Ok(0)
            }
        }),
    };

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"hello\n".to_vec())),
        &mut out,
        options,
    );

    assert_eq!(code, 0);
    assert!(
        calls.load(Ordering::SeqCst) >= 4,
        "expected at least 4 calls, got {}",
        calls.load(Ordering::SeqCst)
    );
}

#[test]
fn non_terminal_refuses_approval_during_turn() {
    let approval_result = Arc::new(Mutex::new(None));
    let result_for_runner = Arc::clone(&approval_result);
    let session = Session::start_with("test-model".to_string(), move |approver| {
        Box::new(ApprovingRunner {
            approver,
            result: result_for_runner,
        })
    });
    let mut out = Vec::new();

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"run it\n".to_vec())),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0);
    assert_eq!(*approval_result.lock().unwrap(), Some(Approval::Denied));
    assert!(
        text.contains("approval needs a terminal: standard input is not one"),
        "output was: {text}"
    );
}

#[test]
fn terminal_approval_yes_approves_and_prints_prompt() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let (input_tx, input_rx) = ChannelBufRead::new();
    let writer = SharedWriter::new();
    let (options, ready) = ready_terminal_options();

    let session_for_front = session.clone();
    let mut writer_for_front = writer.clone();
    let front_handle = std::thread::spawn(move || {
        run_terminal_front(
            &session_for_front,
            Box::new(input_rx),
            &mut writer_for_front,
            options,
        )
    });

    wait_until(Duration::from_secs(5), || ready.load(Ordering::SeqCst));

    let approver = session.approver();
    let ask_handle = std::thread::spawn(move || approver.ask("rm -rf /tmp/demo", "cleanup"));

    wait_until(Duration::from_secs(5), || {
        writer.text().contains("Approve once? [y/N] ")
    });

    input_tx.send(b"y\n".to_vec()).unwrap();
    let decision = ask_handle.join().unwrap();
    assert_eq!(decision, Approval::Approved);

    input_tx.send(b"/exit\n".to_vec()).unwrap();
    let code = front_handle.join().unwrap();
    assert_eq!(code, 0);
    assert!(writer.text().contains("Approve once? [y/N] "));
}

#[test]
fn terminal_approval_maybe_denies() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let (input_tx, input_rx) = ChannelBufRead::new();
    let writer = SharedWriter::new();
    let (options, ready) = ready_terminal_options();

    let session_for_front = session.clone();
    let mut writer_for_front = writer.clone();
    let front_handle = std::thread::spawn(move || {
        run_terminal_front(
            &session_for_front,
            Box::new(input_rx),
            &mut writer_for_front,
            options,
        )
    });

    wait_until(Duration::from_secs(5), || ready.load(Ordering::SeqCst));

    let approver = session.approver();
    let ask_handle = std::thread::spawn(move || approver.ask("rm -rf /tmp/demo", "cleanup"));

    wait_until(Duration::from_secs(5), || {
        writer.text().contains("Approve once? [y/N] ")
    });

    input_tx.send(b"maybe\n".to_vec()).unwrap();
    let decision = ask_handle.join().unwrap();
    assert_eq!(decision, Approval::Denied);

    input_tx.send(b"/exit\n".to_vec()).unwrap();
    let code = front_handle.join().unwrap();
    assert_eq!(code, 0);
}

#[test]
fn terminal_approval_answered_on_page_drops_wait_and_sends_later_y_as_message() {
    let (runner, seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let (input_tx, input_rx) = ChannelBufRead::new();
    let writer = SharedWriter::new();
    let (options, ready) = ready_terminal_options();

    let session_for_front = session.clone();
    let mut writer_for_front = writer.clone();
    let front_handle = std::thread::spawn(move || {
        run_terminal_front(
            &session_for_front,
            Box::new(input_rx),
            &mut writer_for_front,
            options,
        )
    });

    wait_until(Duration::from_secs(5), || ready.load(Ordering::SeqCst));

    let approver = session.approver();
    let ask_handle = std::thread::spawn(move || approver.ask("git push", "push changes"));

    wait_until(Duration::from_secs(5), || {
        writer.text().contains("Approve once? [y/N] ")
    });

    session
        .answer_approval("approval-1", ApprovalAnswer::Yes)
        .unwrap();
    let decision = ask_handle.join().unwrap();
    assert_eq!(decision, Approval::Approved);

    wait_until(Duration::from_secs(5), || {
        writer.text().contains("answered on the page")
    });

    input_tx.send(b"y\n".to_vec()).unwrap();
    wait_until(Duration::from_secs(5), || {
        seen.lock().unwrap().iter().any(|m| m == "y")
    });

    input_tx.send(b"/exit\n".to_vec()).unwrap();
    let code = front_handle.join().unwrap();
    assert_eq!(code, 0);
    assert!(writer.text().contains("answered on the page"));
    assert_eq!(seen.lock().unwrap().clone(), vec!["y".to_string()]);
}

#[test]
fn unknown_slash_command_prints_hint_and_sends_nothing() {
    let (runner, seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"/nope\n".to_vec())),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0);
    assert!(
        text.contains("unknown command: /nope (try /help)"),
        "output was: {text}"
    );
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn interrupt_stops_busy_turn_and_exits_when_idle() {
    let (runner, started, gate, _seen) = ScriptedRunner::gated_first();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let (input_tx, input_rx) = ChannelBufRead::new();
    let writer = SharedWriter::new();
    let interrupt_flag = Arc::new(AtomicBool::new(false));
    let flag_for_front = Arc::clone(&interrupt_flag);

    let options = TerminalOptions {
        input_is_terminal: true,
        settle: Duration::from_millis(50),
        take_interrupt: Arc::new(move || flag_for_front.swap(false, Ordering::SeqCst)),
        runs_working: Arc::new(|| Ok(0)),
    };

    let session_for_front = session.clone();
    let mut writer_for_front = writer.clone();
    let front_handle = std::thread::spawn(move || {
        run_terminal_front(
            &session_for_front,
            Box::new(input_rx),
            &mut writer_for_front,
            options,
        )
    });

    input_tx.send(b"work\n".to_vec()).unwrap();
    {
        let (lock, cv) = &*started;
        let mut ready = lock.lock().unwrap();
        while !*ready {
            ready = cv.wait(ready).unwrap();
        }
    }

    interrupt_flag.store(true, Ordering::SeqCst);
    wait_until(Duration::from_secs(5), || {
        writer.text().contains("stopping the current turn")
    });

    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    wait_until(Duration::from_secs(5), || !session.info().busy);
    interrupt_flag.store(true, Ordering::SeqCst);

    let code = front_handle.join().unwrap();
    drop(input_tx);
    assert_eq!(code, 0);
    assert!(writer.text().contains("stopping the current turn"));
}

#[test]
fn input_read_error_prints_error_and_returns_one() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let mut out = Vec::new();

    let code = run_terminal_front(
        &session,
        Box::new(FailingReader),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 1);
    assert!(
        text.contains("error: cannot read input: broken input stream"),
        "output was: {text}"
    );
}

#[test]
fn prior_entries_are_not_printed_and_help_names_commands() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    session.record_error("earlier problem");

    let mut out = Vec::new();
    let code = run_terminal_front(
        &session,
        Box::new(Cursor::new(b"/help\n".to_vec())),
        &mut out,
        default_options(false),
    );

    let text = String::from_utf8(out).unwrap();
    assert_eq!(code, 0);
    assert!(!text.contains("earlier problem"), "output was: {text}");
    let help_lines: Vec<&str> = text.lines().collect();
    assert_eq!(help_lines.len(), 2, "output was: {text}");
    assert!(text.contains("/help"), "output was: {text}");
    assert!(text.contains("/exit"), "output was: {text}");
}

#[test]
fn multiple_approvals_are_prompted_in_order_and_empty_line_denies() {
    let (runner, _seen) = ScriptedRunner::ok_all();
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let (input_tx, input_rx) = ChannelBufRead::new();
    let writer = SharedWriter::new();
    let (options, ready) = ready_terminal_options();

    let session_for_front = session.clone();
    let mut writer_for_front = writer.clone();
    let front_handle = std::thread::spawn(move || {
        run_terminal_front(
            &session_for_front,
            Box::new(input_rx),
            &mut writer_for_front,
            options,
        )
    });

    wait_until(Duration::from_secs(5), || ready.load(Ordering::SeqCst));

    let approver1 = session.approver();
    let ask1 = std::thread::spawn(move || approver1.ask("cmd-one", "reason-one"));
    wait_until(Duration::from_secs(5), || {
        writer.text().contains("cmd-one") && writer.text().contains("Approve once? [y/N] ")
    });

    let approver2 = session.approver();
    let ask2 = std::thread::spawn(move || approver2.ask("cmd-two", "reason-two"));
    wait_until(Duration::from_secs(5), || writer.text().contains("cmd-two"));
    assert_eq!(writer.text().matches("Approve once? [y/N] ").count(), 1);

    input_tx.send(b"\n".to_vec()).unwrap();
    assert_eq!(ask1.join().unwrap(), Approval::Denied);

    wait_until(Duration::from_secs(5), || {
        writer.text().matches("Approve once? [y/N] ").count() == 2
    });

    input_tx.send(b"  YES \n".to_vec()).unwrap();
    assert_eq!(ask2.join().unwrap(), Approval::Approved);

    input_tx.send(b"/exit\n".to_vec()).unwrap();
    let code = front_handle.join().unwrap();
    assert_eq!(code, 0);
}
