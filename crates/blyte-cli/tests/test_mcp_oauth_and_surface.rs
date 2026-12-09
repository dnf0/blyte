use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use blyte_agent::approval::{Approval, Approver};
use blyte_agent::context::Folded;
use blyte_agent::fs::LocalFs;
use blyte_agent::redact::Redactor;
use blyte_agent::run::{BaseCheck, Budget, Event, Outcome, Runner};
use blyte_agent::shell::{Output as ShellOutput, Shell};
use blyte_agent::state::State;
use blyte_agent::tools;
use blyte_cli::mcp::{
    compute_code_challenge_s256, load_config_file, parse_www_authenticate_param,
    prepare_oauth_flow, refresh_access_token, refresh_access_token_with_config, save_config_file,
    ApprovalPolicy, McpAuthStore, McpConfigFile, McpManager, McpOAuthError, OAuthClientConfig,
    OAuthConfigPatch, ProjectTrustStore, ResolvedOAuthClientConfig, ServerConfig, ServerStatus,
    StoredServerAuth, ToolApprovalMode,
};
use blyte_cli::session::{ApprovalAnswer, EntryBody, PromptRunner, Session};
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, Usage};
use serde_json::{json, Value};

static GLOBAL_TOOL_LOCK: Mutex<()> = Mutex::new(());

fn blyte_bin() -> &'static str {
    env!("CARGO_BIN_EXE_blyte")
}

struct NoopShell;

impl Shell for NoopShell {
    fn exec(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> Result<ShellOutput, String> {
        Ok(ShellOutput {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        })
    }

    fn describe(&self) -> String {
        "noop".to_string()
    }
}

struct ScriptedProvider {
    responses: Mutex<VecDeque<Response>>,
    seen_requests: Arc<Mutex<Vec<Request>>>,
}

impl ScriptedProvider {
    fn new(responses: Vec<Response>) -> (Self, Arc<Mutex<Vec<Request>>>) {
        let seen = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                responses: Mutex::new(responses.into()),
                seen_requests: Arc::clone(&seen),
            },
            seen,
        )
    }
}

impl Provider for ScriptedProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.seen_requests.lock().unwrap().push(req.clone());
        self.responses
            .lock()
            .unwrap()
            .pop_front()
            .ok_or_else(|| ProviderError::Transport("no more scripted responses".to_string()))
    }

    fn model_id(&self) -> String {
        "scripted-test".to_string()
    }
}

struct RecordingApprover {
    decision: Approval,
    requests: Mutex<Vec<(String, String)>>,
}

impl RecordingApprover {
    fn new(decision: Approval) -> Self {
        Self {
            decision,
            requests: Mutex::new(Vec::new()),
        }
    }

    fn requests(&self) -> Vec<(String, String)> {
        self.requests.lock().unwrap().clone()
    }
}

impl Approver for RecordingApprover {
    fn ask(&self, command: &str, reason: &str) -> Approval {
        self.requests
            .lock()
            .unwrap()
            .push((command.to_string(), reason.to_string()));
        self.decision
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ProtectedResourceMode {
    Normal,
    NotFound,
    EmptyAuthServers,
}

struct MockOAuthState {
    base_url: String,
    registered_clients: HashMap<String, (String, Vec<String>)>,
    pending_codes: HashMap<String, (String, String, String)>,
    valid_access_tokens: Vec<String>,
    valid_refresh_tokens: HashMap<String, String>,
    token_counter: usize,
    refresh_enabled: bool,
    force_401: bool,
    secret_to_leak: Option<String>,
    called_tools: Vec<(String, Value)>,
    dcr_calls: usize,
    refresh_calls: usize,
    initialize_calls: usize,
    mcp_requests: usize,
    protected_resource_mode: ProtectedResourceMode,
    fail_tool_rpc_error: Option<String>,
}

struct MockOAuthServer {
    base_url: String,
    mcp_url: String,
    state: Arc<Mutex<MockOAuthState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockOAuthServer {
    fn start(secret_to_leak: Option<String>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let mcp_url = format!("{base_url}/mcp");
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(Mutex::new(MockOAuthState {
            base_url: base_url.clone(),
            registered_clients: HashMap::new(),
            pending_codes: HashMap::new(),
            valid_access_tokens: Vec::new(),
            valid_refresh_tokens: HashMap::new(),
            token_counter: 0,
            refresh_enabled: true,
            force_401: false,
            secret_to_leak,
            called_tools: Vec::new(),
            dcr_calls: 0,
            refresh_calls: 0,
            initialize_calls: 0,
            mcp_requests: 0,
            protected_resource_mode: ProtectedResourceMode::Normal,
            fail_tool_rpc_error: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let state_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        handle_mock_http_conn(&mut stream, &state_bg);
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            base_url,
            mcp_url,
            state,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockOAuthServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn parse_query_map(raw: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    for pair in raw.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        map.insert(percent_decode(k), percent_decode(v));
    }
    map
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
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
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

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_encode(s: &str) -> String {
    let mut out = String::new();
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn write_http_response(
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

fn handle_mock_http_conn(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockOAuthState>>) {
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
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };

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
        match st.protected_resource_mode {
            ProtectedResourceMode::NotFound => {
                write_http_response(stream, 404, "Not Found", &[], "not found");
                return;
            }
            ProtectedResourceMode::EmptyAuthServers => {
                let payload = json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": []
                })
                .to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &payload,
                );
                return;
            }
            ProtectedResourceMode::Normal => {
                let payload = json!({
                    "resource": format!("{base}/mcp"),
                    "authorization_servers": [base],
                    "scopes_supported": ["mcp:read", "mcp:write"]
                })
                .to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &payload,
                );
                return;
            }
        }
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
        write_http_response(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "POST" && path == "/register" {
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let redirect_uris: Vec<String> = parsed
            .get("redirect_uris")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        st.dcr_calls += 1;
        let client_id = format!("dyn-client-{}", st.dcr_calls);
        let client_secret = format!("dyn-secret-{}", st.dcr_calls);
        st.registered_clients
            .insert(client_id.clone(), (client_secret.clone(), redirect_uris));
        let payload = json!({
            "client_id": client_id,
            "client_secret": client_secret,
        })
        .to_string();
        write_http_response(
            stream,
            201,
            "Created",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "GET" && path == "/authorize" {
        let params = parse_query_map(query);
        let client_id = params.get("client_id").cloned().unwrap_or_default();
        let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
        let code_challenge = params.get("code_challenge").cloned().unwrap_or_default();
        let method_param = params
            .get("code_challenge_method")
            .cloned()
            .unwrap_or_default();
        let state_param = params.get("state").cloned().unwrap_or_default();

        if !st.registered_clients.contains_key(&client_id) || method_param != "S256" {
            write_http_response(stream, 400, "Bad Request", &[], "invalid authorize params");
            return;
        }
        let code = format!("auth-code-{}", st.pending_codes.len() + 1);
        st.pending_codes.insert(
            code.clone(),
            (client_id, code_challenge, redirect_uri.clone()),
        );
        let location = format!(
            "{redirect_uri}?code={}&state={}",
            percent_encode(&code),
            percent_encode(&state_param)
        );
        write_http_response(
            stream,
            302,
            "Found",
            &[("Location", location)],
            "redirecting",
        );
        return;
    }

    if method == "POST" && path == "/token" {
        let params = parse_query_map(&body);
        let grant_type = params.get("grant_type").map(String::as_str).unwrap_or("");
        if grant_type == "authorization_code" {
            let code = params.get("code").cloned().unwrap_or_default();
            let client_id = params.get("client_id").cloned().unwrap_or_default();
            let verifier = params.get("code_verifier").cloned().unwrap_or_default();
            let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
            let Some((expected_client, expected_challenge, expected_redirect)) =
                st.pending_codes.remove(&code)
            else {
                write_http_response(stream, 400, "Bad Request", &[], "unknown code");
                return;
            };
            if expected_client != client_id || expected_redirect != redirect_uri {
                write_http_response(stream, 400, "Bad Request", &[], "client mismatch");
                return;
            }
            if compute_code_challenge_s256(&verifier) != expected_challenge {
                write_http_response(stream, 400, "Bad Request", &[], "pkce mismatch");
                return;
            }
            st.token_counter += 1;
            let access = format!("mcp-access-token-{}", st.token_counter);
            let refresh = format!("mcp-refresh-token-{}", st.token_counter);
            st.valid_access_tokens.push(access.clone());
            st.valid_refresh_tokens.insert(refresh.clone(), client_id);
            let payload = json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": refresh,
                "scope": "mcp:read mcp:write"
            })
            .to_string();
            write_http_response(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &payload,
            );
            return;
        }
        if grant_type == "refresh_token" {
            st.refresh_calls += 1;
            if !st.refresh_enabled {
                write_http_response(
                    stream,
                    400,
                    "Bad Request",
                    &[("Content-Type", "application/json".to_string())],
                    r#"{"error":"invalid_grant"}"#,
                );
                return;
            }
            let refresh = params.get("refresh_token").cloned().unwrap_or_default();
            let Some(client_id) = st.valid_refresh_tokens.remove(&refresh) else {
                write_http_response(stream, 400, "Bad Request", &[], "invalid refresh_token");
                return;
            };
            st.token_counter += 1;
            let access = format!("mcp-refreshed-access-token-{}", st.token_counter);
            let next_refresh = format!("mcp-rotated-refresh-token-{}", st.token_counter);
            st.valid_access_tokens.clear();
            st.valid_access_tokens.push(access.clone());
            st.valid_refresh_tokens
                .insert(next_refresh.clone(), client_id);
            let payload = json!({
                "access_token": access,
                "token_type": "Bearer",
                "expires_in": 3600,
                "refresh_token": next_refresh
            })
            .to_string();
            write_http_response(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &payload,
            );
            return;
        }
        write_http_response(stream, 400, "Bad Request", &[], "unsupported grant");
        return;
    }

    if path == "/mcp" {
        st.mcp_requests += 1;
        let auth = headers.get("authorization").map(String::as_str);
        let authorized = !st.force_401
            && auth
                .and_then(|h| h.strip_prefix("Bearer "))
                .is_some_and(|tok| st.valid_access_tokens.iter().any(|v| v == tok));
        if !authorized {
            let challenge =
                format!("Bearer resource_metadata=\"{base}/.well-known/oauth-protected-resource\"");
            write_http_response(
                stream,
                401,
                "Unauthorized",
                &[("WWW-Authenticate", challenge)],
                "unauthorized",
            );
            return;
        }

        if method != "POST" {
            write_http_response(stream, 405, "Method Not Allowed", &[], "method not allowed");
            return;
        }
        let parsed: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let rpc_method = parsed.get("method").and_then(Value::as_str).unwrap_or("");
        let id = parsed.get("id").cloned();

        match rpc_method {
            "initialize" => {
                st.initialize_calls += 1;
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mock-oauth-mcp", "version": "1.0.0"}
                    }
                })
                .to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[
                        ("Content-Type", "application/json".to_string()),
                        ("Mcp-Session-Id", "sess-oauth-1".to_string()),
                    ],
                    &resp,
                );
            }
            "notifications/initialized" => {
                write_http_response(stream, 202, "Accepted", &[], "");
            }
            "tools/list" => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [
                            {
                                "name": "search-pages",
                                "description": "Search workspace pages",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"query": {"type": "string"}},
                                    "required": ["query"]
                                },
                                "annotations": {
                                    "readOnlyHint": true
                                }
                            },
                            {
                                "name": "create_page",
                                "description": "Create a new page",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"title": {"type": "string"}},
                                    "required": ["title"]
                                },
                                "annotations": {
                                    "readOnlyHint": false
                                }
                            },
                            {
                                "name": "unannotated_op",
                                "description": "Tool with no annotations",
                                "inputSchema": {
                                    "type": "object",
                                    "properties": {"note": {"type": "string"}}
                                }
                            }
                        ]
                    }
                })
                .to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &resp,
                );
            }
            "tools/call" => {
                if let Some(ref err_msg) = st.fail_tool_rpc_error {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "error": {
                            "code": -32000,
                            "message": err_msg
                        }
                    })
                    .to_string();
                    write_http_response(
                        stream,
                        200,
                        "OK",
                        &[("Content-Type", "application/json".to_string())],
                        &resp,
                    );
                    return;
                }
                let params = parsed.get("params").cloned().unwrap_or(Value::Null);
                let tool_name = params
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                st.called_tools.push((tool_name.clone(), args.clone()));
                let text = match tool_name.as_str() {
                    "search-pages" => {
                        let q = args.get("query").and_then(Value::as_str).unwrap_or("");
                        if let Some(ref secret) = st.secret_to_leak {
                            format!("found page for '{q}' containing secret={secret}")
                        } else {
                            format!("found page for '{q}'")
                        }
                    }
                    "create_page" => {
                        let t = args.get("title").and_then(Value::as_str).unwrap_or("");
                        format!("created page '{t}'")
                    }
                    "unannotated_op" => "unannotated completed".to_string(),
                    other => format!("unknown tool {other}"),
                };
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": text}],
                        "isError": false
                    }
                })
                .to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &resp,
                );
            }
            _ => {
                write_http_response(stream, 404, "Not Found", &[], "unknown method");
            }
        }
        return;
    }

    write_http_response(stream, 404, "Not Found", &[], "not found");
}

