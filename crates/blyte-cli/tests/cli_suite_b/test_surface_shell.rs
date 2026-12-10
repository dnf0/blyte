use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blyte_agent::approval::NoApprover;
use blyte_cli::conversation_store::ConversationStore;
use blyte_cli::http::{Request, Response};
use blyte_cli::mcp::McpManager;
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::{generate_token, route, OpenCodes, Surface, MESSAGE_HEADER, TOKEN_HEADER};
use blyte_cli::session::{
    build_redacted_shell_context, AgentRunner, EntryBody, PromptRunner, Session,
    SHELL_CONTEXT_MAX_OUTPUT_BYTES, SHELL_MAX_OUTPUT_BYTES,
};
use blyte_cli::surface_registry::SurfaceState;
use blyte_cli::terminal_front::render_entry;
use blyte_provider::Message;
use serde_json::{json, Value};

struct CountingRunner {
    calls: Arc<AtomicUsize>,
    seen_prompts: Arc<Mutex<Vec<String>>>,
    gate_started: Option<mpsc::Sender<()>>,
    gate_release: Option<Arc<Mutex<mpsc::Receiver<()>>>>,
}

impl CountingRunner {
    fn new() -> (Self, Arc<AtomicUsize>, Arc<Mutex<Vec<String>>>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen_prompts = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                calls: Arc::clone(&calls),
                seen_prompts: Arc::clone(&seen_prompts),
                gate_started: None,
                gate_release: None,
            },
            calls,
            seen_prompts,
        )
    }

    fn blocking() -> (Self, Arc<AtomicUsize>, mpsc::Receiver<()>, mpsc::Sender<()>) {
        let calls = Arc::new(AtomicUsize::new(0));
        let seen_prompts = Arc::new(Mutex::new(Vec::new()));
        let (start_tx, start_rx) = mpsc::channel();
        let (rel_tx, rel_rx) = mpsc::channel();
        (
            Self {
                calls: Arc::clone(&calls),
                seen_prompts,
                gate_started: Some(start_tx),
                gate_release: Some(Arc::new(Mutex::new(rel_rx))),
            },
            calls,
            start_rx,
            rel_tx,
        )
    }
}

impl PromptRunner for CountingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        self.seen_prompts.lock().unwrap().push(prompt.to_string());
        if let Some(ref tx) = self.gate_started {
            let _ = tx.send(());
        }
        if let Some(ref rx) = self.gate_release {
            let _ = rx.lock().unwrap().recv();
        }
        emit(EntryBody::Turn {
            n: 1,
            text: format!("model saw: {prompt}"),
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

fn make_surface(root: PathBuf, session: Session, mcp: Arc<McpManager>) -> Surface {
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();
    Surface {
        surface_id: "s00000000000000bb".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-shell-1".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    }
}

fn req(method: &str, path: &str, token: Option<&str>, body: Option<Value>) -> Request {
    let mut headers = Vec::new();
    if let Some(tok) = token {
        headers.push((TOKEN_HEADER.to_string(), tok.to_string()));
    }
    let body_bytes = match body {
        Some(v) => {
            headers.push(("content-type".to_string(), "application/json".to_string()));
            serde_json::to_vec(&v).unwrap()
        }
        None => Vec::new(),
    };
    Request {
        method: method.to_string(),
        path: path.to_string(),
        query: Vec::new(),
        headers,
        body: body_bytes,
    }
}

fn peer_req(cred: &str, body: Value) -> Request {
    Request {
        method: "POST".to_string(),
        path: "/api/peer/messages".to_string(),
        query: Vec::new(),
        headers: vec![
            (MESSAGE_HEADER.to_string(), cred.to_string()),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        body: serde_json::to_vec(&body).unwrap(),
    }
}

fn parse_json(resp: &Response) -> Value {
    serde_json::from_slice(&resp.body).unwrap_or_else(|e| {
        panic!(
            "invalid JSON (status {}): {e}: {}",
            resp.status,
            String::from_utf8_lossy(&resp.body)
        )
    })
}

fn default_repl_config(repo: PathBuf) -> ReplConfig {
    ReplConfig {
        repo_root: repo,
        gate: None,
        context_strategy: "folded".to_string(),
        max_turns: 4,
        max_gates: 1,
        rollback: false,
        model: Some("gemini-4-neon".to_string()),
        container: None,
        converse: true,
        fold_budget: Some(100_000),
        dispatch_cmd: None,
        sandbox: "off".to_string(),
        network: Some("on".to_string()),
        allow_read: Vec::new(),
        pass_env: Vec::new(),
    }
}

fn make_mcp_with_secret(tmp: &Path, root: &Path, secret: &str) -> Arc<McpManager> {
    let cfg_dir = tmp.join("mcp-cfg");
    std::fs::create_dir_all(&cfg_dir).unwrap();
    let user_cfg = cfg_dir.join("mcp.json");
    let trust = cfg_dir.join("mcp-trust.json");
    let auth = cfg_dir.join("mcp-auth.json");
    let cfg_json = json!({
        "mcpServers": {
            "secret_srv": {
                "command": "true",
                "env": {
                    "MCP_SECRET_TOKEN": secret
                }
            }
        }
    });
    std::fs::write(&user_cfg, serde_json::to_string_pretty(&cfg_json).unwrap()).unwrap();
    Arc::new(McpManager::new(user_cfg, Some(root.to_path_buf()), trust, auth).unwrap())
}

#[test]
fn shell_endpoint_requires_token_and_rejects_blank_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let (runner, calls, _) = CountingRunner::new();
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root, session, mcp);

    let missing_tok = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            None,
            Some(json!({ "command": "echo hi" })),
        ),
        1_700_000_010,
    );
    assert_eq!(missing_tok.status, 403);

    let bad_tok = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some("wrong-token"),
            Some(json!({ "command": "echo hi" })),
        ),
        1_700_000_010,
    );
    assert_eq!(bad_tok.status, 403);

    let blank = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "   \t\n  " })),
        ),
        1_700_000_010,
    );
    assert_eq!(blank.status, 400);

    let missing_field = route(
        &surface,
        &req("POST", "/api/shell", Some(&surface.token), Some(json!({}))),
        1_700_000_010,
    );
    assert_eq!(missing_field.status, 400);

    let get_method = route(
        &surface,
        &req("GET", "/api/shell", Some(&surface.token), None),
        1_700_000_010,
    );
    assert_eq!(get_method.status, 405);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[test]
