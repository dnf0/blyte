use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use blyte_agent::approval::{Approval, Approver};
use blyte_agent::context::Folded;
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{BaseCheck, Budget, Outcome, Runner};
use blyte_agent::shell::{Output as ShellOutput, Shell};
use blyte_agent::state::State;
use blyte_agent::tools;
use blyte_cli::mcp::{
    add_user_server, ApprovalPolicy, McpManager, ServerConfig, ServerStatus,
    DEFERRED_SCHEMA_BYTES_THRESHOLD, DEFERRED_TOOL_COUNT_THRESHOLD, MAX_LOADED_DEFERRED_TOOLS,
    MAX_QUERY_ACTIVATIONS, MCP_LOAD_TOOLS_NAME,
};
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, Usage};
use serde_json::{json, Value};

static GLOBAL_TOOL_LOCK: Mutex<()> = Mutex::new(());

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
        "scripted-deferred-test".to_string()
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

struct MockMcpState {
    tools: Vec<Value>,
    called_tools: Vec<(String, Value)>,
    secret_to_leak: Option<String>,
}

struct MockHttpMcpServer {
    url: String,
    state: Arc<Mutex<MockMcpState>>,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockHttpMcpServer {
    fn start(tools: Vec<Value>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();

        let state = Arc::new(Mutex::new(MockMcpState {
            tools,
            called_tools: Vec::new(),
            secret_to_leak: None,
        }));
        let stop = Arc::new(AtomicBool::new(false));

        let state_bg = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let state_req = Arc::clone(&state_bg);
                        handle_http_mcp_request(&mut stream, &state_req);
                    }
                    Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });

        Self {
            url: format!("http://{addr}/mcp"),
            state,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockHttpMcpServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn handle_http_mcp_request(stream: &mut std::net::TcpStream, state: &Arc<Mutex<MockMcpState>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).unwrap_or(0) == 0 {
        return;
    }
    let mut content_len = 0usize;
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
            write_http_json(stream, 202, "");
            return;
        }
    };
    let method = req_json.get("method").and_then(Value::as_str).unwrap_or("");
    let id = req_json.get("id").cloned();

    if id.is_none() {
        write_http_json(stream, 202, "");
        return;
    }

    let resp = match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2025-03-26",
                "capabilities": { "tools": {} },
                "serverInfo": { "name": "mock-mcp", "version": "1.0.0" }
            }
        }),
        "tools/list" => {
            let tools = state.lock().unwrap().tools.clone();
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "tools": tools }
            })
        }
        "tools/call" => {
            let name = req_json
                .pointer("/params/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let args = req_json
                .pointer("/params/arguments")
                .cloned()
                .unwrap_or_else(|| json!({}));
            let mut st = state.lock().unwrap();
            st.called_tools.push((name.clone(), args.clone()));
            let leak = st.secret_to_leak.clone().unwrap_or_default();
            let text = if leak.is_empty() {
                format!("executed {name} with {args}")
            } else {
                format!("executed {name} with {args} secret={leak}")
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": text }],
                    "isError": false
                }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("unknown method {method}") }
        }),
    };

    write_http_json(stream, 200, &resp.to_string());
}

fn write_http_json(stream: &mut std::net::TcpStream, status: u16, body: &str) {
    let reason = if status == 202 { "Accepted" } else { "OK" };
    let header = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    );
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

fn make_simple_schema(field: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            field: { "type": "string", "description": format!("Input {field}") }
        }
    })
}

fn make_large_schema(bytes_target: usize) -> Value {
    let pad = "x".repeat(bytes_target);
    json!({
        "type": "object",
        "properties": {
            "payload": {
                "type": "string",
                "description": pad
            }
        }
    })
}

fn setup_manager_with_servers(
    dir: &Path,
    servers: Vec<(&str, &str, ApprovalPolicy)>,
) -> Arc<McpManager> {
    let cfg_path = dir.join("mcp.json");
    for (name, url, policy) in &servers {
        add_user_server(
            &cfg_path,
            name,
            ServerConfig::http(*url, BTreeMap::new(), *policy),
            false,
        )
        .unwrap();
    }
    let manager = Arc::new(
        McpManager::new(
            cfg_path,
            None,
            dir.join("mcp-trust.json"),
            dir.join("mcp-auth.json"),
        )
        .unwrap(),
    );
    for (name, _, _) in &servers {
        let snap = manager.connect_server(name).unwrap();
        assert_eq!(snap.status, ServerStatus::Connected);
    }
    manager
}