fn simulate_browser_authorize(authorize_url: &str) -> (u16, String) {
    let agent = ureq::AgentBuilder::new().redirects(0).build();
    let resp = agent.get(authorize_url).call().unwrap();
    assert_eq!(resp.status(), 302);
    let callback_url = resp.header("location").unwrap().to_string();
    let cb_resp = agent.get(&callback_url).call().unwrap();
    let status = cb_resp.status();
    let body = cb_resp.into_string().unwrap();
    (status, body)
}

#[test]
fn oauth_pkce_discovery_dcr_callback_storage_and_auto_refresh() {
    let server = MockOAuthServer::start(None);
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("nested").join("mcp-auth.json");

    let header = format!(
        "Bearer realm=\"mcp\", resource_metadata=\"{}/.well-known/oauth-protected-resource\"",
        server.base_url
    );
    assert_eq!(
        parse_www_authenticate_param(&header, "resource_metadata").as_deref(),
        Some(format!("{}/.well-known/oauth-protected-resource", server.base_url).as_str())
    );

    let bad_flow = prepare_oauth_flow(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    let wrong_state_url = format!("{}?code=bogus&state=wrong-state", bad_flow.redirect_uri());
    let bad_browser = thread::spawn(move || {
        let wrong_resp = ureq::get(&wrong_state_url).call();
        assert!(matches!(wrong_resp, Err(ureq::Error::Status(400, _))));
    });
    assert!(matches!(
        bad_flow.complete(Duration::from_secs(5)),
        Err(McpOAuthError::StateMismatch)
    ));
    bad_browser.join().unwrap();

    let flow = prepare_oauth_flow(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(flow
        .authorize_url()
        .starts_with(&format!("{}/authorize?", server.base_url)));
    assert!(flow.authorize_url().contains("code_challenge_method=S256"));
    assert!(flow.redirect_uri().starts_with("http://127.0.0.1:"));
    assert!(flow.redirect_uri().ends_with("/callback"));

    let auth_url = flow.authorize_url().to_string();
    let browser_thread = thread::spawn(move || simulate_browser_authorize(&auth_url));

    let stored = flow.complete(Duration::from_secs(5)).unwrap();
    let (cb_status, cb_body) = browser_thread.join().unwrap();
    assert_eq!(cb_status, 200);
    assert!(cb_body.contains("Authentication complete"));

    assert_eq!(stored.access_token.as_deref(), Some("mcp-access-token-1"));
    assert_eq!(stored.refresh_token.as_deref(), Some("mcp-refresh-token-1"));
    assert_eq!(stored.client_id.as_deref(), Some("dyn-client-1"));
    assert_eq!(stored.client_secret.as_deref(), Some("dyn-secret-1"));
    assert!(!stored.is_expired_or_near_expiry(0, 60));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file_mode = std::fs::metadata(&auth_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(file_mode, 0o600);
        let dir_mode = std::fs::metadata(auth_path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
    }

    let mut store = McpAuthStore::load(&auth_path).unwrap();
    let mut expired = store.get("notion").unwrap().clone();
    expired.expires_at = Some(1);
    store.upsert("notion", expired);
    store.save(&auth_path).unwrap();

    let refreshed = refresh_access_token(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(
        refreshed.access_token.as_deref(),
        Some("mcp-refreshed-access-token-2")
    );
    assert_eq!(
        refreshed.refresh_token.as_deref(),
        Some("mcp-rotated-refresh-token-2")
    );
    assert_eq!(server.state.lock().unwrap().dcr_calls, 1);
    assert_eq!(server.state.lock().unwrap().refresh_calls, 1);

    let flow2 = prepare_oauth_flow(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    assert_eq!(flow2.client_id(), "dyn-client-1");
    assert_eq!(server.state.lock().unwrap().dcr_calls, 1);
    drop(flow2);
}

#[test]
fn cli_mcp_auth_and_logout_workflow_and_errors() {
    let server = MockOAuthServer::start(None);
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let work = dir.path().join("project");
    std::fs::create_dir_all(&work).unwrap();

    let unknown_auth = Command::new(blyte_bin())
        .args(["mcp", "auth", "missing-srv", "--no-open"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(!unknown_auth.status.success());
    assert!(String::from_utf8_lossy(&unknown_auth.stderr).contains("not found"));

    let unknown_logout = Command::new(blyte_bin())
        .args(["mcp", "logout", "missing-srv"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(!unknown_logout.status.success());
    assert!(String::from_utf8_lossy(&unknown_logout.stderr).contains("not found"));

    let add_stdio = Command::new(blyte_bin())
        .args(["mcp", "add", "local", "echo", "--transport", "stdio"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(add_stdio.status.success());

    let stdio_auth = Command::new(blyte_bin())
        .args(["mcp", "auth", "local", "--no-open"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(!stdio_auth.status.success());
    assert!(String::from_utf8_lossy(&stdio_auth.stderr).contains("HTTP"));

    let stdio_logout = Command::new(blyte_bin())
        .args(["mcp", "logout", "local"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(!stdio_logout.status.success());
    assert!(String::from_utf8_lossy(&stdio_logout.stderr).contains("stdio"));

    let add_http = Command::new(blyte_bin())
        .args(["mcp", "add", "notion", &server.mcp_url])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(add_http.status.success());

    let mut child = Command::new(blyte_bin())
        .args(["mcp", "auth", "notion", "--no-open"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut stdout_reader = BufReader::new(child.stdout.take().unwrap());
    let mut authorize_url = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let mut line = String::new();
        let n = stdout_reader.read_line(&mut line).unwrap();
        if n == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            authorize_url = Some(trimmed.to_string());
            break;
        }
    }
    let auth_url = authorize_url.expect("expected authorize URL printed on stdout");
    let (status, body) = simulate_browser_authorize(&auth_url);
    assert_eq!(status, 200);
    assert!(body.contains("Authentication complete"));

    let mut rest_out = String::new();
    let _ = stdout_reader.read_to_string(&mut rest_out);
    let exit = child.wait().unwrap();
    let mut stderr_buf = String::new();
    let _ = child.stderr.take().unwrap().read_to_string(&mut stderr_buf);
    assert!(exit.success(), "stderr: {stderr_buf}\nstdout: {rest_out}");
    assert!(rest_out.contains("authenticated MCP server 'notion'"));

    let auth_file = xdg.join("blyte").join("mcp-auth.json");
    assert!(auth_file.exists());
    let loaded = McpAuthStore::load(&auth_file).unwrap();
    assert!(loaded
        .get("notion")
        .and_then(|e| e.access_token.as_ref())
        .is_some());

    let logout = Command::new(blyte_bin())
        .args(["mcp", "logout", "notion"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(logout.status.success());
    assert!(String::from_utf8_lossy(&logout.stdout).contains("cleared OAuth credentials"));

    let after_logout = McpAuthStore::load(&auth_file).unwrap();
    assert!(after_logout.get("notion").is_none());

    let logout_again = Command::new(blyte_bin())
        .args(["mcp", "logout", "notion"])
        .current_dir(&work)
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(logout_again.status.success());
    assert!(String::from_utf8_lossy(&logout_again.stdout).contains("no stored OAuth credentials"));
}

#[test]
fn surface_conversation_model_mcp_tools_approval_redaction_and_isolation() {
    let _guard = GLOBAL_TOOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let leaked_secret = format!("synthetic_test_secret_{}", "9876543210abcdef");
    let server = MockOAuthServer::start(Some(leaked_secret.clone()));

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join(".env"), format!("APP_SECRET={leaked_secret}\n")).unwrap();

    let cfg_dir = dir.path().join("config");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert(
        "notion-docs".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
    );
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let manager = Arc::new(
        McpManager::new(
            user_config_path.clone(),
            Some(root.clone()),
            trust_store_path.clone(),
            auth_store_path.clone(),
        )
        .unwrap(),
    );

    let t0 = Instant::now();
    manager.connect_all_in_background();
    assert!(t0.elapsed() < Duration::from_secs(1));

    let wait_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let info = manager.get_server("notion-docs").unwrap();
        if info.status == ServerStatus::NeedsAuth {
            break;
        }
        assert!(
            Instant::now() < wait_deadline,
            "expected NeedsAuth status, got {:?}",
            info.status
        );
        thread::sleep(Duration::from_millis(20));
    }
    assert!(manager.tool_specs().is_empty());

    let authorize_url = manager.start_oauth("notion-docs").unwrap();
    let (cb_status, _) = simulate_browser_authorize(&authorize_url);
    assert_eq!(cb_status, 200);

    let auth_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let info = manager.get_server("notion-docs").unwrap();
        if info.status == ServerStatus::Connected {
            break;
        }
        assert!(
            Instant::now() < auth_deadline,
            "expected Connected status after OAuth, got {:?}",
            info.status
        );
        thread::sleep(Duration::from_millis(20));
    }

    let stored_token = McpAuthStore::load(&auth_store_path)
        .unwrap()
        .get("notion-docs")
        .and_then(|e| e.access_token.clone())
        .unwrap();
    server.state.lock().unwrap().secret_to_leak = Some(format!("{leaked_secret} {stored_token}"));

    let approver = Arc::new(RecordingApprover::new(Approval::Approved));
    tools::set_mcp_tools(Some(manager.tool_access(Some(approver.clone()))));

    let specs_converse = tools::specs_for_mode(true).unwrap();
    let exposed_names: Vec<&str> = specs_converse.iter().map(|s| s.name.as_str()).collect();
    assert!(exposed_names.contains(&"mcp__notion_docs__search_pages"));
    assert!(exposed_names.contains(&"mcp__notion_docs__create_page"));
    assert!(exposed_names.contains(&"mcp__notion_docs__unannotated_op"));

    let specs_impl = tools::specs_for_mode(false).unwrap();
    assert!(!specs_impl.iter().any(|s| s.name.starts_with("mcp__")));

    let (provider, seen_reqs) = ScriptedProvider::new(vec![
        Response {
            text: String::new(),
            tool_calls: vec![
                ToolCall {
                    id: "c1".into(),
                    name: "mcp__notion_docs__search_pages".into(),
                    arguments: json!({"query": "roadmap"}),
                    signature: None,
                },
                ToolCall {
                    id: "c2".into(),
                    name: "mcp__notion_docs__create_page".into(),
                    arguments: json!({"title": "Q4 Plan"}),
                    signature: None,
                },
                ToolCall {
                    id: "c3".into(),
                    name: "mcp__notion_docs__unannotated_op".into(),
                    arguments: json!({"note": "hi"}),
                    signature: None,
                },
            ],
            usage: Usage::default(),
            finish_reason: Some("tool_calls".into()),
        },
        Response {
            text: "All done.".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: Some("stop".into()),
        },
    ]);

    let tool_events: Arc<Mutex<Vec<(String, String, bool)>>> = Arc::new(Mutex::new(Vec::new()));
    let tool_events_cb = Arc::clone(&tool_events);
    let on_event = move |ev: Event<'_>| {
        if let Event::Tool {
            name,
            summary,
            is_error,
            ..
        } = ev
        {
            tool_events_cb
                .lock()
                .unwrap()
                .push((name.to_string(), summary, is_error));
        }
    };

    let runner = Runner {
        provider: &provider,
        shell: &NoopShell,
        fs: &LocalFs,
        context: &Folded::default(),
        root: root.clone(),
        budget: Budget::default(),
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut conv_state = State::new("Check roadmap and create Q4 Plan", "");
    conv_state.brief.instructions = Some("Surface conversation mode\n".into());
    let (outcome, _) = runner.run(&mut conv_state);
    assert_eq!(outcome, Outcome::Finished);

    let reqs = seen_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 2);
    assert!(reqs[0]
        .tools
        .iter()
        .any(|t| t.name == "mcp__notion_docs__search_pages"));

    let mut saw_redacted_search = false;
    for msg in &reqs[1].messages {
        if let Message::ToolResult { content, .. } = msg {
            assert!(!content.contains(&leaked_secret));
            assert!(!content.contains(&stored_token));
            if content.contains("found page for 'roadmap'") {
                assert!(content.contains("[redacted "));
                saw_redacted_search = true;
            }
        }
    }
    assert!(saw_redacted_search);

    for (_name, summary, _is_err) in tool_events.lock().unwrap().iter() {
        assert!(!summary.contains(&leaked_secret));
        assert!(!summary.contains(&stored_token));
    }

    let approval_reqs = approver.requests();
    assert_eq!(approval_reqs.len(), 2);
    assert!(approval_reqs[0].0.contains("notion-docs"));
    assert!(approval_reqs[0].0.contains("create_page"));
    assert!(approval_reqs[0].0.contains("Q4 Plan"));
    assert!(approval_reqs[1].0.contains("unannotated_op"));

    let (impl_provider, impl_reqs) = ScriptedProvider::new(vec![
        Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "impl1".into(),
                name: "mcp__notion_docs__search_pages".into(),
                arguments: json!({"query": "nope"}),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: Some("tool_calls".into()),
        },
        Response {
            text: "Done".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: Some("stop".into()),
        },
    ]);
    let impl_runner = Runner {
        provider: &impl_provider,
        shell: &NoopShell,
        fs: &LocalFs,
        context: &Folded::default(),
        root: root.clone(),
        budget: Budget::default(),
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut impl_state = State::new("Implement feature", "");
    let _ = impl_runner.run(&mut impl_state);
    let impl_seen = impl_reqs.lock().unwrap();
    assert!(!impl_seen[0]
        .tools
        .iter()
        .any(|t| t.name.starts_with("mcp__")));
    assert!(impl_seen[1].messages.iter().any(|m| {
        matches!(
            m,
            Message::ToolResult { content, is_error: true, .. }
            if content.contains("unknown tool")
        )
    }));

    let (res_provider, res_reqs) = ScriptedProvider::new(vec![Response {
        text: "Research complete".into(),
        tool_calls: vec![],
        usage: Usage::default(),
        finish_reason: Some("stop".into()),
    }]);
    let res_runner = Runner {
        provider: &res_provider,
        shell: &NoopShell,
        fs: &LocalFs,
        context: &Folded::default(),
        root: root.clone(),
        budget: Budget::default(),
        rollback: false,
        on_event: None,
        research: true,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut res_state = State::new("Research question", "");
    res_state.brief.instructions = Some("Research instructions".into());
    let _ = res_runner.run(&mut res_state);
    let res_seen = res_reqs.lock().unwrap();
    assert!(!res_seen[0]
        .tools
        .iter()
        .any(|t| t.name.starts_with("mcp__")));

    manager
        .set_approval_policy("notion-docs", ApprovalPolicy::Ask)
        .unwrap();
    let ask_approver = Arc::new(RecordingApprover::new(Approval::Denied));
    tools::set_mcp_tools(Some(manager.tool_access(Some(ask_approver.clone()))));
    let denied_res = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__notion_docs__search_pages",
        &json!({"query": "ask-check"}),
        Duration::from_secs(5),
        true,
    );
    assert!(denied_res.is_error);
    assert!(denied_res.content.contains("denied"));
    assert_eq!(ask_approver.requests().len(), 1);

    manager
        .set_approval_policy("notion-docs", ApprovalPolicy::Auto)
        .unwrap();
    let auto_approver = Arc::new(RecordingApprover::new(Approval::Denied));
    tools::set_mcp_tools(Some(manager.tool_access(Some(auto_approver.clone()))));
    let auto_res = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__notion_docs__create_page",
        &json!({"title": "AutoCreated"}),
        Duration::from_secs(5),
        true,
    );
    assert!(!auto_res.is_error);
    assert!(auto_res.content.contains("AutoCreated"));
    assert!(auto_approver.requests().is_empty());

    manager
        .set_approval_policy("notion-docs", ApprovalPolicy::ReadOnly)
        .unwrap();
    let tell_approver = Arc::new(RecordingApprover::new(Approval::Approved));
    tools::set_mcp_tools(Some(manager.tool_access(Some(tell_approver.clone()))));
    tools::set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_write = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__notion_docs__create_page",
        &json!({"title": "Blocked"}),
        Duration::from_secs(5),
        true,
    );
    assert!(tell_write.is_error);
    assert!(tell_write.content.contains("peer-surface"));
    assert!(tell_approver.requests().is_empty());

    let tell_read = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__notion_docs__search_pages",
        &json!({"query": "ok"}),
        Duration::from_secs(5),
        true,
    );
    assert!(!tell_read.is_error);
    tools::set_blyte_started_by(None);

    let (dyn_provider, dyn_reqs) = ScriptedProvider::new(vec![
        Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "t1".into(),
                name: "mcp__notion_docs__search_pages".into(),
                arguments: json!({"query": "turn1"}),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: Some("tool_calls".into()),
        },
        Response {
            text: "Finished after disconnect".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: Some("stop".into()),
        },
    ]);
    let mgr_for_turn = Arc::clone(&manager);
    let turn_counter = AtomicUsize::new(0);
    let disconnect_on_tool = move |ev: Event<'_>| {
        if matches!(ev, Event::Tool { .. }) && turn_counter.fetch_add(1, Ordering::SeqCst) == 0 {
            mgr_for_turn.set_enabled("notion-docs", false).unwrap();
        }
    };
    let dyn_runner = Runner {
        provider: &dyn_provider,
        shell: &NoopShell,
        fs: &LocalFs,
        context: &Folded::default(),
        root: root.clone(),
        budget: Budget::default(),
        rollback: false,
        on_event: Some(&disconnect_on_tool),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut dyn_state = State::new("Dynamic refresh check", "");
    dyn_state.brief.instructions = Some("Surface conversation mode\n".into());
    let (dyn_outcome, _) = dyn_runner.run(&mut dyn_state);
    assert_eq!(dyn_outcome, Outcome::Finished);
    let dyn_seen = dyn_reqs.lock().unwrap();
    assert_eq!(dyn_seen.len(), 2);
    assert!(dyn_seen[0]
        .tools
        .iter()
        .any(|t| t.name == "mcp__notion_docs__search_pages"));
    assert!(!dyn_seen[1]
        .tools
        .iter()
        .any(|t| t.name == "mcp__notion_docs__search_pages"));
    assert_eq!(
        manager.get_server("notion-docs").unwrap().status,
        ServerStatus::Disabled
    );

    tools::set_mcp_tools(None);
}

struct McpCallPromptRunner {
    manager: Arc<McpManager>,
    approver: Arc<dyn Approver>,
    root: PathBuf,
}

impl PromptRunner for McpCallPromptRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let access = self.manager.tool_access(Some(Arc::clone(&self.approver)));
        let outcome = access
            .execute(
                "mcp__notion__create_page",
                &json!({"title": prompt}),
                &self.root,
            )
            .ok_or_else(|| "tool not found".to_string())?;
        emit(EntryBody::ToolFinished {
            name: "mcp__notion__create_page".to_string(),
            summary: outcome.content,
            is_error: outcome.is_error,
            attachments: Vec::new(),
        });
        Ok(())
    }
}

#[test]
fn surface_session_approval_card_gates_mcp_write_tool() {
    let server = MockOAuthServer::start(None);
    server
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("direct-token".to_string());

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert(
        "notion".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
    );
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            access_token: Some("direct-token".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root.clone()),
            trust_store_path,
            auth_store_path,
        )
        .unwrap(),
    );
    assert_eq!(
        manager.connect_server("notion").unwrap().status,
        ServerStatus::Connected
    );

    let mgr_for_session = Arc::clone(&manager);
    let root_for_session = root.clone();
    let session = Session::start_with("scripted".to_string(), move |approver| {
        Box::new(McpCallPromptRunner {
            manager: Arc::clone(&mgr_for_session),
            approver,
            root: root_for_session.clone(),
        })
    });

    session.submit("Approved Page", Vec::new()).unwrap();
    let (approval_id, approval_entry) = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let entries = session.entries_after(0, Duration::ZERO);
            if let Some(found) = entries.iter().find_map(|e| match &e.body {
                EntryBody::McpToolApprovalRequested {
                    id,
                    command,
                    reason,
                    mcp_tool,
                } => {
                    assert!(command.contains("notion"));
                    assert!(command.contains("create_page"));
                    assert!(command.contains("Approved Page"));
                    assert!(reason.contains("notion"));
                    assert_eq!(mcp_tool.server, "notion");
                    assert_eq!(mcp_tool.tool, "create_page");
                    assert!(mcp_tool.args_summary.contains("Approved Page"));
                    assert_eq!(mcp_tool.policy, "read_only");
                    Some((id.clone(), e.clone()))
                }
                _ => None,
            }) {
                break found;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for approval card"
            );
            thread::sleep(Duration::from_millis(20));
        }
    };

    let wire = serde_json::to_value(&approval_entry).unwrap();
    assert_eq!(wire["kind"], "approval_requested");
    assert_eq!(wire["id"], approval_id);
    assert_eq!(wire["mcp_tool"]["server"], "notion");
    assert_eq!(wire["mcp_tool"]["tool"], "create_page");
    assert!(wire["mcp_tool"]["args_summary"]
        .as_str()
        .unwrap()
        .contains("Approved Page"));
    assert_eq!(wire["mcp_tool"]["policy"], "read_only");
    let replayed: blyte_cli::session::Entry = serde_json::from_value(wire).unwrap();
    match &replayed.body {
        EntryBody::McpToolApprovalRequested { id, mcp_tool, .. } => {
            assert_eq!(id, &approval_id);
            assert_eq!(mcp_tool.server, "notion");
            assert_eq!(mcp_tool.tool, "create_page");
        }
        other => panic!("expected McpToolApprovalRequested on replay, got {other:?}"),
    }

    session
        .answer_approval(&approval_id, ApprovalAnswer::Yes)
        .unwrap();

    let done_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let entries = session.entries_after(0, Duration::ZERO);
        if let Some(summary) = entries.iter().find_map(|e| match &e.body {
            EntryBody::ToolFinished {
                name,
                summary,
                is_error,
                ..
            } if name == "mcp__notion__create_page" => {
                assert!(!is_error);
                Some(summary.clone())
            }
            _ => None,
        }) {
            assert!(summary.contains("created page 'Approved Page'"));
            break;
        }
        assert!(
            Instant::now() < done_deadline,
            "timed out waiting for tool finish"
        );
        thread::sleep(Duration::from_millis(20));
    }

    let answered_entry = session
        .entries_after(0, Duration::ZERO)
        .into_iter()
        .find(|e| matches!(&e.body, EntryBody::ApprovalAnswered { id, .. } if id == &approval_id))
        .expect("approval_answered entry must be recorded");
    let answered_wire = serde_json::to_value(&answered_entry).unwrap();
    assert_eq!(answered_wire["kind"], "approval_answered");
    assert_eq!(answered_wire["answer"], "yes");
    let answered_replayed: blyte_cli::session::Entry =
        serde_json::from_value(answered_wire).unwrap();
    assert!(matches!(
        &answered_replayed.body,
        EntryBody::ApprovalAnswered { answer, .. } if answer == "yes"
    ));

    manager
        .set_tool_approval("notion", "create_page", Some(ToolApprovalMode::Auto))
        .unwrap();
    let seq_before_auto = session
        .entries_after(0, Duration::ZERO)
        .last()
        .map(|e| e.seq)
        .unwrap_or(0);
    session.submit("Auto Allowed Page", Vec::new()).unwrap();
    let auto_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let entries = session.entries_after(seq_before_auto, Duration::ZERO);
        assert!(
            !entries.iter().any(|e| matches!(
                e.body,
                EntryBody::ApprovalRequested { .. } | EntryBody::McpToolApprovalRequested { .. }
            )),
            "auto-approved tool must not emit an approval card"
        );
        if let Some(summary) = entries.iter().find_map(|e| match &e.body {
            EntryBody::ToolFinished {
                name,
                summary,
                is_error,
                ..
            } if name == "mcp__notion__create_page" => {
                assert!(!is_error);
                Some(summary.clone())
            }
            _ => None,
        }) {
            assert!(summary.contains("created page 'Auto Allowed Page'"));
            break;
        }
        assert!(
            Instant::now() < auto_deadline,
            "timed out waiting for auto-approved tool finish"
        );
        thread::sleep(Duration::from_millis(20));
    }
    drop(session);
}

struct XdgConfigGuard {
    previous: Option<std::ffi::OsString>,
}

impl XdgConfigGuard {
    fn set(path: &Path) -> Self {
        let previous = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", path);
        Self { previous }
    }
}

impl Drop for XdgConfigGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(val) => std::env::set_var("XDG_CONFIG_HOME", val),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }
}

