use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blyte_cli::mcp::{
    add_user_server, ApprovalPolicy, McpAuthStore, McpManager, OAuthConfigPatch, ServerConfig,
    ServerStatus, StoredServerAuth, DEFERRED_SCHEMA_BYTES_THRESHOLD, MCP_LOAD_TOOLS_NAME,
};
use serde_json::{json, Value};

static XDG_ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvVarGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: &Path) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, value);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match self.prev.take() {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

#[cfg(unix)]
fn write_file_0600(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
}

#[cfg(not(unix))]
fn write_file_0600(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(path, content).unwrap();
}

struct DelayedMockServer {
    url: String,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
    init_inflight: Arc<AtomicUsize>,
    init_max_inflight: Arc<AtomicUsize>,
    call_inflight: Arc<AtomicUsize>,
    call_max_inflight: Arc<AtomicUsize>,
    call_count: Arc<AtomicUsize>,
}

impl DelayedMockServer {
    fn start(
        tools: Vec<Value>,
        init_delay: Duration,
        call_delay: Duration,
        shared_init_inflight: Option<(Arc<AtomicUsize>, Arc<AtomicUsize>)>,
    ) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let stop = Arc::new(AtomicBool::new(false));
        let (init_inflight, init_max_inflight) = shared_init_inflight
            .unwrap_or_else(|| (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0))));
        let call_inflight = Arc::new(AtomicUsize::new(0));
        let call_max_inflight = Arc::new(AtomicUsize::new(0));
        let call_count = Arc::new(AtomicUsize::new(0));

        let stop_bg = Arc::clone(&stop);
        let tools_arc = Arc::new(tools);
        let init_in = Arc::clone(&init_inflight);
        let init_max = Arc::clone(&init_max_inflight);
        let call_in = Arc::clone(&call_inflight);
        let call_max = Arc::clone(&call_max_inflight);
        let call_cnt = Arc::clone(&call_count);

        let handle = thread::spawn(move || {
            let mut workers = Vec::new();
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let tools_c = Arc::clone(&tools_arc);
                        let init_in_c = Arc::clone(&init_in);
                        let init_max_c = Arc::clone(&init_max);
                        let call_in_c = Arc::clone(&call_in);
                        let call_max_c = Arc::clone(&call_max);
                        let call_cnt_c = Arc::clone(&call_cnt);
                        workers.push(thread::spawn(move || {
                            handle_delayed_http_request(
                                stream,
                                &tools_c,
                                init_delay,
                                call_delay,
                                &init_in_c,
                                &init_max_c,
                                &call_in_c,
                                &call_max_c,
                                &call_cnt_c,
                            );
                        }));
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
            for w in workers {
                let _ = w.join();
            }
        });

        Self {
            url: format!("http://{addr}/mcp"),
            stop,
            handle: Some(handle),
            init_inflight,
            init_max_inflight,
            call_inflight,
            call_max_inflight,
            call_count,
        }
    }
}

impl Drop for DelayedMockServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn record_max(max_counter: &AtomicUsize, current: usize) {
    let mut prev = max_counter.load(Ordering::Relaxed);
    while current > prev {
        match max_counter.compare_exchange_weak(prev, current, Ordering::SeqCst, Ordering::Relaxed)
        {
            Ok(_) => break,
            Err(actual) => prev = actual,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_delayed_http_request(
    mut stream: TcpStream,
    tools: &[Value],
    init_delay: Duration,
    call_delay: Duration,
    init_inflight: &AtomicUsize,
    init_max_inflight: &AtomicUsize,
    call_inflight: &AtomicUsize,
    call_max_inflight: &AtomicUsize,
    call_count: &AtomicUsize,
) {
    let _ = stream.set_nonblocking(false);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut content_len = 0usize;
    let mut session_hdr = None;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            if k.eq_ignore_ascii_case("content-length") {
                content_len = v.trim().parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("mcp-session-id") {
                session_hdr = Some(v.trim().to_string());
            }
        }
    }
    let mut body = vec![0u8; content_len];
    if content_len > 0 {
        let _ = reader.read_exact(&mut body);
    }

    let req_json: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(_) => {
            write_http_resp(&mut stream, 202, "", None);
            return;
        }
    };
    let method = req_json.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req_json.get("id").cloned();

    if id.is_none() {
        write_http_resp(&mut stream, 202, "", None);
        return;
    }

    let (resp, out_session) = match method {
        "initialize" => {
            let now = init_inflight.fetch_add(1, Ordering::SeqCst) + 1;
            record_max(init_max_inflight, now);
            if !init_delay.is_zero() {
                thread::sleep(init_delay);
            }
            init_inflight.fetch_sub(1, Ordering::SeqCst);
            (
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": { "tools": {} },
                        "serverInfo": { "name": "mock-perf-mcp", "version": "1.0.0" }
                    }
                }),
                Some("sess-perf-42"),
            )
        }
        "tools/list" => (
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            }),
            None,
        ),
        "tools/call" => {
            let now = call_inflight.fetch_add(1, Ordering::SeqCst) + 1;
            record_max(call_max_inflight, now);
            call_count.fetch_add(1, Ordering::SeqCst);
            if !call_delay.is_zero() {
                thread::sleep(call_delay);
            }
            call_inflight.fetch_sub(1, Ordering::SeqCst);
            let name = req_json
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("");
            let tag = req_json
                .pointer("/params/arguments/tag")
                .and_then(Value::as_str)
                .unwrap_or("");
            let sid = session_hdr.as_deref().unwrap_or("missing");
            (
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": format!("ok:{name}:{tag}:sid={sid}") }],
                        "isError": false
                    }
                }),
                None,
            )
        }
        _ => (
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": format!("unknown method {method}") }
            }),
            None,
        ),
    };

    write_http_resp(&mut stream, 200, &resp.to_string(), out_session);
}