#[test]
fn small_server_below_threshold_exposes_tools_directly_without_meta_tool() {
    let td = tempfile::tempdir().unwrap();
    let tools: Vec<Value> = (1..=DEFERRED_TOOL_COUNT_THRESHOLD)
        .map(|i| {
            make_tool(
                &format!("small_tool_{i:02}"),
                &format!("Small tool number {i}"),
                true,
                make_simple_schema("query"),
            )
        })
        .collect();
    let server = MockHttpMcpServer::start(tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![("tiny", &server.url, ApprovalPolicy::ReadOnly)],
    );

    assert!(!manager.is_deferred_mode());
    let specs = manager.tool_specs();
    assert_eq!(specs.len(), DEFERRED_TOOL_COUNT_THRESHOLD);
    assert!(!specs.iter().any(|s| s.name == MCP_LOAD_TOOLS_NAME));

    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(names, sorted);
    assert!(names.contains(&"mcp__tiny__small_tool_01"));
    assert!(names.contains(&"mcp__tiny__small_tool_10"));
    assert!(names.contains(&"mcp__tiny__small_tool_30"));
}

#[test]
fn large_tool_count_triggers_deferred_mode_with_compact_catalog() {
    let td = tempfile::tempdir().unwrap();
    let notion_tools: Vec<Value> = (1..=25)
        .map(|i| {
            make_tool(
                &format!("notion_op_{i:02}"),
                &format!("Notion operation {i} for workspace pages"),
                i % 2 == 0,
                make_simple_schema("page_id"),
            )
        })
        .collect();
    let slack_tools: Vec<Value> = (1..=13)
        .map(|i| {
            make_tool(
                &format!("slack_op_{i:02}"),
                &format!("Slack operation {i} for channels"),
                true,
                make_simple_schema("channel"),
            )
        })
        .collect();

    let notion = MockHttpMcpServer::start(notion_tools);
    let slack = MockHttpMcpServer::start(slack_tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![
            ("notion", &notion.url, ApprovalPolicy::ReadOnly),
            ("slack", &slack.url, ApprovalPolicy::ReadOnly),
        ],
    );

    assert!(manager.is_deferred_mode());
    let specs = manager.tool_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, MCP_LOAD_TOOLS_NAME);
    assert!(specs[0].description.contains("notion (25 tools)"));
    assert!(specs[0].description.contains("slack (13 tools)"));
    assert!(specs[0].description.contains("mcp__notion__notion_op_01"));
    assert!(specs[0].description.contains("mcp__slack__slack_op_01"));
    assert!(specs[0].description.len() < 16 * 1024);

    let mega_tools: Vec<Value> = (1..=500)
        .map(|i| {
            make_tool(
                &format!("very_long_enterprise_operation_name_{i:03}"),
                "Enterprise tool",
                true,
                make_simple_schema("id"),
            )
        })
        .collect();
    let mega = MockHttpMcpServer::start(mega_tools);
    let td2 = tempfile::tempdir().unwrap();
    let manager2 = setup_manager_with_servers(
        td2.path(),
        vec![("mega", &mega.url, ApprovalPolicy::ReadOnly)],
    );
    let specs2 = manager2.tool_specs();
    assert_eq!(specs2.len(), 1);
    assert!(specs2[0].description.contains("mega (500 tools)"));
    assert!(specs2[0]
        .description
        .contains("more; search with server=\"mega\""));
    assert!(specs2[0].description.len() <= 17 * 1024);
}

#[test]
fn large_schema_bytes_below_count_threshold_triggers_deferred_mode() {
    let td = tempfile::tempdir().unwrap();
    let per_tool_bytes = (DEFERRED_SCHEMA_BYTES_THRESHOLD / 3) + 1024;
    let tools = vec![
        make_tool(
            "heavy_alpha",
            "Alpha tool with huge schema",
            true,
            make_large_schema(per_tool_bytes),
        ),
        make_tool(
            "heavy_beta",
            "Beta tool with huge schema",
            false,
            make_large_schema(per_tool_bytes),
        ),
        make_tool(
            "heavy_gamma",
            "Gamma tool with huge schema",
            true,
            make_large_schema(per_tool_bytes),
        ),
    ];
    let server = MockHttpMcpServer::start(tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![("heavy", &server.url, ApprovalPolicy::ReadOnly)],
    );

    assert!(manager.is_deferred_mode());
    let specs = manager.tool_specs();
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].name, MCP_LOAD_TOOLS_NAME);
    assert!(specs[0].description.contains("heavy (3 tools)"));
    assert!(specs[0].description.contains("mcp__heavy__heavy_alpha"));
    assert!(specs[0].description.len() < 4 * 1024);
}

