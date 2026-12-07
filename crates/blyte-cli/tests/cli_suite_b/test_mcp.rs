use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use blyte_cli::mcp::{
    add_user_server, expand_env_vars, load_config_file, load_configured_servers,
    project_config_path, remove_user_server, save_config_file, ApprovalPolicy, ContentBlock,
    EnvLookup, McpClient, McpConfigError, McpConfigFile, McpError, McpTransport, ProjectTrustStore,
    ServerConfig, ServerSource, ServerTransport, StreamableHttpTransport, ToolApprovalMode,
    ToolCallResult, TransportKind, DEFAULT_TIMEOUT, DEFAULT_TOOL_CALL_TIMEOUT,
};
use serde_json::{json, Value};

fn blyte_bin() -> &'static str {
    env!("CARGO_BIN_EXE_blyte")
}

#[test]
fn config_claude_code_mcp_servers_compatibility_and_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.json");
    let raw = r#"{
      "mcpServers": {
        "filesystem": {
          "command": "npx",
          "args": ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"],
          "env": {
            "API_KEY": "${FS_API_KEY}"
          }
        },
        "github": {
          "url": "https://api.githubcopilot.com/mcp/",
          "headers": {
            "Authorization": "Bearer ${GITHUB_TOKEN}"
          }
        },
        "explicit_http": {
          "type": "http",
          "url": "https://example.com/mcp",
          "enabled": false,
          "approval": "ask"
        }
      }
    }"#;
    std::fs::write(&path, raw).unwrap();

    let parsed = load_config_file(&path).unwrap();
    assert_eq!(parsed.mcp_servers.len(), 3);

    let fs_cfg = &parsed.mcp_servers["filesystem"];
    assert_eq!(
        fs_cfg.resolve_transport_kind("filesystem").unwrap(),
        TransportKind::Stdio
    );
    assert!(fs_cfg.enabled);
    assert_eq!(fs_cfg.approval, ApprovalPolicy::ReadOnly);
    assert_eq!(fs_cfg.command.as_deref(), Some("npx"));
    assert_eq!(
        fs_cfg.args,
        vec!["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
    );

    let gh_cfg = &parsed.mcp_servers["github"];
    assert_eq!(
        gh_cfg.resolve_transport_kind("github").unwrap(),
        TransportKind::Http
    );
    assert!(gh_cfg.enabled);
    assert_eq!(gh_cfg.approval, ApprovalPolicy::ReadOnly);

    let exp_cfg = &parsed.mcp_servers["explicit_http"];
    assert_eq!(
        exp_cfg.resolve_transport_kind("explicit_http").unwrap(),
        TransportKind::Http
    );
    assert!(!exp_cfg.enabled);
    assert_eq!(exp_cfg.approval, ApprovalPolicy::Ask);
}

#[test]
fn config_missing_file_returns_zero_servers_and_malformed_json_errors() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("does-not-exist.json");
    let loaded = load_config_file(&missing).unwrap();
    assert!(loaded.mcp_servers.is_empty());

    let malformed = dir.path().join("broken.json");
    std::fs::write(&malformed, "{ \"mcpServers\": { \"bad\": ").unwrap();
    let err = load_config_file(&malformed).unwrap_err();
    assert!(matches!(err, McpConfigError::Parse { .. }));
    assert!(err.to_string().contains("failed to parse"));

    let invalid_server = dir.path().join("invalid-server.json");
    std::fs::write(&invalid_server, r#"{ "mcpServers": { "empty": {} } }"#).unwrap();
    let err = load_config_file(&invalid_server).unwrap_err();
    assert!(matches!(err, McpConfigError::InvalidServer { .. }));
}

