use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blyte_cli::http::{Request, Response};
use blyte_cli::mcp::McpManager;
use blyte_cli::serve::{generate_token, route, OpenCodes, Surface, TOKEN_HEADER};
use blyte_cli::session::{EntryBody, PromptRunner, Session};
use serde_json::{json, Value};

struct NoopRunner;

impl PromptRunner for NoopRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        Ok(())
    }
}

fn make_surface_with_mcp(root: PathBuf, mcp: Arc<McpManager>) -> Surface {
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();
    let session = Session::start(Box::new(NoopRunner), "gemini-4-neon".to_string());
    Surface {
        surface_id: "s00000000000000aa".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-mcp-api-1".to_string(),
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

fn make_isolated_mcp(tmp: &tempfile::TempDir) -> (PathBuf, Arc<McpManager>) {
    let root = tmp.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let user_cfg = tmp.path().join("config").join("mcp.json");
    let trust = tmp.path().join("config").join("mcp-trust.json");
    let auth = tmp.path().join("config").join("mcp-auth.json");
    let manager = McpManager::new(user_cfg, Some(root.clone()), trust, auth).unwrap();
    (root, Arc::new(manager))
}

fn dispatch(surface: &Surface, request: &Request) -> Response {
    route(surface, request, 1_700_000_010)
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

fn parse_json(resp: &Response) -> Value {
    serde_json::from_slice(&resp.body).unwrap_or_else(|e| {
        panic!(
            "invalid JSON (status {}): {e}: {}",
            resp.status,
            String::from_utf8_lossy(&resp.body)
        )
    })
}

struct MockMcpState {
    base_url: String,
    require_oauth: bool,
    extra_tool: bool,
    valid_tokens: Vec<String>,
    pending_codes: HashMap<String, String>,
    token_seq: usize,
    leaked_error: Option<String>,
    seen_custom_header: Option<String>,
}

struct MockMcpHttpServer {
    mcp_url: String,
    state: Arc<Mutex<MockMcpState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockMcpHttpServer {
    fn start(require_oauth: bool) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let mcp_url = format!("{base_url}/mcp");
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(Mutex::new(MockMcpState {
            base_url: base_url.clone(),
            require_oauth,
            extra_tool: false,
            valid_tokens: Vec::new(),
            pending_codes: HashMap::new(),
            token_seq: 0,
            leaked_error: None,
            seen_custom_header: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let st = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        handle_mock_conn(&mut stream, &st);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            mcp_url,
            state,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockMcpHttpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn write_http(
    stream: &mut std::net::TcpStream,
    status: u16,
    reason: &str,
    headers: &[(&str, String)],
    body: &str,
) {
    let mut raw = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (k, v) in headers {
        raw.push_str(&format!("{k}: {v}\r\n"));
    }
    raw.push_str("\r\n");
    raw.push_str(body);
    let _ = stream.write_all(raw.as_bytes());
    let _ = stream.flush();
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hi = (bytes[i + 1] as char).to_digit(16);
            let lo = (bytes[i + 2] as char).to_digit(16);
            if let (Some(h), Some(l)) = (hi, lo) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_query(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
}

fn handle_mock_conn(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockMcpState>>) {
    let Ok(cloned) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(cloned);
    let mut req_line = String::new();
    if reader.read_line(&mut req_line).unwrap_or(0) == 0 {
        return;
    }
    let parts: Vec<&str> = req_line.split_whitespace().collect();
    if parts.len() < 2 {
        return;
    }
    let method = parts[0];
    let target = parts[1];
    let (path, query) = target.split_once('?').unwrap_or((target, ""));

    let mut headers = HashMap::new();
    let mut content_length = 0usize;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            break;
        }
        if let Some((k, v)) = trimmed.split_once(':') {
            let key = k.trim().to_ascii_lowercase();
            let val = v.trim().to_string();
            if key == "content-length" {
                content_length = val.parse().unwrap_or(0);
            }
            headers.insert(key, val);
        }
    }

    let mut body_bytes = vec![0u8; content_length];
    if content_length > 0 && reader.read_exact(&mut body_bytes).is_err() {
        return;
    }
    let body = String::from_utf8_lossy(&body_bytes).into_owned();

    let mut st = state.lock().unwrap();
    let base = st.base_url.clone();

    if method == "GET" && path == "/.well-known/oauth-protected-resource" {
        let payload = json!({
            "resource": format!("{base}/mcp"),
            "authorization_servers": [base],
            "scopes_supported": ["mcp:read"]
        })
        .to_string();
        write_http(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "GET" && path == "/.well-known/oauth-authorization-server" {
        let payload = json!({
            "issuer": base,
            "authorization_endpoint": format!("{base}/authorize"),
            "token_endpoint": format!("{base}/token"),
            "registration_endpoint": format!("{base}/register"),
            "code_challenge_methods_supported": ["S256"]
        })
        .to_string();
        write_http(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "POST" && path == "/register" {
        let payload = json!({
            "client_id": "mock-client-1",
            "client_secret": "mock-secret-1"
        })
        .to_string();
        write_http(
            stream,
            201,
            "Created",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "GET" && path == "/authorize" {
        let params = parse_query(query);
        let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
        let state_param = params.get("state").cloned().unwrap_or_default();
        let code = "mock-auth-code-1".to_string();
        st.pending_codes.insert(code.clone(), redirect_uri.clone());
        let sep = if redirect_uri.contains('?') { '&' } else { '?' };
        let location = format!("{redirect_uri}{sep}code={code}&state={state_param}");
        write_http(stream, 302, "Found", &[("Location", location)], "");
        return;
    }

    if method == "POST" && path == "/token" {
        let params = parse_query(&body);
        let code = params.get("code").cloned().unwrap_or_default();
        if st.pending_codes.remove(&code).is_none() {
            write_http(stream, 400, "Bad Request", &[], "invalid code");
            return;
        }
        st.token_seq += 1;
        let access = format!("oauth-access-secret-{}", st.token_seq);
        let refresh = format!("oauth-refresh-secret-{}", st.token_seq);
        st.valid_tokens.push(access.clone());
        let payload = json!({
            "access_token": access,
            "refresh_token": refresh,
            "token_type": "Bearer",
            "expires_in": 3600
        })
        .to_string();
        write_http(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if path == "/mcp" && method == "POST" {
        if let Some(val) = headers.get("x-api-key") {
            st.seen_custom_header = Some(val.clone());
        }
        if let Some(err_msg) = st.leaked_error.clone() {
            write_http(stream, 500, "Internal Server Error", &[], &err_msg);
            return;
        }
        if st.require_oauth {
            let auth = headers.get("authorization").cloned().unwrap_or_default();
            let authed = auth
                .strip_prefix("Bearer ")
                .map(|tok| st.valid_tokens.iter().any(|v| v == tok))
                .unwrap_or(false);
            if !authed {
                let www = format!(
                    "Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\""
                );
                write_http(
                    stream,
                    401,
                    "Unauthorized",
                    &[("WWW-Authenticate", www)],
                    "unauthorized",
                );
                return;
            }
        }

        let rpc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let rpc_method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
        let id = rpc.get("id").cloned().unwrap_or(Value::Null);

        if rpc_method == "initialize" {
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mock-mcp", "version": "1.0" }
                }
            })
            .to_string();
            write_http(
                stream,
                200,
                "OK",
                &[
                    ("Content-Type", "application/json".to_string()),
                    ("Mcp-Session-Id", "sess-1".to_string()),
                ],
                &payload,
            );
            return;
        }

        if rpc_method == "notifications/initialized" {
            write_http(stream, 202, "Accepted", &[], "");
            return;
        }

        if rpc_method == "tools/list" {
            let mut tools = vec![
                json!({
                    "name": "search_docs",
                    "description": "Search workspace documentation",
                    "inputSchema": { "type": "object", "properties": {} },
                    "annotations": { "readOnlyHint": true }
                }),
                json!({
                    "name": "create_page",
                    "description": "Create a new document page",
                    "inputSchema": { "type": "object", "properties": {} },
                    "annotations": { "readOnlyHint": false }
                }),
            ];
            if st.extra_tool {
                tools.push(json!({
                    "name": "list_channels",
                    "description": "List available channels",
                    "inputSchema": { "type": "object", "properties": {} },
                    "annotations": { "readOnlyHint": true }
                }));
            }
            let payload = json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            })
            .to_string();
            write_http(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &payload,
            );
            return;
        }
    }

    write_http(stream, 404, "Not Found", &[], "not found");
}

#[test]
fn mcp_api_rejects_missing_or_invalid_surface_token_with_403() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let surface = make_surface_with_mcp(root, mcp);

    let cases = [
        ("GET", "/api/mcp/servers", None),
        (
            "POST",
            "/api/mcp/servers",
            Some(json!({ "name": "demo", "url": "http://127.0.0.1:9/mcp" })),
        ),
        ("DELETE", "/api/mcp/servers/demo", None),
        ("POST", "/api/mcp/servers/demo/remove", Some(json!({}))),
        (
            "POST",
            "/api/mcp/servers/demo/toggle",
            Some(json!({ "enabled": false })),
        ),
        (
            "POST",
            "/api/mcp/servers/demo/approval",
            Some(json!({ "approval": "auto" })),
        ),
        ("POST", "/api/mcp/servers/demo/trust", Some(json!({}))),
        ("POST", "/api/mcp/servers/demo/reconnect", Some(json!({}))),
        ("POST", "/api/mcp/servers/demo/auth", Some(json!({}))),
        ("POST", "/api/mcp/servers/demo/logout", Some(json!({}))),
    ];

    for (method, path, body) in cases {
        let missing = dispatch(&surface, &req(method, path, None, body.clone()));
        assert_eq!(
            missing.status, 403,
            "{method} {path} without token must return 403"
        );
        let bad = dispatch(&surface, &req(method, path, Some("wrong-token"), body));
        assert_eq!(
            bad.status, 403,
            "{method} {path} with invalid token must return 403"
        );
    }
}

#[test]
fn mcp_api_lifecycle_add_list_toggle_approval_reconnect_remove_and_redaction() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let surface = make_surface_with_mcp(root, mcp);
    let mock = MockMcpHttpServer::start(false);

    let initial = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(initial.status, 200);
    assert_eq!(parse_json(&initial)["servers"], json!([]));

    let secret_header = "super-secret-api-key-98765";
    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "docs",
                "url": mock.mcp_url,
                "headers": { "X-Api-Key": secret_header },
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);
    let add_body_text = String::from_utf8_lossy(&add_resp.body);
    assert!(!add_body_text.contains(secret_header));
    let add_json = parse_json(&add_resp);
    let server = &add_json["server"];
    assert_eq!(server["name"], "docs");
    assert_eq!(server["transport"], "http");
    assert_eq!(server["target"], mock.mcp_url);
    assert_eq!(server["source"], "user");
    assert_eq!(server["trusted"], true);
    assert_eq!(server["enabled"], true);
    assert_eq!(server["approval"], "read_only");
    assert_eq!(server["status"], "connected");
    assert_eq!(server["has_oauth_tokens"], false);
    assert_eq!(server["tools"].as_array().unwrap().len(), 2);
    assert_eq!(server["tools"][0]["name"], "search_docs");
    assert_eq!(server["tools"][0]["read_only"], true);
    assert_eq!(server["tools"][1]["name"], "create_page");
    assert_eq!(server["tools"][1]["read_only"], false);
    assert_eq!(
        mock.state.lock().unwrap().seen_custom_header.as_deref(),
        Some(secret_header)
    );

    let list_resp = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(list_resp.status, 200);
    assert!(!String::from_utf8_lossy(&list_resp.body).contains(secret_header));
    let list_json = parse_json(&list_resp);
    assert_eq!(list_json["servers"].as_array().unwrap().len(), 1);
    assert_eq!(list_json["servers"][0]["name"], "docs");

    let disable_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/toggle",
            Some(&surface.token),
            Some(json!({ "enabled": false })),
        ),
    );
    assert_eq!(disable_resp.status, 200);
    let disabled = parse_json(&disable_resp);
    assert_eq!(disabled["server"]["enabled"], false);
    assert_eq!(disabled["server"]["status"], "disabled");
    assert_eq!(disabled["server"]["tools"], json!([]));

    let enable_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/toggle",
            Some(&surface.token),
            Some(json!({ "enabled": true })),
        ),
    );
    assert_eq!(enable_resp.status, 200);
    let enabled = parse_json(&enable_resp);
    assert_eq!(enabled["server"]["enabled"], true);
    assert_eq!(enabled["server"]["status"], "connected");
    assert_eq!(enabled["server"]["tools"].as_array().unwrap().len(), 2);

    let approval_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/approval",
            Some(&surface.token),
            Some(json!({ "approval": "ask" })),
        ),
    );
    assert_eq!(approval_resp.status, 200);
    assert_eq!(parse_json(&approval_resp)["server"]["approval"], "ask");

    let bad_approval = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/approval",
            Some(&surface.token),
            Some(json!({ "approval": "invalid_mode" })),
        ),
    );
    assert_eq!(bad_approval.status, 400);

    mock.state.lock().unwrap().extra_tool = true;
    let reconnect_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/reconnect",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(reconnect_resp.status, 200);
    let reconnected = parse_json(&reconnect_resp);
    assert_eq!(reconnected["server"]["status"], "connected");
    assert_eq!(reconnected["server"]["tools"].as_array().unwrap().len(), 3);

    mock.state.lock().unwrap().leaked_error = Some(format!("backend failed with {secret_header}"));
    let err_reconnect = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/docs/reconnect",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(err_reconnect.status, 200);
    let err_text = String::from_utf8_lossy(&err_reconnect.body);
    assert!(
        !err_text.contains(secret_header),
        "secret leaked in last_error: {err_text}"
    );
    assert_eq!(parse_json(&err_reconnect)["server"]["status"], "error");

    let delete_resp = dispatch(
        &surface,
        &req(
            "DELETE",
            "/api/mcp/servers/docs",
            Some(&surface.token),
            None,
        ),
    );
    assert_eq!(delete_resp.status, 200);
    assert_eq!(parse_json(&delete_resp)["removed"], "docs");

    let after_delete = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(after_delete.status, 200);
    assert_eq!(parse_json(&after_delete)["servers"], json!([]));
}