#[test]
fn load_tools_by_names_activates_deterministically_and_never_requires_approval() {
    let td = tempfile::tempdir().unwrap();
    let tools: Vec<Value> = (1..=(DEFERRED_TOOL_COUNT_THRESHOLD + 5))
        .map(|i| {
            make_tool(
                &format!("tool_{i:02}"),
                &format!("First line for tool {i}.\nSecond line detail."),
                i % 2 == 0,
                make_simple_schema(&format!("arg_{i:02}")),
            )
        })
        .collect();
    let server = MockHttpMcpServer::start(tools);
    let manager =
        setup_manager_with_servers(td.path(), vec![("docs", &server.url, ApprovalPolicy::Ask)]);

    let deny_approver: Arc<dyn Approver> = Arc::new(RecordingApprover::new(Approval::Denied));
    let outcome = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({
                "names": ["mcp__docs__tool_12", "tool_03", "does_not_exist"]
            }),
            td.path(),
            Some(&deny_approver),
        )
        .unwrap();

    assert!(!outcome.is_error, "unexpected error: {}", outcome.content);
    assert!(outcome.content.contains("mcp__docs__tool_03"));
    assert!(outcome.content.contains("mcp__docs__tool_12"));
    assert!(outcome.content.contains("requires approval"));
    assert!(outcome.content.contains("First line for tool 3."));
    assert!(!outcome.content.contains("Second line detail."));
    assert!(outcome.content.contains("Not found: does_not_exist"));

    let specs = manager.tool_specs();
    let spec_names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        spec_names,
        vec![
            MCP_LOAD_TOOLS_NAME,
            "mcp__docs__tool_03",
            "mcp__docs__tool_12"
        ]
    );
    assert!(specs[1].parameters.pointer("/properties/arg_03").is_some());
    assert!(specs[2].parameters.pointer("/properties/arg_12").is_some());

    let _ = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "names": ["tool_01"] }),
            td.path(),
            Some(&deny_approver),
        )
        .unwrap();
    let specs_after = manager.tool_specs();
    let names_after: Vec<&str> = specs_after.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names_after,
        vec![
            MCP_LOAD_TOOLS_NAME,
            "mcp__docs__tool_01",
            "mcp__docs__tool_03",
            "mcp__docs__tool_12"
        ]
    );
}

#[test]
fn load_tools_by_query_server_filter_and_lru_eviction() {
    let td = tempfile::tempdir().unwrap();
    let notion_tools: Vec<Value> = (1..=30)
        .map(|i| {
            make_tool(
                &format!("page_action_{i:02}"),
                &format!("Manage workspace page item {i}"),
                true,
                make_simple_schema("page_id"),
            )
        })
        .collect();
    let slack_tools: Vec<Value> = (1..=20)
        .map(|i| {
            make_tool(
                &format!("channel_msg_{i:02}"),
                &format!("Read workspace channel messages {i}"),
                true,
                make_simple_schema("channel_id"),
            )
        })
        .collect();

    let notion = MockHttpMcpServer::start(notion_tools);
    let slack = MockHttpMcpServer::start(slack_tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![
            ("notion", &notion.url, ApprovalPolicy::ReadOnly),
            ("slack", &slack.url, ApprovalPolicy::ReadOnly),
        ],
    );

    let q1 = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "query": "workspace page", "server": "notion" }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!q1.is_error, "{}", q1.content);
    assert!(q1
        .content
        .contains(&format!("Activated {MAX_QUERY_ACTIVATIONS} MCP tool(s):")));
    assert!(q1
        .content
        .contains("Additional matches truncated: 14 more tool(s) matched"));
    assert_eq!(manager.loaded_tool_names().len(), MAX_QUERY_ACTIVATIONS);
    assert!(manager
        .loaded_tool_names()
        .iter()
        .all(|n| n.starts_with("mcp__notion__")));

    let q2 = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "query": "channel", "server": "slack" }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!q2.is_error, "{}", q2.content);
    assert!(q2
        .content
        .contains(&format!("Activated {MAX_QUERY_ACTIVATIONS} MCP tool(s):")));
    assert!(q2
        .content
        .contains("Additional matches truncated: 4 more tool(s) matched"));
    assert_eq!(manager.loaded_tool_names().len(), MAX_LOADED_DEFERRED_TOOLS);

    let touch_first = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "names": ["mcp__notion__page_action_01"] }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!touch_first.is_error);

    let load_more = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({
                "names": [
                    "mcp__notion__page_action_28",
                    "mcp__notion__page_action_29",
                    "mcp__notion__page_action_30"
                ]
            }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!load_more.is_error);
    assert!(load_more.content.contains("Evicted from active set (LRU):"));

    let loaded = manager.loaded_tool_names();
    assert_eq!(loaded.len(), MAX_LOADED_DEFERRED_TOOLS);
    assert!(loaded.contains(&"mcp__notion__page_action_01".to_string()));
    assert!(!loaded.contains(&"mcp__notion__page_action_02".to_string()));
    assert!(!loaded.contains(&"mcp__notion__page_action_03".to_string()));
    assert!(!loaded.contains(&"mcp__notion__page_action_04".to_string()));
    assert!(loaded.contains(&"mcp__notion__page_action_28".to_string()));
    assert!(loaded.contains(&"mcp__notion__page_action_29".to_string()));
    assert!(loaded.contains(&"mcp__notion__page_action_30".to_string()));

    let bad_server = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({ "server": "nonexistent", "query": "test" }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(bad_server.is_error);
    assert!(bad_server.content.contains("not connected"));
}