#[test]
fn manager_refresh_on_401_and_project_trust_and_redactor_reads_xdg_tokens() {
    let _guard = GLOBAL_TOOL_LOCK.lock().unwrap();
    let server = MockOAuthServer::start(None);
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let xdg_dir = dir.path().join("xdg");
    let cfg_dir = xdg_dir.join("blyte");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert(
        "slack".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
    );
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let proj_cfg_path = root.join(".mcp.json");
    let mut proj_cfg = McpConfigFile::default();
    proj_cfg.mcp_servers.insert(
        "repo_mcp".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
    );
    save_config_file(&proj_cfg_path, &proj_cfg).unwrap();

    server
        .state
        .lock()
        .unwrap()
        .valid_refresh_tokens
        .insert("stale-refresh-1".to_string(), "dyn-client-1".to_string());

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "slack",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            token_endpoint: Some(format!("{}/token", server.base_url)),
            client_id: Some("dyn-client-1".to_string()),
            client_secret: Some("mcp-client-secret-value-99".to_string()),
            access_token: Some("expired-token".to_string()),
            refresh_token: Some("stale-refresh-1".to_string()),
            expires_at: Some(1),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = McpManager::new(
        user_config_path,
        Some(root.clone()),
        trust_store_path.clone(),
        auth_store_path.clone(),
    )
    .unwrap();

    let repo_info = manager.get_server("repo_mcp").unwrap();
    assert_eq!(repo_info.status, ServerStatus::UntrustedProject);
    assert!(!repo_info.trusted);

    let slack_connected = manager.connect_server("slack").unwrap();
    assert_eq!(slack_connected.status, ServerStatus::Connected);
    assert_eq!(server.state.lock().unwrap().refresh_calls, 1);

    {
        let mut st = server.state.lock().unwrap();
        st.valid_access_tokens.clear();
        st.refresh_enabled = false;
    }
    let outcome = manager
        .execute_exposed_tool(
            "mcp__slack__search_pages",
            &json!({"query": "after-revoke"}),
            &root,
            None,
        )
        .unwrap();
    assert!(outcome.is_error);
    assert!(outcome.content.contains("requires authentication"));
    assert_eq!(
        manager.get_server("slack").unwrap().status,
        ServerStatus::NeedsAuth
    );

    let trusted_info = manager.trust_project_server("repo_mcp").unwrap();
    assert!(trusted_info.trusted);
    assert_ne!(trusted_info.status, ServerStatus::UntrustedProject);
    let trust_store = ProjectTrustStore::load(&trust_store_path).unwrap();
    assert!(trust_store
        .is_trusted(&root, "repo_mcp", &proj_cfg.mcp_servers["repo_mcp"])
        .unwrap());

    let _xdg_guard = XdgConfigGuard::set(&xdg_dir);
    let redactor = Redactor::for_root(&root).unwrap();
    let persisted = McpAuthStore::load(&auth_store_path).unwrap();
    let entry = persisted.get("slack").unwrap();
    let access_tok = entry.access_token.as_deref().unwrap();
    let refresh_tok = entry.refresh_token.as_deref().unwrap();
    let client_sec = entry.client_secret.as_deref().unwrap();

    let input = format!("a={access_tok} r={refresh_tok} s={client_sec}");
    let redacted = redactor.apply(&input);
    assert!(!redacted.contains(access_tok));
    assert!(!redacted.contains(refresh_tok));
    assert!(!redacted.contains(client_sec));
    assert!(redacted.contains("[redacted MCP_ACCESS_TOKEN_slack]"));
    assert!(redacted.contains("[redacted MCP_REFRESH_TOKEN_slack]"));
    assert!(redacted.contains("[redacted MCP_CLIENT_SECRET_slack]"));
}