#[test]
fn mcp_api_trusts_project_mcp_json_server_and_connects() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let mock = MockMcpHttpServer::start(false);

    let project_cfg = json!({
        "mcpServers": {
            "repo_docs": {
                "url": mock.mcp_url
            }
        }
    });
    std::fs::write(
        root.join(".mcp.json"),
        serde_json::to_string_pretty(&project_cfg).unwrap(),
    )
    .unwrap();
    mcp.reload_config().unwrap();

    let surface = make_surface_with_mcp(root, mcp);

    let list_before = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(list_before.status, 200);
    let before_json = parse_json(&list_before);
    assert_eq!(before_json["servers"].as_array().unwrap().len(), 1);
    let srv = &before_json["servers"][0];
    assert_eq!(srv["name"], "repo_docs");
    assert_eq!(srv["source"], "project");
    assert_eq!(srv["trusted"], false);
    assert_eq!(srv["status"], "untrusted_project");
    assert_eq!(srv["tools"], json!([]));

    let remove_project = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/repo_docs/remove",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(remove_project.status, 400);

    let trust_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/repo_docs/trust",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(trust_resp.status, 200);
    let trusted = parse_json(&trust_resp);
    assert_eq!(trusted["server"]["trusted"], true);
    assert_eq!(trusted["server"]["status"], "connected");
    assert_eq!(trusted["server"]["tools"].as_array().unwrap().len(), 2);
}