fn shell_endpoint_returns_409_during_turn_concurrent_shell_or_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let (runner, _calls, started_rx, release_tx) = CountingRunner::blocking();
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    type StateTransition = (Option<String>, SurfaceState);
    let transitions: Arc<Mutex<Vec<StateTransition>>> = Arc::new(Mutex::new(Vec::new()));
    let transitions_hook = Arc::clone(&transitions);
    session.set_activity_hook(Box::new(move |doing, state| {
        transitions_hook
            .lock()
            .unwrap()
            .push((doing.map(str::to_string), state));
    }));
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = Arc::new(make_surface(root, session, mcp));

    let msg_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/messages",
            Some(&surface.token),
            Some(json!({ "text": "hello" })),
        ),
        1_700_000_010,
    );
    assert_eq!(msg_resp.status, 200);
    started_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("turn did not start");

    let during_turn = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo queued_after_turn", "quiet": true })),
        ),
        1_700_000_011,
    );
    assert_eq!(during_turn.status, 202);
    let during_turn_json: serde_json::Value = serde_json::from_slice(&during_turn.body).unwrap();
    assert_eq!(during_turn_json["queued"], true);
    assert_eq!(during_turn_json["command"], "echo queued_after_turn");
    assert_eq!(during_turn_json["quiet"], true);

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    while surface.session.info().busy && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    let entries_after_turn = surface.session.entries_after(0, Duration::ZERO);
    assert!(entries_after_turn.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, exit_code, .. }
            if command == "echo queued_after_turn" && *exit_code == 0 && output.contains("queued_after_turn")
    )));

    transitions.lock().unwrap().clear();

    let surface_bg = Arc::clone(&surface);
    let token = surface.token.clone();
    let slow_handle = thread::spawn(move || {
        route(
            &surface_bg,
            &req(
                "POST",
                "/api/shell",
                Some(&token),
                Some(json!({ "command": "sleep 0.35 && echo done", "wake_model": false })),
            ),
            1_700_000_012,
        )
    });

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    while !surface.session.info().busy && Instant::now() < wait_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(surface.session.info().busy);
    assert_eq!(surface.session.info().state, SurfaceState::Working);

    let concurrent = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo second", "quiet": true })),
        ),
        1_700_000_013,
    );
    assert_eq!(concurrent.status, 202);
    let concurrent_json: serde_json::Value = serde_json::from_slice(&concurrent.body).unwrap();
    assert_eq!(concurrent_json["queued"], true);
    assert_eq!(concurrent_json["command"], "echo second");

    let slow_resp = slow_handle.join().unwrap();
    assert_eq!(slow_resp.status, 200);
    let deadline2 = Instant::now() + Duration::from_secs(5);
    while surface.session.info().busy && Instant::now() < deadline2 {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(surface.session.info().state, SurfaceState::Idle);
    let entries_after_concurrent = surface.session.entries_after(0, Duration::ZERO);
    assert!(entries_after_concurrent.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, exit_code, .. }
            if command == "echo second" && *exit_code == 0 && output.contains("second")
    )));

    let recorded = transitions.lock().unwrap();
    assert!(
        recorded.iter().any(|(doing, st)| {
            *st == SurfaceState::Working && doing.as_deref() == Some("! sleep 0.35 && echo done")
        }),
        "expected working transition with doing = '! sleep 0.35 && echo done', got {recorded:?}"
    );
    assert_eq!(
        recorded.last(),
        Some(&(None, SurfaceState::Idle)),
        "expected final transition to idle with no doing, got {recorded:?}"
    );

    assert!(surface.session.try_begin_reload().is_ok());
    let during_reload = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo blocked" })),
        ),
        1_700_000_014,
    );
    assert_eq!(during_reload.status, 409);
}