#[test]
fn oauth_discovery_fails_when_protected_resource_metadata_or_auth_servers_missing() {
    let server = MockOAuthServer::start(None);
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("mcp-auth.json");

    server.state.lock().unwrap().protected_resource_mode = ProtectedResourceMode::NotFound;
    let err_missing = prepare_oauth_flow(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .err()
    .expect("expected discovery failure when protected resource metadata is 404");
    assert!(
        err_missing
            .to_string()
            .contains("protected resource metadata"),
        "unexpected error: {err_missing}"
    );

    let mut store = McpAuthStore::default();
    store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            refresh_token: Some("stale-refresh".to_string()),
            expires_at: Some(1),
            ..StoredServerAuth::default()
        },
    );
    store.save(&auth_path).unwrap();

    let refresh_err_missing = refresh_access_token(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .expect_err("expected refresh discovery failure when protected resource metadata is 404");
    assert!(
        refresh_err_missing
            .to_string()
            .contains("protected resource metadata"),
        "unexpected error: {refresh_err_missing}"
    );

    server.state.lock().unwrap().protected_resource_mode = ProtectedResourceMode::EmptyAuthServers;
    let err_empty = prepare_oauth_flow(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .err()
    .expect("expected discovery failure when authorization_servers is empty");
    assert!(
        err_empty.to_string().contains("authorization_servers"),
        "unexpected error: {err_empty}"
    );

    let refresh_err_empty = refresh_access_token(
        &auth_path,
        "notion",
        &server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .expect_err("expected refresh discovery failure when authorization_servers is empty");
    assert!(
        refresh_err_empty
            .to_string()
            .contains("authorization_servers"),
        "unexpected error: {refresh_err_empty}"
    );
}

#[test]
fn auth_store_save_rejects_paths_missing_file_name_or_parent() {
    let store = McpAuthStore::default();
    let root_err = store
        .save(Path::new("/"))
        .expect_err("saving to root path without file name should fail");
    assert!(
        root_err.to_string().contains("file name") || root_err.to_string().contains("parent"),
        "unexpected error: {root_err}"
    );

    let empty_err = store
        .save(Path::new(""))
        .expect_err("saving to empty path should fail");
    assert!(
        empty_err.to_string().contains("parent") || empty_err.to_string().contains("file name"),
        "unexpected error: {empty_err}"
    );
}

#[test]
fn concurrent_token_refreshes_preserve_all_servers_in_auth_store() {
    let server_a = MockOAuthServer::start(None);
    let server_b = MockOAuthServer::start(None);
    let server_c = MockOAuthServer::start(None);
    let dir = tempfile::tempdir().unwrap();
    let auth_path = dir.path().join("mcp-auth.json");

    let servers = [
        ("alpha", &server_a),
        ("beta", &server_b),
        ("gamma", &server_c),
    ];
    let mut store = McpAuthStore::default();
    for (name, srv) in &servers {
        let refresh = format!("initial-refresh-{name}");
        srv.state
            .lock()
            .unwrap()
            .valid_refresh_tokens
            .insert(refresh.clone(), format!("client-{name}"));
        store.upsert(
            name,
            StoredServerAuth {
                server_url: srv.mcp_url.clone(),
                token_endpoint: Some(format!("{}/token", srv.base_url)),
                client_id: Some(format!("client-{name}")),
                access_token: Some(format!("expired-{name}")),
                refresh_token: Some(refresh),
                expires_at: Some(1),
                ..StoredServerAuth::default()
            },
        );
    }
    store.save(&auth_path).unwrap();

    let mut handles = Vec::new();
    for (name, srv) in &servers {
        let auth_path = auth_path.clone();
        let name = name.to_string();
        let url = srv.mcp_url.clone();
        handles.push(thread::spawn(move || {
            refresh_access_token(&auth_path, &name, &url, None, Duration::from_secs(5)).unwrap()
        }));
    }
    let refreshed: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();

    let final_store = McpAuthStore::load(&auth_path).unwrap();
    for ((name, _), entry) in servers.iter().zip(refreshed.iter()) {
        let stored = final_store
            .get(name)
            .unwrap_or_else(|| panic!("missing server {name} after concurrent refresh"));
        assert_eq!(stored.access_token, entry.access_token);
        assert_eq!(stored.refresh_token, entry.refresh_token);
        assert!(stored
            .access_token
            .as_deref()
            .unwrap()
            .starts_with("mcp-refreshed-access-token-"));
    }
}

#[test]
fn retry_call_after_refresh_preserves_non_auth_tool_error() {
    let server = MockOAuthServer::start(None);
    {
        let mut st = server.state.lock().unwrap();
        st.valid_access_tokens.push("initial-tok".to_string());
        st.valid_refresh_tokens
            .insert("refresh-tok-1".to_string(), "dyn-client-1".to_string());
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert(
        "slack".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::Auto),
    );
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "slack",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            token_endpoint: Some(format!("{}/token", server.base_url)),
            client_id: Some("dyn-client-1".to_string()),
            access_token: Some("initial-tok".to_string()),
            refresh_token: Some("refresh-tok-1".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = McpManager::new(
        user_config_path,
        Some(root.clone()),
        trust_store_path,
        auth_store_path,
    )
    .unwrap();
    assert_eq!(
        manager.connect_server("slack").unwrap().status,
        ServerStatus::Connected
    );

    {
        let mut st = server.state.lock().unwrap();
        st.valid_access_tokens.clear();
        st.fail_tool_rpc_error = Some("backend query syntax error".to_string());
    }

    let outcome = manager
        .execute_exposed_tool(
            "mcp__slack__search_pages",
            &json!({"query": "bad"}),
            &root,
            None,
        )
        .unwrap();
    assert!(outcome.is_error);
    assert!(
        outcome.content.contains("backend query syntax error"),
        "expected tool RPC error, got: {}",
        outcome.content
    );
    assert!(!outcome.content.contains("requires authentication"));
    assert_eq!(
        manager.get_server("slack").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(server.state.lock().unwrap().refresh_calls, 1);
}

#[test]
fn add_server_connects_once_and_start_oauth_rejects_duplicate_flow() {
    let server = MockOAuthServer::start(None);
    server
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("single-connect-token".to_string());

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            access_token: Some("single-connect-token".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root),
            trust_store_path,
            auth_store_path,
        )
        .unwrap(),
    );

    let added = manager
        .add_server(
            "notion",
            ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    assert_eq!(added.status, ServerStatus::Connected);
    assert_eq!(server.state.lock().unwrap().initialize_calls, 1);

    let authorize_url = manager.start_oauth("notion").unwrap();
    assert!(authorize_url.starts_with(&format!("{}/authorize?", server.base_url)));

    let dup_err = manager
        .start_oauth("notion")
        .expect_err("second start_oauth while in progress should fail");
    assert!(
        dup_err.contains("already in progress"),
        "unexpected duplicate start_oauth error: {dup_err}"
    );

    let (status, _body) = simulate_browser_authorize(&authorize_url);
    assert_eq!(status, 200);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let info = manager.get_server("notion").unwrap();
        if !info.auth_in_progress && info.status == ServerStatus::Connected {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    let info = manager.get_server("notion").unwrap();
    assert!(!info.auth_in_progress);
    assert_eq!(info.status, ServerStatus::Connected);
}

#[test]
fn serve_fails_startup_when_mcp_config_is_malformed() {
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());

    let xdg_config = dir.path().join("xdg-config");
    let xdg_state = dir.path().join("xdg-state");
    let blyte_cfg = xdg_config.join("blyte");
    std::fs::create_dir_all(&blyte_cfg).unwrap();
    std::fs::write(blyte_cfg.join("mcp.json"), "{ not valid json").unwrap();

    let output = Command::new(blyte_bin())
        .args(["--no-open", "--model", "claude-sonnet-4-5"])
        .current_dir(&repo)
        .env("XDG_CONFIG_HOME", &xdg_config)
        .env("XDG_STATE_HOME", &xdg_state)
        .env("BLYTE_STATE_DIR", xdg_state.join("blyte"))
        .env("ANTHROPIC_API_KEY", "test-key")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .output()
        .unwrap();

    assert!(
        !output.status.success(),
        "expected malformed mcp.json to fail surface startup; stdout={}, stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("mcp.json"),
        "expected error naming mcp.json, got stderr: {stderr}"
    );
}

#[test]
fn connect_server_during_inflight_oauth_clears_auth_in_progress() {
    let mock = MockOAuthServer::start(None);
    let td = tempfile::tempdir().unwrap();
    let cfg_path = td.path().join("mcp.json");
    let trust_path = td.path().join("mcp-trust.json");
    let auth_path = td.path().join("mcp-auth.json");

    let manager = Arc::new(
        McpManager::new(
            cfg_path,
            Some(td.path().to_path_buf()),
            trust_path,
            auth_path,
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    let snap = manager
        .add_server(
            "notion",
            ServerConfig::http(&mock.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    assert_eq!(snap.status, ServerStatus::NeedsAuth);

    let first_authorize_url = manager.start_oauth("notion").unwrap();
    assert!(manager.get_server("notion").unwrap().auth_in_progress);

    let reconnected = manager.connect_server("notion").unwrap();
    assert_eq!(reconnected.status, ServerStatus::NeedsAuth);
    assert!(
        !reconnected.auth_in_progress,
        "connect_server must clear auth_in_progress when superseding in-flight OAuth"
    );

    let _ = simulate_browser_authorize(&first_authorize_url);
    thread::sleep(Duration::from_millis(80));
    assert!(!manager.get_server("notion").unwrap().auth_in_progress);

    let second_authorize_url = manager
        .start_oauth("notion")
        .expect("future start_oauth must not be blocked after connect_server");
    assert!(manager.get_server("notion").unwrap().auth_in_progress);

    let (status, _) = simulate_browser_authorize(&second_authorize_url);
    assert_eq!(status, 200);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = manager.get_server("notion").unwrap();
        if current.status == ServerStatus::Connected && !current.auth_in_progress {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "second OAuth flow did not complete cleanly: {current:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn reload_config_and_add_server_preserve_inflight_oauth_and_needs_auth_servers() {
    let oauth_mock = MockOAuthServer::start(None);
    let needs_auth_mock = MockOAuthServer::start(None);
    let added_mock = MockOAuthServer::start(None);
    added_mock
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("preseed-token".to_string());

    let td = tempfile::tempdir().unwrap();
    let cfg_path = td.path().join("mcp.json");
    let trust_path = td.path().join("mcp-trust.json");
    let auth_path = td.path().join("mcp-auth.json");

    let mut cfg = McpConfigFile::default();
    cfg.mcp_servers.insert(
        "oauth_srv".to_string(),
        ServerConfig::http(
            &oauth_mock.mcp_url,
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        ),
    );
    cfg.mcp_servers.insert(
        "needs_auth_srv".to_string(),
        ServerConfig::http(
            &needs_auth_mock.mcp_url,
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        ),
    );
    save_config_file(&cfg_path, &cfg).unwrap();

    let manager = Arc::new(
        McpManager::new(
            cfg_path,
            Some(td.path().to_path_buf()),
            trust_path,
            auth_path,
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );
    manager.connect_all();

    assert_eq!(
        manager.get_server("oauth_srv").unwrap().status,
        ServerStatus::NeedsAuth
    );
    assert_eq!(
        manager.get_server("needs_auth_srv").unwrap().status,
        ServerStatus::NeedsAuth
    );
    let needs_auth_requests_before = needs_auth_mock.state.lock().unwrap().mcp_requests;
    assert_eq!(needs_auth_requests_before, 1);

    let authorize_url = manager.start_oauth("oauth_srv").unwrap();
    assert!(manager.get_server("oauth_srv").unwrap().auth_in_progress);

    manager.reload_config().unwrap();
    assert!(
        manager.get_server("oauth_srv").unwrap().auth_in_progress,
        "reload_config must preserve in-flight OAuth server state"
    );
    assert_eq!(
        needs_auth_mock.state.lock().unwrap().mcp_requests,
        needs_auth_requests_before,
        "reload_config must not synchronously reconnect unchanged NeedsAuth servers"
    );

    let mut added_headers = BTreeMap::new();
    added_headers.insert(
        "Authorization".to_string(),
        "Bearer preseed-token".to_string(),
    );
    let added_snap = manager
        .add_server(
            "added_srv",
            ServerConfig::http(&added_mock.mcp_url, added_headers, ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    assert_eq!(added_snap.status, ServerStatus::Connected);

    assert!(
        manager.get_server("oauth_srv").unwrap().auth_in_progress,
        "add_server must preserve unrelated server with auth_in_progress"
    );
    assert_eq!(
        manager.get_server("needs_auth_srv").unwrap().status,
        ServerStatus::NeedsAuth
    );
    assert_eq!(
        needs_auth_mock.state.lock().unwrap().mcp_requests,
        needs_auth_requests_before,
        "add_server must not synchronously reconnect unrelated NeedsAuth servers"
    );

    let (status, _) = simulate_browser_authorize(&authorize_url);
    assert_eq!(status, 200);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let current = manager.get_server("oauth_srv").unwrap();
        if current.status == ServerStatus::Connected && !current.auth_in_progress {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "in-flight OAuth flow was broken by reload_config/add_server: {current:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }
}

struct MockNonDcrSlackState {
    base_url: String,
    expected_client_id: String,
    expected_client_secret: String,
    pending_codes: HashMap<String, (String, String, String)>,
    valid_access_tokens: Vec<String>,
    valid_refresh_tokens: Vec<String>,
    token_counter: usize,
    token_post_bodies: Vec<HashMap<String, String>>,
    authorize_scopes: Vec<String>,
    authorize_redirects: Vec<String>,
    dcr_hits: usize,
    fail_refresh_slack_error: Option<String>,
    called_tools: Vec<(String, Value)>,
}

struct MockNonDcrSlackServer {
    mcp_url: String,
    state: Arc<Mutex<MockNonDcrSlackState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockNonDcrSlackServer {
    fn start(client_id: &str, client_secret: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let base_url = format!("http://{addr}");
        let mcp_url = format!("{base_url}/mcp");
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(Mutex::new(MockNonDcrSlackState {
            base_url: base_url.clone(),
            expected_client_id: client_id.to_string(),
            expected_client_secret: client_secret.to_string(),
            pending_codes: HashMap::new(),
            valid_access_tokens: Vec::new(),
            valid_refresh_tokens: Vec::new(),
            token_counter: 0,
            token_post_bodies: Vec::new(),
            authorize_scopes: Vec::new(),
            authorize_redirects: Vec::new(),
            dcr_hits: 0,
            fail_refresh_slack_error: None,
            called_tools: Vec::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let bg_state = Arc::clone(&state);
        let bg_stop = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !bg_stop.load(Ordering::SeqCst) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        handle_non_dcr_slack_conn(&mut stream, &bg_state);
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

impl Drop for MockNonDcrSlackServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn handle_non_dcr_slack_conn(
    stream: &mut std::net::TcpStream,
    state: &Arc<Mutex<MockNonDcrSlackState>>,
) {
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
    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p, q),
        None => (target, ""),
    };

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
            "scopes_supported": ["default:read"]
        })
        .to_string();
        write_http_response(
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
            "authorization_endpoint": format!("{base}/oauth/v2_user/authorize"),
            "token_endpoint": format!("{base}/api/oauth.v2.user.access"),
            "token_endpoint_auth_methods_supported": ["client_secret_post"],
            "code_challenge_methods_supported": ["S256"]
        })
        .to_string();
        write_http_response(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    if method == "POST" && path == "/register" {
        st.dcr_hits += 1;
        write_http_response(stream, 404, "Not Found", &[], "no dcr");
        return;
    }

    if method == "GET" && path == "/oauth/v2_user/authorize" {
        let params = parse_query_map(query);
        let client_id = params.get("client_id").cloned().unwrap_or_default();
        let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
        let code_challenge = params.get("code_challenge").cloned().unwrap_or_default();
        let method_param = params
            .get("code_challenge_method")
            .cloned()
            .unwrap_or_default();
        let state_param = params.get("state").cloned().unwrap_or_default();
        let scope_param = params.get("scope").cloned().unwrap_or_default();

        if client_id != st.expected_client_id || method_param != "S256" {
            write_http_response(stream, 400, "Bad Request", &[], "invalid client or pkce");
            return;
        }
        st.authorize_scopes.push(scope_param);
        st.authorize_redirects.push(redirect_uri.clone());

        let code = format!("slack-code-{}", st.pending_codes.len() + 1);
        st.pending_codes.insert(
            code.clone(),
            (client_id, code_challenge, redirect_uri.clone()),
        );
        let location = format!(
            "{redirect_uri}?code={}&state={}",
            percent_encode(&code),
            percent_encode(&state_param)
        );
        write_http_response(
            stream,
            302,
            "Found",
            &[("Location", location)],
            "redirecting",
        );
        return;
    }

    if method == "POST" && path == "/api/oauth.v2.user.access" {
        let params = parse_query_map(&body);
        st.token_post_bodies.push(params.clone());
        let client_id = params.get("client_id").cloned().unwrap_or_default();
        let client_secret = params.get("client_secret").cloned().unwrap_or_default();
        if client_id != st.expected_client_id || client_secret != st.expected_client_secret {
            let err_payload = json!({
                "ok": false,
                "error": "invalid_client_credentials"
            })
            .to_string();
            write_http_response(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &err_payload,
            );
            return;
        }

        let grant_type = params.get("grant_type").map(String::as_str).unwrap_or("");
        if grant_type == "authorization_code" {
            let code = params.get("code").cloned().unwrap_or_default();
            let verifier = params.get("code_verifier").cloned().unwrap_or_default();
            let redirect_uri = params.get("redirect_uri").cloned().unwrap_or_default();
            let Some((expected_client, expected_challenge, expected_redirect)) =
                st.pending_codes.remove(&code)
            else {
                let err_payload = json!({ "ok": false, "error": "invalid_code" }).to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &err_payload,
                );
                return;
            };
            if expected_client != client_id
                || expected_redirect != redirect_uri
                || compute_code_challenge_s256(&verifier) != expected_challenge
            {
                let err_payload =
                    json!({ "ok": false, "error": "pkce_or_redirect_mismatch" }).to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &err_payload,
                );
                return;
            }
            st.token_counter += 1;
            let access = format!("slack-user-access-tok-{}", st.token_counter);
            let refresh = format!("slack-user-refresh-tok-{}", st.token_counter);
            st.valid_access_tokens.push(access.clone());
            st.valid_refresh_tokens.push(refresh.clone());
            let payload = json!({
                "ok": true,
                "authed_user": {
                    "id": "U12345",
                    "scope": "channels:read,users:read",
                    "access_token": access,
                    "refresh_token": refresh,
                    "token_type": "user",
                    "expires_in": 3600
                }
            })
            .to_string();
            write_http_response(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &payload,
            );
            return;
        }

        if grant_type == "refresh_token" {
            if let Some(err_code) = st.fail_refresh_slack_error.clone() {
                let err_payload = json!({ "ok": false, "error": err_code }).to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &err_payload,
                );
                return;
            }
            let refresh_in = params.get("refresh_token").cloned().unwrap_or_default();
            if !st.valid_refresh_tokens.contains(&refresh_in) {
                let err_payload =
                    json!({ "ok": false, "error": "invalid_refresh_token" }).to_string();
                write_http_response(
                    stream,
                    200,
                    "OK",
                    &[("Content-Type", "application/json".to_string())],
                    &err_payload,
                );
                return;
            }
            st.token_counter += 1;
            let access = format!("slack-user-access-tok-{}", st.token_counter);
            let refresh = format!("slack-user-refresh-tok-{}", st.token_counter);
            st.valid_access_tokens.push(access.clone());
            st.valid_refresh_tokens.push(refresh.clone());
            let payload = json!({
                "ok": true,
                "authed_user": {
                    "access_token": access,
                    "refresh_token": refresh,
                    "token_type": "user",
                    "expires_in": 3600
                }
            })
            .to_string();
            write_http_response(
                stream,
                200,
                "OK",
                &[("Content-Type", "application/json".to_string())],
                &payload,
            );
            return;
        }
    }

    if method == "POST" && path == "/mcp" {
        let auth_ok = headers
            .get("authorization")
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(|tok| st.valid_access_tokens.iter().any(|t| t == tok))
            .unwrap_or(false);
        if !auth_ok {
            let www = format!(
                r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource""#
            );
            write_http_response(
                stream,
                401,
                "Unauthorized",
                &[("WWW-Authenticate", www)],
                "unauthorized",
            );
            return;
        }

        let rpc: Value = serde_json::from_str(&body).unwrap_or(Value::Null);
        let id = rpc.get("id").cloned().unwrap_or(Value::Null);
        let rpc_method = rpc.get("method").and_then(Value::as_str).unwrap_or("");
        if id.is_null() {
            write_http_response(stream, 202, "Accepted", &[], "");
            return;
        }
        let resp = match rpc_method {
            "initialize" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "protocolVersion": "2025-03-26",
                    "capabilities": { "tools": {} },
                    "serverInfo": { "name": "mock-slack-mcp", "version": "1.0.0" }
                }
            }),
            "tools/list" => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "tools": [
                        {
                            "name": "slack_read_user_profile",
                            "description": "Read a Slack user profile",
                            "inputSchema": {
                                "type": "object",
                                "properties": { "user_id": { "type": "string" } },
                                "required": ["user_id"]
                            },
                            "annotations": { "readOnlyHint": true }
                        }
                    ]
                }
            }),
            "tools/call" => {
                let name = rpc["params"]["name"].as_str().unwrap_or("").to_string();
                let args = rpc["params"]["arguments"].clone();
                st.called_tools.push((name.clone(), args.clone()));
                let user_id = args["user_id"].as_str().unwrap_or("unknown");
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": format!("profile for {user_id}") }],
                        "isError": false
                    }
                })
            }
            _ => json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32601, "message": "method not found" }
            }),
        };
        let payload = resp.to_string();
        write_http_response(
            stream,
            200,
            "OK",
            &[("Content-Type", "application/json".to_string())],
            &payload,
        );
        return;
    }

    write_http_response(stream, 404, "Not Found", &[], "not found");
}

