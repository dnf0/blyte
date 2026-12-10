use std::collections::{BTreeSet, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use blyte_agent::approval::Approver;
use blyte_agent::sandbox::{surface_message_path_for_id, surface_token_path_for_id};
use blyte_agent::shell::HARNESS_ENV;
use blyte_cli::cli::SurfaceArgs;
use blyte_cli::http::{Request, Response};
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::{
    authenticated_api_get_routes, constant_time_eq, generate_token, route, run_with_hooks,
    run_with_runner, Surface, MESSAGE_HEADER, RECONCILE_SAFETY_NET_INTERVAL, TOKEN_HEADER,
};
use blyte_cli::session::{peer_prompt, EntryBody, PromptRunner, Session};
use blyte_cli::surface_dir::{
    list_records_in, new_surface_id, surface_dir, surfaces_dir, write_record_in, SurfaceRecord,
};
use blyte_cli::surface_registry::{
    entry_path, registry_dir, write_entry, RegistryEntry, SurfaceState,
};

const WAIT: Duration = Duration::from_secs(30);

struct RecordedCall {
    prompt: String,
}

struct ScriptedRunner {
    responses: VecDeque<Result<Vec<EntryBody>, String>>,
    calls: Arc<Mutex<Vec<RecordedCall>>>,
}

impl ScriptedRunner {
    fn new(
        responses: Vec<Result<Vec<EntryBody>, String>>,
    ) -> (Self, Arc<Mutex<Vec<RecordedCall>>>) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let runner = Self {
            responses: responses.into(),
            calls: Arc::clone(&calls),
        };
        (runner, calls)
    }
}

impl PromptRunner for ScriptedRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.calls.lock().unwrap().push(RecordedCall {
            prompt: prompt.to_string(),
        });
        match self.responses.pop_front().unwrap_or(Ok(Vec::new())) {
            Ok(entries) => {
                for body in entries {
                    emit(body);
                }
                Ok(())
            }
            Err(msg) => Err(msg),
        }
    }
}

struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

fn init_git_repo(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
}

fn init_repo_with_commit(root: &Path) -> String {
    init_git_repo(root);
    write_file(&root.join("README.md"), "hello\n");
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(root)
        .status()
        .unwrap()
        .success());
    String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(root)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string()
}

fn write_finished_run_summary(
    repo: &Path,
    task_file: &Path,
    id: &str,
    base_sha: &str,
    started_at: u64,
) {
    let wt = repo.join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    write_file(task_file, &format!("# Implement {id}\n\nDetails.\n"));
    write_file(
        &wt.join(format!("{id}.start.json")),
        &format!(
            r#"{{"id":"{id}","pid":999999,"started_at":{started_at},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":"s00000000000000aa"}}"#,
            task_file.display()
        ),
    );
    write_file(
        &wt.join(format!("{id}.log")),
        "[Turn 3] \n✓ Gate passed (attempt 1)\n",
    );
    write_file(
        &wt.join(format!("{id}.report.json")),
        r#"{"outcome":"verified","cost_usd":0.10,"turns":3,"gate_attempts":1,"model_id":"m","gate_failures":[]}"#,
    );
    write_file(
        &wt.join(format!("{id}.json")),
        r#"{"outcome":"verified","seconds":120,"final_message":"done","commits":[],"changed_files":["README.md"]}"#,
    );
}

fn add_run_worktree(repo: &Path, id: &str) {
    let wt = repo.join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    let wt_run = wt.join(id);
    assert!(Command::new("git")
        .args(["worktree", "add", "-q", "-b", &format!("wt/{id}")])
        .arg(&wt_run)
        .current_dir(repo)
        .status()
        .unwrap()
        .success());
    write_file(&wt_run.join("README.md"), &format!("hello\n{id}\n"));
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", &format!("feat: add {id}")])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
}

fn make_surface(
    root: PathBuf,
    responses: Vec<Result<Vec<EntryBody>, String>>,
) -> (Surface, Arc<Mutex<Vec<RecordedCall>>>) {
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap()
        .to_string();
    let (runner, calls) = ScriptedRunner::new(responses);
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(blyte_cli::mcp::McpManager::empty_in(&root));
    let surface = Surface {
        surface_id: "s00000000000000aa".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-test-1".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };
    surface.set_custom_auth_checks_user_path(None);
    (surface, calls)
}

fn get(surface: &Surface, path: &str, query: Vec<(&str, &str)>) -> Request {
    get_headers(path, query, vec![(TOKEN_HEADER, &surface.token)])
}

fn get_headers(path: &str, query: Vec<(&str, &str)>, headers: Vec<(&str, &str)>) -> Request {
    Request {
        method: "GET".to_string(),
        path: path.to_string(),
        query: query
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: Vec::new(),
    }
}

fn post_json(surface: &Surface, path: &str, body: &serde_json::Value) -> Request {
    post_json_headers(path, body, vec![(TOKEN_HEADER, &surface.token)])
}

fn post_json_headers(path: &str, body: &serde_json::Value, headers: Vec<(&str, &str)>) -> Request {
    Request {
        method: "POST".to_string(),
        path: path.to_string(),
        query: Vec::new(),
        headers: headers
            .into_iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect(),
        body: serde_json::to_vec(body).unwrap(),
    }
}

fn parse_json(resp: &Response) -> serde_json::Value {
    serde_json::from_slice(&resp.body).unwrap_or_else(|e| {
        panic!(
            "expected JSON body (status {}), got {:?}: {e}",
            resp.status,
            String::from_utf8_lossy(&resp.body)
        )
    })
}

fn blyte_command() -> std::process::Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    for &name in HARNESS_ENV {
        cmd.env_remove(name);
    }
    cmd.env_remove("BLYTE_CONFIG");
    cmd
}

fn ensure_isolated_state_home() {
    static STATE_HOME: OnceLock<tempfile::TempDir> = OnceLock::new();
    STATE_HOME.get_or_init(|| {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(base).unwrap();
        let dir = tempfile::tempdir_in(base).unwrap();
        std::env::set_var("XDG_STATE_HOME", dir.path());
        std::env::set_var("XDG_CONFIG_HOME", dir.path().join("config"));
        std::env::set_var("BLYTE_STATE_DIR", dir.path().join("blyte"));
        std::env::remove_var("BLYTE_CONFIG");
        for &name in HARNESS_ENV {
            std::env::remove_var(name);
        }
        dir
    });
}

fn default_repl_config(repo_root: PathBuf) -> ReplConfig {
    ensure_isolated_state_home();
    ReplConfig {
        repo_root,
        gate: None,
        context_strategy: "folded".to_string(),
        max_turns: 25,
        max_gates: 5,
        rollback: true,
        model: Some("gemini-4-neon".to_string()),
        container: None,
        converse: false,
        fold_budget: None,
        dispatch_cmd: None,
        sandbox: "on".to_string(),
        network: None,
        allow_read: Vec::new(),
        pass_env: Vec::new(),
    }
}

#[test]
fn index_is_the_surface_page() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let resp = route(&surface, &get(&surface, "/", vec![]), 1_700_000_100);
    assert_eq!(resp.status, 200);
    assert!(resp.content_type.starts_with("text/html"));
    let html = String::from_utf8(resp.body).unwrap();
    assert!(html.contains(r#"id="model-select""#));
}

#[test]
fn session_info_shape() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let resp = route(
        &surface,
        &get(&surface, "/api/session", vec![]),
        1_700_000_100,
    );
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    let obj = val.as_object().unwrap();
    let keys: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    let expected: BTreeSet<&str> = [
        "session_id",
        "surface_id",
        "surface_name",
        "repo",
        "repository",
        "git_branch",
        "git_dirty",
        "started_at",
        "model",
        "effort",
        "effort_supported",
        "context",
        "busy",
        "queued",
        "last_seq",
        "state",
        "streaming_draft",
        "streaming_shell",
        "background_shells",
        "version",
        "boot_id",
        "stale",
        "web_enabled",
        "browser_enabled",
        "yolo",
        "summary_updated_at",
    ]
    .into_iter()
    .collect();
    assert_eq!(keys, expected);
    assert_eq!(
        obj.get("summary_updated_at").unwrap(),
        &serde_json::Value::Null
    );
    assert_eq!(
        obj.get("streaming_draft").unwrap(),
        &serde_json::Value::Null
    );
    assert_eq!(
        obj.get("streaming_shell").unwrap(),
        &serde_json::Value::Null
    );
    assert_eq!(
        obj.get("background_shells").unwrap(),
        &serde_json::json!([])
    );
    let ctx = obj.get("context").unwrap().as_object().unwrap();
    let ctx_keys: BTreeSet<&str> = ctx.keys().map(String::as_str).collect();
    let expected_ctx: BTreeSet<&str> = [
        "input_tokens",
        "context_window",
        "fold_budget",
        "message_count",
        "folded_count",
        "mcp_tool_count",
        "model",
        "effort",
        "cached_tokens",
        "cache_hit_pct",
        "session_cache_hit_pct",
        "session_input_tokens",
        "session_cached_tokens",
        "last_ttft_ms",
        "avg_ttft_ms",
        "ttft_samples",
    ]
    .into_iter()
    .collect();
    assert_eq!(ctx_keys, expected_ctx);
    assert_eq!(ctx["input_tokens"], 0);
    assert_eq!(ctx["context_window"], 1_048_576);
    assert_eq!(ctx["fold_budget"], 200_000);
    assert_eq!(ctx["message_count"], 0);
    assert_eq!(ctx["folded_count"], 0);
    assert_eq!(ctx["mcp_tool_count"], 0);
    assert_eq!(ctx["model"], "gemini-4-neon");
    assert_eq!(ctx["effort"], serde_json::Value::Null);
    assert_eq!(ctx["cached_tokens"], serde_json::Value::Null);
    assert_eq!(ctx["cache_hit_pct"], serde_json::Value::Null);
    assert_eq!(ctx["session_cache_hit_pct"], serde_json::Value::Null);
    assert_eq!(ctx["session_input_tokens"], 0);
    assert_eq!(ctx["session_cached_tokens"], 0);
    assert_eq!(ctx["last_ttft_ms"], serde_json::Value::Null);
    assert_eq!(ctx["avg_ttft_ms"], serde_json::Value::Null);
    assert_eq!(ctx["ttft_samples"], 0);
    assert_eq!(obj.get("session_id").unwrap(), "sess-test-1");
    assert_eq!(obj.get("surface_name").unwrap(), "demo-repo");
    assert_eq!(obj.get("repo").unwrap(), "demo-repo");
    assert_eq!(obj.get("repository").unwrap(), true);
    assert!(obj
        .get("git_branch")
        .unwrap()
        .as_str()
        .is_some_and(|b| !b.is_empty()));
    assert_eq!(obj.get("git_dirty").unwrap(), false);
    assert_eq!(obj.get("started_at").unwrap(), 1_700_000_000);
    assert_eq!(obj.get("model").unwrap(), "gemini-4-neon");
    assert_eq!(obj.get("effort").unwrap(), &serde_json::Value::Null);
    assert_eq!(obj.get("effort_supported").unwrap(), true);
    assert_eq!(obj.get("busy").unwrap(), false);
    assert_eq!(obj.get("queued").unwrap(), 0);
    assert_eq!(obj.get("last_seq").unwrap(), 0);
    assert_eq!(obj.get("state").unwrap(), "idle");
    assert_eq!(
        obj.get("version").unwrap(),
        blyte_cli::surface_version::CURRENT_VERSION
    );
    assert_eq!(
        obj.get("boot_id").unwrap(),
        surface.runtime.boot_id.as_str()
    );
    assert_eq!(obj.get("stale").unwrap(), false);
}

#[test]
fn message_then_events() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(
        repo,
        vec![Ok(vec![
            EntryBody::Turn {
                n: 1,
                text: "working".into(),
                input_tokens: 100,
                output_tokens: 40,
                cost_usd: Some(0.005),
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
                summary: "ok".into(),
                is_error: false,
                attachments: Vec::new(),
            },
        ])],
    );

    let post_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "hello surface" }),
        ),
        1_700_000_100,
    );
    assert_eq!(post_resp.status, 200);
    assert_eq!(parse_json(&post_resp), serde_json::json!({ "seq": 1 }));

    let deadline = Instant::now() + WAIT;
    let mut collected = Vec::new();
    let mut after = 0u64;
    let mut last_body = serde_json::Value::Null;
    let last_seq = loop {
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for idle entry in /api/session/events; collected={collected:?}; last_response={last_body}",
            WAIT.as_secs()
        );
        let after_str = after.to_string();
        let ev_resp = route(
            &surface,
            &get(
                &surface,
                "/api/session/events",
                vec![("after", &after_str), ("wait_ms", "2000")],
            ),
            1_700_000_101,
        );
        assert_eq!(ev_resp.status, 200);
        let body = parse_json(&ev_resp);
        last_body = body.clone();
        let batch_last_seq = body.get("last_seq").unwrap().as_u64().unwrap();
        let batch = body.get("entries").unwrap().as_array().unwrap();
        for entry in batch {
            after = entry.get("seq").unwrap().as_u64().unwrap();
            collected.push(entry.clone());
        }
        if collected
            .iter()
            .any(|e| e.get("kind").and_then(|v| v.as_str()) == Some("idle"))
        {
            break batch_last_seq;
        }
    };

    let kinds: Vec<&str> = collected
        .iter()
        .map(|e| e.get("kind").unwrap().as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        vec![
            "user_message",
            "turn",
            "tool_started",
            "tool_finished",
            "idle"
        ]
    );
    assert_eq!(
        last_seq,
        collected
            .last()
            .unwrap()
            .get("seq")
            .unwrap()
            .as_u64()
            .unwrap()
    );
}

#[test]
fn events_parameter_errors() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let missing = route(
        &surface,
        &get(&surface, "/api/session/events", vec![]),
        1_700_000_100,
    );
    assert_eq!(missing.status, 400);
    let missing_err = parse_json(&missing)["error"].as_str().unwrap().to_string();
    assert!(missing_err.contains("after"), "got: {missing_err}");

    let bad_after = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("after", "x")]),
        1_700_000_100,
    );
    assert_eq!(bad_after.status, 400);
    let bad_after_err = parse_json(&bad_after)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(bad_after_err.contains("after"), "got: {bad_after_err}");

    let high_wait = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("after", "0"), ("wait_ms", "25001")],
        ),
        1_700_000_100,
    );
    assert_eq!(high_wait.status, 400);
    let high_wait_err = parse_json(&high_wait)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(high_wait_err.contains("wait_ms"), "got: {high_wait_err}");
}

#[test]
fn events_wait_returns_empty() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let last_seq = surface.session.info().last_seq.to_string();
    let start = Instant::now();
    let resp = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("after", &last_seq), ("wait_ms", "50")],
        ),
        1_700_000_100,
    );
    let elapsed = start.elapsed();

    assert_eq!(resp.status, 200);
    assert!(
        elapsed >= Duration::from_millis(50),
        "expected >= 50ms wait, got {elapsed:?}"
    );
    let body = parse_json(&resp);
    assert_eq!(body["entries"], serde_json::json!([]));
    assert_eq!(body["last_seq"], serde_json::json!(0));
}

#[test]
fn report_attachment_is_read_from_the_run() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    write_file(&repo.join(".wt/R1.report.md"), "finding");
    let (surface, calls) = make_surface(repo, vec![Ok(Vec::new())]);

    let resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "summarise", "reports": ["R1"] }),
        ),
        1_700_000_100,
    );
    assert_eq!(resp.status, 200);

    let deadline = Instant::now() + WAIT;
    let mut last_entries = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for session to go idle after report attachment message; last_entries={last_entries:?}",
            WAIT.as_secs()
        );
        let entries = surface.session.entries_after(0, Duration::from_millis(200));
        if entries
            .iter()
            .any(|e| matches!(e.body, EntryBody::Idle { .. }))
        {
            break;
        }
        last_entries = entries;
    }

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert!(
        recorded[0].prompt.ends_with("Research report R1:\nfinding"),
        "got prompt: {:?}",
        recorded[0].prompt
    );
}

#[test]
fn missing_report_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, calls) = make_surface(repo.clone(), Vec::new());

    let missing_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "look", "reports": ["R9"] }),
        ),
        1_700_000_100,
    );
    assert_eq!(missing_resp.status, 400);
    let err = parse_json(&missing_resp)["error"]
        .as_str()
        .unwrap()
        .to_string();
    let expected_path = repo.join(".wt/R9.report.md").display().to_string();
    assert!(err.contains("R9"), "error should name R9: {err}");
    assert!(
        err.contains(&expected_path),
        "error should name path {expected_path}: {err}"
    );
    assert_eq!(surface.session.info().last_seq, 0);
    assert!(calls.lock().unwrap().is_empty());

    let traversal_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "look", "reports": ["../x"] }),
        ),
        1_700_000_100,
    );
    assert_eq!(traversal_resp.status, 400);
    assert_eq!(surface.session.info().last_seq, 0);
    assert!(calls.lock().unwrap().is_empty());
}

#[test]
fn runs_carry_hold_and_checks() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    write_file(&repo.join("README.md"), "hello\n");
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let base_sha = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let wt = repo.join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    let wt_t1 = wt.join("T1");
    assert!(Command::new("git")
        .args(["worktree", "add", "-q", "-b", "wt/T1"])
        .arg(&wt_t1)
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    write_file(&wt_t1.join("README.md"), "hello\nworld\n");
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(&wt_t1)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "feat: add world"])
        .current_dir(&wt_t1)
        .status()
        .unwrap()
        .success());

    let t = now_secs();
    let task_file = d.path().join("tasks/t1.md");
    write_file(&task_file, "# Implement T1\n\nDetails.\n");
    write_file(
        &wt.join("T1.start.json"),
        &format!(
            r#"{{"id":"T1","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":"s00000000000000aa"}}"#,
            t - 600,
            task_file.display()
        ),
    );
    write_file(&wt.join("T1.log"), "[Turn 3] \n✓ Gate passed (attempt 1)\n");
    write_file(
        &wt.join("T1.report.json"),
        r#"{"outcome":"verified","cost_usd":0.10,"turns":3,"gate_attempts":1,"model_id":"m","gate_failures":[]}"#,
    );
    write_file(
        &wt.join("T1.json"),
        r#"{"outcome":"verified","seconds":120,"final_message":"done","commits":[],"changed_files":["README.md"]}"#,
    );

    let (surface, _) = make_surface(repo.clone(), Vec::new());

    let runs_resp = route(&surface, &get(&surface, "/api/runs", vec![]), t);
    assert_eq!(
        runs_resp.status,
        200,
        "body={}",
        String::from_utf8_lossy(&runs_resp.body)
    );
    assert!(wt.join("T1.checks.json").exists());
    let runs_val = parse_json(&runs_resp);
    let runs = runs_val["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "T1");
    assert_eq!(runs[0]["hold"], serde_json::Value::Null);

    let diff_resp = route(&surface, &get(&surface, "/api/runs/T1/diff", vec![]), t);
    assert_eq!(diff_resp.status, 200);
    assert!(diff_resp.content_type.starts_with("text/plain"));
    let diff_text = String::from_utf8(diff_resp.body).unwrap();
    assert!(diff_text.contains("+world"), "got diff: {diff_text}");

    let dec_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/T1/decision",
            &serde_json::json!({ "action": "hold", "note": "later" }),
        ),
        t,
    );
    assert_eq!(dec_resp.status, 200);
    let dec_val = parse_json(&dec_resp);
    assert_eq!(dec_val["decision"]["run"], "T1");
    assert_eq!(dec_val["decision"]["action"], "hold");
    assert_eq!(dec_val["decision"]["note"], "later");
    let seq = dec_val["seq"].as_u64().unwrap();
    assert_eq!(seq, 1);

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].seq, seq);
    assert_eq!(
        entries[0].body,
        EntryBody::Decision {
            run: "T1".into(),
            action: "hold".into(),
            note: Some("later".into()),
        }
    );

    let runs_after = route(&surface, &get(&surface, "/api/runs", vec![]), t + 1);
    assert_eq!(runs_after.status, 200);
    let runs_after_val = parse_json(&runs_after);
    assert_eq!(runs_after_val["runs"][0]["hold"]["note"], "later");
    assert_eq!(runs_after_val["runs"][0]["hold"]["ts"], t);
}

#[test]
fn run_without_a_worktree_is_still_listed() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/t2.md"),
        "T2",
        &base_sha,
        t - 600,
    );
    assert!(!repo.join(".wt/T2").exists());

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), t);
    assert_eq!(
        resp.status,
        200,
        "body={}",
        String::from_utf8_lossy(&resp.body)
    );
    let val = parse_json(&resp);
    let runs = val["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "T2");
    assert_eq!(runs[0]["checks_recorded"], false);
    assert!(!repo.join(".wt/T2.checks.json").exists());
}

#[test]
fn run_with_a_worktree_gets_its_checks() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    let base_sha = init_repo_with_commit(&repo);
    add_run_worktree(&repo, "T1");
    let t = now_secs();
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/t1.md"),
        "T1",
        &base_sha,
        t - 600,
    );
    assert!(!repo.join(".wt/T1.checks.json").exists());

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), t);
    assert_eq!(
        resp.status,
        200,
        "body={}",
        String::from_utf8_lossy(&resp.body)
    );
    let val = parse_json(&resp);
    let runs = val["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "T1");
    assert_eq!(runs[0]["checks_recorded"], true);
    assert!(repo.join(".wt/T1.checks.json").exists());
}

#[test]
fn one_cleaned_run_does_not_hide_the_others() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    let base_sha = init_repo_with_commit(&repo);
    add_run_worktree(&repo, "T1");
    let t = now_secs();
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/t1.md"),
        "T1",
        &base_sha,
        t - 600,
    );
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/t2.md"),
        "T2",
        &base_sha,
        t - 300,
    );
    assert!(!repo.join(".wt/T2").exists());

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), t);
    assert_eq!(
        resp.status,
        200,
        "body={}",
        String::from_utf8_lossy(&resp.body)
    );
    let val = parse_json(&resp);
    let runs = val["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);

    let t1 = runs.iter().find(|r| r["id"] == "T1").unwrap();
    let t2 = runs.iter().find(|r| r["id"] == "T2").unwrap();
    assert_eq!(t1["checks_recorded"], true);
    assert_eq!(t2["checks_recorded"], false);
    assert!(repo.join(".wt/T1.checks.json").exists());
    assert!(!repo.join(".wt/T2.checks.json").exists());
}

#[test]
fn decision_errors() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let t = now_secs();
    write_file(
        &repo.join(".wt/T1.start.json"),
        &format!(r#"{{"id":"T1","started_at":{t},"surface":"s00000000000000aa"}}"#),
    );
    write_file(
        &repo.join(".wt/T1.json"),
        r#"{"outcome":"verified","seconds":10}"#,
    );
    let (surface, _) = make_surface(repo.clone(), Vec::new());

    let bad_action = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/T1/decision",
            &serde_json::json!({ "action": "ship_it" }),
        ),
        t,
    );
    assert_eq!(bad_action.status, 400);
    let bad_action_err = parse_json(&bad_action)["error"]
        .as_str()
        .unwrap()
        .to_string();
    for expected in ["accept", "send_back", "redo", "hold", "mark_read"] {
        assert!(
            bad_action_err.contains(expected),
            "error should list {expected}: {bad_action_err}"
        );
    }

    let direct_missing = blyte_cli::queue_actions::decide(
        &repo,
        "NOPE",
        blyte_cli::queue_actions::Action::Hold,
        Some("n"),
        t,
    )
    .unwrap_err();
    let missing_run = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/NOPE/decision",
            &serde_json::json!({ "action": "hold", "note": "n" }),
        ),
        t,
    );
    assert_eq!(missing_run.status, 400);
    assert_eq!(parse_json(&missing_run)["error"], direct_missing);

    let direct_no_note = blyte_cli::queue_actions::decide(
        &repo,
        "T1",
        blyte_cli::queue_actions::Action::SendBack,
        None,
        t,
    )
    .unwrap_err();
    let no_note = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/T1/decision",
            &serde_json::json!({ "action": "send_back" }),
        ),
        t,
    );
    assert_eq!(no_note.status, 400);
    assert_eq!(parse_json(&no_note)["error"], direct_no_note);
}

#[test]
fn send_back_reaches_the_conversation() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let t = now_secs();
    write_file(
        &repo.join(".wt/T1.start.json"),
        &format!(r#"{{"id":"T1","started_at":{t},"surface":"s00000000000000aa"}}"#),
    );
    write_file(
        &repo.join(".wt/T1.json"),
        r#"{"outcome":"verified","seconds":10}"#,
    );
    let (surface, calls) = make_surface(repo, vec![Ok(Vec::new())]);

    let resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/T1/decision",
            &serde_json::json!({ "action": "send_back", "note": "fix edge case" }),
        ),
        t,
    );
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let expected_msg = body["decision"]["conversation_message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(!expected_msg.is_empty());

    let deadline = Instant::now() + WAIT;
    let mut last_entries = Vec::new();
    loop {
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for session to go idle after send-back decision; last_entries={last_entries:?}",
            WAIT.as_secs()
        );
        let entries = surface.session.entries_after(0, Duration::from_millis(200));
        if entries
            .iter()
            .any(|e| matches!(e.body, EntryBody::Idle { .. }))
        {
            break;
        }
        last_entries = entries;
    }

    let recorded = calls.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].prompt, expected_msg);
}

#[test]
fn effort_and_model_errors() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let bad_effort = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/effort",
            &serde_json::json!({ "effort": "max" }),
        ),
        1_700_000_100,
    );
    assert_eq!(bad_effort.status, 400);
    let err = parse_json(&bad_effort)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        err.contains("effort must be low, medium or high"),
        "got: {err}"
    );

    let empty_model = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/model",
            &serde_json::json!({ "model": "" }),
        ),
        1_700_000_100,
    );
    assert_eq!(empty_model.status, 400);
    assert!(parse_json(&empty_model)["error"].is_string());
    assert_eq!(surface.session.info().model, "gemini-4-neon");
}

#[test]
fn wrong_method_and_unknown_path() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let wrong = route(
        &surface,
        &post_json(&surface, "/api/session", &serde_json::json!({})),
        1_700_000_100,
    );
    assert_eq!(wrong.status, 405);
    assert!(parse_json(&wrong)["error"].is_string());

    let nope = route(&surface, &get(&surface, "/api/nope", vec![]), 1_700_000_100);
    assert_eq!(nope.status, 404);
    assert!(parse_json(&nope)["error"].is_string());

    let unknown_diff = route(
        &surface,
        &get(&surface, "/api/runs/NOPE/diff", vec![]),
        1_700_000_100,
    );
    assert_eq!(unknown_diff.status, 404);
    assert!(parse_json(&unknown_diff)["error"].is_string());
}

#[test]
fn map_is_served() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-crate");
    init_git_repo(&repo);
    write_file(
        &repo.join("Cargo.toml"),
        "[package]\nname = \"demo-crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&repo.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n");
    let (surface, _) = make_surface(repo, Vec::new());

    let resp = route(&surface, &get(&surface, "/api/map", vec![]), 1_700_000_100);
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    let groups = val["groups"].as_array().unwrap();
    let units = val["units"].as_array().unwrap();
    assert!(!groups.is_empty(), "expected non-empty groups array: {val}");
    assert!(!units.is_empty(), "expected non-empty units array: {val}");
}

#[test]
fn surface_tests_start_blyte_without_model_keys() {
    let cmd = blyte_command();
    let envs: Vec<_> = cmd.get_envs().collect();
    for &name in HARNESS_ENV {
        assert!(
            envs.iter()
                .any(|(k, v)| *k == std::ffi::OsStr::new(name) && v.is_none()),
            "blyte_command() must remove {name}"
        );
    }
}

#[test]
fn terminal_flag_conflicts() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo-repo");
    init_repo_with_commit(&repo);
    let home = tempfile::tempdir().unwrap();

    let mut terminal_port = blyte_command()
        .args(["--terminal", "--port", "0"])
        .current_dir(&repo)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env_remove("BLYTE_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    terminal_port
        .stdin
        .take()
        .unwrap()
        .write_all(b"/exit\n")
        .unwrap();
    let terminal_port_out = terminal_port.wait_with_output().unwrap();
    assert!(
        terminal_port_out.status.success(),
        "expected --terminal --port 0 to succeed, stderr: {}",
        String::from_utf8_lossy(&terminal_port_out.stderr)
    );

    let prompt_conflict = blyte_command()
        .args(["--port", "1", "do something"])
        .env("HOME", home.path())
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!prompt_conflict.status.success());

    let subcmd_conflict = blyte_command()
        .args(["--no-open", "clean"])
        .env("HOME", home.path())
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!subcmd_conflict.status.success());

    let bad_days = blyte_command()
        .args(["--days", "32"])
        .env("HOME", home.path())
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(!bad_days.status.success());

    let help = blyte_command()
        .arg("--help")
        .env("HOME", home.path())
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .output()
        .unwrap();
    assert!(help.status.success());
    let help_text = String::from_utf8_lossy(&help.stdout);
    assert!(help_text.contains("surface"), "help should mention surface");
    assert!(
        help_text.contains("--terminal"),
        "help should mention --terminal"
    );
}

#[test]
fn the_terminal_flag_runs_the_terminal_session_on_piped_input() {
    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo-repo");
    init_repo_with_commit(&repo);
    let home = tempfile::tempdir().unwrap();
    let mut child = blyte_command()
        .arg("--terminal")
        .current_dir(&repo)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env_remove("BLYTE_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(b"/exit\n").unwrap();
    let output = child.wait_with_output().unwrap();
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("http://127.0.0.1:") && stdout.contains("#token="),
        "expected surface address in stdout, got: {stdout}"
    );
}

#[cfg(unix)]
#[test]
fn bare_blyte_starts_the_surface_without_a_terminal() {
    use std::io::{BufRead, BufReader};
    use std::sync::mpsc;

    struct ChildGuard(Option<std::process::Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let repo_dir = tempfile::tempdir().unwrap();
    let repo = repo_dir.path().join("demo-repo");
    let home = tempfile::tempdir().unwrap();
    init_repo_with_commit(&repo);

    let mut child = blyte_command()
        .args(["--foreground", "--no-open", "--port", "0"])
        .current_dir(&repo)
        .env("HOME", home.path())
        .env("XDG_CONFIG_HOME", home.path().join(".config"))
        .env_remove("BLYTE_STATE_DIR")
        .env_remove("XDG_STATE_HOME")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut guard = ChildGuard(Some(child));

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });

    let (tx, rx) = mpsc::channel::<String>();
    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines() {
            match line {
                Ok(line) => {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let start_deadline = Instant::now() + WAIT;
    let mut seen_stdout = Vec::new();
    let mut started = false;
    let mut exited_early = None;
    loop {
        let remaining = start_deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            break;
        }
        match rx.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(line) => {
                let is_ready = parse_surface_ready_line(&line).is_some();
                seen_stdout.push(line);
                if is_ready {
                    started = true;
                    break;
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(status) = guard.0.as_mut().unwrap().try_wait().unwrap() {
                    exited_early = Some(status);
                    guard.0 = None;
                    break;
                }
            }
        }
    }

    if !started {
        let status = match exited_early {
            Some(status) => status,
            None => {
                let mut child = guard.0.take().unwrap();
                match child.try_wait().unwrap() {
                    Some(status) => status,
                    None => {
                        let _ = child.kill();
                        child.wait().unwrap()
                    }
                }
            }
        };
        let stderr_text = stderr_handle.join().unwrap_or_default();
        drop(rx);
        let _ = stdout_handle.join();
        panic!(
            "surface did not print readiness line within {}s (status: {status:?})\nstdout:\n{}\nstderr:\n{stderr_text}",
            WAIT.as_secs(),
            seen_stdout.join("\n")
        );
    }

    assert!(
        !repo.join(".wt/surface.json").exists(),
        "legacy .wt/surface.json must not be created"
    );
    let records = list_records_in(&surfaces_dir(&repo)).unwrap().records;
    assert_eq!(
        records.len(),
        1,
        "expected one surface record after startup, got {records:?}"
    );
    let surface_file = surface_dir(&repo, &records[0].record.id).join("surface.json");
    assert!(
        surface_file.exists(),
        "expected {} to exist after surface startup",
        surface_file.display()
    );

    let pid = guard.0.as_ref().unwrap().id().to_string();
    let kill_status = Command::new("kill").args(["-TERM", &pid]).status().unwrap();
    assert!(
        kill_status.success(),
        "kill -TERM {pid} failed: {kill_status:?}"
    );

    let exit_deadline = Instant::now() + WAIT;
    let exit_status = loop {
        if let Some(status) = guard.0.as_mut().unwrap().try_wait().unwrap() {
            guard.0 = None;
            break Some(status);
        }
        if Instant::now() >= exit_deadline {
            break None;
        }
        std::thread::sleep(Duration::from_millis(25));
    };

    let Some(status) = exit_status else {
        let mut child = guard.0.take().unwrap();
        let _ = child.kill();
        let _ = child.wait();
        let stderr_text = stderr_handle.join().unwrap_or_default();
        while let Ok(line) = rx.try_recv() {
            seen_stdout.push(line);
        }
        drop(rx);
        let _ = stdout_handle.join();
        panic!(
            "surface did not exit within {}s of SIGTERM\nstdout:\n{}\nstderr:\n{stderr_text}",
            WAIT.as_secs(),
            seen_stdout.join("\n")
        );
    };

    let stderr_text = stderr_handle.join().unwrap_or_default();
    drop(rx);
    let _ = stdout_handle.join();

    assert!(
        status.success(),
        "expected surface to exit 0 after SIGTERM, got {status:?}\nstderr:\n{stderr_text}"
    );
    assert!(
        surface_file.exists(),
        "expected {} to remain on shutdown so surface can be resumed",
        surface_file.display()
    );
}

fn parse_surface_ready_line(line: &str) -> Option<(String, u16, String)> {
    let rest = line.trim().strip_prefix("blyte: surface ")?;
    let (name, url) = rest.split_once(" at ")?;
    let after_scheme = url.trim().strip_prefix("http://127.0.0.1:")?;
    let (port_str, token) = after_scheme.split_once("/#token=")?;
    let port: u16 = port_str.parse().ok()?;
    Some((name.to_string(), port, token.to_string()))
}

fn fetch_health(port: u16) -> serde_json::Value {
    let resp = send_http(
        port,
        &format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
    );
    assert!(
        resp.starts_with("HTTP/1.1 200"),
        "GET /api/health failed: {resp}"
    );
    http_json_body(&resp)
}

struct RunningSurface {
    name: String,
    port: u16,
    token: String,
    stop: Arc<AtomicBool>,
    out_buf: Arc<Mutex<Vec<u8>>>,
    err_buf: Arc<Mutex<Vec<u8>>>,
    handle: std::thread::JoinHandle<i32>,
}

fn start_stoppable_surface_with_args(
    repo: &Path,
    args: SurfaceArgs,
    model: Option<&str>,
) -> RunningSurface {
    let out_buf = Arc::new(Mutex::new(Vec::new()));
    let err_buf = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let repo_bg = repo.to_path_buf();
    let model_bg = model.map(str::to_string);
    let out_bg = Arc::clone(&out_buf);
    let err_bg = Arc::clone(&err_buf);
    let stop_bg = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let mut cfg = default_repl_config(repo_bg);
        if let Some(m) = model_bg {
            cfg.model = Some(m);
        }
        let mut out = SharedBuf(out_bg);
        let mut err = SharedBuf(err_bg);
        let mut opener = |_: &str| {};
        run_with_hooks(&args, cfg, &mut out, &mut err, &mut opener, stop_bg)
    });

    let deadline = Instant::now() + WAIT;
    let (name, port, token) = loop {
        let stdout = String::from_utf8_lossy(&out_buf.lock().unwrap()).into_owned();
        if let Some(parsed) = stdout.lines().find_map(parse_surface_ready_line) {
            break parsed;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for printed surface URL; stdout={stdout:?}; stderr={:?}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(5));
    };

    RunningSurface {
        name,
        port,
        token,
        stop,
        out_buf,
        err_buf,
        handle,
    }
}

#[test]
fn two_surfaces_in_same_checkout_run_independently() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("multi-repo");
    init_git_repo(&repo);

    let RunningSurface {
        name: name1,
        port: port1,
        token: token1,
        stop: stop1,
        handle: handle1,
        ..
    } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        None,
    );
    let RunningSurface {
        name: name2,
        port: port2,
        token: token2,
        stop: stop2,
        handle: handle2,
        ..
    } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        None,
    );

    assert_ne!(port1, port2);
    assert_ne!(token1, token2);
    assert_eq!(name1, "multi-repo");
    assert_eq!(name2, "multi-repo-2");

    let health1 = fetch_health(port1);
    let health2 = fetch_health(port2);
    let id1 = health1["surface_id"].as_str().unwrap().to_string();
    let id2 = health2["surface_id"].as_str().unwrap().to_string();
    assert_ne!(id1, id2);
    assert_eq!(health1["surface_name"].as_str(), Some("multi-repo"));
    assert_eq!(health2["surface_name"].as_str(), Some("multi-repo-2"));

    let surface_dirs: Vec<PathBuf> = std::fs::read_dir(surfaces_dir(&repo))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    assert_eq!(surface_dirs.len(), 2, "{surface_dirs:?}");

    let tok_path1 = surface_token_path_for_id(&id1).unwrap();
    let tok_path2 = surface_token_path_for_id(&id2).unwrap();
    assert!(tok_path1.exists());
    assert!(tok_path2.exists());
    assert_ne!(tok_path1, tok_path2);

    let cross1 = send_http(
        port1,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{port1}\r\n{TOKEN_HEADER}: {token2}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        cross1.starts_with("HTTP/1.1 403"),
        "token2 must be refused by surface1: {cross1}"
    );
    let cross2 = send_http(
        port2,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\n{TOKEN_HEADER}: {token1}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        cross2.starts_with("HTTP/1.1 403"),
        "token1 must be refused by surface2: {cross2}"
    );

    assert!(!repo.join(".wt/surface.json").exists());
    assert!(!repo.join(".wt/sessions").exists());

    stop1.store(true, Ordering::Relaxed);
    stop2.store(true, Ordering::Relaxed);
    assert_eq!(handle1.join().unwrap(), 0);
    assert_eq!(handle2.join().unwrap(), 0);
}

fn flip_last_hex_char(token: &str) -> String {
    let mut chars: Vec<char> = token.chars().collect();
    let last = chars.last_mut().unwrap();
    *last = if *last == '0' { '1' } else { '0' };
    chars.into_iter().collect()
}

fn send_http(port: u16, raw_req: &str) -> String {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream.write_all(raw_req.as_bytes()).unwrap();
    let mut raw_resp = String::new();
    stream.read_to_string(&mut raw_resp).unwrap();
    raw_resp
}

#[test]
fn post_endpoints_reject_missing_and_wrong_token() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let t = now_secs();
    write_file(
        &repo.join(".wt/T1.start.json"),
        &format!(r#"{{"id":"T1","started_at":{t},"surface":"s00000000000000aa"}}"#),
    );
    write_file(
        &repo.join(".wt/T1.json"),
        r#"{"outcome":"verified","seconds":10}"#,
    );
    let (surface, calls) = make_surface(repo.clone(), vec![Ok(Vec::new())]);
    let wrong = flip_last_hex_char(&surface.token);

    let msg_body = serde_json::json!({ "text": "hello" });
    for headers in [
        vec![],
        vec![(TOKEN_HEADER, "")],
        vec![(TOKEN_HEADER, wrong.as_str())],
        vec![(TOKEN_HEADER, &surface.token[..16])],
        vec![
            (TOKEN_HEADER, surface.token.as_str()),
            (TOKEN_HEADER, surface.token.as_str()),
        ],
    ] {
        let resp = route(
            &surface,
            &post_json_headers("/api/session/messages", &msg_body, headers),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }
    assert_eq!(surface.session.info().last_seq, 0);
    assert!(calls.lock().unwrap().is_empty());

    let effort_body = serde_json::json!({ "effort": "high" });
    for headers in [vec![], vec![(TOKEN_HEADER, wrong.as_str())]] {
        let resp = route(
            &surface,
            &post_json_headers("/api/session/effort", &effort_body, headers),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }
    assert_eq!(surface.session.info().effort, None);
    assert_eq!(surface.session.info().last_seq, 0);

    let model_body = serde_json::json!({ "model": "ollama/llama3" });
    for headers in [vec![], vec![(TOKEN_HEADER, wrong.as_str())]] {
        let resp = route(
            &surface,
            &post_json_headers("/api/session/model", &model_body, headers),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }
    assert_eq!(surface.session.info().model, "gemini-4-neon");
    assert_eq!(surface.session.info().last_seq, 0);

    let decision_body = serde_json::json!({ "action": "hold", "note": "wait" });
    for headers in [vec![], vec![(TOKEN_HEADER, wrong.as_str())]] {
        let resp = route(
            &surface,
            &post_json_headers("/api/runs/T1/decision", &decision_body, headers),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }
    assert!(!repo.join(".wt/T1.hold.json").exists());
    assert_eq!(surface.session.info().last_seq, 0);

    let changed_body = serde_json::json!({});
    for headers in [vec![], vec![(TOKEN_HEADER, wrong.as_str())]] {
        let resp = route(
            &surface,
            &post_json_headers("/api/runs/changed", &changed_body, headers),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }
    assert!(!surface.reconcile_requested.load(Ordering::Acquire));

    let ok_effort = route(
        &surface,
        &post_json_headers(
            "/api/session/effort",
            &effort_body,
            vec![("x-blyte-token", surface.token.as_str())],
        ),
        t,
    );
    assert_eq!(ok_effort.status, 200);
    assert_eq!(surface.session.info().effort.as_deref(), Some("high"));

    let ok_model_empty = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/model",
            &serde_json::json!({ "model": "" }),
        ),
        t,
    );
    assert_eq!(ok_model_empty.status, 400);
    assert_eq!(
        parse_json(&ok_model_empty)["error"].as_str(),
        Some("field model must not be empty")
    );

    let ok_decision = route(
        &surface,
        &post_json(&surface, "/api/runs/T1/decision", &decision_body),
        t,
    );
    assert_eq!(ok_decision.status, 200);
    assert!(repo.join(".wt/T1.hold.json").exists());

    let ok_msg = route(
        &surface,
        &post_json(&surface, "/api/session/messages", &msg_body),
        t,
    );
    assert_eq!(ok_msg.status, 200);
    assert!(parse_json(&ok_msg)["seq"].as_u64().unwrap() > 0);
}

#[test]
fn secret_never_leaks_and_origin_check_stays() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("leak-check-repo");
    init_git_repo(&repo);
    let (port, token, stop, handle) = start_stoppable_surface(&repo);
    assert_eq!(token.len(), 64);
    assert!(token
        .bytes()
        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));

    for path in ["/", "/api/health"] {
        let resp = send_http(
            port,
            &format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"),
        );
        assert!(
            resp.starts_with("HTTP/1.1 200"),
            "GET {path} failed: {resp}"
        );
        assert!(!resp.contains(&token), "secret leaked in GET {path}");
    }

    for path in ["/api/session", "/api/session/events?after=0", "/api/runs"] {
        let resp = send_http(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            resp.starts_with("HTTP/1.1 200"),
            "GET {path} failed: {resp}"
        );
        assert!(!resp.contains(&token), "secret leaked in GET {path}");
    }

    let body = r#"{"effort":"high"}"#;
    let missing_resp = send_http(
        port,
        &format!(
            "POST /api/session/effort HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(
        missing_resp.starts_with("HTTP/1.1 403"),
        "expected 403 without token, got: {missing_resp}"
    );

    let wrong = flip_last_hex_char(&token);
    let wrong_resp = send_http(
        port,
        &format!(
            "POST /api/session/effort HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{TOKEN_HEADER}: {wrong}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(
        wrong_resp.starts_with("HTTP/1.1 403"),
        "expected 403 with wrong token, got: {wrong_resp}"
    );

    let bad_origin_resp = send_http(
        port,
        &format!(
            "POST /api/session/effort HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(
        bad_origin_resp.starts_with("HTTP/1.1 403"),
        "expected 403 for bad Origin even with valid token, got: {bad_origin_resp}"
    );

    let ok_resp = send_http(
        port,
        &format!(
            "POST /api/session/effort HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        ),
    );
    assert!(
        ok_resp.starts_with("HTTP/1.1 200"),
        "expected 200 with valid token and origin, got: {ok_resp}"
    );

    for path in ["/api/session", "/api/session/events?after=0"] {
        let resp = send_http(
            port,
            &format!(
                "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(resp.starts_with("HTTP/1.1 200"));
        assert!(
            !resp.contains(&token),
            "secret leaked after POST in GET {path}"
        );
    }

    let wt_dir = repo.join(".wt");
    assert!(!wt_dir.join("surface.json").exists());
    assert!(!wt_dir.join("surface.token").exists());
    assert!(!wt_dir.join("sessions").exists());
    assert_eq!(
        list_records_in(&surfaces_dir(&repo)).unwrap().records.len(),
        1
    );
    assert_no_file_under_contains(&wt_dir, &token);

    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
}

#[test]
fn two_starts_give_different_secrets() {
    let d1 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("start-one");
    init_git_repo(&repo1);
    let (_port1, token1, stop1, handle1) = start_stoppable_surface(&repo1);

    let d2 = tempfile::tempdir().unwrap();
    let repo2 = d2.path().join("start-two");
    init_git_repo(&repo2);
    let (_port2, token2, stop2, handle2) = start_stoppable_surface(&repo2);

    assert_eq!(token1.len(), 64);
    assert_eq!(token2.len(), 64);
    assert_ne!(token1, token2);

    assert!(constant_time_eq(token1.as_bytes(), token1.as_bytes()));
    assert!(!constant_time_eq(token1.as_bytes(), token2.as_bytes()));
    assert!(!constant_time_eq(b"short", b"longer"));
    assert!(!constant_time_eq(b"longer", b"short"));
    assert!(constant_time_eq(b"", b""));

    stop1.store(true, Ordering::Relaxed);
    stop2.store(true, Ordering::Relaxed);
    assert_eq!(handle1.join().unwrap(), 0);
    assert_eq!(handle2.join().unwrap(), 0);
}

#[test]
fn approval_endpoint_answers_validates_and_requires_secret() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());
    let t = 1_700_000_200;

    let wrong = flip_last_hex_char(&surface.token);
    for headers in [vec![], vec![(TOKEN_HEADER, wrong.as_str())]] {
        let resp = route(
            &surface,
            &post_json_headers(
                "/api/session/approvals/approval-1",
                &serde_json::json!({ "answer": "yes" }),
                headers,
            ),
            t,
        );
        assert_eq!(resp.status, 403);
        assert!(parse_json(&resp)["error"].is_string());
    }

    let wrong_method = route(
        &surface,
        &get(&surface, "/api/session/approvals/approval-1", vec![]),
        t,
    );
    assert_eq!(wrong_method.status, 405);

    let unknown = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/approvals/unknown-id",
            &serde_json::json!({ "answer": "yes" }),
        ),
        t,
    );
    assert_eq!(unknown.status, 404);
    assert!(parse_json(&unknown)["error"].is_string());

    for bad_body in [
        serde_json::json!({}),
        serde_json::json!({ "answer": "maybe" }),
        serde_json::json!({ "answer": "YES" }),
        serde_json::json!({ "answer": true }),
        serde_json::json!({ "answer": "yes", "extra": 1 }),
        serde_json::json!("yes"),
    ] {
        let resp = route(
            &surface,
            &post_json(&surface, "/api/session/approvals/approval-1", &bad_body),
            t,
        );
        assert_eq!(resp.status, 400, "body={bad_body}");
        assert!(parse_json(&resp)["error"].is_string());
    }

    let invalid_json_req = Request {
        method: "POST".to_string(),
        path: "/api/session/approvals/approval-1".to_string(),
        query: Vec::new(),
        headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
        body: b"{not json".to_vec(),
    };
    let invalid_json_resp = route(&surface, &invalid_json_req, t);
    assert_eq!(invalid_json_resp.status, 400);

    let approver = surface.session.approver();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let cmd = "git push origin main && echo '<img src=x onerror=alert(1)>'";
    let reason = "push verified branch";
    let ask_thread = std::thread::spawn(move || {
        let _ = done_tx.send(approver.ask(cmd, reason));
    });

    let ev_deadline = Instant::now() + WAIT;
    let ev_json = loop {
        let ev_resp = route(
            &surface,
            &get(
                &surface,
                "/api/session/events",
                vec![("after", "0"), ("wait_ms", "2000")],
            ),
            t,
        );
        assert_eq!(ev_resp.status, 200);
        let parsed = parse_json(&ev_resp);
        if !parsed["entries"].as_array().unwrap().is_empty() {
            break parsed;
        }
        assert!(
            Instant::now() < ev_deadline,
            "timed out after {}s waiting for approval_requested entry; last_response={parsed}",
            WAIT.as_secs()
        );
    };
    let entries = ev_json["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["kind"], "approval_requested");
    assert_eq!(entries[0]["command"], cmd);
    assert_eq!(entries[0]["reason"], reason);
    let id = entries[0]["id"].as_str().unwrap().to_string();

    let unauth_answer = route(
        &surface,
        &post_json_headers(
            &format!("/api/session/approvals/{id}"),
            &serde_json::json!({ "answer": "yes" }),
            vec![],
        ),
        t,
    );
    assert_eq!(unauth_answer.status, 403);
    assert!(done_rx.recv_timeout(Duration::from_millis(20)).is_err());

    let ok_yes = route(
        &surface,
        &post_json(
            &surface,
            &format!("/api/session/approvals/{id}"),
            &serde_json::json!({ "answer": "yes" }),
        ),
        t,
    );
    assert_eq!(ok_yes.status, 200);
    assert_eq!(
        parse_json(&ok_yes),
        serde_json::json!({ "id": id, "answer": "yes", "seq": 2 })
    );
    assert_eq!(
        done_rx.recv_timeout(WAIT).unwrap_or_else(|e| panic!(
            "timed out after {}s waiting for approval 'yes' (id={id}): {e}; response={}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&ok_yes.body)
        )),
        blyte_agent::approval::Approval::Approved
    );
    ask_thread.join().unwrap();

    let conflict = route(
        &surface,
        &post_json(
            &surface,
            &format!("/api/session/approvals/{id}"),
            &serde_json::json!({ "answer": "no" }),
        ),
        t,
    );
    assert_eq!(conflict.status, 409);
    assert!(parse_json(&conflict)["error"].is_string());

    let ev_after = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("after", "1"), ("wait_ms", "0")],
        ),
        t,
    );
    assert_eq!(ev_after.status, 200);
    let ev_after_json = parse_json(&ev_after);
    let answered_entries = ev_after_json["entries"].as_array().unwrap();
    assert_eq!(answered_entries.len(), 1);
    assert_eq!(answered_entries[0]["kind"], "approval_answered");
    assert_eq!(answered_entries[0]["id"], id);
    assert_eq!(answered_entries[0]["command"], cmd);
    assert_eq!(answered_entries[0]["answer"], "yes");

    let approver2 = surface.session.approver();
    let (done2_tx, done2_rx) = std::sync::mpsc::channel();
    let ask_thread2 = std::thread::spawn(move || {
        let _ = done2_tx.send(approver2.ask("curl https://example.com", "fetch"));
    });

    let ev2_deadline = Instant::now() + WAIT;
    let ev2_json = loop {
        let ev2_resp = route(
            &surface,
            &get(
                &surface,
                "/api/session/events",
                vec![("after", "2"), ("wait_ms", "2000")],
            ),
            t,
        );
        assert_eq!(ev2_resp.status, 200);
        let parsed = parse_json(&ev2_resp);
        if !parsed["entries"].as_array().unwrap().is_empty() {
            break parsed;
        }
        assert!(
            Instant::now() < ev2_deadline,
            "timed out after {}s waiting for second approval_requested entry; last_response={parsed}",
            WAIT.as_secs()
        );
    };
    let id2 = ev2_json["entries"][0]["id"].as_str().unwrap().to_string();

    let ok_no = route(
        &surface,
        &post_json(
            &surface,
            &format!("/api/session/approvals/{id2}"),
            &serde_json::json!({ "answer": "no" }),
        ),
        t,
    );
    assert_eq!(ok_no.status, 200);
    assert_eq!(
        done2_rx.recv_timeout(WAIT).unwrap_or_else(|e| panic!(
            "timed out after {}s waiting for approval 'no' (id={id2}): {e}; response={}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&ok_no.body)
        )),
        blyte_agent::approval::Approval::Denied
    );
    ask_thread2.join().unwrap();
}

fn start_stoppable_surface(
    repo: &Path,
) -> (u16, String, Arc<AtomicBool>, std::thread::JoinHandle<i32>) {
    let running = start_stoppable_surface_with_args(
        repo,
        SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        None,
    );
    (running.port, running.token, running.stop, running.handle)
}

#[test]
fn every_api_get_rejects_a_missing_or_wrong_token() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-crate");
    init_git_repo(&repo);
    write_file(
        &repo.join("Cargo.toml"),
        "[package]\nname = \"demo-crate\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
    );
    write_file(&repo.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n");
    write_file(&repo.join("README.md"), "hello\n");
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let base_sha = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    let t = now_secs();
    add_run_worktree(&repo, "T1");
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/t1.md"),
        "T1",
        &base_sha,
        t - 600,
    );

    let (surface, _) = make_surface(repo, Vec::new());
    let wrong = flip_last_hex_char(&surface.token);
    let routes = authenticated_api_get_routes();
    assert!(!routes.is_empty());

    for pattern in routes {
        let path = pattern.replace("{id}", "T1");
        let query = if pattern == "/api/session/events" {
            vec![("after", "0"), ("wait_ms", "0")]
        } else if pattern == "/api/git/diff" {
            vec![("path", "README.md")]
        } else {
            vec![]
        };

        let missing = route(&surface, &get_headers(&path, query.clone(), vec![]), t);
        assert_eq!(
            missing.status, 403,
            "GET {path} without token must return 403, got {}",
            missing.status
        );
        assert!(parse_json(&missing)["error"].is_string());

        let bad = route(
            &surface,
            &get_headers(&path, query.clone(), vec![(TOKEN_HEADER, wrong.as_str())]),
            t,
        );
        assert_eq!(
            bad.status, 403,
            "GET {path} with wrong token must return 403, got {}",
            bad.status
        );
        assert!(parse_json(&bad)["error"].is_string());

        let ok = route(&surface, &get(&surface, &path, query), t);
        if pattern == "/api/models" {
            assert!(
                (200..300).contains(&ok.status) || ok.status == 502,
                "GET {path} with right token returned unexpected status {}",
                ok.status
            );
        } else if pattern == "/api/usage" {
            assert!(
                (200..300).contains(&ok.status) || ok.status == 404,
                "GET {path} with right token returned unexpected status {}",
                ok.status
            );
        } else {
            assert!(
                (200..300).contains(&ok.status),
                "GET {path} with right token must return 2xx, got {} ({})",
                ok.status,
                String::from_utf8_lossy(&ok.body)
            );
        }
    }

    for public_path in ["/", "/index.html", "/favicon.svg", "/fonts/archivo.woff2"] {
        let resp = route(&surface, &get_headers(public_path, vec![], vec![]), t);
        assert_eq!(
            resp.status, 200,
            "GET {public_path} must remain unauthenticated, got {}",
            resp.status
        );
    }
}

#[test]
fn health_answers_without_a_token_and_gives_surface_and_session_ids() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let resp = route(
        &surface,
        &get_headers("/api/health", vec![], vec![]),
        1_700_000_100,
    );
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    let obj = val.as_object().unwrap();
    let keys: BTreeSet<&str> = obj.keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        BTreeSet::from(["session_id", "surface_id", "surface_name"])
    );
    assert_eq!(obj["session_id"], surface.session_id);
    assert_eq!(obj["surface_id"], surface.surface_id);
    assert_eq!(obj["surface_name"], surface.surface_name);

    let post_unauth = route(
        &surface,
        &post_json_headers("/api/health", &serde_json::json!({}), vec![]),
        1_700_000_100,
    );
    assert_eq!(post_unauth.status, 403);

    let post_auth = route(
        &surface,
        &post_json(&surface, "/api/health", &serde_json::json!({})),
        1_700_000_100,
    );
    assert_eq!(post_auth.status, 405);
}

#[test]
fn duplicate_name_while_running_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("dup-name-repo");
    init_git_repo(&repo);

    let RunningSurface { stop, handle, .. } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            name: Some("x".to_string()),
            ..Default::default()
        },
        None,
    );

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let mut opener = |_: &str| {};
    let code2 = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            name: Some("x".to_string()),
            ..Default::default()
        },
        default_repl_config(repo.clone()),
        &mut out2,
        &mut err2,
        &mut opener,
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(code2, 1);
    let err2_str = String::from_utf8(err2).unwrap();
    assert!(
        err2_str.contains("already named x"),
        "expected 'already named x', got: {err2_str}"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
}

#[test]
fn token_file_is_private_and_removed_on_shutdown() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("token-file-repo");
    init_git_repo(&repo);

    let (port, token, stop, handle) = start_stoppable_surface(&repo);

    let health = fetch_health(port);
    let surface_id = health["surface_id"].as_str().unwrap().to_string();
    let token_path = surface_token_path_for_id(&surface_id).unwrap();
    let surface_path = surface_dir(&repo, &surface_id).join("surface.json");
    let entries_file = surface_dir(&repo, &surface_id).join("entries.jsonl");
    assert!(
        !repo.join(".wt/surface.json").exists(),
        ".wt/surface.json must not be created"
    );
    assert!(
        !repo.join(".wt/surface.token").exists(),
        ".wt/surface.token must not be created"
    );
    assert!(
        !repo.join(".wt/sessions").exists(),
        ".wt/sessions must not be created"
    );
    assert!(
        token_path.exists(),
        "expected {} to exist",
        token_path.display()
    );
    assert!(surface_path.exists());
    assert!(entries_file.exists());

    let stored_token = std::fs::read_to_string(&token_path).unwrap();
    assert_eq!(stored_token.trim(), token);

    let surface_json = std::fs::read_to_string(&surface_path).unwrap();
    assert!(!surface_json.contains(&token));

    #[cfg(unix)]
    {
        let mode = std::fs::metadata(&token_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "expected mode 0600, got {:o}", mode);
        let dir_mode = std::fs::metadata(token_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(
            dir_mode, 0o700,
            "expected dir mode 0700, got {:o}",
            dir_mode
        );
    }

    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);

    assert!(
        !token_path.exists(),
        "expected {} to be deleted on shutdown",
        token_path.display()
    );
    assert!(
        surface_path.exists(),
        "expected {} to remain on shutdown",
        surface_path.display()
    );
    assert!(
        entries_file.exists(),
        "expected {} to remain on shutdown",
        entries_file.display()
    );
}

#[test]
fn resume_while_running_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("resume-running-repo");
    init_git_repo(&repo);

    let RunningSurface {
        name, stop, handle, ..
    } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            name: Some("alpha".to_string()),
            ..Default::default()
        },
        None,
    );
    assert_eq!(name, "alpha");

    let mut out2 = Vec::new();
    let mut err2 = Vec::new();
    let mut opener = |_: &str| {};
    let code2 = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            resume: Some("alpha".to_string()),
            ..Default::default()
        },
        default_repl_config(repo.clone()),
        &mut out2,
        &mut err2,
        &mut opener,
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(code2, 1);
    let err2_str = String::from_utf8(err2).unwrap();
    assert!(
        err2_str.contains("already running"),
        "expected 'already running', got: {err2_str}"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
}

#[test]
fn resume_missing_name_is_refused() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("resume-missing-repo");
    init_git_repo(&repo);

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut opener = |_: &str| {};
    let code = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            resume: Some("nosuch".to_string()),
            ..Default::default()
        },
        default_repl_config(repo),
        &mut out,
        &mut err,
        &mut opener,
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(code, 1);
    let err_str = String::from_utf8(err).unwrap();
    assert!(
        err_str.contains("no stopped surface named nosuch"),
        "expected 'no stopped surface named nosuch', got: {err_str}"
    );
}

#[test]
fn linked_worktree_uses_main_checkout() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("main-repo");
    init_repo_with_commit(&repo);
    let linked = d.path().join("linked-wt");
    assert!(Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "wt-branch",
            linked.to_str().unwrap(),
        ])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let RunningSurface {
        name,
        port,
        stop,
        err_buf,
        handle,
        ..
    } = start_stoppable_surface_with_args(
        &linked,
        SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        None,
    );
    assert_eq!(name, "main-repo");

    let health = fetch_health(port);
    let surface_id = health["surface_id"].as_str().unwrap().to_string();
    let err_str = String::from_utf8(err_buf.lock().unwrap().clone()).unwrap();
    assert!(
        err_str.contains("linked worktree"),
        "expected 'linked worktree' on stderr, got: {err_str}"
    );
    assert!(
        surface_dir(&repo, &surface_id)
            .join("surface.json")
            .exists(),
        "expected surface record under main checkout"
    );
    assert!(
        !linked.join(".wt").exists(),
        "linked worktree must not get a .wt directory"
    );

    stop.store(true, Ordering::Relaxed);
    assert_eq!(handle.join().unwrap(), 0);
}

#[test]
fn bound_port_returns_error() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("bound-port-repo");
    init_git_repo(&repo);

    let occupied = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = occupied.local_addr().unwrap().port();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut opener = |_: &str| {};
    let code = run_with_hooks(
        &SurfaceArgs {
            port: busy_port,
            no_open: true,
            ..Default::default()
        },
        default_repl_config(repo),
        &mut out,
        &mut err,
        &mut opener,
        Arc::new(AtomicBool::new(false)),
    );
    drop(occupied);

    assert_eq!(code, 1);
    let err_str = String::from_utf8(err).unwrap();
    assert!(
        err_str.contains("failed to bind"),
        "expected 'failed to bind', got: {err_str}"
    );
}

fn http_json_body(raw_resp: &str) -> serde_json::Value {
    let (_, body) = raw_resp
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("invalid HTTP response: {raw_resp}"));
    serde_json::from_str(body).unwrap_or_else(|e| panic!("invalid JSON body ({e}): {body}"))
}

#[test]
fn events_survive_a_restart() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("restart-events-repo");
    init_git_repo(&repo);

    let RunningSurface {
        name: name1,
        port: port1,
        token: token1,
        stop: stop1,
        out_buf: out_buf1,
        err_buf: err_buf1,
        handle: handle1,
    } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        Some("unknown-model-for-test"),
    );
    let health1 = fetch_health(port1);
    let id1 = health1["surface_id"].as_str().unwrap().to_string();

    let msg_body = r#"{"text":"hello before restart"}"#;
    let post_resp = send_http(
        port1,
        &format!(
            "POST /api/session/messages HTTP/1.1\r\nHost: 127.0.0.1:{port1}\r\nOrigin: http://127.0.0.1:{port1}\r\n{TOKEN_HEADER}: {token1}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{msg_body}",
            msg_body.len()
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 200"),
        "POST /api/session/messages failed: {post_resp}"
    );

    let deadline = Instant::now() + WAIT;
    let before_entries = loop {
        let events_resp = send_http(
            port1,
            &format!(
                "GET /api/session/events?after=0 HTTP/1.1\r\nHost: 127.0.0.1:{port1}\r\n{TOKEN_HEADER}: {token1}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            events_resp.starts_with("HTTP/1.1 200"),
            "GET /api/session/events failed: {events_resp}"
        );
        let parsed = http_json_body(&events_resp);
        let entries = parsed["entries"].as_array().unwrap().clone();
        if entries.iter().any(|e| e["kind"] == "idle") {
            break entries;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for idle entry before restart; last_response={events_resp:?}; stdout={:?}; stderr={:?}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&out_buf1.lock().unwrap()),
            String::from_utf8_lossy(&err_buf1.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        before_entries
            .iter()
            .any(|e| e["kind"] == "user_message" && e["text"] == "hello before restart"),
        "expected user_message before restart, got: {before_entries:?}"
    );
    assert!(surface_dir(&repo, &id1).join("entries.jsonl").exists());
    assert!(!repo.join(".wt/sessions").exists());

    stop1.store(true, Ordering::Relaxed);
    assert_eq!(handle1.join().unwrap(), 0);

    let RunningSurface {
        name: name2,
        port: port2,
        token: token2,
        stop: stop2,
        handle: handle2,
        ..
    } = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            resume: Some(name1.clone()),
            ..Default::default()
        },
        Some("unknown-model-for-test"),
    );
    assert_eq!(name2, name1);
    let health2 = fetch_health(port2);
    assert_eq!(health2["surface_id"].as_str(), Some(id1.as_str()));
    assert_eq!(health2["surface_name"].as_str(), Some(name1.as_str()));

    let events2_resp = send_http(
        port2,
        &format!(
            "GET /api/session/events?after=0 HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\n{TOKEN_HEADER}: {token2}\r\nConnection: close\r\n\r\n"
        ),
    );
    assert!(
        events2_resp.starts_with("HTTP/1.1 200"),
        "GET /api/session/events after restart failed: {events2_resp}"
    );
    let parsed2 = http_json_body(&events2_resp);
    let after_entries = parsed2["entries"].as_array().unwrap();
    assert_eq!(after_entries.len(), before_entries.len() + 1);
    assert_eq!(&after_entries[..before_entries.len()], &before_entries[..]);

    let notice = after_entries.last().unwrap();
    let expected_seq = before_entries.last().unwrap()["seq"].as_u64().unwrap() + 1;
    assert_eq!(notice["seq"].as_u64(), Some(expected_seq));
    assert_eq!(notice["kind"].as_str(), Some("error"));
    assert_eq!(
        notice["message"].as_str(),
        Some(
            "blyte restarted: the entries above are from before; the model does not remember them"
        )
    );

    stop2.store(true, Ordering::Relaxed);
    assert_eq!(handle2.join().unwrap(), 0);
}

#[test]
fn runs_changed_needs_the_token() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("changed-token-repo");
    init_git_repo(&repo);
    let t = now_secs();
    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    let wrong = flip_last_hex_char(&surface.token);

    let missing = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/runs/changed".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
        t,
    );
    assert_eq!(missing.status, 403);
    assert!(!surface.reconcile_requested.load(Ordering::Acquire));

    let bad = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/runs/changed".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), wrong)],
            body: Vec::new(),
        },
        t,
    );
    assert_eq!(bad.status, 403);
    assert!(!surface.reconcile_requested.load(Ordering::Acquire));

    let ok = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/runs/changed".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: Vec::new(),
        },
        t,
    );
    assert_eq!(ok.status, 202);
    assert_eq!(parse_json(&ok), serde_json::json!({}));
    assert!(surface.reconcile_requested.load(Ordering::Acquire));

    let wrong_method = route(&surface, &get(&surface, "/api/runs/changed", vec![]), t);
    assert_eq!(wrong_method.status, 405);
}

#[test]
fn the_safety_net_interval_is_30_seconds() {
    assert_eq!(RECONCILE_SAFETY_NET_INTERVAL, Duration::from_secs(30));
}

#[test]
fn a_runs_changed_post_combines_without_waiting_for_the_timer() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("changed-combine-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");

    let now = now_secs();
    let surface_id = new_surface_id().unwrap();
    write_record_in(
        &surface_dir(&repo, &surface_id),
        &SurfaceRecord {
            id: surface_id.clone(),
            name: "changed-combine-repo".to_string(),
            pid: 0,
            port: 0,
            session_id: "sess-init".to_string(),
            started_at: now,
        },
    )
    .unwrap();
    write_file(
        &repo.join(".wt/S0.start.json"),
        &format!(
            r#"{{"id":"S0","pid":999999,"started_at":{now},"base_sha":"{base_sha}","task_file":".wt/tasks/S0.md","research":false,"request":"req-init","surface":"{surface_id}"}}"#
        ),
    );
    write_file(
        &repo.join(".wt/S0.json"),
        r#"{"id":"S0","outcome":"verified","turns":1,"seconds":1,"final_message":"init"}"#,
    );
    write_file(
        &repo.join(".wt/S0.checks.json"),
        r#"{"flags":[],"fallbacks":[]}"#,
    );
    write_file(
        &repo.join(".wt/S0.hold.json"),
        &format!(r#"{{"note":"sentinel","ts":{now}}}"#),
    );

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            resume: Some(surface_id.clone()),
            ..Default::default()
        },
        None,
    );

    let sentinel_reported = repo.join(".wt/S0.reported.json");
    let init_deadline = Instant::now() + WAIT;
    while !sentinel_reported.is_file() {
        assert!(
            Instant::now() < init_deadline,
            "timed out after {}s waiting for initial reconcile pass to report sentinel run S0; stdout={:?}; stderr={:?}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&running.out_buf.lock().unwrap()),
            String::from_utf8_lossy(&running.err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let wt_run = repo.join(".wt/NC1");
    std::fs::create_dir_all(repo.join(".wt")).unwrap();
    assert!(Command::new("git")
        .args(["worktree", "add", "-q", "-b", "wip/NC1"])
        .arg(&wt_run)
        .arg(&base_sha)
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    write_file(&wt_run.join("notify.txt"), "notified\n");
    assert!(Command::new("git")
        .args(["add", "notify.txt"])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "feat: notify"])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(&wt_run)
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let now = now_secs();
    write_file(
        &repo.join(".wt/NC1.start.json"),
        &format!(
            r#"{{"id":"NC1","pid":999999,"started_at":{now},"base_sha":"{base_sha}","task_file":".wt/tasks/NC1.md","research":false,"request":"req-notify","surface":"{surface_id}"}}"#
        ),
    );
    write_file(
        &repo.join(".wt/NC1.report.json"),
        r#"{"outcome":"verified","turns":2}"#,
    );
    write_file(
        &repo.join(".wt/NC1.json"),
        r#"{"id":"NC1","outcome":"verified","branch":"wip/NC1","turns":2,"seconds":5,"cost_usd":0.01,"final_message":"done"}"#,
    );
    write_file(
        &repo.join(".wt/NC1.checks.json"),
        r#"{"flags":[],"fallbacks":[]}"#,
    );

    let rec_path = repo.join(".wt/combined/req-notify.json");
    std::thread::sleep(Duration::from_millis(150));
    assert!(
        !rec_path.exists(),
        "run should not have been combined before POST /api/runs/changed"
    );

    let post_resp = send_http(
        running.port,
        &format!(
            "POST /api/runs/changed HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            running.port, running.token
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 202"),
        "expected 202 from POST /api/runs/changed, got: {post_resp}"
    );
    assert_eq!(http_json_body(&post_resp), serde_json::json!({}));

    let deadline = Instant::now() + WAIT;
    while !rec_path.is_file() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    let stdout_seen = String::from_utf8_lossy(&running.out_buf.lock().unwrap()).into_owned();
    let stderr_seen = String::from_utf8_lossy(&running.err_buf.lock().unwrap()).into_owned();
    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);

    assert!(
        rec_path.is_file(),
        "expected {} to exist within {} s after POST /api/runs/changed; post_resp={post_resp:?}; stdout={stdout_seen:?}; stderr={stderr_seen:?}",
        rec_path.display(),
        WAIT.as_secs()
    );
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!(rec["state"].as_str(), Some("combined"));
    assert_eq!(rec["branch"].as_str(), Some("blyte/req-notify"));
}

struct BlockingRunner {
    entered: std::sync::mpsc::SyncSender<()>,
    release: std::sync::mpsc::Receiver<()>,
}

struct BlockingHandle {
    entered: std::sync::mpsc::Receiver<()>,
    release: std::sync::mpsc::SyncSender<()>,
}

impl BlockingRunner {
    fn new() -> (Self, BlockingHandle) {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        (
            Self {
                entered: entered_tx,
                release: release_rx,
            },
            BlockingHandle {
                entered: entered_rx,
                release: release_tx,
            },
        )
    }
}

impl PromptRunner for BlockingRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let _ = self.entered.send(());
        let _ = self.release.recv();
        Ok(())
    }
}

fn make_busy_surface(root: PathBuf) -> (Surface, BlockingHandle) {
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap()
        .to_string();
    let (runner, handle) = BlockingRunner::new();
    let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
    let mcp = Arc::new(blyte_cli::mcp::McpManager::empty_in(&root));
    let surface = Surface {
        surface_id: "s00000000000000aa".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-test-busy".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };
    surface.session.submit("hold", Vec::new()).unwrap();
    handle.entered.recv_timeout(WAIT).unwrap_or_else(|e| {
        panic!(
            "timed out after {}s waiting for blocking runner to enter turn: {e}; session_info={:?}",
            WAIT.as_secs(),
            surface.session.info()
        )
    });
    (surface, handle)
}

fn create_verified_request_run(
    repo: &Path,
    base_sha: &str,
    id: &str,
    request: &str,
    file_name: &str,
    content: &str,
    started_at: u64,
) {
    let wt_run = repo.join(".wt").join(id);
    std::fs::create_dir_all(repo.join(".wt")).unwrap();
    let branch = format!("wip/{id}");
    assert!(Command::new("git")
        .args(["worktree", "add", "-q", "-b", &branch])
        .arg(&wt_run)
        .arg(base_sha)
        .current_dir(repo)
        .status()
        .unwrap()
        .success());
    write_file(&wt_run.join(file_name), content);
    assert!(Command::new("git")
        .args(["add", file_name])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", &format!("feat: {id}")])
        .current_dir(&wt_run)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(&wt_run)
        .current_dir(repo)
        .status()
        .unwrap()
        .success());

    write_file(
        &repo.join(format!(".wt/tasks/{id}.md")),
        &format!("# Task {id}\n"),
    );
    write_file(
        &repo.join(format!(".wt/{id}.start.json")),
        &format!(
            r#"{{"id":"{id}","pid":999999,"started_at":{started_at},"base_sha":"{base_sha}","task_file":".wt/tasks/{id}.md","research":false,"request":"{request}","surface":"s00000000000000aa"}}"#
        ),
    );
    write_file(
        &repo.join(format!(".wt/{id}.report.json")),
        r#"{"outcome":"verified","turns":2}"#,
    );
    write_file(
        &repo.join(format!(".wt/{id}.json")),
        &format!(
            r#"{{"id":"{id}","outcome":"verified","branch":"{branch}","turns":2,"seconds":5,"cost_usd":0.01,"final_message":"done"}}"#
        ),
    );
    write_file(
        &repo.join(format!(".wt/{id}.checks.json")),
        r#"{"flags":[],"fallbacks":[]}"#,
    );
}

fn add_commit_to_run_branch(repo: &Path, id: &str, file_name: &str, content: &str) {
    let wt_tmp = repo.join(".wt").join(format!("{id}-amend"));
    let branch = format!("wip/{id}");
    assert!(Command::new("git")
        .args(["worktree", "add", "-q"])
        .arg(&wt_tmp)
        .arg(&branch)
        .current_dir(repo)
        .status()
        .unwrap()
        .success());
    write_file(&wt_tmp.join(file_name), content);
    assert!(Command::new("git")
        .args(["add", file_name])
        .current_dir(&wt_tmp)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", &format!("fix: update {id}")])
        .current_dir(&wt_tmp)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(&wt_tmp)
        .current_dir(repo)
        .status()
        .unwrap()
        .success());
}

#[test]
fn a_combined_run_without_a_verdict_is_marked_combined() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("combined-marked-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "CM1", "req-cm", "cm1.txt", "one\n", now);

    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&surface, "req-cm").unwrap());
    surface.requests.wait_for_idle("req-cm");

    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 1);
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "CM1");
    assert_eq!(runs[0]["combined"], true);
    assert!(runs[0]["verdict"].is_null());
    let combined = blyte_cli::requests::combined_run_ids(
        &repo,
        &[("CM1", Some("req-cm")), ("OTHER", Some("req-cm"))],
    )
    .unwrap();
    assert!(combined.contains("CM1"));
    assert!(!combined.contains("OTHER"));
    assert!(
        blyte_cli::requests::combined_run_ids(&repo, &[("CM1", None)])
            .unwrap()
            .is_empty()
    );
}

#[test]
fn a_run_whose_request_is_not_combined_is_not_marked() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("uncombined-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "UC1", "req-uc", "uc1.txt", "one\n", now);

    let (surface, handle) = make_busy_surface(repo.clone());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 1);
    let _ = handle.release.send(());

    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "UC1");
    assert_eq!(runs[0]["combined"], false);
    assert!(!repo.join(".wt/combined/req-uc.json").exists());
}

#[test]
fn a_run_changed_after_the_combine_is_not_marked() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("stale-combine-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "SC1", "req-sc", "sc1.txt", "v1\n", now);

    let (combine_surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&combine_surface, "req-sc").unwrap());
    combine_surface.requests.wait_for_idle("req-sc");

    add_commit_to_run_branch(&repo, "SC1", "sc1.txt", "v2\n");

    let (surface, handle) = make_busy_surface(repo.clone());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 2);
    let _ = handle.release.send(());

    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "SC1");
    assert_eq!(runs[0]["combined"], false);
}

#[test]
fn a_run_in_a_failed_combine_is_not_marked() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("failed-combine-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"false\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "FC1", "req-fc", "fc1.txt", "one\n", now);

    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&surface, "req-fc").unwrap());
    surface.requests.wait_for_idle("req-fc");

    let rec_path = repo.join(".wt/combined/req-fc.json");
    let rec: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
    assert_eq!(rec["state"].as_str(), Some("check_failed"));

    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 1);
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "FC1");
    assert_eq!(runs[0]["combined"], false);
}

#[test]
fn an_unreadable_combine_record_is_a_500_naming_the_file() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("bad-combine-record-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "BR1", "req-bad", "br1.txt", "one\n", now);

    let bad_path = repo.join(".wt/combined/req-bad.json");
    write_file(&bad_path, "{not valid json");

    let (surface, handle) = make_busy_surface(repo.clone());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 1);
    let _ = handle.release.send(());

    assert_eq!(resp.status, 500);
    let body = String::from_utf8_lossy(&resp.body);
    assert!(
        body.contains(&bad_path.display().to_string()),
        "expected 500 body to name {}, got: {body}",
        bad_path.display()
    );
}

#[test]
fn a_combined_run_whose_branch_was_removed_is_still_marked() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("removed-branch-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "RB1", "req-rb", "rb1.txt", "one\n", now);

    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&surface, "req-rb").unwrap());
    surface.requests.wait_for_idle("req-rb");

    assert!(Command::new("git")
        .args(["branch", "-D", "wip/RB1"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 1);
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "RB1");
    assert_eq!(runs[0]["combined"], true);
}

#[test]
fn a_new_run_in_a_combined_request_does_not_break_the_runs_list() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("new-run-in-combined-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "NR1", "req-nr", "nr1.txt", "one\n", now);

    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&surface, "req-nr").unwrap());
    surface.requests.wait_for_idle("req-nr");

    write_file(&repo.join(".wt/tasks/NR2.md"), "# Task NR2\n");
    write_file(
        &repo.join(".wt/NR2.start.json"),
        &format!(
            r#"{{"id":"NR2","pid":{},"started_at":{},"base_sha":"{base_sha}","task_file":".wt/tasks/NR2.md","research":false,"request":"req-nr","surface":"s00000000000000aa"}}"#,
            std::process::id(),
            now + 1
        ),
    );

    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 2);
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0]["id"], "NR1");
    assert_eq!(runs[0]["combined"], true);
}

#[test]
fn a_second_finished_run_not_in_the_record_is_not_marked() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("second-run-unrecorded-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "SR1", "req-sr", "sr1.txt", "one\n", now);

    let (combine_surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&combine_surface, "req-sr").unwrap());
    combine_surface.requests.wait_for_idle("req-sr");

    create_verified_request_run(
        &repo,
        &base_sha,
        "SR2",
        "req-sr",
        "sr2.txt",
        "two\n",
        now + 1,
    );

    let (surface, handle) = make_busy_surface(repo.clone());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), now + 2);
    let _ = handle.release.send(());

    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let runs = body["runs"].as_array().unwrap();
    assert_eq!(runs.len(), 2);
    let sr1 = runs.iter().find(|r| r["id"] == "SR1").unwrap();
    let sr2 = runs.iter().find(|r| r["id"] == "SR2").unwrap();
    assert_eq!(sr1["combined"], true);
    assert_eq!(sr2["combined"], false);
}

#[test]
fn polling_a_done_request_records_no_session_error_and_refuses_push_and_pr() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("done-request-serve-repo");
    let base_sha = init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n");
    let now = now_secs();
    create_verified_request_run(&repo, &base_sha, "DR1", "req-done", "dr1.txt", "one\n", now);

    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    assert!(blyte_cli::requests::maybe_combine(&surface, "req-done").unwrap());
    surface.requests.wait_for_idle("req-done");

    assert!(Command::new("git")
        .args(["branch", "-D", "wip/DR1"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let poll1 = route(&surface, &get(&surface, "/api/requests", vec![]), now + 1);
    assert_eq!(poll1.status, 200);
    let body1 = parse_json(&poll1);
    assert_eq!(body1[0]["request"], "req-done");
    assert_eq!(body1[0]["state"], "done");
    assert!(body1[0]["error"].is_null());

    let poll2 = route(&surface, &get(&surface, "/api/requests", vec![]), now + 2);
    assert_eq!(poll2.status, 200);
    let body2 = parse_json(&poll2);
    assert_eq!(body2[0]["request"], "req-done");
    assert_eq!(body2[0]["state"], "done");
    assert!(body2[0]["error"].is_null());

    let runs_poll = route(&surface, &get(&surface, "/api/runs", vec![]), now + 3);
    assert_eq!(runs_poll.status, 200);

    let events_resp = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("after", "0")]),
        now + 4,
    );
    assert_eq!(events_resp.status, 200);
    let events = parse_json(&events_resp);
    let error_entries: Vec<&serde_json::Value> = events["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "error")
        .collect();
    assert!(
        error_entries.is_empty(),
        "expected no session errors, got: {error_entries:?}"
    );

    let push_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/requests/req-done/push",
            &serde_json::json!({}),
        ),
        now + 5,
    );
    assert_eq!(push_resp.status, 409);
    let push_body = String::from_utf8_lossy(&push_resp.body);
    assert!(
        push_body.contains("already merged and removed"),
        "push body: {push_body}"
    );

    let pr_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/requests/req-done/pull-request",
            &serde_json::json!({"title": "feat: PR title", "body": "PR body"}),
        ),
        now + 6,
    );
    assert_eq!(pr_resp.status, 409);
    let pr_body = String::from_utf8_lossy(&pr_resp.body);
    assert!(
        pr_body.contains("already merged and removed"),
        "pr body: {pr_body}"
    );
}

#[test]
fn api_runs_lists_only_owned_runs() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("owned-runs-repo");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();

    add_run_worktree(&repo, "RAA");
    add_run_worktree(&repo, "RBB");
    add_run_worktree(&repo, "RNULL");

    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/raa.md"),
        "RAA",
        &base_sha,
        t - 60,
    );
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rbb.md"),
        "RBB",
        &base_sha,
        t - 50,
    );
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rnull.md"),
        "RNULL",
        &base_sha,
        t - 40,
    );
    write_file(
        &repo.join(".wt/RBB.start.json"),
        &format!(
            r#"{{"id":"RBB","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":"s00000000000000bb"}}"#,
            t - 50,
            d.path().join("tasks/rbb.md").display()
        ),
    );
    write_file(
        &repo.join(".wt/RNULL.start.json"),
        &format!(
            r#"{{"id":"RNULL","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":null}}"#,
            t - 40,
            d.path().join("tasks/rnull.md").display()
        ),
    );

    let (surface, _) = make_surface(repo, Vec::new());
    let resp = route(&surface, &get(&surface, "/api/runs", vec![]), t);
    assert_eq!(resp.status, 200);
    let body = parse_json(&resp);
    let ids: Vec<&str> = body["runs"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["RAA"]);
}

#[test]
fn decision_and_diff_for_another_surfaces_run_return_403_and_write_nothing() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("refuse-other-run-repo");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();

    add_run_worktree(&repo, "RBB");
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rbb.md"),
        "RBB",
        &base_sha,
        t - 50,
    );
    write_file(
        &repo.join(".wt/RBB.start.json"),
        &format!(
            r#"{{"id":"RBB","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":"s00000000000000bb"}}"#,
            t - 50,
            d.path().join("tasks/rbb.md").display()
        ),
    );

    add_run_worktree(&repo, "RNULL");
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rnull.md"),
        "RNULL",
        &base_sha,
        t - 40,
    );
    write_file(
        &repo.join(".wt/RNULL.start.json"),
        &format!(
            r#"{{"id":"RNULL","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":null}}"#,
            t - 40,
            d.path().join("tasks/rnull.md").display()
        ),
    );

    let (surface, _) = make_surface(repo.clone(), Vec::new());

    let dec_bb = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/RBB/decision",
            &serde_json::json!({ "action": "accept" }),
        ),
        t,
    );
    assert_eq!(dec_bb.status, 403);
    assert_eq!(
        parse_json(&dec_bb)["error"],
        "run RBB belongs to another surface"
    );
    assert!(!repo.join(".wt/RBB.verdict.json").exists());
    assert!(!repo.join(".wt/RBB.hold.json").exists());

    let hold_bb = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/RBB/decision",
            &serde_json::json!({ "action": "hold" }),
        ),
        t,
    );
    assert_eq!(hold_bb.status, 403);
    assert!(!repo.join(".wt/RBB.verdict.json").exists());
    assert!(!repo.join(".wt/RBB.hold.json").exists());

    let diff_bb = route(&surface, &get(&surface, "/api/runs/RBB/diff", vec![]), t);
    assert_eq!(diff_bb.status, 403);
    assert_eq!(
        parse_json(&diff_bb)["error"],
        "run RBB belongs to another surface"
    );

    let dec_null = route(
        &surface,
        &post_json(
            &surface,
            "/api/runs/RNULL/decision",
            &serde_json::json!({ "action": "accept" }),
        ),
        t,
    );
    assert_eq!(dec_null.status, 403);
    assert_eq!(
        parse_json(&dec_null)["error"],
        "run RNULL was not started by a surface"
    );
    assert!(!repo.join(".wt/RNULL.verdict.json").exists());
    assert!(!repo.join(".wt/RNULL.hold.json").exists());

    let diff_null = route(&surface, &get(&surface, "/api/runs/RNULL/diff", vec![]), t);
    assert_eq!(diff_null.status, 403);
    assert_eq!(
        parse_json(&diff_null)["error"],
        "run RNULL was not started by a surface"
    );
}

#[test]
fn reconcile_runs_writes_checks_only_for_owned_runs() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reconcile-owned-repo");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();

    add_run_worktree(&repo, "RAA");
    add_run_worktree(&repo, "RBB");
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/raa.md"),
        "RAA",
        &base_sha,
        t - 60,
    );
    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rbb.md"),
        "RBB",
        &base_sha,
        t - 50,
    );
    write_file(
        &repo.join(".wt/RBB.start.json"),
        &format!(
            r#"{{"id":"RBB","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"{}","research":false,"surface":"s00000000000000bb"}}"#,
            t - 50,
            d.path().join("tasks/rbb.md").display()
        ),
    );

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    blyte_cli::serve::reconcile_runs(&surface, t).unwrap();

    assert!(repo.join(".wt/RAA.checks.json").is_file());
    assert!(!repo.join(".wt/RBB.checks.json").exists());
}

fn assert_no_file_under_contains(dir: &Path, needle: &str) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            assert_no_file_under_contains(&path, needle);
        } else if path.is_file() {
            let bytes = std::fs::read(&path).unwrap_or_default();
            let text = String::from_utf8_lossy(&bytes);
            assert!(
                !text.contains(needle),
                "token leaked into {}",
                path.display()
            );
        }
    }
}

struct ChildKillGuard(std::process::Child);

impl Drop for ChildKillGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[test]
fn surface_keeps_token_out_of_wt_and_rejects_unauthenticated_actions() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("e2e-repo");
    let fake_home = d.path().join("home");
    std::fs::create_dir_all(&fake_home).unwrap();
    init_git_repo(&repo);

    let child = blyte_command()
        .args(["--foreground", "--no-open", "--port", "0"])
        .current_dir(&repo)
        .env("HOME", &fake_home)
        .env("XDG_CONFIG_HOME", fake_home.join(".config"))
        .env_remove("XDG_STATE_HOME")
        .env_remove("BLYTE_STATE_DIR")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut guard = ChildKillGuard(child);

    let stdout = guard.0.stdout.take().unwrap();
    let mut stderr = guard.0.stderr.take().unwrap();
    let mut reader = BufReader::new(stdout);
    let mut line = String::new();
    let (_name, port, token) = loop {
        line.clear();
        let n = reader.read_line(&mut line).unwrap();
        if n == 0 {
            let mut err_text = String::new();
            let _ = stderr.read_to_string(&mut err_text);
            panic!("blyte exited before printing URL; stderr={err_text}");
        }
        if let Some(parsed) = parse_surface_ready_line(&line) {
            break parsed;
        }
    };

    assert!(!repo.join(".wt/surface.json").exists());
    assert!(!repo.join(".wt/surface.token").exists());
    assert!(!repo.join(".wt/sessions").exists());
    assert_eq!(
        list_records_in(&surfaces_dir(&repo)).unwrap().records.len(),
        1
    );
    assert_no_file_under_contains(&repo.join(".wt"), &token);

    let token_dir = fake_home.join(".local/state/blyte/surface");
    let mut state_files: Vec<PathBuf> = std::fs::read_dir(&token_dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    state_files.sort();
    assert_eq!(state_files.len(), 2, "{state_files:?}");
    let token_files: Vec<&PathBuf> = state_files
        .iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("token"))
        .collect();
    let message_files: Vec<&PathBuf> = state_files
        .iter()
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("message"))
        .collect();
    assert_eq!(token_files.len(), 1, "{state_files:?}");
    assert_eq!(message_files.len(), 1, "{state_files:?}");
    assert_eq!(
        std::fs::read_to_string(token_files[0]).unwrap().trim(),
        token
    );
    let msg_cred = std::fs::read_to_string(message_files[0])
        .unwrap()
        .trim()
        .to_string();
    assert!(!msg_cred.is_empty());
    assert_ne!(msg_cred, token);
    assert_no_file_under_contains(&repo.join(".wt"), &msg_cred);
    #[cfg(unix)]
    {
        let dir_mode = std::fs::metadata(&token_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700, "dir mode {:o}", dir_mode);
        for file in &state_files {
            let file_mode = std::fs::metadata(file).unwrap().permissions().mode() & 0o777;
            assert_eq!(file_mode, 0o600, "file mode {:o}", file_mode);
        }
    }

    for path in [
        "/api/requests/x/push",
        "/api/requests/x/pull-request",
        "/api/session/approvals/x",
        "/api/runs/x/decision",
    ] {
        let resp = send_http(
            port,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
            ),
        );
        assert!(
            resp.starts_with("HTTP/1.1 403"),
            "POST {path} without token must return 403, got: {resp}"
        );
        assert!(
            resp.contains("missing or invalid surface token"),
            "POST {path} without token must report missing or invalid surface token, got: {resp}"
        );
    }
}

fn test_registry_dir() -> PathBuf {
    ensure_isolated_state_home();
    registry_dir().unwrap()
}

fn read_registry_entry(dir: &Path, id: &str) -> RegistryEntry {
    let raw = std::fs::read_to_string(entry_path(dir, id)).unwrap();
    serde_json::from_str(&raw).unwrap()
}

fn start_stoppable_surface_with_runner(
    repo: &Path,
    args: SurfaceArgs,
    runner: Box<dyn PromptRunner>,
) -> RunningSurface {
    let out_buf = Arc::new(Mutex::new(Vec::new()));
    let err_buf = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let repo_bg = repo.to_path_buf();
    let out_bg = Arc::clone(&out_buf);
    let err_bg = Arc::clone(&err_buf);
    let stop_bg = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let cfg = default_repl_config(repo_bg);
        let mut out = SharedBuf(out_bg);
        let mut err = SharedBuf(err_bg);
        let mut opener = |_: &str| {};
        run_with_runner(&args, cfg, &mut out, &mut err, &mut opener, stop_bg, runner)
    });

    let deadline = Instant::now() + WAIT;
    let (name, port, token) = loop {
        let stdout = String::from_utf8_lossy(&out_buf.lock().unwrap()).into_owned();
        if let Some(parsed) = stdout.lines().find_map(parse_surface_ready_line) {
            break parsed;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for printed surface URL; stdout={stdout:?}; stderr={:?}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(5));
    };

    RunningSurface {
        name,
        port,
        token,
        stop,
        out_buf,
        err_buf,
        handle,
    }
}

struct DoingBlockingRunner {
    started: Arc<(Mutex<bool>, Condvar)>,
    release: Arc<(Mutex<bool>, Condvar)>,
}

impl PromptRunner for DoingBlockingRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        {
            let (lock, cv) = &*self.started;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &*self.release;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
        }
        emit(EntryBody::Turn {
            n: 1,
            text: "done".to_string(),
            input_tokens: 0,
            output_tokens: 0,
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

fn init_repo_on_branch(dir: &Path, branch: &str) {
    init_git_repo(dir);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    let run_git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run_git(&["config", "user.email", "test@example.com"]);
    run_git(&["config", "user.name", "Test"]);
    run_git(&["checkout", "-b", branch]);
    run_git(&["add", "README.md"]);
    run_git(&["commit", "-m", "initial"]);
}

#[test]
fn started_surface_writes_registry_entry_with_metadata_and_idle() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reg-entry-repo");
    init_repo_on_branch(&repo, "feat/registry-entry");

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let records = list_records_in(&surfaces_dir(&repo)).unwrap().records;
    assert_eq!(records.len(), 1);
    let rec = &records[0].record;

    let entry = read_registry_entry(&reg_dir, &rec.id);
    assert_eq!(entry.id, rec.id);
    assert_eq!(entry.name, running.name);
    assert_eq!(entry.port, running.port);
    assert_eq!(
        entry.root.canonicalize().unwrap(),
        repo.canonicalize().unwrap()
    );
    assert_eq!(entry.branch.as_deref(), Some("feat/registry-entry"));
    assert_eq!(entry.doing, "idle");

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn stopped_surface_removes_registry_entry_and_keeps_surface_record() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reg-stop-repo");
    init_git_repo(&repo);

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let records = list_records_in(&surfaces_dir(&repo)).unwrap().records;
    assert_eq!(records.len(), 1);
    let surface_id = records[0].record.id.clone();
    assert!(entry_path(&reg_dir, &surface_id).exists());

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);

    assert!(!entry_path(&reg_dir, &surface_id).exists());
    let records_after = list_records_in(&surfaces_dir(&repo)).unwrap().records;
    assert_eq!(records_after.len(), 1);
    assert_eq!(records_after[0].record.id, surface_id);
}

#[test]
fn second_surface_in_different_repo_with_same_dir_name_gets_dash_2() {
    let _reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("reg-shared-dir");
    let repo2 = d2.path().join("reg-shared-dir");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let first = start_stoppable_surface_with_args(
        &repo1,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );
    let second = start_stoppable_surface_with_args(
        &repo2,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    assert_eq!(first.name, "reg-shared-dir");
    assert_eq!(second.name, "reg-shared-dir-2");

    second.stop.store(true, Ordering::Relaxed);
    first.stop.store(true, Ordering::Relaxed);
    assert_eq!(second.handle.join().unwrap(), 0);
    assert_eq!(first.handle.join().unwrap(), 0);
}

#[test]
fn explicit_name_used_in_different_repo_fails_and_writes_no_registry_entry() {
    let reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("reg-name-owner");
    let repo2 = d2.path().join("reg-name-challenger");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let first = start_stoppable_surface_with_args(
        &repo1,
        SurfaceArgs {
            no_open: true,
            name: Some("reg-cross-repo-name".to_string()),
            ..SurfaceArgs::default()
        },
        None,
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut opener = |_: &str| {};
    let stop = Arc::new(AtomicBool::new(false));
    let code = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            name: Some("reg-cross-repo-name".to_string()),
            ..SurfaceArgs::default()
        },
        default_repl_config(repo2.clone()),
        &mut out,
        &mut err,
        &mut opener,
        stop,
    );

    assert_eq!(code, 1);
    let err_text = String::from_utf8(err).unwrap();
    assert!(
        err_text.contains("a running surface is already named reg-cross-repo-name"),
        "expected existing pick_name duplicate error, got: {err_text}"
    );
    assert!(list_records_in(&surfaces_dir(&repo2))
        .unwrap()
        .records
        .is_empty());
    let first_records = list_records_in(&surfaces_dir(&repo1)).unwrap().records;
    assert_eq!(first_records.len(), 1);
    let first_id = &first_records[0].record.id;
    assert!(entry_path(&reg_dir, first_id).exists());
    let repo2_canon = repo2.canonicalize().unwrap();
    let mut stray = Vec::new();
    for item in std::fs::read_dir(&reg_dir).unwrap() {
        let path = item.unwrap().path();
        if path.extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        let raw = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => panic!("failed to read {}: {e}", path.display()),
        };
        let entry: RegistryEntry = serde_json::from_str(&raw).unwrap();
        let points_to_repo2 =
            entry.root == repo2 || entry.root.canonicalize().ok().as_ref() == Some(&repo2_canon);
        let duplicate_name = entry.name == "reg-cross-repo-name" && entry.id != *first_id;
        if points_to_repo2 || duplicate_name {
            stray.push(entry);
        }
    }
    assert!(
        stray.is_empty(),
        "expected no registry entry for second repo; stray={stray:?}"
    );

    first.stop.store(true, Ordering::Relaxed);
    assert_eq!(first.handle.join().unwrap(), 0);
}

#[test]
fn stale_registry_entry_does_not_block_name_and_is_removed() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reg-stale-repo");
    init_git_repo(&repo);

    let dead_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let stale_id = "s00000000000000f1";
    let stale_entry = RegistryEntry {
        id: stale_id.to_string(),
        name: "reg-stale-repo".to_string(),
        root: d.path().join("ghost-repo"),
        branch: Some("main".to_string()),
        pid: 999_999,
        port: dead_port,
        started_at: 1_700_000_000,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    };
    write_entry(&reg_dir, &stale_entry).unwrap();
    assert!(entry_path(&reg_dir, stale_id).exists());

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    assert_eq!(running.name, "reg-stale-repo");
    assert!(!entry_path(&reg_dir, stale_id).exists());

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn resume_fails_when_name_is_running_in_another_repository() {
    let _reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("reg-resume-first");
    let repo2 = d2.path().join("reg-resume-second");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let first = start_stoppable_surface_with_args(
        &repo1,
        SurfaceArgs {
            no_open: true,
            name: Some("reg-resume-taken".to_string()),
            ..SurfaceArgs::default()
        },
        None,
    );
    first.stop.store(true, Ordering::Relaxed);
    assert_eq!(first.handle.join().unwrap(), 0);

    let second = start_stoppable_surface_with_args(
        &repo2,
        SurfaceArgs {
            no_open: true,
            name: Some("reg-resume-taken".to_string()),
            ..SurfaceArgs::default()
        },
        None,
    );

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut opener = |_: &str| {};
    let stop = Arc::new(AtomicBool::new(false));
    let watchdog_done = Arc::new((Mutex::new(false), Condvar::new()));
    let watchdog_stop = Arc::clone(&stop);
    let watchdog_signal = Arc::clone(&watchdog_done);
    let watchdog = std::thread::spawn(move || {
        let (lock, cv) = &*watchdog_signal;
        let guard = lock.lock().unwrap();
        let (guard, _) = cv
            .wait_timeout_while(guard, Duration::from_secs(60), |done| !*done)
            .unwrap();
        if !*guard {
            watchdog_stop.store(true, Ordering::Relaxed);
        }
    });
    let code = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            resume: Some("reg-resume-taken".to_string()),
            ..SurfaceArgs::default()
        },
        default_repl_config(repo1),
        &mut out,
        &mut err,
        &mut opener,
        stop,
    );
    {
        let (lock, cv) = &*watchdog_done;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }
    watchdog.join().unwrap();

    assert_eq!(code, 1);
    let err_text = String::from_utf8(err).unwrap();
    assert!(
        err_text.contains("a running surface is already named reg-resume-taken"),
        "expected running surface name conflict, got: {err_text}"
    );

    second.stop.store(true, Ordering::Relaxed);
    assert_eq!(second.handle.join().unwrap(), 0);
}

#[test]
fn registry_doing_tracks_running_turn_first_line_and_returns_to_idle() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reg-doing-repo");
    init_git_repo(&repo);

    let started = Arc::new((Mutex::new(false), Condvar::new()));
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let runner = DoingBlockingRunner {
        started: Arc::clone(&started),
        release: Arc::clone(&release),
    };

    let running = start_stoppable_surface_with_runner(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        Box::new(runner),
    );

    let records = list_records_in(&surfaces_dir(&repo)).unwrap().records;
    assert_eq!(records.len(), 1);
    let surface_id = records[0].record.id.clone();

    assert_eq!(read_registry_entry(&reg_dir, &surface_id).doing, "idle");

    let body = serde_json::json!({
        "text": "investigate flaky parser\nwith extra details on line two"
    })
    .to_string();
    let post_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/messages HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            running.port,
            running.port,
            TOKEN_HEADER,
            running.token,
            body.len(),
            body
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 200"),
        "POST /api/session/messages failed: {post_resp}"
    );

    {
        let (lock, cv) = &*started;
        let mut is_started = lock.lock().unwrap();
        while !*is_started {
            is_started = cv.wait(is_started).unwrap();
        }
    }

    let working_deadline = Instant::now() + WAIT;
    loop {
        if read_registry_entry(&reg_dir, &surface_id).doing == "investigate flaky parser" {
            break;
        }
        assert!(
            Instant::now() < working_deadline,
            "timed out waiting for registry doing to update to working prompt, got {:?}",
            read_registry_entry(&reg_dir, &surface_id).doing
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    {
        let (lock, cv) = &*release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let deadline = Instant::now() + WAIT;
    loop {
        let ev_resp = send_http(
            running.port,
            &format!(
                "GET /api/session/events?after=0&wait_ms=100 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
                running.port, TOKEN_HEADER, running.token
            ),
        );
        if ev_resp.contains("\"kind\":\"idle\"") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for turn to finish (idle entry); last_response={ev_resp:?}; stdout={:?}; stderr={:?}",
            WAIT.as_secs(),
            String::from_utf8_lossy(&running.out_buf.lock().unwrap()),
            String::from_utf8_lossy(&running.err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let idle_deadline = Instant::now() + WAIT;
    loop {
        if read_registry_entry(&reg_dir, &surface_id).doing == "idle" {
            break;
        }
        assert!(
            Instant::now() < idle_deadline,
            "timed out waiting for registry doing to return to idle, got {:?}",
            read_registry_entry(&reg_dir, &surface_id).doing
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

struct PeerRecordingRunner {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl PromptRunner for PeerRecordingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        emit(EntryBody::Turn {
            n: 1,
            text: "ack".to_string(),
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

fn start_recording_surface(
    repo: &Path,
    name: Option<&str>,
) -> (RunningSurface, String, Arc<Mutex<Vec<String>>>) {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let runner = PeerRecordingRunner {
        prompts: Arc::clone(&prompts),
    };
    let running = start_stoppable_surface_with_runner(
        repo,
        SurfaceArgs {
            no_open: true,
            name: name.map(String::from),
            ..SurfaceArgs::default()
        },
        Box::new(runner),
    );
    let records = list_records_in(&surfaces_dir(repo)).unwrap().records;
    assert_eq!(records.len(), 1);
    let surface_id = records[0].record.id.clone();
    (running, surface_id, prompts)
}

fn parse_http_status_and_body(raw: &str) -> (u16, String) {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .unwrap_or_else(|| panic!("malformed HTTP response: {raw:?}"));
    let status = head
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();
    (status, body.to_string())
}

fn post_peer_raw(port: u16, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut req = format!("POST /api/peer/messages HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n");
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str(&format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    ));
    let raw = send_http(port, &req);
    parse_http_status_and_body(&raw)
}

fn fetch_events_json(port: u16, token: &str) -> serde_json::Value {
    let raw = send_http(
        port,
        &format!(
            "GET /api/session/events?after=0&wait_ms=0 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    );
    let (status, body) = parse_http_status_and_body(&raw);
    assert_eq!(status, 200, "events fetch failed: {body}");
    serde_json::from_str(&body).unwrap()
}

#[test]
fn the_message_credential_file_is_written_and_removed_on_exit() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-cred-repo");
    init_git_repo(&repo);

    let (running, surface_id, _prompts) = start_recording_surface(&repo, Some("peer-cred-file"));
    let token_path = surface_token_path_for_id(&surface_id).unwrap();
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    assert!(cred_path.exists(), "missing {}", cred_path.display());

    #[cfg(unix)]
    {
        let mode = std::fs::metadata(&cred_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    let token_val = std::fs::read_to_string(&token_path).unwrap();
    let cred_val = std::fs::read_to_string(&cred_path).unwrap();
    assert_eq!(token_val.trim(), running.token);
    assert!(!cred_val.trim().is_empty());
    assert_ne!(cred_val.trim(), running.token);

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
    assert!(!cred_path.exists());
    assert!(!token_path.exists());
}

#[test]
fn the_peer_endpoint_takes_only_the_message_credential() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-auth-repo");
    init_git_repo(&repo);

    let (running, surface_id, _prompts) = start_recording_surface(&repo, Some("peer-auth"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();
    let payload = serde_json::json!({
        "from_name": "sender",
        "from_repository": "shop",
        "text": "hello",
    })
    .to_string();

    let (status, body) = post_peer_raw(running.port, &[(MESSAGE_HEADER, &cred)], &payload);
    assert_eq!(status, 200, "body={body}");
    let val: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(val["status"], "delivered");

    let (status, body) = post_peer_raw(running.port, &[(MESSAGE_HEADER, &running.token)], &payload);
    assert_eq!(status, 403, "body={body}");
    assert!(body.contains("missing or invalid message credential"));

    let (status, body) = post_peer_raw(running.port, &[(TOKEN_HEADER, &running.token)], &payload);
    assert_eq!(status, 403, "body={body}");
    assert!(body.contains("missing or invalid message credential"));

    let (status, body) = post_peer_raw(running.port, &[], &payload);
    assert_eq!(status, 403, "body={body}");
    assert!(body.contains("missing or invalid message credential"));

    let (status, body) = post_peer_raw(
        running.port,
        &[(MESSAGE_HEADER, &cred), (MESSAGE_HEADER, &cred)],
        &payload,
    );
    assert_eq!(status, 403, "body={body}");
    assert!(body.contains("missing or invalid message credential"));

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn the_message_credential_opens_nothing_else() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-isolated-repo");
    init_git_repo(&repo);

    let (running, surface_id, _prompts) = start_recording_surface(&repo, Some("peer-isolated"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    let get_runs = send_http(
        running.port,
        &format!(
            "GET /api/runs HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {cred}\r\nConnection: close\r\n\r\n",
            running.port
        ),
    );
    let (status, _) = parse_http_status_and_body(&get_runs);
    assert_eq!(status, 403);

    for (path, body) in [
        ("/api/session/messages", r#"{"text":"hi"}"#),
        ("/api/requests/req-1/push", "{}"),
        ("/api/session/approvals/appr-1", r#"{"answer":"yes"}"#),
    ] {
        let raw = send_http(
            running.port,
            &format!(
                "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {cred}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                running.port,
                body.len()
            ),
        );
        let (status, resp_body) = parse_http_status_and_body(&raw);
        assert_eq!(status, 403, "POST {path} must reject cred: {resp_body}");
    }

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn the_peer_endpoint_rejects_a_bad_body() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-bad-body-repo");
    init_git_repo(&repo);

    let (running, surface_id, prompts) = start_recording_surface(&repo, Some("peer-bad-body"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    let too_long = "a".repeat(16_385);
    let cases = [
        (
            serde_json::json!({
                "from_name": "sender",
                "from_repository": "shop",
            }),
            "text",
        ),
        (
            serde_json::json!({
                "from_name": "sender",
                "from_repository": "shop",
                "text": "   \n\t ",
            }),
            "text",
        ),
        (
            serde_json::json!({
                "from_name": "sender",
                "from_repository": "shop",
                "text": too_long,
            }),
            "text",
        ),
        (
            serde_json::json!({
                "from_name": "../x",
                "from_repository": "shop",
                "text": "hello",
            }),
            "from_name",
        ),
        (
            serde_json::json!({
                "from_name": "sender",
                "from_repository": "shop\nevil",
                "text": "hello",
            }),
            "from_repository",
        ),
    ];

    for (payload, field) in cases {
        let (status, body) = post_peer_raw(
            running.port,
            &[(MESSAGE_HEADER, &cred)],
            &payload.to_string(),
        );
        assert_eq!(status, 400, "field={field}, body={body}");
        assert!(
            body.contains(field),
            "expected error naming {field}, got: {body}"
        );
    }

    let events = fetch_events_json(running.port, &running.token);
    assert!(events["entries"].as_array().unwrap().is_empty());
    assert!(prompts.lock().unwrap().is_empty());

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn a_peer_message_reaches_the_runner_marked() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-marked-repo");
    init_git_repo(&repo);

    let (running, surface_id, prompts) = start_recording_surface(&repo, Some("peer-marked"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    let payload = serde_json::json!({
        "from_name": "api",
        "from_repository": "shop",
        "text": "schema changed",
    })
    .to_string();
    let (status, body) = post_peer_raw(running.port, &[(MESSAGE_HEADER, &cred)], &payload);
    assert_eq!(status, 200, "body={body}");

    let deadline = Instant::now() + WAIT;
    loop {
        if !prompts.lock().unwrap().is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out after {}s waiting for peer message to reach runner; prompts={:?}; events={}; stdout={:?}; stderr={:?}",
            WAIT.as_secs(),
            prompts.lock().unwrap(),
            fetch_events_json(running.port, &running.token),
            String::from_utf8_lossy(&running.out_buf.lock().unwrap()),
            String::from_utf8_lossy(&running.err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        prompts.lock().unwrap()[0],
        peer_prompt("api", "shop", "schema changed")
    );

    let events = fetch_events_json(running.port, &running.token);
    let entries = events["entries"].as_array().unwrap();
    let peer_entry = entries
        .iter()
        .find(|e| e["kind"] == "peer_message")
        .expect("expected peer_message entry");
    assert_eq!(peer_entry["from_name"], "api");
    assert_eq!(peer_entry["from_repository"], "shop");
    assert_eq!(peer_entry["text"], "schema changed");

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn the_sixth_peer_message_is_answered_held() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-held-repo");
    init_git_repo(&repo);

    let (running, surface_id, _prompts) = start_recording_surface(&repo, Some("peer-held"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    for i in 1..=5 {
        let payload = serde_json::json!({
            "from_name": "api",
            "from_repository": "shop",
            "text": format!("msg {i}"),
        })
        .to_string();
        let (status, body) = post_peer_raw(running.port, &[(MESSAGE_HEADER, &cred)], &payload);
        assert_eq!(status, 200, "i={i} body={body}");
        let val: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert_eq!(val["status"], "delivered", "i={i}");
    }

    let payload = serde_json::json!({
        "from_name": "api",
        "from_repository": "shop",
        "text": "msg 6",
    })
    .to_string();
    let (status, body) = post_peer_raw(running.port, &[(MESSAGE_HEADER, &cred)], &payload);
    assert_eq!(status, 200, "body={body}");
    let val: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(val["status"], "held");

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn health_does_not_show_the_message_credential() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("peer-health-repo");
    init_git_repo(&repo);

    let (running, surface_id, _prompts) = start_recording_surface(&repo, Some("peer-health"));
    let cred_path = surface_message_path_for_id(&surface_id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    let raw = send_http(
        running.port,
        &format!(
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            running.port
        ),
    );
    let (status, body) = parse_http_status_and_body(&raw);
    assert_eq!(status, 200);
    assert!(!body.contains(&cred));
    assert!(!body.contains(&running.token));

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

struct ContextTrackingRunner {
    messages: Arc<Mutex<Vec<String>>>,
    folded_count: usize,
    fold_budget: usize,
}

impl PromptRunner for ContextTrackingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let mut msgs = self.messages.lock().unwrap();
        msgs.push(format!("user:{prompt}"));
        msgs.push(format!("assistant:reply:{prompt}"));
        drop(msgs);
        emit(EntryBody::Turn {
            n: 1,
            text: format!("reply:{prompt}"),
            input_tokens: 4321,
            output_tokens: 123,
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

    fn context_stats(&self) -> blyte_cli::session::ContextStats {
        blyte_cli::session::ContextStats {
            fold_budget: self.fold_budget,
            message_count: self.messages.lock().unwrap().len(),
            folded_count: self.folded_count,
        }
    }

    fn clear_context(&mut self) -> Result<(), String> {
        self.messages.lock().unwrap().clear();
        self.folded_count = 0;
        Ok(())
    }
}

#[test]
fn context_breakdown_and_clear_endpoint_auth_conflict_and_resume() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("ctx-clear-repo");
    init_git_repo(&repo);
    let log_path = repo.join(".wt/entries.jsonl");
    let tracked_messages = Arc::new(Mutex::new(Vec::new()));
    let runner_messages = Arc::clone(&tracked_messages);

    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(log_path.clone()),
        &mut err_buf,
        |_approver| {
            Box::new(ContextTrackingRunner {
                messages: runner_messages,
                folded_count: 2,
                fold_budget: 100_000,
            })
        },
    )
    .unwrap();
    let surface = Surface {
        surface_id: "s00000000000000cc".to_string(),
        surface_name: "ctx-clear-repo".to_string(),
        root: repo.clone(),
        repo: "ctx-clear-repo".to_string(),
        session,
        session_id: "sess-ctx-clear".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };

    let unauth = route(
        &surface,
        &post_json_headers("/api/session/clear", &serde_json::json!({}), vec![]),
        1_700_000_100,
    );
    assert_eq!(unauth.status, 403);

    let bad_tok_str = flip_last_hex_char(&surface.token);
    let bad_token = route(
        &surface,
        &post_json_headers(
            "/api/session/clear",
            &serde_json::json!({}),
            vec![(TOKEN_HEADER, bad_tok_str.as_str())],
        ),
        1_700_000_100,
    );
    assert_eq!(bad_token.status, 403);

    let wrong_method = route(
        &surface,
        &get(&surface, "/api/session/clear", vec![]),
        1_700_000_100,
    );
    assert_eq!(wrong_method.status, 405);

    let eff_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/effort",
            &serde_json::json!({ "effort": "high" }),
        ),
        1_700_000_100,
    );
    assert_eq!(eff_resp.status, 200);

    let msg1 = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "before reset" }),
        ),
        1_700_000_100,
    );
    assert_eq!(msg1.status, 200);
    let deadline = Instant::now() + WAIT;
    loop {
        if surface
            .session
            .entries_after(0, Duration::ZERO)
            .iter()
            .any(|e| matches!(e.body, EntryBody::Idle { .. }))
        {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for turn 1");
        std::thread::sleep(Duration::from_millis(10));
    }

    let before_clear = parse_json(&route(
        &surface,
        &get(&surface, "/api/session", vec![]),
        1_700_000_100,
    ));
    let ctx_before = &before_clear["context"];
    assert_eq!(ctx_before["input_tokens"], 4321);
    assert_eq!(ctx_before["context_window"], 1_048_576);
    assert_eq!(ctx_before["fold_budget"], 100_000);
    assert_eq!(ctx_before["message_count"], 2);
    assert_eq!(ctx_before["folded_count"], 2);
    assert_eq!(ctx_before["mcp_tool_count"], 0);
    assert_eq!(ctx_before["model"], "gemini-4-neon");
    assert_eq!(ctx_before["effort"], "high");

    let clear_resp = route(
        &surface,
        &post_json(&surface, "/api/session/clear", &serde_json::json!({})),
        1_700_000_100,
    );
    assert_eq!(clear_resp.status, 200);
    let clear_val = parse_json(&clear_resp);
    assert_eq!(clear_val["cleared"], true);
    assert!(clear_val["seq"].as_u64().unwrap() > 0);
    assert!(tracked_messages.lock().unwrap().is_empty());

    let after_clear = parse_json(&route(
        &surface,
        &get(&surface, "/api/session", vec![]),
        1_700_000_100,
    ));
    let ctx_after = &after_clear["context"];
    assert_eq!(ctx_after["input_tokens"], 0);
    assert_eq!(ctx_after["message_count"], 0);
    assert_eq!(ctx_after["folded_count"], 0);
    assert_eq!(ctx_after["model"], "gemini-4-neon");
    assert_eq!(ctx_after["effort"], "high");
    assert_eq!(after_clear["session_id"], "sess-ctx-clear");
    assert_eq!(after_clear["surface_name"], "ctx-clear-repo");

    let msg2 = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "after reset" }),
        ),
        1_700_000_100,
    );
    assert_eq!(msg2.status, 200);
    let deadline2 = Instant::now() + WAIT;
    loop {
        let idle_count = surface
            .session
            .entries_after(0, Duration::ZERO)
            .iter()
            .filter(|e| matches!(e.body, EntryBody::Idle { .. }))
            .count();
        if idle_count >= 2 {
            break;
        }
        assert!(Instant::now() < deadline2, "timed out waiting for turn 2");
        std::thread::sleep(Duration::from_millis(10));
    }

    let raw_log = std::fs::read_to_string(&log_path).unwrap();
    assert!(
        raw_log.contains("\"kind\":\"context_reset\""),
        "entries.jsonl must contain context_reset: {raw_log}"
    );
    assert!(raw_log.contains("before reset"));
    assert!(raw_log.contains("after reset"));

    let all_entries = surface.session.entries_after(0, Duration::ZERO);
    let replayed = blyte_cli::session::replay_conversation_from_entries(&all_entries);
    let replayed_texts: Vec<String> = replayed
        .iter()
        .map(|m| match m {
            blyte_provider::Message::User(t) => t.clone(),
            blyte_provider::Message::Assistant(t) => t.clone(),
            other => format!("{other:?}"),
        })
        .collect();
    assert!(
        !replayed_texts.iter().any(|t| t.contains("before reset")),
        "replay must not include messages before context_reset: {replayed_texts:?}"
    );
    assert!(
        replayed_texts.iter().any(|t| t.contains("after reset")),
        "replay must include messages after context_reset: {replayed_texts:?}"
    );

    assert!(surface.session.try_begin_reload().is_ok());
    let reloading_clear = route(
        &surface,
        &post_json(&surface, "/api/session/clear", &serde_json::json!({})),
        1_700_000_100,
    );
    assert_eq!(reloading_clear.status, 409);

    let (busy_surface, busy_handle) = make_busy_surface(repo.clone());
    let busy_clear = route(
        &busy_surface,
        &post_json(&busy_surface, "/api/session/clear", &serde_json::json!({})),
        1_700_000_100,
    );
    assert_eq!(busy_clear.status, 409);
    let _ = busy_handle.release.send(());
}

#[test]
fn effort_switching_via_model_and_effort_endpoints_persists_across_resume() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("effort-resume-repo");
    init_git_repo(&repo);
    let log_path = repo.join(".wt/entries.jsonl");

    let mut err_buf = Vec::new();
    let session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(log_path.clone()),
        &mut err_buf,
        |_approver| Box::new(ScriptedRunner::new(Vec::new()).0),
    )
    .unwrap();
    let surface = Surface {
        surface_id: "s00000000000000ee".to_string(),
        surface_name: "effort-resume-repo".to_string(),
        root: repo.clone(),
        repo: "effort-resume-repo".to_string(),
        session,
        session_id: "sess-effort".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };

    let only_effort_on_model = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/model",
            &serde_json::json!({ "effort": "low" }),
        ),
        1_700_000_100,
    );
    assert_eq!(only_effort_on_model.status, 200);
    let v1 = parse_json(&only_effort_on_model);
    assert_eq!(v1["model"], "gemini-4-neon");
    assert_eq!(v1["effort"], "low");
    assert_eq!(v1["context"]["effort"], "low");

    let both_model_and_effort = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/model",
            &serde_json::json!({ "model": "gemini-4-neon", "effort": "high" }),
        ),
        1_700_000_100,
    );
    assert_eq!(both_model_and_effort.status, 200);
    let v2 = parse_json(&both_model_and_effort);
    assert_eq!(v2["model"], "gemini-4-neon");
    assert_eq!(v2["effort"], "high");
    assert_eq!(v2["context"]["model"], "gemini-4-neon");
    assert_eq!(v2["context"]["effort"], "high");

    let bad_effort = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/model",
            &serde_json::json!({ "model": "ollama/llama3", "effort": "high" }),
        ),
        1_700_000_100,
    );
    assert_eq!(bad_effort.status, 400);
    assert_eq!(surface.session.info().model, "gemini-4-neon");
    assert_eq!(surface.session.info().effort.as_deref(), Some("high"));

    let effort_endpoint = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/effort",
            &serde_json::json!({ "effort": "medium" }),
        ),
        1_700_000_100,
    );
    assert_eq!(effort_endpoint.status, 200);
    let v3 = parse_json(&effort_endpoint);
    assert_eq!(v3["effort"], "medium");
    assert_eq!(v3["context"]["effort"], "medium");

    drop(surface);

    let mut err_buf2 = Vec::new();
    let resumed_session = Session::start_with_log_io(
        "gemini-4-neon".to_string(),
        Some(log_path),
        &mut err_buf2,
        |_approver| Box::new(ScriptedRunner::new(Vec::new()).0),
    )
    .unwrap();
    let resumed_surface = Surface {
        surface_id: "s00000000000000ee".to_string(),
        surface_name: "effort-resume-repo".to_string(),
        root: repo.clone(),
        repo: "effort-resume-repo".to_string(),
        session: resumed_session,
        session_id: "sess-effort-2".to_string(),
        started_at: 1_700_000_200,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: std::sync::atomic::AtomicBool::new(false),
    };
    let resumed = parse_json(&route(
        &resumed_surface,
        &get(&resumed_surface, "/api/session", vec![]),
        1_700_000_200,
    ));
    assert_eq!(resumed["model"], "gemini-4-neon");
    assert_eq!(resumed["effort"], "medium");
    assert_eq!(resumed["context"]["model"], "gemini-4-neon");
    assert_eq!(resumed["context"]["effort"], "medium");
}

struct LiveStreamTestRunner {
    turn_index: usize,
    turn1_mid: Arc<(Mutex<bool>, Condvar)>,
    turn1_release: Arc<(Mutex<bool>, Condvar)>,
    turn2_mid: Arc<(Mutex<bool>, Condvar)>,
    cancelled: Arc<AtomicBool>,
}

impl PromptRunner for LiveStreamTestRunner {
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
            on_text_delta("Streaming ", "Streaming ");
            on_text_delta(&format!("tok={p1}"), &format!("Streaming tok={p1}"));
            on_text_delta(
                &format!("{p2} ready"),
                &format!("Streaming tok={p1}{p2} ready"),
            );

            let (lock, cv) = &*self.turn1_mid;
            *lock.lock().unwrap() = true;
            cv.notify_all();

            let (rlock, rcv) = &*self.turn1_release;
            let mut released = rlock.lock().unwrap();
            while !*released {
                released = rcv.wait(released).unwrap();
            }

            emit(EntryBody::ToolStarted {
                name: "read".into(),
                input: "README.md".into(),
            });
            emit(EntryBody::Turn {
                n: 1,
                text: "Streaming tok=[redacted github token] ready".into(),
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
            on_text_delta("Will be cancelled", "Will be cancelled");
            let (lock, cv) = &*self.turn2_mid;
            *lock.lock().unwrap() = true;
            cv.notify_all();

            while !self.cancelled.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err("cancelled".into())
        }
    }

    fn set_cancel_flag(&mut self, flag: Arc<AtomicBool>) {
        let target = Arc::clone(&self.cancelled);
        std::thread::spawn(move || {
            while !flag.load(Ordering::Acquire) {
                std::thread::sleep(Duration::from_millis(5));
            }
            target.store(true, Ordering::Release);
        });
    }
}

fn open_sse_stream(port: u16, request: &str) -> (std::io::BufReader<std::net::TcpStream>, String) {
    use std::io::{BufRead, BufReader};
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(15)))
        .unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF reading SSE headers: {headers:?}");
        headers.push_str(&line);
        if line == "\r\n" || line == "\n" {
            break;
        }
    }
    (reader, headers)
}

fn read_sse_event(
    reader: &mut std::io::BufReader<std::net::TcpStream>,
) -> (String, serde_json::Value) {
    use std::io::BufRead;
    let mut event_name = String::new();
    let mut data_lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).unwrap();
        assert!(n > 0, "unexpected EOF waiting for SSE frame");
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !event_name.is_empty() || !data_lines.is_empty() {
                let data_str = data_lines.join("\n");
                let json: serde_json::Value = serde_json::from_str(&data_str)
                    .unwrap_or_else(|e| panic!("invalid SSE JSON ({e}): {data_str:?}"));
                return (event_name, json);
            }
            continue;
        }
        if trimmed.starts_with(':') {
            continue;
        }
        if let Some(ev) = trimmed.strip_prefix("event:") {
            event_name = ev.trim().to_string();
        } else if let Some(data) = trimmed.strip_prefix("data:") {
            data_lines.push(data.trim().to_string());
        }
    }
}

#[test]
fn session_stream_sse_live_deltas_redaction_mid_turn_snapshot_and_cancel() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("sse-live-repo");
    init_git_repo(&repo);

    let turn1_mid = Arc::new((Mutex::new(false), Condvar::new()));
    let turn1_release = Arc::new((Mutex::new(false), Condvar::new()));
    let turn2_mid = Arc::new((Mutex::new(false), Condvar::new()));
    let cancelled = Arc::new(AtomicBool::new(false));

    let runner = LiveStreamTestRunner {
        turn_index: 0,
        turn1_mid: Arc::clone(&turn1_mid),
        turn1_release: Arc::clone(&turn1_release),
        turn2_mid: Arc::clone(&turn2_mid),
        cancelled: Arc::clone(&cancelled),
    };

    let running = start_stoppable_surface_with_runner(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        Box::new(runner),
    );

    let (mut sse1, headers1) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            running.token, running.port
        ),
    );
    assert!(
        headers1.starts_with("HTTP/1.1 200"),
        "expected 200 SSE headers, got: {headers1}"
    );
    let headers_lower = headers1.to_ascii_lowercase();
    assert!(headers_lower.contains("content-type: text/event-stream"));
    assert!(headers_lower.contains("cache-control: no-cache"));
    assert!(headers_lower.contains("x-accel-buffering: no"));

    let msg_body = r#"{"text":"stream please"}"#;
    let post_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/messages HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            running.port,
            running.port,
            TOKEN_HEADER,
            running.token,
            msg_body.len(),
            msg_body
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 200"),
        "POST failed: {post_resp}"
    );

    {
        let (lock, cv) = &*turn1_mid;
        let mut mid = lock.lock().unwrap();
        while !*mid {
            mid = cv.wait(mid).unwrap();
        }
    }

    let (ev_name, ev_data) = read_sse_event(&mut sse1);
    assert_eq!(ev_name, "turn_start");
    let turn_id = ev_data["turn_id"].as_u64().expect("numeric turn_id");

    let mut saw_redacted = false;
    for _ in 0..4 {
        let (name, data) = read_sse_event(&mut sse1);
        assert_eq!(
            name, "text_delta",
            "unexpected event mid-turn: {name} {data}"
        );
        assert_eq!(data["turn_id"], turn_id);
        let text = data["text"].as_str().unwrap();
        let delta = data["delta"].as_str().unwrap();
        assert!(
            !text.contains("ghp_1234567890abcd"),
            "leaked secret in text: {text}"
        );
        assert!(
            !delta.contains("ghp_1234567890abcd"),
            "leaked secret in delta: {delta}"
        );
        if text.contains("[redacted github token]") && text.contains("ready") {
            saw_redacted = true;
            break;
        }
    }
    assert!(
        saw_redacted,
        "expected redacted text_delta while turn was still in progress"
    );

    let session_mid_raw = send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    );
    let session_mid = http_json_body(&session_mid_raw);
    assert_eq!(session_mid["streaming_draft"]["turn_id"], turn_id);
    let draft_text = session_mid["streaming_draft"]["text"].as_str().unwrap();
    assert!(draft_text.contains("[redacted github token]"));
    assert!(!draft_text.contains("ghp_1234567890abcd"));

    let (mut sse2, headers2) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\r\n",
            running.port, running.token
        ),
    );
    assert!(headers2.starts_with("HTTP/1.1 200"));
    let (snap_start, snap_start_data) = read_sse_event(&mut sse2);
    assert_eq!(snap_start, "turn_start");
    assert_eq!(snap_start_data["turn_id"], turn_id);
    let (snap_delta, snap_delta_data) = read_sse_event(&mut sse2);
    assert_eq!(snap_delta, "text_delta");
    assert_eq!(snap_delta_data["turn_id"], turn_id);
    assert!(snap_delta_data["text"]
        .as_str()
        .unwrap()
        .contains("[redacted github token]"));

    let (_sse_cookie, headers_cookie) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: blyte_token={}\r\n\r\n",
            running.port, running.token
        ),
    );
    assert!(headers_cookie.starts_with("HTTP/1.1 200"));

    {
        let (lock, cv) = &*turn1_release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let (tool_ev, tool_data) = read_sse_event(&mut sse1);
    assert_eq!(tool_ev, "tool_start");
    assert_eq!(tool_data["turn_id"], turn_id);
    assert_eq!(tool_data["tool"], "read");

    let (end_ev, end_data) = read_sse_event(&mut sse1);
    assert_eq!(end_ev, "turn_end");
    assert_eq!(end_data["turn_id"], turn_id);

    let (tool_ev2, _) = read_sse_event(&mut sse2);
    assert_eq!(tool_ev2, "tool_start");
    let (end_ev2, _) = read_sse_event(&mut sse2);
    assert_eq!(end_ev2, "turn_end");

    let session_done_raw = send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    );
    let session_done = http_json_body(&session_done_raw);
    assert!(session_done["streaming_draft"].is_null());

    let msg2_body = r#"{"text":"cancel this turn"}"#;
    let post2 = send_http(
        running.port,
        &format!(
            "POST /api/session/messages HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            running.port,
            running.port,
            TOKEN_HEADER,
            running.token,
            msg2_body.len(),
            msg2_body
        ),
    );
    assert!(post2.starts_with("HTTP/1.1 200"), "POST 2 failed: {post2}");

    {
        let (lock, cv) = &*turn2_mid;
        let mut mid = lock.lock().unwrap();
        while !*mid {
            mid = cv.wait(mid).unwrap();
        }
    }

    let (start2, start2_data) = read_sse_event(&mut sse1);
    assert_eq!(start2, "turn_start");
    let turn2_id = start2_data["turn_id"].as_u64().unwrap();
    let (delta2, delta2_data) = read_sse_event(&mut sse1);
    assert_eq!(delta2, "text_delta");
    assert_eq!(delta2_data["text"], "Will be cancelled");

    let cancel_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/stop HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        cancel_resp.starts_with("HTTP/1.1 202"),
        "POST /api/session/stop failed: {cancel_resp}"
    );

    let (end2, end2_data) = read_sse_event(&mut sse1);
    assert_eq!(end2, "turn_end");
    assert_eq!(end2_data["turn_id"], turn2_id);

    let session_after_cancel = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert!(session_after_cancel["streaming_draft"].is_null());

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn session_stream_auth_rejects_missing_or_invalid_token_and_does_not_block_shutdown() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("sse-auth-shutdown-repo");
    init_git_repo(&repo);

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let bad_token = flip_last_hex_char(&running.token);
    for req in [
        format!(
            "GET /api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            running.port
        ),
        format!(
            "GET /api/session/stream?token={bad_token} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            running.port
        ),
        format!(
            "GET /api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {bad_token}\r\nConnection: close\r\n\r\n",
            running.port
        ),
        format!(
            "GET /api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nCookie: blyte_token={bad_token}\r\nConnection: close\r\n\r\n",
            running.port
        ),
    ] {
        let resp = send_http(running.port, &req);
        let (status, _) = parse_http_status_and_body(&resp);
        assert_eq!(status, 403, "expected 403 for {req:?}, got: {resp}");
    }

    let (_open_sse, headers) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            running.token, running.port
        ),
    );
    assert!(headers.starts_with("HTTP/1.1 200"));

    let stop_started = Instant::now();
    let stop_resp = send_http(
        running.port,
        &format!(
            "POST /api/stop HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        stop_resp.starts_with("HTTP/1.1 202"),
        "POST /api/stop failed: {stop_resp}"
    );

    let exit_code = running.handle.join().unwrap();
    assert_eq!(exit_code, 0);
    assert!(
        stop_started.elapsed() < Duration::from_secs(3),
        "open SSE connection delayed shutdown: {:?}",
        stop_started.elapsed()
    );
}

#[test]
fn session_stream_sse_streams_redacted_shell_chunks_snapshot_and_cancel() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("sse-shell-live-repo");
    init_git_repo(&repo);

    let env_secret = "env-live-shell-secret-88776655";
    let gh_prefix = "ghp_1234567890abcdef";
    let gh_suffix = "1234567890abcdef1234";
    let gh_token = format!("{gh_prefix}{gh_suffix}");
    std::fs::write(repo.join(".env"), format!("LIVE_API_KEY={env_secret}\n")).unwrap();

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let (mut sse1, headers1) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            running.token, running.port
        ),
    );
    assert!(
        headers1.starts_with("HTTP/1.1 200"),
        "expected 200 SSE headers, got: {headers1}"
    );

    let ready_file = repo.join(".shell-mid-ready");
    let release_file = repo.join(".shell-mid-release");
    let script_path = repo.join("stream_test.py");
    let py_script = [
        "import pathlib, sys, time".to_string(),
        format!("sys.stdout.write(\"chunk1 tok={gh_prefix}\")"),
        "sys.stdout.flush()".to_string(),
        "time.sleep(0.08)".to_string(),
        format!("sys.stdout.write(\"{gh_suffix}\\nchunk2 env={env_secret}\\n\")"),
        "sys.stdout.flush()".to_string(),
        format!(
            "pathlib.Path({:?}).write_text(\"ok\")",
            ready_file.to_string_lossy()
        ),
        "deadline = time.time() + 10".to_string(),
        format!(
            "while not pathlib.Path({:?}).exists() and time.time() < deadline:",
            release_file.to_string_lossy()
        ),
        "    time.sleep(0.02)".to_string(),
        "sys.stdout.write(\"chunk3 done\\n\")".to_string(),
        "sys.stdout.flush()".to_string(),
    ]
    .join("\n");
    std::fs::write(&script_path, py_script).unwrap();
    let script = format!("python3 -u stream_test.py {env_secret} {gh_token}");

    let port = running.port;
    let token = running.token.clone();
    let shell_body = serde_json::json!({
        "command": script,
        "quiet": true,
    })
    .to_string();
    let shell_handle = std::thread::spawn(move || {
        send_http(
            port,
            &format!(
                "POST /api/shell HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{shell_body}",
                shell_body.len()
            ),
        )
    });

    let (start_ev, start_data) = read_sse_event(&mut sse1);
    assert_eq!(start_ev, "shell_start");
    let shell_id = start_data["id"].as_u64().expect("numeric shell id");
    assert_eq!(start_data["quiet"], true);
    assert!(
        !start_data["command"].as_str().unwrap().contains(env_secret),
        "shell_start command must redact secrets: {start_data}"
    );
    assert!(
        !start_data["command"].as_str().unwrap().contains(&gh_token),
        "shell_start command must redact token: {start_data}"
    );

    let mut streamed = String::new();
    for _ in 0..16 {
        let (ev_name, ev_data) = read_sse_event(&mut sse1);
        assert_eq!(
            ev_name, "shell_delta",
            "expected shell_delta mid-flight, got {ev_name}: {ev_data}"
        );
        assert_eq!(ev_data["id"], shell_id);
        let chunk = ev_data["chunk"].as_str().unwrap();
        assert!(
            !chunk.contains(gh_prefix),
            "partial github token leaked in shell_delta: {chunk}"
        );
        assert!(
            !chunk.contains(env_secret),
            ".env secret leaked in shell_delta: {chunk}"
        );
        streamed.push_str(chunk);
        if streamed.contains("chunk2 env=") && streamed.contains("[redacted") {
            break;
        }
    }
    assert!(
        streamed.contains("chunk1 tok=[redacted github token]"),
        "expected redacted chunk1 before completion, got: {streamed:?}"
    );
    assert!(
        streamed.contains("chunk2 env=[redacted LIVE_API_KEY]"),
        "expected redacted chunk2 before completion, got: {streamed:?}"
    );

    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready_file.exists() && Instant::now() < ready_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(
        ready_file.exists(),
        "shell command did not reach mid-flight marker"
    );

    let session_mid = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert_eq!(session_mid["streaming_shell"]["id"], shell_id);
    assert_eq!(session_mid["streaming_shell"]["quiet"], true);
    let snap_out = session_mid["streaming_shell"]["output"].as_str().unwrap();
    assert!(
        snap_out.contains("chunk1 tok=[redacted github token]"),
        "snap_out={snap_out}"
    );
    assert!(
        snap_out.contains("chunk2 env=[redacted LIVE_API_KEY]"),
        "snap_out={snap_out}"
    );
    assert!(!snap_out.contains(env_secret));
    assert!(!snap_out.contains(gh_prefix));

    let (mut sse2, headers2) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            running.token, running.port
        ),
    );
    assert!(headers2.starts_with("HTTP/1.1 200"));
    let (snap_start, snap_start_data) = read_sse_event(&mut sse2);
    assert_eq!(snap_start, "shell_start");
    assert_eq!(snap_start_data["id"], shell_id);
    assert_eq!(snap_start_data["quiet"], true);
    let (snap_delta, snap_delta_data) = read_sse_event(&mut sse2);
    assert_eq!(snap_delta, "shell_delta");
    assert_eq!(snap_delta_data["id"], shell_id);
    assert!(snap_delta_data["chunk"]
        .as_str()
        .unwrap()
        .contains("chunk2 env=[redacted LIVE_API_KEY]"));

    std::fs::write(&release_file, "go").unwrap();

    let mut after_release = String::new();
    let mut end_code = None;
    for _ in 0..16 {
        let (ev_name, ev_data) = read_sse_event(&mut sse1);
        match ev_name.as_str() {
            "shell_delta" => {
                after_release.push_str(ev_data["chunk"].as_str().unwrap());
            }
            "shell_end" => {
                assert_eq!(ev_data["id"], shell_id);
                end_code = ev_data["exit_code"].as_i64();
                break;
            }
            other => panic!("unexpected SSE event: {other} {ev_data}"),
        }
    }
    assert!(
        after_release.contains("chunk3 done"),
        "expected final chunk3 shell_delta, got: {after_release:?}"
    );
    assert_eq!(end_code, Some(0));

    let mut sse2_ended = false;
    for _ in 0..8 {
        let (ev_name, ev_data) = read_sse_event(&mut sse2);
        if ev_name == "shell_end" {
            assert_eq!(ev_data["id"], shell_id);
            assert_eq!(ev_data["exit_code"], 0);
            sse2_ended = true;
            break;
        }
    }
    assert!(sse2_ended, "late-joining SSE client must receive shell_end");

    let shell_resp = shell_handle.join().unwrap();
    assert!(
        shell_resp.starts_with("HTTP/1.1 200"),
        "POST /api/shell failed: {shell_resp}"
    );

    let session_done = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert!(
        session_done["streaming_shell"].is_null(),
        "streaming_shell must clear on completion: {session_done}"
    );

    let events = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session/events?after=0&wait_ms=0 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    let shell_entries: Vec<_> = events["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "shell_command")
        .collect();
    assert_eq!(shell_entries.len(), 1);
    assert_eq!(shell_entries[0]["exit_code"], 0);
    let persisted_out = shell_entries[0]["output"].as_str().unwrap();
    assert!(persisted_out.contains("chunk3 done"));
    assert!(!persisted_out.contains(env_secret));
    assert!(!persisted_out.contains(gh_prefix));

    let cancel_body = serde_json::json!({
        "command": "sleep 30",
        "quiet": true,
    })
    .to_string();
    let port2 = running.port;
    let token2 = running.token.clone();
    let cancel_shell_handle = std::thread::spawn(move || {
        send_http(
            port2,
            &format!(
                "POST /api/shell HTTP/1.1\r\nHost: 127.0.0.1:{port2}\r\nOrigin: http://127.0.0.1:{port2}\r\n{TOKEN_HEADER}: {token2}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{cancel_body}",
                cancel_body.len()
            ),
        )
    });

    let (cancel_start, cancel_start_data) = read_sse_event(&mut sse1);
    assert_eq!(cancel_start, "shell_start");
    let cancel_shell_id = cancel_start_data["id"].as_u64().unwrap();

    let cancel_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/cancel HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        cancel_resp.starts_with("HTTP/1.1 200"),
        "POST /api/session/cancel failed: {cancel_resp}"
    );
    let cancel_json = http_json_body(&cancel_resp);
    assert_eq!(cancel_json["cancelled"], true);
    assert_eq!(cancel_json["kind"], "shell");

    let (cancel_end, cancel_end_data) = read_sse_event(&mut sse1);
    assert_eq!(cancel_end, "shell_end");
    assert_eq!(cancel_end_data["id"], cancel_shell_id);
    assert_eq!(cancel_end_data["exit_code"], 130);

    let cancelled_shell_resp = cancel_shell_handle.join().unwrap();
    assert!(cancelled_shell_resp.starts_with("HTTP/1.1 200"));

    let session_after_cancel = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert!(session_after_cancel["streaming_shell"].is_null());

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn session_shell_background_and_kill_http_sse_flow() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("sse-shell-bg-repo");
    init_git_repo(&repo);

    let running = start_stoppable_surface_with_args(
        &repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let unauth_bg = send_http(
        running.port,
        &format!(
            "POST /api/session/shell/background HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            running.port, running.port
        ),
    );
    assert!(unauth_bg.starts_with("HTTP/1.1 403"));

    let idle_bg = send_http(
        running.port,
        &format!(
            "POST /api/session/shell/background HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        idle_bg.starts_with("HTTP/1.1 409"),
        "expected 409 when no foreground shell is running: {idle_bg}"
    );

    let missing_kill = send_http(
        running.port,
        &format!(
            "POST /api/session/shell/sh-404/kill HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        missing_kill.starts_with("HTTP/1.1 404"),
        "expected 404 when killing unknown background job: {missing_kill}"
    );

    let (mut sse, sse_head) = open_sse_stream(
        running.port,
        &format!(
            "GET /api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: text/event-stream\r\nConnection: keep-alive\r\n\r\n",
            running.token, running.port
        ),
    );
    assert!(sse_head.starts_with("HTTP/1.1 200"));

    let pad = ".".repeat(512);
    let shell_body = serde_json::json!({
        "command": format!("printf 'bg-line-1\\n'; sleep 0.25; printf 'bg-line-2\\n{pad}\\n'; sleep 30"),
        "quiet": true,
    })
    .to_string();
    let port = running.port;
    let token = running.token.clone();
    let shell_handle = std::thread::spawn(move || {
        send_http(
            port,
            &format!(
                "POST /api/shell HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{shell_body}",
                shell_body.len()
            ),
        )
    });

    let (start_ev, start_data) = read_sse_event(&mut sse);
    assert_eq!(start_ev, "shell_start");
    let shell_id = start_data["id"].as_u64().unwrap();
    let job_id = start_data["job_id"]
        .as_str()
        .expect("shell_start must include job_id")
        .to_string();

    let bg_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/shell/background HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        bg_resp.starts_with("HTTP/1.1 200"),
        "POST /api/session/shell/background failed: {bg_resp}"
    );
    let bg_json = http_json_body(&bg_resp);
    assert_eq!(bg_json["ok"], true);
    assert_eq!(bg_json["job_id"], job_id);

    let post_shell_raw = shell_handle.join().unwrap();
    assert!(
        post_shell_raw.starts_with("HTTP/1.1 202"),
        "POST /api/shell must unblock with 202 when backgrounded: {post_shell_raw}"
    );
    let post_shell_json = http_json_body(&post_shell_raw);
    assert_eq!(post_shell_json["backgrounded"], true);
    assert_eq!(post_shell_json["job_id"], job_id);

    let mut saw_bg_ev = false;
    let mut saw_line_2 = false;
    for _ in 0..12 {
        let (ev_name, ev_data) = read_sse_event(&mut sse);
        if ev_name == "shell_backgrounded" {
            assert_eq!(ev_data["id"], shell_id);
            assert_eq!(ev_data["job_id"], job_id);
            saw_bg_ev = true;
        } else if ev_name == "shell_delta" {
            assert_eq!(ev_data["job_id"], job_id);
            if ev_data["chunk"]
                .as_str()
                .unwrap_or("")
                .contains("bg-line-2")
            {
                saw_line_2 = true;
            }
        }
        if saw_bg_ev && saw_line_2 {
            break;
        }
    }
    assert!(saw_bg_ev, "expected shell_backgrounded SSE event");
    assert!(
        saw_line_2,
        "expected live shell_delta while shell is running in background"
    );

    let session_mid = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert_eq!(session_mid["busy"], false);
    assert!(session_mid["streaming_shell"].is_null());
    let bg_list = session_mid["background_shells"].as_array().unwrap();
    assert_eq!(bg_list.len(), 1);
    assert_eq!(bg_list[0]["job_id"], job_id);
    assert!(bg_list[0]["output"].as_str().unwrap().contains("bg-line-2"));

    let fg_body = serde_json::json!({
        "command": "echo foreground-unblocked",
        "quiet": true,
    })
    .to_string();
    let fg_resp = send_http(
        running.port,
        &format!(
            "POST /api/shell HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            running.port, running.port, TOKEN_HEADER, running.token, fg_body.len(), fg_body
        ),
    );
    assert!(
        fg_resp.starts_with("HTTP/1.1 200"),
        "new foreground shell must complete while background shell sleeps: {fg_resp}"
    );
    assert!(http_json_body(&fg_resp)["output"]
        .as_str()
        .unwrap()
        .contains("foreground-unblocked"));

    let kill_resp = send_http(
        running.port,
        &format!(
            "POST /api/session/shell/{}/kill HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\n{}: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            job_id, running.port, running.port, TOKEN_HEADER, running.token
        ),
    );
    assert!(
        kill_resp.starts_with("HTTP/1.1 200"),
        "POST /api/session/shell/<job_id>/kill failed: {kill_resp}"
    );
    assert_eq!(http_json_body(&kill_resp)["ok"], true);

    let mut saw_bg_end = false;
    for _ in 0..16 {
        let (ev_name, ev_data) = read_sse_event(&mut sse);
        if ev_name == "shell_end" && ev_data["job_id"] == job_id {
            assert_eq!(ev_data["exit_code"], 130);
            saw_bg_end = true;
            break;
        }
    }
    assert!(saw_bg_end, "expected shell_end for killed background job");

    let session_done = http_json_body(&send_http(
        running.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            running.port, TOKEN_HEADER, running.token
        ),
    ));
    assert_eq!(session_done["background_shells"], serde_json::json!([]));

    running.stop.store(true, Ordering::Relaxed);
    assert_eq!(running.handle.join().unwrap(), 0);
}

#[test]
fn resume_does_not_swallow_unreadable_or_corrupt_entries_jsonl_on_context_reset_check() {
    let dir = tempfile::tempdir().unwrap();
    let conv_path = dir.path().join("conversation.jsonl");
    let mut fresh_store =
        blyte_cli::conversation_store::ConversationStore::new_for_fresh(conv_path.clone()).unwrap();
    fresh_store
        .rewrite(
            Some("gemini-4-neon"),
            None,
            &[blyte_provider::Message::User("kept".into())],
        )
        .unwrap();
    drop(fresh_store);
    let (mut store, mut loaded) =
        blyte_cli::conversation_store::ConversationStore::load(conv_path).unwrap();
    assert!(loaded.is_some());

    let corrupt_path = dir.path().join("corrupt-entries.jsonl");
    std::fs::write(&corrupt_path, "{not-valid-json\n{\"seq\":1}\n").unwrap();
    let corrupt_err = blyte_cli::serve::apply_resume_context_reset(
        &corrupt_path,
        &mut loaded,
        &mut store,
        "gemini-4-neon",
    )
    .expect_err("corrupt entries.jsonl must not be silently swallowed");
    assert!(
        corrupt_err.contains("corrupt-entries.jsonl"),
        "unexpected error: {corrupt_err}"
    );
    assert!(loaded.is_some());

    let unreadable_dir_path = dir.path().join("unreadable-entries.jsonl");
    std::fs::create_dir(&unreadable_dir_path).unwrap();
    let unreadable_err = blyte_cli::serve::apply_resume_context_reset(
        &unreadable_dir_path,
        &mut loaded,
        &mut store,
        "gemini-4-neon",
    )
    .expect_err("unreadable entries.jsonl must not be silently swallowed");
    assert!(
        unreadable_err.contains("unreadable-entries.jsonl"),
        "unexpected error: {unreadable_err}"
    );

    let reset_path = dir.path().join("reset-entries.jsonl");
    let reset_entry = blyte_cli::session::Entry {
        seq: 1,
        ts: 1_700_000_000,
        body: EntryBody::ContextReset,
    };
    std::fs::write(
        &reset_path,
        format!("{}\n", serde_json::to_string(&reset_entry).unwrap()),
    )
    .unwrap();
    let cleared = blyte_cli::serve::apply_resume_context_reset(
        &reset_path,
        &mut loaded,
        &mut store,
        "gemini-4-neon",
    )
    .unwrap();
    assert!(cleared);
    assert!(loaded.is_none());
}

#[test]
fn provider_health_endpoint_requires_auth_caches_supports_force_and_redacts_secrets() {
    use blyte_provider::health::ProviderHealthStatus;

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("health-repo");
    init_git_repo(&repo);
    write_file(
        &repo.join("blyte.toml"),
        "[dispatch]\nmodel = \"gemini-4-neon\"\n",
    );
    let (surface, _calls) = make_surface(repo, vec![]);

    let unauth = route(
        &surface,
        &Request {
            method: "GET".to_string(),
            path: "/api/health/provider".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
        1_700_000_000,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = flip_last_hex_char(&surface.token);
    let bad_auth = route(
        &surface,
        &Request {
            method: "GET".to_string(),
            path: "/api/health/provider".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_ascii_lowercase(), wrong_tok)],
            body: Vec::new(),
        },
        1_700_000_000,
    );
    assert_eq!(bad_auth.status, 403);

    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let secret = concat!("ya29.", "test_access_token_secret_1234567890");
    let next_result = Arc::new(Mutex::new(ProviderHealthStatus::AuthExpired {
        provider: "vertex".to_string(),
        message: format!("Vertex ADC token expired (debug {secret})"),
        recovery_command: Some("gcloud auth application-default login".to_string()),
    }));

    let calls_cb = Arc::clone(&calls);
    let next_cb = Arc::clone(&next_result);
    surface.set_provider_health_checker(Arc::new(move |_model: &str| {
        calls_cb.fetch_add(1, Ordering::SeqCst);
        next_cb.lock().unwrap().clone()
    }));

    let t0 = 1_700_000_000;
    let first = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(first.status, 200);
    let first_json = parse_json(&first);
    assert_eq!(first_json["status"], "auth_expired");
    assert_eq!(first_json["provider"], "vertex");
    assert_eq!(
        first_json["remediation"],
        "gcloud auth application-default login"
    );
    let first_msg = first_json["message"].as_str().unwrap();
    assert!(
        !first_msg.contains(secret),
        "health message must redact secrets, got: {first_msg}"
    );
    assert!(
        first_msg.contains("[REDACTED]"),
        "expected redaction marker, got: {first_msg}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    *next_result.lock().unwrap() = ProviderHealthStatus::Healthy;

    let cached = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 15,
    );
    assert_eq!(cached.status, 200);
    let cached_json = parse_json(&cached);
    assert_eq!(cached_json["status"], "auth_expired");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    let forced = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 20,
    );
    assert_eq!(forced.status, 200);
    let forced_json = parse_json(&forced);
    assert_eq!(forced_json["status"], "healthy");
    assert_eq!(forced_json["remediation"], "");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let expired_ttl = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 90,
    );
    assert_eq!(expired_ttl.status, 200);
    assert_eq!(parse_json(&expired_ttl)["status"], "healthy");
    assert_eq!(calls.load(Ordering::SeqCst), 3);
}

#[test]
fn provider_health_surfaces_expired_dispatch_provider_and_sets_can_reauth() {
    use blyte_provider::health::ProviderHealthStatus;

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("dispatch-health-repo");
    init_git_repo(&repo);
    write_file(
        &repo.join("blyte.toml"),
        "[dispatch]\nmodel = \"vertex/gemini-2.5-pro\"\n",
    );
    let (surface, _calls) = make_surface(repo.clone(), vec![]);

    surface.set_provider_health_checker(Arc::new(|model: &str| {
        if model.starts_with("vertex/") {
            ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "Vertex ADC credentials expired".to_string(),
                recovery_command: Some("gcloud auth application-default login".to_string()),
            }
        } else if model.starts_with("anthropic/") {
            ProviderHealthStatus::Misconfigured {
                provider: "anthropic".to_string(),
                message: "ANTHROPIC_API_KEY is not set".to_string(),
            }
        } else if model.starts_with("chatgpt/") {
            ProviderHealthStatus::AuthExpired {
                provider: "chatgpt".to_string(),
                message: "ChatGPT OAuth token expired".to_string(),
                recovery_command: Some("codex login".to_string()),
            }
        } else {
            ProviderHealthStatus::Healthy
        }
    }));

    let t0 = 1_700_000_100;
    let res = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(res.status, 200);
    let json = parse_json(&res);
    assert_eq!(json["status"], "auth_expired");
    assert_eq!(json["provider"], "vertex");
    assert_eq!(json["scope"], "dispatch");
    assert_eq!(json["can_reauth"], true);
    assert_eq!(json["reauth_in_progress"], false);
    assert!(json["reauth_error"].is_null());
    assert_eq!(json["remediation"], "gcloud auth application-default login");

    let providers = json["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0]["scope"], "surface");
    assert_eq!(providers[0]["provider"], "gemini");
    assert_eq!(providers[0]["status"], "healthy");
    assert_eq!(providers[0]["can_reauth"], false);
    assert_eq!(providers[1]["scope"], "dispatch");
    assert_eq!(providers[1]["provider"], "vertex");
    assert_eq!(providers[1]["status"], "auth_expired");
    assert_eq!(providers[1]["can_reauth"], true);

    write_file(
        &repo.join("blyte.toml"),
        "[dispatch]\nmodel = \"anthropic/claude-sonnet-4-6\"\n",
    );
    let res_api_key = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 5,
    );
    assert_eq!(res_api_key.status, 200);
    let api_key_json = parse_json(&res_api_key);
    assert_eq!(api_key_json["status"], "misconfigured");
    assert_eq!(api_key_json["provider"], "anthropic");
    assert_eq!(api_key_json["scope"], "dispatch");
    assert_eq!(api_key_json["can_reauth"], false);

    write_file(
        &repo.join("blyte.toml"),
        "[dispatch]\nmodel = \"chatgpt/gpt-5.5\"\n",
    );
    let res_chatgpt = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 10,
    );
    assert_eq!(res_chatgpt.status, 200);
    let chatgpt_json = parse_json(&res_chatgpt);
    assert_eq!(chatgpt_json["status"], "auth_expired");
    assert_eq!(chatgpt_json["provider"], "chatgpt");
    assert_eq!(chatgpt_json["scope"], "dispatch");
    assert_eq!(chatgpt_json["can_reauth"], true);
}

#[test]
fn provider_reauth_endpoint_enforces_auth_validation_concurrency_cache_invalidation_and_redaction()
{
    use blyte_provider::health::ProviderHealthStatus;
    use std::sync::mpsc;

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("reauth-repo");
    init_git_repo(&repo);
    write_file(
        &repo.join("blyte.toml"),
        "[dispatch]\nmodel = \"vertex/gemini-2.5-pro\"\n",
    );
    let (surface, _calls) = make_surface(repo.clone(), vec![]);
    let t0 = 1_700_000_200;

    let unauth = route(
        &surface,
        &post_json_headers(
            "/api/health/provider/reauth",
            &serde_json::json!({}),
            vec![],
        ),
        t0,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = flip_last_hex_char(&surface.token);
    let bad_auth = route(
        &surface,
        &post_json_headers(
            "/api/health/provider/reauth",
            &serde_json::json!({}),
            vec![(TOKEN_HEADER, &wrong_tok)],
        ),
        t0,
    );
    assert_eq!(bad_auth.status, 403);

    for non_browser in ["anthropic", "openai", "gemini", "openrouter", "ollama"] {
        let bad_provider = route(
            &surface,
            &post_json(
                &surface,
                "/api/health/provider/reauth",
                &serde_json::json!({ "provider": non_browser }),
            ),
            t0,
        );
        assert_eq!(
            bad_provider.status, 400,
            "expected 400 for non-browser provider {non_browser}"
        );
    }

    let vertex_healthy = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let vh_cb = Arc::clone(&vertex_healthy);
    let health_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let hc_cb = Arc::clone(&health_calls);
    surface.set_provider_health_checker(Arc::new(move |model: &str| {
        hc_cb.fetch_add(1, Ordering::SeqCst);
        if model.starts_with("vertex/") && !vh_cb.load(Ordering::SeqCst) {
            ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "Vertex ADC expired".to_string(),
                recovery_command: Some("gcloud auth application-default login".to_string()),
            }
        } else {
            ProviderHealthStatus::Healthy
        }
    }));

    let initial = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(initial.status, 200);
    assert_eq!(parse_json(&initial)["status"], "auth_expired");
    assert_eq!(parse_json(&initial)["provider"], "vertex");
    let calls_after_initial = health_calls.load(Ordering::SeqCst);

    let (started_tx, started_rx) = mpsc::channel::<String>();
    let (release_tx, release_rx) = mpsc::channel::<Result<(), String>>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let started_tx = Arc::new(Mutex::new(started_tx));

    let started_cb = Arc::clone(&started_tx);
    let release_cb = Arc::clone(&release_rx);
    surface.set_provider_reauth_runner(Arc::new(move |provider: &str| {
        started_cb
            .lock()
            .unwrap()
            .send(provider.to_string())
            .unwrap();
        release_cb.lock().unwrap().recv().unwrap()
    }));

    let started = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({}),
        ),
        t0 + 1,
    );
    assert_eq!(started.status, 202);
    let started_json = parse_json(&started);
    assert_eq!(started_json["started"], true);
    assert_eq!(started_json["provider"], "vertex");

    let invoked_provider = started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("reauth runner was not invoked");
    assert_eq!(invoked_provider, "vertex");

    let in_progress_health = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 2,
    );
    assert_eq!(in_progress_health.status, 200);
    let in_progress_json = parse_json(&in_progress_health);
    assert_eq!(in_progress_json["reauth_in_progress"], true);
    assert!(in_progress_json["reauth_error"].is_null());

    let conflict = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "vertex" }),
        ),
        t0 + 3,
    );
    assert_eq!(conflict.status, 409);

    vertex_healthy.store(true, Ordering::SeqCst);
    release_tx.send(Ok(())).unwrap();

    let mut finished_json = serde_json::Value::Null;
    for _ in 0..100 {
        let poll = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 4,
        );
        assert_eq!(poll.status, 200);
        let body = parse_json(&poll);
        if body["reauth_in_progress"] == false {
            finished_json = body;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(finished_json["reauth_in_progress"], false);
    assert_eq!(finished_json["status"], "healthy");
    assert!(finished_json["reauth_error"].is_null());
    assert!(
        health_calls.load(Ordering::SeqCst) > calls_after_initial,
        "reauth completion must invalidate cached health result"
    );

    vertex_healthy.store(false, Ordering::SeqCst);
    let expired_again = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 5,
    );
    assert_eq!(parse_json(&expired_again)["status"], "auth_expired");

    let secret = concat!("ya29.", "reauth_secret_token_9876543210");
    let fail_started = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "vertex" }),
        ),
        t0 + 6,
    );
    assert_eq!(fail_started.status, 202);
    let _ = started_rx
        .recv_timeout(std::time::Duration::from_secs(2))
        .expect("second reauth runner invocation missing");
    release_tx
        .send(Err(format!(
            "gcloud auth application-default login failed: token {secret} rejected"
        )))
        .unwrap();

    let mut failed_json = serde_json::Value::Null;
    for _ in 0..100 {
        let poll = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 7,
        );
        assert_eq!(poll.status, 200);
        let body = parse_json(&poll);
        if body["reauth_in_progress"] == false {
            failed_json = body;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(failed_json["reauth_in_progress"], false);
    assert_eq!(failed_json["status"], "auth_expired");
    let reauth_err = failed_json["reauth_error"]
        .as_str()
        .expect("expected redacted reauth_error");
    assert!(
        !reauth_err.contains(secret),
        "reauth_error must redact secrets, got: {reauth_err}"
    );
    assert!(
        reauth_err.contains("[REDACTED]"),
        "expected redaction marker in reauth_error, got: {reauth_err}"
    );

    vertex_healthy.store(true, Ordering::SeqCst);
    let recovered = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 8,
    );
    assert_eq!(recovered.status, 200);
    let recovered_json = parse_json(&recovered);
    assert_eq!(recovered_json["status"], "healthy");
    assert!(
        recovered_json["reauth_error"].is_null(),
        "reauth_error must clear once healthy"
    );
}

#[test]
fn provider_health_surfaces_custom_auth_check_and_preserves_llm_priority() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("custom-auth-health-repo");
    init_repo_with_commit(&repo);
    write_file(
        &repo.join("blyte.toml"),
        r#"[dispatch]
model = "vertex/gemini-4-argon"

[[surface.auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity >/dev/null"
login = "aws-sso login -S default"
"#,
    );
    let user_checks_file = d.path().join("user-auth-checks.toml");
    write_file(
        &user_checks_file,
        r#"[[auth_checks]]
name = "AWS SSO"
check = "stale-user-check"
login = "stale-user-login"

[[auth_checks]]
name = "Vault"
check = "vault token lookup >/dev/null"
login = "vault login -method=oidc"
"#,
    );

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    surface.set_custom_auth_checks_user_path(Some(user_checks_file));

    let dispatch_healthy = Arc::new(AtomicBool::new(true));
    let dispatch_healthy_cb = Arc::clone(&dispatch_healthy);
    surface.set_provider_health_checker(Arc::new(move |model| {
        if model.starts_with("vertex/") && !dispatch_healthy_cb.load(Ordering::SeqCst) {
            blyte_provider::health::ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "Vertex ADC expired".to_string(),
                recovery_command: Some("gcloud auth application-default login".to_string()),
            }
        } else {
            blyte_provider::health::ProviderHealthStatus::Healthy
        }
    }));

    let aws_healthy = Arc::new(AtomicBool::new(false));
    let aws_healthy_cb = Arc::clone(&aws_healthy);
    let custom_check_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let custom_check_calls_cb = Arc::clone(&custom_check_calls);
    let leak_token = "ya29.aws_secret_leak_12345";
    surface.set_custom_auth_checker(Arc::new(move |cfg, _cwd| {
        custom_check_calls_cb.fetch_add(1, Ordering::SeqCst);
        let login_command = cfg.login.trim().to_string();
        let can_reauth = !login_command.is_empty();
        if cfg.name == "AWS SSO" && !aws_healthy_cb.load(Ordering::SeqCst) {
            blyte_cli::auth_checks::CustomAuthCheckResult {
                name: cfg.name.clone(),
                healthy: false,
                message: format!("SSO token expired: Bearer {leak_token}"),
                login_command,
                can_reauth,
            }
        } else {
            blyte_cli::auth_checks::CustomAuthCheckResult {
                name: cfg.name.clone(),
                healthy: true,
                message: String::new(),
                login_command,
                can_reauth,
            }
        }
    }));

    let t0 = now_secs();
    let resp = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(resp.status, 200);
    let json = parse_json(&resp);
    assert_eq!(json["status"], "auth_expired");
    assert_eq!(json["scope"], "custom");
    assert_eq!(json["provider"], "AWS SSO");
    assert_eq!(json["can_reauth"], true);
    assert_eq!(json["remediation"], "aws-sso login -S default");
    let msg = json["message"].as_str().unwrap_or("");
    assert!(!msg.contains(leak_token), "secret leaked in message: {msg}");
    assert!(
        msg.contains("[REDACTED]"),
        "expected redaction marker: {msg}"
    );

    let providers = json["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 4);
    assert_eq!(providers[0]["scope"], "surface");
    assert_eq!(providers[0]["status"], "healthy");
    assert_eq!(providers[1]["scope"], "dispatch");
    assert_eq!(providers[1]["status"], "healthy");
    assert_eq!(providers[2]["scope"], "custom");
    assert_eq!(providers[2]["provider"], "AWS SSO");
    assert_eq!(providers[2]["status"], "auth_expired");
    assert_eq!(providers[2]["can_reauth"], true);
    assert_eq!(providers[2]["remediation"], "aws-sso login -S default");
    assert_eq!(providers[3]["scope"], "custom");
    assert_eq!(providers[3]["provider"], "Vault");
    assert_eq!(providers[3]["status"], "healthy");
    assert_eq!(providers[3]["can_reauth"], true);
    assert_eq!(providers[3]["remediation"], "vault login -method=oidc");
    assert_eq!(custom_check_calls.load(Ordering::SeqCst), 2);

    let cached = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 10,
    );
    assert_eq!(cached.status, 200);
    assert_eq!(custom_check_calls.load(Ordering::SeqCst), 2);

    dispatch_healthy.store(false, Ordering::SeqCst);
    let llm_priority = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 11,
    );
    assert_eq!(llm_priority.status, 200);
    let llm_json = parse_json(&llm_priority);
    assert_eq!(llm_json["status"], "auth_expired");
    assert_eq!(llm_json["scope"], "dispatch");
    assert_eq!(llm_json["provider"], "vertex");
    assert_eq!(custom_check_calls.load(Ordering::SeqCst), 4);

    dispatch_healthy.store(true, Ordering::SeqCst);
    aws_healthy.store(true, Ordering::SeqCst);
    let all_healthy = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 12,
    );
    assert_eq!(all_healthy.status, 200);
    let healthy_json = parse_json(&all_healthy);
    assert_eq!(healthy_json["status"], "healthy");
    assert_eq!(healthy_json["scope"], "surface");
}

#[test]
fn provider_reauth_runs_custom_auth_login_invalidates_cache_and_redacts_error() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("custom-auth-reauth-repo");
    init_repo_with_commit(&repo);
    write_file(
        &repo.join("blyte.toml"),
        r#"[[surface.auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity >/dev/null"
login = "aws-sso login -S default"
"#,
    );

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    surface.set_provider_health_checker(Arc::new(|_| {
        blyte_provider::health::ProviderHealthStatus::Healthy
    }));

    let aws_healthy = Arc::new(AtomicBool::new(false));
    let aws_healthy_cb = Arc::clone(&aws_healthy);
    let check_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let check_calls_cb = Arc::clone(&check_calls);
    surface.set_custom_auth_checker(Arc::new(move |cfg, _cwd| {
        check_calls_cb.fetch_add(1, Ordering::SeqCst);
        let login_command = cfg.login.trim().to_string();
        let can_reauth = !login_command.is_empty();
        if cfg.name == "AWS SSO" && !aws_healthy_cb.load(Ordering::SeqCst) {
            blyte_cli::auth_checks::CustomAuthCheckResult {
                name: cfg.name.clone(),
                healthy: false,
                message: "SSO session expired".to_string(),
                login_command,
                can_reauth,
            }
        } else {
            blyte_cli::auth_checks::CustomAuthCheckResult {
                name: cfg.name.clone(),
                healthy: true,
                message: String::new(),
                login_command,
                can_reauth,
            }
        }
    }));

    let t0 = now_secs();
    let initial = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(initial.status, 200);
    assert_eq!(parse_json(&initial)["provider"], "AWS SSO");
    let calls_before_reauth = check_calls.load(Ordering::SeqCst);

    let unknown_provider = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "UnknownCheck" }),
        ),
        t0 + 1,
    );
    assert_eq!(unknown_provider.status, 400);

    struct CustomLoginCall {
        name: String,
        login: String,
        cwd: PathBuf,
        timeout: Duration,
    }
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let started = Arc::new((Mutex::new(false), Condvar::new()));
    let next_result: Arc<Mutex<Result<(), String>>> = Arc::new(Mutex::new(Ok(())));
    let recorded_invocations: Arc<Mutex<Vec<CustomLoginCall>>> = Arc::new(Mutex::new(Vec::new()));

    let gate_cb = Arc::clone(&gate);
    let started_cb = Arc::clone(&started);
    let next_result_cb = Arc::clone(&next_result);
    let recorded_cb = Arc::clone(&recorded_invocations);
    let aws_healthy_login = Arc::clone(&aws_healthy);
    surface.set_custom_auth_login_runner(Arc::new(move |cfg, cwd, timeout| {
        recorded_cb.lock().unwrap().push(CustomLoginCall {
            name: cfg.name.clone(),
            login: cfg.login.clone(),
            cwd: cwd.to_path_buf(),
            timeout,
        });
        {
            let (lock, cv) = &*started_cb;
            let mut flag = lock.lock().unwrap();
            *flag = true;
            cv.notify_all();
        }
        {
            let (lock, cv) = &*gate_cb;
            let mut open = lock.lock().unwrap();
            while !*open {
                open = cv.wait(open).unwrap();
            }
        }
        let res = next_result_cb.lock().unwrap().clone();
        if res.is_ok() {
            aws_healthy_login.store(true, Ordering::SeqCst);
        }
        res
    }));

    let start_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "AWS SSO" }),
        ),
        t0 + 2,
    );
    assert_eq!(start_resp.status, 202);
    let start_json = parse_json(&start_resp);
    assert_eq!(start_json["started"], true);
    assert_eq!(start_json["provider"], "AWS SSO");

    {
        let (lock, cv) = &*started;
        let mut flag = lock.lock().unwrap();
        while !*flag {
            flag = cv.wait_timeout(flag, WAIT).unwrap().0;
        }
    }

    let conflict = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "AWS SSO" }),
        ),
        t0 + 2,
    );
    assert_eq!(conflict.status, 409);

    let in_flight = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![]),
        t0 + 3,
    );
    assert_eq!(in_flight.status, 200);
    assert_eq!(parse_json(&in_flight)["reauth_in_progress"], true);

    {
        let (lock, cv) = &*gate;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let deadline = Instant::now() + WAIT;
    let mut after_ok = serde_json::Value::Null;
    while Instant::now() < deadline {
        let r = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 4,
        );
        after_ok = parse_json(&r);
        if after_ok["reauth_in_progress"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(after_ok["reauth_in_progress"], false);
    assert_eq!(after_ok["status"], "healthy");
    assert!(after_ok["reauth_error"].is_null());
    assert!(
        check_calls.load(Ordering::SeqCst) > calls_before_reauth,
        "health cache must be invalidated after custom reauth succeeds"
    );

    {
        let calls = recorded_invocations.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].name, "AWS SSO");
        assert_eq!(calls[0].login, "aws-sso login -S default");
        assert_eq!(calls[0].cwd, repo);
        assert_eq!(calls[0].timeout, Duration::from_secs(300));
    }

    aws_healthy.store(false, Ordering::SeqCst);
    let expired_again = route(
        &surface,
        &get(&surface, "/api/health/provider", vec![("force", "1")]),
        t0 + 5,
    );
    assert_eq!(parse_json(&expired_again)["provider"], "AWS SSO");

    let secret = "ya29.custom_reauth_secret_98765";
    *next_result.lock().unwrap() = Err(format!("aws-sso failed with token {secret}"));
    let fail_start = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({}),
        ),
        t0 + 6,
    );
    assert_eq!(fail_start.status, 202);
    assert_eq!(parse_json(&fail_start)["provider"], "AWS SSO");

    let deadline = Instant::now() + WAIT;
    let mut after_err = serde_json::Value::Null;
    while Instant::now() < deadline {
        let r = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 7,
        );
        after_err = parse_json(&r);
        if after_err["reauth_in_progress"] == false && !after_err["reauth_error"].is_null() {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(after_err["reauth_in_progress"], false);
    assert_eq!(after_err["status"], "auth_expired");
    let reauth_err = after_err["reauth_error"]
        .as_str()
        .expect("expected redacted reauth_error");
    assert!(
        !reauth_err.contains(secret),
        "reauth_error must redact secrets, got: {reauth_err}"
    );
    assert!(
        reauth_err.contains("[REDACTED]"),
        "expected redaction marker in reauth_error, got: {reauth_err}"
    );
}

#[test]
fn provider_health_streams_live_redacted_reauth_output_during_custom_login() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("custom-auth-live-output-repo");
    init_repo_with_commit(&repo);
    let release_file = d.path().join("release-custom-login.flag");
    let fake_gh_token = format!("ghp_{}", "c".repeat(36));

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    surface.set_custom_auth_checks_user_path(None);
    surface.set_provider_health_checker(Arc::new(|_| {
        blyte_provider::health::ProviderHealthStatus::Healthy
    }));

    let login_cmd = format!(
        "echo 'Open https://device.sso.example.com/start'; \
         echo 'Enter code: DEV-9988 Bearer live_secret_42 {fake_gh_token} {}'; \
         while [ ! -f '{}' ]; do sleep 0.02; done",
        surface.token,
        release_file.display()
    );
    write_file(
        &repo.join("blyte.toml"),
        &format!(
            "[[surface.auth_checks]]\nname = \"AWS SSO\"\ncheck = \"exit 1\"\nlogin = {login_cmd:?}\n"
        ),
    );

    let aws_healthy = Arc::new(AtomicBool::new(false));
    let aws_healthy_cb = Arc::clone(&aws_healthy);
    surface.set_custom_auth_checker(Arc::new(move |cfg, _cwd| {
        let login_command = cfg.login.trim().to_string();
        let can_reauth = !login_command.is_empty();
        blyte_cli::auth_checks::CustomAuthCheckResult {
            name: cfg.name.clone(),
            healthy: aws_healthy_cb.load(Ordering::SeqCst),
            message: if aws_healthy_cb.load(Ordering::SeqCst) {
                String::new()
            } else {
                "SSO session expired".to_string()
            },
            login_command,
            can_reauth,
        }
    }));

    let t0 = now_secs();
    let initial = route(&surface, &get(&surface, "/api/health/provider", vec![]), t0);
    assert_eq!(initial.status, 200);
    assert!(parse_json(&initial)["reauth_output"].is_null());

    let start_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/health/provider/reauth",
            &serde_json::json!({ "provider": "AWS SSO" }),
        ),
        t0 + 1,
    );
    assert_eq!(start_resp.status, 202);

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut observed_output = String::new();
    while Instant::now() < deadline {
        let poll = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 2,
        );
        let body = parse_json(&poll);
        if body["reauth_in_progress"] == true {
            if let Some(out) = body["reauth_output"].as_str() {
                if out.contains("https://device.sso.example.com/start") && out.contains("DEV-9988")
                {
                    observed_output = out.to_string();
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    assert!(
        observed_output.contains("https://device.sso.example.com/start"),
        "expected device URL in live reauth_output, got: {observed_output:?}"
    );
    assert!(
        observed_output.contains("DEV-9988"),
        "expected user code in live reauth_output, got: {observed_output:?}"
    );
    assert!(
        !observed_output.contains("live_secret_42"),
        "Bearer token must be redacted in reauth_output, got: {observed_output:?}"
    );
    assert!(
        !observed_output.contains(&fake_gh_token),
        "GitHub token must be redacted in reauth_output, got: {observed_output:?}"
    );
    assert!(
        !observed_output.contains(&surface.token),
        "surface token must be redacted in reauth_output, got: {observed_output:?}"
    );

    aws_healthy.store(true, Ordering::SeqCst);
    std::fs::write(&release_file, "ok\n").unwrap();

    let finish_deadline = Instant::now() + Duration::from_secs(5);
    let mut final_body = serde_json::Value::Null;
    while Instant::now() < finish_deadline {
        let poll = route(
            &surface,
            &get(&surface, "/api/health/provider", vec![]),
            t0 + 3,
        );
        final_body = parse_json(&poll);
        if final_body["reauth_in_progress"] == false {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(final_body["reauth_in_progress"], false);
    assert!(final_body["reauth_error"].is_null());
    assert!(
        final_body["reauth_output"].is_null(),
        "reauth_output must clear after reauth finishes, got: {final_body}"
    );
}

#[test]
fn run_log_endpoint_auth_ownership_traversal_ansi_redaction_utf8_and_in_place() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("run-log-repo");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();
    let (surface, _) = make_surface(repo.clone(), Vec::new());

    let unauth = route(
        &surface,
        &Request {
            method: "GET".into(),
            path: "/api/runs/RL1/log".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
        t,
    );
    assert_eq!(unauth.status, 403);

    let bad_tok = flip_last_hex_char(&surface.token);
    let wrong_auth = route(
        &surface,
        &Request {
            method: "GET".into(),
            path: "/api/runs/RL1/log".into(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.into(), bad_tok)],
            body: Vec::new(),
        },
        t,
    );
    assert_eq!(wrong_auth.status, 403);

    for bad_path in [
        "/api/runs/../log",
        "/api/runs/..secret/log",
        "/api/runs/a..b/log",
        "/api/runs/bad$id/log",
    ] {
        let resp = route(&surface, &get(&surface, bad_path, vec![]), t);
        assert_eq!(
            resp.status, 404,
            "path traversal / invalid id {bad_path} must return 404, got {}",
            resp.status
        );
    }

    let missing = route(
        &surface,
        &get(&surface, "/api/runs/NO_SUCH_RUN/log", vec![]),
        t,
    );
    assert_eq!(missing.status, 404);

    write_file(
        &repo.join(".wt/OTHER1.start.json"),
        &format!(
            r#"{{"id":"OTHER1","pid":999999,"started_at":{},"base_sha":"{base_sha}","task_file":"tasks/other.md","research":false,"surface":"s9999999999999999"}}"#,
            t - 20
        ),
    );
    write_file(&repo.join(".wt/OTHER1.log"), "[Turn 1]\nhello\n");
    let foreign = route(&surface, &get(&surface, "/api/runs/OTHER1/log", vec![]), t);
    assert_eq!(foreign.status, 403);
    assert_eq!(
        parse_json(&foreign)["error"],
        "run OTHER1 belongs to another surface"
    );

    let own_surface_id = surface.surface_id.clone();
    write_file(
        &repo.join(".wt/RL1.start.json"),
        &format!(
            r#"{{"id":"RL1","pid":{},"started_at":{},"base_sha":"{base_sha}","task_file":"tasks/rl1.md","research":false,"surface":"{own_surface_id}"}}"#,
            std::process::id(),
            t - 15
        ),
    );
    let pre_log = route(&surface, &get(&surface, "/api/runs/RL1/log", vec![]), t);
    assert_eq!(pre_log.status, 200);
    let pre_json = parse_json(&pre_log);
    assert_eq!(pre_json["id"], "RL1");
    assert_eq!(pre_json["running"], true);
    assert_eq!(pre_json["turns"], 0);
    assert_eq!(pre_json["tail"], "");
    assert_eq!(pre_json["elapsed_secs"], 15);

    let secret_val = ["ghp_", "1234567890abcdef1234567890abcdef1234"].concat();
    let mut big_log = String::new();
    for i in 0..40 {
        big_log.push_str(&format!(
            "line-{i:02} 🦀 日本語テキスト padding-data-0123456789\n"
        ));
    }
    big_log.push_str("\x1b[32m[Turn 1]\x1b[0m\n");
    big_log.push_str(&format!(
        "\x1b[36m●\x1b[0m bash(ANTHROPIC_API_KEY={secret_val})\n"
    ));
    big_log.push_str("\x1b[33m[Turn 2]\x1b[0m\n");
    big_log.push_str(&format!("● read(token={secret_val})\n"));
    big_log.push_str("\x1b[1m⏳ Gate running\x1b[0m\n");
    write_file(&repo.join(".wt/RL1.log"), &big_log);

    let tailed = route(
        &surface,
        &get(
            &surface,
            "/api/runs/RL1/log",
            vec![("tail_bytes", "1024"), ("tail_lines", "6")],
        ),
        t,
    );
    assert_eq!(tailed.status, 200);
    let tj = parse_json(&tailed);
    assert_eq!(tj["running"], true);
    assert_eq!(tj["turns"], 2);
    assert_eq!(tj["gate_running"], true);
    let tail_str = tj["tail"].as_str().unwrap();
    assert!(
        !tail_str.contains('\x1b'),
        "ANSI codes must be stripped: {tail_str:?}"
    );
    assert!(
        !tail_str.contains(&secret_val),
        "secret leaked in tail: {tail_str:?}"
    );
    assert!(
        tail_str.contains("[REDACTED]") || tail_str.contains("[redacted"),
        "expected redaction marker in tail: {tail_str:?}"
    );
    assert!(
        tail_str.contains("[Turn 2]"),
        "expected [Turn 2] in tail: {tail_str:?}"
    );
    assert!(
        tail_str.contains("Gate running"),
        "expected Gate running in tail: {tail_str:?}"
    );
    assert!(
        tail_str.lines().count() <= 6,
        "tail_lines cap must apply: {tail_str:?}"
    );
    assert!(tail_str.len() <= 1024, "tail_bytes cap must apply");
    let last_tool = tj["last_tool"].as_str().unwrap();
    assert!(
        !last_tool.contains(&secret_val),
        "secret leaked in last_tool: {last_tool:?}"
    );
    assert!(
        last_tool.contains("[REDACTED]") || last_tool.contains("[redacted"),
        "expected redaction marker in last_tool: {last_tool:?}"
    );
    let activity = tj["activity"].as_str().unwrap();
    assert!(
        !activity.contains(&secret_val),
        "secret leaked in activity: {activity:?}"
    );

    write_finished_run_summary(
        &repo,
        &d.path().join("tasks/rl1.md"),
        "RL1",
        &base_sha,
        t - 15,
    );
    let finished = route(&surface, &get(&surface, "/api/runs/RL1/log", vec![]), t);
    assert_eq!(finished.status, 200);
    let fj = parse_json(&finished);
    assert_eq!(fj["running"], false);
    assert_eq!(fj["turns"], 3);
    assert!(!fj["tail"].as_str().unwrap().contains(&secret_val));

    let folder = d.path().join("plain-in-place-folder");
    std::fs::create_dir_all(&folder).unwrap();
    let (ip_surface, _) = make_surface(folder.clone(), Vec::new());
    let ip_runs_dir = blyte_cli::dispatch_in_place::records_dir_for(&folder).unwrap();
    std::fs::create_dir_all(&ip_runs_dir).unwrap();
    write_file(
        &ip_runs_dir.join("IP1.start.json"),
        &format!(
            r#"{{"id":"IP1","pid":{},"started_at":{},"task_file":"tasks/ip1.md","research":false,"surface":"{}"}}"#,
            std::process::id(),
            t - 9,
            ip_surface.surface_id
        ),
    );
    write_file(
        &ip_runs_dir.join("IP1.log"),
        "\x1b[32m[Turn 1]\x1b[0m\n● edit(src/app.rs)\nin-place log ok\n",
    );
    let ip_resp = route(
        &ip_surface,
        &get(&ip_surface, "/api/runs/IP1/log", vec![]),
        t,
    );
    assert_eq!(ip_resp.status, 200);
    let ip_json = parse_json(&ip_resp);
    assert_eq!(ip_json["id"], "IP1");
    assert_eq!(ip_json["running"], true);
    assert_eq!(ip_json["turns"], 1);
    assert_eq!(ip_json["last_tool"], "edit(src/app.rs)");
    assert!(ip_json["tail"]
        .as_str()
        .unwrap()
        .contains("in-place log ok"));
    assert!(!ip_json["tail"].as_str().unwrap().contains('\x1b'));
}

#[test]
fn run_log_fails_loudly_when_process_liveness_cannot_be_determined() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("run-log-liveness-err");
    let base_sha = init_repo_with_commit(&repo);
    let t = now_secs();
    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let own_surface_id = surface.surface_id.clone();

    let missing_pid_start = repo.join(".wt/NOPID.start.json");
    write_file(
        &missing_pid_start,
        &format!(
            r#"{{"id":"NOPID","started_at":{},"base_sha":"{base_sha}","task_file":"tasks/nopid.md","research":false,"surface":"{own_surface_id}"}}"#,
            t - 10
        ),
    );
    write_file(&repo.join(".wt/NOPID.log"), "[Turn 1]\nworking\n");
    let resp_missing = route(&surface, &get(&surface, "/api/runs/NOPID/log", vec![]), t);
    assert_eq!(resp_missing.status, 500);
    let err_missing = parse_json(&resp_missing)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        err_missing.contains("NOPID.start.json")
            && err_missing.contains("pid")
            && err_missing.contains("dispatch_pid"),
        "expected error naming start file and missing pid/dispatch_pid, got: {err_missing}"
    );

    let bad_pid_start = repo.join(".wt/BADPID.start.json");
    write_file(
        &bad_pid_start,
        &format!(
            r#"{{"id":"BADPID","pid":"not-an-int","started_at":{},"base_sha":"{base_sha}","task_file":"tasks/badpid.md","research":false,"surface":"{own_surface_id}"}}"#,
            t - 10
        ),
    );
    let resp_bad = route(&surface, &get(&surface, "/api/runs/BADPID/log", vec![]), t);
    assert_eq!(resp_bad.status, 500);
    let err_bad = parse_json(&resp_bad)["error"].as_str().unwrap().to_string();
    assert!(
        err_bad.contains("BADPID.start.json") && err_bad.contains("pid"),
        "expected error naming start file and invalid pid, got: {err_bad}"
    );

    let corrupt_start = repo.join(".wt/CORRUPT.start.json");
    write_file(&corrupt_start, "{not valid json");
    let err_corrupt = blyte_cli::live_runs::read_run_log_snapshot(
        &repo.join(".wt/CORRUPT.log"),
        &corrupt_start,
        &repo.join(".wt/CORRUPT.json"),
        t,
        32_768,
        200,
    )
    .unwrap_err();
    assert!(
        err_corrupt.contains("CORRUPT.start.json"),
        "expected error naming unreadable start file, got: {err_corrupt}"
    );
}

#[test]
fn api_session_context_exposes_cache_hit_and_ttft_and_resets_on_clear() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("telemetry-session-repo");
    init_git_repo(&repo);
    let t = now_secs();

    let (surface, _) = make_surface(
        repo,
        vec![
            Ok(vec![EntryBody::Turn {
                n: 1,
                text: "turn one".into(),
                input_tokens: 40_000,
                output_tokens: 500,
                cost_usd: Some(0.01),
                cached_tokens: Some(30_000),
                thinking_tokens: None,
                first_event_ms: Some(700),
                first_output_ms: Some(900),
                total_ms: Some(2_000),
                retries: None,
                retry_wait_ms: None,
            }]),
            Ok(vec![EntryBody::Turn {
                n: 2,
                text: "turn two".into(),
                input_tokens: 60_000,
                output_tokens: 400,
                cost_usd: Some(0.01),
                cached_tokens: Some(54_000),
                thinking_tokens: None,
                first_event_ms: Some(1_100),
                first_output_ms: None,
                total_ms: Some(2_200),
                retries: None,
                retry_wait_ms: None,
            }]),
        ],
    );

    surface.session.submit("first prompt", Vec::new()).unwrap();
    let deadline = Instant::now() + WAIT;
    while surface.session.info().last_seq < 3 {
        assert!(Instant::now() < deadline, "timed out waiting for turn 1");
        std::thread::sleep(Duration::from_millis(10));
    }

    let r1 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(r1.status, 200);
    let c1 = &parse_json(&r1)["context"];
    assert_eq!(c1["input_tokens"], 40_000);
    assert_eq!(c1["cached_tokens"], 30_000);
    assert_eq!(c1["cache_hit_pct"], 75);
    assert_eq!(c1["session_input_tokens"], 40_000);
    assert_eq!(c1["session_cached_tokens"], 30_000);
    assert_eq!(c1["session_cache_hit_pct"], 75);
    assert_eq!(c1["last_ttft_ms"], 900);
    assert_eq!(c1["avg_ttft_ms"], 900);
    assert_eq!(c1["ttft_samples"], 1);

    surface.session.submit("second prompt", Vec::new()).unwrap();
    let deadline2 = Instant::now() + WAIT;
    while surface.session.info().last_seq < 6 {
        assert!(Instant::now() < deadline2, "timed out waiting for turn 2");
        std::thread::sleep(Duration::from_millis(10));
    }

    let r2 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(r2.status, 200);
    let c2 = &parse_json(&r2)["context"];
    assert_eq!(c2["input_tokens"], 60_000);
    assert_eq!(c2["cached_tokens"], 54_000);
    assert_eq!(c2["cache_hit_pct"], 90);
    assert_eq!(c2["session_input_tokens"], 100_000);
    assert_eq!(c2["session_cached_tokens"], 84_000);
    assert_eq!(c2["session_cache_hit_pct"], 84);
    assert_eq!(c2["last_ttft_ms"], 1_100);
    assert_eq!(c2["avg_ttft_ms"], 1_000);
    assert_eq!(c2["ttft_samples"], 2);

    let clear = route(
        &surface,
        &post_json(&surface, "/api/session/clear", &serde_json::json!({})),
        t,
    );
    assert_eq!(clear.status, 200);

    let r3 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(r3.status, 200);
    let c3 = &parse_json(&r3)["context"];
    assert_eq!(c3["input_tokens"], 0);
    assert!(c3["cached_tokens"].is_null());
    assert!(c3["cache_hit_pct"].is_null());
    assert!(c3["session_cache_hit_pct"].is_null());
    assert_eq!(c3["session_input_tokens"], 0);
    assert_eq!(c3["session_cached_tokens"], 0);
    assert!(c3["last_ttft_ms"].is_null());
    assert_eq!(c3["avg_ttft_ms"], serde_json::Value::Null);
    assert_eq!(c3["ttft_samples"], 0);
}

#[test]
fn surface_web_endpoint_requires_auth_toggles_state_and_reflects_in_session_and_mcp() {
    let dir = tempfile::tempdir().unwrap();
    init_repo_with_commit(dir.path());
    let (surface, _calls) = make_surface(dir.path().to_path_buf(), vec![]);
    let t = now_secs();

    let unauth = route(
        &surface,
        &post_json_headers(
            "/api/surface/web",
            &serde_json::json!({ "enabled": false }),
            vec![],
        ),
        t,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = route(
        &surface,
        &post_json_headers(
            "/api/surface/web",
            &serde_json::json!({ "enabled": false }),
            vec![(TOKEN_HEADER, "wrong-token")],
        ),
        t,
    );
    assert_eq!(wrong_tok.status, 403);

    let s0 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s0.status, 200);
    assert_eq!(parse_json(&s0)["web_enabled"], true);

    let m0 = route(&surface, &get(&surface, "/api/mcp/servers", vec![]), t);
    assert_eq!(m0.status, 200);
    assert_eq!(parse_json(&m0)["web_enabled"], true);

    let bad = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/web",
            &serde_json::json!({ "enabled": "yes" }),
        ),
        t,
    );
    assert_eq!(bad.status, 400);

    let disable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/web",
            &serde_json::json!({ "enabled": false }),
        ),
        t,
    );
    assert_eq!(disable.status, 200);
    assert_eq!(parse_json(&disable)["web_enabled"], false);

    let s1 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s1.status, 200);
    assert_eq!(parse_json(&s1)["web_enabled"], false);

    let m1 = route(&surface, &get(&surface, "/api/mcp/servers", vec![]), t);
    assert_eq!(m1.status, 200);
    assert_eq!(parse_json(&m1)["web_enabled"], false);

    let enable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/web",
            &serde_json::json!({ "enabled": true }),
        ),
        t,
    );
    assert_eq!(enable.status, 200);
    assert_eq!(parse_json(&enable)["web_enabled"], true);

    let s2 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s2.status, 200);
    assert_eq!(parse_json(&s2)["web_enabled"], true);
}

#[test]
fn surface_browser_endpoint_requires_auth_toggles_state_and_closes_active_session() {
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let dir = tempfile::tempdir().unwrap();
    init_repo_with_commit(dir.path());
    let (surface, _calls) = make_surface(dir.path().to_path_buf(), vec![]);
    let t = now_secs();

    let unauth = route(
        &surface,
        &post_json_headers(
            "/api/surface/browser",
            &serde_json::json!({ "enabled": false }),
            vec![],
        ),
        t,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = route(
        &surface,
        &post_json_headers(
            "/api/surface/browser",
            &serde_json::json!({ "enabled": false }),
            vec![(TOKEN_HEADER, "wrong-token")],
        ),
        t,
    );
    assert_eq!(wrong_tok.status, 403);

    let s0 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s0.status, 200);
    assert_eq!(parse_json(&s0)["browser_enabled"], true);

    let m0 = route(&surface, &get(&surface, "/api/mcp/servers", vec![]), t);
    assert_eq!(m0.status, 200);
    assert_eq!(parse_json(&m0)["browser_enabled"], true);

    let bad = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/browser",
            &serde_json::json!({ "enabled": "yes" }),
        ),
        t,
    );
    assert_eq!(bad.status, 400);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut raw = Vec::new();
        let mut b = [0u8; 1];
        while raw.len() < 8192 {
            stream.read_exact(&mut b).unwrap();
            raw.push(b[0]);
            if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
                break;
            }
        }
        let text = String::from_utf8(raw).unwrap();
        let key = text
            .split("\r\n")
            .find_map(|line| {
                let (n, v) = line.split_once(':')?;
                n.trim()
                    .eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_string())
            })
            .unwrap();
        let accept = blyte_cli::browser::ws::compute_accept_key(&key);
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.flush().unwrap();

        loop {
            let mut head = [0u8; 2];
            if stream.read_exact(&mut head).is_err() {
                break;
            }
            let opcode = head[0] & 0x0F;
            let masked = (head[1] & 0x80) != 0;
            let len_code = head[1] & 0x7F;
            let len = match len_code {
                0..=125 => len_code as usize,
                126 => {
                    let mut ext = [0u8; 2];
                    if stream.read_exact(&mut ext).is_err() {
                        break;
                    }
                    u16::from_be_bytes(ext) as usize
                }
                _ => {
                    let mut ext = [0u8; 8];
                    if stream.read_exact(&mut ext).is_err() {
                        break;
                    }
                    u64::from_be_bytes(ext) as usize
                }
            };
            let mask = if masked {
                let mut m = [0u8; 4];
                if stream.read_exact(&mut m).is_err() {
                    break;
                }
                Some(m)
            } else {
                None
            };
            let mut payload = vec![0u8; len];
            if len > 0 && stream.read_exact(&mut payload).is_err() {
                break;
            }
            if let Some(m) = mask {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= m[i & 3];
                }
            }
            if opcode == 0x8 {
                let _ = stream.write_all(&[0x88, 0x02, 0x03, 0xE8]);
                break;
            }
            if opcode != 0x1 {
                continue;
            }
            let msg: serde_json::Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let reply = serde_json::json!({ "id": id, "result": {} }).to_string();
            let reply_bytes = reply.as_bytes();
            let mut frame = vec![0x81, reply_bytes.len() as u8];
            frame.extend_from_slice(reply_bytes);
            stream.write_all(&frame).unwrap();
            stream.flush().unwrap();
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/serve-test");
    let active_browser = std::sync::Arc::new(std::sync::Mutex::new(
        blyte_cli::browser::BrowserSession::connect_cdp(&ws_url).unwrap(),
    ));
    assert!(active_browser.lock().unwrap().is_running());
    surface
        .session
        .replace_browser_session(std::sync::Arc::clone(&active_browser))
        .unwrap();

    let disable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/browser",
            &serde_json::json!({ "enabled": false }),
        ),
        t,
    );
    assert_eq!(disable.status, 200);
    assert_eq!(parse_json(&disable)["browser_enabled"], false);
    assert!(
        !active_browser.lock().unwrap().is_running(),
        "toggling browser off must immediately close active BrowserSession"
    );
    server.join().unwrap();

    let s1 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s1.status, 200);
    assert_eq!(parse_json(&s1)["browser_enabled"], false);

    let m1 = route(&surface, &get(&surface, "/api/mcp/servers", vec![]), t);
    assert_eq!(m1.status, 200);
    assert_eq!(parse_json(&m1)["browser_enabled"], false);

    let enable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/browser",
            &serde_json::json!({ "enabled": true }),
        ),
        t,
    );
    assert_eq!(enable.status, 200);
    assert_eq!(parse_json(&enable)["browser_enabled"], true);

    let s2 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s2.status, 200);
    assert_eq!(parse_json(&s2)["browser_enabled"], true);
}

#[test]
fn serve_fails_when_blyte_toml_is_malformed() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("malformed-config-repo");
    init_repo_with_commit(&repo);
    write_file(&repo.join("blyte.toml"), "[surface\nweb = invalid\n");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let mut opener = |_: &str| {};
    let code = run_with_hooks(
        &SurfaceArgs {
            no_open: true,
            ..Default::default()
        },
        default_repl_config(repo),
        &mut out,
        &mut err,
        &mut opener,
        Arc::new(AtomicBool::new(false)),
    );
    assert_eq!(code, 1);
    let err_str = String::from_utf8(err).unwrap();
    assert!(
        err_str.contains("blyte.toml") && err_str.contains("repository configuration"),
        "expected blyte.toml configuration load error, got: {err_str}"
    );
}

#[test]
fn surfaces_stop_endpoint_auth_not_found_and_stops_only_target_surface() {
    use blyte_cli::serve::{PeerReloadOutcome, PeerStopOutcome, SurfaceControlOps};
    use blyte_cli::surface_registry::{RegistryEntry, SurfaceState};
    use blyte_cli::surface_version::SurfaceRuntimeInfo;

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("surfaces-stop-repo");
    init_repo_with_commit(&repo);
    let (surface, _calls) = make_surface(repo.clone(), Vec::new());

    let unauth = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/surfaces/stop".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: br#"{"id":"surf-b"}"#.to_vec(),
        },
        1_700_000_000,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = flip_last_hex_char(&surface.token);
    let bad_auth = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/surfaces/stop".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_ascii_lowercase(), wrong_tok)],
            body: br#"{"id":"surf-b"}"#.to_vec(),
        },
        1_700_000_000,
    );
    assert_eq!(bad_auth.status, 403);

    let wrong_method = route(
        &surface,
        &get(&surface, "/api/surfaces/stop", vec![]),
        1_700_000_000,
    );
    assert_eq!(wrong_method.status, 405);

    let runtime = SurfaceRuntimeInfo::current().unwrap();
    let entry_self = RegistryEntry {
        id: surface.surface_id.clone(),
        name: surface.surface_name.clone(),
        root: repo.clone(),
        branch: Some("main".to_string()),
        port: 4100,
        pid: std::process::id(),
        started_at: 1_700_000_000,
        doing: "working".to_string(),
        state: SurfaceState::Idle,
        runtime: runtime.clone(),
    };
    let entry_b = RegistryEntry {
        id: "surf-b".to_string(),
        name: "beta".to_string(),
        root: repo.join("beta"),
        branch: Some("feat/beta".to_string()),
        port: 4101,
        pid: std::process::id(),
        started_at: 1_700_000_001,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: runtime.clone(),
    };
    let entry_c = RegistryEntry {
        id: "surf-c".to_string(),
        name: "gamma".to_string(),
        root: repo.join("gamma"),
        branch: Some("feat/gamma".to_string()),
        port: 4102,
        pid: std::process::id(),
        started_at: 1_700_000_002,
        doing: "busy".to_string(),
        state: SurfaceState::Working,
        runtime,
    };

    let live = Arc::new(Mutex::new(vec![entry_self, entry_b, entry_c]));
    let stopped_calls: Arc<Mutex<Vec<(String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let live_cb = Arc::clone(&live);
    let stopped_cb = Arc::clone(&stopped_calls);

    surface.set_surface_control_ops(SurfaceControlOps {
        list_live: Arc::new(move || Ok(live_cb.lock().unwrap().clone())),
        is_stale: Arc::new(|_| Ok(false)),
        stop_peer: Arc::new(move |entry, force| {
            stopped_cb.lock().unwrap().push((entry.id.clone(), force));
            if entry.id == "surf-c" && !force {
                return PeerStopOutcome::Busy("surface gamma is busy with a turn".to_string());
            }
            PeerStopOutcome::Stopped
        }),
        reload_peer: Arc::new(|_| PeerReloadOutcome::Reloaded),
    });

    let empty_id = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "   " }),
        ),
        1_700_000_001,
    );
    assert_eq!(empty_id.status, 400);

    let bad_force = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "surf-b", "force": "yes" }),
        ),
        1_700_000_001,
    );
    assert_eq!(bad_force.status, 400);

    let missing = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "does-not-exist" }),
        ),
        1_700_000_002,
    );
    assert_eq!(missing.status, 404);
    assert!(stopped_calls.lock().unwrap().is_empty());

    let stop_b = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "surf-b" }),
        ),
        1_700_000_003,
    );
    assert_eq!(stop_b.status, 200);
    let stop_b_json = parse_json(&stop_b);
    assert_eq!(stop_b_json["stopped"], true);
    assert_eq!(stop_b_json["id"], "surf-b");
    assert_eq!(
        *stopped_calls.lock().unwrap(),
        vec![("surf-b".to_string(), false)]
    );

    let busy_c = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "surf-c", "force": false }),
        ),
        1_700_000_004,
    );
    assert_eq!(busy_c.status, 409);

    let force_c = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": "surf-c", "force": true }),
        ),
        1_700_000_005,
    );
    assert_eq!(force_c.status, 200);
    let force_c_json = parse_json(&force_c);
    assert_eq!(force_c_json["stopped"], true);
    assert_eq!(force_c_json["id"], "surf-c");
    assert_eq!(
        *stopped_calls.lock().unwrap(),
        vec![
            ("surf-b".to_string(), false),
            ("surf-c".to_string(), false),
            ("surf-c".to_string(), true),
        ]
    );

    let stop_self = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/stop",
            &serde_json::json!({ "id": surface.surface_id }),
        ),
        1_700_000_006,
    );
    assert_eq!(stop_self.status, 202);
    assert_eq!(parse_json(&stop_self)["stopping"], true);
    assert_eq!(stopped_calls.lock().unwrap().len(), 3);
}

#[test]
fn surface_yolo_endpoint_requires_auth_validates_payload_and_toggles_session() {
    let dir = tempfile::tempdir().unwrap();
    init_repo_with_commit(dir.path());
    let (surface, _calls) = make_surface(dir.path().to_path_buf(), vec![]);
    let t = now_secs();

    let s0 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s0.status, 200);
    assert_eq!(parse_json(&s0)["yolo"], false);

    let unauth = route(
        &surface,
        &post_json_headers(
            "/api/surface/yolo",
            &serde_json::json!({ "enabled": true }),
            vec![],
        ),
        t,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = route(
        &surface,
        &post_json_headers(
            "/api/surface/yolo",
            &serde_json::json!({ "enabled": true }),
            vec![(TOKEN_HEADER, "wrong-token")],
        ),
        t,
    );
    assert_eq!(wrong_tok.status, 403);

    let wrong_method = route(&surface, &get(&surface, "/api/surface/yolo", vec![]), t);
    assert_eq!(wrong_method.status, 405);

    let bad_json = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/surface/yolo".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: b"{not json".to_vec(),
        },
        t,
    );
    assert_eq!(bad_json.status, 400);

    let bad_type = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/yolo",
            &serde_json::json!({ "enabled": "yes" }),
        ),
        t,
    );
    assert_eq!(bad_type.status, 400);

    let missing_field = route(
        &surface,
        &post_json(&surface, "/api/surface/yolo", &serde_json::json!({})),
        t,
    );
    assert_eq!(missing_field.status, 400);

    let enable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/yolo",
            &serde_json::json!({ "enabled": true }),
        ),
        t,
    );
    assert_eq!(enable.status, 200);
    assert_eq!(parse_json(&enable)["yolo"], true);
    assert!(surface.session.is_yolo());

    let s1 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s1.status, 200);
    assert_eq!(parse_json(&s1)["yolo"], true);

    let disable = route(
        &surface,
        &post_json(
            &surface,
            "/api/surface/yolo",
            &serde_json::json!({ "enabled": false }),
        ),
        t,
    );
    assert_eq!(disable.status, 200);
    assert_eq!(parse_json(&disable)["yolo"], false);
    assert!(!surface.session.is_yolo());

    let s2 = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(s2.status, 200);
    assert_eq!(parse_json(&s2)["yolo"], false);
}

#[test]
fn yolo_config_defaults_and_reload_args_preserve_yolo_flag() {
    let dir = tempfile::tempdir().unwrap();
    init_repo_with_commit(dir.path());

    let default_cfg = blyte_cli::config::load(dir.path())
        .unwrap()
        .unwrap_or_default();
    assert!(!default_cfg.surface.yolo);

    write_file(&dir.path().join("blyte.toml"), "[surface]\nyolo = true\n");
    let loaded_cfg = blyte_cli::config::load(dir.path()).unwrap().unwrap();
    assert!(loaded_cfg.surface.yolo);

    let repl_cfg = default_repl_config(dir.path().to_path_buf());
    let off_args = SurfaceArgs {
        yolo: false,
        ..Default::default()
    };
    let on_args = SurfaceArgs {
        yolo: true,
        ..Default::default()
    };

    let reload_off = blyte_cli::serve::build_reload_args(
        "surf-1",
        4000,
        &off_args,
        &repl_cfg,
        &[],
        "gemini-4-neon",
        false,
    );
    assert!(!reload_off.iter().any(|a| a == "--yolo"));

    let reload_on = blyte_cli::serve::build_reload_args(
        "surf-1",
        4000,
        &on_args,
        &repl_cfg,
        &[],
        "gemini-4-neon",
        false,
    );
    assert!(reload_on.iter().any(|a| a == "--yolo"));

    let detach_off = blyte_cli::serve::build_detached_args(&off_args, &repl_cfg);
    assert!(!detach_off.iter().any(|a| a == "--yolo"));

    let detach_on = blyte_cli::serve::build_detached_args(&on_args, &repl_cfg);
    assert!(detach_on.iter().any(|a| a == "--yolo"));

    let live_toggled_on = blyte_cli::serve::surface_args_for_reload(&off_args, true);
    let reload_live_on = blyte_cli::serve::build_reload_args(
        "surf-1",
        4000,
        &live_toggled_on,
        &repl_cfg,
        &[],
        "gemini-4-neon",
        false,
    );
    assert!(
        reload_live_on.iter().any(|a| a == "--yolo"),
        "live top-bar YOLO ON toggle must pass --yolo on reload even when started without --yolo"
    );

    let live_toggled_off = blyte_cli::serve::surface_args_for_reload(&on_args, false);
    let reload_live_off = blyte_cli::serve::build_reload_args(
        "surf-1",
        4000,
        &live_toggled_off,
        &repl_cfg,
        &[],
        "gemini-4-neon",
        false,
    );
    assert!(
        !reload_live_off.iter().any(|a| a == "--yolo"),
        "live top-bar YOLO OFF toggle must omit --yolo on reload even when started with --yolo"
    );
}

#[test]
fn surfaces_reload_all_endpoint_auth_reloads_stale_skips_fresh_and_reports_self_reloading() {
    use blyte_cli::serve::{PeerReloadOutcome, PeerStopOutcome, SurfaceControlOps};
    use blyte_cli::surface_registry::{RegistryEntry, SurfaceState};
    use blyte_cli::surface_version::SurfaceRuntimeInfo;
    use std::collections::HashSet;

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("surfaces-reload-all-repo");
    init_repo_with_commit(&repo);
    let (surface, _calls) = make_surface(repo.clone(), Vec::new());

    let unauth = route(
        &surface,
        &Request {
            method: "POST".to_string(),
            path: "/api/surfaces/reload-all".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: b"{}".to_vec(),
        },
        1_700_000_000,
    );
    assert_eq!(unauth.status, 403);

    let wrong_method = route(
        &surface,
        &get(&surface, "/api/surfaces/reload-all", vec![]),
        1_700_000_000,
    );
    assert_eq!(wrong_method.status, 405);

    let runtime = SurfaceRuntimeInfo::current().unwrap();
    let entry_self = RegistryEntry {
        id: surface.surface_id.clone(),
        name: surface.surface_name.clone(),
        root: repo.clone(),
        branch: Some("main".to_string()),
        port: 4200,
        pid: std::process::id(),
        started_at: 1_700_000_000,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: runtime.clone(),
    };
    let entry_fresh = RegistryEntry {
        id: "surf-fresh".to_string(),
        name: "alpha-fresh".to_string(),
        root: repo.join("fresh"),
        branch: None,
        port: 4201,
        pid: std::process::id(),
        started_at: 1_700_000_001,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: runtime.clone(),
    };
    let entry_stale_ok = RegistryEntry {
        id: "surf-stale-ok".to_string(),
        name: "beta-stale".to_string(),
        root: repo.join("stale-ok"),
        branch: None,
        port: 4202,
        pid: std::process::id(),
        started_at: 1_700_000_002,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: runtime.clone(),
    };
    let entry_stale_busy = RegistryEntry {
        id: "surf-stale-busy".to_string(),
        name: "gamma-busy".to_string(),
        root: repo.join("stale-busy"),
        branch: None,
        port: 4203,
        pid: std::process::id(),
        started_at: 1_700_000_003,
        doing: "working".to_string(),
        state: SurfaceState::Working,
        runtime,
    };

    let live = Arc::new(Mutex::new(vec![
        entry_self,
        entry_fresh,
        entry_stale_ok,
        entry_stale_busy,
    ]));
    let stale_ids: Arc<Mutex<HashSet<String>>> = Arc::new(Mutex::new(HashSet::new()));
    let reload_calls: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

    let live_cb = Arc::clone(&live);
    let stale_cb = Arc::clone(&stale_ids);
    let reload_cb = Arc::clone(&reload_calls);
    surface.set_surface_control_ops(SurfaceControlOps {
        list_live: Arc::new(move || Ok(live_cb.lock().unwrap().clone())),
        is_stale: Arc::new(move |entry| Ok(stale_cb.lock().unwrap().contains(&entry.id))),
        stop_peer: Arc::new(|_, _| PeerStopOutcome::Stopped),
        reload_peer: Arc::new(move |entry| {
            reload_cb.lock().unwrap().push(entry.id.clone());
            if entry.id == "surf-stale-busy" {
                return PeerReloadOutcome::Skipped("turn in progress".to_string());
            }
            PeerReloadOutcome::Reloaded
        }),
    });

    let none_stale = route(
        &surface,
        &post_json(&surface, "/api/surfaces/reload-all", &serde_json::json!({})),
        1_700_000_001,
    );
    assert_eq!(none_stale.status, 200);
    let none_json = parse_json(&none_stale);
    assert_eq!(none_json["reloaded"], serde_json::json!([]));
    assert_eq!(none_json["self_reloading"], false);
    assert_eq!(none_json["skipped"], serde_json::json!([]));
    assert_eq!(none_json["failed"], serde_json::json!([]));
    assert!(reload_calls.lock().unwrap().is_empty());

    {
        let mut s = stale_ids.lock().unwrap();
        s.insert("surf-stale-ok".to_string());
        s.insert("surf-stale-busy".to_string());
    }
    let peers_only = route(
        &surface,
        &post_json(&surface, "/api/surfaces/reload-all", &serde_json::json!({})),
        1_700_000_002,
    );
    assert_eq!(peers_only.status, 200);
    let peers_json = parse_json(&peers_only);
    assert_eq!(peers_json["self_reloading"], false);
    assert_eq!(peers_json["reloaded"].as_array().unwrap().len(), 1);
    assert_eq!(peers_json["reloaded"][0]["id"], "surf-stale-ok");
    assert_eq!(peers_json["skipped"].as_array().unwrap().len(), 1);
    assert_eq!(peers_json["skipped"][0]["id"], "surf-stale-busy");
    assert_eq!(peers_json["failed"], serde_json::json!([]));
    assert_eq!(
        *reload_calls.lock().unwrap(),
        vec!["surf-stale-ok".to_string(), "surf-stale-busy".to_string()]
    );

    reload_calls.lock().unwrap().clear();
    {
        let mut s = stale_ids.lock().unwrap();
        s.clear();
        s.insert("surf-stale-ok".to_string());
        s.insert(surface.surface_id.clone());
    }
    let with_self = route(
        &surface,
        &post_json(&surface, "/api/surfaces/reload-all", &serde_json::json!({})),
        1_700_000_003,
    );
    assert_eq!(with_self.status, 200);
    let with_self_json = parse_json(&with_self);
    assert_eq!(with_self_json["self_reloading"], true);
    let reloaded_ids: Vec<&str> = with_self_json["reloaded"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["id"].as_str().unwrap())
        .collect();
    assert_eq!(
        reloaded_ids,
        vec!["surf-stale-ok", surface.surface_id.as_str()]
    );
    assert_eq!(
        *reload_calls.lock().unwrap(),
        vec!["surf-stale-ok".to_string()]
    );
}

#[test]
fn shell_api_supports_quiet_mode_busy_queueing_and_interrupt() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let (surface, calls) = make_surface(
        root.clone(),
        vec![Ok(vec![EntryBody::Turn {
            n: 1,
            text: "model noticed shell".to_string(),
            input_tokens: 5,
            output_tokens: 3,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        }])],
    );

    let quiet_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/shell",
            &serde_json::json!({ "command": "echo quiet-mode", "quiet": true }),
        ),
        1_700_000_010,
    );
    assert_eq!(quiet_resp.status, 200);
    let quiet_json = parse_json(&quiet_resp);
    assert_eq!(quiet_json["exit_code"], 0);
    assert!(quiet_json["output"]
        .as_str()
        .unwrap()
        .contains("quiet-mode"));
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(calls.lock().unwrap().len(), 0);

    let loud_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/shell",
            &serde_json::json!({ "command": "echo wake-mode", "quiet": false }),
        ),
        1_700_000_011,
    );
    assert_eq!(loud_resp.status, 200);
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if !surface.session.info().busy && calls.lock().unwrap().len() == 1 {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(calls.lock().unwrap().len(), 1);

    let bad_quiet = route(
        &surface,
        &post_json(
            &surface,
            "/api/shell",
            &serde_json::json!({ "command": "echo x", "quiet": "yes" }),
        ),
        1_700_000_012,
    );
    assert_eq!(bad_quiet.status, 400);

    struct BlockingCancellableRunner {
        started: std::sync::mpsc::Sender<()>,
        release: std::sync::mpsc::Receiver<()>,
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
                    return Err("interrupted".to_string());
                }
                if self.release.try_recv().is_ok() {
                    return Ok(());
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            Ok(())
        }
    }

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let busy_calls = Arc::new(Mutex::new(Vec::new()));
    let busy_session = Session::start(
        Box::new(BlockingCancellableRunner {
            started: started_tx,
            release: release_rx,
            cancel: None,
            calls: Arc::clone(&busy_calls),
        }),
        "gemini-4-neon".to_string(),
    );
    let busy_surface = Surface {
        surface_id: "s00000000000000bb".to_string(),
        surface_name: "repo".to_string(),
        root: root.clone(),
        repo: "repo".to_string(),
        session: busy_session,
        session_id: "sess-test-busy".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };
    busy_surface.set_custom_auth_checks_user_path(None);

    let msg_resp = route(
        &busy_surface,
        &post_json(
            &busy_surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "hold open" }),
        ),
        1_700_000_020,
    );
    assert_eq!(msg_resp.status, 200);
    started_rx.recv_timeout(WAIT).unwrap();

    let queued_resp = route(
        &busy_surface,
        &post_json(
            &busy_surface,
            "/api/shell",
            &serde_json::json!({ "command": "echo queued-while-busy", "quiet": true }),
        ),
        1_700_000_021,
    );
    assert_eq!(queued_resp.status, 202);
    let queued_json = parse_json(&queued_resp);
    assert_eq!(queued_json["queued"], true);
    assert_eq!(queued_json["command"], "echo queued-while-busy");
    assert_eq!(queued_json["quiet"], true);

    release_tx.send(()).unwrap();
    let deadline2 = Instant::now() + WAIT;
    while busy_surface.session.info().busy && Instant::now() < deadline2 {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!busy_surface.session.info().busy);
    assert_eq!(busy_calls.lock().unwrap().len(), 1);
    let entries = busy_surface.session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::ShellCommand { command, output, exit_code, .. }
            if command == "echo queued-while-busy" && *exit_code == 0 && output.contains("queued-while-busy")
    )));

    let msg_resp2 = route(
        &busy_surface,
        &post_json(
            &busy_surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "interrupt me" }),
        ),
        1_700_000_022,
    );
    assert_eq!(msg_resp2.status, 200);
    started_rx.recv_timeout(WAIT).unwrap();

    let interrupt_resp = route(
        &busy_surface,
        &post_json(
            &busy_surface,
            "/api/shell",
            &serde_json::json!({ "command": "echo interrupted-now", "quiet": true, "interrupt": true }),
        ),
        1_700_000_023,
    );
    assert_eq!(interrupt_resp.status, 200);
    let interrupt_json = parse_json(&interrupt_resp);
    assert_eq!(interrupt_json["exit_code"], 0);
    assert!(interrupt_json["output"]
        .as_str()
        .unwrap()
        .contains("interrupted-now"));
}

#[test]
fn session_cancel_endpoint_auth_idle_turn_and_shell() {
    struct BlockingCancellableRunner {
        started: std::sync::mpsc::Sender<()>,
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
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let session = Session::start(
        Box::new(BlockingCancellableRunner {
            started: started_tx,
            cancel: None,
            calls: Arc::clone(&calls),
        }),
        "gemini-4-neon".to_string(),
    );
    let surface = Arc::new(Surface {
        surface_id: "s00000000000000cc".to_string(),
        surface_name: "repo".to_string(),
        root: root.clone(),
        repo: "repo".to_string(),
        session,
        session_id: "sess-test-cancel".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    });
    surface.set_custom_auth_checks_user_path(None);

    let unauth = route(
        &surface,
        &Request {
            method: "POST".into(),
            path: "/api/session/cancel".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
        1_700_000_100,
    );
    assert_eq!(unauth.status, 403);

    let wrong_tok = route(
        &surface,
        &Request {
            method: "POST".into(),
            path: "/api/session/cancel".into(),
            query: Vec::new(),
            headers: vec![("x-blyte-token".into(), "wrong-token".into())],
            body: Vec::new(),
        },
        1_700_000_101,
    );
    assert_eq!(wrong_tok.status, 403);

    let wrong_method = route(
        &surface,
        &get(&surface, "/api/session/cancel", vec![]),
        1_700_000_102,
    );
    assert_eq!(wrong_method.status, 405);

    let idle_resp = route(
        &surface,
        &post_json(&surface, "/api/session/cancel", &serde_json::json!({})),
        1_700_000_103,
    );
    assert_eq!(idle_resp.status, 200);
    let idle_json = parse_json(&idle_resp);
    assert_eq!(idle_json["cancelled"], false);
    assert_eq!(idle_json["kind"], "none");

    let msg_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "slow turn to cancel" }),
        ),
        1_700_000_104,
    );
    assert_eq!(msg_resp.status, 200);
    started_rx.recv_timeout(WAIT).unwrap();

    let cancel_turn_resp = route(
        &surface,
        &post_json(&surface, "/api/session/cancel", &serde_json::json!({})),
        1_700_000_105,
    );
    assert_eq!(cancel_turn_resp.status, 200);
    let cancel_turn_json = parse_json(&cancel_turn_resp);
    assert_eq!(cancel_turn_json["cancelled"], true);
    assert_eq!(cancel_turn_json["kind"], "turn");

    let turn_deadline = Instant::now() + WAIT;
    while surface.session.info().busy && Instant::now() < turn_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(calls.lock().unwrap().len(), 1);

    let surface_for_shell = Arc::clone(&surface);
    let shell_started = Instant::now();
    let shell_handle = std::thread::spawn(move || {
        route(
            &surface_for_shell,
            &post_json(
                &surface_for_shell,
                "/api/shell",
                &serde_json::json!({ "command": "sleep 30", "quiet": false }),
            ),
            1_700_000_106,
        )
    });

    let busy_deadline = Instant::now() + WAIT;
    while !surface.session.info().busy && Instant::now() < busy_deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(surface.session.info().busy);

    let cancel_shell_resp = route(
        &surface,
        &post_json(&surface, "/api/session/cancel", &serde_json::json!({})),
        1_700_000_107,
    );
    assert_eq!(cancel_shell_resp.status, 200);
    let cancel_shell_json = parse_json(&cancel_shell_resp);
    assert_eq!(cancel_shell_json["cancelled"], true);
    assert_eq!(cancel_shell_json["kind"], "shell");

    let shell_resp = shell_handle.join().unwrap();
    let elapsed = shell_started.elapsed();
    assert!(
        elapsed < Duration::from_secs(3),
        "expected cancelled /api/shell sleep 30 to return quickly, took {elapsed:?}"
    );
    assert_eq!(shell_resp.status, 200);
    let shell_json = parse_json(&shell_resp);
    assert_eq!(shell_json["exit_code"], 130);
    assert_eq!(shell_json["timed_out"], false);
    assert!(
        shell_json["output"]
            .as_str()
            .unwrap_or("")
            .contains("[cancelled]"),
        "expected [cancelled] in shell output, got: {shell_json}"
    );

    let health_resp = route(
        &surface,
        &get(&surface, "/api/health", vec![]),
        1_700_000_108,
    );
    assert_eq!(health_resp.status, 200);
    assert_eq!(calls.lock().unwrap().len(), 1);
}

#[test]
fn post_messages_and_peer_messages_return_409_during_reload() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let (surface, calls) = make_surface(root, Vec::new());

    surface.session.try_begin_reload().unwrap();

    let msg_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "hello during reload" }),
        ),
        1_700_000_200,
    );
    assert_eq!(msg_resp.status, 409);
    assert!(parse_json(&msg_resp)["error"]
        .as_str()
        .unwrap_or("")
        .contains("reload"));

    let peer_req = Request {
        method: "POST".to_string(),
        path: "/api/peer/messages".to_string(),
        query: Vec::new(),
        headers: vec![
            (
                MESSAGE_HEADER.to_ascii_lowercase(),
                surface.message_credential.clone(),
            ),
            ("content-type".to_string(), "application/json".to_string()),
        ],
        body: serde_json::to_vec(&serde_json::json!({
            "from_name": "other-surface",
            "from_repository": "other-repo",
            "text": "peer hello during reload"
        }))
        .unwrap(),
    };
    let peer_resp = route(&surface, &peer_req, 1_700_000_201);
    assert_eq!(peer_resp.status, 409);
    assert!(parse_json(&peer_resp)["error"]
        .as_str()
        .unwrap_or("")
        .contains("reload"));

    assert_eq!(surface.session.info().queued, 0);
    assert_eq!(calls.lock().unwrap().len(), 0);
}

#[test]
fn session_stream_snapshot_and_session_endpoint_include_active_tool() {
    struct ToolSnapshotRunner {
        tool_started_tx: std::sync::mpsc::Sender<()>,
        after_tool_rx: std::sync::mpsc::Receiver<()>,
        after_delta_tx: std::sync::mpsc::Sender<()>,
        finish_rx: std::sync::mpsc::Receiver<()>,
    }

    impl PromptRunner for ToolSnapshotRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            Ok(())
        }

        fn run_with_stream(
            &mut self,
            _prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
            _on_first_output: &(dyn Fn(Instant) + Sync),
            on_text_delta: &(dyn Fn(&str, &str) + Sync),
        ) -> Result<(), String> {
            on_text_delta("Checking ", "Checking ");
            emit(EntryBody::ToolStarted {
                name: "bash".to_string(),
                input: "cargo test".to_string(),
            });
            let _ = self.tool_started_tx.send(());
            let _ = self.after_tool_rx.recv_timeout(WAIT);
            on_text_delta("done.", "Checking done.");
            let _ = self.after_delta_tx.send(());
            let _ = self.finish_rx.recv_timeout(WAIT);
            emit(EntryBody::Turn {
                n: 1,
                text: "Checking done.".to_string(),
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
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let (tool_tx, tool_rx) = std::sync::mpsc::channel();
    let (after_tool_tx, after_tool_rx) = std::sync::mpsc::channel();
    let (after_delta_tx, after_delta_rx) = std::sync::mpsc::channel();
    let (finish_tx, finish_rx) = std::sync::mpsc::channel();

    let session = Session::start(
        Box::new(ToolSnapshotRunner {
            tool_started_tx: tool_tx,
            after_tool_rx,
            after_delta_tx,
            finish_rx,
        }),
        "gemini-4-neon".to_string(),
    );
    let surface = Surface {
        surface_id: "s00000000000000dd".to_string(),
        surface_name: "repo".to_string(),
        root: root.clone(),
        repo: "repo".to_string(),
        session,
        session_id: "sess-test-tool-snap".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };
    surface.set_custom_auth_checks_user_path(None);

    let msg_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "run check" }),
        ),
        1_700_000_300,
    );
    assert_eq!(msg_resp.status, 200);
    tool_rx.recv_timeout(WAIT).unwrap();

    let sess_resp = route(
        &surface,
        &get(&surface, "/api/session", vec![]),
        1_700_000_301,
    );
    assert_eq!(sess_resp.status, 200);
    let sess_json = parse_json(&sess_resp);
    assert_eq!(sess_json["streaming_draft"]["text"], "Checking ");
    assert_eq!(sess_json["streaming_draft"]["active_tool"], "bash");

    let stream_resp = route(
        &surface,
        &get(&surface, "/api/session/stream", vec![]),
        1_700_000_302,
    );
    assert_eq!(stream_resp.status, 200);
    let sse_body = String::from_utf8(stream_resp.body).unwrap();
    assert!(sse_body.contains("event: turn_start\n"), "{sse_body}");
    assert!(sse_body.contains("event: text_delta\n"), "{sse_body}");
    assert!(
        sse_body.contains("event: tool_start\n") && sse_body.contains("\"tool\":\"bash\""),
        "SSE snapshot must include active tool_start frame: {sse_body}"
    );

    let _ = after_tool_tx.send(());
    after_delta_rx.recv_timeout(WAIT).unwrap();

    let sess_after_delta = route(
        &surface,
        &get(&surface, "/api/session", vec![]),
        1_700_000_303,
    );
    assert_eq!(sess_after_delta.status, 200);
    let sess_after_json = parse_json(&sess_after_delta);
    assert_eq!(sess_after_json["streaming_draft"]["text"], "Checking done.");
    assert!(sess_after_json["streaming_draft"]["active_tool"].is_null());

    let stream_after_delta = route(
        &surface,
        &get(&surface, "/api/session/stream", vec![]),
        1_700_000_304,
    );
    let sse_after = String::from_utf8(stream_after_delta.body).unwrap();
    assert!(
        !sse_after.contains("event: tool_start\n"),
        "tool_start must be cleared after text_delta: {sse_after}"
    );

    let _ = finish_tx.send(());
}

#[test]
fn session_queue_cancel_endpoints_auth_validation_cancel_and_conflict() {
    struct BlockingRunner {
        started: std::sync::mpsc::Sender<()>,
        release: Mutex<std::sync::mpsc::Receiver<()>>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl PromptRunner for BlockingRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.calls.lock().unwrap().push(prompt.to_string());
            if prompt == "active turn" {
                let _ = self.started.send(());
                let _ = self.release.lock().unwrap().recv_timeout(WAIT);
            }
            Ok(())
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let sentinel = root.join("shell_should_be_cancelled");

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let session = Session::start(
        Box::new(BlockingRunner {
            started: started_tx,
            release: Mutex::new(release_rx),
            calls: Arc::clone(&calls),
        }),
        "gemini-4-neon".to_string(),
    );
    let surface = Surface {
        surface_id: "s00000000000000ee".to_string(),
        surface_name: "repo".to_string(),
        root: root.clone(),
        repo: "repo".to_string(),
        session,
        session_id: "sess-test-queue-cancel".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };
    surface.set_custom_auth_checks_user_path(None);

    let unauth_post = route(
        &surface,
        &Request {
            method: "POST".into(),
            path: "/api/session/queue/1/cancel".into(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        },
        1_700_000_400,
    );
    assert_eq!(unauth_post.status, 403);

    let unauth_delete = route(
        &surface,
        &Request {
            method: "DELETE".into(),
            path: "/api/session/queue/1".into(),
            query: Vec::new(),
            headers: vec![("x-blyte-token".into(), "wrong-token".into())],
            body: Vec::new(),
        },
        1_700_000_401,
    );
    assert_eq!(unauth_delete.status, 403);

    let wrong_method_cancel = route(
        &surface,
        &get(&surface, "/api/session/queue/1/cancel", vec![]),
        1_700_000_402,
    );
    assert_eq!(wrong_method_cancel.status, 405);

    let wrong_method_direct = route(
        &surface,
        &post_json(&surface, "/api/session/queue/1", &serde_json::json!({})),
        1_700_000_403,
    );
    assert_eq!(wrong_method_direct.status, 405);

    let bad_seq_post = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/queue/not-a-number/cancel",
            &serde_json::json!({}),
        ),
        1_700_000_404,
    );
    assert_eq!(bad_seq_post.status, 400);

    let bad_seq_delete = route(
        &surface,
        &Request {
            method: "DELETE".into(),
            path: "/api/session/queue/-5".into(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.into(), surface.token.clone())],
            body: Vec::new(),
        },
        1_700_000_405,
    );
    assert_eq!(bad_seq_delete.status, 400);

    let active_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "active turn" }),
        ),
        1_700_000_406,
    );
    assert_eq!(active_resp.status, 200);
    let active_seq = parse_json(&active_resp)["seq"].as_u64().unwrap();
    started_rx.recv_timeout(WAIT).unwrap();

    let started_conflict = route(
        &surface,
        &post_json(
            &surface,
            &format!("/api/session/queue/{active_seq}/cancel"),
            &serde_json::json!({}),
        ),
        1_700_000_407,
    );
    assert_eq!(started_conflict.status, 409);
    let started_conflict_json = parse_json(&started_conflict);
    assert_eq!(started_conflict_json["cancelled"], false);
    assert_eq!(
        started_conflict_json["error"],
        "queued item already started or not found"
    );

    let queued_msg_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "cancel this message" }),
        ),
        1_700_000_408,
    );
    assert_eq!(queued_msg_resp.status, 200);
    let queued_msg_seq = parse_json(&queued_msg_resp)["seq"].as_u64().unwrap();

    let kept_msg_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/messages",
            &serde_json::json!({ "text": "keep this message" }),
        ),
        1_700_000_409,
    );
    assert_eq!(kept_msg_resp.status, 200);

    let queued_shell_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/shell",
            &serde_json::json!({
                "command": format!("touch {}", sentinel.display()),
                "quiet": true
            }),
        ),
        1_700_000_410,
    );
    assert_eq!(queued_shell_resp.status, 202);
    let queued_shell_seq = parse_json(&queued_shell_resp)["seq"].as_u64().unwrap();
    assert!(queued_shell_seq > 0);
    assert_eq!(surface.session.info().queued, 3);

    let cancel_msg_resp = route(
        &surface,
        &post_json(
            &surface,
            &format!("/api/session/queue/{queued_msg_seq}/cancel"),
            &serde_json::json!({}),
        ),
        1_700_000_411,
    );
    assert_eq!(cancel_msg_resp.status, 200);
    assert_eq!(
        parse_json(&cancel_msg_resp),
        serde_json::json!({
            "cancelled": true,
            "seq": queued_msg_seq,
            "queued": 2,
        })
    );

    let cancel_shell_resp = route(
        &surface,
        &Request {
            method: "DELETE".into(),
            path: format!("/api/session/queue/{queued_shell_seq}"),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.into(), surface.token.clone())],
            body: Vec::new(),
        },
        1_700_000_412,
    );
    assert_eq!(cancel_shell_resp.status, 200);
    assert_eq!(
        parse_json(&cancel_shell_resp),
        serde_json::json!({
            "cancelled": true,
            "seq": queued_shell_seq,
            "queued": 1,
        })
    );

    let duplicate_cancel = route(
        &surface,
        &Request {
            method: "DELETE".into(),
            path: format!("/api/session/queue/{queued_shell_seq}"),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.into(), surface.token.clone())],
            body: Vec::new(),
        },
        1_700_000_413,
    );
    assert_eq!(duplicate_cancel.status, 409);
    assert_eq!(parse_json(&duplicate_cancel)["cancelled"], false);

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    while (surface.session.info().busy || surface.session.info().queued > 0)
        && Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(surface.session.info().queued, 0);
    assert_eq!(
        *calls.lock().unwrap(),
        vec!["active turn".to_string(), "keep this message".to_string()]
    );
    assert!(!sentinel.exists());

    let events_resp = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("after", "0"), ("wait_ms", "0")],
        ),
        1_700_000_414,
    );
    assert_eq!(events_resp.status, 200);
    let events_json = parse_json(&events_resp);
    let cancelled_targets: Vec<u64> = events_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "queued_cancelled")
        .map(|e| e["target_seq"].as_u64().unwrap())
        .collect();
    assert_eq!(cancelled_targets, vec![queued_msg_seq, queued_shell_seq]);
}

#[test]
fn events_tail_and_before_endpoints_paginate_and_validate() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let responses = (1..=4)
        .map(|i| {
            Ok(vec![EntryBody::Turn {
                n: 1,
                text: format!("reply {i}"),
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
            }])
        })
        .collect();
    let (surface, _) = make_surface(repo, responses);

    let empty_tail = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("tail", "120")]),
        1_700_000_500,
    );
    assert_eq!(empty_tail.status, 200);
    let empty_json = parse_json(&empty_tail);
    assert_eq!(empty_json["entries"], serde_json::json!([]));
    assert_eq!(empty_json["last_seq"], serde_json::json!(0));
    assert_eq!(empty_json["has_more"], serde_json::json!(false));
    assert_eq!(empty_json["oldest_seq"], serde_json::Value::Null);

    for i in 1..=4 {
        surface
            .session
            .submit(&format!("msg {i}"), Vec::new())
            .unwrap();
        let target_len = i * 3;
        let deadline = Instant::now() + WAIT;
        while surface.session.entries_after(0, Duration::ZERO).len() < target_len {
            assert!(Instant::now() < deadline, "timed out waiting for msg {i}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    let tail_resp = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("tail", "5")]),
        1_700_000_501,
    );
    assert_eq!(tail_resp.status, 200);
    let tail_json = parse_json(&tail_resp);
    let tail_seqs: Vec<u64> = tail_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(tail_seqs, vec![8, 9, 10, 11, 12]);
    assert_eq!(tail_json["last_seq"], serde_json::json!(12));
    assert_eq!(tail_json["has_more"], serde_json::json!(true));
    assert_eq!(tail_json["oldest_seq"], serde_json::json!(8));

    let clamp_low = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("tail", "0")]),
        1_700_000_501,
    );
    assert_eq!(clamp_low.status, 200);
    let clamp_low_json = parse_json(&clamp_low);
    assert_eq!(clamp_low_json["entries"].as_array().unwrap().len(), 1);
    assert_eq!(clamp_low_json["oldest_seq"], serde_json::json!(12));
    assert_eq!(clamp_low_json["has_more"], serde_json::json!(true));

    let clamp_high = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("tail", "99999")]),
        1_700_000_501,
    );
    assert_eq!(clamp_high.status, 200);
    let clamp_high_json = parse_json(&clamp_high);
    assert_eq!(clamp_high_json["entries"].as_array().unwrap().len(), 12);
    assert_eq!(clamp_high_json["oldest_seq"], serde_json::json!(1));
    assert_eq!(clamp_high_json["has_more"], serde_json::json!(false));

    let before_page1 = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("before", "8"), ("limit", "4")],
        ),
        1_700_000_502,
    );
    assert_eq!(before_page1.status, 200);
    let before1_json = parse_json(&before_page1);
    let before1_seqs: Vec<u64> = before1_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(before1_seqs, vec![4, 5, 6, 7]);
    assert_eq!(before1_json["has_more"], serde_json::json!(true));
    assert_eq!(before1_json["oldest_seq"], serde_json::json!(4));

    let before_page2 = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("before", "4"), ("limit", "4")],
        ),
        1_700_000_503,
    );
    assert_eq!(before_page2.status, 200);
    let before2_json = parse_json(&before_page2);
    let before2_seqs: Vec<u64> = before2_json["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["seq"].as_u64().unwrap())
        .collect();
    assert_eq!(before2_seqs, vec![1, 2, 3]);
    assert_eq!(before2_json["has_more"], serde_json::json!(false));
    assert_eq!(before2_json["oldest_seq"], serde_json::json!(1));

    let before_default_limit = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("before", "8")]),
        1_700_000_504,
    );
    assert_eq!(before_default_limit.status, 200);
    let before_def_json = parse_json(&before_default_limit);
    assert_eq!(before_def_json["entries"].as_array().unwrap().len(), 7);
    assert_eq!(before_def_json["has_more"], serde_json::json!(false));
    assert_eq!(before_def_json["oldest_seq"], serde_json::json!(1));

    let combined = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("tail", "5"), ("before", "8")],
        ),
        1_700_000_505,
    );
    assert_eq!(combined.status, 400);

    let bad_tail = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("tail", "abc")]),
        1_700_000_505,
    );
    assert_eq!(bad_tail.status, 400);

    let bad_before = route(
        &surface,
        &get(&surface, "/api/session/events", vec![("before", "abc")]),
        1_700_000_505,
    );
    assert_eq!(bad_before.status, 400);

    let bad_limit = route(
        &surface,
        &get(
            &surface,
            "/api/session/events",
            vec![("before", "8"), ("limit", "nope")],
        ),
        1_700_000_505,
    );
    assert_eq!(bad_limit.status, 400);
}

#[test]
fn surface_root_links_hashed_immutable_gzipped_static_assets() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("demo-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let root_plain = route(&surface, &get_headers("/", vec![], vec![]), 1_700_000_600);
    assert_eq!(root_plain.status, 200);
    assert_eq!(root_plain.content_type, "text/html; charset=utf-8");
    let html = String::from_utf8(root_plain.body.clone()).unwrap();

    let css_marker = "<link rel=\"stylesheet\" href=\"";
    let css_start = html
        .find(css_marker)
        .expect("GET / must link hashed stylesheet")
        + css_marker.len();
    let css_end = html[css_start..].find('"').unwrap() + css_start;
    let css_path = &html[css_start..css_end];
    assert!(
        css_path.starts_with("/assets/surface.") && css_path.ends_with(".css"),
        "unexpected css path: {css_path}"
    );
    assert_eq!(
        css_path.len(),
        "/assets/surface.".len() + 12 + ".css".len(),
        "css hash must be 12 hex chars: {css_path}"
    );

    let js_marker = "<script src=\"";
    let js_start = html.find(js_marker).expect("GET / must link hashed script") + js_marker.len();
    let js_end = html[js_start..].find('"').unwrap() + js_start;
    let js_path = &html[js_start..js_end];
    assert!(
        js_path.starts_with("/assets/surface.") && js_path.ends_with(".js"),
        "unexpected js path: {js_path}"
    );
    assert_eq!(
        js_path.len(),
        "/assets/surface.".len() + 12 + ".js".len(),
        "js hash must be 12 hex chars: {js_path}"
    );
    assert!(
        !html.contains("<style>"),
        "GET / shell must not inline <style>"
    );
    assert!(
        !html.contains("<script>\n"),
        "GET / shell must not inline <script>"
    );

    let root_gzip = route(
        &surface,
        &get_headers("/", vec![], vec![("Accept-Encoding", "gzip, deflate")]),
        1_700_000_600,
    );
    assert_eq!(root_gzip.status, 200);
    assert!(root_gzip
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && v == "gzip"));
    assert!(root_gzip
        .headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("vary") && v.eq_ignore_ascii_case("Accept-Encoding")));
    let mut decoded_html = Vec::new();
    flate2::read::GzDecoder::new(root_gzip.body.as_slice())
        .read_to_end(&mut decoded_html)
        .unwrap();
    assert_eq!(decoded_html, root_plain.body);

    for (path, expected_ct) in [
        (css_path, "text/css; charset=utf-8"),
        (js_path, "application/javascript; charset=utf-8"),
    ] {
        let plain = route(&surface, &get_headers(path, vec![], vec![]), 1_700_000_601);
        assert_eq!(plain.status, 200, "GET {path} must succeed without token");
        assert_eq!(plain.content_type, expected_ct);
        assert!(!plain.body.is_empty());
        assert!(plain
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("cache-control") && v.contains("immutable")));
        let etag = plain
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("etag"))
            .map(|(_, v)| v.clone())
            .expect("asset must include ETag");
        assert!(!plain
            .headers
            .iter()
            .any(|(k, _)| k.eq_ignore_ascii_case("content-encoding")));

        let gzipped = route(
            &surface,
            &get_headers(path, vec![], vec![("Accept-Encoding", "br, gzip")]),
            1_700_000_601,
        );
        assert_eq!(gzipped.status, 200);
        assert_eq!(gzipped.content_type, expected_ct);
        assert!(gzipped
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("content-encoding") && v == "gzip"));
        assert!(gzipped
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("vary")
                && v.eq_ignore_ascii_case("Accept-Encoding")));
        assert!(gzipped.body.len() < plain.body.len());

        let mut decoded = Vec::new();
        flate2::read::GzDecoder::new(gzipped.body.as_slice())
            .read_to_end(&mut decoded)
            .unwrap();
        assert_eq!(decoded, plain.body);

        let not_modified = route(
            &surface,
            &get_headers(path, vec![], vec![("If-None-Match", &etag)]),
            1_700_000_602,
        );
        assert_eq!(not_modified.status, 304);
        assert!(not_modified.body.is_empty());
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let surface_arc = Arc::new(surface);
    let surface_bg = Arc::clone(&surface_arc);
    let server_thread = std::thread::spawn(move || {
        blyte_cli::http::serve_until(
            listener,
            move || stop_bg.load(Ordering::Acquire),
            move |req| route(&surface_bg, req, 1_700_000_603),
        )
        .unwrap();
    });

    let mut stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let raw_req = format!(
        "GET {js_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAccept-Encoding: gzip\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(raw_req.as_bytes()).unwrap();
    let mut raw_resp = Vec::new();
    stream.read_to_end(&mut raw_resp).unwrap();
    stop.store(true, Ordering::Release);
    server_thread.join().unwrap();

    let sep = raw_resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header separator");
    let head = std::str::from_utf8(&raw_resp[..sep]).unwrap();
    let body = &raw_resp[sep + 4..];
    let header_lines: Vec<&str> = head.split("\r\n").collect();
    assert_eq!(header_lines[0], "HTTP/1.1 200 OK", "head={head}");
    assert!(
        header_lines.contains(&"Cache-Control: public, max-age=31536000, immutable"),
        "missing immutable cache-control on wire: {head}"
    );
    assert!(
        !header_lines.contains(&"Cache-Control: no-store"),
        "asset response must not emit duplicate no-store header: {head}"
    );
    assert!(
        header_lines.contains(&"Content-Encoding: gzip"),
        "missing Content-Encoding: gzip on wire: {head}"
    );
    assert!(
        header_lines.contains(&"Vary: Accept-Encoding"),
        "missing Vary: Accept-Encoding on wire: {head}"
    );
    let mut wire_decoded = Vec::new();
    flate2::read::GzDecoder::new(body)
        .read_to_end(&mut wire_decoded)
        .unwrap();
    let wire_js = String::from_utf8(wire_decoded).unwrap();
    assert!(wire_js.contains("function applyLogEntries("));
}

#[test]
fn surface_proxy_enforces_host_auth_and_registry_boundaries() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let host_repo = d.path().join("proxy-host-repo");
    let target_repo = d.path().join("proxy-target-repo");
    init_git_repo(&host_repo);
    init_git_repo(&target_repo);

    let host = start_stoppable_surface_with_args(
        &host_repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );
    let target = start_stoppable_surface_with_args(
        &target_repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );

    let target_session_raw = send_http(
        target.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{}: {}\r\nConnection: close\r\n\r\n",
            target.port, TOKEN_HEADER, target.token
        ),
    );
    let target_session = http_json_body(&target_session_raw);
    let target_id = target_session["surface_id"].as_str().unwrap().to_string();
    assert_ne!(host.token, target.token);

    let bad_token = flip_last_hex_char(&host.token);
    for raw_req in [
        format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            host.port
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {bad_token}\r\nConnection: close\r\n\r\n",
            host.port
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {bad_token}\r\nConnection: close\r\n\r\n",
            host.port
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host.port, target.token
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            host.token, host.port
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            host.port
        ),
        format!(
            "GET /api/proxy/{target_id}/api/session/stream?token={bad_token} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            host.port
        ),
        format!(
            "GET /api/proxy/s000000000000ffff/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nConnection: close\r\n\r\n",
            host.port
        ),
    ] {
        let resp = send_http(host.port, &raw_req);
        let (status, body) = parse_http_status_and_body(&resp);
        assert_eq!(status, 403, "expected 403 for {raw_req:?}, got: {resp}");
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json["error"].is_string(), "expected JSON error: {body}");
    }

    for unknown_id in ["s000000000000ffff", "unknown-surface", "127.0.0.1:9999"] {
        let resp = send_http(
            host.port,
            &format!(
                "GET /api/proxy/{unknown_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
                host.port, host.token
            ),
        );
        let (status, body) = parse_http_status_and_body(&resp);
        assert_eq!(
            status, 404,
            "expected 404 for unknown surface {unknown_id:?}, got: {resp}"
        );
        let json: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(json["error"].is_string(), "expected JSON error: {body}");
    }

    let nested_resp = send_http(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host.port, host.token
        ),
    );
    let (nested_status, nested_body) = parse_http_status_and_body(&nested_resp);
    assert_eq!(nested_status, 400, "got: {nested_resp}");
    let nested_json: serde_json::Value = serde_json::from_str(&nested_body).unwrap();
    assert!(nested_json["error"].is_string());

    let proxied_get_bearer = send_http(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host.port, host.token
        ),
    );
    let (get_status, get_body) = parse_http_status_and_body(&proxied_get_bearer);
    assert_eq!(get_status, 200, "got: {proxied_get_bearer}");
    let get_json: serde_json::Value = serde_json::from_str(&get_body).unwrap();
    assert_eq!(get_json["surface_id"], target_id);
    assert_eq!(get_json["surface_name"], target.name);
    assert_eq!(get_json["repo"], "proxy-target-repo");

    let proxied_get_header = send_http(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
            host.port, host.token
        ),
    );
    let (get_hdr_status, get_hdr_body) = parse_http_status_and_body(&proxied_get_header);
    assert_eq!(get_hdr_status, 200, "got: {proxied_get_header}");
    let get_hdr_json: serde_json::Value = serde_json::from_str(&get_hdr_body).unwrap();
    assert_eq!(get_hdr_json["surface_id"], target_id);

    let effort_payload = r#"{"effort":"high"}"#;
    let proxied_post = send_http(
        host.port,
        &format!(
            "POST /api/proxy/{target_id}/api/session/effort HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            host.port,
            host.port,
            host.token,
            effort_payload.len(),
            effort_payload
        ),
    );
    let (post_status, post_body) = parse_http_status_and_body(&proxied_post);
    assert_eq!(post_status, 200, "got: {proxied_post}");
    let post_json: serde_json::Value = serde_json::from_str(&post_body).unwrap();
    assert_eq!(post_json["effort"], "high");

    let target_after = http_json_body(&send_http(
        target.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
            target.port, target.token
        ),
    ));
    assert_eq!(target_after["effort"], "high");

    let host_after = http_json_body(&send_http(
        host.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
            host.port, host.token
        ),
    ));
    assert!(host_after["effort"].is_null());

    let proxied_events = send_http(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/session/events?after=0&wait_ms=0&token=ignored HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host.port, host.token
        ),
    );
    let (ev_status, ev_body) = parse_http_status_and_body(&proxied_events);
    assert_eq!(ev_status, 200, "got: {proxied_events}");
    let ev_json: serde_json::Value = serde_json::from_str(&ev_body).unwrap();
    assert!(ev_json["entries"].is_array());

    let proxied_delete = send_http(
        host.port,
        &format!(
            "DELETE /api/proxy/{target_id}/api/session/queue/999 HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host.port, host.port, host.token
        ),
    );
    let (del_status, del_body) = parse_http_status_and_body(&proxied_delete);
    assert_eq!(del_status, 409, "got: {proxied_delete}");
    let del_json: serde_json::Value = serde_json::from_str(&del_body).unwrap();
    assert_eq!(del_json["cancelled"], false);

    host.stop.store(true, Ordering::Relaxed);
    target.stop.store(true, Ordering::Relaxed);
    assert_eq!(host.handle.join().unwrap(), 0);
    assert_eq!(target.handle.join().unwrap(), 0);
}

#[test]
fn surface_proxy_streams_live_sse_events_incrementally() {
    let _reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let host_repo = d.path().join("proxy-sse-host-repo");
    let target_repo = d.path().join("proxy-sse-target-repo");
    init_git_repo(&host_repo);
    init_git_repo(&target_repo);

    let turn1_mid = Arc::new((Mutex::new(false), Condvar::new()));
    let turn1_release = Arc::new((Mutex::new(false), Condvar::new()));
    let turn2_mid = Arc::new((Mutex::new(false), Condvar::new()));
    let runner = LiveStreamTestRunner {
        turn_index: 0,
        turn1_mid: Arc::clone(&turn1_mid),
        turn1_release: Arc::clone(&turn1_release),
        turn2_mid: Arc::clone(&turn2_mid),
        cancelled: Arc::new(AtomicBool::new(false)),
    };

    let host = start_stoppable_surface_with_args(
        &host_repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        None,
    );
    let target = start_stoppable_surface_with_runner(
        &target_repo,
        SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        Box::new(runner),
    );

    let target_session = http_json_body(&send_http(
        target.port,
        &format!(
            "GET /api/session HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
            target.port, target.token
        ),
    ));
    let target_id = target_session["surface_id"].as_str().unwrap().to_string();

    let (mut sse_query, headers_query) = open_sse_stream(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/session/stream?token={} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            host.token, host.port
        ),
    );
    assert!(
        headers_query.starts_with("HTTP/1.1 200"),
        "expected 200 SSE headers, got: {headers_query}"
    );
    assert!(
        headers_query
            .to_ascii_lowercase()
            .contains("content-type: text/event-stream"),
        "missing text/event-stream header: {headers_query}"
    );
    assert!(
        headers_query
            .to_ascii_lowercase()
            .contains("cache-control: no-cache"),
        "missing Cache-Control: no-cache header: {headers_query}"
    );

    let (mut sse_bearer, headers_bearer) = open_sse_stream(
        host.port,
        &format!(
            "GET /api/proxy/{target_id}/api/session/stream HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\r\n",
            host.port, host.token
        ),
    );
    assert!(
        headers_bearer.starts_with("HTTP/1.1 200"),
        "expected 200 SSE headers via Bearer, got: {headers_bearer}"
    );

    let msg_body = r#"{"text":"stream over proxy"}"#;
    let post_resp = send_http(
        host.port,
        &format!(
            "POST /api/proxy/{target_id}/api/session/messages HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nOrigin: http://127.0.0.1:{}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            host.port,
            host.port,
            host.token,
            msg_body.len(),
            msg_body
        ),
    );
    let (post_status, _) = parse_http_status_and_body(&post_resp);
    assert_eq!(post_status, 200, "proxied POST failed: {post_resp}");

    {
        let (lock, cv) = &*turn1_mid;
        let mut mid = lock.lock().unwrap();
        while !*mid {
            mid = cv.wait(mid).unwrap();
        }
    }

    let (ev_start, start_data) = read_sse_event(&mut sse_query);
    assert_eq!(ev_start, "turn_start");
    let turn_id = start_data["turn_id"].as_u64().unwrap();

    let mut saw_live_delta = false;
    for _ in 0..8 {
        let (ev, data) = read_sse_event(&mut sse_query);
        assert_eq!(ev, "text_delta");
        assert_eq!(data["turn_id"], turn_id);
        if data["text"]
            .as_str()
            .unwrap_or("")
            .contains("[redacted github token]")
        {
            saw_live_delta = true;
            break;
        }
    }
    assert!(
        saw_live_delta,
        "expected incremental text_delta through proxy before turn completed"
    );

    let (bearer_start, bearer_start_data) = read_sse_event(&mut sse_bearer);
    assert_eq!(bearer_start, "turn_start");
    assert_eq!(bearer_start_data["turn_id"], turn_id);

    {
        let (lock, cv) = &*turn1_release;
        *lock.lock().unwrap() = true;
        cv.notify_all();
    }

    let (tool_ev, tool_data) = read_sse_event(&mut sse_query);
    assert_eq!(tool_ev, "tool_start");
    assert_eq!(tool_data["tool"], "read");

    let (end_ev, end_data) = read_sse_event(&mut sse_query);
    assert_eq!(end_ev, "turn_end");
    assert_eq!(end_data["turn_id"], turn_id);

    drop(sse_query);
    drop(sse_bearer);

    host.stop.store(true, Ordering::Relaxed);
    target.stop.store(true, Ordering::Relaxed);
    assert_eq!(host.handle.join().unwrap(), 0);
    assert_eq!(target.handle.join().unwrap(), 0);
}

#[test]
fn surface_proxy_forwards_target_headers_strips_host_token_and_returns_502_when_unreachable() {
    ensure_isolated_state_home();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("proxy-mock-host-repo");
    init_git_repo(&repo);
    let (host_surface, _) = make_surface(repo.clone(), Vec::new());

    let target_id = "s00000000000000bb".to_string();
    let target_token = generate_token().unwrap();
    let target_token_path = surface_token_path_for_id(&target_id).unwrap();
    write_file(&target_token_path, &target_token);

    let mock_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let mock_port = mock_listener.local_addr().unwrap().port();
    let captured_raw = Arc::new(Mutex::new(String::new()));
    let captured_bg = Arc::clone(&captured_raw);

    let mock_handle = std::thread::spawn(move || {
        let (mut stream, _) = mock_listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut buf = Vec::new();
        let mut tmp = [0u8; 4096];
        let head_end = loop {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos;
            }
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
        };
        let head_str = std::str::from_utf8(&buf[..head_end]).unwrap();
        let content_len = head_str
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                if k.eq_ignore_ascii_case("content-length") {
                    v.trim().parse::<usize>().ok()
                } else {
                    None
                }
            })
            .unwrap_or(0);
        while buf.len() < head_end + 4 + content_len {
            let n = stream.read(&mut tmp).unwrap();
            assert!(n > 0);
            buf.extend_from_slice(&tmp[..n]);
        }
        *captured_bg.lock().unwrap() = String::from_utf8(buf).unwrap();
        let body = r#"{"ok":true,"echo":"upstream"}"#;
        let resp = format!(
            "HTTP/1.1 201 Created\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).unwrap();
        stream.flush().unwrap();
    });

    let entry = RegistryEntry {
        id: target_id.clone(),
        name: "mock-peer".to_string(),
        root: repo,
        branch: Some("main".to_string()),
        pid: std::process::id(),
        port: mock_port,
        started_at: 1_700_000_000,
        doing: String::new(),
        state: SurfaceState::Idle,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    };
    let entry_clone = entry.clone();
    host_surface.set_surface_control_ops(blyte_cli::serve::SurfaceControlOps {
        list_live: Arc::new(move || Ok(vec![entry_clone.clone()])),
        is_stale: Arc::new(|_| Ok(false)),
        stop_peer: Arc::new(|_, _| blyte_cli::serve::PeerStopOutcome::Stopped),
        reload_peer: Arc::new(|_| blyte_cli::serve::PeerReloadOutcome::Reloaded),
    });

    let req = Request {
        method: "POST".to_string(),
        path: format!("/api/proxy/{target_id}/api/custom/endpoint"),
        query: vec![
            ("token".to_string(), host_surface.token.clone()),
            ("foo".to_string(), "bar baz".to_string()),
        ],
        headers: vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", host_surface.token),
            ),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body: br#"{"hello":"world"}"#.to_vec(),
    };
    let resp = route(&host_surface, &req, 1_700_000_700);
    mock_handle.join().unwrap();

    assert_eq!(resp.status, 201);
    assert_eq!(resp.content_type, "application/json");
    assert_eq!(
        parse_json(&resp),
        serde_json::json!({ "ok": true, "echo": "upstream" })
    );

    let forwarded = captured_raw.lock().unwrap().clone();
    let first_line = forwarded.lines().next().unwrap();
    assert_eq!(
        first_line,
        "POST /api/custom/endpoint?foo=bar%20baz HTTP/1.1"
    );
    assert!(
        forwarded.contains(&format!("Authorization: Bearer {target_token}\r\n")),
        "missing target bearer token in forwarded request: {forwarded}"
    );
    assert!(
        !forwarded.contains(&host_surface.token),
        "host surface token must not leak to upstream: {forwarded}"
    );
    assert!(
        forwarded.contains("Content-Type: application/json\r\n"),
        "missing forwarded Content-Type: {forwarded}"
    );
    assert!(
        forwarded.ends_with(r#"{"hello":"world"}"#),
        "missing forwarded body: {forwarded}"
    );

    let unreachable_resp = route(
        &host_surface,
        &get_headers(
            &format!("/api/proxy/{target_id}/api/session"),
            vec![],
            vec![("Authorization", &format!("Bearer {}", host_surface.token))],
        ),
        1_700_000_701,
    );
    assert_eq!(unreachable_resp.status, 502);
    assert_eq!(unreachable_resp.content_type, "application/json");
    assert!(parse_json(&unreachable_resp)["error"].is_string());

    let host_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let host_port = host_listener.local_addr().unwrap().port();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let host_arc = Arc::new(host_surface);
    let host_bg = Arc::clone(&host_arc);
    let server_thread = std::thread::spawn(move || {
        blyte_cli::http::serve_until(
            host_listener,
            move || stop_bg.load(Ordering::Acquire),
            move |r| route(&host_bg, r, 1_700_000_702),
        )
        .unwrap();
    });

    let wire_502 = send_http(
        host_port,
        &format!(
            "GET /api/proxy/{target_id}/api/session HTTP/1.1\r\nHost: 127.0.0.1:{host_port}\r\nAuthorization: Bearer {}\r\nConnection: close\r\n\r\n",
            host_arc.token
        ),
    );
    stop.store(true, Ordering::Release);
    server_thread.join().unwrap();

    assert!(
        wire_502.starts_with("HTTP/1.1 502 Bad Gateway\r\n"),
        "expected HTTP/1.1 502 Bad Gateway on wire, got: {wire_502}"
    );
    let (wire_status, wire_body) = parse_http_status_and_body(&wire_502);
    assert_eq!(wire_status, 502);
    let wire_json: serde_json::Value = serde_json::from_str(&wire_body).unwrap();
    assert!(wire_json["error"].is_string());

    let _ = std::fs::remove_file(&target_token_path);
}

#[test]
fn post_surfaces_start_returns_404_for_missing_folder_and_400_for_files_and_bad_flag() {
    ensure_isolated_state_home();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("start-check-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());

    let missing = d.path().join("brand-new-missing");
    let resp_default = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/start",
            &serde_json::json!({ "folder": missing.to_string_lossy() }),
        ),
        1_700_000_800,
    );
    assert_eq!(resp_default.status, 404);
    let body_default = parse_json(&resp_default);
    assert_eq!(body_default["code"], "folder_not_found");
    assert_eq!(body_default["path"], missing.display().to_string());
    assert_eq!(
        body_default["error"],
        format!("folder does not exist: {}", missing.display())
    );
    assert!(!missing.exists());

    let resp_false = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/start",
            &serde_json::json!({
                "folder": missing.to_string_lossy(),
                "create_if_missing": false
            }),
        ),
        1_700_000_801,
    );
    assert_eq!(resp_false.status, 404);
    let body_false = parse_json(&resp_false);
    assert_eq!(body_false["code"], "folder_not_found");
    assert_eq!(body_false["path"], missing.display().to_string());
    assert!(!missing.exists());

    let bad_flag = route(
        &surface,
        &post_json(
            &surface,
            "/api/surfaces/start",
            &serde_json::json!({
                "folder": missing.to_string_lossy(),
                "create_if_missing": "yes"
            }),
        ),
        1_700_000_802,
    );
    assert_eq!(bad_flag.status, 400);
    assert!(parse_json(&bad_flag)["error"]
        .as_str()
        .unwrap()
        .contains("create_if_missing"));

    let existing_file = d.path().join("not-a-folder.txt");
    std::fs::write(&existing_file, "hello\n").unwrap();
    for create_flag in [false, true] {
        let resp_file = route(
            &surface,
            &post_json(
                &surface,
                "/api/surfaces/start",
                &serde_json::json!({
                    "folder": existing_file.to_string_lossy(),
                    "create_if_missing": create_flag
                }),
            ),
            1_700_000_803,
        );
        assert_eq!(resp_file.status, 400);
        let err_msg = parse_json(&resp_file)["error"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            err_msg.contains("path is not a directory"),
            "create_if_missing={create_flag}, got: {err_msg}"
        );

        let nested_under_file = existing_file.join("child");
        let resp_parent_file = route(
            &surface,
            &post_json(
                &surface,
                "/api/surfaces/start",
                &serde_json::json!({
                    "folder": nested_under_file.to_string_lossy(),
                    "create_if_missing": create_flag
                }),
            ),
            1_700_000_804,
        );
        assert_eq!(resp_parent_file.status, 400);
        let parent_err = parse_json(&resp_parent_file)["error"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            parent_err.contains("path is not a directory"),
            "create_if_missing={create_flag}, got: {parent_err}"
        );
    }
}

#[cfg(unix)]
#[test]
fn post_surfaces_start_creates_missing_folder_and_refuses_protected_dirs() {
    use std::sync::mpsc;

    struct ChildGuard(Option<std::process::Child>);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }

    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let state_dir = tmp.path().join("state");
    let repo = tmp.path().join("host-repo");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&state_dir).unwrap();
    init_repo_with_commit(&repo);

    let mut child = blyte_command()
        .args(["--foreground", "--no-open", "--port", "0"])
        .current_dir(&repo)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("BLYTE_STATE_DIR", &state_dir)
        .env_remove("XDG_STATE_HOME")
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let mut guard = ChildGuard(Some(child));

    let stderr_handle = std::thread::spawn(move || {
        let mut buf = String::new();
        let _ = stderr.read_to_string(&mut buf);
        buf
    });
    let (tx, rx) = mpsc::channel::<String>();
    let stdout_handle = std::thread::spawn(move || {
        let reader = BufReader::new(stdout);
        for line in reader.lines().map_while(Result::ok) {
            if tx.send(line).is_err() {
                break;
            }
        }
    });

    let deadline = Instant::now() + WAIT;
    let mut ready = None;
    while Instant::now() < deadline {
        if let Ok(line) = rx.recv_timeout(Duration::from_millis(100)) {
            if let Some(parsed) = parse_surface_ready_line(&line) {
                ready = Some(parsed);
                break;
            }
        }
    }
    let Some((_, host_port, host_token)) = ready else {
        drop(guard);
        let stderr_text = stderr_handle.join().unwrap_or_default();
        panic!("host surface did not become ready; stderr={stderr_text}");
    };

    let post_start = |payload: &serde_json::Value| -> (u16, serde_json::Value) {
        let body = serde_json::to_string(payload).unwrap();
        let raw = send_http(
            host_port,
            &format!(
                "POST /api/surfaces/start HTTP/1.1\r\nHost: 127.0.0.1:{host_port}\r\nOrigin: http://127.0.0.1:{host_port}\r\n{TOKEN_HEADER}: {host_token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            ),
        );
        let (status, resp_body) = parse_http_status_and_body(&raw);
        let json = serde_json::from_str(&resp_body).unwrap_or_else(|e| {
            panic!("expected JSON (status {status}): {resp_body:?}: {e}");
        });
        (status, json)
    };

    let (prot_status, prot_body) = post_start(&serde_json::json!({
        "folder": "~/.ssh",
        "create_if_missing": true
    }));
    assert_eq!(prot_status, 400, "body={prot_body}");
    assert!(!home.join(".ssh").exists());

    let target_dir = tmp.path().join("new-projects/alpha-app");
    assert!(!target_dir.exists());

    let (first_status, first_body) = post_start(&serde_json::json!({
        "folder": target_dir.to_string_lossy()
    }));
    assert_eq!(first_status, 404, "body={first_body}");
    assert_eq!(first_body["code"], "folder_not_found");
    assert_eq!(first_body["path"], target_dir.display().to_string());
    assert!(!target_dir.exists());

    let (create_status, create_body) = post_start(&serde_json::json!({
        "folder": target_dir.to_string_lossy(),
        "create_if_missing": true
    }));
    assert_eq!(create_status, 200, "body={create_body}");
    assert!(
        target_dir.is_dir(),
        "expected created dir at {}",
        target_dir.display()
    );
    let new_url = create_body["url"].as_str().unwrap();
    let after_host = new_url.strip_prefix("http://127.0.0.1:").unwrap();
    let (new_port_str, open_code) = after_host.split_once("/#open=").unwrap();
    let new_port: u16 = new_port_str.parse().unwrap();

    let open_payload = serde_json::json!({ "code": open_code }).to_string();
    let open_raw = send_http(
        new_port,
        &format!(
            "POST /api/open HTTP/1.1\r\nHost: 127.0.0.1:{new_port}\r\nOrigin: http://127.0.0.1:{new_port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{open_payload}",
            open_payload.len()
        ),
    );
    let (open_status, open_body_str) = parse_http_status_and_body(&open_raw);
    assert_eq!(open_status, 200, "open failed: {open_raw}");
    let open_json: serde_json::Value = serde_json::from_str(&open_body_str).unwrap();
    let new_token = open_json["token"].as_str().unwrap();

    let stop_new_raw = send_http(
        new_port,
        &format!(
            "POST /api/session/stop HTTP/1.1\r\nHost: 127.0.0.1:{new_port}\r\nOrigin: http://127.0.0.1:{new_port}\r\n{TOKEN_HEADER}: {new_token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    );
    let (stop_new_status, _) = parse_http_status_and_body(&stop_new_raw);
    assert_eq!(
        stop_new_status, 202,
        "stop new surface failed: {stop_new_raw}"
    );

    let stop_host_raw = send_http(
        host_port,
        &format!(
            "POST /api/session/stop HTTP/1.1\r\nHost: 127.0.0.1:{host_port}\r\nOrigin: http://127.0.0.1:{host_port}\r\n{TOKEN_HEADER}: {host_token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
        ),
    );
    let (stop_host_status, _) = parse_http_status_and_body(&stop_host_raw);
    assert_eq!(
        stop_host_status, 202,
        "stop host surface failed: {stop_host_raw}"
    );

    let mut host_child = guard.0.take().unwrap();
    let host_exit = host_child.wait().unwrap();
    assert!(host_exit.success(), "host exited with {host_exit}");
    drop(rx);
    let _ = stdout_handle.join();
    let _ = stderr_handle.join();
}

#[test]
fn api_files_requires_auth_lists_tracked_and_untracked_ranks_and_limits() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("files-repo");
    init_repo_with_commit(&repo);

    write_file(&repo.join(".gitignore"), "ignored.log\nbuild/\n");
    write_file(&repo.join("src/serve.rs"), "pub fn run() {}\n");
    write_file(
        &repo.join("crates/deep/src/serve.rs"),
        "pub fn deep_run() {}\n",
    );
    write_file(&repo.join("src/serve.rs.bak"), "backup\n");
    write_file(&repo.join("src/my_serve.rs"), "helper\n");
    write_file(&repo.join("serve.rs/nested.txt"), "nested\n");
    write_file(&repo.join("s/e/r/v/e/file.rs"), "fuzzy\n");
    write_file(&repo.join("docs/guide.md"), "# Guide\n");
    write_file(&repo.join("alpha.txt"), "a\n");
    write_file(&repo.join("beta.txt"), "b\n");
    write_file(&repo.join("gamma.txt"), "g\n");
    write_file(&repo.join("delta.txt"), "d\n");
    write_file(&repo.join("epsilon.txt"), "e\n");
    write_file(&repo.join("zeta.txt"), "z\n");

    assert!(Command::new("git")
        .args([
            "add",
            ".gitignore",
            "src",
            "crates",
            "serve.rs",
            "s",
            "docs",
            "alpha.txt",
            "beta.txt",
            "gamma.txt",
            "delta.txt",
            "epsilon.txt",
            "zeta.txt"
        ])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "add workspace files"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    write_file(&repo.join("untracked_notes.md"), "untracked\n");
    write_file(&repo.join("ignored.log"), "secret\n");
    write_file(&repo.join("build/output.bin"), "bin\n");
    write_file(&repo.join(".wt/T1.json"), "{}\n");

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_001_000u64;

    let unauth = route(&surface, &get_headers("/api/files", vec![], vec![]), t);
    assert_eq!(unauth.status, 403);
    assert!(parse_json(&unauth)["error"].is_string());

    let wrong_token = route(
        &surface,
        &get_headers("/api/files", vec![], vec![(TOKEN_HEADER, "wrong-token")]),
        t,
    );
    assert_eq!(wrong_token.status, 403);

    let post_resp = route(
        &surface,
        &post_json(&surface, "/api/files", &serde_json::json!({})),
        t,
    );
    assert_eq!(post_resp.status, 405);

    let default_resp = route(&surface, &get(&surface, "/api/files", vec![]), t);
    assert_eq!(default_resp.status, 200);
    let default_val = parse_json(&default_resp);
    let default_files: Vec<String> = default_val["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let default_total = default_val["total"].as_u64().unwrap() as usize;
    assert_eq!(default_files.len(), 12);
    assert_eq!(default_total, 16);

    let all_resp = route(
        &surface,
        &get(&surface, "/api/files", vec![("limit", "50")]),
        t,
    );
    assert_eq!(all_resp.status, 200);
    let all_val = parse_json(&all_resp);
    let all_files: Vec<String> = all_val["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(all_files.len(), 16);
    assert!(all_files.contains(&"README.md".to_string()));
    assert!(all_files.contains(&"untracked_notes.md".to_string()));
    assert!(!all_files.iter().any(|p| p.contains("ignored.log")));
    assert!(!all_files.iter().any(|p| p.starts_with("build/")));
    assert!(!all_files.iter().any(|p| p.starts_with(".wt/")));
    assert!(!all_files.iter().any(|p| p.starts_with(".git/")));

    let ranked_resp = route(
        &surface,
        &get(
            &surface,
            "/api/files",
            vec![("q", "SERVE.RS"), ("limit", "10")],
        ),
        t,
    );
    assert_eq!(ranked_resp.status, 200);
    let ranked_val = parse_json(&ranked_resp);
    let ranked_files: Vec<String> = ranked_val["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        ranked_files,
        vec![
            "src/serve.rs",
            "crates/deep/src/serve.rs",
            "src/serve.rs.bak",
            "src/my_serve.rs",
            "serve.rs/nested.txt",
            "s/e/r/v/e/file.rs",
        ]
    );
    assert_eq!(ranked_val["total"], 6);

    let limited_resp = route(
        &surface,
        &get(
            &surface,
            "/api/files",
            vec![("q", "serve.rs"), ("limit", "2")],
        ),
        t,
    );
    assert_eq!(limited_resp.status, 200);
    let limited_val = parse_json(&limited_resp);
    assert_eq!(
        limited_val["files"],
        serde_json::json!(["src/serve.rs", "crates/deep/src/serve.rs"])
    );
    assert_eq!(limited_val["total"], 6);

    let clamped_min = route(
        &surface,
        &get(&surface, "/api/files", vec![("limit", "0")]),
        t,
    );
    assert_eq!(clamped_min.status, 200);
    assert_eq!(
        parse_json(&clamped_min)["files"].as_array().unwrap().len(),
        1
    );

    let bad_limit = route(
        &surface,
        &get(&surface, "/api/files", vec![("limit", "nope")]),
        t,
    );
    assert_eq!(bad_limit.status, 400);

    let fuzzy_resp = route(
        &surface,
        &get(&surface, "/api/files", vec![("q", "dgm")]),
        t,
    );
    assert_eq!(fuzzy_resp.status, 200);
    let fuzzy_files: Vec<String> = parse_json(&fuzzy_resp)["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    assert!(
        fuzzy_files.contains(&"docs/guide.md".to_string()),
        "expected fuzzy match for docs/guide.md, got: {fuzzy_files:?}"
    );

    write_file(&repo.join("fresh_after_cache.rs"), "fn fresh() {}\n");
    let still_cached = route(
        &surface,
        &get(&surface, "/api/files", vec![("q", "fresh_after_cache")]),
        t + 1,
    );
    assert_eq!(still_cached.status, 200);
    assert_eq!(parse_json(&still_cached)["total"], 0);

    let after_ttl = route(
        &surface,
        &get(&surface, "/api/files", vec![("q", "fresh_after_cache")]),
        t + blyte_cli::serve::FILES_CACHE_TTL_SECS,
    );
    assert_eq!(after_ttl.status, 200);
    assert_eq!(
        parse_json(&after_ttl)["files"],
        serde_json::json!(["fresh_after_cache.rs"])
    );
}

#[test]
fn api_files_non_git_folder_walks_and_skips_excluded_dirs() {
    let d = tempfile::tempdir().unwrap();
    let folder = d.path().join("plain-workspace");
    std::fs::create_dir_all(&folder).unwrap();

    write_file(&folder.join("notes.md"), "hello\n");
    write_file(&folder.join("src/main.rs"), "fn main() {}\n");
    write_file(&folder.join(".wt/run.json"), "{}\n");
    write_file(&folder.join("target/debug/app"), "bin\n");
    write_file(&folder.join("node_modules/pkg/index.js"), "export {};\n");

    let (surface, _) = make_surface(folder, Vec::new());
    let resp = route(
        &surface,
        &get(&surface, "/api/files", vec![("limit", "50")]),
        1_700_002_000,
    );
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    assert_eq!(val["files"], serde_json::json!(["notes.md", "src/main.rs"]));
    assert_eq!(val["total"], 2);
}

#[test]
fn session_git_branch_and_dirty_status() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("git-status-repo");
    init_repo_with_commit(&repo);
    assert!(Command::new("git")
        .args(["checkout", "-q", "-b", "feat/top-bar"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_003_000u64;

    let clean_resp = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(clean_resp.status, 200);
    let clean_val = parse_json(&clean_resp);
    assert_eq!(clean_val["repository"], true);
    assert_eq!(clean_val["git_branch"], "feat/top-bar");
    assert_eq!(clean_val["git_dirty"], false);

    write_file(&repo.join("README.md"), "hello\nuncommitted change\n");

    let cached_resp = route(&surface, &get(&surface, "/api/session", vec![]), t + 1);
    assert_eq!(cached_resp.status, 200);
    assert_eq!(parse_json(&cached_resp)["git_dirty"], false);

    let t_dirty = t + blyte_cli::serve::GIT_STATUS_CACHE_TTL_SECS;
    let dirty_resp = route(&surface, &get(&surface, "/api/session", vec![]), t_dirty);
    assert_eq!(dirty_resp.status, 200);
    let dirty_val = parse_json(&dirty_resp);
    assert_eq!(dirty_val["git_branch"], "feat/top-bar");
    assert_eq!(dirty_val["git_dirty"], true);

    assert!(Command::new("git")
        .args(["checkout", "-q", "--", "README.md"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["checkout", "-q", "--detach", "HEAD"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    let expected_short_sha = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();

    let t_detached = t_dirty + blyte_cli::serve::GIT_STATUS_CACHE_TTL_SECS;
    let detached_resp = route(&surface, &get(&surface, "/api/session", vec![]), t_detached);
    assert_eq!(detached_resp.status, 200);
    let detached_val = parse_json(&detached_resp);
    assert_eq!(detached_val["git_branch"], expected_short_sha);
    assert_eq!(detached_val["git_dirty"], false);

    let plain_dir = d.path().join("non-git-folder");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let (plain_surface, _) = make_surface(plain_dir, Vec::new());
    let plain_resp = route(
        &plain_surface,
        &get(&plain_surface, "/api/session", vec![]),
        t,
    );
    assert_eq!(plain_resp.status, 200);
    let plain_val = parse_json(&plain_resp);
    assert_eq!(plain_val["repository"], false);
    assert_eq!(plain_val["git_branch"], serde_json::Value::Null);
    assert_eq!(plain_val["git_dirty"], false);
}

#[test]
fn api_files_errors_when_git_ls_files_fails_in_repository() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("corrupt-index-repo");
    init_repo_with_commit(&repo);
    std::fs::write(repo.join(".git/index"), b"corrupt-index-bytes").unwrap();

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let resp = route(
        &surface,
        &get(&surface, "/api/files", vec![]),
        1_700_004_000,
    );
    assert_eq!(resp.status, 500);
    let err = parse_json(&resp)["error"]
        .as_str()
        .unwrap_or("")
        .to_string();
    assert!(
        err.contains("git ls-files") && err.contains(&repo.display().to_string()),
        "expected git ls-files error naming repo path, got: {err}"
    );
}

#[test]
fn api_folders_complete_auth_matching_common_prefix_dotfiles_and_missing_parent() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("complete-host-repo");
    init_git_repo(&repo);
    let (surface, _) = make_surface(repo, Vec::new());
    let t = 1_700_005_000u64;

    let workspace = d.path().join("dirs");
    std::fs::create_dir_all(workspace.join("alpha-one")).unwrap();
    std::fs::create_dir_all(workspace.join("alpha-two")).unwrap();
    std::fs::create_dir_all(workspace.join("beta")).unwrap();
    std::fs::create_dir_all(workspace.join(".hidden-dir")).unwrap();
    std::fs::create_dir_all(workspace.join(".ssh")).unwrap();
    std::fs::create_dir_all(workspace.join(".aws")).unwrap();
    std::fs::create_dir_all(workspace.join(".gnupg")).unwrap();
    write_file(&workspace.join("alpha-file.txt"), "not a directory\n");
    write_file(&workspace.join("readme.md"), "file\n");

    let workspace_slash = format!("{}/", workspace.display());

    let unauth = route(
        &surface,
        &get_headers(
            "/api/folders/complete",
            vec![("prefix", workspace_slash.as_str())],
            vec![],
        ),
        t,
    );
    assert_eq!(unauth.status, 403);
    assert!(parse_json(&unauth)["error"].is_string());

    let bad_tok = route(
        &surface,
        &get_headers(
            "/api/folders/complete",
            vec![("prefix", workspace_slash.as_str())],
            vec![(TOKEN_HEADER, "bad-token")],
        ),
        t,
    );
    assert_eq!(bad_tok.status, 403);

    let post_resp = route(
        &surface,
        &post_json(&surface, "/api/folders/complete", &serde_json::json!({})),
        t,
    );
    assert_eq!(post_resp.status, 405);

    let list_all = route(
        &surface,
        &get(
            &surface,
            "/api/folders/complete",
            vec![("prefix", workspace_slash.as_str())],
        ),
        t,
    );
    assert_eq!(list_all.status, 200);
    let list_val = parse_json(&list_all);
    assert_eq!(
        list_val["matches"],
        serde_json::json!([
            format!("{workspace_slash}alpha-one/"),
            format!("{workspace_slash}alpha-two/"),
            format!("{workspace_slash}beta/"),
        ])
    );
    assert_eq!(list_val["common_prefix"], workspace_slash);

    let alpha_prefix = format!("{workspace_slash}al");
    let alpha_resp = route(
        &surface,
        &get(
            &surface,
            "/api/folders/complete",
            vec![("prefix", alpha_prefix.as_str())],
        ),
        t,
    );
    assert_eq!(alpha_resp.status, 200);
    let alpha_val = parse_json(&alpha_resp);
    assert_eq!(
        alpha_val["matches"],
        serde_json::json!([
            format!("{workspace_slash}alpha-one/"),
            format!("{workspace_slash}alpha-two/"),
        ])
    );
    assert_eq!(
        alpha_val["common_prefix"],
        format!("{workspace_slash}alpha-")
    );

    let dot_prefix = format!("{workspace_slash}.");
    let dot_resp = route(
        &surface,
        &get(
            &surface,
            "/api/folders/complete",
            vec![("prefix", dot_prefix.as_str())],
        ),
        t,
    );
    assert_eq!(dot_resp.status, 200);
    let dot_val = parse_json(&dot_resp);
    assert_eq!(
        dot_val["matches"],
        serde_json::json!([format!("{workspace_slash}.hidden-dir/")])
    );
    assert_eq!(
        dot_val["common_prefix"],
        format!("{workspace_slash}.hidden-dir/")
    );

    let missing_prefix = format!("{}/does-not-exist/sub", d.path().display());
    let missing_resp = route(
        &surface,
        &get(
            &surface,
            "/api/folders/complete",
            vec![("prefix", missing_prefix.as_str())],
        ),
        t,
    );
    assert_eq!(missing_resp.status, 200);
    let missing_val = parse_json(&missing_resp);
    assert_eq!(missing_val["matches"], serde_json::json!([]));
    assert_eq!(missing_val["common_prefix"], serde_json::Value::Null);
}

#[test]
fn api_git_changes_auth_status_numstat_unborn_head_wt_exclusion_truncation_and_non_git() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("changes-repo");
    init_repo_with_commit(&repo);
    assert!(Command::new("git")
        .args(["checkout", "-q", "-b", "feat/inspector-changes"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    write_file(&repo.join("keep.txt"), "one\ntwo\nthree\n");
    write_file(&repo.join("old.txt"), "alpha\nbeta\n");
    write_file(&repo.join("drop.txt"), "gone\n");
    assert!(Command::new("git")
        .args(["add", "keep.txt", "old.txt", "drop.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "seed"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    write_file(&repo.join("keep.txt"), "one\nTWO\nthree\nfour\n");
    write_file(&repo.join("staged_new.txt"), "a\nb\nc\n");
    assert!(Command::new("git")
        .args(["add", "staged_new.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["mv", "old.txt", "renamed.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["rm", "-q", "drop.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    write_file(&repo.join("notes/untracked.txt"), "hello\nworld\n");
    write_file(&repo.join(".wt/internal.log"), "should be ignored\n");

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_006_000u64;

    let unauth = route(
        &surface,
        &get_headers("/api/git/changes", vec![], vec![]),
        t,
    );
    assert_eq!(unauth.status, 403);
    assert!(parse_json(&unauth)["error"].is_string());

    let wrong = flip_last_hex_char(&surface.token);
    let bad_tok = route(
        &surface,
        &get_headers(
            "/api/git/changes",
            vec![],
            vec![(TOKEN_HEADER, wrong.as_str())],
        ),
        t,
    );
    assert_eq!(bad_tok.status, 403);

    let post_resp = route(
        &surface,
        &post_json(&surface, "/api/git/changes", &serde_json::json!({})),
        t,
    );
    assert_eq!(post_resp.status, 405);

    let resp = route(&surface, &get(&surface, "/api/git/changes", vec![]), t);
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    assert_eq!(val["is_git"], true);
    assert_eq!(val["branch"], "feat/inspector-changes");
    assert_eq!(val["truncated"], false);

    let files = val["files"].as_array().unwrap();
    let by_path = |p: &str| {
        files
            .iter()
            .find(|f| f["path"].as_str() == Some(p))
            .unwrap_or_else(|| panic!("missing {p} in {files:?}"))
    };

    assert!(
        !files
            .iter()
            .any(|f| f["path"].as_str().is_some_and(|p| p.starts_with(".wt/"))),
        "untracked .wt/ entries must be excluded: {files:?}"
    );

    let keep = by_path("keep.txt");
    assert_eq!(keep["status"], "M");
    assert_eq!(keep["staged"], false);
    assert_eq!(keep["insertions"], 2);
    assert_eq!(keep["deletions"], 1);

    let staged_new = by_path("staged_new.txt");
    assert_eq!(staged_new["status"], "A");
    assert_eq!(staged_new["staged"], true);
    assert_eq!(staged_new["insertions"], 3);
    assert_eq!(staged_new["deletions"], 0);

    let dropped = by_path("drop.txt");
    assert_eq!(dropped["status"], "D");
    assert_eq!(dropped["staged"], true);
    assert_eq!(dropped["insertions"], 0);
    assert_eq!(dropped["deletions"], 1);

    let renamed = by_path("renamed.txt");
    assert_eq!(renamed["status"], "R");
    assert_eq!(renamed["staged"], true);

    let untracked = by_path("notes/untracked.txt");
    assert_eq!(untracked["status"], "?");
    assert_eq!(untracked["staged"], false);
    assert_eq!(untracked["insertions"], 2);
    assert_eq!(untracked["deletions"], 0);

    let unborn = d.path().join("unborn-repo");
    init_git_repo(&unborn);
    write_file(&unborn.join("first.txt"), "alpha\nbeta\n");
    write_file(&unborn.join("loose.txt"), "gamma\n");
    assert!(Command::new("git")
        .args(["add", "first.txt"])
        .current_dir(&unborn)
        .status()
        .unwrap()
        .success());
    let (unborn_surface, _) = make_surface(unborn, Vec::new());
    let unborn_resp = route(
        &unborn_surface,
        &get(&unborn_surface, "/api/git/changes", vec![]),
        t,
    );
    assert_eq!(unborn_resp.status, 200);
    let unborn_val = parse_json(&unborn_resp);
    assert_eq!(unborn_val["is_git"], true);
    assert_eq!(unborn_val["truncated"], false);
    let unborn_files = unborn_val["files"].as_array().unwrap();
    let first = unborn_files
        .iter()
        .find(|f| f["path"] == "first.txt")
        .unwrap();
    assert_eq!(first["status"], "A");
    assert_eq!(first["staged"], true);
    assert_eq!(first["insertions"], 2);
    assert_eq!(first["deletions"], 0);
    let loose = unborn_files
        .iter()
        .find(|f| f["path"] == "loose.txt")
        .unwrap();
    assert_eq!(loose["status"], "?");
    assert_eq!(loose["staged"], false);
    assert_eq!(loose["insertions"], 1);
    assert_eq!(loose["deletions"], 0);

    let many_repo = d.path().join("many-files-repo");
    init_repo_with_commit(&many_repo);
    for idx in 0..205 {
        write_file(&many_repo.join(format!("f_{idx:03}.txt")), "x\n");
    }
    let (many_surface, _) = make_surface(many_repo, Vec::new());
    let many_resp = route(
        &many_surface,
        &get(&many_surface, "/api/git/changes", vec![]),
        t,
    );
    assert_eq!(many_resp.status, 200);
    let many_val = parse_json(&many_resp);
    assert_eq!(many_val["is_git"], true);
    assert_eq!(many_val["truncated"], true);
    assert_eq!(many_val["files"].as_array().unwrap().len(), 200);

    let plain_dir = d.path().join("non-git-changes");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let (plain_surface, _) = make_surface(plain_dir, Vec::new());
    let plain_resp = route(
        &plain_surface,
        &get(&plain_surface, "/api/git/changes", vec![]),
        t,
    );
    assert_eq!(plain_resp.status, 200);
    assert_eq!(
        parse_json(&plain_resp),
        serde_json::json!({
            "is_git": false,
            "branch": serde_json::Value::Null,
            "files": [],
            "truncated": false,
        })
    );
}

#[test]
fn api_git_diff_auth_validation_tracked_untracked_binary_cap_and_redaction() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("diff-repo");
    init_repo_with_commit(&repo);
    let env_secret = "super-secret-env-token-9876543210";
    let github_secret = format!("{}_{}", "ghp", "1234567890abcdef1234567890abcdef1234");
    write_file(&repo.join(".env"), &format!("APP_SECRET={env_secret}\n"));
    write_file(
        &repo.join("README.md"),
        &format!("hello\nchanged line\nkey={github_secret}\nenv={env_secret}\n"),
    );
    write_file(
        &repo.join("sub/new_file.txt"),
        &format!("first line\nsecond line with {env_secret}\n"),
    );
    std::fs::write(
        repo.join("blob.bin"),
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR",
    )
    .unwrap();

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_006_100u64;

    let unauth = route(
        &surface,
        &get_headers("/api/git/diff", vec![("path", "README.md")], vec![]),
        t,
    );
    assert_eq!(unauth.status, 403);
    assert!(parse_json(&unauth)["error"].is_string());

    let wrong = flip_last_hex_char(&surface.token);
    let bad_tok = route(
        &surface,
        &get_headers(
            "/api/git/diff",
            vec![("path", "README.md")],
            vec![(TOKEN_HEADER, wrong.as_str())],
        ),
        t,
    );
    assert_eq!(bad_tok.status, 403);

    let post_resp = route(
        &surface,
        &post_json(&surface, "/api/git/diff", &serde_json::json!({})),
        t,
    );
    assert_eq!(post_resp.status, 405);

    let missing_path = route(&surface, &get(&surface, "/api/git/diff", vec![]), t);
    assert_eq!(missing_path.status, 400);

    for bad_path in [
        "",
        "../outside.txt",
        "sub/../../outside.txt",
        "/etc/passwd",
        "bad\0name.txt",
    ] {
        let resp = route(
            &surface,
            &get(&surface, "/api/git/diff", vec![("path", bad_path)]),
            t,
        );
        assert_eq!(
            resp.status, 400,
            "expected 400 for invalid path {bad_path:?}, got {}",
            resp.status
        );
        assert!(parse_json(&resp)["error"].is_string());
    }

    let tracked_resp = route(
        &surface,
        &get(&surface, "/api/git/diff", vec![("path", "README.md")]),
        t,
    );
    assert_eq!(tracked_resp.status, 200);
    let tracked_val = parse_json(&tracked_resp);
    assert_eq!(tracked_val["path"], "README.md");
    assert_eq!(tracked_val["truncated"], false);
    let tracked_diff = tracked_val["diff"].as_str().unwrap();
    assert!(tracked_diff.contains("+++ b/README.md"), "{tracked_diff}");
    assert!(tracked_diff.contains("+changed line"), "{tracked_diff}");
    assert!(
        !tracked_diff.contains(&github_secret),
        "GitHub token must be redacted in tracked diff: {tracked_diff}"
    );
    assert!(
        !tracked_diff.contains(env_secret),
        ".env secret must be redacted in tracked diff: {tracked_diff}"
    );

    let untracked_resp = route(
        &surface,
        &get(
            &surface,
            "/api/git/diff",
            vec![("path", "sub/new_file.txt")],
        ),
        t,
    );
    assert_eq!(untracked_resp.status, 200);
    let untracked_val = parse_json(&untracked_resp);
    assert_eq!(untracked_val["path"], "sub/new_file.txt");
    assert_eq!(untracked_val["truncated"], false);
    let untracked_diff = untracked_val["diff"].as_str().unwrap();
    assert!(
        untracked_diff.starts_with("--- /dev/null\n+++ b/sub/new_file.txt\n@@ -0,0 +1,2 @@\n"),
        "unexpected untracked diff header: {untracked_diff}"
    );
    assert!(untracked_diff.contains("+first line\n"), "{untracked_diff}");
    assert!(
        !untracked_diff.contains(env_secret),
        ".env secret must be redacted in untracked diff: {untracked_diff}"
    );

    let bin_resp = route(
        &surface,
        &get(&surface, "/api/git/diff", vec![("path", "blob.bin")]),
        t,
    );
    assert_eq!(bin_resp.status, 200);
    let bin_val = parse_json(&bin_resp);
    assert_eq!(bin_val["path"], "blob.bin");
    assert_eq!(bin_val["truncated"], false);
    let bin_diff = bin_val["diff"].as_str().unwrap();
    assert!(
        bin_diff.contains("Binary file"),
        "expected Binary file notice, got: {bin_diff}"
    );

    let large_line = "x".repeat(200);
    let large_content = format!("{}\n", vec![large_line.as_str(); 800].join("\n"));
    write_file(&repo.join("README.md"), &large_content);
    let capped_resp = route(
        &surface,
        &get(&surface, "/api/git/diff", vec![("path", "README.md")]),
        t,
    );
    assert_eq!(capped_resp.status, 200);
    let capped_val = parse_json(&capped_resp);
    assert_eq!(capped_val["truncated"], true);
    assert!(capped_val["diff"].as_str().unwrap().len() <= 128 * 1024);

    let large_untracked = format!("{}\n", vec![large_line.as_str(); 400].join("\n"));
    write_file(&repo.join("huge_new.txt"), &large_untracked);
    let huge_resp = route(
        &surface,
        &get(&surface, "/api/git/diff", vec![("path", "huge_new.txt")]),
        t,
    );
    assert_eq!(huge_resp.status, 200);
    let huge_val = parse_json(&huge_resp);
    assert_eq!(huge_val["truncated"], true);
    assert!(huge_val["diff"]
        .as_str()
        .unwrap()
        .starts_with("--- /dev/null\n+++ b/huge_new.txt\n"));

    let unborn = d.path().join("unborn-diff-repo");
    init_git_repo(&unborn);
    write_file(&unborn.join("staged.rs"), "fn main() {}\n");
    assert!(Command::new("git")
        .args(["add", "staged.rs"])
        .current_dir(&unborn)
        .status()
        .unwrap()
        .success());
    let (unborn_surface, _) = make_surface(unborn, Vec::new());
    let unborn_diff_resp = route(
        &unborn_surface,
        &get(
            &unborn_surface,
            "/api/git/diff",
            vec![("path", "staged.rs")],
        ),
        t,
    );
    assert_eq!(unborn_diff_resp.status, 200);
    let unborn_diff_val = parse_json(&unborn_diff_resp);
    assert!(
        unborn_diff_val["diff"]
            .as_str()
            .unwrap()
            .contains("+fn main() {}"),
        "got: {unborn_diff_val}"
    );

    let plain_dir = d.path().join("non-git-diff");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let (plain_surface, _) = make_surface(plain_dir, Vec::new());
    let plain_resp = route(
        &plain_surface,
        &get(&plain_surface, "/api/git/diff", vec![("path", "README.md")]),
        t,
    );
    assert_eq!(plain_resp.status, 200);
    assert_eq!(
        parse_json(&plain_resp),
        serde_json::json!({
            "path": "README.md",
            "diff": "",
            "truncated": false,
        })
    );

    #[cfg(unix)]
    {
        let outside = d.path().join("outside-secret.txt");
        write_file(&outside, "must not escape\n");
        std::os::unix::fs::symlink(&outside, repo.join("escape_link.txt")).unwrap();
        let escape_resp = route(
            &surface,
            &get(&surface, "/api/git/diff", vec![("path", "escape_link.txt")]),
            t,
        );
        assert_eq!(escape_resp.status, 400);
        assert!(parse_json(&escape_resp)["error"].is_string());
    }
}

#[test]
fn api_session_summary_get_and_refresh_auth_persistence_and_busy_conflict() {
    struct ControllableRunner {
        started: std::sync::mpsc::Sender<String>,
        release: std::sync::mpsc::Receiver<()>,
        calls: Arc<Mutex<Vec<String>>>,
    }

    impl PromptRunner for ControllableRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.calls.lock().unwrap().push(prompt.to_string());
            let _ = self.started.send(prompt.to_string());
            let _ = self.release.recv();
            emit(EntryBody::Turn {
                n: 1,
                text: "Summary refreshed.".to_string(),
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

    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("summary-repo");
    init_repo_with_commit(&repo);
    let surface_dir = d.path().join("surface-state");
    std::fs::create_dir_all(&surface_dir).unwrap();
    let log_path = surface_dir.join("entries.jsonl");

    let (started_tx, started_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let calls_for_runner = Arc::clone(&calls);

    let session = Session::start_with_log("gemini-4-neon".into(), Some(log_path.clone()), |_| {
        Box::new(ControllableRunner {
            started: started_tx,
            release: release_rx,
            calls: calls_for_runner,
        })
    })
    .unwrap();

    let surface = Surface {
        surface_id: "s00000000000000ab".to_string(),
        surface_name: "summary-repo".to_string(),
        root: repo.clone(),
        repo: "summary-repo".to_string(),
        session,
        session_id: "sess-summary-1".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };
    let t = 1_700_007_000u64;
    let wrong = flip_last_hex_char(&surface.token);

    assert!(authenticated_api_get_routes().contains(&"/api/session/summary"));

    let unauth_get = route(
        &surface,
        &get_headers("/api/session/summary", vec![], vec![]),
        t,
    );
    assert_eq!(unauth_get.status, 403);

    let bad_get = route(
        &surface,
        &get_headers(
            "/api/session/summary",
            vec![],
            vec![(TOKEN_HEADER, wrong.as_str())],
        ),
        t,
    );
    assert_eq!(bad_get.status, 403);

    let bad_method_get = route(
        &surface,
        &post_json(&surface, "/api/session/summary", &serde_json::json!({})),
        t,
    );
    assert_eq!(bad_method_get.status, 405);

    let empty_get = route(&surface, &get(&surface, "/api/session/summary", vec![]), t);
    assert_eq!(empty_get.status, 200);
    assert_eq!(
        parse_json(&empty_get),
        serde_json::json!({
            "goal": "",
            "in_progress": [],
            "done": [],
            "next": [],
            "updated_at": serde_json::Value::Null,
        })
    );

    let updated = surface
        .session
        .summary_store()
        .apply_patch(
            blyte_cli::session::SurfaceSummaryPatch {
                goal: Some("Implement per-surface summary".to_string()),
                in_progress: Some(vec!["Add HTTP endpoints".to_string()]),
                done: Some(vec!["Add tool spec".to_string()]),
                next: Some(vec!["Run tests".to_string()]),
            },
            &repo,
            None,
        )
        .unwrap();
    let updated_at = updated.updated_at.expect("updated_at must be populated");

    let populated_get = route(&surface, &get(&surface, "/api/session/summary", vec![]), t);
    assert_eq!(populated_get.status, 200);
    assert_eq!(
        parse_json(&populated_get),
        serde_json::json!({
            "goal": "Implement per-surface summary",
            "in_progress": ["Add HTTP endpoints"],
            "done": ["Add tool spec"],
            "next": ["Run tests"],
            "updated_at": updated_at,
        })
    );

    let sess_meta = route(&surface, &get(&surface, "/api/session", vec![]), t);
    assert_eq!(sess_meta.status, 200);
    assert_eq!(parse_json(&sess_meta)["summary_updated_at"], updated_at);

    let unauth_refresh = route(
        &surface,
        &post_json_headers(
            "/api/session/summary/refresh",
            &serde_json::json!({}),
            vec![],
        ),
        t,
    );
    assert_eq!(unauth_refresh.status, 403);

    let bad_refresh = route(
        &surface,
        &post_json_headers(
            "/api/session/summary/refresh",
            &serde_json::json!({}),
            vec![(TOKEN_HEADER, wrong.as_str())],
        ),
        t,
    );
    assert_eq!(bad_refresh.status, 403);

    let bad_method_refresh = route(
        &surface,
        &get(&surface, "/api/session/summary/refresh", vec![]),
        t,
    );
    assert_eq!(bad_method_refresh.status, 405);

    let refresh_ok = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/summary/refresh",
            &serde_json::json!({}),
        ),
        t,
    );
    assert_eq!(refresh_ok.status, 202);
    assert_eq!(
        parse_json(&refresh_ok),
        serde_json::json!({ "queued": true })
    );

    let prompt = started_rx
        .recv_timeout(WAIT)
        .expect("timed out waiting for summary refresh turn to start");
    assert!(
        prompt.contains("update_summary"),
        "expected refresh prompt to instruct calling update_summary, got: {prompt}"
    );

    let refresh_busy = route(
        &surface,
        &post_json(
            &surface,
            "/api/session/summary/refresh",
            &serde_json::json!({}),
        ),
        t,
    );
    assert_eq!(refresh_busy.status, 409);
    assert!(parse_json(&refresh_busy)["error"].is_string());

    release_tx.send(()).unwrap();
    let deadline = Instant::now() + WAIT;
    while surface.session.info().busy && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!surface.session.info().busy);
    assert_eq!(calls.lock().unwrap().len(), 1);
    drop(surface);

    let (reloaded_runner, _) = ScriptedRunner::new(Vec::new());
    let reloaded_session = Session::start_with_log("gemini-4-neon".into(), Some(log_path), |_| {
        Box::new(reloaded_runner)
    })
    .unwrap();
    let reloaded_surface = Surface {
        surface_id: "s00000000000000ab".to_string(),
        surface_name: "summary-repo".to_string(),
        root: repo.clone(),
        repo: "summary-repo".to_string(),
        session: reloaded_session,
        session_id: "sess-summary-2".to_string(),
        started_at: 1_700_000_000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(blyte_cli::requests::RequestsState::new()),
        publisher: Arc::new(blyte_cli::requests::RealPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&repo)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };
    let reloaded_get = route(
        &reloaded_surface,
        &get(&reloaded_surface, "/api/session/summary", vec![]),
        t,
    );
    assert_eq!(reloaded_get.status, 200);
    assert_eq!(
        parse_json(&reloaded_get),
        serde_json::json!({
            "goal": "Implement per-surface summary",
            "in_progress": ["Add HTTP endpoints"],
            "done": ["Add tool spec"],
            "next": ["Run tests"],
            "updated_at": updated_at,
        })
    );
}

#[test]
fn api_git_changes_reports_staged_unstaged_untracked_and_additions_booleans() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("changes-booleans-repo");
    init_repo_with_commit(&repo);
    write_file(&repo.join("both.txt"), "line1\nline2\n");
    write_file(&repo.join("unstaged_only.txt"), "alpha\n");
    assert!(Command::new("git")
        .args(["add", "both.txt", "unstaged_only.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "seed"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    write_file(&repo.join("both.txt"), "line1\nline2\nstaged-line\n");
    assert!(Command::new("git")
        .args(["add", "both.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    write_file(
        &repo.join("both.txt"),
        "line1\nline2\nstaged-line\nunstaged-line\n",
    );

    write_file(&repo.join("staged_only.txt"), "new1\nnew2\n");
    assert!(Command::new("git")
        .args(["add", "staged_only.txt"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    write_file(&repo.join("unstaged_only.txt"), "alpha\nbeta\n");
    write_file(&repo.join("brand_new.txt"), "u1\nu2\nu3\n");

    let (surface, _) = make_surface(repo, Vec::new());
    let resp = route(
        &surface,
        &get(&surface, "/api/git/changes", vec![]),
        1_700_008_000,
    );
    assert_eq!(resp.status, 200);
    let val = parse_json(&resp);
    let files = val["files"].as_array().unwrap();
    let by_path = |p: &str| {
        files
            .iter()
            .find(|f| f["path"].as_str() == Some(p))
            .unwrap_or_else(|| panic!("missing {p} in {files:?}"))
    };

    let both = by_path("both.txt");
    assert_eq!(both["staged"], true);
    assert_eq!(both["unstaged"], true);
    assert_eq!(both["untracked"], false);
    assert_eq!(both["insertions"], 2);
    assert_eq!(both["additions"], 2);
    assert_eq!(both["deletions"], 0);

    let staged_only = by_path("staged_only.txt");
    assert_eq!(staged_only["staged"], true);
    assert_eq!(staged_only["unstaged"], false);
    assert_eq!(staged_only["untracked"], false);
    assert_eq!(staged_only["insertions"], 2);
    assert_eq!(staged_only["additions"], 2);

    let unstaged_only = by_path("unstaged_only.txt");
    assert_eq!(unstaged_only["staged"], false);
    assert_eq!(unstaged_only["unstaged"], true);
    assert_eq!(unstaged_only["untracked"], false);
    assert_eq!(unstaged_only["insertions"], 1);
    assert_eq!(unstaged_only["additions"], 1);

    let untracked = by_path("brand_new.txt");
    assert_eq!(untracked["status"], "?");
    assert_eq!(untracked["staged"], false);
    assert_eq!(untracked["unstaged"], false);
    assert_eq!(untracked["untracked"], true);
    assert_eq!(untracked["insertions"], 3);
    assert_eq!(untracked["additions"], 3);
    assert_eq!(untracked["deletions"], 0);
}

#[test]
fn api_git_write_endpoints_auth_method_validation_and_non_git_rejection() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("git-actions-auth-repo");
    init_repo_with_commit(&repo);
    let (surface, _) = make_surface(repo, Vec::new());
    let wrong = flip_last_hex_char(&surface.token);
    let t = 1_700_008_100u64;

    for (endpoint, body) in [
        ("/api/git/stage", serde_json::json!({ "path": "README.md" })),
        (
            "/api/git/unstage",
            serde_json::json!({ "path": "README.md" }),
        ),
        (
            "/api/git/discard",
            serde_json::json!({ "path": "README.md" }),
        ),
        (
            "/api/git/commit",
            serde_json::json!({ "message": "feat: test" }),
        ),
    ] {
        let missing = route(&surface, &post_json_headers(endpoint, &body, vec![]), t);
        assert_eq!(missing.status, 403, "missing token on {endpoint}");
        assert!(parse_json(&missing)["error"].is_string());

        let bad_tok = route(
            &surface,
            &post_json_headers(endpoint, &body, vec![(TOKEN_HEADER, wrong.as_str())]),
            t,
        );
        assert_eq!(bad_tok.status, 403, "wrong token on {endpoint}");
        assert!(parse_json(&bad_tok)["error"].is_string());

        let get_resp = route(&surface, &get(&surface, endpoint, vec![]), t);
        assert_eq!(get_resp.status, 405, "GET must be 405 on {endpoint}");
    }

    for endpoint in ["/api/git/stage", "/api/git/unstage", "/api/git/discard"] {
        for bad_path in [
            "",
            "/etc/passwd",
            "\\windows\\system32",
            "../outside.txt",
            "sub/../../outside.txt",
            "bad\0name.txt",
            ".git",
            ".git/config",
            "./.git/HEAD",
            "sub/.git/config",
            ".wt",
            ".wt/run.log",
            "./.wt/run.log",
            ".",
            "./",
        ] {
            let resp = route(
                &surface,
                &post_json(&surface, endpoint, &serde_json::json!({ "path": bad_path })),
                t,
            );
            assert_eq!(
                resp.status, 400,
                "expected 400 for {bad_path:?} on {endpoint}, got {}",
                resp.status
            );
            assert!(parse_json(&resp)["error"].is_string());
        }
    }

    for bad_diff_path in [".git", ".git/config", ".wt", ".wt/internal.log", "."] {
        let resp = route(
            &surface,
            &get(&surface, "/api/git/diff", vec![("path", bad_diff_path)]),
            t,
        );
        assert_eq!(
            resp.status, 400,
            "expected 400 for {bad_diff_path:?} on /api/git/diff"
        );
    }

    for endpoint in ["/api/git/stage", "/api/git/unstage"] {
        for bad_body in [
            serde_json::json!({}),
            serde_json::json!({ "all": false }),
            serde_json::json!({ "all": true, "path": "README.md" }),
            serde_json::json!({ "all": "yes" }),
            serde_json::json!({ "path": 42 }),
        ] {
            let resp = route(&surface, &post_json(&surface, endpoint, &bad_body), t);
            assert_eq!(
                resp.status, 400,
                "expected 400 for {bad_body} on {endpoint}"
            );
        }
    }

    let bulk_discard = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/discard",
            &serde_json::json!({ "all": true }),
        ),
        t,
    );
    assert_eq!(bulk_discard.status, 400);
    assert!(parse_json(&bulk_discard)["error"].is_string());

    let plain_dir = d.path().join("plain-non-git-dir");
    std::fs::create_dir_all(&plain_dir).unwrap();
    write_file(&plain_dir.join("note.txt"), "hello\n");
    let (plain_surface, _) = make_surface(plain_dir, Vec::new());

    for (endpoint, body) in [
        ("/api/git/stage", serde_json::json!({ "path": "note.txt" })),
        ("/api/git/stage", serde_json::json!({ "all": true })),
        (
            "/api/git/unstage",
            serde_json::json!({ "path": "note.txt" }),
        ),
        ("/api/git/unstage", serde_json::json!({ "all": true })),
        (
            "/api/git/discard",
            serde_json::json!({ "path": "note.txt" }),
        ),
        (
            "/api/git/commit",
            serde_json::json!({ "message": "feat: should fail" }),
        ),
    ] {
        let resp = route(
            &plain_surface,
            &post_json(&plain_surface, endpoint, &body),
            t,
        );
        assert_eq!(
            resp.status, 400,
            "non-git folder must return 400 for {endpoint} with {body}"
        );
        assert!(parse_json(&resp)["error"].is_string());
    }
}

#[test]
fn api_git_stage_and_unstage_single_all_wt_exclusion_and_unborn_head() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("stage-unstage-repo");
    init_repo_with_commit(&repo);
    write_file(&repo.join("README.md"), "hello\nmodified\n");
    write_file(&repo.join("extra.txt"), "extra content\n");
    write_file(&repo.join(".wt/run.log"), "internal worktree data\n");

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_008_200u64;

    let stage_one = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/stage",
            &serde_json::json!({ "path": "README.md" }),
        ),
        t,
    );
    assert_eq!(stage_one.status, 200);
    let stage_one_val = parse_json(&stage_one);
    assert_eq!(stage_one_val["ok"], true);
    assert_eq!(stage_one_val["is_git"], true);
    let stage_one_files = stage_one_val["files"].as_array().unwrap();
    let readme = stage_one_files
        .iter()
        .find(|f| f["path"] == "README.md")
        .unwrap();
    assert_eq!(readme["staged"], true);
    assert_eq!(readme["unstaged"], false);
    assert_eq!(readme["untracked"], false);
    let extra = stage_one_files
        .iter()
        .find(|f| f["path"] == "extra.txt")
        .unwrap();
    assert_eq!(extra["staged"], false);
    assert_eq!(extra["untracked"], true);

    let unstage_one = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/unstage",
            &serde_json::json!({ "path": "README.md" }),
        ),
        t,
    );
    assert_eq!(unstage_one.status, 200);
    assert_eq!(parse_json(&unstage_one), serde_json::json!({ "ok": true }));

    let after_unstage_one = parse_json(&route(
        &surface,
        &get(&surface, "/api/git/changes", vec![]),
        t,
    ));
    let readme_after = after_unstage_one["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == "README.md")
        .unwrap();
    assert_eq!(readme_after["staged"], false);
    assert_eq!(readme_after["unstaged"], true);

    let stage_all = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/stage",
            &serde_json::json!({ "all": true }),
        ),
        t,
    );
    assert_eq!(stage_all.status, 200);
    let stage_all_val = parse_json(&stage_all);
    assert_eq!(stage_all_val["ok"], true);
    let staged_names = String::from_utf8(
        Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    let staged_set: BTreeSet<&str> = staged_names.lines().collect();
    assert!(staged_set.contains("README.md"), "staged={staged_set:?}");
    assert!(staged_set.contains("extra.txt"), "staged={staged_set:?}");
    assert!(
        !staged_set.iter().any(|p| p.starts_with(".wt")),
        "stage all must never stage .wt/: {staged_set:?}"
    );
    assert!(repo.join(".wt/run.log").exists());

    let unstage_all = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/unstage",
            &serde_json::json!({ "all": true }),
        ),
        t,
    );
    assert_eq!(unstage_all.status, 200);
    assert_eq!(parse_json(&unstage_all), serde_json::json!({ "ok": true }));
    let staged_after_all = String::from_utf8(
        Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(
        staged_after_all.trim().is_empty(),
        "expected nothing staged after unstage all, got: {staged_after_all:?}"
    );

    let unborn = d.path().join("unborn-stage-unstage-repo");
    init_git_repo(&unborn);
    write_file(&unborn.join("a.txt"), "aaa\n");
    write_file(&unborn.join("b.txt"), "bbb\n");
    write_file(&unborn.join(".wt/ignore.txt"), "wt\n");
    let (unborn_surface, _) = make_surface(unborn.clone(), Vec::new());

    let unborn_stage_all = route(
        &unborn_surface,
        &post_json(
            &unborn_surface,
            "/api/git/stage",
            &serde_json::json!({ "all": true }),
        ),
        t,
    );
    assert_eq!(unborn_stage_all.status, 200);
    let unborn_unstage_a = route(
        &unborn_surface,
        &post_json(
            &unborn_surface,
            "/api/git/unstage",
            &serde_json::json!({ "path": "a.txt" }),
        ),
        t,
    );
    assert_eq!(unborn_unstage_a.status, 200);
    assert_eq!(
        parse_json(&unborn_unstage_a),
        serde_json::json!({ "ok": true })
    );
    assert!(unborn.join("a.txt").exists());
    let unborn_staged = String::from_utf8(
        Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&unborn)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert_eq!(unborn_staged.trim(), "b.txt");

    let unborn_unstage_all = route(
        &unborn_surface,
        &post_json(
            &unborn_surface,
            "/api/git/unstage",
            &serde_json::json!({ "all": true }),
        ),
        t,
    );
    assert_eq!(unborn_unstage_all.status, 200);
    let unborn_staged_after = String::from_utf8(
        Command::new("git")
            .args(["diff", "--cached", "--name-only"])
            .current_dir(&unborn)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap();
    assert!(unborn_staged_after.trim().is_empty());
    assert!(unborn.join("b.txt").exists());
}

#[test]
fn api_git_discard_tracked_untracked_dir_and_symlink_escape() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("discard-repo");
    init_repo_with_commit(&repo);
    write_file(&repo.join("README.md"), "hello\nmodified content\n");
    write_file(&repo.join("notes/temp.txt"), "discard me\n");
    write_file(&repo.join("scratch/nested.txt"), "nested\n");

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_008_300u64;

    let discard_tracked = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/discard",
            &serde_json::json!({ "path": "README.md" }),
        ),
        t,
    );
    assert_eq!(discard_tracked.status, 200);
    assert_eq!(
        parse_json(&discard_tracked),
        serde_json::json!({ "ok": true })
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("README.md")).unwrap(),
        "hello\n"
    );

    let discard_untracked = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/discard",
            &serde_json::json!({ "path": "notes/temp.txt" }),
        ),
        t,
    );
    assert_eq!(discard_untracked.status, 200);
    assert_eq!(
        parse_json(&discard_untracked),
        serde_json::json!({ "ok": true })
    );
    assert!(!repo.join("notes/temp.txt").exists());

    let discard_dir = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/discard",
            &serde_json::json!({ "path": "scratch" }),
        ),
        t,
    );
    assert_eq!(discard_dir.status, 200);
    assert!(!repo.join("scratch").exists());

    #[cfg(unix)]
    {
        let outside_file = d.path().join("outside-keep.txt");
        write_file(&outside_file, "do not delete\n");
        std::os::unix::fs::symlink(&outside_file, repo.join("escape_link.txt")).unwrap();
        let escape_file_resp = route(
            &surface,
            &post_json(
                &surface,
                "/api/git/discard",
                &serde_json::json!({ "path": "escape_link.txt" }),
            ),
            t,
        );
        assert_eq!(escape_file_resp.status, 400);
        assert!(outside_file.exists());
        assert!(std::fs::symlink_metadata(repo.join("escape_link.txt")).is_ok());

        let outside_dir = d.path().join("outside-dir");
        write_file(&outside_dir.join("victim.txt"), "protected\n");
        std::os::unix::fs::symlink(&outside_dir, repo.join("escape_dir")).unwrap();
        let escape_parent_resp = route(
            &surface,
            &post_json(
                &surface,
                "/api/git/discard",
                &serde_json::json!({ "path": "escape_dir/victim.txt" }),
            ),
            t,
        );
        assert_eq!(escape_parent_resp.status, 400);
        assert!(outside_dir.join("victim.txt").exists());
    }
}

#[test]
fn api_git_commit_validation_nothing_staged_success_and_secret_redaction() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("commit-repo");
    init_repo_with_commit(&repo);
    write_file(&repo.join("README.md"), "hello\nupdated\n");

    let (surface, _) = make_surface(repo.clone(), Vec::new());
    let t = 1_700_008_400u64;

    for bad_body in [
        serde_json::json!({}),
        serde_json::json!({ "message": "" }),
        serde_json::json!({ "message": "   \n\t  " }),
        serde_json::json!({ "message": 123 }),
        serde_json::json!({ "message": "bad\0msg" }),
    ] {
        let resp = route(
            &surface,
            &post_json(&surface, "/api/git/commit", &bad_body),
            t,
        );
        assert_eq!(resp.status, 400, "expected 400 for {bad_body}");
        assert!(parse_json(&resp)["error"].is_string());
    }

    let nothing_staged = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/commit",
            &serde_json::json!({ "message": "feat: nothing staged yet" }),
        ),
        t,
    );
    assert_eq!(nothing_staged.status, 409);
    assert_eq!(
        parse_json(&nothing_staged)["error"],
        "nothing staged to commit"
    );

    let stage_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/stage",
            &serde_json::json!({ "path": "README.md" }),
        ),
        t,
    );
    assert_eq!(stage_resp.status, 200);

    let commit_resp = route(
        &surface,
        &post_json(
            &surface,
            "/api/git/commit",
            &serde_json::json!({ "message": "feat(surface): update readme\n\nDetailed body." }),
        ),
        t,
    );
    assert_eq!(
        commit_resp.status,
        200,
        "body={}",
        String::from_utf8_lossy(&commit_resp.body)
    );
    let commit_val = parse_json(&commit_resp);
    assert_eq!(commit_val["ok"], true);
    assert_eq!(commit_val["subject"], "feat(surface): update readme");
    let expected_sha = String::from_utf8(
        Command::new("git")
            .args(["rev-parse", "--short", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap()
            .stdout,
    )
    .unwrap()
    .trim()
    .to_string();
    assert_eq!(commit_val["sha"], expected_sha);

    let changes_after = parse_json(&route(
        &surface,
        &get(&surface, "/api/git/changes", vec![]),
        t,
    ));
    assert_eq!(changes_after["files"], serde_json::json!([]));

    #[cfg(unix)]
    {
        let env_secret = "commit-hook-secret-value-9876543210";
        let gh_secret = format!("{}_{}", "ghp", "abcdef1234567890abcdef1234567890abcd");
        write_file(&repo.join(".env"), &format!("HOOK_SECRET={env_secret}\n"));
        let hook_path = repo.join(".git/hooks/pre-commit");
        write_file(
            &hook_path,
            &format!(
                "#!/bin/sh\necho \"hook failed token={gh_secret} env={env_secret} surface={}\" >&2\nexit 1\n",
                surface.token
            ),
        );
        std::fs::set_permissions(&hook_path, std::fs::Permissions::from_mode(0o755)).unwrap();

        write_file(&repo.join("README.md"), "hello\nupdated\nthird line\n");
        let restage = route(
            &surface,
            &post_json(
                &surface,
                "/api/git/stage",
                &serde_json::json!({ "path": "README.md" }),
            ),
            t,
        );
        assert_eq!(restage.status, 200);

        let hook_fail = route(
            &surface,
            &post_json(
                &surface,
                "/api/git/commit",
                &serde_json::json!({ "message": "feat: trigger pre-commit hook" }),
            ),
            t,
        );
        assert_eq!(hook_fail.status, 500);
        let err = parse_json(&hook_fail)["error"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(err.contains("hook failed"), "expected hook stderr: {err}");
        assert!(
            !err.contains(env_secret),
            ".env secret leaked in commit stderr: {err}"
        );
        assert!(
            !err.contains(&gh_secret),
            "GitHub token leaked in commit stderr: {err}"
        );
        assert!(
            !err.contains(&surface.token),
            "surface token leaked in commit stderr: {err}"
        );
    }
}