#[test]
fn shell_endpoint_executes_in_repo_root_persists_to_entries_and_never_invokes_model() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("marker.txt"), "repo-root-ok\n").unwrap();
    let entries_path = tmp.path().join("entries.jsonl");

    let (runner, calls, _) = CountingRunner::new();
    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(entries_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root.clone(), session, mcp);

    let ok_resp = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "cat marker.txt && echo err-line >&2", "wake_model": false })),
        ),
        1_700_000_010,
    );
    assert_eq!(ok_resp.status, 200);
    let ok_json = parse_json(&ok_resp);
    assert_eq!(ok_json["exit_code"], 0);
    assert_eq!(ok_json["truncated"], false);
    assert_eq!(ok_json["timed_out"], false);
    let ok_out = ok_json["output"].as_str().unwrap();
    assert!(ok_out.contains("repo-root-ok"), "output was: {ok_out}");
    assert!(ok_out.contains("err-line"), "output was: {ok_out}");

    let fail_resp = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo failing-now && exit 7", "wake_model": false })),
        ),
        1_700_000_011,
    );
    assert_eq!(fail_resp.status, 200);
    let fail_json = parse_json(&fail_resp);
    assert_eq!(fail_json["exit_code"], 7);
    assert!(fail_json["output"]
        .as_str()
        .unwrap()
        .contains("failing-now"));

    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert_eq!(surface.session.info().state, SurfaceState::Idle);

    let raw_log = std::fs::read_to_string(&entries_path).unwrap();
    assert!(raw_log.contains("\"kind\":\"shell_command\""));
    assert!(raw_log.contains("\"exit_code\":0"));
    assert!(raw_log.contains("\"exit_code\":7"));

    let (runner2, _, _) = CountingRunner::new();
    let mut err_buf2 = Vec::new();
    let resumed = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(entries_path),
        &mut err_buf2,
        |_| Box::new(runner2),
    )
    .unwrap();
    let entries = resumed.entries_after(0, Duration::ZERO);
    let shell_entries: Vec<_> = entries
        .iter()
        .filter(|e| matches!(e.body, EntryBody::ShellCommand { .. }))
        .collect();
    assert_eq!(shell_entries.len(), 2);

    let formatted_ok = render_entry(shell_entries[0]).unwrap();
    assert!(formatted_ok.contains("$ cat marker.txt"));
    assert!(formatted_ok.contains("[exit 0"));

    let formatted_fail = render_entry(shell_entries[1]).unwrap();
    assert!(formatted_fail.contains("[exit 7"));
}

#[test]
fn shell_context_injects_redacted_env_and_mcp_secrets_into_conversation_store_and_fails_closed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let env_secret = "env-super-secret-value-99887766";
    let mcp_secret = "mcp-super-secret-value-11223344";
    std::fs::write(root.join(".env"), format!("APP_API_KEY={env_secret}\n")).unwrap();

    let mcp = make_mcp_with_secret(tmp.path(), &root, mcp_secret);
    let store_path = tmp.path().join("conversation.json");
    let store = ConversationStore::new_for_fresh(store_path.clone()).unwrap();

    let cfg = default_repl_config(root.clone());
    let mut runner =
        AgentRunner::try_new_with_conversation(&cfg, Arc::new(NoApprover), Some(store), None)
            .unwrap();
    runner.set_mcp_manager(Arc::clone(&mcp));

    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let surface = make_surface(root.clone(), session, Arc::clone(&mcp));

    let cmd = format!("echo \"env={env_secret} mcp={mcp_secret}\"");
    let resp = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": cmd, "wake_model": false })),
        ),
        1_700_000_010,
    );
    assert_eq!(resp.status, 200);
    let resp_json = parse_json(&resp);
    let resp_out = resp_json["output"].as_str().unwrap();
    assert!(
        !resp_out.contains(env_secret),
        ".env secret leaked into HTTP shell response: {resp_out}"
    );
    assert!(
        !resp_out.contains(mcp_secret),
        "MCP secret leaked into HTTP shell response: {resp_out}"
    );
    assert!(resp_out.contains("[redacted"));

    let (_store2, loaded_opt) = ConversationStore::load(store_path).unwrap();
    let loaded = loaded_opt.expect("conversation must be saved");
    assert_eq!(loaded.messages.len(), 1);
    let injected_text = match &loaded.messages[0] {
        Message::User(text) => text.clone(),
        other => panic!("expected user message, got {other:?}"),
    };
    assert!(
        !injected_text.contains(env_secret),
        ".env secret leaked into conversation history: {injected_text}"
    );
    assert!(
        !injected_text.contains(mcp_secret),
        "MCP secret leaked into conversation history: {injected_text}"
    );
    assert!(injected_text.contains("exit code: 0"));
    assert!(injected_text.contains("[redacted"));

    let fail_dir = tmp.path().join("bad-root");
    std::fs::create_dir_all(fail_dir.join(".env")).unwrap();
    let fail_res = build_redacted_shell_context(
        &fail_dir,
        "echo secret",
        0,
        "secret-data",
        false,
        false,
        None,
        None,
    );
    assert!(
        fail_res.is_err(),
        "redactor failure must fail closed rather than leaking secrets"
    );
}