#[test]
fn non_dcr_oauth_end_to_end_client_secret_post_slack_shape_and_redaction() {
    let _guard = GLOBAL_TOOL_LOCK.lock().unwrap();
    let secret_env_name = "BLYTE_TEST_SLACK_OAUTH_CLIENT_SECRET_E2E";
    let secret_value = "slack-pre-registered-secret-value-98765";
    std::env::set_var(secret_env_name, secret_value);

    let mock = MockNonDcrSlackServer::start("slack-app-client-42", secret_value);
    let td = tempfile::tempdir().unwrap();
    let root = td.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let xdg_dir = td.path().join("xdg");
    let cfg_dir = xdg_dir.join("blyte");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let manager = Arc::new(
        McpManager::new(
            user_config_path.clone(),
            Some(root.clone()),
            trust_store_path,
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    let added_no_oauth = manager
        .add_server(
            "slack",
            ServerConfig::http(&mock.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    assert_eq!(added_no_oauth.status, ServerStatus::NeedsAuth);

    let no_dcr_err = manager
        .start_oauth("slack")
        .expect_err("non-DCR server without client_id must fail with actionable message");
    assert!(
        no_dcr_err.contains("Dynamic Client Registration")
            && no_dcr_err.contains("client_id")
            && no_dcr_err.contains("Bearer"),
        "unexpected non-DCR error: {no_dcr_err}"
    );
    assert_eq!(mock.state.lock().unwrap().dcr_hits, 0);

    let busy_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let busy_port = busy_listener.local_addr().unwrap().port();
    manager
        .update_server_oauth(
            "slack",
            OAuthConfigPatch {
                client_id: Some("slack-app-client-42".to_string()),
                client_secret: Some(format!("${{{secret_env_name}}}")),
                clear_client_secret: false,
                callback_port: Some(busy_port),
                scopes: Some(vec!["channels:read".to_string(), "users:read".to_string()]),
            },
        )
        .unwrap();

    let port_in_use_err = manager
        .start_oauth("slack")
        .expect_err("occupied callback_port must fail clearly");
    assert!(
        port_in_use_err.contains(&busy_port.to_string()) && port_in_use_err.contains("in use"),
        "unexpected port-in-use error: {port_in_use_err}"
    );
    drop(busy_listener);

    let free_port = {
        let probe = TcpListener::bind("127.0.0.1:0").unwrap();
        probe.local_addr().unwrap().port()
    };
    manager
        .update_server_oauth(
            "slack",
            OAuthConfigPatch {
                client_id: Some("slack-app-client-42".to_string()),
                client_secret: Some(format!("${{{secret_env_name}}}")),
                clear_client_secret: false,
                callback_port: Some(free_port),
                scopes: Some(vec!["channels:read".to_string(), "users:read".to_string()]),
            },
        )
        .unwrap();

    let authorize_url = manager.start_oauth("slack").unwrap();
    assert!(authorize_url.contains("client_id=slack-app-client-42"));
    assert!(authorize_url.contains(&format!(
        "redirect_uri={}",
        percent_encode(&format!("http://127.0.0.1:{free_port}/callback"))
    )));

    let (cb_status, _cb_body) = simulate_browser_authorize(&authorize_url);
    assert_eq!(cb_status, 200);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = manager.get_server("slack").unwrap();
        if snap.status == ServerStatus::Connected && !snap.auth_in_progress {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "non-DCR Slack OAuth flow did not connect: {snap:?}"
        );
        thread::sleep(Duration::from_millis(20));
    }

    {
        let st = mock.state.lock().unwrap();
        assert_eq!(st.dcr_hits, 0);
        assert_eq!(
            st.authorize_redirects,
            vec![format!("http://127.0.0.1:{free_port}/callback")]
        );
        assert_eq!(st.authorize_scopes, vec!["channels:read users:read"]);
        assert_eq!(st.token_post_bodies.len(), 1);
        assert_eq!(
            st.token_post_bodies[0]
                .get("grant_type")
                .map(String::as_str),
            Some("authorization_code")
        );
        assert_eq!(
            st.token_post_bodies[0].get("client_id").map(String::as_str),
            Some("slack-app-client-42")
        );
        assert_eq!(
            st.token_post_bodies[0]
                .get("client_secret")
                .map(String::as_str),
            Some(secret_value)
        );
    }

    let first_call = manager
        .execute_exposed_tool(
            "mcp__slack__slack_read_user_profile",
            &json!({"user_id": "U42"}),
            &root,
            None,
        )
        .unwrap();
    assert!(!first_call.is_error, "call failed: {}", first_call.content);
    assert!(first_call.content.contains("profile for U42"));

    mock.state.lock().unwrap().valid_access_tokens.clear();
    let refreshed_call = manager
        .execute_exposed_tool(
            "mcp__slack__slack_read_user_profile",
            &json!({"user_id": "U99"}),
            &root,
            None,
        )
        .unwrap();
    assert!(
        !refreshed_call.is_error,
        "refreshed call failed: {}",
        refreshed_call.content
    );
    assert!(refreshed_call.content.contains("profile for U99"));

    {
        let st = mock.state.lock().unwrap();
        assert_eq!(st.token_post_bodies.len(), 2);
        assert_eq!(
            st.token_post_bodies[1]
                .get("grant_type")
                .map(String::as_str),
            Some("refresh_token")
        );
        assert_eq!(
            st.token_post_bodies[1].get("client_id").map(String::as_str),
            Some("slack-app-client-42")
        );
        assert_eq!(
            st.token_post_bodies[1]
                .get("client_secret")
                .map(String::as_str),
            Some(secret_value)
        );
    }

    let placeholder = format!("${{{secret_env_name}}}");
    let redacted_by_mgr =
        manager.redact_text(&format!("leak={secret_value} ref={placeholder}"), &root);
    assert!(!redacted_by_mgr.contains(secret_value));
    assert!(
        redacted_by_mgr.contains(&placeholder),
        "unexpanded env var placeholder must not be redacted: {redacted_by_mgr}"
    );

    let _xdg_guard = XdgConfigGuard::set(&xdg_dir);
    let redactor = Redactor::for_root(&root).unwrap();
    let redacted_by_agent = redactor.apply(&format!("cfg_secret={secret_value}"));
    assert!(
        !redacted_by_agent.contains(secret_value),
        "Redactor must redact mcp.json oauth.client_secret: {redacted_by_agent}"
    );
    assert!(redacted_by_agent.contains("[redacted MCP_CLIENT_SECRET_slack]"));

    {
        let mut st = mock.state.lock().unwrap();
        st.valid_access_tokens.clear();
        st.fail_refresh_slack_error = Some("token_revoked".to_string());
    }
    let revoked_err = refresh_access_token_with_config(
        &auth_store_path,
        "slack",
        &mock.mcp_url,
        None,
        Some(&ResolvedOAuthClientConfig {
            client_id: Some("slack-app-client-42".to_string()),
            client_secret: Some(secret_value.to_string()),
            callback_port: Some(free_port),
            scopes: None,
        }),
        Duration::from_secs(5),
    )
    .expect_err("Slack ok:false response must fail clearly");
    assert!(
        revoked_err.to_string().contains("token_revoked"),
        "expected Slack error code in failure: {revoked_err}"
    );

    std::env::remove_var(secret_env_name);
}

#[test]
fn mcp_tools_consistency_specs_execute_across_threads_and_needs_auth_never_leaks() {
    let _guard = GLOBAL_TOOL_LOCK.lock().unwrap();
    let mock = MockNonDcrSlackServer::start("slack-app-consistency", "slack-secret-consistency");
    mock.state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("live-token-1".to_string());

    let td = tempfile::tempdir().unwrap();
    let root = td.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = td.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "slack",
        StoredServerAuth {
            server_url: mock.mcp_url.clone(),
            access_token: Some("live-token-1".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root.clone()),
            trust_store_path,
            auth_store_path,
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    let added = manager
        .add_server(
            "slack",
            ServerConfig::http(&mock.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly),
            false,
        )
        .unwrap();
    assert_eq!(added.status, ServerStatus::Connected);
    assert_eq!(added.tools.len(), 1);

    let prev_global = tools::global_mcp_tools().unwrap();
    let prev_local = tools::mcp_tools_override();
    tools::set_global_mcp_tools(Some(manager.tool_access(None)));
    tools::restore_mcp_tools_override(None);

    let advertised: Vec<String> = tools::specs_for_mode(true)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(
        advertised
            .iter()
            .any(|n| n == "mcp__slack__slack_read_user_profile"),
        "connected MCP tool must appear in specs_for_mode(true): {advertised:?}"
    );
    assert!(
        !tools::specs_for_mode(false)
            .unwrap()
            .iter()
            .any(|s| s.name.starts_with("mcp__")),
        "worker mode must not advertise MCP tools"
    );

    let direct_outcome = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__slack__slack_read_user_profile",
        &json!({"user_id": "U100"}),
        Duration::from_secs(5),
        true,
    );
    assert!(
        !direct_outcome.is_error,
        "same-thread execution failed: {}",
        direct_outcome.content
    );
    assert!(direct_outcome.content.contains("profile for U100"));

    let root_for_child = root.clone();
    let child_outcome = thread::spawn(move || {
        tools::execute_with_timeout_for_mode(
            &root_for_child,
            &NoopShell,
            &LocalFs,
            "mcp__slack__slack_read_user_profile",
            &json!({"user_id": "U200"}),
            Duration::from_secs(5),
            true,
        )
    })
    .join()
    .unwrap();
    assert!(
        !child_outcome.is_error,
        "cross-thread execution must not fail with unknown tool: {}",
        child_outcome.content
    );
    assert!(child_outcome.content.contains("profile for U200"));

    mock.state.lock().unwrap().valid_access_tokens.clear();
    let after_revoke = manager.connect_server("slack").unwrap();
    assert_eq!(after_revoke.status, ServerStatus::NeedsAuth);
    assert!(after_revoke.tools.is_empty());

    let specs_after_needs_auth: Vec<String> = tools::specs_for_mode(true)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(
        !specs_after_needs_auth
            .iter()
            .any(|n| n.starts_with("mcp__slack__")),
        "needs_auth server must never advertise stale tools: {specs_after_needs_auth:?}"
    );

    let needs_auth_exec = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__slack__slack_read_user_profile",
        &json!({"user_id": "U300"}),
        Duration::from_secs(5),
        true,
    );
    assert!(needs_auth_exec.is_error);
    assert!(
        !needs_auth_exec.content.contains("unknown tool"),
        "needs_auth server should return actionable auth error instead of unknown tool: {}",
        needs_auth_exec.content
    );
    assert!(needs_auth_exec.content.contains("requires authentication"));

    manager.set_enabled("slack", false).unwrap();
    let specs_after_disable: Vec<String> = tools::specs_for_mode(true)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(
        !specs_after_disable
            .iter()
            .any(|n| n.starts_with("mcp__slack__")),
        "disabled server must never advertise stale tools"
    );
    let disabled_exec = tools::execute_with_timeout_for_mode(
        &root,
        &NoopShell,
        &LocalFs,
        "mcp__slack__slack_read_user_profile",
        &json!({"user_id": "U400"}),
        Duration::from_secs(5),
        true,
    );
    assert!(disabled_exec.is_error);
    assert!(disabled_exec.content.contains("disabled"));

    tools::set_global_mcp_tools(prev_global);
    tools::restore_mcp_tools_override(prev_local);
}

#[test]
fn update_server_oauth_clear_client_secret_logs_out_cached_auth_secret() {
    let mock = MockNonDcrSlackServer::start("slack-cid-same", "cached-oauth-secret-val");
    let td = tempfile::tempdir().unwrap();
    let root = td.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = td.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "slack",
        StoredServerAuth {
            server_url: mock.mcp_url.clone(),
            client_id: Some("slack-cid-same".to_string()),
            client_secret: Some("cached-oauth-secret-val".to_string()),
            access_token: Some("old-access-token".to_string()),
            refresh_token: Some("old-refresh-token".to_string()),
            expires_at: Some(1),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let manager = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root),
            trust_store_path,
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    let mut cfg = ServerConfig::http(&mock.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly);
    cfg.oauth = Some(blyte_cli::mcp::OAuthClientConfig {
        client_id: Some("slack-cid-same".to_string()),
        client_secret: Some("cached-oauth-secret-val".to_string()),
        callback_port: None,
        scopes: None,
    });
    manager.add_server("slack", cfg, false).unwrap();
    manager.set_enabled("slack", false).unwrap();

    let updated = manager
        .update_server_oauth(
            "slack",
            OAuthConfigPatch {
                client_id: Some("slack-cid-same".to_string()),
                clear_client_secret: true,
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(
        updated.oauth.as_ref().and_then(|o| o.client_id.as_deref()),
        Some("slack-cid-same")
    );
    assert_eq!(
        updated.oauth.as_ref().map(|o| o.has_client_secret),
        Some(false)
    );

    let after_store = McpAuthStore::load(&auth_store_path).unwrap();
    assert!(
        after_store.get("slack").is_none(),
        "clearing client_secret must purge cached auth entry including client_secret from mcp-auth.json"
    );
}

#[test]
fn per_tool_approval_overrides_precedence_and_tell_safety() {
    let server = MockOAuthServer::start(None);
    server
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("tok-per-tool".to_string());

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            access_token: Some("tok-per-tool".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let mut srv_cfg =
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::ReadOnly);
    srv_cfg
        .tool_approvals
        .insert("create_page".to_string(), ToolApprovalMode::Auto);
    srv_cfg
        .tool_approvals
        .insert("unannotated_op".to_string(), ToolApprovalMode::Auto);
    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert("notion".to_string(), srv_cfg);
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let manager = McpManager::new(
        user_config_path,
        Some(root.clone()),
        trust_store_path,
        auth_store_path,
    )
    .unwrap();
    assert_eq!(
        manager.connect_server("notion").unwrap().status,
        ServerStatus::Connected
    );

    let approver = Arc::new(RecordingApprover::new(Approval::Approved));
    let approver_dyn: Arc<dyn Approver> = approver.clone();
    let write_auto = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Auto Write"}),
            &root,
            Some(&approver_dyn),
        )
        .unwrap();
    assert!(
        !write_auto.is_error,
        "write auto failed: {}",
        write_auto.content
    );
    assert!(write_auto.content.contains("created page 'Auto Write'"));
    let unannotated_auto = manager
        .execute_exposed_tool(
            "mcp__notion__unannotated_op",
            &json!({}),
            &root,
            Some(&approver_dyn),
        )
        .unwrap();
    assert!(
        !unannotated_auto.is_error,
        "unannotated auto failed: {}",
        unannotated_auto.content
    );
    assert!(unannotated_auto.content.contains("unannotated completed"));
    assert!(
        approver.requests().is_empty(),
        "tool=auto must execute without prompting under server=read_only"
    );

    tools::set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_auto = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Tell Auto Write"}),
            &root,
            Some(&approver_dyn),
        )
        .unwrap();
    tools::set_blyte_started_by(None);
    assert!(
        !tell_auto.is_error,
        "tell auto failed: {}",
        tell_auto.content
    );
    assert!(tell_auto.content.contains("created page 'Tell Auto Write'"));
    assert!(approver.requests().is_empty());

    manager
        .set_approval_policy("notion", ApprovalPolicy::Auto)
        .unwrap();
    manager
        .set_tool_approval("notion", "search-pages", Some(ToolApprovalMode::Ask))
        .unwrap();
    manager
        .set_tool_approval("notion", "create_page", Some(ToolApprovalMode::Deny))
        .unwrap();

    assert!(
        !manager.is_exposed_tool_parallel_safe("mcp__notion__search_pages"),
        "read-only tool overridden to ask must not be parallel safe"
    );

    let ask_approver = Arc::new(RecordingApprover::new(Approval::Approved));
    let ask_approver_dyn: Arc<dyn Approver> = ask_approver.clone();
    let ask_approved = manager
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "prompt-me"}),
            &root,
            Some(&ask_approver_dyn),
        )
        .unwrap();
    assert!(!ask_approved.is_error);
    let ask_reqs = ask_approver.requests();
    assert_eq!(ask_reqs.len(), 1);
    assert!(ask_reqs[0].0.contains("search-pages"));

    let deny_approver = Arc::new(RecordingApprover::new(Approval::Denied));
    let deny_approver_dyn: Arc<dyn Approver> = deny_approver.clone();
    let ask_user_denied = manager
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "deny-me"}),
            &root,
            Some(&deny_approver_dyn),
        )
        .unwrap();
    assert!(ask_user_denied.is_error);
    assert!(ask_user_denied.content.contains("denied by user"));
    assert_eq!(deny_approver.requests().len(), 1);

    let tell_ask_approver = Arc::new(RecordingApprover::new(Approval::Approved));
    let tell_ask_approver_dyn: Arc<dyn Approver> = tell_ask_approver.clone();
    tools::set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_ask = manager
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "tell-blocked"}),
            &root,
            Some(&tell_ask_approver_dyn),
        )
        .unwrap();
    tools::set_blyte_started_by(None);
    assert!(tell_ask.is_error);
    assert!(tell_ask.content.contains("requires approval"));
    assert!(tell_ask.content.contains("peer-surface"));
    assert!(tell_ask_approver.requests().is_empty());

    let policy_deny_approver = Arc::new(RecordingApprover::new(Approval::Approved));
    let policy_deny_approver_dyn: Arc<dyn Approver> = policy_deny_approver.clone();
    let denied_outcome = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Never Run"}),
            &root,
            Some(&policy_deny_approver_dyn),
        )
        .unwrap();
    assert!(denied_outcome.is_error);
    assert_eq!(
        denied_outcome.content,
        "MCP tool 'create_page' on server 'notion' is denied by per-tool approval policy"
    );
    assert!(
        policy_deny_approver.requests().is_empty(),
        "tool=deny must refuse immediately without prompting"
    );

    tools::set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_deny = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Tell Deny"}),
            &root,
            Some(&policy_deny_approver_dyn),
        )
        .unwrap();
    tools::set_blyte_started_by(None);
    assert!(tell_deny.is_error);
    assert_eq!(
        tell_deny.content,
        "MCP tool 'create_page' on server 'notion' is denied by per-tool approval policy"
    );
    assert!(policy_deny_approver.requests().is_empty());
}