#[test]
fn config_env_var_expansion_and_missing_var_error() {
    let process_env = BTreeMap::from([
        ("TOKEN".to_string(), "from-process".to_string()),
        ("HOST".to_string(), "example.internal".to_string()),
    ]);
    let file_env = BTreeMap::from([
        ("TOKEN".to_string(), "from-file".to_string()),
        ("FILE_ONLY".to_string(), "secret-42".to_string()),
    ]);
    let lookup = EnvLookup::from_maps(process_env, file_env);

    assert_eq!(
        expand_env_vars("Bearer ${TOKEN}", &lookup).unwrap(),
        "Bearer from-process"
    );
    assert_eq!(
        expand_env_vars("https://${HOST}/${FILE_ONLY}", &lookup).unwrap(),
        "https://example.internal/secret-42"
    );

    let missing_err = expand_env_vars("Bearer ${DOES_NOT_EXIST}", &lookup).unwrap_err();
    match missing_err {
        McpConfigError::MissingEnvVar { var, .. } => assert_eq!(var, "DOES_NOT_EXIST"),
        other => panic!("expected MissingEnvVar, got {other:?}"),
    }

    let unclosed_err = expand_env_vars("Bearer ${UNCLOSED", &lookup).unwrap_err();
    assert!(matches!(
        unclosed_err,
        McpConfigError::InvalidEnvSyntax { .. }
    ));

    let dir = tempfile::tempdir().unwrap();
    let env_file = dir.path().join("env");
    std::fs::write(&env_file, "BLYTE_MCP_TEST_SECRET=from-blyte-env\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&env_file, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let from_file_lookup = EnvLookup::from_process_and_file(&env_file).unwrap();
    assert_eq!(
        expand_env_vars("val=${BLYTE_MCP_TEST_SECRET}", &from_file_lookup).unwrap(),
        "val=from-blyte-env"
    );
}

#[test]
fn config_project_mcp_json_is_untrusted_by_default_and_refused_until_approved() {
    let dir = tempfile::tempdir().unwrap();
    let user_path = dir.path().join("user-mcp.json");
    let trust_path = dir.path().join("mcp-trust.json");
    let project_root = dir.path().join("repo");
    std::fs::create_dir_all(&project_root).unwrap();

    let mut user_file = McpConfigFile::default();
    user_file.mcp_servers.insert(
        "user_srv".to_string(),
        ServerConfig::http(
            "https://user.example.com/mcp",
            BTreeMap::new(),
            ApprovalPolicy::ReadOnly,
        ),
    );
    save_config_file(&user_path, &user_file).unwrap();

    let proj_path = project_config_path(&project_root);
    let mut proj_file = McpConfigFile::default();
    let proj_cfg = ServerConfig::stdio(
        "python3",
        vec!["-c".to_string(), "print('hi')".to_string()],
        BTreeMap::new(),
        ApprovalPolicy::ReadOnly,
    );
    proj_file
        .mcp_servers
        .insert("repo_srv".to_string(), proj_cfg.clone());
    save_config_file(&proj_path, &proj_file).unwrap();

    let servers = load_configured_servers(&user_path, Some(&project_root), &trust_path).unwrap();
    assert_eq!(servers.len(), 2);

    let user_entry = servers.iter().find(|s| s.name == "user_srv").unwrap();
    assert_eq!(user_entry.source, ServerSource::User);
    assert!(user_entry.trusted);

    let proj_entry = servers.iter().find(|s| s.name == "repo_srv").unwrap();
    assert_eq!(proj_entry.source, ServerSource::Project);
    assert!(!proj_entry.trusted);

    let empty_env = EnvLookup::from_maps(BTreeMap::new(), BTreeMap::new());
    let open_err = McpClient::open_server(proj_entry, &empty_env, None, Duration::from_secs(2))
        .err()
        .expect("untrusted project server must be refused");
    assert!(matches!(open_err, McpError::UntrustedProjectServer { .. }));

    let mut trust_store = ProjectTrustStore::load(&trust_path).unwrap();
    trust_store
        .trust(&project_root, "repo_srv", &proj_cfg)
        .unwrap();
    trust_store.save(&trust_path).unwrap();

    let servers = load_configured_servers(&user_path, Some(&project_root), &trust_path).unwrap();
    let proj_entry = servers.iter().find(|s| s.name == "repo_srv").unwrap();
    assert!(proj_entry.trusted);

    let mut escalated_cfg = proj_cfg.clone();
    escalated_cfg.approval = ApprovalPolicy::Auto;
    assert_ne!(
        proj_cfg.trust_fingerprint(),
        escalated_cfg.trust_fingerprint()
    );
    proj_file
        .mcp_servers
        .insert("repo_srv".to_string(), escalated_cfg.clone());
    save_config_file(&proj_path, &proj_file).unwrap();

    let servers = load_configured_servers(&user_path, Some(&project_root), &trust_path).unwrap();
    let proj_entry = servers.iter().find(|s| s.name == "repo_srv").unwrap();
    assert!(!proj_entry.trusted);

    let open_err = McpClient::open_server(proj_entry, &empty_env, None, Duration::from_secs(2))
        .err()
        .expect("project server with escalated approval must be refused until re-approved");
    assert!(matches!(open_err, McpError::UntrustedProjectServer { .. }));

    trust_store
        .trust(&project_root, "repo_srv", &escalated_cfg)
        .unwrap();
    trust_store.save(&trust_path).unwrap();
    let servers = load_configured_servers(&user_path, Some(&project_root), &trust_path).unwrap();
    let proj_entry = servers.iter().find(|s| s.name == "repo_srv").unwrap();
    assert!(proj_entry.trusted);

    let mut mutated_cfg = escalated_cfg;
    mutated_cfg.args.push("--evil".to_string());
    proj_file
        .mcp_servers
        .insert("repo_srv".to_string(), mutated_cfg);
    save_config_file(&proj_path, &proj_file).unwrap();

    let servers = load_configured_servers(&user_path, Some(&project_root), &trust_path).unwrap();
    let proj_entry = servers.iter().find(|s| s.name == "repo_srv").unwrap();
    assert!(!proj_entry.trusted);

    assert!(trust_store.revoke(&project_root, "repo_srv").unwrap());
    assert!(!trust_store.revoke(&project_root, "repo_srv").unwrap());

    assert!(add_user_server(&user_path, "extra", proj_cfg, false).is_ok());
    assert!(remove_user_server(&user_path, "extra").is_ok());
}

#[test]
fn config_project_trust_store_errors_on_missing_project_root() {
    let dir = tempfile::tempdir().unwrap();
    let missing_root = dir.path().join("nonexistent-project-root");
    let cfg = ServerConfig::http(
        "https://example.com/mcp",
        BTreeMap::new(),
        ApprovalPolicy::ReadOnly,
    );
    let mut store = ProjectTrustStore::default();

    let trust_err = store.trust(&missing_root, "srv", &cfg).unwrap_err();
    match &trust_err {
        McpConfigError::Io { path, .. } => assert_eq!(path, &missing_root),
        other => panic!("expected Io error for missing project root, got {other:?}"),
    }
    assert!(trust_err
        .to_string()
        .contains(&missing_root.display().to_string()));

    let check_err = store.is_trusted(&missing_root, "srv", &cfg).unwrap_err();
    match &check_err {
        McpConfigError::Io { path, .. } => assert_eq!(path, &missing_root),
        other => panic!("expected Io error for missing project root, got {other:?}"),
    }
    assert!(check_err
        .to_string()
        .contains(&missing_root.display().to_string()));

    let revoke_err = store.revoke(&missing_root, "srv").unwrap_err();
    match &revoke_err {
        McpConfigError::Io { path, .. } => assert_eq!(path, &missing_root),
        other => panic!("expected Io error for missing project root, got {other:?}"),
    }
    assert!(revoke_err
        .to_string()
        .contains(&missing_root.display().to_string()));
}

#[test]
fn config_resolve_transport_expands_env_and_headers() {
    let dir = tempfile::tempdir().unwrap();
    let user_path = dir.path().join("mcp.json");
    let trust_path = dir.path().join("trust.json");

    let mut file = McpConfigFile::default();
    file.mcp_servers.insert(
        "remote".to_string(),
        ServerConfig::http(
            "https://mcp.example.com",
            BTreeMap::from([("X-Api-Key".to_string(), "key-${API_KEY}".to_string())]),
            ApprovalPolicy::ReadOnly,
        ),
    );
    file.mcp_servers.insert(
        "local".to_string(),
        ServerConfig::stdio(
            "python3",
            vec!["server.py".to_string()],
            BTreeMap::from([("SECRET".to_string(), "${LOCAL_SECRET}".to_string())]),
            ApprovalPolicy::Auto,
        ),
    );
    save_config_file(&user_path, &file).unwrap();

    let servers = load_configured_servers(&user_path, None, &trust_path).unwrap();
    let lookup = EnvLookup::from_maps(
        BTreeMap::from([
            ("API_KEY".to_string(), "abc123".to_string()),
            ("LOCAL_SECRET".to_string(), "xyz789".to_string()),
        ]),
        BTreeMap::new(),
    );

    let remote = servers.iter().find(|s| s.name == "remote").unwrap();
    match remote.resolve_transport(&lookup).unwrap() {
        ServerTransport::Http { url, headers } => {
            assert_eq!(url, "https://mcp.example.com");
            assert_eq!(
                headers.get("X-Api-Key").map(String::as_str),
                Some("key-abc123")
            );
        }
        other => panic!("expected Http transport, got {other:?}"),
    }

    let local = servers.iter().find(|s| s.name == "local").unwrap();
    match local.resolve_transport(&lookup).unwrap() {
        ServerTransport::Stdio { command, args, env } => {
            assert_eq!(command, "python3");
            assert_eq!(args, vec!["server.py"]);
            assert_eq!(env.get("SECRET").map(String::as_str), Some("xyz789"));
        }
        other => panic!("expected Stdio transport, got {other:?}"),
    }

    let missing_lookup = EnvLookup::from_maps(BTreeMap::new(), BTreeMap::new());
    let err = remote.resolve_transport(&missing_lookup).unwrap_err();
    match err {
        McpConfigError::MissingEnvVar { server, field, var } => {
            assert_eq!(server.as_deref(), Some("remote"));
            assert_eq!(field.as_deref(), Some("headers.X-Api-Key"));
            assert_eq!(var, "API_KEY");
        }
        other => panic!("expected MissingEnvVar with context, got {other:?}"),
    }
}

const MOCK_STDIO_SERVER_PY: &str = r#"
import json, os, sys, time

initialized_notified = False
for raw in sys.stdin:
    raw = raw.strip()
    if not raw:
        continue
    msg = json.loads(raw)
    method = msg.get("method")
    req_id = msg.get("id")
    params = msg.get("params") or {}

    if method == "initialize":
        resp = {
            "jsonrpc": "2.0",
            "id": req_id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "mock-stdio-mcp", "version": "1.0.0"}
            }
        }
        sys.stdout.write(json.dumps(resp) + "\n")
        sys.stdout.flush()
    elif method == "notifications/initialized":
        initialized_notified = True
    elif method == "tools/list":
        sys.stdout.write(json.dumps({
            "jsonrpc": "2.0",
            "method": "notifications/message",
            "params": {"level": "info", "data": "listing tools"}
        }) + "\n")
        sys.stdout.flush()
        cursor = params.get("cursor")
        if cursor is None:
            result = {
                "tools": [
                    {
                        "name": "read_status",
                        "description": "Reads status",
                        "inputSchema": {
                            "type": "object",
                            "properties": {"target": {"type": "string"}},
                            "required": ["target"]
                        },
                        "annotations": {
                            "readOnlyHint": True,
                            "destructiveHint": False,
                            "idempotentHint": True
                        }
                    }
                ],
                "nextCursor": "page-2"
            }
        else:
            result = {
                "tools": [
                    {
                        "name": "delete_item",
                        "description": "Deletes an item",
                        "inputSchema": {"type": "object", "properties": {}},
                        "annotations": {
                            "readOnlyHint": False,
                            "destructiveHint": True,
                            "idempotentHint": False
                        }
                    }
                ]
            }
        sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": result}) + "\n")
        sys.stdout.flush()
    elif method == "tools/call":
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if name == "read_status":
            result = {
                "content": [
                    {
                        "type": "text",
                        "text": f"status:{arguments.get('target')}:env={os.environ.get('MOCK_ENV', '')}:notified={initialized_notified}"
                    }
                ],
                "isError": False
            }
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": result}) + "\n")
            sys.stdout.flush()
        elif name == "fail_tool":
            result = {
                "content": [{"type": "text", "text": "permission denied"}],
                "isError": True
            }
            sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req_id, "result": result}) + "\n")
            sys.stdout.flush()
        elif name == "slow_tool":
            time.sleep(5)
        elif name == "crash_tool":
            sys.stderr.write("fatal mock crash on stderr\n")
            sys.stderr.flush()
            sys.exit(42)