fn write_http_resp(stream: &mut TcpStream, status: u16, body: &str, session_id: Option<&str>) {
    let reason = if status == 202 { "Accepted" } else { "OK" };
    let mut header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    if let Some(sid) = session_id {
        header.push_str(&format!("Mcp-Session-Id: {sid}\r\n"));
    }
    header.push_str("\r\n");
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(body.as_bytes());
    let _ = stream.flush();
}

fn make_tool(name: &str, desc: &str, read_only: bool, schema: Value) -> Value {
    json!({
        "name": name,
        "description": desc,
        "inputSchema": schema,
        "annotations": { "readOnlyHint": read_only }
    })
}

#[test]
fn cached_redactor_invalidates_on_env_file_repo_env_auth_store_and_config_changes() {
    let _lock = XDG_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let td = tempfile::tempdir().unwrap();
    let xdg_dir = td.path().join("xdg");
    let blyte_cfg_dir = xdg_dir.join("blyte");
    let repo_dir = td.path().join("repo");
    std::fs::create_dir_all(&blyte_cfg_dir).unwrap();
    std::fs::create_dir_all(&repo_dir).unwrap();

    let blyte_env_path = blyte_cfg_dir.join("env");
    let _xdg_guard = EnvVarGuard::set("XDG_CONFIG_HOME", &xdg_dir);
    let _env_file_guard = EnvVarGuard::set("BLYTE_ENV_FILE", &blyte_env_path);

    write_file_0600(
        &blyte_env_path,
        "GLOBAL_API_TOKEN=env-file-secret-v1-aaaa\n",
    );

    let repo_env_path = repo_dir.join(".env");
    std::fs::write(&repo_env_path, "PROJECT_SECRET=repo-env-secret-v1-bbbb\n").unwrap();

    let user_cfg_path = blyte_cfg_dir.join("mcp.json");
    let trust_path = blyte_cfg_dir.join("mcp-trust.json");
    let auth_path = blyte_cfg_dir.join("mcp-auth.json");

    let mut headers = BTreeMap::new();
    headers.insert("X-Api-Key".to_string(), "${GLOBAL_API_TOKEN}".to_string());
    let mut cfg = ServerConfig::http("http://127.0.0.1:1/mcp", headers, ApprovalPolicy::Auto);
    cfg.enabled = false;
    add_user_server(&user_cfg_path, "svc", cfg, false).unwrap();

    let manager = McpManager::new(
        user_cfg_path,
        Some(repo_dir.clone()),
        trust_path,
        auth_path.clone(),
    )
    .unwrap();

    let initial = manager.redact_text(
        "a=env-file-secret-v1-aaaa b=repo-env-secret-v1-bbbb",
        &repo_dir,
    );
    assert!(!initial.contains("env-file-secret-v1-aaaa"));
    assert!(!initial.contains("repo-env-secret-v1-bbbb"));

    write_file_0600(
        &blyte_env_path,
        "GLOBAL_API_TOKEN=env-file-secret-v2-cccccccc\n",
    );
    let after_env_file = manager.redact_text("a=env-file-secret-v2-cccccccc", &repo_dir);
    assert!(!after_env_file.contains("env-file-secret-v2-cccccccc"));

    std::fs::write(
        &repo_env_path,
        "PROJECT_SECRET=repo-env-secret-v2-dddddddddd\n",
    )
    .unwrap();
    let after_repo_env = manager.redact_text("b=repo-env-secret-v2-dddddddddd", &repo_dir);
    assert!(!after_repo_env.contains("repo-env-secret-v2-dddddddddd"));

    let mut store = McpAuthStore::default();
    store.upsert(
        "svc",
        StoredServerAuth {
            access_token: Some("oauth-access-token-eeeeeeee".to_string()),
            refresh_token: Some("oauth-refresh-token-ffffffff".to_string()),
            ..Default::default()
        },
    );
    store.save(&auth_path).unwrap();
    let after_auth_store = manager.redact_text(
        "c=oauth-access-token-eeeeeeee d=oauth-refresh-token-ffffffff",
        &repo_dir,
    );
    assert!(!after_auth_store.contains("oauth-access-token-eeeeeeee"));
    assert!(!after_auth_store.contains("oauth-refresh-token-ffffffff"));

    let _ = manager
        .update_server_oauth(
            "svc",
            OAuthConfigPatch {
                client_id: Some("client-id-1".to_string()),
                client_secret: Some("oauth-client-secret-gggggggg".to_string()),
                clear_client_secret: false,
                scopes: None,
                callback_port: None,
            },
        )
        .unwrap();
    let after_config = manager.redact_text("e=oauth-client-secret-gggggggg", &repo_dir);
    assert!(!after_config.contains("oauth-client-secret-gggggggg"));
}