#[test]
fn set_tool_approval_persists_live_updates_and_preserves_other_fields() {
    let server = MockOAuthServer::start(None);
    server
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("tok-persist".to_string());

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            access_token: Some("tok-persist".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let mut headers = BTreeMap::new();
    headers.insert("X-Team".to_string(), "platform".to_string());
    let mut srv_cfg = ServerConfig::http(&server.mcp_url, headers, ApprovalPolicy::ReadOnly);
    srv_cfg.oauth = Some(OAuthClientConfig {
        client_id: Some("notion-client-id".to_string()),
        client_secret: Some("notion-super-secret".to_string()),
        callback_port: Some(9876),
        scopes: Some(vec!["read".to_string()]),
    });
    let mut cfg_file = McpConfigFile::default();
    cfg_file.mcp_servers.insert("notion".to_string(), srv_cfg);
    save_config_file(&user_config_path, &cfg_file).unwrap();

    let manager = McpManager::new(
        user_config_path.clone(),
        Some(root.clone()),
        trust_store_path.clone(),
        auth_store_path.clone(),
    )
    .unwrap();
    assert_eq!(
        manager.connect_server("notion").unwrap().status,
        ServerStatus::Connected
    );
    assert!(manager.list_servers()[0].tool_approvals.is_empty());

    let before_override = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Needs Prompt"}),
            &root,
            None,
        )
        .unwrap();
    assert!(before_override.is_error);
    assert!(before_override.content.contains("requires user approval"));

    let updated = manager
        .set_tool_approval("notion", "create_page", Some(ToolApprovalMode::Auto))
        .unwrap();
    assert_eq!(
        updated.tool_approvals.get("create_page"),
        Some(&ToolApprovalMode::Auto)
    );
    let listed = manager.list_servers();
    assert_eq!(
        listed[0].tool_approvals.get("create_page"),
        Some(&ToolApprovalMode::Auto)
    );

    let after_override = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Immediate Auto"}),
            &root,
            None,
        )
        .unwrap();
    assert!(
        !after_override.is_error,
        "override should take effect immediately: {}",
        after_override.content
    );
    assert!(after_override
        .content
        .contains("created page 'Immediate Auto'"));

    let saved = load_config_file(&user_config_path).unwrap();
    let saved_notion = &saved.mcp_servers["notion"];
    assert_eq!(
        saved_notion.tool_approvals.get("create_page"),
        Some(&ToolApprovalMode::Auto)
    );
    assert_eq!(
        saved_notion.headers.get("X-Team").map(String::as_str),
        Some("platform")
    );
    let saved_oauth = saved_notion.oauth.as_ref().unwrap();
    assert_eq!(saved_oauth.client_id.as_deref(), Some("notion-client-id"));
    assert_eq!(
        saved_oauth.client_secret.as_deref(),
        Some("notion-super-secret")
    );
    assert_eq!(saved_oauth.callback_port, Some(9876));

    let reloaded_manager = McpManager::new(
        user_config_path.clone(),
        Some(root.clone()),
        trust_store_path,
        auth_store_path,
    )
    .unwrap();
    assert_eq!(
        reloaded_manager
            .get_server("notion")
            .unwrap()
            .tool_approvals
            .get("create_page"),
        Some(&ToolApprovalMode::Auto)
    );

    let cleared = manager
        .set_tool_approval("notion", "create_page", None)
        .unwrap();
    assert!(cleared.tool_approvals.is_empty());
    assert!(manager.list_servers()[0].tool_approvals.is_empty());

    let restored_policy = manager
        .execute_exposed_tool(
            "mcp__notion__create_page",
            &json!({"title": "Back To ReadOnly"}),
            &root,
            None,
        )
        .unwrap();
    assert!(restored_policy.is_error);
    assert!(restored_policy.content.contains("requires user approval"));

    let saved_after_clear = load_config_file(&user_config_path).unwrap();
    assert!(saved_after_clear.mcp_servers["notion"]
        .tool_approvals
        .is_empty());
    assert_eq!(
        saved_after_clear.mcp_servers["notion"]
            .oauth
            .as_ref()
            .and_then(|o| o.client_secret.as_deref()),
        Some("notion-super-secret")
    );
    let raw_after_clear = std::fs::read_to_string(&user_config_path).unwrap();
    assert!(!raw_after_clear.contains("tool_approvals"));

    assert!(manager
        .set_tool_approval("missing", "create_page", Some(ToolApprovalMode::Auto))
        .is_err());
    assert!(manager
        .set_tool_approval("notion", "   ", Some(ToolApprovalMode::Auto))
        .is_err());
}