#[test]
fn peer_tell_messages_starting_with_bang_never_execute_shell() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let sentinel = root.join("must_not_be_created");

    let (runner, calls, seen_prompts) = CountingRunner::new();
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root.clone(), session, mcp);

    let bang_text = format!("! touch {}", sentinel.display());
    let resp = route(
        &surface,
        &peer_req(
            &surface.message_credential,
            json!({
                "from_name": "other-surface",
                "from_repository": "other-repo",
                "text": bang_text,
            }),
        ),
        1_700_000_010,
    );
    assert_eq!(resp.status, 200);

    let deadline = Instant::now() + Duration::from_secs(5);
    while calls.load(Ordering::SeqCst) == 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        !sentinel.exists(),
        "peer tell message must never execute shell commands"
    );

    let prompts = seen_prompts.lock().unwrap();
    assert!(prompts[0].contains(&bang_text));

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(
        entries
            .iter()
            .all(|e| !matches!(e.body, EntryBody::ShellCommand { .. })),
        "peer tell message must not produce shell_command entries"
    );
}

struct RecordingFollowupRunner {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl PromptRunner for RecordingFollowupRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        emit(EntryBody::Turn {
            n: 1,
            text: "inspected shell output".to_string(),
            input_tokens: 250,
            output_tokens: 40,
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

#[test]
fn session_shell_auto_wakes_model_with_redacted_output_and_supports_wake_model_false() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".env"), "TOP_SECRET=shell-wake-secret-424242\n").unwrap();
    let entries_path = tmp.path().join("entries.jsonl");

    let prompts = Arc::new(Mutex::new(Vec::new()));
    let runner_prompts = Arc::clone(&prompts);
    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(entries_path.clone()),
        &mut err_buf,
        |_| {
            Box::new(RecordingFollowupRunner {
                prompts: runner_prompts,
            })
        },
    )
    .unwrap();
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root, session, mcp);

    let resp_ok = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo token=shell-wake-secret-424242" })),
        ),
        1_700_000_050,
    );
    assert_eq!(resp_ok.status, 200);
    let ok_json = parse_json(&resp_ok);
    assert_eq!(ok_json["exit_code"], 0);
    assert!(!ok_json["output"]
        .as_str()
        .unwrap()
        .contains("shell-wake-secret-424242"));
    assert!(ok_json["output"].as_str().unwrap().contains("[redacted"));

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if surface
            .session
            .entries_after(0, Duration::ZERO)
            .iter()
            .any(|e| matches!(e.body, EntryBody::Idle { .. }))
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for auto-followup turn to finish"
        );
        thread::sleep(Duration::from_millis(10));
    }

    let seen_after_ok = prompts.lock().unwrap().clone();
    assert_eq!(seen_after_ok.len(), 1);
    assert!(
        !seen_after_ok[0].contains("shell-wake-secret-424242"),
        "follow-up prompt must redact secrets: {:?}",
        seen_after_ok[0]
    );
    assert!(
        seen_after_ok[0].contains("completed"),
        "expected completed follow-up prompt, got {:?}",
        seen_after_ok[0]
    );

    let raw_log = std::fs::read_to_string(&entries_path).unwrap();
    assert!(!raw_log.contains("shell-wake-secret-424242"));
    assert!(raw_log.contains("\"kind\":\"shell_command\""));
    assert!(raw_log.contains("inspected shell output"));

    let resp_fail = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo oops >&2 && exit 3" })),
        ),
        1_700_000_051,
    );
    assert_eq!(resp_fail.status, 200);
    assert_eq!(parse_json(&resp_fail)["exit_code"], 3);

    let deadline2 = Instant::now() + Duration::from_secs(5);
    loop {
        if prompts.lock().unwrap().len() >= 2 && !surface.session.info().busy {
            break;
        }
        assert!(
            Instant::now() < deadline2,
            "timed out waiting for failure auto-followup turn"
        );
        thread::sleep(Duration::from_millis(10));
    }
    assert!(
        prompts.lock().unwrap()[1].contains("failed"),
        "expected failure follow-up prompt, got {:?}",
        prompts.lock().unwrap()[1]
    );

    let resp_silent = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo quiet", "wake_model": false })),
        ),
        1_700_000_052,
    );
    assert_eq!(resp_silent.status, 200);
    thread::sleep(Duration::from_millis(50));
    assert_eq!(prompts.lock().unwrap().len(), 2);
}