#[test]
fn concurrent_http_tools_call_runs_in_parallel_while_stdio_stays_serialized() {
    let _lock = XDG_ENV_LOCK.lock().unwrap();
    let td = tempfile::tempdir().unwrap();
    let http_server = DelayedMockServer::start(
        vec![make_tool(
            "slow_read",
            "Slow read-only HTTP tool",
            true,
            json!({
                "type": "object",
                "properties": { "tag": { "type": "string" } }
            }),
        )],
        Duration::ZERO,
        Duration::from_millis(250),
        None,
    );

    let stdio_log = td.path().join("stdio_calls.log");
    let stdio_script = td.path().join("mock_stdio_mcp.py");
    let py = r#"
import json, sys, time

log_path = sys.argv[1]
for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-stdio", "version": "1.0.0"}
            }
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [{
                    "name": "slow_stdio",
                    "description": "Slow stdio tool",
                    "inputSchema": {"type": "object", "properties": {"tag": {"type": "string"}}},
                    "annotations": {"readOnlyHint": True}
                }]
            }
        }
    elif method == "tools/call":
        tag = msg.get("params", {}).get("arguments", {}).get("tag", "")
        t0 = time.monotonic()
        time.sleep(0.16)
        t1 = time.monotonic()
        with open(log_path, "a") as f:
            f.write(f"{tag},{t0:.6f},{t1:.6f}\n")
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "content": [{"type": "text", "text": f"stdio:{tag}"}],
                "isError": False
            }
        }
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "error": {"code": -32601, "message": "unknown"}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()
"#;
    std::fs::write(&stdio_script, py).unwrap();

    let cfg_path = td.path().join("mcp.json");
    add_user_server(
        &cfg_path,
        "remote",
        ServerConfig::http(&http_server.url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
        false,
    )
    .unwrap();
    add_user_server(
        &cfg_path,
        "local",
        ServerConfig::stdio(
            "python3",
            vec![
                stdio_script.to_string_lossy().into_owned(),
                stdio_log.to_string_lossy().into_owned(),
            ],
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        ),
        false,
    )
    .unwrap();

    let manager = Arc::new(
        McpManager::new(
            cfg_path,
            None,
            td.path().join("mcp-trust.json"),
            td.path().join("mcp-auth.json"),
        )
        .unwrap(),
    );
    assert_eq!(
        manager.connect_server("remote").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        manager.connect_server("local").unwrap().status,
        ServerStatus::Connected
    );
    assert!(manager.is_exposed_tool_parallel_safe("mcp__remote__slow_read"));
    assert!(manager.is_exposed_tool_parallel_safe("mcp__local__slow_stdio"));

    let root = td.path().to_path_buf();
    let http_started = Instant::now();
    let (http_res_a, http_res_b) = thread::scope(|s| {
        let m1 = Arc::clone(&manager);
        let r1 = root.clone();
        let t1 = s.spawn(move || {
            m1.execute_exposed_tool("mcp__remote__slow_read", &json!({ "tag": "A" }), &r1, None)
                .unwrap()
        });
        let m2 = Arc::clone(&manager);
        let r2 = root.clone();
        let t2 = s.spawn(move || {
            m2.execute_exposed_tool("mcp__remote__slow_read", &json!({ "tag": "B" }), &r2, None)
                .unwrap()
        });
        (t1.join().unwrap(), t2.join().unwrap())
    });
    let http_elapsed = http_started.elapsed();

    assert!(!http_res_a.is_error, "{}", http_res_a.content);
    assert!(!http_res_b.is_error, "{}", http_res_b.content);
    assert!(http_res_a
        .content
        .contains("ok:slow_read:A:sid=sess-perf-42"));
    assert!(http_res_b
        .content
        .contains("ok:slow_read:B:sid=sess-perf-42"));
    assert_eq!(http_server.call_count.load(Ordering::SeqCst), 2);
    assert!(
        http_server.call_max_inflight.load(Ordering::SeqCst) >= 2,
        "expected overlapping HTTP calls, max_inflight was {}",
        http_server.call_max_inflight.load(Ordering::SeqCst)
    );
    assert!(
        http_elapsed < Duration::from_millis(480),
        "expected concurrent HTTP calls to finish faster than serial sum, took {http_elapsed:?}"
    );
    assert_eq!(http_server.call_inflight.load(Ordering::SeqCst), 0);

    let stdio_started = Instant::now();
    let (stdio_res_a, stdio_res_b) = thread::scope(|s| {
        let m1 = Arc::clone(&manager);
        let r1 = root.clone();
        let t1 = s.spawn(move || {
            m1.execute_exposed_tool("mcp__local__slow_stdio", &json!({ "tag": "S1" }), &r1, None)
                .unwrap()
        });
        let m2 = Arc::clone(&manager);
        let r2 = root.clone();
        let t2 = s.spawn(move || {
            m2.execute_exposed_tool("mcp__local__slow_stdio", &json!({ "tag": "S2" }), &r2, None)
                .unwrap()
        });
        (t1.join().unwrap(), t2.join().unwrap())
    });
    let stdio_elapsed = stdio_started.elapsed();

    assert!(!stdio_res_a.is_error, "{}", stdio_res_a.content);
    assert!(!stdio_res_b.is_error, "{}", stdio_res_b.content);
    assert!(stdio_res_a.content.contains("stdio:S1"));
    assert!(stdio_res_b.content.contains("stdio:S2"));
    assert!(
        stdio_elapsed >= Duration::from_millis(300),
        "expected serialized stdio calls to take at least ~320ms, took {stdio_elapsed:?}"
    );

    let log_text = std::fs::read_to_string(&stdio_log).unwrap();
    let mut intervals: Vec<(f64, f64)> = log_text
        .lines()
        .map(|line| {
            let parts: Vec<&str> = line.split(',').collect();
            (
                parts[1].parse::<f64>().unwrap(),
                parts[2].parse::<f64>().unwrap(),
            )
        })
        .collect();
    assert_eq!(intervals.len(), 2);
    intervals.sort_by(|a, b| a.0.total_cmp(&b.0));
    assert!(
        intervals[1].0 >= intervals[0].1 - 0.005,
        "expected non-overlapping stdio intervals, got {intervals:?}"
    );
}