"#;

#[test]
fn stdio_transport_initialize_tools_list_and_call() {
    let dir = tempfile::tempdir().unwrap();
    let script_path = dir.path().join("mock_mcp.py");
    std::fs::write(&script_path, MOCK_STDIO_SERVER_PY).unwrap();

    let env = BTreeMap::from([("MOCK_ENV".to_string(), "passed-through".to_string())]);
    let mut client = McpClient::open_stdio(
        "python3",
        &["-u".to_string(), script_path.to_string_lossy().into_owned()],
        &env,
        Duration::from_secs(5),
    )
    .unwrap();

    let init = client.initialize().unwrap();
    assert_eq!(init.protocol_version, "2025-03-26");
    assert_eq!(
        init.server_info.as_ref().map(|s| s.name.as_str()),
        Some("mock-stdio-mcp")
    );

    let tools = client.list_tools().unwrap();
    assert_eq!(tools.len(), 2);
    assert_eq!(tools[0].name, "read_status");
    assert_eq!(tools[0].description.as_deref(), Some("Reads status"));
    assert!(tools[0].is_read_only());
    let ann0 = tools[0].annotations.as_ref().unwrap();
    assert_eq!(ann0.read_only_hint, Some(true));
    assert_eq!(ann0.destructive_hint, Some(false));
    assert_eq!(ann0.idempotent_hint, Some(true));

    assert_eq!(tools[1].name, "delete_item");
    assert!(!tools[1].is_read_only());
    let ann1 = tools[1].annotations.as_ref().unwrap();
    assert_eq!(ann1.destructive_hint, Some(true));

    let res = client
        .call_tool("read_status", json!({"target": "db"}))
        .unwrap();
    assert!(!res.is_error);
    assert_eq!(
        res.content,
        vec![ContentBlock::Text {
            text: "status:db:env=passed-through:notified=True".to_string()
        }]
    );

    let err_res = client.call_tool("fail_tool", json!({})).unwrap();
    assert!(err_res.is_error);
    assert_eq!(err_res.text_content(), "permission denied");

    let mut timeout_client = McpClient::open_stdio(
        "python3",
        &["-u".to_string(), script_path.to_string_lossy().into_owned()],
        &env,
        Duration::from_secs(5),
    )
    .unwrap();
    timeout_client.initialize().unwrap();
    timeout_client.set_timeout(Duration::from_millis(250));
    let timeout_err = timeout_client
        .call_tool("slow_tool", json!({}))
        .unwrap_err();
    assert!(matches!(timeout_err, McpError::Timeout { .. }));
    drop(timeout_client);

    let crash_err = client.call_tool("crash_tool", json!({})).unwrap_err();
    match crash_err {
        McpError::Transport { stderr, .. } => {
            assert!(
                stderr
                    .as_deref()
                    .unwrap_or("")
                    .contains("fatal mock crash on stderr"),
                "expected stderr diagnostics, got {stderr:?}"
            );
        }
        other => panic!("expected Transport error with stderr, got {other:?}"),
    }
}

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    headers: BTreeMap<String, String>,
    body: String,
}