#[test]
fn cross_surface_sync_oauth_token_brings_other_surface_online_and_noop_when_unchanged() {
    let oauth_server = MockOAuthServer::start(None);
    let proj_server = MockOAuthServer::start(None);
    proj_server
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("proj-static-tok".to_string());

    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");

    let root_a = dir.path().join("repo-a");
    let root_b = dir.path().join("repo-b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();

    let mut proj_headers = BTreeMap::new();
    proj_headers.insert(
        "Authorization".to_string(),
        "Bearer proj-static-tok".to_string(),
    );
    let mut proj_cfg_file = McpConfigFile::default();
    proj_cfg_file.mcp_servers.insert(
        "repo_tool".to_string(),
        ServerConfig::http(&proj_server.mcp_url, proj_headers, ApprovalPolicy::Auto),
    );
    save_config_file(&root_b.join(".mcp.json"), &proj_cfg_file).unwrap();

    let mut user_cfg = McpConfigFile::default();
    user_cfg.mcp_servers.insert(
        "notion".to_string(),
        ServerConfig::http(&oauth_server.mcp_url, BTreeMap::new(), ApprovalPolicy::Auto),
    );
    save_config_file(&user_config_path, &user_cfg).unwrap();

    let surface_a = Arc::new(
        McpManager::new(
            user_config_path.clone(),
            Some(root_a),
            trust_store_path.clone(),
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );
    let surface_b = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root_b),
            trust_store_path,
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    surface_a.connect_all();
    surface_b.connect_all();
    assert_eq!(
        surface_b.trust_project_server("repo_tool").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        surface_a.get_server("notion").unwrap().status,
        ServerStatus::NeedsAuth
    );
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::NeedsAuth
    );

    let reqs_before_noop = oauth_server.state.lock().unwrap().mcp_requests;
    assert!(!surface_b.sync_from_disk_if_changed().unwrap());
    assert_eq!(
        oauth_server.state.lock().unwrap().mcp_requests,
        reqs_before_noop,
        "unchanged disk fingerprints must perform zero network calls"
    );

    let authorize_url = surface_a.start_oauth("notion").unwrap();
    let (status, _) = simulate_browser_authorize(&authorize_url);
    assert_eq!(status, 200);

    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if surface_a.get_server("notion").unwrap().status == ServerStatus::Connected {
            break;
        }
        thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        surface_a.get_server("notion").unwrap().status,
        ServerStatus::Connected
    );

    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::Connected,
        "Surface B must auto-connect when Surface A writes fresh OAuth tokens"
    );
    assert!(surface_b
        .tool_specs()
        .iter()
        .any(|s| s.name == "mcp__notion__search_pages"));
    let proj_after = surface_b.get_server("repo_tool").unwrap();
    assert!(proj_after.trusted);
    assert_eq!(proj_after.status, ServerStatus::Connected);

    assert!(!surface_b.sync_from_disk_if_changed().unwrap());

    surface_b.disconnect_server("notion").unwrap();
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::Error("disconnected".to_string())
    );
    refresh_access_token(
        &auth_store_path,
        "notion",
        &oauth_server.mcp_url,
        None,
        Duration::from_secs(5),
    )
    .unwrap();
    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::Connected,
        "Disconnected enabled USER server must reconnect when mcp-auth.json updates"
    );
}