#[test]
fn parallel_connect_all_and_reload_config_scale_as_max_not_sum() {
    let _lock = XDG_ENV_LOCK.lock().unwrap();
    let td = tempfile::tempdir().unwrap();
    let shared_inflight = Arc::new(AtomicUsize::new(0));
    let shared_max = Arc::new(AtomicUsize::new(0));

    let s1 = DelayedMockServer::start(
        vec![make_tool("t1", "Tool 1", true, json!({ "type": "object" }))],
        Duration::from_millis(220),
        Duration::ZERO,
        Some((Arc::clone(&shared_inflight), Arc::clone(&shared_max))),
    );
    let s2 = DelayedMockServer::start(
        vec![make_tool("t2", "Tool 2", true, json!({ "type": "object" }))],
        Duration::from_millis(220),
        Duration::ZERO,
        Some((Arc::clone(&shared_inflight), Arc::clone(&shared_max))),
    );
    let s3 = DelayedMockServer::start(
        vec![make_tool("t3", "Tool 3", true, json!({ "type": "object" }))],
        Duration::from_millis(220),
        Duration::ZERO,
        Some((Arc::clone(&shared_inflight), Arc::clone(&shared_max))),
    );

    let cfg_path = td.path().join("mcp.json");
    for (name, url) in [("s1", &s1.url), ("s2", &s2.url), ("s3", &s3.url)] {
        add_user_server(
            &cfg_path,
            name,
            ServerConfig::http(url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    }

    let manager = McpManager::new(
        cfg_path.clone(),
        None,
        td.path().join("mcp-trust.json"),
        td.path().join("mcp-auth.json"),
    )
    .unwrap();

    let t0 = Instant::now();
    manager.connect_all();
    let connect_elapsed = t0.elapsed();

    let snaps = manager.list_servers();
    assert_eq!(snaps.len(), 3);
    assert!(snaps.iter().all(|s| s.status == ServerStatus::Connected));
    assert!(
        shared_max.load(Ordering::SeqCst) >= 2,
        "expected parallel connect_all handshakes, max_inflight={}",
        shared_max.load(Ordering::SeqCst)
    );
    assert!(
        connect_elapsed < Duration::from_millis(600),
        "expected parallel connect_all (~220ms) well under serial sum (660ms), took {connect_elapsed:?}"
    );
    assert_eq!(s1.init_inflight.load(Ordering::SeqCst), 0);

    for (name, url) in [("s1", &s1.url), ("s2", &s2.url), ("s3", &s3.url)] {
        let mut headers = BTreeMap::new();
        headers.insert("X-Reload".to_string(), "1".to_string());
        add_user_server(
            &cfg_path,
            name,
            ServerConfig::http(url, headers, ApprovalPolicy::ReadOnly),
            true,
        )
        .unwrap();
    }
    shared_max.store(0, Ordering::SeqCst);

    let t1 = Instant::now();
    let reloaded = manager.reload_config().unwrap();
    let reload_elapsed = t1.elapsed();

    assert_eq!(reloaded.len(), 3);
    assert!(reloaded.iter().all(|s| s.status == ServerStatus::Connected));
    assert!(
        shared_max.load(Ordering::SeqCst) >= 2,
        "expected parallel reload_config handshakes, max_inflight={}",
        shared_max.load(Ordering::SeqCst)
    );
    assert!(
        reload_elapsed < Duration::from_millis(600),
        "expected parallel reload_config (~220ms) well under serial sum (660ms), took {reload_elapsed:?}"
    );
    assert_eq!(
        s2.init_max_inflight.load(Ordering::SeqCst),
        shared_max.load(Ordering::SeqCst)
    );
    assert_eq!(s3.init_inflight.load(Ordering::SeqCst), 0);
}

#[test]
fn slow_stdio_drop_on_reconnect_does_not_block_manager_state_lock() {
    let _lock = XDG_ENV_LOCK.lock().unwrap();
    let td = tempfile::tempdir().unwrap();
    let script_path = td.path().join("slow_exit_stdio.py");
    let py = r#"
import json, sys, time

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    msg = json.loads(line)
    req_id = msg.get("id")
    method = msg.get("method", "")
    if req_id is None:
        continue
    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "slow-exit", "version": "1.0.0"}
            }
        }
    elif method == "tools/list":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "tools": [{
                    "name": "ping",
                    "description": "Ping",
                    "inputSchema": {"type": "object", "properties": {}},
                    "annotations": {"readOnlyHint": True}
                }]
            }
        }
    else:
        resp = {"jsonrpc": "2.0", "id": req_id, "result": {}}
    sys.stdout.write(json.dumps(resp) + "\n")
    sys.stdout.flush()