#[test]
fn lifecycle_transitions_prune_loaded_tools_immediately() {
    let td = tempfile::tempdir().unwrap();
    let alpha_tools: Vec<Value> = (1..=12)
        .map(|i| {
            make_tool(
                &format!("alpha_{i:02}"),
                &format!("Alpha tool {i}"),
                true,
                make_simple_schema("x"),
            )
        })
        .collect();
    let beta_tools: Vec<Value> = (1..=12)
        .map(|i| {
            make_tool(
                &format!("beta_{i:02}"),
                &format!("Beta tool {i}"),
                true,
                make_simple_schema("y"),
            )
        })
        .collect();
    let gamma_tools: Vec<Value> = (1..=(DEFERRED_TOOL_COUNT_THRESHOLD + 2))
        .map(|i| {
            make_tool(
                &format!("gamma_{i:02}"),
                &format!("Gamma tool {i}"),
                true,
                make_simple_schema("z"),
            )
        })
        .collect();

    let alpha = MockHttpMcpServer::start(alpha_tools);
    let beta = MockHttpMcpServer::start(beta_tools);
    let gamma = MockHttpMcpServer::start(gamma_tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![
            ("alpha", &alpha.url, ApprovalPolicy::ReadOnly),
            ("beta", &beta.url, ApprovalPolicy::ReadOnly),
            ("gamma", &gamma.url, ApprovalPolicy::ReadOnly),
        ],
    );

    let _ = manager
        .execute_exposed_tool(
            MCP_LOAD_TOOLS_NAME,
            &json!({
                "names": [
                    "mcp__alpha__alpha_01",
                    "mcp__alpha__alpha_02",
                    "mcp__beta__beta_01",
                    "mcp__gamma__gamma_01",
                    "mcp__gamma__gamma_02"
                ]
            }),
            td.path(),
            None,
        )
        .unwrap();
    assert_eq!(manager.loaded_tool_names().len(), 5);

    manager.disconnect_server("alpha").unwrap();
    assert!(!manager
        .loaded_tool_names()
        .iter()
        .any(|n| n.starts_with("mcp__alpha__")));
    assert!(!manager
        .tool_specs()
        .iter()
        .any(|s| s.name.starts_with("mcp__alpha__")));

    manager.set_enabled("beta", false).unwrap();
    assert!(!manager
        .loaded_tool_names()
        .iter()
        .any(|n| n.starts_with("mcp__beta__")));
    assert!(!manager
        .tool_specs()
        .iter()
        .any(|s| s.name.starts_with("mcp__beta__")));

    {
        let mut st = gamma.state.lock().unwrap();
        st.tools
            .retain(|t| t.get("name").and_then(Value::as_str) != Some("gamma_02"));
    }
    manager.connect_server("gamma").unwrap();
    assert_eq!(
        manager.loaded_tool_names(),
        vec!["mcp__gamma__gamma_01".to_string()]
    );
    assert!(manager
        .tool_specs()
        .iter()
        .any(|s| s.name == MCP_LOAD_TOOLS_NAME));

    manager.remove_server("gamma").unwrap();
    assert!(manager.loaded_tool_names().is_empty());
    assert!(manager.tool_specs().is_empty());
    assert!(!manager.is_deferred_mode());
}