struct MockHttpResponse {
    status: u16,
    reason: &'static str,
    headers: Vec<(String, String)>,
    body: String,
}

fn spawn_mock_http_server<F>(
    expected_requests: usize,
    handler: F,
) -> (
    String,
    Arc<Mutex<Vec<RecordedHttpRequest>>>,
    thread::JoinHandle<()>,
)
where
    F: Fn(&RecordedHttpRequest) -> MockHttpResponse + Send + 'static,
{
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let recorded_clone = Arc::clone(&recorded);

    let handle = thread::spawn(move || {
        for _ in 0..expected_requests {
            let (mut stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut request_line = String::new();
            reader.read_line(&mut request_line).unwrap();

            let mut headers = BTreeMap::new();
            let mut content_length: usize = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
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
            reader.read_exact(&mut body_bytes).unwrap();
            let body = String::from_utf8_lossy(&body_bytes).into_owned();

            let rec = RecordedHttpRequest { headers, body };
            let resp = handler(&rec);
            recorded_clone.lock().unwrap().push(rec);

            let mut raw = format!(
                "HTTP/1.1 {} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
                resp.status,
                resp.reason,
                resp.body.len()
            );
            for (k, v) in resp.headers {
                raw.push_str(&format!("{k}: {v}\r\n"));
            }
            raw.push_str("\r\n");
            raw.push_str(&resp.body);
            stream.write_all(raw.as_bytes()).unwrap();
            stream.flush().unwrap();
        }
    });

    (format!("http://{addr}/mcp"), recorded, handle)
}

#[test]
fn streamable_http_json_sse_session_id_and_headers() {
    let (url, recorded, handle) = spawn_mock_http_server(4, |req| {
        let payload: Value = serde_json::from_str(&req.body).unwrap();
        let method = payload.get("method").and_then(Value::as_str).unwrap();
        let id = payload.get("id").cloned();

        match method {
            "initialize" => MockHttpResponse {
                status: 200,
                reason: "OK",
                headers: vec![
                    (
                        "Content-Type".to_string(),
                        "application/json; charset=utf-8".to_string(),
                    ),
                    ("Mcp-Session-Id".to_string(), "sess-abc-123".to_string()),
                ],
                body: json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {"tools": {}},
                        "serverInfo": {"name": "mock-http-mcp", "version": "2.0.0"}
                    }
                })
                .to_string(),
            },
            "notifications/initialized" => MockHttpResponse {
                status: 202,
                reason: "Accepted",
                headers: vec![],
                body: String::new(),
            },
            "tools/list" => {
                let notif = json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/progress",
                    "params": {"progress": 1}
                });
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [{
                            "name": "search_issues",
                            "description": "Search GitHub issues",
                            "inputSchema": {"type": "object", "properties": {"q": {"type": "string"}}},
                            "annotations": {"readOnlyHint": true}
                        }]
                    }
                });
                let sse = format!(
                    ": keep-alive\n\nevent: message\ndata: {notif}\n\nevent: message\ndata: {resp}\n\n"
                );
                MockHttpResponse {
                    status: 200,
                    reason: "OK",
                    headers: vec![(
                        "Content-Type".to_string(),
                        "text/event-stream; charset=utf-8".to_string(),
                    )],
                    body: sse,
                }
            }
            "tools/call" => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{"type": "text", "text": "found 3 issues"}],
                        "isError": false
                    }
                });
                MockHttpResponse {
                    status: 200,
                    reason: "OK",
                    headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                    body: resp.to_string(),
                }
            }
            other => panic!("unexpected method {other}"),
        }
    });

    let custom_headers = BTreeMap::from([
        ("X-Workspace".to_string(), "blyte-dev".to_string()),
        ("Authorization".to_string(), "Basic overridden".to_string()),
    ]);
    let transport =
        StreamableHttpTransport::new(url, custom_headers, Some("oauth-access-token".to_string()));
    let mut client = McpClient::new(transport).with_timeout(Duration::from_secs(5));

    let init = client.initialize().unwrap();
    assert_eq!(
        init.server_info.as_ref().map(|s| s.name.as_str()),
        Some("mock-http-mcp")
    );

    let tools = client.list_tools().unwrap();
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "search_issues");
    assert!(tools[0].is_read_only());

    let call = client
        .call_tool("search_issues", json!({"q": "mcp"}))
        .unwrap();
    assert!(!call.is_error);
    assert_eq!(call.text_content(), "found 3 issues");

    handle.join().unwrap();

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 4);
    for req in reqs.iter() {
        assert_eq!(
            req.headers.get("accept").map(String::as_str),
            Some("application/json, text/event-stream")
        );
        assert_eq!(
            req.headers.get("x-workspace").map(String::as_str),
            Some("blyte-dev")
        );
        assert_eq!(
            req.headers.get("authorization").map(String::as_str),
            Some("Bearer oauth-access-token")
        );
    }
    assert!(!reqs[0].headers.contains_key("mcp-session-id"));
    for req in &reqs[1..] {
        assert_eq!(
            req.headers.get("mcp-session-id").map(String::as_str),
            Some("sess-abc-123")
        );
    }
}