#[test]
fn mcp_api_oauth_auth_returns_authorize_url_completes_in_background_and_logs_out() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let surface = make_surface_with_mcp(root, mcp);
    let mock = MockMcpHttpServer::start(true);

    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "notion",
                "url": mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);
    let added = parse_json(&add_resp);
    assert_eq!(added["server"]["status"], "needs_auth");
    assert_eq!(added["server"]["has_oauth_tokens"], false);

    let auth_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/notion/auth",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(auth_resp.status, 200);
    let auth_json = parse_json(&auth_resp);
    let authorize_url = auth_json["authorize_url"]
        .as_str()
        .expect("authorize_url must be a string");
    assert!(authorize_url.contains("/authorize?"));
    assert!(authorize_url.contains("code_challenge_method=S256"));
    assert!(authorize_url.contains("state="));
    assert_eq!(auth_json["server"]["status"], "auth_in_progress");

    let agent = ureq::AgentBuilder::new().redirects(5).build();
    let browser_resp = agent.get(authorize_url).call().unwrap();
    assert_eq!(browser_resp.status(), 200);

    let deadline = Instant::now() + Duration::from_secs(10);
    let mut connected_json = Value::Null;
    while Instant::now() < deadline {
        let poll = dispatch(
            &surface,
            &req("GET", "/api/mcp/servers", Some(&surface.token), None),
        );
        assert_eq!(poll.status, 200);
        let raw_text = String::from_utf8_lossy(&poll.body).into_owned();
        assert!(!raw_text.contains("oauth-access-secret-"));
        assert!(!raw_text.contains("oauth-refresh-secret-"));
        let parsed = parse_json(&poll);
        if parsed["servers"][0]["status"] == "connected" {
            connected_json = parsed;
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }

    assert_eq!(
        connected_json["servers"][0]["status"], "connected",
        "server should auto-connect after browser OAuth callback"
    );
    assert_eq!(connected_json["servers"][0]["has_oauth_tokens"], true);
    assert_eq!(
        connected_json["servers"][0]["tools"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let logout_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/notion/logout",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(logout_resp.status, 200);
    let logged_out = parse_json(&logout_resp);
    assert_eq!(logged_out["server"]["has_oauth_tokens"], false);
    assert_eq!(logged_out["server"]["status"], "needs_auth");
}

#[test]
fn mcp_api_stdio_add_never_leaks_env_and_delete_works_over_http_server() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let surface = Arc::new(make_surface_with_mcp(root, mcp));

    let secret_env = "stdio-secret-token-xyz-42";
    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "local_echo",
                "command": "nonexistent-mcp-binary-for-test",
                "args": ["--mode", "test"],
                "env": { "SECRET_TOKEN": secret_env },
                "approval": "ask"
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);
    let raw_add = String::from_utf8_lossy(&add_resp.body);
    assert!(!raw_add.contains(secret_env));
    let added = parse_json(&add_resp);
    assert_eq!(added["server"]["name"], "local_echo");
    assert_eq!(added["server"]["transport"], "stdio");
    assert_eq!(
        added["server"]["target"],
        "nonexistent-mcp-binary-for-test --mode test"
    );
    assert_eq!(added["server"]["approval"], "ask");

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let surface_clone = Arc::clone(&surface);
    let handle = thread::spawn(move || {
        let _ = blyte_cli::http::serve_until(
            listener,
            move || stop_bg.load(Ordering::SeqCst),
            move |request| route(&surface_clone, request, 1_700_000_010),
        );
    });

    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    let raw_delete = format!(
        "DELETE /api/mcp/servers/local_echo HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
        surface.token
    );
    stream.write_all(raw_delete.as_bytes()).unwrap();
    let mut raw_resp = String::new();
    stream.read_to_string(&mut raw_resp).unwrap();
    assert!(
        raw_resp.starts_with("HTTP/1.1 200 OK"),
        "expected 200 OK on DELETE, got: {raw_resp}"
    );
    assert!(raw_resp.contains("\"removed\":\"local_echo\""));

    let foreign_delete = format!(
        "DELETE /api/mcp/servers/local_echo HTTP/1.1\r\nHost: {addr}\r\nOrigin: https://evil.example\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
        surface.token
    );
    let mut stream2 = std::net::TcpStream::connect(addr).unwrap();
    stream2.write_all(foreign_delete.as_bytes()).unwrap();
    let mut raw_resp2 = String::new();
    stream2.read_to_string(&mut raw_resp2).unwrap();
    assert!(
        raw_resp2.starts_with("HTTP/1.1 403 Forbidden"),
        "expected 403 on foreign-origin DELETE, got: {raw_resp2}"
    );

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();
}