time.sleep(1.0)
"#;
    std::fs::write(&script_path, py).unwrap();

    let cfg_path = td.path().join("mcp.json");
    add_user_server(
        &cfg_path,
        "slow_stdio",
        ServerConfig::stdio(
            "python3",
            vec![script_path.to_string_lossy().into_owned()],
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        ),
        false,
    )
    .unwrap();

    let manager = Arc::new(
        McpManager::new(
            cfg_path,
            None,
            td.path().join("mcp-trust.json"),
            td.path().join("mcp-auth.json"),
        )
        .unwrap(),
    );
    assert_eq!(
        manager.connect_server("slow_stdio").unwrap().status,
        ServerStatus::Connected
    );

    let done = Arc::new(AtomicBool::new(false));
    let done_probe = Arc::clone(&done);
    let mgr_probe = Arc::clone(&manager);

    let probe_handle = thread::spawn(move || {
        let mut max_wait = Duration::ZERO;
        let mut polls = 0usize;
        while !done_probe.load(Ordering::Relaxed) {
            let start = Instant::now();
            let snaps = mgr_probe.list_servers();
            let specs = mgr_probe.tool_specs();
            let elapsed = start.elapsed();
            if elapsed > max_wait {
                max_wait = elapsed;
            }
            assert_eq!(snaps.len(), 1);
            assert!(!specs.is_empty());
            polls += 1;
            thread::sleep(Duration::from_millis(10));
        }
        (polls, max_wait)
    });

    let reconnect_start = Instant::now();
    let snap = manager.connect_server("slow_stdio").unwrap();
    let reconnect_elapsed = reconnect_start.elapsed();
    done.store(true, Ordering::Relaxed);

    let (polls, max_wait) = probe_handle.join().unwrap();
    assert_eq!(snap.status, ServerStatus::Connected);
    assert!(
        reconnect_elapsed >= Duration::from_millis(400),
        "expected slow stdio child teardown to take ~500ms, took {reconnect_elapsed:?}"
    );
    assert!(
        polls >= 5,
        "expected multiple concurrent reads, got {polls}"
    );
    assert!(
        max_wait < Duration::from_millis(150),
        "expected manager.list_servers()/tool_specs() not to stall on StdioTransport drop, max_wait={max_wait:?}"
    );
}