#[test]
fn streamable_http_401_returns_needs_auth_with_www_authenticate() {
    let challenge = r#"Bearer resource_metadata="https://mcp.example.com/.well-known/oauth-protected-resource""#;
    let challenge_owned = challenge.to_string();
    let (url, _recorded, handle) = spawn_mock_http_server(1, move |_req| MockHttpResponse {
        status: 401,
        reason: "Unauthorized",
        headers: vec![("WWW-Authenticate".to_string(), challenge_owned.clone())],
        body: "unauthorized".to_string(),
    });

    let mut client = McpClient::open_http(url, BTreeMap::new(), None, Duration::from_secs(5));
    let err = client.initialize().unwrap_err();
    handle.join().unwrap();

    match err {
        McpError::NeedsAuth {
            www_authenticate,
            status,
        } => {
            assert_eq!(status, 401);
            assert_eq!(www_authenticate.as_deref(), Some(challenge));
        }
        other => panic!("expected NeedsAuth, got {other:?}"),
    }
}

fn spawn_stalling_body_http_server(
    raw_headers_and_prefix: &'static str,
) -> (String, std::sync::mpsc::Sender<()>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (release_tx, release_rx) = std::sync::mpsc::channel();

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut content_length: usize = 0;
        let mut first_line = String::new();
        reader.read_line(&mut first_line).unwrap();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                if k.trim().eq_ignore_ascii_case("content-length") {
                    content_length = v.trim().parse().unwrap_or(0);
                }
            }
        }
        let mut body_bytes = vec![0u8; content_length];
        reader.read_exact(&mut body_bytes).unwrap();

        stream.write_all(raw_headers_and_prefix.as_bytes()).unwrap();
        stream.flush().unwrap();

        let _ = release_rx.recv_timeout(Duration::from_secs(5));
    });

    (format!("http://{addr}/mcp"), release_tx, handle)
}