#[test]
fn mcp_api_corrupt_auth_store_returns_error() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let mock = MockMcpHttpServer::start(false);
    let auth_mock = MockMcpHttpServer::start(true);

    let project_cfg = serde_json::json!({
        "mcpServers": {
            "proj_srv": {
                "url": mock.mcp_url,
                "approval": "read_only"
            }
        }
    });
    std::fs::write(
        root.join(".mcp.json"),
        serde_json::to_string_pretty(&project_cfg).unwrap(),
    )
    .unwrap();
    mcp.reload_config().unwrap();
    let surface = make_surface_with_mcp(root, mcp);

    let auth_store_path = surface.mcp.auth_store_path().to_path_buf();
    std::fs::create_dir_all(auth_store_path.parent().unwrap()).unwrap();
    std::fs::write(&auth_store_path, "{corrupt json").unwrap();

    let list_resp = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(list_resp.status, 500);
    let list_err = parse_json(&list_resp)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        list_err.contains("MCP auth store") && list_err.contains("mcp-auth.json"),
        "expected auth store error on GET, got: {list_err}"
    );

    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "demo",
                "url": mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add_resp.status, 500);
    let add_err = parse_json(&add_resp)["error"].as_str().unwrap().to_string();
    assert!(
        add_err.contains("MCP auth store") && add_err.contains("mcp-auth.json"),
        "expected auth store error on add, got: {add_err}"
    );

    let toggle_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/demo/toggle",
            Some(&surface.token),
            Some(json!({ "enabled": false })),
        ),
    );
    assert_eq!(toggle_resp.status, 500);
    assert!(parse_json(&toggle_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    let approval_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/demo/approval",
            Some(&surface.token),
            Some(json!({ "approval": "ask" })),
        ),
    );
    assert_eq!(approval_resp.status, 500);
    assert!(parse_json(&approval_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    let reconnect_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/demo/reconnect",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(reconnect_resp.status, 500);
    assert!(parse_json(&reconnect_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    let trust_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/proj_srv/trust",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert_eq!(trust_resp.status, 500);
    assert!(parse_json(&trust_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    let _ = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "oauth_srv",
                "url": auth_mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );

    let auth_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/oauth_srv/auth",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert!(
        auth_resp.status == 400 || auth_resp.status == 500,
        "expected error status on auth with corrupt auth store, got {}",
        auth_resp.status
    );
    assert!(parse_json(&auth_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    let logout_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/oauth_srv/logout",
            Some(&surface.token),
            Some(json!({})),
        ),
    );
    assert!(
        logout_resp.status == 400 || logout_resp.status == 500,
        "expected error status on logout with corrupt auth store, got {}",
        logout_resp.status
    );
    assert!(parse_json(&logout_resp)["error"]
        .as_str()
        .unwrap()
        .contains("mcp-auth.json"));

    std::fs::remove_file(&auth_store_path).unwrap();
    std::fs::create_dir(&auth_store_path).unwrap();
    let unreadable_resp = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(unreadable_resp.status, 500);
    let unreadable_err = parse_json(&unreadable_resp)["error"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        unreadable_err.contains("MCP auth store") && unreadable_err.contains("mcp-auth.json"),
        "expected unreadable auth store error, got: {unreadable_err}"
    );
}

#[test]
fn mcp_api_percent_encoded_server_names_route_over_http_server() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let mock = MockMcpHttpServer::start(false);
    let surface = Arc::new(make_surface_with_mcp(root, mcp));

    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "team@work:1",
                "url": mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let surface_clone = Arc::clone(&surface);
    let handle = thread::spawn(move || {
        let _ = blyte_cli::http::serve_until(
            listener,
            move || stop_bg.load(Ordering::SeqCst),
            move |request| route(&surface_clone, request, 1_700_000_020),
        );
    });

    let toggle_body = r#"{"enabled":false}"#;
    let raw_toggle = format!(
        "POST /api/mcp/servers/team%40work%3A1/toggle HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n{TOKEN_HEADER}: {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{toggle_body}",
        surface.token,
        toggle_body.len()
    );
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    stream.write_all(raw_toggle.as_bytes()).unwrap();
    let mut toggle_resp = String::new();
    stream.read_to_string(&mut toggle_resp).unwrap();
    assert!(
        toggle_resp.starts_with("HTTP/1.1 200 OK"),
        "expected 200 OK on percent-encoded toggle, got: {toggle_resp}"
    );
    assert!(toggle_resp.contains("\"name\":\"team@work:1\""));
    assert!(toggle_resp.contains("\"enabled\":false"));

    let raw_delete = format!(
        "DELETE /api/mcp/servers/team%40work%3A1 HTTP/1.1\r\nHost: {addr}\r\nOrigin: http://{addr}\r\n{TOKEN_HEADER}: {}\r\nConnection: close\r\n\r\n",
        surface.token
    );
    let mut stream2 = std::net::TcpStream::connect(addr).unwrap();
    stream2.write_all(raw_delete.as_bytes()).unwrap();
    let mut delete_resp = String::new();
    stream2.read_to_string(&mut delete_resp).unwrap();
    assert!(
        delete_resp.starts_with("HTTP/1.1 200 OK"),
        "expected 200 OK on percent-encoded DELETE, got: {delete_resp}"
    );
    assert!(delete_resp.contains("\"removed\":\"team@work:1\""));

    stop.store(true, Ordering::SeqCst);
    let _ = handle.join();
}

#[test]
fn mcp_api_oauth_config_add_update_and_never_leaks_client_secret() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let mock = MockMcpHttpServer::start(true);
    let surface = make_surface_with_mcp(root, mcp);

    let raw_secret = "super-secret-oauth-client-value-777";
    let add_resp = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "slack",
                "url": mock.mcp_url,
                "approval": "read_only",
                "oauth": {
                    "client_id": "slack-client-1",
                    "client_secret": raw_secret,
                    "callback_port": 8765,
                    "scopes": ["channels:read", "users:read"]
                }
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);
    let raw_add_body = String::from_utf8_lossy(&add_resp.body);
    assert!(
        !raw_add_body.contains(raw_secret),
        "POST /api/mcp/servers must never leak client_secret"
    );
    let added = parse_json(&add_resp);
    assert_eq!(added["server"]["oauth"]["client_id"], "slack-client-1");
    assert_eq!(added["server"]["oauth"]["has_client_secret"], true);
    assert_eq!(added["server"]["oauth"]["callback_port"], 8765);
    assert_eq!(
        added["server"]["oauth"]["scopes"],
        json!(["channels:read", "users:read"])
    );
    assert!(added["server"]["oauth"].get("client_secret").is_none());

    let list_resp = dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    );
    assert_eq!(list_resp.status, 200);
    let raw_list_body = String::from_utf8_lossy(&list_resp.body);
    assert!(
        !raw_list_body.contains(raw_secret),
        "GET /api/mcp/servers must never leak client_secret"
    );
    let listed = parse_json(&list_resp);
    assert_eq!(listed["servers"][0]["oauth"]["client_id"], "slack-client-1");
    assert_eq!(listed["servers"][0]["oauth"]["has_client_secret"], true);
    assert_eq!(listed["servers"][0]["oauth"]["callback_port"], 8765);
    assert!(listed["servers"][0]["oauth"].get("client_secret").is_none());

    let unauth_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            None,
            Some(json!({ "client_id": "hijack" })),
        ),
    );
    assert_eq!(unauth_update.status, 403);

    let keep_secret_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            Some(&surface.token),
            Some(json!({
                "client_id": "slack-client-2",
                "callback_port": 8766,
                "scopes": ["chat:write"]
            })),
        ),
    );
    assert_eq!(keep_secret_update.status, 200);
    let raw_keep = String::from_utf8_lossy(&keep_secret_update.body);
    assert!(!raw_keep.contains(raw_secret));
    let kept = parse_json(&keep_secret_update);
    assert_eq!(kept["server"]["oauth"]["client_id"], "slack-client-2");
    assert_eq!(kept["server"]["oauth"]["has_client_secret"], true);
    assert_eq!(kept["server"]["oauth"]["callback_port"], 8766);
    assert_eq!(kept["server"]["oauth"]["scopes"], json!(["chat:write"]));

    let new_secret = "rotated-oauth-client-secret-888";
    let rotate_secret_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            Some(&surface.token),
            Some(json!({
                "client_id": "slack-client-2",
                "client_secret": new_secret,
                "callback_port": 8766
            })),
        ),
    );
    assert_eq!(rotate_secret_update.status, 200);
    assert!(!String::from_utf8_lossy(&rotate_secret_update.body).contains(new_secret));
    assert_eq!(
        parse_json(&rotate_secret_update)["server"]["oauth"]["has_client_secret"],
        true
    );

    let clear_secret_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            Some(&surface.token),
            Some(json!({
                "client_id": "slack-client-2",
                "clear_client_secret": true
            })),
        ),
    );
    assert_eq!(clear_secret_update.status, 200);
    let cleared = parse_json(&clear_secret_update);
    assert_eq!(cleared["server"]["oauth"]["client_id"], "slack-client-2");
    assert_eq!(cleared["server"]["oauth"]["has_client_secret"], false);

    let restore_secret_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            Some(&surface.token),
            Some(json!({
                "client_id": "slack-client-3",
                "client_secret": "secret-before-null-clear"
            })),
        ),
    );
    assert_eq!(restore_secret_update.status, 200);
    assert_eq!(
        parse_json(&restore_secret_update)["server"]["oauth"]["has_client_secret"],
        true
    );

    let null_oauth_update = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/slack/oauth",
            Some(&surface.token),
            Some(json!({ "oauth": null })),
        ),
    );
    assert_eq!(null_oauth_update.status, 200);
    let cleared_all = parse_json(&null_oauth_update);
    assert!(
        cleared_all["server"]["oauth"].is_null(),
        "explicit null oauth must clear saved client_secret and oauth config: {cleared_all}"
    );
    let list_after_null = parse_json(&dispatch(
        &surface,
        &req("GET", "/api/mcp/servers", Some(&surface.token), None),
    ));
    assert!(list_after_null["servers"][0]["oauth"].is_null());

    let add_stdio = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "local_cmd",
                "command": "nonexistent-binary",
                "approval": "ask"
            })),
        ),
    );
    assert_eq!(add_stdio.status, 200);
    let stdio_oauth = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/local_cmd/oauth",
            Some(&surface.token),
            Some(json!({ "client_id": "cid" })),
        ),
    );
    assert_eq!(stdio_oauth.status, 400);
}