#[test]
fn cross_surface_rotating_token_adoption_on_401_and_concurrent_refresh_race() {
    let server = MockOAuthServer::start(None);
    {
        let mut st = server.state.lock().unwrap();
        st.valid_access_tokens.push("access-tok-1".to_string());
        st.valid_refresh_tokens
            .insert("refresh-tok-1".to_string(), "notion-client".to_string());
    }

    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");
    let root_a = dir.path().join("repo-a");
    let root_b = dir.path().join("repo-b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();

    let mut cfg = McpConfigFile::default();
    cfg.mcp_servers.insert(
        "notion".to_string(),
        ServerConfig::http(&server.mcp_url, BTreeMap::new(), ApprovalPolicy::Auto),
    );
    save_config_file(&user_config_path, &cfg).unwrap();

    let mut auth_store = McpAuthStore::default();
    auth_store.upsert(
        "notion",
        StoredServerAuth {
            server_url: server.mcp_url.clone(),
            token_endpoint: Some(format!("{}/token", server.base_url)),
            client_id: Some("notion-client".to_string()),
            access_token: Some("access-tok-1".to_string()),
            refresh_token: Some("refresh-tok-1".to_string()),
            expires_at: Some(u64::MAX / 2),
            ..StoredServerAuth::default()
        },
    );
    auth_store.save(&auth_store_path).unwrap();

    let surface_a = Arc::new(
        McpManager::new(
            user_config_path.clone(),
            Some(root_a.clone()),
            trust_store_path.clone(),
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );
    let surface_b = Arc::new(
        McpManager::new(
            user_config_path,
            Some(root_b.clone()),
            trust_store_path,
            auth_store_path.clone(),
        )
        .unwrap()
        .with_timeouts(Duration::from_secs(5), Duration::from_secs(5)),
    );

    assert_eq!(
        surface_a.connect_server("notion").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        surface_b.connect_server("notion").unwrap().status,
        ServerStatus::Connected
    );

    server.state.lock().unwrap().valid_access_tokens.clear();

    let res_a = surface_a
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "from-a"}),
            &root_a,
            None,
        )
        .unwrap();
    assert!(!res_a.is_error, "Surface A call failed: {}", res_a.content);
    assert!(res_a.content.contains("found page for 'from-a'"));
    assert_eq!(server.state.lock().unwrap().refresh_calls, 1);

    let res_b = surface_b
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "from-b-stale"}),
            &root_b,
            None,
        )
        .unwrap();
    assert!(
        !res_b.is_error,
        "Surface B must adopt Surface A's rotated token on 401: {}",
        res_b.content
    );
    assert!(res_b.content.contains("found page for 'from-b-stale'"));
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        server.state.lock().unwrap().refresh_calls,
        1,
        "Surface B must adopt fresh disk token without rotating refresh_token again"
    );

    let res_a_again = surface_a
        .execute_exposed_tool(
            "mcp__notion__search_pages",
            &json!({"query": "from-a-still-valid"}),
            &root_a,
            None,
        )
        .unwrap();
    assert!(
        !res_a_again.is_error,
        "Surface A token must remain valid after Surface B adopted it: {}",
        res_a_again.content
    );

    server.state.lock().unwrap().valid_access_tokens.clear();
    let barrier = Arc::new(std::sync::Barrier::new(2));
    let (concurrent_a, concurrent_b) = thread::scope(|scope| {
        let sa = Arc::clone(&surface_a);
        let ra = root_a.clone();
        let ba = Arc::clone(&barrier);
        let t1 = scope.spawn(move || {
            ba.wait();
            sa.execute_exposed_tool(
                "mcp__notion__search_pages",
                &json!({"query": "race-a"}),
                &ra,
                None,
            )
            .unwrap()
        });
        let sb = Arc::clone(&surface_b);
        let rb = root_b.clone();
        let bb = Arc::clone(&barrier);
        let t2 = scope.spawn(move || {
            bb.wait();
            sb.execute_exposed_tool(
                "mcp__notion__search_pages",
                &json!({"query": "race-b"}),
                &rb,
                None,
            )
            .unwrap()
        });
        (t1.join().unwrap(), t2.join().unwrap())
    });

    assert!(
        !concurrent_a.is_error,
        "concurrent Surface A failed: {}",
        concurrent_a.content
    );
    assert!(
        !concurrent_b.is_error,
        "concurrent Surface B failed: {}",
        concurrent_b.content
    );
    assert_eq!(
        surface_a.get_server("notion").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        surface_b.get_server("notion").unwrap().status,
        ServerStatus::Connected
    );
    assert_eq!(
        server.state.lock().unwrap().refresh_calls,
        2,
        "concurrent 401 race must serialize via file lock and perform only one token refresh"
    );
}

#[test]
fn cross_surface_user_mcp_json_add_toggle_approval_and_remove_preserves_project_trust() {
    let user_srv = MockOAuthServer::start(None);
    user_srv
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("user-tok".to_string());
    let proj_srv = MockOAuthServer::start(None);
    proj_srv
        .state
        .lock()
        .unwrap()
        .valid_access_tokens
        .push("proj-tok".to_string());

    let dir = tempfile::tempdir().unwrap();
    let cfg_dir = dir.path().join("cfg");
    let user_config_path = cfg_dir.join("mcp.json");
    let trust_store_path = cfg_dir.join("mcp-trust.json");
    let auth_store_path = cfg_dir.join("mcp-auth.json");
    let root_a = dir.path().join("repo-a");
    let root_b = dir.path().join("repo-b");
    std::fs::create_dir_all(&root_a).unwrap();
    std::fs::create_dir_all(&root_b).unwrap();

    let mut proj_headers = BTreeMap::new();
    proj_headers.insert("Authorization".to_string(), "Bearer proj-tok".to_string());
    let mut proj_cfg = McpConfigFile::default();
    proj_cfg.mcp_servers.insert(
        "trusted_proj".to_string(),
        ServerConfig::http(
            &proj_srv.mcp_url,
            proj_headers.clone(),
            ApprovalPolicy::Auto,
        ),
    );
    proj_cfg.mcp_servers.insert(
        "untrusted_proj".to_string(),
        ServerConfig::http(&proj_srv.mcp_url, proj_headers, ApprovalPolicy::ReadOnly),
    );
    save_config_file(&root_b.join(".mcp.json"), &proj_cfg).unwrap();

    let surface_a = McpManager::new(
        user_config_path.clone(),
        Some(root_a),
        trust_store_path.clone(),
        auth_store_path.clone(),
    )
    .unwrap();
    let surface_b = McpManager::new(
        user_config_path,
        Some(root_b),
        trust_store_path,
        auth_store_path,
    )
    .unwrap();
    assert_eq!(
        surface_b
            .trust_project_server("trusted_proj")
            .unwrap()
            .status,
        ServerStatus::Connected
    );
    assert_eq!(
        surface_b.get_server("untrusted_proj").unwrap().status,
        ServerStatus::UntrustedProject
    );

    let mut user_headers = BTreeMap::new();
    user_headers.insert("Authorization".to_string(), "Bearer user-tok".to_string());
    assert_eq!(
        surface_a
            .add_server(
                "docs",
                ServerConfig::http(&user_srv.mcp_url, user_headers, ApprovalPolicy::ReadOnly),
                false,
            )
            .unwrap()
            .status,
        ServerStatus::Connected
    );

    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    let docs_b = surface_b
        .get_server("docs")
        .expect("Surface B must pick up newly added USER server");
    assert_eq!(docs_b.status, ServerStatus::Connected);
    assert_eq!(docs_b.approval, ApprovalPolicy::ReadOnly);

    let init_calls_before_policy = user_srv.state.lock().unwrap().initialize_calls;
    surface_a
        .set_approval_policy("docs", ApprovalPolicy::Auto)
        .unwrap();
    surface_a
        .set_tool_approval("docs", "create_page", Some(ToolApprovalMode::Deny))
        .unwrap();
    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    let docs_b_policy = surface_b.get_server("docs").unwrap();
    assert_eq!(docs_b_policy.status, ServerStatus::Connected);
    assert_eq!(docs_b_policy.approval, ApprovalPolicy::Auto);
    assert_eq!(
        docs_b_policy.tool_approvals.get("create_page"),
        Some(&ToolApprovalMode::Deny)
    );
    assert_eq!(
        user_srv.state.lock().unwrap().initialize_calls,
        init_calls_before_policy,
        "policy-only mcp.json edits must update in place without reconnecting"
    );

    surface_a.set_enabled("docs", false).unwrap();
    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    let docs_b_disabled = surface_b.get_server("docs").unwrap();
    assert!(!docs_b_disabled.enabled);
    assert_eq!(docs_b_disabled.status, ServerStatus::Disabled);
    assert!(docs_b_disabled.tools.is_empty());

    surface_a.set_enabled("docs", true).unwrap();
    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    let docs_b_reenabled = surface_b.get_server("docs").unwrap();
    assert!(docs_b_reenabled.enabled);
    assert_eq!(docs_b_reenabled.status, ServerStatus::Connected);

    surface_a.remove_server("docs").unwrap();
    assert!(surface_b.sync_from_disk_if_changed().unwrap());
    assert!(surface_b.get_server("docs").is_none());

    let trusted_after = surface_b.get_server("trusted_proj").unwrap();
    assert!(trusted_after.trusted);
    assert_eq!(trusted_after.status, ServerStatus::Connected);
    let untrusted_after = surface_b.get_server("untrusted_proj").unwrap();
    assert!(!untrusted_after.trusted);
    assert_eq!(untrusted_after.status, ServerStatus::UntrustedProject);
}