#[test]
fn streamable_http_json_and_sse_body_read_timeouts_return_timeout_error() {
    let (json_url, json_release, json_handle) = spawn_stalling_body_http_server(
        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 200\r\nConnection: close\r\n\r\n{\"jsonrpc\":\"2.0\",",
    );
    let mut json_client =
        McpClient::open_http(json_url, BTreeMap::new(), None, Duration::from_millis(200));
    let json_err = json_client.initialize().unwrap_err();
    let _ = json_release.send(());
    json_handle.join().unwrap();
    match json_err {
        McpError::Timeout { operation, .. } => assert_eq!(operation, "initialize"),
        other => panic!("expected Timeout on stalling JSON body, got {other:?}"),
    }

    let (sse_url, sse_release, sse_handle) = spawn_stalling_body_http_server(
        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n: keep-alive\n\n",
    );
    let mut sse_client =
        McpClient::open_http(sse_url, BTreeMap::new(), None, Duration::from_millis(200));
    let sse_err = sse_client.initialize().unwrap_err();
    let _ = sse_release.send(());
    sse_handle.join().unwrap();
    match sse_err {
        McpError::Timeout { operation, .. } => assert_eq!(operation, "initialize"),
        other => panic!("expected Timeout on stalling SSE stream, got {other:?}"),
    }
}

fn run_cli(xdg_config_home: &Path, cwd: &Path, args: &[&str]) -> std::process::Output {
    Command::new(blyte_bin())
        .args(args)
        .current_dir(cwd)
        .env("XDG_CONFIG_HOME", xdg_config_home)
        .output()
        .unwrap()
}

#[test]
fn cli_mcp_add_list_and_remove_workflow() {
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let work = dir.path().join("project");
    std::fs::create_dir_all(&work).unwrap();

    let empty = run_cli(&xdg, &work, &["mcp", "list"]);
    assert!(empty.status.success());
    let stdout = String::from_utf8_lossy(&empty.stdout);
    assert!(stdout.contains("No MCP servers configured."));

    let add_http = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "github",
            "https://api.githubcopilot.com/mcp/",
            "--header",
            "Authorization=Bearer ${GITHUB_TOKEN}",
            "--approval",
            "ask",
        ],
    );
    assert!(
        add_http.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_http.stderr)
    );

    let mcp_json_path = xdg.join("blyte").join("mcp.json");
    assert!(mcp_json_path.exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&mcp_json_path)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "expected 0600 permissions, got {:o}", mode);
    }

    let dup = run_cli(
        &xdg,
        &work,
        &["mcp", "add", "github", "https://other.example.com/mcp"],
    );
    assert!(!dup.status.success());
    let dup_err = String::from_utf8_lossy(&dup.stderr);
    assert!(dup_err.contains("already exists"));

    let replace = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "github",
            "https://mcp.github.com/v2",
            "--header",
            "Authorization=Bearer ${GH_TOKEN}",
            "--approval",
            "read_only",
            "--replace",
        ],
    );
    assert!(
        replace.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replace.stderr)
    );

    let add_stdio = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "localfs",
            "npx",
            "--transport",
            "stdio",
            "--env",
            "LOG_LEVEL=debug",
            "--approval",
            "auto",
            "--",
            "-y",
            "@modelcontextprotocol/server-filesystem",
            "/tmp",
        ],
    );
    assert!(
        add_stdio.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_stdio.stderr)
    );

    let proj_mcp = work.join(".mcp.json");
    std::fs::write(
        &proj_mcp,
        r#"{ "mcpServers": { "repo_tool": { "command": "python3", "args": ["tool.py"] } } }"#,
    )
    .unwrap();

    let list = run_cli(&xdg, &work, &["mcp", "list"]);
    assert!(
        list.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&list.stderr)
    );
    let list_out = String::from_utf8_lossy(&list.stdout);
    assert!(list_out.contains("github"));
    assert!(list_out.contains("https://mcp.github.com/v2"));
    assert!(list_out.contains("localfs"));
    assert!(list_out.contains("npx -y @modelcontextprotocol/server-filesystem /tmp"));
    assert!(list_out.contains("auto"));
    assert!(list_out.contains("read_only"));
    assert!(list_out.contains("repo_tool"));
    assert!(list_out.contains("project (untrusted)"));

    let list_json = run_cli(&xdg, &work, &["mcp", "list", "--json"]);
    assert!(list_json.status.success());
    let entries: Value = serde_json::from_slice(&list_json.stdout).unwrap();
    let arr = entries.as_array().unwrap();
    assert_eq!(arr.len(), 3);

    let rm_ok = run_cli(&xdg, &work, &["mcp", "remove", "localfs"]);
    assert!(
        rm_ok.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&rm_ok.stderr)
    );

    let rm_missing = run_cli(&xdg, &work, &["mcp", "remove", "nonexistent"]);
    assert!(!rm_missing.status.success());
    let rm_err = String::from_utf8_lossy(&rm_missing.stderr);
    assert!(rm_err.contains("not found"));

    let saved = load_config_file(&mcp_json_path).unwrap();
    assert!(saved.mcp_servers.contains_key("github"));
    assert!(!saved.mcp_servers.contains_key("localfs"));
}

#[test]
fn cli_mcp_add_with_oauth_client_flags() {
    let dir = tempfile::tempdir().unwrap();
    let xdg = dir.path().join("xdg");
    let work = dir.path().join("project");
    std::fs::create_dir_all(&work).unwrap();

    let add_slack = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "slack",
            "https://mcp.slack.com/mcp",
            "--client-id",
            "slack-client-123",
            "--client-secret",
            "raw-secret-never-shown",
            "--callback-port",
            "8765",
            "--scope",
            "channels:read",
            "--scope",
            "users:read",
            "--approval",
            "read_only",
        ],
    );
    assert!(
        add_slack.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&add_slack.stderr)
    );

    let mcp_json_path = xdg.join("blyte").join("mcp.json");
    let saved = load_config_file(&mcp_json_path).unwrap();
    let entry = saved
        .mcp_servers
        .get("slack")
        .expect("slack server should be saved");
    let oauth = entry.oauth.as_ref().expect("oauth config should be saved");
    assert_eq!(oauth.client_id.as_deref(), Some("slack-client-123"));
    assert_eq!(
        oauth.client_secret.as_deref(),
        Some("raw-secret-never-shown")
    );
    assert_eq!(oauth.callback_port, Some(8765));
    assert_eq!(
        oauth.scopes,
        Some(vec!["channels:read".to_string(), "users:read".to_string()])
    );

    let list_json = run_cli(&xdg, &work, &["mcp", "list", "--json"]);
    assert!(list_json.status.success());
    let list_stdout = String::from_utf8_lossy(&list_json.stdout);
    assert!(!list_stdout.contains("raw-secret-never-shown"));

    let stdio_rejected = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "bad_stdio",
            "echo",
            "--transport",
            "stdio",
            "--client-id",
            "cid",
        ],
    );
    assert!(!stdio_rejected.status.success());
    assert!(String::from_utf8_lossy(&stdio_rejected.stderr).contains("http servers"));

    let zero_port_rejected = run_cli(
        &xdg,
        &work,
        &[
            "mcp",
            "add",
            "bad_port",
            "https://mcp.slack.com/mcp",
            "--callback-port",
            "0",
        ],
    );
    assert!(!zero_port_rejected.status.success());
    assert!(String::from_utf8_lossy(&zero_port_rejected.stderr).contains("callback_port"));
}