#[test]
fn mcp_api_per_tool_approval_endpoint_auth_methods_persistence_and_clear() {
    let tmp = tempfile::tempdir().unwrap();
    let (root, mcp) = make_isolated_mcp(&tmp);
    let mock = MockMcpHttpServer::start(false);
    let surface = make_surface_with_mcp(root, mcp);

    let add = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface.token),
            Some(json!({
                "name": "team@work:1",
                "url": mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add.status, 200);

    let route = "/api/mcp/servers/team%40work%3A1/tools/create_page/approval";

    let missing_tok = dispatch(
        &surface,
        &req("POST", route, None, Some(json!({ "approval": "auto" }))),
    );
    assert_eq!(missing_tok.status, 403);

    let bad_tok = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some("wrong-token"),
            Some(json!({ "approval": "auto" })),
        ),
    );
    assert_eq!(bad_tok.status, 403);

    let wrong_method = dispatch(&surface, &req("GET", route, Some(&surface.token), None));
    assert_eq!(wrong_method.status, 405);

    let unknown_server = dispatch(
        &surface,
        &req(
            "POST",
            "/api/mcp/servers/does_not_exist/tools/create_page/approval",
            Some(&surface.token),
            Some(json!({ "approval": "auto" })),
        ),
    );
    assert_eq!(unknown_server.status, 404);

    let bad_value = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "sometimes" })),
        ),
    );
    assert_eq!(bad_value.status, 400);

    let set_auto = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "auto" })),
        ),
    );
    assert_eq!(set_auto.status, 200);
    let auto_body = parse_json(&set_auto);
    assert_eq!(auto_body["server"]["name"], "team@work:1");
    assert_eq!(auto_body["server"]["tool_approvals"]["create_page"], "auto");

    let cfg_path = tmp.path().join("config").join("mcp.json");
    let cfg_after_auto: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert_eq!(
        cfg_after_auto["mcpServers"]["team@work:1"]["tool_approvals"]["create_page"],
        "auto"
    );

    let set_deny = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "deny" })),
        ),
    );
    assert_eq!(set_deny.status, 200);
    let deny_body = parse_json(&set_deny);
    assert_eq!(deny_body["server"]["tool_approvals"]["create_page"], "deny");

    let set_ask = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "ask" })),
        ),
    );
    assert_eq!(set_ask.status, 200);
    assert_eq!(
        parse_json(&set_ask)["server"]["tool_approvals"]["create_page"],
        "ask"
    );

    let clear_inherit = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "inherit" })),
        ),
    );
    assert_eq!(clear_inherit.status, 200);
    let inherit_body = parse_json(&clear_inherit);
    assert!(inherit_body["server"]["tool_approvals"]
        .as_object()
        .unwrap()
        .is_empty());
    let cfg_after_inherit: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert!(cfg_after_inherit["mcpServers"]["team@work:1"]["tool_approvals"].is_null());

    let re_set = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": "auto" })),
        ),
    );
    assert_eq!(re_set.status, 200);

    let clear_null = dispatch(
        &surface,
        &req(
            "POST",
            route,
            Some(&surface.token),
            Some(json!({ "approval": null })),
        ),
    );
    assert_eq!(clear_null.status, 200);
    let null_body = parse_json(&clear_null);
    assert!(null_body["server"]["tool_approvals"]
        .as_object()
        .unwrap()
        .is_empty());
    let cfg_after_null: Value =
        serde_json::from_str(&std::fs::read_to_string(&cfg_path).unwrap()).unwrap();
    assert!(cfg_after_null["mcpServers"]["team@work:1"]["tool_approvals"].is_null());
}