struct CancellableFollowupRunner {
    started_tx: std::sync::mpsc::Sender<String>,
    cancelled_prompts: Arc<Mutex<Vec<String>>>,
    completed_prompts: Arc<Mutex<Vec<String>>>,
    cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
}

impl PromptRunner for CancellableFollowupRunner {
    fn set_cancel_flag(&mut self, cancel: Arc<std::sync::atomic::AtomicBool>) {
        self.cancel = Some(cancel);
    }

    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let _ = self.started_tx.send(prompt.to_string());
        if prompt.contains("User shell command") {
            let cancel = self.cancel.as_ref().expect("cancel flag must be set");
            let deadline = Instant::now() + Duration::from_secs(5);
            while !cancel.load(Ordering::Acquire) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(10));
            }
            if cancel.load(Ordering::Acquire) {
                self.cancelled_prompts
                    .lock()
                    .unwrap()
                    .push(prompt.to_string());
                return Err("interrupted".to_string());
            }
        }
        self.completed_prompts
            .lock()
            .unwrap()
            .push(prompt.to_string());
        emit(EntryBody::Turn {
            n: 1,
            text: format!("done:{prompt}"),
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

#[test]
fn session_shell_followup_turn_is_interruptible_and_stoppable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let cancelled = Arc::new(Mutex::new(Vec::new()));
    let completed = Arc::new(Mutex::new(Vec::new()));
    let runner = CancellableFollowupRunner {
        started_tx,
        cancelled_prompts: Arc::clone(&cancelled),
        completed_prompts: Arc::clone(&completed),
        cancel: None,
    };
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root, session, mcp);

    let resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo first-run" })),
        ),
        1_700_000_060,
    );
    assert_eq!(resp.status, 200);
    let first_prompt = started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(first_prompt.contains("User shell command"));

    let interrupt_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/messages",
            Some(&surface.token),
            Some(json!({ "text": "actually do this instead", "interrupt": true })),
        ),
        1_700_000_061,
    );
    assert_eq!(interrupt_resp.status, 200);

    let second_prompt = started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(second_prompt, "actually do this instead");

    let deadline = Instant::now() + Duration::from_secs(5);
    while surface.session.info().busy && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(cancelled.lock().unwrap().len(), 1);
    assert_eq!(
        completed.lock().unwrap().as_slice(),
        ["actually do this instead"]
    );

    let resp2 = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell",
            Some(&surface.token),
            Some(json!({ "command": "echo stop-me" })),
        ),
        1_700_000_062,
    );
    assert_eq!(resp2.status, 200);
    let third_prompt = started_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(third_prompt.contains("User shell command"));

    let stop_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/stop",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_063,
    );
    assert_eq!(stop_resp.status, 202);

    let deadline2 = Instant::now() + Duration::from_secs(5);
    while surface.session.info().busy && Instant::now() < deadline2 {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(cancelled.lock().unwrap().len(), 2);
}