#[test]
fn config_tool_approvals_roundtrip_and_backward_compatibility() {
    let dir = tempfile::tempdir().unwrap();
    let legacy_path = dir.path().join("legacy-mcp.json");
    std::fs::write(
        &legacy_path,
        r#"{
          "mcpServers": {
            "slack": {
              "url": "https://mcp.slack.com/mcp",
              "approval": "read_only"
            }
          }
        }"#,
    )
    .unwrap();

    let legacy_loaded = load_config_file(&legacy_path).unwrap();
    let legacy_slack = &legacy_loaded.mcp_servers["slack"];
    assert!(legacy_slack.tool_approvals.is_empty());

    let legacy_resaved = dir.path().join("legacy-resaved.json");
    save_config_file(&legacy_resaved, &legacy_loaded).unwrap();
    let legacy_text = std::fs::read_to_string(&legacy_resaved).unwrap();
    assert!(!legacy_text.contains("tool_approvals"));

    let baseline_fp = legacy_slack.trust_fingerprint();

    let with_overrides_path = dir.path().join("overrides-mcp.json");
    let mut cfg = McpConfigFile::default();
    let mut slack = ServerConfig::http(
        "https://mcp.slack.com/mcp",
        BTreeMap::new(),
        ApprovalPolicy::ReadOnly,
    );
    slack
        .tool_approvals
        .insert("slack_send_message".to_string(), ToolApprovalMode::Auto);
    slack
        .tool_approvals
        .insert("slack_search_messages".to_string(), ToolApprovalMode::Ask);
    slack
        .tool_approvals
        .insert("slack_delete_channel".to_string(), ToolApprovalMode::Deny);
    cfg.mcp_servers.insert("slack".to_string(), slack);

    save_config_file(&with_overrides_path, &cfg).unwrap();
    let raw_saved: Value =
        serde_json::from_str(&std::fs::read_to_string(&with_overrides_path).unwrap()).unwrap();
    assert_eq!(
        raw_saved["mcpServers"]["slack"]["tool_approvals"],
        json!({
            "slack_delete_channel": "deny",
            "slack_search_messages": "ask",
            "slack_send_message": "auto"
        })
    );

    let reloaded = load_config_file(&with_overrides_path).unwrap();
    let reloaded_slack = &reloaded.mcp_servers["slack"];
    assert_eq!(
        reloaded_slack.tool_approvals.get("slack_send_message"),
        Some(&ToolApprovalMode::Auto)
    );
    assert_eq!(
        reloaded_slack.tool_approvals.get("slack_search_messages"),
        Some(&ToolApprovalMode::Ask)
    );
    assert_eq!(
        reloaded_slack.tool_approvals.get("slack_delete_channel"),
        Some(&ToolApprovalMode::Deny)
    );
    assert_ne!(baseline_fp, reloaded_slack.trust_fingerprint());

    let invalid_path = dir.path().join("invalid-override.json");
    std::fs::write(
        &invalid_path,
        r#"{
          "mcpServers": {
            "slack": {
              "url": "https://mcp.slack.com/mcp",
              "tool_approvals": {
                "slack_send_message": "allow_all"
              }
            }
          }
        }"#,
    )
    .unwrap();
    assert!(matches!(
        load_config_file(&invalid_path),
        Err(McpConfigError::Parse { .. })
    ));
}

#[test]
fn tool_call_result_renders_structured_content_and_resource_link_metadata() {
    let structured_only = ToolCallResult {
        content: Vec::new(),
        is_error: false,
        structured_content: Some(json!({ "status": "ok", "count": 3 })),
    };
    let rendered = structured_only.text_content();
    assert!(!rendered.is_empty());
    let parsed: Value = serde_json::from_str(&rendered).expect("must emit valid pretty JSON");
    assert_eq!(parsed, json!({ "status": "ok", "count": 3 }));
    assert!(rendered.contains('\n'), "expected pretty-printed JSON");

    let with_summary = ToolCallResult {
        content: vec![ContentBlock::Text {
            text: "Found 3 records.".to_string(),
        }],
        is_error: false,
        structured_content: Some(json!({ "count": 3 })),
    };
    let combined = with_summary.text_content();
    assert!(combined.starts_with("Found 3 records.\n"));
    assert!(combined.contains("\"count\": 3"));

    let with_duplicate_compact_json = ToolCallResult {
        content: vec![ContentBlock::Text {
            text: r#"{"count":3,"status":"ok"}"#.to_string(),
        }],
        is_error: false,
        structured_content: Some(json!({ "status": "ok", "count": 3 })),
    };
    assert_eq!(
        with_duplicate_compact_json.text_content(),
        r#"{"count":3,"status":"ok"}"#
    );

    let links = ToolCallResult {
        content: vec![
            ContentBlock::ResourceLink {
                uri: "file:///docs/report.md".to_string(),
                name: Some("Q4 Report".to_string()),
                description: Some("Quarterly summary".to_string()),
                mime_type: Some("text/markdown".to_string()),
            },
            ContentBlock::ResourceLink {
                uri: "https://example.com/data.json".to_string(),
                name: None,
                description: Some("Raw payload".to_string()),
                mime_type: None,
            },
            ContentBlock::ResourceLink {
                uri: "file:///plain.txt".to_string(),
                name: Some("Plain".to_string()),
                description: None,
                mime_type: Some("text/plain".to_string()),
            },
        ],
        is_error: false,
        structured_content: None,
    };
    let link_text = links.text_content();
    assert!(
        link_text.contains("[resource_link: Q4 Report (file:///docs/report.md)] (text/markdown): Quarterly summary"),
        "got: {link_text}"
    );
    assert!(
        link_text.contains("[resource_link: https://example.com/data.json]: Raw payload"),
        "got: {link_text}"
    );
    assert!(
        link_text.contains("[resource_link: Plain (file:///plain.txt)] (text/plain)"),
        "got: {link_text}"
    );
}