#[test]
fn mcp_api_list_servers_syncs_user_server_and_oauth_across_surfaces() {
    let tmp = tempfile::tempdir().unwrap();
    let root_a = tmp.path().join("repo-a");
    let root_b = tmp.path().join("repo-b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();
    let user_cfg = tmp.path().join("config").join("mcp.json");
    let trust = tmp.path().join("config").join("mcp-trust.json");
    let auth = tmp.path().join("config").join("mcp-auth.json");

    let mcp_a = Arc::new(
        McpManager::new(
            user_cfg.clone(),
            Some(root_a.clone()),
            trust.clone(),
            auth.clone(),
        )
        .unwrap(),
    );
    let mcp_b = Arc::new(McpManager::new(user_cfg, Some(root_b.clone()), trust, auth).unwrap());
    let surface_a = make_surface_with_mcp(root_a, mcp_a);
    let surface_b = make_surface_with_mcp(root_b, mcp_b);
    let mock = MockMcpHttpServer::start(true);

    let add_resp = dispatch(
        &surface_a,
        &req(
            "POST",
            "/api/mcp/servers",
            Some(&surface_a.token),
            Some(json!({
                "name": "notion",
                "url": mock.mcp_url,
                "approval": "read_only"
            })),
        ),
    );
    assert_eq!(add_resp.status, 200);
    assert_eq!(parse_json(&add_resp)["server"]["status"], "needs_auth");

    let list_b_before_auth = dispatch(
        &surface_b,
        &req("GET", "/api/mcp/servers", Some(&surface_b.token), None),
    );
    assert_eq!(list_b_before_auth.status, 200);
    let b_before = parse_json(&list_b_before_auth);
    assert_eq!(b_before["servers"].as_array().unwrap().len(), 1);
    assert_eq!(b_before["servers"][0]["name"], "notion");
    assert_eq!(b_before["servers"][0]["status"], "needs_auth");

    let auth_resp = dispatch(
        &surface_a,
        &req(
            "POST",
            "/api/mcp/servers/notion/auth",
            Some(&surface_a.token),
            Some(json!({})),
        ),
    );
    assert_eq!(auth_resp.status, 200);
    let authorize_url = parse_json(&auth_resp)["authorize_url"]
        .as_str()
        .unwrap()
        .to_string();
    let agent = ureq::AgentBuilder::new().redirects(5).build();
    assert_eq!(agent.get(&authorize_url).call().unwrap().status(), 200);

    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let poll_a = parse_json(&dispatch(
            &surface_a,
            &req("GET", "/api/mcp/servers", Some(&surface_a.token), None),
        ));
        if poll_a["servers"][0]["status"] == "connected" {
            break;
        }
        thread::sleep(Duration::from_millis(30));
    }

    let list_b_after_auth = dispatch(
        &surface_b,
        &req("GET", "/api/mcp/servers", Some(&surface_b.token), None),
    );
    assert_eq!(list_b_after_auth.status, 200);
    let b_after_auth = parse_json(&list_b_after_auth);
    assert_eq!(b_after_auth["servers"][0]["status"], "connected");
    assert_eq!(b_after_auth["servers"][0]["has_oauth_tokens"], true);
    assert_eq!(
        b_after_auth["servers"][0]["tools"]
            .as_array()
            .unwrap()
            .len(),
        2
    );

    let toggle_resp = dispatch(
        &surface_a,
        &req(
            "POST",
            "/api/mcp/servers/notion/toggle",
            Some(&surface_a.token),
            Some(json!({ "enabled": false })),
        ),
    );
    assert_eq!(toggle_resp.status, 200);

    let list_b_disabled = parse_json(&dispatch(
        &surface_b,
        &req("GET", "/api/mcp/servers", Some(&surface_b.token), None),
    ));
    assert_eq!(list_b_disabled["servers"][0]["enabled"], false);
    assert_eq!(list_b_disabled["servers"][0]["status"], "disabled");
    assert_eq!(list_b_disabled["servers"][0]["tools"], json!([]));

    let reenable_resp = dispatch(
        &surface_a,
        &req(
            "POST",
            "/api/mcp/servers/notion/toggle",
            Some(&surface_a.token),
            Some(json!({ "enabled": true })),
        ),
    );
    assert_eq!(reenable_resp.status, 200);
    let list_b_reenabled = parse_json(&dispatch(
        &surface_b,
        &req("GET", "/api/mcp/servers", Some(&surface_b.token), None),
    ));
    assert_eq!(list_b_reenabled["servers"][0]["status"], "connected");

    let logout_resp = dispatch(
        &surface_a,
        &req(
            "POST",
            "/api/mcp/servers/notion/logout",
            Some(&surface_a.token),
            Some(json!({})),
        ),
    );
    assert_eq!(logout_resp.status, 200);
    let list_b_logged_out = parse_json(&dispatch(
        &surface_b,
        &req("GET", "/api/mcp/servers", Some(&surface_b.token), None),
    ));
    assert_eq!(list_b_logged_out["servers"][0]["status"], "needs_auth");
    assert_eq!(list_b_logged_out["servers"][0]["has_oauth_tokens"], false);
}