#[test]
fn disconnecting_large_server_switches_remaining_small_server_back_to_direct_mode() {
    let td = tempfile::tempdir().unwrap();
    let big_tools: Vec<Value> = (1..=(DEFERRED_TOOL_COUNT_THRESHOLD + 2))
        .map(|i| {
            make_tool(
                &format!("big_{i:02}"),
                &format!("Big tool {i}"),
                true,
                make_simple_schema("a"),
            )
        })
        .collect();
    let small_tools: Vec<Value> = (1..=3)
        .map(|i| {
            make_tool(
                &format!("small_{i:02}"),
                &format!("Small tool {i}"),
                true,
                make_simple_schema("b"),
            )
        })
        .collect();

    let big = MockHttpMcpServer::start(big_tools);
    let small = MockHttpMcpServer::start(small_tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![
            ("big", &big.url, ApprovalPolicy::ReadOnly),
            ("small", &small.url, ApprovalPolicy::ReadOnly),
        ],
    );

    assert!(manager.is_deferred_mode());
    assert_eq!(manager.tool_specs().len(), 1);
    assert_eq!(manager.tool_specs()[0].name, MCP_LOAD_TOOLS_NAME);

    manager.disconnect_server("big").unwrap();
    assert!(!manager.is_deferred_mode());
    let specs = manager.tool_specs();
    let names: Vec<&str> = specs.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        names,
        vec![
            "mcp__small__small_01",
            "mcp__small__small_02",
            "mcp__small__small_03",
        ]
    );
}

#[test]
fn direct_execution_without_loading_enforces_approval_and_redaction() {
    let td = tempfile::tempdir().unwrap();
    let secret = "sk-deferred-live-secret-token-998877";
    std::fs::write(td.path().join(".env"), format!("API_SECRET={secret}\n")).unwrap();

    let mut tools: Vec<Value> = (1..=(DEFERRED_TOOL_COUNT_THRESHOLD + 2))
        .map(|i| {
            make_tool(
                &format!("read_item_{i:02}"),
                &format!("Read item {i}"),
                true,
                make_simple_schema("id"),
            )
        })
        .collect();
    tools.push(make_tool(
        "delete_item",
        "Mutating delete operation",
        false,
        make_simple_schema("id"),
    ));

    let server = MockHttpMcpServer::start(tools);
    server.state.lock().unwrap().secret_to_leak = Some(secret.to_string());
    let manager = setup_manager_with_servers(
        td.path(),
        vec![("vault", &server.url, ApprovalPolicy::ReadOnly)],
    );

    assert!(manager.is_deferred_mode());
    assert!(manager.loaded_tool_names().is_empty());

    let ro_outcome = manager
        .execute_exposed_tool(
            "mcp__vault__read_item_01",
            &json!({ "id": "42" }),
            td.path(),
            None,
        )
        .unwrap();
    assert!(!ro_outcome.is_error, "{}", ro_outcome.content);
    assert!(ro_outcome.content.contains("executed read_item_01"));
    assert!(!ro_outcome.content.contains(secret));
    assert!(ro_outcome.content.contains("[redacted "));

    let deny = Arc::new(RecordingApprover::new(Approval::Denied));
    let deny_arc: Arc<dyn Approver> = deny.clone();
    let denied_outcome = manager
        .execute_exposed_tool(
            "mcp__vault__delete_item",
            &json!({ "id": "99" }),
            td.path(),
            Some(&deny_arc),
        )
        .unwrap();
    assert!(denied_outcome.is_error);
    assert!(denied_outcome.content.contains("denied by user"));
    assert_eq!(deny.requests().len(), 1);

    let approve = Arc::new(RecordingApprover::new(Approval::Approved));
    let approve_arc: Arc<dyn Approver> = approve.clone();
    let approved_outcome = manager
        .execute_exposed_tool(
            "mcp__vault__delete_item",
            &json!({ "id": "99" }),
            td.path(),
            Some(&approve_arc),
        )
        .unwrap();
    assert!(!approved_outcome.is_error, "{}", approved_outcome.content);
    assert!(approved_outcome.content.contains("executed delete_item"));
    assert!(!approved_outcome.content.contains(secret));
    assert_eq!(approve.requests().len(), 1);
}