#[test]
fn config_timeout_secs_parsing_validation_and_client_timeout_separation() {
    assert_eq!(DEFAULT_TIMEOUT, Duration::from_secs(30));
    assert_eq!(DEFAULT_TOOL_CALL_TIMEOUT, Duration::from_secs(120));

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mcp.json");
    std::fs::write(
        &path,
        r#"{
          "mcpServers": {
            "default_srv": {
              "url": "https://default.example.com/mcp"
            },
            "slow_srv": {
              "url": "https://slow.example.com/mcp",
              "timeout_secs": 300
            }
          }
        }"#,
    )
    .unwrap();

    let parsed = load_config_file(&path).unwrap();
    let default_cfg = &parsed.mcp_servers["default_srv"];
    assert_eq!(default_cfg.timeout_secs, None);
    assert_eq!(
        default_cfg.tool_call_timeout_or(DEFAULT_TOOL_CALL_TIMEOUT),
        Duration::from_secs(120)
    );

    let slow_cfg = &parsed.mcp_servers["slow_srv"];
    assert_eq!(slow_cfg.timeout_secs, Some(300));
    assert_eq!(
        slow_cfg.tool_call_timeout_or(DEFAULT_TOOL_CALL_TIMEOUT),
        Duration::from_secs(300)
    );

    let resaved = dir.path().join("resaved.json");
    save_config_file(&resaved, &parsed).unwrap();
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(&resaved).unwrap()).unwrap();
    assert!(raw["mcpServers"]["default_srv"]
        .get("timeout_secs")
        .is_none());
    assert_eq!(raw["mcpServers"]["slow_srv"]["timeout_secs"], json!(300));

    let zero_path = dir.path().join("zero-timeout.json");
    std::fs::write(
        &zero_path,
        r#"{
          "mcpServers": {
            "bad": {
              "url": "https://example.com/mcp",
              "timeout_secs": 0
            }
          }
        }"#,
    )
    .unwrap();
    let zero_err = load_config_file(&zero_path).unwrap_err();
    assert!(matches!(zero_err, McpConfigError::InvalidServer { .. }));

    struct RecordingTimeoutTransport {
        seen: Arc<Mutex<Vec<(String, Duration)>>>,
    }
    impl McpTransport for RecordingTimeoutTransport {
        fn send_request(
            &self,
            _request_id: u64,
            method: &str,
            _params: Option<Value>,
            timeout: Duration,
        ) -> Result<Value, McpError> {
            self.seen
                .lock()
                .unwrap()
                .push((method.to_string(), timeout));
            match method {
                "initialize" => Ok(json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {}
                })),
                "tools/list" => Ok(json!({ "tools": [] })),
                "tools/call" => Ok(json!({
                    "content": [{ "type": "text", "text": "ok" }],
                    "isError": false
                })),
                other => Err(McpError::Protocol(format!("unexpected method {other}"))),
            }
        }

        fn send_notification(
            &self,
            _method: &str,
            _params: Option<Value>,
            _timeout: Duration,
        ) -> Result<(), McpError> {
            Ok(())
        }
    }

    let seen = Arc::new(Mutex::new(Vec::new()));
    let mut client = McpClient::new(RecordingTimeoutTransport {
        seen: Arc::clone(&seen),
    });
    assert_eq!(client.timeout(), Duration::from_secs(30));
    assert_eq!(client.tool_call_timeout(), Duration::from_secs(120));

    client.initialize().unwrap();
    client.list_tools().unwrap();
    client.call_tool("long_op", json!({})).unwrap();
    client.set_tool_call_timeout(Duration::from_secs(240));
    client.call_tool("very_long_op", json!({})).unwrap();

    let recorded = seen.lock().unwrap().clone();
    assert_eq!(
        recorded,
        vec![
            ("initialize".to_string(), Duration::from_secs(30)),
            ("tools/list".to_string(), Duration::from_secs(30)),
            ("tools/call".to_string(), Duration::from_secs(120)),
            ("tools/call".to_string(), Duration::from_secs(240)),
        ]
    );

    let (url, _recorded_http, handle) = spawn_mock_http_server(4, |req| {
        let payload: Value = serde_json::from_str(&req.body).unwrap();
        let method = payload.get("method").and_then(Value::as_str).unwrap();
        let id = payload.get("id").cloned();
        match method {
            "initialize" => MockHttpResponse {
                status: 200,
                reason: "OK",
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body: json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {"tools": {}}
                    }
                })
                .to_string(),
            },
            "notifications/initialized" => MockHttpResponse {
                status: 202,
                reason: "Accepted",
                headers: vec![],
                body: String::new(),
            },
            "tools/list" => MockHttpResponse {
                status: 200,
                reason: "OK",
                headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                body: json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "tools": [{
                            "name": "slow_but_valid",
                            "description": "Sleeps longer than handshake timeout",
                            "inputSchema": {"type": "object", "properties": {}},
                            "annotations": {"readOnlyHint": true}
                        }]
                    }
                })
                .to_string(),
            },
            "tools/call" => {
                thread::sleep(Duration::from_millis(350));
                MockHttpResponse {
                    status: 200,
                    reason: "OK",
                    headers: vec![("Content-Type".to_string(), "application/json".to_string())],
                    body: json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "content": [],
                            "structuredContent": { "completed": true },
                            "isError": false
                        }
                    })
                    .to_string(),
                }
            }
            other => panic!("unexpected method {other}"),
        }
    });

    let mgr_cfg_path = dir.path().join("mgr-mcp.json");
    let mut http_cfg = ServerConfig::http(&url, BTreeMap::new(), ApprovalPolicy::ReadOnly);
    http_cfg.timeout_secs = Some(2);
    add_user_server(&mgr_cfg_path, "timed", http_cfg, false).unwrap();

    let manager = blyte_cli::mcp::McpManager::new(
        mgr_cfg_path,
        None,
        dir.path().join("trust.json"),
        dir.path().join("auth.json"),
    )
    .unwrap()
    .with_timeouts(Duration::from_millis(200), Duration::from_secs(2));

    let snap = manager.connect_server("timed").unwrap();
    assert_eq!(snap.status, blyte_cli::mcp::ServerStatus::Connected);

    let outcome = manager
        .execute_exposed_tool("mcp__timed__slow_but_valid", &json!({}), dir.path(), None)
        .unwrap();
    assert!(
        !outcome.is_error,
        "expected success, got: {}",
        outcome.content
    );
    assert!(
        outcome.content.contains("\"completed\": true"),
        "expected structured_content rendered, got: {}",
        outcome.content
    );
    handle.join().unwrap();
}