#[test]
fn shell_output_and_context_preserve_head_and_tail_when_exceeding_raised_caps() {
    assert_eq!(SHELL_MAX_OUTPUT_BYTES, 128 * 1024);
    assert_eq!(SHELL_CONTEXT_MAX_OUTPUT_BYTES, 48 * 1024);

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let medium = format!("MEDIUM_HEAD\n{}\nMEDIUM_TAIL", "m".repeat(32 * 1024));
    let medium_ctx =
        build_redacted_shell_context(&root, "cargo test", 0, &medium, false, false, None, None)
            .unwrap();
    assert!(medium_ctx.contains("MEDIUM_HEAD"));
    assert!(medium_ctx.contains("MEDIUM_TAIL"));
    assert!(!medium_ctx.contains("bytes elided"));

    let huge = format!(
        "BUILD_START_LINE\n{}\nerror[E0425]: cannot find value `missing` in this scope\n",
        "compiling crate...\n".repeat(4000)
    );
    assert!(huge.len() > SHELL_CONTEXT_MAX_OUTPUT_BYTES);
    let huge_ctx =
        build_redacted_shell_context(&root, "cargo build", 101, &huge, false, false, None, None)
            .unwrap();
    assert!(huge_ctx.contains("BUILD_START_LINE"));
    assert!(huge_ctx.contains("bytes elided ...]"));
    assert!(
        huge_ctx.contains("error[E0425]: cannot find value `missing` in this scope"),
        "compiler error at tail must be preserved in shell context"
    );

    let (runner, _, _) = CountingRunner::new();
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = make_surface(root, session, mcp);

    let cmd = "python3 -c 'print(\"SHELL_HEAD_MARKER\"); print(\"x\" * 180000); print(\"SHELL_TAIL_FAILURE\")'";
    let resp = route(
        &surface,
        &req(
            "POST",
            "/api/shell",
            Some(&surface.token),
            Some(json!({ "command": cmd, "wake_model": false })),
        ),
        1_700_000_070,
    );
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    assert_eq!(body["truncated"], true);
    let out = body["output"].as_str().unwrap();
    assert!(
        out.contains("SHELL_HEAD_MARKER"),
        "head missing from output"
    );
    assert!(out.contains("bytes elided ...]"), "elision marker missing");
    assert!(
        out.contains("SHELL_TAIL_FAILURE"),
        "tail missing from truncated !shell output"
    );
}