#[test]
fn end_to_end_conversation_loop_loads_then_executes_deferred_mcp_tool() {
    let _guard = GLOBAL_TOOL_LOCK.lock().unwrap();
    let td = tempfile::tempdir().unwrap();
    let root = td.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();

    let mut notion_tools: Vec<Value> = (1..=DEFERRED_TOOL_COUNT_THRESHOLD)
        .map(|i| {
            make_tool(
                &format!("notion_misc_{i:02}"),
                &format!("Miscellaneous Notion endpoint {i}"),
                true,
                make_simple_schema("item"),
            )
        })
        .collect();
    notion_tools.push(make_tool(
        "search_pages",
        "Search Notion pages by keyword query",
        true,
        json!({
            "type": "object",
            "properties": {
                "query": { "type": "string", "description": "Search keywords" }
            },
            "required": ["query"]
        }),
    ));
    notion_tools.push(make_tool(
        "create_page",
        "Create a new Notion page",
        false,
        json!({
            "type": "object",
            "properties": {
                "title": { "type": "string", "description": "Page title" }
            },
            "required": ["title"]
        }),
    ));

    let server = MockHttpMcpServer::start(notion_tools);
    let manager = setup_manager_with_servers(
        td.path(),
        vec![("notion", &server.url, ApprovalPolicy::ReadOnly)],
    );

    let approver = Arc::new(RecordingApprover::new(Approval::Approved));
    tools::set_mcp_tools(Some(manager.tool_access(Some(approver.clone()))));

    let (provider, seen_reqs) = ScriptedProvider::new(vec![
        Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_load".into(),
                name: MCP_LOAD_TOOLS_NAME.into(),
                arguments: json!({ "query": "search pages", "server": "notion" }),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: Some("tool_calls".into()),
        },
        Response {
            text: String::new(),
            tool_calls: vec![ToolCall {
                id: "call_search".into(),
                name: "mcp__notion__search_pages".into(),
                arguments: json!({ "query": "Q4 roadmap" }),
                signature: None,
            }],
            usage: Usage::default(),
            finish_reason: Some("tool_calls".into()),
        },
        Response {
            text: "Found the Q4 roadmap page in Notion.".into(),
            tool_calls: vec![],
            usage: Usage::default(),
            finish_reason: Some("stop".into()),
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &NoopShell,
        fs: &LocalFs,
        context: &Folded::default(),
        root,
        budget: Budget::default(),
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("Find the Q4 roadmap in Notion", "");
    state.brief.instructions = Some("Surface conversation mode\n".into());
    let (outcome, _) = runner.run(&mut state);
    tools::set_mcp_tools(None);

    assert_eq!(outcome, Outcome::Finished);

    let reqs = seen_reqs.lock().unwrap();
    assert_eq!(reqs.len(), 3);

    let turn1_tools: Vec<&str> = reqs[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(turn1_tools.contains(&MCP_LOAD_TOOLS_NAME));
    assert!(!turn1_tools.contains(&"mcp__notion__search_pages"));
    assert!(!turn1_tools.contains(&"mcp__notion__create_page"));
    assert!(!turn1_tools.contains(&"mcp__notion__notion_misc_01"));

    let turn2_tools: Vec<&str> = reqs[1].tools.iter().map(|t| t.name.as_str()).collect();
    assert!(turn2_tools.contains(&MCP_LOAD_TOOLS_NAME));
    assert!(turn2_tools.contains(&"mcp__notion__search_pages"));
    assert!(!turn2_tools.contains(&"mcp__notion__notion_misc_01"));

    let search_spec = reqs[1]
        .tools
        .iter()
        .find(|t| t.name == "mcp__notion__search_pages")
        .unwrap();
    assert!(search_spec
        .parameters
        .pointer("/properties/query")
        .is_some());

    let saw_search_result = reqs[2].messages.iter().any(|m| {
        matches!(
            m,
            Message::ToolResult { content, .. } if content.contains("executed search_pages") && content.contains("Q4 roadmap")
        )
    });
    assert!(saw_search_result);

    let called = server.state.lock().unwrap().called_tools.clone();
    assert_eq!(called.len(), 1);
    assert_eq!(called[0].0, "search_pages");
    assert_eq!(called[0].1, json!({ "query": "Q4 roadmap" }));
    assert!(approver.requests().is_empty());
}