#[test]
fn precomputed_tool_stats_and_specs_accuracy_across_connect_load_disconnect() {
    let _lock = XDG_ENV_LOCK.lock().unwrap();
    let td = tempfile::tempdir().unwrap();

    let small_srv = DelayedMockServer::start(
        vec![
            make_tool(
                "small_a",
                "Small tool A",
                true,
                json!({ "type": "object", "properties": { "a": { "type": "string" } } }),
            ),
            make_tool(
                "small_b",
                "Small tool B",
                false,
                json!({ "type": "object", "properties": { "b": { "type": "string" } } }),
            ),
        ],
        Duration::ZERO,
        Duration::ZERO,
        None,
    );

    let big_pad = "z".repeat(DEFERRED_SCHEMA_BYTES_THRESHOLD + 256);
    let large_srv = DelayedMockServer::start(
        vec![make_tool(
            "heavy",
            "Heavy schema tool",
            true,
            json!({
                "type": "object",
                "properties": { "data": { "type": "string", "description": big_pad } }
            }),
        )],
        Duration::ZERO,
        Duration::ZERO,
        None,
    );

    let cfg_path = td.path().join("mcp.json");
    add_user_server(
        &cfg_path,
        "small",
        ServerConfig::http(&small_srv.url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
        false,
    )
    .unwrap();
    add_user_server(
        &cfg_path,
        "large",
        ServerConfig::http(&large_srv.url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
        false,
    )
    .unwrap();

    let manager = McpManager::new(
        cfg_path,
        None,
        td.path().join("mcp-trust.json"),
        td.path().join("mcp-auth.json"),
    )
    .unwrap();

    manager.connect_server("small").unwrap();
    assert!(!manager.is_deferred_mode());
    let direct_names: Vec<String> = manager.tool_specs().into_iter().map(|s| s.name).collect();
    assert_eq!(
        direct_names,
        vec!["mcp__small__small_a", "mcp__small__small_b"]
    );
    assert!(manager.is_exposed_tool_parallel_safe("mcp__small__small_a"));
    assert!(!manager.is_exposed_tool_parallel_safe("mcp__small__small_b"));

    manager.connect_server("large").unwrap();
    assert!(manager.is_deferred_mode());
    let deferred_names: Vec<String> = manager.tool_specs().into_iter().map(|s| s.name).collect();
    assert_eq!(deferred_names, vec![MCP_LOAD_TOOLS_NAME]);

    let loaded = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "names": ["mcp__small__small_a"] }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!loaded.is_error, "{}", loaded.content);
    let loaded_names: Vec<String> = manager.tool_specs().into_iter().map(|s| s.name).collect();
    assert_eq!(
        loaded_names,
        vec![MCP_LOAD_TOOLS_NAME, "mcp__small__small_a"]
    );

    manager.disconnect_server("large").unwrap();
    assert!(!manager.is_deferred_mode());
    let after_disconnect: Vec<String> = manager.tool_specs().into_iter().map(|s| s.name).collect();
    assert_eq!(
        after_disconnect,
        vec!["mcp__small__small_a", "mcp__small__small_b"]
    );
}