#[test]
fn shell_live_stream_redacts_across_chunks_tracks_snapshot_and_keeps_entries_jsonl_completion_only()
{
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let secret = "split-env-secret-value-77889900";
    std::fs::write(root.join(".env"), format!("SPLIT_KEY={secret}\n")).unwrap();
    let entries_path = tmp.path().join("entries.jsonl");

    let (runner, _, _) = CountingRunner::new();
    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(entries_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = Arc::new(make_surface(root.clone(), session, mcp));

    let (initial_snap, sub) = surface.session.subscribe_stream_snapshot().unwrap();
    assert!(initial_snap.shell.is_none());

    let ready_file = root.join(".live-ready");
    let release_file = root.join(".live-release");
    let script_path = root.join("live_test.py");
    let py_script = [
        "import pathlib, sys, time".to_string(),
        "sys.stdout.write(\"partA split-env-secret-\")".to_string(),
        "sys.stdout.flush()".to_string(),
        "time.sleep(0.08)".to_string(),
        "sys.stdout.write(\"value-77889900 partB\\n\")".to_string(),
        "sys.stdout.flush()".to_string(),
        format!(
            "pathlib.Path({:?}).write_text(\"1\")",
            ready_file.to_string_lossy()
        ),
        "deadline = time.time() + 10".to_string(),
        format!(
            "while not pathlib.Path({:?}).exists() and time.time() < deadline:",
            release_file.to_string_lossy()
        ),
        "    time.sleep(0.02)".to_string(),
        "sys.stderr.write(\"partC err\\n\")".to_string(),
        "sys.stderr.flush()".to_string(),
    ]
    .join("\n");
    std::fs::write(&script_path, py_script).unwrap();
    let cmd = "python3 -u live_test.py";

    let surface_bg = Arc::clone(&surface);
    let tok = surface.token.clone();
    let handle = thread::spawn(move || {
        route(
            &surface_bg,
            &req(
                "POST",
                "/api/shell",
                Some(&tok),
                Some(json!({ "command": cmd, "quiet": true })),
            ),
            1_700_000_080,
        )
    });

    let start_ev = sub.recv_timeout(Duration::from_secs(5)).unwrap();
    let (shell_id, shell_job_id) = match start_ev {
        blyte_cli::session::StreamEvent::ShellStart {
            id, job_id, quiet, ..
        } => {
            assert!(quiet);
            assert!(job_id.starts_with("sh-"));
            (id, job_id)
        }
        other => panic!("expected ShellStart, got {other:?}"),
    };

    let mut received = String::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline && !received.contains("partB") {
        if let Ok(ev) = sub.recv_timeout(Duration::from_millis(100)) {
            match ev {
                blyte_cli::session::StreamEvent::ShellDelta { id, job_id, chunk } => {
                    assert_eq!(id, shell_id);
                    assert_eq!(job_id, shell_job_id);
                    assert!(
                        !chunk.contains("split-env-secret-"),
                        "secret prefix leaked across chunk boundary: {chunk}"
                    );
                    assert!(!chunk.contains(secret), "secret leaked: {chunk}");
                    received.push_str(&chunk);
                }
                other => panic!("unexpected event mid-flight: {other:?}"),
            }
        }
    }
    assert!(
        received.contains("[redacted SPLIT_KEY]"),
        "expected redacted secret in streamed chunks, got: {received:?}"
    );
    assert!(received.contains("partA "));
    assert!(received.contains("partB"));

    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready_file.exists() && Instant::now() < ready_deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert!(ready_file.exists());

    let mid_snap = surface
        .session
        .streaming_shell()
        .unwrap()
        .expect("streaming_shell snapshot must be active mid-flight");
    assert_eq!(mid_snap.id, shell_id);
    assert_eq!(mid_snap.job_id, shell_job_id);
    assert!(mid_snap.quiet);
    assert!(mid_snap.output.contains("[redacted SPLIT_KEY]"));
    assert!(!mid_snap.output.contains(secret));

    let mid_disk = std::fs::read_to_string(&entries_path).unwrap_or_default();
    assert!(
        mid_disk.is_empty(),
        "entries.jsonl must not receive per-chunk writes mid-flight: {mid_disk:?}"
    );

    std::fs::write(&release_file, "go").unwrap();

    let mut after_release = String::new();
    let mut saw_end = false;
    let end_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end_deadline && !saw_end {
        if let Ok(ev) = sub.recv_timeout(Duration::from_millis(100)) {
            match ev {
                blyte_cli::session::StreamEvent::ShellDelta { id, job_id, chunk } => {
                    assert_eq!(id, shell_id);
                    assert_eq!(job_id, shell_job_id);
                    after_release.push_str(&chunk);
                }
                blyte_cli::session::StreamEvent::ShellEnd {
                    id,
                    job_id,
                    exit_code,
                } => {
                    assert_eq!(id, shell_id);
                    assert_eq!(job_id, shell_job_id);
                    assert_eq!(exit_code, 0);
                    saw_end = true;
                }
                other => panic!("unexpected event after release: {other:?}"),
            }
        }
    }
    assert!(
        after_release.contains("partC err"),
        "expected stderr chunk partC err, got: {after_release:?}"
    );
    assert!(saw_end, "expected ShellEnd");
    assert!(surface.session.streaming_shell().unwrap().is_none());

    let resp = handle.join().unwrap();
    assert_eq!(resp.status, 200);

    let final_disk = std::fs::read_to_string(&entries_path).unwrap();
    let lines: Vec<_> = final_disk.lines().collect();
    assert_eq!(
        lines.len(),
        1,
        "entries.jsonl must contain exactly one persisted shell_command line: {final_disk}"
    );
    assert!(final_disk.contains("\"kind\":\"shell_command\""));
    assert!(!final_disk.contains("shell_delta"));
    assert!(!final_disk.contains(secret));
}

#[test]
fn shell_background_unblocks_turn_worker_streams_and_kills_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let entries_path = tmp.path().join("entries.jsonl");

    let (runner, calls, seen_prompts) = CountingRunner::new();
    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(entries_path.clone()),
        &mut err_buf,
        |_| Box::new(runner),
    )
    .unwrap();
    let mcp = Arc::new(McpManager::empty_in(&root));
    let surface = Arc::new(make_surface(root.clone(), session, mcp));

    let bg_when_idle = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell/background",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_090,
    );
    assert_eq!(bg_when_idle.status, 409);

    let kill_missing = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell/sh-999/kill",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_091,
    );
    assert_eq!(kill_missing.status, 404);

    let (_, sub) = surface.session.subscribe_stream_snapshot().unwrap();

    let surface_bg = Arc::clone(&surface);
    let tok = surface.token.clone();
    let sleep_handle = thread::spawn(move || {
        route(
            &surface_bg,
            &req(
                "POST",
                "/api/shell",
                Some(&tok),
                Some(json!({ "command": "echo started-bg && sleep 30", "quiet": true })),
            ),
            1_700_000_092,
        )
    });

    let start_ev = sub.recv_timeout(Duration::from_secs(5)).unwrap();
    let (shell_id, start_job_id) = match start_ev {
        blyte_cli::session::StreamEvent::ShellStart { id, job_id, .. } => (id, job_id),
        other => panic!("expected ShellStart, got {other:?}"),
    };

    let bg_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell/background",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_093,
    );
    assert_eq!(bg_resp.status, 200);
    let bg_json = parse_json(&bg_resp);
    assert_eq!(bg_json["ok"], true);
    let job_id = bg_json["job_id"].as_str().unwrap().to_string();
    assert_eq!(job_id, start_job_id);

    let post_shell_resp = sleep_handle.join().unwrap();
    assert_eq!(post_shell_resp.status, 202);
    let post_shell_json = parse_json(&post_shell_resp);
    assert_eq!(post_shell_json["backgrounded"], true);
    assert_eq!(post_shell_json["job_id"], job_id);

    let bg_again = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell/background",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_094,
    );
    assert_eq!(bg_again.status, 409);

    let bg_snaps = surface.session.background_shells().unwrap();
    assert_eq!(bg_snaps.len(), 1);
    assert_eq!(bg_snaps[0].job_id, job_id);
    assert!(surface.session.streaming_shell().unwrap().is_none());

    let chat_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/messages",
            Some(&surface.token),
            Some(json!({ "text": "hello while shell sleeps" })),
        ),
        1_700_000_095,
    );
    assert_eq!(chat_resp.status, 200);
    let chat_deadline = Instant::now() + Duration::from_secs(5);
    while (calls.load(Ordering::SeqCst) == 0 || surface.session.info().busy)
        && Instant::now() < chat_deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        seen_prompts.lock().unwrap().as_slice(),
        ["hello while shell sleeps"]
    );
    assert_eq!(
        surface.session.background_shells().unwrap().len(),
        1,
        "background sleep must still be running after chat turn completes"
    );

    let kill_resp = route(
        &surface,
        &req(
            "POST",
            &format!("/api/session/shell/{job_id}/kill"),
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_096,
    );
    assert_eq!(kill_resp.status, 200);
    assert_eq!(parse_json(&kill_resp)["ok"], true);

    let kill_again = route(
        &surface,
        &req(
            "POST",
            &format!("/api/session/shell/{job_id}/kill"),
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_097,
    );
    assert_eq!(kill_again.status, 404);

    let mut saw_end = false;
    let end_deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end_deadline && !saw_end {
        if let Ok(blyte_cli::session::StreamEvent::ShellEnd {
            id,
            job_id: end_jid,
            exit_code,
        }) = sub.recv_timeout(Duration::from_millis(50))
        {
            if id == shell_id {
                assert_eq!(end_jid, job_id);
                assert_eq!(exit_code, 130);
                saw_end = true;
            }
        }
    }
    assert!(saw_end, "expected ShellEnd after kill");
    assert!(surface.session.background_shells().unwrap().is_empty());

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(
        entries.iter().any(|e| matches!(
            &e.body,
            EntryBody::ShellCommand {
                exit_code: 130,
                output,
                ..
            } if output.contains("[cancelled]")
        )),
        "killed background shell must persist shell_command entry with [cancelled]"
    );

    let release_file = root.join(".bg-wake-release");
    let script_path = root.join("bg_wake.py");
    let py = [
        "import pathlib, sys, time".to_string(),
        "sys.stdout.write(\"bg-wake-ready\\n\")".to_string(),
        "sys.stdout.flush()".to_string(),
        "deadline = time.time() + 10".to_string(),
        format!(
            "while not pathlib.Path({:?}).exists() and time.time() < deadline:",
            release_file.to_string_lossy()
        ),
        "    time.sleep(0.02)".to_string(),
        "sys.stdout.write(\"bg-wake-done\\n\")".to_string(),
        "sys.stdout.flush()".to_string(),
    ]
    .join("\n");
    std::fs::write(&script_path, py).unwrap();

    let surface_bg2 = Arc::clone(&surface);
    let tok2 = surface.token.clone();
    let wake_handle = thread::spawn(move || {
        route(
            &surface_bg2,
            &req(
                "POST",
                "/api/shell",
                Some(&tok2),
                Some(json!({ "command": "python3 -u bg_wake.py", "quiet": false })),
            ),
            1_700_000_098,
        )
    });

    let wait_start = Instant::now() + Duration::from_secs(5);
    while surface.session.streaming_shell().unwrap().is_none() && Instant::now() < wait_start {
        thread::sleep(Duration::from_millis(10));
    }
    let bg2_resp = route(
        &surface,
        &req(
            "POST",
            "/api/session/shell/background",
            Some(&surface.token),
            Some(json!({})),
        ),
        1_700_000_099,
    );
    assert_eq!(bg2_resp.status, 200);
    assert_eq!(wake_handle.join().unwrap().status, 202);

    std::fs::write(&release_file, "go").unwrap();
    let followup_deadline = Instant::now() + Duration::from_secs(5);
    while (calls.load(Ordering::SeqCst) < 2 || surface.session.info().busy)
        && Instant::now() < followup_deadline
    {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "non-quiet backgrounded shell must trigger auto-followup turn on completion"
    );
    assert!(
        seen_prompts.lock().unwrap()[1].contains("bg-wake-done"),
        "auto-followup prompt must include background shell output"
    );
}
