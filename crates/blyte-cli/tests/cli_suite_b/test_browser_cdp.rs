use std::collections::HashSet;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use blyte_cli::attachments::base64_encode;
use blyte_cli::browser::ax::{normalize_ref, parse_ax_tree_with_limits};
use blyte_cli::browser::cdp::{CdpClient, MAX_CONSOLE_ENTRIES, MAX_NETWORK_ENTRIES};
use blyte_cli::browser::launch::{
    build_chrome_args, discover_browser_binary_with, parse_devtools_listening_line, LaunchConfig,
    LaunchedBrowser, BROWSER_BIN_ENV,
};
use blyte_cli::browser::ws::{compute_accept_key, parse_loopback_ws_url, WsClient, WsMessage};
use blyte_cli::browser::{
    base64_decode, parse_png_dimensions, validate_navigation_url, BrowserAction, BrowserSession,
    ScrollDirection,
};
use serde_json::{json, Value};

const ONE_BY_ONE_PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H', b'D', b'R',
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x08, 0x02, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
    0x00,
];

fn read_http_upgrade_request(stream: &mut TcpStream) -> (String, String) {
    let mut raw = Vec::new();
    let mut b = [0u8; 1];
    while raw.len() < 8192 {
        stream.read_exact(&mut b).expect("read upgrade request");
        raw.push(b[0]);
        if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
            break;
        }
    }
    let text = String::from_utf8(raw).expect("utf8 upgrade headers");
    let mut key = String::new();
    for line in text.split("\r\n") {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                key = val.trim().to_string();
            }
        }
    }
    assert!(!key.is_empty(), "client missing Sec-WebSocket-Key: {text}");
    (text, key)
}

fn send_http_upgrade_response(stream: &mut TcpStream, client_key: &str) {
    let accept = compute_accept_key(client_key);
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         \r\n"
    );
    stream.write_all(resp.as_bytes()).expect("write 101");
    stream.flush().expect("flush 101");
}

fn read_client_ws_frame(stream: &mut TcpStream) -> Option<(u8, bool, Vec<u8>)> {
    let mut head = [0u8; 2];
    if stream.read_exact(&mut head).is_err() {
        return None;
    }
    let opcode = head[0] & 0x0F;
    let masked = (head[1] & 0x80) != 0;
    let len_code = head[1] & 0x7F;
    let payload_len: usize = match len_code {
        0..=125 => len_code as usize,
        126 => {
            let mut ext = [0u8; 2];
            stream.read_exact(&mut ext).ok()?;
            u16::from_be_bytes(ext) as usize
        }
        127 => {
            let mut ext = [0u8; 8];
            stream.read_exact(&mut ext).ok()?;
            u64::from_be_bytes(ext) as usize
        }
        _ => unreachable!(),
    };
    let mask = if masked {
        let mut m = [0u8; 4];
        stream.read_exact(&mut m).ok()?;
        Some(m)
    } else {
        None
    };
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        stream.read_exact(&mut payload).ok()?;
    }
    if let Some(m) = mask {
        for (i, byte) in payload.iter_mut().enumerate() {
            *byte ^= m[i & 3];
        }
    }
    Some((opcode, masked, payload))
}

fn is_client_disconnect(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::BrokenPipe
            | std::io::ErrorKind::ConnectionReset
            | std::io::ErrorKind::ConnectionAborted
    )
}

fn write_server_ws_frame(stream: &mut TcpStream, fin: bool, opcode: u8, payload: &[u8]) {
    let mut header = Vec::with_capacity(10);
    header.push((if fin { 0x80 } else { 0x00 }) | (opcode & 0x0F));
    let len = payload.len();
    if len < 126 {
        header.push(len as u8);
    } else if len <= u16::MAX as usize {
        header.push(126);
        header.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        header.push(127);
        header.extend_from_slice(&(len as u64).to_be_bytes());
    }
    if let Err(err) = stream.write_all(&header) {
        if is_client_disconnect(&err) {
            return;
        }
        panic!("write server ws header: {err}");
    }
    if !payload.is_empty() {
        if let Err(err) = stream.write_all(payload) {
            if is_client_disconnect(&err) {
                return;
            }
            panic!("write server ws payload: {err}");
        }
    }
    if let Err(err) = stream.flush() {
        if is_client_disconnect(&err) {
            return;
        }
        panic!("flush server ws frame: {err}");
    }
}

#[test]
fn websocket_handshake_masking_fragmented_frames_and_ping_pong() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept client");
        let (req_head, key) = read_http_upgrade_request(&mut stream);
        assert!(req_head.starts_with("GET /devtools/page/test HTTP/1.1\r\n"));
        send_http_upgrade_response(&mut stream, &key);

        let (op, masked, payload) = read_client_ws_frame(&mut stream).expect("read text frame");
        assert_eq!(op, 0x1);
        assert!(masked, "RFC 6455 requires client-to-server masking");
        assert_eq!(String::from_utf8(payload).unwrap(), "hello-cdp");

        write_server_ws_frame(&mut stream, false, 0x1, b"frag-1-");
        write_server_ws_frame(&mut stream, true, 0x9, b"hb-42");

        let (pong_op, pong_masked, pong_payload) =
            read_client_ws_frame(&mut stream).expect("read pong reply");
        assert_eq!(pong_op, 0xA);
        assert!(pong_masked);
        assert_eq!(pong_payload, b"hb-42");

        write_server_ws_frame(&mut stream, false, 0x0, b"frag-2-");
        write_server_ws_frame(&mut stream, true, 0x0, b"done");

        write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8, b'o', b'k']);
        let (close_op, close_masked, _) =
            read_client_ws_frame(&mut stream).expect("read close ack");
        assert_eq!(close_op, 0x8);
        assert!(close_masked);
    });

    let ws_url = format!("ws://127.0.0.1:{}/devtools/page/test", addr.port());
    let mut client =
        WsClient::connect_with_timeout(&ws_url, Duration::from_secs(5)).expect("connect ws client");
    client.send_text("hello-cdp").expect("send text");

    let msg = client.recv().expect("recv reassembled fragmented text");
    assert_eq!(msg, WsMessage::Text("frag-1-frag-2-done".to_string()));

    let close_msg = client.recv().expect("recv close");
    assert_eq!(close_msg, WsMessage::Close(Some(1000), "ok".to_string()));

    server.join().expect("server thread cleanly finished");
}

#[test]
fn websocket_rejects_oversized_frame_and_non_loopback_hosts() {
    assert!(parse_loopback_ws_url("ws://10.0.0.5:9222/ws").is_err());
    assert!(parse_loopback_ws_url("wss://127.0.0.1:9222/ws").is_err());

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);
        let big = vec![b'a'; 256];
        write_server_ws_frame(&mut stream, true, 0x1, &big);
    });

    let ws_url = format!("ws://127.0.0.1:{}/limit", addr.port());
    let mut client = WsClient::connect(&ws_url).expect("connect");
    client.set_max_frame_bytes(64);
    let err = client.recv().expect_err("expected frame size rejection");
    assert!(err.contains("exceeds limit"), "unexpected error: {err}");
    server.join().unwrap();
}

#[test]
fn browser_session_is_lazy_and_rejects_unsafe_url_schemes_without_launching() {
    let mut session = BrowserSession::new();
    assert!(
        !session.is_running(),
        "BrowserSession::new must not launch Chrome"
    );

    for blocked in [
        "file:///etc/passwd",
        "chrome://settings",
        "chrome-extension://abcdef/index.html",
        "javascript:alert(1)",
        "data:text/html,<h1>hi</h1>",
        "about:blank",
        "ftp://example.com/file",
        "",
    ] {
        let err = session
            .open(blocked, None)
            .expect_err(&format!("expected URL `{blocked}` to be rejected"));
        assert!(!err.is_empty());
        assert!(
            !session.is_running(),
            "rejected URL `{blocked}` must not trigger Chrome launch"
        );
    }

    assert!(validate_navigation_url("http://localhost:3000/app").is_ok());
    assert!(validate_navigation_url("http://127.0.0.1:8080/health").is_ok());
    assert!(validate_navigation_url("https://example.com/docs").is_ok());

    let closed = session.close().expect("close idle session is safe no-op");
    assert!(closed.text.contains("closed"));
}

#[derive(Default)]
struct MockCdpState {
    commands: Vec<(String, Value)>,
    current_url: String,
    current_title: String,
}

fn spawn_mock_cdp_server(
    fail_box_model_for: HashSet<i64>,
) -> (String, Arc<Mutex<MockCdpState>>, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock cdp");
    let port = listener.local_addr().unwrap().port();
    let state = Arc::new(Mutex::new(MockCdpState {
        commands: Vec::new(),
        current_url: "about:blank".to_string(),
        current_title: String::new(),
    }));
    let server_state = Arc::clone(&state);

    let handle = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept cdp client");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        let png_b64 = base64_encode(ONE_BY_ONE_PNG);

        while let Some((opcode, masked, payload)) = read_client_ws_frame(&mut stream) {
            assert!(masked, "CDP client frames must be masked");
            if opcode == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if opcode != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).expect("valid cdp json");
            let id = msg["id"].as_u64().expect("cdp request id");
            let method = msg["method"].as_str().expect("cdp method").to_string();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

            {
                let mut guard = server_state.lock().unwrap();
                guard.commands.push((method.clone(), params.clone()));
            }

            let response = match method.as_str() {
                "Page.enable"
                | "Runtime.enable"
                | "DOM.enable"
                | "Accessibility.enable"
                | "Network.enable" => {
                    json!({ "id": id, "result": {} })
                }
                "Page.addScriptToEvaluateOnNewDocument" => {
                    json!({ "id": id, "result": { "identifier": "1" } })
                }
                "Page.navigate" => {
                    let url = params["url"].as_str().unwrap_or("").to_string();
                    {
                        let mut guard = server_state.lock().unwrap();
                        guard.current_url = url.clone();
                        guard.current_title = "Mock Dev App".to_string();
                    }
                    let console_evt = json!({
                        "method": "Runtime.consoleAPICalled",
                        "params": {
                            "type": "warning",
                            "args": [
                                { "type": "string", "value": "deprecated API" },
                                { "type": "number", "value": 42 }
                            ],
                            "stackTrace": {
                                "callFrames": [{ "url": url, "lineNumber": 9 }]
                            }
                        }
                    });
                    write_server_ws_frame(
                        &mut stream,
                        true,
                        0x1,
                        console_evt.to_string().as_bytes(),
                    );
                    let exc_evt = json!({
                        "method": "Runtime.exceptionThrown",
                        "params": {
                            "exceptionDetails": {
                                "text": "Uncaught",
                                "url": "http://localhost:3000/app.js",
                                "lineNumber": 21,
                                "exception": { "description": "TypeError: cannot read x" }
                            }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, exc_evt.to_string().as_bytes());
                    let load_evt = json!({
                        "method": "Page.loadEventFired",
                        "params": { "timestamp": 123.45 }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, load_evt.to_string().as_bytes());
                    json!({ "id": id, "result": { "frameId": "F1" } })
                }
                "Accessibility.getFullAXTree" => {
                    json!({
                        "id": id,
                        "result": {
                            "nodes": [
                                {
                                    "nodeId": "1",
                                    "ignored": false,
                                    "role": { "value": "RootWebArea" },
                                    "name": { "value": "Mock Dev App" },
                                    "childIds": ["2", "3", "4", "5"]
                                },
                                {
                                    "nodeId": "2",
                                    "ignored": false,
                                    "role": { "value": "heading" },
                                    "name": { "value": "Welcome" },
                                    "properties": [{ "name": "level", "value": { "value": 1 } }],
                                    "childIds": []
                                },
                                {
                                    "nodeId": "3",
                                    "ignored": false,
                                    "role": { "value": "textbox" },
                                    "name": { "value": "Search" },
                                    "value": { "value": "" },
                                    "backendDOMNodeId": 501,
                                    "childIds": []
                                },
                                {
                                    "nodeId": "4",
                                    "ignored": false,
                                    "role": { "value": "button" },
                                    "name": { "value": "Submit" },
                                    "backendDOMNodeId": 502,
                                    "childIds": []
                                },
                                {
                                    "nodeId": "5",
                                    "ignored": false,
                                    "role": { "value": "checkbox" },
                                    "name": { "value": "Dark mode" },
                                    "backendDOMNodeId": 503,
                                    "properties": [
                                        { "name": "checked", "value": { "value": true } }
                                    ],
                                    "childIds": []
                                }
                            ]
                        }
                    })
                }
                "DOM.scrollIntoViewIfNeeded" => json!({ "id": id, "result": {} }),
                "DOM.getBoxModel" => {
                    let dom_id = params["backendNodeId"].as_i64().unwrap_or(0);
                    if fail_box_model_for.contains(&dom_id) {
                        json!({
                            "id": id,
                            "error": { "code": -32000, "message": "Could not compute box model" }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": {
                                "model": {
                                    "content": [100.0, 200.0, 200.0, 200.0, 200.0, 240.0, 100.0, 240.0]
                                }
                            }
                        })
                    }
                }
                "DOM.resolveNode" => {
                    let dom_id = params["backendNodeId"].as_i64().unwrap_or(0);
                    json!({
                        "id": id,
                        "result": { "object": { "objectId": format!("obj-{dom_id}") } }
                    })
                }
                "Runtime.callFunctionOn" => {
                    let decl = params["functionDeclaration"].as_str().unwrap_or("");
                    if decl.contains("getBoundingClientRect") {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "object", "value": { "x": 310.0, "y": 420.0 } } }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": true } }
                        })
                    }
                }
                "Input.dispatchMouseEvent" | "Input.insertText" | "Input.dispatchKeyEvent" => {
                    json!({ "id": id, "result": {} })
                }
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("document.title") && expr.contains("location.href") {
                        let guard = server_state.lock().unwrap();
                        json!({
                            "id": id,
                            "result": {
                                "result": {
                                    "type": "object",
                                    "value": {
                                        "title": guard.current_title,
                                        "url": guard.current_url,
                                    }
                                }
                            }
                        })
                    } else if expr.contains("querySelector")
                        && expr.contains("getBoundingClientRect")
                    {
                        json!({
                            "id": id,
                            "result": {
                                "result": { "type": "object", "value": { "x": 45.0, "y": 55.0 } }
                            }
                        })
                    } else if expr.contains("querySelector") && expr.contains("focus()") {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": true } }
                        })
                    } else if expr.contains("window.scroll") {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "object", "value": { "x": 0, "y": 600 } } }
                        })
                    } else if expr == "throw new Error('boom')" {
                        json!({
                            "id": id,
                            "result": {
                                "exceptionDetails": {
                                    "text": "Uncaught",
                                    "exception": { "description": "Error: boom" }
                                }
                            }
                        })
                    } else if expr == "1 + 2" {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "number", "value": 3 } }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "string", "value": format!("eval:{expr}") } }
                        })
                    }
                }
                "Page.captureScreenshot" => {
                    json!({
                        "id": id,
                        "result": { "data": png_b64 }
                    })
                }
                other => {
                    json!({
                        "id": id,
                        "error": { "code": -32601, "message": format!("unhandled method {other}") }
                    })
                }
            };

            write_server_ws_frame(&mut stream, true, 0x1, response.to_string().as_bytes());
        }
    });

    (
        format!("ws://127.0.0.1:{port}/devtools/page/mock"),
        state,
        handle,
    )
}

#[test]
fn browser_session_end_to_end_against_mock_cdp_server() {
    let mut fail_box = HashSet::new();
    fail_box.insert(503);
    let (ws_url, state, server_handle) = spawn_mock_cdp_server(fail_box);

    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect mock cdp");
    session.set_timings(Duration::from_secs(2), Duration::ZERO);
    assert!(session.is_running());

    let opened = session
        .execute(BrowserAction::Open {
            url: "http://localhost:3000/dashboard".to_string(),
            visible: None,
        })
        .expect("open localhost url");
    assert_eq!(opened.title.as_deref(), Some("Mock Dev App"));
    assert_eq!(
        opened.url.as_deref(),
        Some("http://localhost:3000/dashboard")
    );
    assert!(opened.text.contains("[e1] textbox \"Search\""));
    assert!(opened.text.contains("[e2] button \"Submit\""));
    assert!(opened.text.contains("[e3] checkbox \"Dark mode\" checked"));

    let snap = session.execute(BrowserAction::Snapshot).expect("snapshot");
    assert!(snap.text.contains("heading[1] \"Welcome\""));
    assert!(snap.text.contains("[e2] button \"Submit\""));

    let clicked_ref = session
        .execute(BrowserAction::Click {
            target: "[e2]".to_string(),
        })
        .expect("click by ref via getBoxModel");
    assert!(
        clicked_ref.text.contains("(150.0, 220.0)"),
        "{}",
        clicked_ref.text
    );

    let clicked_fallback = session
        .click("e3")
        .expect("click by ref via resolveNode fallback");
    assert!(
        clicked_fallback.text.contains("(310.0, 420.0)"),
        "{}",
        clicked_fallback.text
    );

    let clicked_css = session.click("#custom-btn").expect("click by css selector");
    assert!(
        clicked_css.text.contains("(45.0, 55.0)"),
        "{}",
        clicked_css.text
    );

    let typed = session
        .execute(BrowserAction::TypeText {
            target: "e1".to_string(),
            text: "rust cdp".to_string(),
            clear: Some(true),
            submit: Some(true),
        })
        .expect("type_text with clear and submit");
    assert!(typed.text.contains("Typed 8 chars"));
    assert!(typed.text.contains("Enter"));

    let typed_css = session
        .type_text("input[name=q]", "hello", false, false)
        .expect("type_text via css");
    assert!(typed_css.text.contains("Typed 5 chars"));

    let pressed = session
        .execute(BrowserAction::Press {
            key: "ArrowDown".to_string(),
        })
        .expect("press ArrowDown");
    assert!(pressed.text.contains("ArrowDown"));

    let scrolled = session
        .execute(BrowserAction::Scroll {
            direction: Some(ScrollDirection::Down),
            amount: Some(500),
        })
        .expect("scroll down");
    assert!(scrolled.text.contains("Scrolled Down"));

    let eval_ok = session
        .execute(BrowserAction::Eval {
            expression: "1 + 2".to_string(),
        })
        .expect("eval 1 + 2");
    assert_eq!(eval_ok.text, "3");

    let eval_err = session
        .eval("throw new Error('boom')")
        .expect_err("expected js exception error");
    assert!(eval_err.contains("Error: boom"), "err={eval_err}");

    let console_res = session
        .execute(BrowserAction::Console { clear: Some(false) })
        .expect("console");
    let entries = console_res.console.expect("console entries");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].level, "warning");
    assert_eq!(entries[0].text, "deprecated API 42");
    assert_eq!(entries[0].line, Some(10));
    assert_eq!(entries[1].level, "exception");
    assert!(entries[1].text.contains("TypeError: cannot read x"));
    assert_eq!(entries[1].line, Some(22));

    let cleared = session.console(true).expect("console clear");
    assert_eq!(cleared.console.unwrap().len(), 2);
    let after_clear = session.console(false).expect("console empty after clear");
    assert!(after_clear.console.unwrap().is_empty());

    let shot = session
        .execute(BrowserAction::Screenshot {
            full_page: Some(true),
        })
        .expect("screenshot");
    let img = shot.screenshot.expect("screenshot payload");
    assert_eq!(img.mime_type, "image/png");
    assert_eq!(img.bytes, ONE_BY_ONE_PNG);
    assert_eq!(img.width, Some(2));
    assert_eq!(img.height, Some(3));
    assert_eq!(base64_decode(&img.base64_data).unwrap(), ONE_BY_ONE_PNG);
    assert!(shot.text.contains("full-page PNG screenshot"));
    assert!(shot.text.contains("2x3"));

    session
        .execute(BrowserAction::Close)
        .expect("close session");
    assert!(!session.is_running());

    server_handle.join().expect("mock cdp server exited");

    let recorded = state.lock().unwrap();
    let methods: Vec<&str> = recorded.commands.iter().map(|(m, _)| m.as_str()).collect();
    assert!(methods.contains(&"Page.navigate"));
    assert!(methods.contains(&"Network.enable"));
    assert!(methods.contains(&"Accessibility.getFullAXTree"));
    assert!(methods.contains(&"DOM.scrollIntoViewIfNeeded"));
    assert!(methods.contains(&"DOM.getBoxModel"));
    assert!(methods.contains(&"DOM.resolveNode"));
    assert!(methods.contains(&"Input.dispatchMouseEvent"));
    assert!(methods.contains(&"Input.insertText"));
    assert!(methods.contains(&"Input.dispatchKeyEvent"));
    assert!(methods.contains(&"Page.captureScreenshot"));

    let full_page_param = recorded
        .commands
        .iter()
        .find(|(m, _)| m == "Page.captureScreenshot")
        .and_then(|(_, p)| p["captureBeyondViewport"].as_bool());
    assert_eq!(full_page_param, Some(true));

    let press_down = recorded.commands.iter().find(|(m, p)| {
        m == "Input.dispatchKeyEvent"
            && p["type"].as_str() == Some("keyDown")
            && p["key"].as_str() == Some("ArrowDown")
    });
    assert!(press_down.is_some(), "expected ArrowDown keyDown event");
}

#[test]
fn console_buffer_caps_at_100_most_recent_entries() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            if method == "Runtime.evaluate" {
                for i in 0..130 {
                    let evt = json!({
                        "method": "Runtime.consoleAPICalled",
                        "params": {
                            "type": "log",
                            "args": [{ "type": "string", "value": format!("msg-{i}") }]
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                let resp = json!({ "id": id, "result": { "result": { "type": "string", "value": "ok" } } });
                write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
            } else {
                let resp = json!({ "id": id, "result": {} });
                write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
            }
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/cap");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect");
    session.eval("emitLogs()").expect("eval");
    let console = session.console(false).expect("console");
    let entries = console.console.unwrap();
    assert_eq!(entries.len(), MAX_CONSOLE_ENTRIES);
    assert_eq!(entries.first().unwrap().text, "msg-30");
    assert_eq!(entries.last().unwrap().text, "msg-129");
    session.close().unwrap();
    server.join().unwrap();
}

#[test]
fn chrome_discovery_supports_env_override_and_macos_linux_defaults() {
    let custom = Path::new("/opt/custom/chrome");
    let res = discover_browser_binary_with(
        Some("/opt/custom/chrome"),
        "linux",
        None,
        &|p| p == custom,
        &|_| None,
    )
    .expect("env absolute path override");
    assert_eq!(res, custom);

    let err = discover_browser_binary_with(
        Some("/does/not/exist/chrome"),
        "macos",
        None,
        &|_| false,
        &|_| None,
    )
    .expect_err("missing env override should error");
    assert!(err.contains(BROWSER_BIN_ENV), "err={err}");

    let env_cmd =
        discover_browser_binary_with(Some("my-chromium"), "linux", None, &|_| false, &|name| {
            (name == "my-chromium").then(|| PathBuf::from("/usr/local/bin/my-chromium"))
        })
        .expect("env command override in PATH");
    assert_eq!(env_cmd, PathBuf::from("/usr/local/bin/my-chromium"));

    let mac_chrome = Path::new("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome");
    let mac = discover_browser_binary_with(
        None,
        "macos",
        Some(Path::new("/Users/tester")),
        &|p| p == mac_chrome,
        &|_| None,
    )
    .expect("macOS system Chrome");
    assert_eq!(mac, mac_chrome);

    let mac_home_chromium =
        Path::new("/Users/tester/Applications/Chromium.app/Contents/MacOS/Chromium");
    let mac_home = discover_browser_binary_with(
        None,
        "macos",
        Some(Path::new("/Users/tester")),
        &|p| p == mac_home_chromium,
        &|_| None,
    )
    .expect("macOS home Chromium");
    assert_eq!(mac_home, mac_home_chromium);

    let linux = discover_browser_binary_with(None, "linux", None, &|_| false, &|name| {
        (name == "chromium-browser").then(|| PathBuf::from("/usr/bin/chromium-browser"))
    })
    .expect("Linux PATH chromium-browser");
    assert_eq!(linux, PathBuf::from("/usr/bin/chromium-browser"));

    let missing =
        discover_browser_binary_with(None, "linux", None, &|_| false, &|_| None).unwrap_err();
    assert!(missing.contains(BROWSER_BIN_ENV));

    let headless_args = build_chrome_args(Path::new("/tmp/isolated-profile"), false);
    assert!(headless_args.contains(&"--remote-debugging-port=0".to_string()));
    assert!(headless_args.contains(&"--user-data-dir=/tmp/isolated-profile".to_string()));
    assert!(headless_args.contains(&"--headless=new".to_string()));

    let visible_args = build_chrome_args(Path::new("/tmp/isolated-profile"), true);
    assert!(!visible_args.iter().any(|a| a.starts_with("--headless")));

    assert_eq!(
        parse_devtools_listening_line(
            "DevTools listening on ws://127.0.0.1:54321/devtools/browser/abc-123"
        ),
        Some("ws://127.0.0.1:54321/devtools/browser/abc-123".to_string())
    );
}

#[test]
fn ax_snapshot_truncates_cleanly_and_helpers_parse_png() {
    let mut nodes = vec![json!({
        "nodeId": "0",
        "ignored": false,
        "role": { "value": "RootWebArea" },
        "name": { "value": "Huge Page" },
        "childIds": (1..=30).map(|i| i.to_string()).collect::<Vec<_>>()
    })];
    for i in 1..=30 {
        nodes.push(json!({
            "nodeId": i.to_string(),
            "ignored": false,
            "role": { "value": "button" },
            "name": { "value": format!("Action Button {i}") },
            "backendDOMNodeId": 1000 + i,
            "childIds": []
        }));
    }
    let snap =
        parse_ax_tree_with_limits(&json!({ "nodes": nodes }), 200, 100).expect("valid ax tree");
    assert!(snap.truncated);
    assert!(snap.text.contains("[snapshot truncated]"));
    assert_eq!(normalize_ref("[e1]"), Some("e1".to_string()));
    assert_eq!(parse_png_dimensions(ONE_BY_ONE_PNG), Some((2, 3)));
    assert_eq!(parse_png_dimensions(b"not-a-png"), None);
}

#[cfg(unix)]
#[test]
fn launched_browser_discovers_page_target_and_cleans_up_temp_profile_on_drop() {
    use std::os::unix::fs::PermissionsExt;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock devtools http");
    let port = listener.local_addr().unwrap().port();
    let expected_ws = format!("ws://127.0.0.1:{port}/devtools/page/fake-1");
    let expected_ws_server = expected_ws.clone();

    let http_server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept devtools http");
        let mut req = [0u8; 1024];
        let _ = stream.read(&mut req);
        let body = json!([{
            "id": "fake-1",
            "type": "page",
            "webSocketDebuggerUrl": expected_ws_server,
        }])
        .to_string();
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        stream.write_all(resp.as_bytes()).expect("write /json/list");
    });

    let script_dir = tempfile::tempdir().expect("tempdir for fake browser script");
    let fake_bin = script_dir.path().join("fake-chrome.sh");
    let script = format!(
        "#!/bin/sh\necho \"DevTools listening on ws://127.0.0.1:{port}/devtools/browser/mock\" >&2\nexec sleep 30\n"
    );
    std::fs::write(&fake_bin, script).expect("write fake chrome script");
    std::fs::set_permissions(&fake_bin, std::fs::Permissions::from_mode(0o755))
        .expect("chmod fake chrome script");

    let profile_dir = {
        let browser = LaunchedBrowser::launch(&LaunchConfig {
            visible: false,
            binary: Some(fake_bin),
            startup_timeout: Duration::from_secs(5),
            ephemeral: true,
        })
        .expect("launch fake browser");
        assert_eq!(browser.devtools_port(), port);
        assert_eq!(browser.page_ws_url(), expected_ws);
        let dir = browser.user_data_dir().to_path_buf();
        assert!(
            dir.exists(),
            "isolated profile dir should exist while running"
        );
        dir
    };

    assert!(
        !profile_dir.exists(),
        "isolated profile dir should be deleted on Drop: {}",
        profile_dir.display()
    );
    http_server.join().expect("mock devtools http exited");
}

#[test]
fn cdp_client_errors_on_malformed_error_and_missing_result_responses() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            let resp = match method {
                "Test.missingErrorCode" => json!({
                    "id": id,
                    "error": { "message": "boom" }
                }),
                "Test.missingErrorMessage" => json!({
                    "id": id,
                    "error": { "code": -32000 }
                }),
                "Test.missingResult" => json!({
                    "id": id
                }),
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/cdp-errors");
    let mut client = CdpClient::connect(&ws_url).expect("connect cdp");

    let err_code = client
        .send("Test.missingErrorCode", json!({}))
        .expect_err("missing error.code must fail");
    assert!(err_code.contains("error.code"), "err={err_code}");

    let err_msg = client
        .send("Test.missingErrorMessage", json!({}))
        .expect_err("missing error.message must fail");
    assert!(err_msg.contains("error.message"), "err={err_msg}");

    let err_result = client
        .send("Test.missingResult", json!({}))
        .expect_err("missing result must fail");
    assert!(err_result.contains("result"), "err={err_result}");

    client.close();
    server.join().unwrap();
}

#[test]
fn cdp_client_errors_on_malformed_console_and_exception_events() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            match method {
                "Test.consoleMissingType" => {
                    let evt = json!({
                        "method": "Runtime.consoleAPICalled",
                        "params": {
                            "args": [{ "type": "string", "value": "hi" }]
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.exceptionMissingText" => {
                    let evt = json!({
                        "method": "Runtime.exceptionThrown",
                        "params": {
                            "exceptionDetails": {
                                "exception": { "description": "ReferenceError: x" }
                            }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                _ => {
                    let resp = json!({ "id": id, "result": {} });
                    write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
                }
            }
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/cdp-events");
    let mut client = CdpClient::connect(&ws_url).expect("connect cdp");

    let err_console = client
        .send("Test.consoleMissingType", json!({}))
        .expect_err("console event missing type must fail");
    assert!(err_console.contains("params.type"), "err={err_console}");

    let err_exc = client
        .send("Test.exceptionMissingText", json!({}))
        .expect_err("exception event missing text must fail");
    assert!(err_exc.contains("exceptionDetails.text"), "err={err_exc}");

    client.close();
    server.join().unwrap();
}

#[test]
fn cdp_client_errors_on_malformed_network_events() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            match method {
                "Test.requestMissingMethod" => {
                    let evt = json!({
                        "method": "Network.requestWillBeSent",
                        "params": {
                            "requestId": "req-1",
                            "request": { "url": "http://localhost:3000/a" }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.requestEmptyMethod" => {
                    let evt = json!({
                        "method": "Network.requestWillBeSent",
                        "params": {
                            "requestId": "req-2",
                            "request": { "method": "", "url": "http://localhost:3000/b" }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.requestMissingUrl" => {
                    let evt = json!({
                        "method": "Network.requestWillBeSent",
                        "params": {
                            "requestId": "req-3",
                            "request": { "method": "POST" }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.responseUntrackedMethod" => {
                    let evt = json!({
                        "method": "Network.responseReceived",
                        "params": {
                            "requestId": "untracked-1",
                            "response": {
                                "url": "http://localhost:3000/untracked",
                                "status": 200
                            }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.responseMissingUrl" => {
                    let evt = json!({
                        "method": "Network.responseReceived",
                        "params": {
                            "requestId": "untracked-2",
                            "response": { "status": 200 }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.loadingFailedUntracked" => {
                    let evt = json!({
                        "method": "Network.loadingFailed",
                        "params": {
                            "requestId": "untracked-3",
                            "errorText": "net::ERR_FAILED"
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.loadingFailedMissingErrorText" => {
                    let req = json!({
                        "method": "Network.requestWillBeSent",
                        "params": {
                            "requestId": "req-fail-1",
                            "request": { "method": "GET", "url": "http://localhost:3000/fail1" }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, req.to_string().as_bytes());
                    let evt = json!({
                        "method": "Network.loadingFailed",
                        "params": {
                            "requestId": "req-fail-1"
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                "Test.loadingFailedCanceledMissingErrorText" => {
                    let req = json!({
                        "method": "Network.requestWillBeSent",
                        "params": {
                            "requestId": "req-fail-2",
                            "request": { "method": "GET", "url": "http://localhost:3000/fail2" }
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, req.to_string().as_bytes());
                    let evt = json!({
                        "method": "Network.loadingFailed",
                        "params": {
                            "requestId": "req-fail-2",
                            "canceled": true
                        }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                }
                _ => {
                    let resp = json!({ "id": id, "result": {} });
                    write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
                }
            }
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/cdp-network-events");
    let mut client = CdpClient::connect(&ws_url).expect("connect cdp");

    let err_missing_method = client
        .send("Test.requestMissingMethod", json!({}))
        .expect_err("requestWillBeSent missing method must fail");
    assert!(
        err_missing_method.contains("request.method"),
        "err={err_missing_method}"
    );

    let err_empty_method = client
        .send("Test.requestEmptyMethod", json!({}))
        .expect_err("requestWillBeSent empty method must fail");
    assert!(
        err_empty_method.contains("request.method"),
        "err={err_empty_method}"
    );

    let err_missing_url = client
        .send("Test.requestMissingUrl", json!({}))
        .expect_err("requestWillBeSent missing url must fail");
    assert!(
        err_missing_url.contains("request.url"),
        "err={err_missing_url}"
    );

    let err_resp_method = client
        .send("Test.responseUntrackedMethod", json!({}))
        .expect_err("responseReceived without tracked request must fail");
    assert!(
        err_resp_method.contains("method") && err_resp_method.contains("untracked-1"),
        "err={err_resp_method}"
    );

    let err_resp_url = client
        .send("Test.responseMissingUrl", json!({}))
        .expect_err("responseReceived missing response.url and tracked url must fail");
    assert!(err_resp_url.contains("response.url"), "err={err_resp_url}");

    let err_failed_untracked = client
        .send("Test.loadingFailedUntracked", json!({}))
        .expect_err("loadingFailed without tracked request must fail");
    assert!(
        err_failed_untracked.contains("method")
            && err_failed_untracked.contains("url")
            && err_failed_untracked.contains("untracked-3"),
        "err={err_failed_untracked}"
    );

    let err_failed_no_text = client
        .send("Test.loadingFailedMissingErrorText", json!({}))
        .expect_err("loadingFailed missing errorText and blockedReason must fail");
    assert!(
        err_failed_no_text.contains("errorText") && err_failed_no_text.contains("blockedReason"),
        "err={err_failed_no_text}"
    );

    let err_failed_canceled = client
        .send("Test.loadingFailedCanceledMissingErrorText", json!({}))
        .expect_err(
            "loadingFailed with canceled=true but missing errorText/blockedReason must fail",
        );
    assert!(
        err_failed_canceled.contains("errorText") && err_failed_canceled.contains("blockedReason"),
        "err={err_failed_canceled}"
    );

    client.close();
    server.join().unwrap();
}

#[test]
fn browser_session_errors_on_missing_eval_and_page_meta_fields() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let meta_mode = Arc::new(Mutex::new("missing_title"));
    let server_meta_mode = Arc::clone(&meta_mode);

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

            let resp = match method {
                "Page.enable"
                | "Runtime.enable"
                | "DOM.enable"
                | "Accessibility.enable"
                | "Network.enable" => {
                    json!({ "id": id, "result": {} })
                }
                "Accessibility.getFullAXTree" => {
                    json!({
                        "id": id,
                        "result": {
                            "nodes": [
                                {
                                    "nodeId": "1",
                                    "ignored": false,
                                    "role": { "value": "RootWebArea" },
                                    "name": { "value": "Test" },
                                    "childIds": []
                                }
                            ]
                        }
                    })
                }
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("window.scroll") {
                        json!({ "id": id, "result": { "result": { "type": "object" } } })
                    } else if expr == "empty_exception" {
                        json!({ "id": id, "result": { "exceptionDetails": {} } })
                    } else if expr == "missing_remote_type" {
                        json!({ "id": id, "result": { "result": {} } })
                    } else if expr.contains("querySelector") && expr.contains("focus()") {
                        json!({ "id": id, "result": { "result": { "type": "string", "value": "yes" } } })
                    } else if expr.contains("document.title") && expr.contains("location.href") {
                        let mode = *server_meta_mode.lock().unwrap();
                        let val = match mode {
                            "missing_title" => json!({ "url": "http://localhost:3000/" }),
                            "missing_url" => json!({ "title": "Home" }),
                            "empty_url" => json!({ "title": "Home", "url": "" }),
                            _ => json!({ "title": "Home", "url": "http://localhost:3000/" }),
                        };
                        json!({
                            "id": id,
                            "result": { "result": { "type": "object", "value": val } }
                        })
                    } else {
                        json!({ "id": id, "result": { "result": { "type": "undefined" } } })
                    }
                }
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/session-errors");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect session");

    let scroll_err = session
        .scroll(ScrollDirection::Down, Some(100))
        .expect_err("scroll missing result.value must fail");
    assert!(scroll_err.contains("result.value"), "err={scroll_err}");

    let exc_err = session
        .eval("empty_exception")
        .expect_err("exceptionDetails missing description and text must fail");
    assert!(
        exc_err.contains("exception.description") && exc_err.contains("text"),
        "err={exc_err}"
    );

    let type_err = session
        .eval("missing_remote_type")
        .expect_err("RemoteObject missing type must fail");
    assert!(type_err.contains("type"), "err={type_err}");

    let focus_err = session
        .type_text("input#q", "hello", false, false)
        .expect_err("focus_css_selector non-boolean result.value must fail");
    assert!(focus_err.contains("result.value"), "err={focus_err}");

    *meta_mode.lock().unwrap() = "missing_title";
    let title_err = session
        .snapshot()
        .expect_err("page metadata missing title must fail");
    assert!(title_err.contains("title"), "err={title_err}");

    *meta_mode.lock().unwrap() = "missing_url";
    let missing_url_err = session
        .snapshot()
        .expect_err("page metadata missing url must fail");
    assert!(missing_url_err.contains("url"), "err={missing_url_err}");

    *meta_mode.lock().unwrap() = "empty_url";
    let empty_url_err = session
        .snapshot()
        .expect_err("page metadata empty url must fail");
    assert!(empty_url_err.contains("url"), "err={empty_url_err}");

    session.close().unwrap();
    server.join().unwrap();
}

#[test]
fn working_overlay_is_installed_on_attach_open_and_hidden_restored_around_screenshots() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock cdp");
    let port = listener.local_addr().unwrap().port();
    let commands: Arc<Mutex<Vec<(String, Value)>>> = Arc::new(Mutex::new(Vec::new()));
    let fail_next_screenshot = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let server_cmds = Arc::clone(&commands);
    let server_fail = Arc::clone(&fail_next_screenshot);

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        let png_b64 = base64_encode(ONE_BY_ONE_PNG);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap().to_string();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            server_cmds
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));

            let resp = match method.as_str() {
                "Page.enable"
                | "Runtime.enable"
                | "DOM.enable"
                | "Accessibility.enable"
                | "Network.enable" => {
                    json!({ "id": id, "result": {} })
                }
                "Page.addScriptToEvaluateOnNewDocument" => {
                    json!({ "id": id, "result": { "identifier": "overlay-1" } })
                }
                "Page.navigate" => {
                    let load_evt = json!({
                        "method": "Page.loadEventFired",
                        "params": { "timestamp": 1.0 }
                    });
                    write_server_ws_frame(&mut stream, true, 0x1, load_evt.to_string().as_bytes());
                    json!({ "id": id, "result": { "frameId": "F1" } })
                }
                "Accessibility.getFullAXTree" => {
                    json!({
                        "id": id,
                        "result": {
                            "nodes": [{
                                "nodeId": "1",
                                "ignored": false,
                                "role": { "value": "RootWebArea" },
                                "name": { "value": "Overlay Page" },
                                "childIds": []
                            }]
                        }
                    })
                }
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("document.title") && expr.contains("location.href") {
                        json!({
                            "id": id,
                            "result": {
                                "result": {
                                    "type": "object",
                                    "value": { "title": "Overlay Page", "url": "http://localhost:3000/" }
                                }
                            }
                        })
                    } else {
                        json!({ "id": id, "result": { "result": { "type": "boolean", "value": true } } })
                    }
                }
                "Page.captureScreenshot" => {
                    if server_fail.load(std::sync::atomic::Ordering::SeqCst) {
                        json!({
                            "id": id,
                            "error": { "code": -32000, "message": "injected screenshot error" }
                        })
                    } else {
                        json!({ "id": id, "result": { "data": png_b64 } })
                    }
                }
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/overlay");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect");
    session.set_timings(Duration::from_secs(2), Duration::ZERO);

    session
        .open("http://localhost:3000/", None)
        .expect("open page");

    let shot = session.screenshot(false).expect("clean screenshot");
    assert!(shot.screenshot.is_some());

    fail_next_screenshot.store(true, std::sync::atomic::Ordering::SeqCst);
    let err = session
        .screenshot(false)
        .expect_err("injected screenshot failure should surface");
    assert!(err.contains("injected screenshot error"), "err={err}");

    session.close().unwrap();
    server.join().unwrap();

    let recorded = commands.lock().unwrap();

    let add_script = recorded
        .iter()
        .find(|(m, _)| m == "Page.addScriptToEvaluateOnNewDocument")
        .expect("Page.addScriptToEvaluateOnNewDocument must be called on attach");
    let source = add_script.1["source"].as_str().unwrap_or("");
    assert!(source.contains(blyte_cli::browser::WORKING_OVERLAY_HOST_ID));
    assert!(source.contains("attachShadow"));
    assert!(source.contains("#D96B27"));
    assert!(source.contains("#B8522A"));
    assert!(source.contains("pointer-events:none"));
    assert!(source.contains("user-select:none"));
    assert!(source.contains("blyte is working here"));
    assert!(source.contains("<svg"));

    let overlay_evals = recorded
        .iter()
        .filter(|(m, p)| {
            m == "Runtime.evaluate"
                && p["expression"].as_str().is_some_and(|e| {
                    e.contains("blyte is working here") && e.contains("attachShadow")
                })
        })
        .count();
    assert!(
        overlay_evals >= 2,
        "overlay script should be evaluated on attach and open, got {overlay_evals}"
    );

    let capture_positions: Vec<usize> = recorded
        .iter()
        .enumerate()
        .filter_map(|(i, (m, _))| (m == "Page.captureScreenshot").then_some(i))
        .collect();
    assert_eq!(capture_positions.len(), 2);

    for pos in capture_positions {
        let (prev_method, prev_params) = &recorded[pos - 1];
        assert_eq!(prev_method, "Runtime.evaluate");
        let hide_expr = prev_params["expression"].as_str().unwrap_or("");
        assert!(
            hide_expr.contains("__blyte_working_overlay__")
                && hide_expr.contains("display = 'none'"),
            "expected hide before screenshot, got: {hide_expr}"
        );

        let (next_method, next_params) = &recorded[pos + 1];
        assert_eq!(next_method, "Runtime.evaluate");
        let show_expr = next_params["expression"].as_str().unwrap_or("");
        assert!(
            show_expr.contains("__blyte_working_overlay__") && show_expr.contains("display = ''"),
            "expected restore after screenshot (even on error), got: {show_expr}"
        );
    }
}

#[test]
fn surface_browser_tool_access_isolates_modes_peer_turns_redacts_and_returns_screenshot_images() {
    struct StubShell;
    impl blyte_agent::shell::Shell for StubShell {
        fn exec(
            &self,
            _command: &str,
            _cwd: &Path,
            _timeout: Duration,
        ) -> Result<blyte_agent::shell::Output, String> {
            Ok(blyte_agent::shell::Output {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            })
        }

        fn describe(&self) -> String {
            "stub".to_string()
        }
    }

    let (ws_url, _state, server_handle) = spawn_mock_cdp_server(HashSet::new());
    let mut browser = BrowserSession::connect_cdp(&ws_url).expect("connect mock cdp");
    browser.set_timings(Duration::from_secs(2), Duration::ZERO);

    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shared_browser = Arc::new(Mutex::new(browser));
    let access = Arc::new(blyte_cli::session::SurfaceBrowserToolAccess::new(
        Arc::clone(&enabled),
        Arc::clone(&shared_browser),
    ));

    let root = tempfile::tempdir().unwrap();
    let fake_secret = format!("{}{}", "sk-ant-", "A".repeat(24));

    let prev_global = blyte_agent::tools::global_browser_tools().unwrap();
    let prev_started = blyte_agent::tools::blyte_started_by();
    blyte_agent::tools::set_global_browser_tools(None);
    blyte_agent::tools::set_blyte_started_by(None);

    {
        let _guard = blyte_agent::tools::BrowserToolsGuard::enter(Some(access.clone()));

        let conv_names: Vec<String> =
            blyte_agent::tools::specs_for_tool_mode(blyte_agent::tools::ToolMode::Conversation)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
        assert!(conv_names.iter().any(|n| n == "browser"));

        for mode in [
            blyte_agent::tools::ToolMode::Implementer,
            blyte_agent::tools::ToolMode::Research,
        ] {
            let names: Vec<String> = blyte_agent::tools::specs_for_tool_mode(mode)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert!(!names.iter().any(|n| n == "browser"));
        }

        let shot = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "screenshot", "full_page": false }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!shot.is_error, "err={}", shot.content);
        assert_eq!(shot.images.len(), 1);
        assert_eq!(shot.images[0].mime_type, "image/png");
        assert_eq!(base64_decode(&shot.images[0].data).unwrap(), ONE_BY_ONE_PNG);

        let redacted = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "eval", "expression": fake_secret }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!redacted.is_error);
        assert!(
            !redacted.content.contains(&fake_secret),
            "secret must be redacted from browser output: {}",
            redacted.content
        );
        assert!(
            redacted.content.contains("[redacted"),
            "expected redaction marker, got: {}",
            redacted.content
        );

        blyte_agent::tools::set_blyte_started_by(Some("peer-surface".to_string()));
        let peer_specs: Vec<String> =
            blyte_agent::tools::specs_for_tool_mode(blyte_agent::tools::ToolMode::Conversation)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
        assert!(!peer_specs.iter().any(|n| n == "browser"));
        let peer_res = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "snapshot" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(peer_res.is_error);
        assert!(peer_res.content.contains("inter-surface"));
        blyte_agent::tools::set_blyte_started_by(None);

        enabled.store(false, std::sync::atomic::Ordering::Relaxed);
        let disabled_specs: Vec<String> =
            blyte_agent::tools::specs_for_tool_mode(blyte_agent::tools::ToolMode::Conversation)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
        assert!(!disabled_specs.iter().any(|n| n == "browser"));
        let disabled_res = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "snapshot" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(disabled_res.is_error);
        assert!(disabled_res.content.contains("disabled"));

        enabled.store(true, std::sync::atomic::Ordering::Relaxed);
        let close_res = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "close" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!close_res.is_error);
        assert!(!shared_browser.lock().unwrap().is_running());
    }

    blyte_agent::tools::set_blyte_started_by(prev_started);
    blyte_agent::tools::set_global_browser_tools(prev_global);
    server_handle.join().unwrap();
}

#[test]
fn surface_browser_config_defaults_to_true_and_merges_across_layers() {
    let default_cfg = blyte_cli::config::RepoConfig::default();
    assert!(default_cfg.surface.browser);

    let root = tempfile::tempdir().unwrap();
    let user_dir = tempfile::tempdir().unwrap();
    let user_cfg = user_dir.path().join("config.toml");
    std::fs::write(&user_cfg, "[surface]\nbrowser = false\n").unwrap();

    let loaded_user =
        blyte_cli::config::load_layered_from(root.path(), Some(&user_cfg), None).unwrap();
    assert!(!loaded_user.config.surface.browser);

    std::fs::write(
        root.path().join("blyte.toml"),
        "[surface]\nbrowser = true\n",
    )
    .unwrap();
    let loaded_override =
        blyte_cli::config::load_layered_from(root.path(), Some(&user_cfg), None).unwrap();
    assert!(loaded_override.config.surface.browser);
}

fn read_http_request_head(stream: &mut TcpStream) -> String {
    let mut raw = Vec::new();
    let mut b = [0u8; 1];
    while raw.len() < 8192 {
        stream.read_exact(&mut b).expect("read http request");
        raw.push(b[0]);
        if raw.len() >= 4 && &raw[raw.len() - 4..] == b"\r\n\r\n" {
            break;
        }
    }
    String::from_utf8(raw).expect("utf8 http request")
}

fn extract_ws_key(req_head: &str) -> Option<String> {
    for line in req_head.split("\r\n") {
        if let Some((name, val)) = line.split_once(':') {
            if name.trim().eq_ignore_ascii_case("sec-websocket-key") {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

#[test]
fn tabs_action_lists_open_page_targets_and_switches_to_popup_tab() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock devtools");
    let port = listener.local_addr().unwrap().port();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let tab_commands: Arc<Mutex<Vec<(String, String)>>> = Arc::new(Mutex::new(Vec::new()));
    let server_stop = Arc::clone(&stop);
    let server_cmds = Arc::clone(&tab_commands);

    let server = thread::spawn(move || {
        listener
            .set_nonblocking(true)
            .expect("nonblocking devtools listener");
        let mut workers = Vec::new();
        while !server_stop.load(std::sync::atomic::Ordering::SeqCst) {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream
                        .set_nonblocking(false)
                        .expect("blocking accepted stream");
                    let cmds = Arc::clone(&server_cmds);
                    workers.push(thread::spawn(move || {
                        let req_head = read_http_request_head(&mut stream);
                        let first_line = req_head.lines().next().unwrap_or("");
                        let path = first_line.split_whitespace().nth(1).unwrap_or("");
                        if path == "/json/list" {
                            let body = json!([
                                {
                                    "id": "tab-main",
                                    "type": "page",
                                    "title": "Dashboard App",
                                    "url": "http://localhost:3000/dashboard",
                                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/tab-main")
                                },
                                {
                                    "id": "sw-1",
                                    "type": "service_worker",
                                    "title": "SW",
                                    "url": "http://localhost:3000/sw.js",
                                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/sw-1")
                                },
                                {
                                    "id": "tab-oauth",
                                    "type": "page",
                                    "title": "Sign in with OAuth",
                                    "url": "https://auth.example.com/oauth/authorize",
                                    "webSocketDebuggerUrl": format!("ws://127.0.0.1:{port}/devtools/page/tab-oauth")
                                }
                            ])
                            .to_string();
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body.len(),
                                body
                            );
                            stream.write_all(resp.as_bytes()).expect("write /json/list");
                            stream.flush().expect("flush /json/list");
                            return;
                        }

                        let key = extract_ws_key(&req_head).expect("ws upgrade key");
                        send_http_upgrade_response(&mut stream, &key);

                        let (tab_id, title, url) = if path.ends_with("/tab-oauth") {
                            (
                                "tab-oauth".to_string(),
                                "Sign in with OAuth",
                                "https://auth.example.com/oauth/authorize",
                            )
                        } else {
                            (
                                "tab-main".to_string(),
                                "Dashboard App",
                                "http://localhost:3000/dashboard",
                            )
                        };

                        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
                            if op == 0x8 {
                                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                                break;
                            }
                            if op != 0x1 {
                                continue;
                            }
                            let msg: Value = serde_json::from_slice(&payload).unwrap();
                            let id = msg["id"].as_u64().unwrap();
                            let method = msg["method"].as_str().unwrap().to_string();
                            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
                            cmds.lock().unwrap().push((tab_id.clone(), method.clone()));

                            let resp = match method.as_str() {
                                "Page.enable"
                                | "Runtime.enable"
                                | "DOM.enable"
                                | "Accessibility.enable"
                                | "Network.enable"
                                | "Page.bringToFront" => json!({ "id": id, "result": {} }),
                                "Page.addScriptToEvaluateOnNewDocument" => {
                                    json!({ "id": id, "result": { "identifier": "overlay" } })
                                }
                                "Runtime.evaluate" => {
                                    let expr = params["expression"].as_str().unwrap_or("");
                                    if expr.contains("document.title")
                                        && expr.contains("location.href")
                                    {
                                        json!({
                                            "id": id,
                                            "result": {
                                                "result": {
                                                    "type": "object",
                                                    "value": { "title": title, "url": url }
                                                }
                                            }
                                        })
                                    } else {
                                        json!({
                                            "id": id,
                                            "result": { "result": { "type": "boolean", "value": true } }
                                        })
                                    }
                                }
                                other => json!({
                                    "id": id,
                                    "error": { "code": -32601, "message": format!("unhandled {other}") }
                                }),
                            };
                            write_server_ws_frame(
                                &mut stream,
                                true,
                                0x1,
                                resp.to_string().as_bytes(),
                            );
                        }
                    }));
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10));
                }
                Err(e) => panic!("accept mock devtools: {e}"),
            }
        }
        for w in workers {
            let _ = w.join();
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/tab-main");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect main tab");

    let listed = session
        .execute(BrowserAction::Tabs { target: None })
        .expect("list tabs");
    let tabs = listed.tabs.expect("structured tabs");
    assert_eq!(tabs.len(), 2, "service_worker must be excluded");
    assert_eq!(tabs[0].index, 0);
    assert_eq!(tabs[0].id, "tab-main");
    assert_eq!(tabs[0].title, "Dashboard App");
    assert!(tabs[0].active);
    assert_eq!(tabs[1].index, 1);
    assert_eq!(tabs[1].id, "tab-oauth");
    assert_eq!(tabs[1].title, "Sign in with OAuth");
    assert!(!tabs[1].active);
    assert!(listed.text.contains("[0] Dashboard App"));
    assert!(listed.text.contains("(active)"));
    assert!(listed.text.contains("[1] Sign in with OAuth"));
    assert!(!listed.text.contains("service_worker"));

    let switched = session
        .execute(BrowserAction::Tabs {
            target: Some("1".to_string()),
        })
        .expect("switch to tab index 1");
    assert_eq!(switched.title.as_deref(), Some("Sign in with OAuth"));
    assert_eq!(
        switched.url.as_deref(),
        Some("https://auth.example.com/oauth/authorize")
    );
    assert!(switched.text.contains("Sign in with OAuth"));
    assert!(switched
        .text
        .contains("https://auth.example.com/oauth/authorize"));

    let after_switch = session.tabs(None).expect("list tabs after switch");
    let tabs_after = after_switch.tabs.expect("tabs after switch");
    assert!(!tabs_after[0].active);
    assert!(tabs_after[1].active);

    let back_by_id = session
        .tabs(Some("tab-main"))
        .expect("switch back by target id");
    assert_eq!(back_by_id.title.as_deref(), Some("Dashboard App"));
    assert_eq!(
        back_by_id.url.as_deref(),
        Some("http://localhost:3000/dashboard")
    );

    let by_substring = session
        .tabs(Some("oauth"))
        .expect("switch by case-insensitive substring");
    assert_eq!(by_substring.title.as_deref(), Some("Sign in with OAuth"));

    let unmatched = session
        .tabs(Some("does-not-exist"))
        .expect_err("unmatched tab should error");
    assert!(unmatched.contains("no open tab matched"), "err={unmatched}");

    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shared_browser = Arc::new(Mutex::new(session));
    let access = Arc::new(blyte_cli::session::SurfaceBrowserToolAccess::new(
        Arc::clone(&enabled),
        Arc::clone(&shared_browser),
    ));
    let root = tempfile::tempdir().unwrap();
    let prev_global = blyte_agent::tools::global_browser_tools().unwrap();
    let prev_started = blyte_agent::tools::blyte_started_by();
    blyte_agent::tools::set_global_browser_tools(None);
    blyte_agent::tools::set_blyte_started_by(None);
    {
        let _guard = blyte_agent::tools::BrowserToolsGuard::enter(Some(access));
        let spec = blyte_agent::tools::browser_tool_spec();
        let actions = spec.parameters["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        assert!(actions.iter().any(|v| v.as_str() == Some("tabs")));
        assert!(actions.iter().any(|v| v.as_str() == Some("network")));
        assert!(spec.parameters["properties"].get("tab").is_some());
        assert!(spec.parameters["properties"].get("failed_only").is_some());

        struct StubShell;
        impl blyte_agent::shell::Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<blyte_agent::shell::Output, String> {
                Ok(blyte_agent::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        let switched_via_tool = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "tabs", "tab": 0 }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(
            !switched_via_tool.is_error,
            "err={}",
            switched_via_tool.content
        );
        assert!(switched_via_tool.content.contains("Dashboard App"));
    }
    blyte_agent::tools::set_blyte_started_by(prev_started);
    blyte_agent::tools::set_global_browser_tools(prev_global);

    shared_browser.lock().unwrap().close().unwrap();
    stop.store(true, std::sync::atomic::Ordering::SeqCst);
    server.join().unwrap();

    let cmds = tab_commands.lock().unwrap();
    assert!(
        cmds.iter()
            .any(|(tab, m)| tab == "tab-oauth" && m == "Network.enable"),
        "switched tab must enable Network domain: {cmds:?}"
    );
    assert!(
        cmds.iter()
            .any(|(tab, m)| tab == "tab-oauth" && m == "Runtime.enable"),
        "switched tab must enable Runtime domain: {cmds:?}"
    );
    assert!(
        cmds.iter()
            .any(|(tab, m)| tab == "tab-oauth" && m == "Page.addScriptToEvaluateOnNewDocument"),
        "switched tab must install working overlay: {cmds:?}"
    );
}

#[test]
fn network_action_captures_responses_failures_filters_caps_at_100_clears_and_redacts() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock network cdp");
    let port = listener.local_addr().unwrap().port();
    let secret_key = format!("{}{}", "sk-ant-", "Z".repeat(24));
    let secret_key_server = secret_key.clone();
    let url_password = "topsecretpass";
    let secret_url_server = format!(
        "{}://{}:{}@api.example.com/v1/items?key={secret_key_server}",
        "https", "alice", url_password
    );

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

            if method == "Runtime.evaluate" {
                let expr = params["expression"].as_str().unwrap_or("");
                if expr == "emitSampleTraffic()" {
                    let events = vec![
                        json!({
                            "method": "Network.requestWillBeSent",
                            "params": {
                                "requestId": "r1",
                                "type": "Document",
                                "request": {
                                    "url": "http://localhost:3000/app",
                                    "method": "GET"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.responseReceived",
                            "params": {
                                "requestId": "r1",
                                "type": "Document",
                                "response": {
                                    "url": "http://localhost:3000/app",
                                    "status": 200,
                                    "statusText": "OK"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.requestWillBeSent",
                            "params": {
                                "requestId": "r2",
                                "type": "Fetch",
                                "request": {
                                    "url": secret_url_server,
                                    "method": "POST"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.responseReceived",
                            "params": {
                                "requestId": "r2",
                                "type": "Fetch",
                                "response": {
                                    "url": secret_url_server,
                                    "status": 500,
                                    "statusText": "Internal Server Error"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.requestWillBeSent",
                            "params": {
                                "requestId": "r3",
                                "type": "XHR",
                                "request": {
                                    "url": "http://localhost:3000/api/missing",
                                    "method": "GET"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.responseReceived",
                            "params": {
                                "requestId": "r3",
                                "type": "XHR",
                                "response": {
                                    "url": "http://localhost:3000/api/missing",
                                    "status": 404,
                                    "statusText": "Not Found"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.requestWillBeSent",
                            "params": {
                                "requestId": "r4",
                                "type": "Fetch",
                                "request": {
                                    "url": "http://127.0.0.1:9999/offline",
                                    "method": "DELETE"
                                }
                            }
                        }),
                        json!({
                            "method": "Network.loadingFailed",
                            "params": {
                                "requestId": "r4",
                                "type": "Fetch",
                                "errorText": format!("net::ERR_CONNECTION_REFUSED ({secret_key_server})")
                            }
                        }),
                    ];
                    for evt in events {
                        write_server_ws_frame(&mut stream, true, 0x1, evt.to_string().as_bytes());
                    }
                    let resp = json!({ "id": id, "result": { "result": { "type": "string", "value": "done" } } });
                    write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
                } else if expr == "emitBurst()" {
                    for i in 0..130 {
                        let req_id = format!("burst-{i}");
                        let url = format!("http://localhost:3000/api/item-{i}");
                        let req_evt = json!({
                            "method": "Network.requestWillBeSent",
                            "params": {
                                "requestId": req_id,
                                "type": "Fetch",
                                "request": { "url": url, "method": "GET" }
                            }
                        });
                        write_server_ws_frame(
                            &mut stream,
                            true,
                            0x1,
                            req_evt.to_string().as_bytes(),
                        );
                        let resp_evt = json!({
                            "method": "Network.responseReceived",
                            "params": {
                                "requestId": req_id,
                                "type": "Fetch",
                                "response": {
                                    "url": format!("http://localhost:3000/api/item-{i}"),
                                    "status": 200,
                                    "statusText": "OK"
                                }
                            }
                        });
                        write_server_ws_frame(
                            &mut stream,
                            true,
                            0x1,
                            resp_evt.to_string().as_bytes(),
                        );
                    }
                    let resp = json!({ "id": id, "result": { "result": { "type": "string", "value": "burst" } } });
                    write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
                } else {
                    let resp = json!({ "id": id, "result": { "result": { "type": "boolean", "value": true } } });
                    write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
                }
            } else {
                let resp = json!({ "id": id, "result": {} });
                write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
            }
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/net-1");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect network cdp");

    session
        .eval("emitSampleTraffic()")
        .expect("emit sample traffic");

    let all = session
        .execute(BrowserAction::Network {
            failed_only: Some(false),
            clear: Some(false),
        })
        .expect("network all");
    let entries = all.network.expect("network entries");
    assert_eq!(entries.len(), 4);
    assert_eq!(entries[0].method, "GET");
    assert_eq!(entries[0].status, Some(200));
    assert_eq!(entries[0].status_text.as_deref(), Some("OK"));
    assert_eq!(entries[0].resource_type.as_deref(), Some("Document"));
    assert!(!entries[0].is_failed());

    assert_eq!(entries[1].method, "POST");
    assert_eq!(entries[1].status, Some(500));
    assert_eq!(
        entries[1].status_text.as_deref(),
        Some("Internal Server Error")
    );
    assert!(
        !entries[1].url.contains(&secret_key),
        "api key must be redacted: {}",
        entries[1].url
    );
    assert!(
        !entries[1].url.contains(url_password),
        "url password must be redacted: {}",
        entries[1].url
    );
    assert!(
        entries[1].url.contains("[redacted password]"),
        "expected url password redaction marker: {}",
        entries[1].url
    );

    assert_eq!(entries[2].status, Some(404));
    assert_eq!(entries[3].method, "DELETE");
    assert_eq!(entries[3].status, None);
    let err_text = entries[3]
        .error_text
        .as_deref()
        .expect("loadingFailed error_text");
    assert!(err_text.contains("ERR_CONNECTION_REFUSED"));
    assert!(
        !err_text.contains(&secret_key),
        "error_text must redact secret: {err_text}"
    );
    assert!(!all.text.contains(&secret_key));
    assert!(!all.text.contains("topsecretpass"));

    let failed = session
        .execute(BrowserAction::Network {
            failed_only: Some(true),
            clear: Some(false),
        })
        .expect("network failed_only");
    let failed_entries = failed.network.expect("failed entries");
    assert_eq!(failed_entries.len(), 3);
    assert_eq!(failed_entries[0].status, Some(500));
    assert_eq!(failed_entries[1].status, Some(404));
    assert!(failed_entries[2].error_text.is_some());
    assert!(!failed.text.contains("http://localhost:3000/app"));

    let cleared = session
        .execute(BrowserAction::Network {
            failed_only: Some(false),
            clear: Some(true),
        })
        .expect("network clear");
    assert_eq!(cleared.network.unwrap().len(), 4);
    let after_clear = session
        .network(false, false)
        .expect("network empty after clear");
    assert!(after_clear.network.unwrap().is_empty());
    assert!(after_clear.text.contains("No network requests captured"));

    session.eval("emitBurst()").expect("emit 130 requests");
    let burst = session
        .network(false, false)
        .expect("network capped at 100");
    let burst_entries = burst.network.unwrap();
    assert_eq!(burst_entries.len(), MAX_NETWORK_ENTRIES);
    assert_eq!(
        burst_entries.first().unwrap().url,
        "http://localhost:3000/api/item-30"
    );
    assert_eq!(
        burst_entries.last().unwrap().url,
        "http://localhost:3000/api/item-129"
    );

    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shared_browser = Arc::new(Mutex::new(session));
    let access = Arc::new(blyte_cli::session::SurfaceBrowserToolAccess::new(
        Arc::clone(&enabled),
        Arc::clone(&shared_browser),
    ));
    let root = tempfile::tempdir().unwrap();
    let prev_global = blyte_agent::tools::global_browser_tools().unwrap();
    let prev_started = blyte_agent::tools::blyte_started_by();
    blyte_agent::tools::set_global_browser_tools(None);
    blyte_agent::tools::set_blyte_started_by(None);
    {
        let _guard = blyte_agent::tools::BrowserToolsGuard::enter(Some(access));
        struct StubShell;
        impl blyte_agent::shell::Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<blyte_agent::shell::Output, String> {
                Ok(blyte_agent::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        let tool_res = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "network", "failed_only": true, "clear": true }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!tool_res.is_error, "err={}", tool_res.content);
        assert!(tool_res
            .content
            .contains("No failed network requests captured"));
    }
    blyte_agent::tools::set_blyte_started_by(prev_started);
    blyte_agent::tools::set_global_browser_tools(prev_global);

    shared_browser.lock().unwrap().close().unwrap();
    server.join().unwrap();
}

#[test]
fn wait_action_polls_until_matched_times_out_and_persists_screenshot_attachment() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock wait cdp");
    let port = listener.local_addr().unwrap().port();
    let poll_counts = Arc::new(Mutex::new(std::collections::HashMap::<String, usize>::new()));
    let server_counts = Arc::clone(&poll_counts);
    let png_b64 = base64_encode(ONE_BY_ONE_PNG);

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

            let resp = match method {
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("document.title") && expr.contains("location.href") {
                        json!({
                            "id": id,
                            "result": {
                                "result": {
                                    "type": "object",
                                    "value": {
                                        "title": "Mock Wait App",
                                        "url": "http://localhost:3000/wait-test"
                                    }
                                }
                            }
                        })
                    } else if expr.contains("#ready") && expr.contains("Loaded!") {
                        let count = {
                            let mut map = server_counts.lock().unwrap();
                            let entry = map.entry("both".to_string()).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": count >= 2 } }
                        })
                    } else if expr.contains("#ready") {
                        let count = {
                            let mut map = server_counts.lock().unwrap();
                            let entry = map.entry("selector".to_string()).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": count >= 3 } }
                        })
                    } else if expr.contains("Welcome async") {
                        let count = {
                            let mut map = server_counts.lock().unwrap();
                            let entry = map.entry("text".to_string()).or_insert(0);
                            *entry += 1;
                            *entry
                        };
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": count >= 2 } }
                        })
                    } else if expr.contains("#never-appears") || expr.contains("Never here") {
                        let mut map = server_counts.lock().unwrap();
                        *map.entry("timeout".to_string()).or_insert(0) += 1;
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": false } }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": true } }
                        })
                    }
                }
                "Page.captureScreenshot" => json!({
                    "id": id,
                    "result": { "data": png_b64 }
                }),
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/wait-1");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect wait cdp");

    let missing_both = session
        .wait(None, None, Some(200))
        .expect_err("wait with neither target nor text must error");
    assert!(
        missing_both.contains("target") && missing_both.contains("text"),
        "err={missing_both}"
    );

    let sel_res = session
        .execute(BrowserAction::Wait {
            target: Some("#ready".to_string()),
            text: None,
            timeout_ms: Some(2000),
        })
        .expect("wait for selector should succeed on 3rd poll");
    assert!(
        sel_res.text.contains("Matched selector `#ready` after"),
        "text={}",
        sel_res.text
    );
    assert!(
        sel_res.text.contains("Mock Wait App"),
        "text={}",
        sel_res.text
    );
    assert!(
        sel_res.text.contains("http://localhost:3000/wait-test"),
        "text={}",
        sel_res.text
    );
    assert_eq!(sel_res.title.as_deref(), Some("Mock Wait App"));
    assert_eq!(
        sel_res.url.as_deref(),
        Some("http://localhost:3000/wait-test")
    );
    assert_eq!(*poll_counts.lock().unwrap().get("selector").unwrap(), 3);

    let txt_res = session
        .execute(BrowserAction::Wait {
            target: None,
            text: Some("Welcome async".to_string()),
            timeout_ms: Some(2000),
        })
        .expect("wait for text should succeed on 2nd poll");
    assert!(
        txt_res
            .text
            .contains("Matched text \"Welcome async\" after"),
        "text={}",
        txt_res.text
    );
    assert_eq!(*poll_counts.lock().unwrap().get("text").unwrap(), 2);

    let timeout_err = session
        .execute(BrowserAction::Wait {
            target: Some("#never-appears".to_string()),
            text: Some("Never here".to_string()),
            timeout_ms: Some(250),
        })
        .expect_err("wait must time out when condition never matches");
    assert!(timeout_err.contains("timed out"), "err={timeout_err}");
    assert!(timeout_err.contains("250ms"), "err={timeout_err}");
    assert!(timeout_err.contains("#never-appears"), "err={timeout_err}");
    assert!(timeout_err.contains("Never here"), "err={timeout_err}");
    assert!(*poll_counts.lock().unwrap().get("timeout").unwrap() >= 2);

    let attachments_dir = tempfile::tempdir().unwrap();
    let pending_attachments = Arc::new(Mutex::new(Vec::new()));
    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shared_browser = Arc::new(Mutex::new(session));
    let access = Arc::new(
        blyte_cli::session::SurfaceBrowserToolAccess::new(
            Arc::clone(&enabled),
            Arc::clone(&shared_browser),
        )
        .with_attachment_sink(
            Some(attachments_dir.path().to_path_buf()),
            Arc::clone(&pending_attachments),
        ),
    );
    let root = tempfile::tempdir().unwrap();
    let prev_global = blyte_agent::tools::global_browser_tools().unwrap();
    let prev_started = blyte_agent::tools::blyte_started_by();
    blyte_agent::tools::set_global_browser_tools(None);
    blyte_agent::tools::set_blyte_started_by(None);
    {
        let _guard = blyte_agent::tools::BrowserToolsGuard::enter(Some(access));
        let spec = blyte_agent::tools::browser_tool_spec();
        let actions = spec.parameters["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        assert!(actions.iter().any(|v| v.as_str() == Some("wait")));
        assert!(spec.parameters["properties"].get("timeout_ms").is_some());

        struct StubShell;
        impl blyte_agent::shell::Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<blyte_agent::shell::Output, String> {
                Ok(blyte_agent::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        let wait_both = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({
                "action": "wait",
                "target": "#ready",
                "text": "Loaded!",
                "timeout_ms": 2000
            }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!wait_both.is_error, "err={}", wait_both.content);
        assert!(
            wait_both
                .content
                .contains("Matched selector `#ready` and text \"Loaded!\" after"),
            "content={}",
            wait_both.content
        );
        assert_eq!(*poll_counts.lock().unwrap().get("both").unwrap(), 2);

        let shot_outcome = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "screenshot" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!shot_outcome.is_error, "err={}", shot_outcome.content);
        assert_eq!(shot_outcome.images.len(), 1);
    }
    blyte_agent::tools::set_blyte_started_by(prev_started);
    blyte_agent::tools::set_global_browser_tools(prev_global);

    let saved = pending_attachments.lock().unwrap().clone();
    assert_eq!(saved.len(), 1, "screenshot must persist one PNG attachment");
    assert_eq!(saved[0].mime_type, "image/png");
    assert!(saved[0].image);
    assert_eq!(saved[0].size, ONE_BY_ONE_PNG.len() as u64);
    let (loaded_meta, loaded_bytes) =
        blyte_cli::attachments::load(attachments_dir.path(), &saved[0].id)
            .expect("persisted screenshot attachment must load from session attachment store");
    assert_eq!(loaded_meta, saved[0]);
    assert_eq!(loaded_bytes, ONE_BY_ONE_PNG);

    let with_att = blyte_cli::session::Entry {
        seq: 10,
        ts: 1700000000,
        body: blyte_cli::session::EntryBody::ToolFinished {
            name: "browser".to_string(),
            summary: "Captured viewport PNG screenshot".to_string(),
            is_error: false,
            attachments: saved.clone(),
        },
    };
    let wire_with_att = serde_json::to_value(&with_att).unwrap();
    assert_eq!(wire_with_att["kind"], "tool_finished");
    assert_eq!(wire_with_att["attachments"].as_array().unwrap().len(), 1);
    let roundtrip_with_att: blyte_cli::session::Entry =
        serde_json::from_value(wire_with_att).unwrap();
    assert_eq!(roundtrip_with_att, with_att);

    let legacy_json = json!({
        "seq": 11,
        "ts": 1700000001,
        "kind": "tool_finished",
        "name": "browser",
        "summary": "Clicked e1",
        "is_error": false
    });
    let legacy_entry: blyte_cli::session::Entry = serde_json::from_value(legacy_json).unwrap();
    assert_eq!(
        legacy_entry.body,
        blyte_cli::session::EntryBody::ToolFinished {
            name: "browser".to_string(),
            summary: "Clicked e1".to_string(),
            is_error: false,
            attachments: Vec::new(),
        }
    );
    let wire_without_att = serde_json::to_value(&legacy_entry).unwrap();
    assert!(
        wire_without_att.get("attachments").is_none(),
        "empty attachments must be omitted from serialized tool_finished"
    );

    shared_browser.lock().unwrap().close().unwrap();
    server.join().unwrap();
}

#[test]
fn hover_action_dispatches_mouse_moved_and_updates_visible_overlay() {
    let mut fail_box = HashSet::new();
    fail_box.insert(503);
    let (ws_url, state, server_handle) = spawn_mock_cdp_server(fail_box);

    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect mock cdp");
    session.set_timings(Duration::from_secs(2), Duration::ZERO);

    session
        .open("http://localhost:3000/menu", Some(false))
        .expect("open headless");

    let empty_err = session
        .hover("   ")
        .expect_err("empty hover target must error");
    assert!(empty_err.contains("empty"), "err={empty_err}");

    let unknown_err = session.hover("e99").expect_err("unknown AX ref must error");
    assert!(unknown_err.contains("e99"), "err={unknown_err}");

    let hovered_ref = session
        .execute(BrowserAction::Hover {
            target: "e2".to_string(),
        })
        .expect("hover by ref via getBoxModel");
    assert_eq!(hovered_ref.text, "Hovered e2 at (150.0, 220.0)");

    let hovered_fallback = session
        .hover("[e3]")
        .expect("hover by ref via resolveNode fallback");
    assert_eq!(hovered_fallback.text, "Hovered [e3] at (310.0, 420.0)");

    let hovered_css = session
        .hover(".menu-trigger")
        .expect("hover by css selector");
    assert_eq!(hovered_css.text, "Hovered .menu-trigger at (45.0, 55.0)");

    session
        .open("http://localhost:3000/menu", Some(true))
        .expect("open visible");
    let hovered_visible = session
        .hover(".tooltip-btn")
        .expect("hover with visible overlay");
    assert_eq!(hovered_visible.text, "Hovered .tooltip-btn at (45.0, 55.0)");

    session.close().expect("close");
    server_handle.join().expect("server exited");

    let recorded = state.lock().unwrap();
    let mouse_events: Vec<&Value> = recorded
        .commands
        .iter()
        .filter(|(m, _)| m == "Input.dispatchMouseEvent")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(mouse_events.len(), 4, "mouse_events={mouse_events:?}");
    for evt in &mouse_events {
        assert_eq!(evt["type"].as_str(), Some("mouseMoved"));
    }
    assert_eq!(mouse_events[0]["x"].as_f64(), Some(150.0));
    assert_eq!(mouse_events[0]["y"].as_f64(), Some(220.0));
    assert_eq!(mouse_events[1]["x"].as_f64(), Some(310.0));
    assert_eq!(mouse_events[1]["y"].as_f64(), Some(420.0));
    assert_eq!(mouse_events[2]["x"].as_f64(), Some(45.0));
    assert_eq!(mouse_events[2]["y"].as_f64(), Some(55.0));
    assert_eq!(mouse_events[3]["x"].as_f64(), Some(45.0));
    assert_eq!(mouse_events[3]["y"].as_f64(), Some(55.0));

    let overlay_hover = recorded.commands.iter().find(|(m, p)| {
        m == "Runtime.evaluate"
            && p["expression"].as_str().is_some_and(|e| {
                e.contains("blyte · hovering .tooltip-btn") && e.contains("moveTo(45, 55, false)")
            })
    });
    assert!(
        overlay_hover.is_some(),
        "visible hover must glide cursor without click ripple and update status pill"
    );
}

#[test]
fn select_action_matches_value_and_label_and_reports_available_options_on_mismatch() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock select cdp");
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let server_cmds = Arc::clone(&commands);

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        let options = [("United States", "us"), ("Canada", "ca"), ("Germany", "de")];

        let eval_select = |needle: &str| -> Value {
            if let Some((label, val)) = options.iter().find(|(_, v)| *v == needle) {
                return json!({ "ok": true, "label": label, "value": val });
            }
            let lower = needle.trim().to_ascii_lowercase();
            if let Some((label, val)) = options
                .iter()
                .find(|(l, _)| l.trim().to_ascii_lowercase() == lower)
            {
                return json!({ "ok": true, "label": label, "value": val });
            }
            let available: Vec<Value> = options
                .iter()
                .map(|(l, v)| json!({ "label": l, "value": v }))
                .collect();
            json!({ "ok": false, "error": "no_match", "available": available })
        };

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap().to_string();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            server_cmds
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));

            let resp = match method.as_str() {
                "Accessibility.getFullAXTree" => json!({
                    "id": id,
                    "result": {
                        "nodes": [
                            {
                                "nodeId": "1",
                                "ignored": false,
                                "role": { "value": "RootWebArea" },
                                "name": { "value": "Form Page" },
                                "childIds": ["2", "3"]
                            },
                            {
                                "nodeId": "2",
                                "ignored": false,
                                "role": { "value": "combobox" },
                                "name": { "value": "Country" },
                                "backendDOMNodeId": 701,
                                "childIds": []
                            },
                            {
                                "nodeId": "3",
                                "ignored": false,
                                "role": { "value": "button" },
                                "name": { "value": "Save" },
                                "backendDOMNodeId": 702,
                                "childIds": []
                            }
                        ]
                    }
                }),
                "DOM.resolveNode" => {
                    let dom_id = params["backendNodeId"].as_i64().unwrap_or(0);
                    json!({
                        "id": id,
                        "result": { "object": { "objectId": format!("obj-{dom_id}") } }
                    })
                }
                "Runtime.callFunctionOn" => {
                    let obj_id = params["objectId"].as_str().unwrap_or("");
                    let decl = params["functionDeclaration"].as_str().unwrap_or("");
                    assert!(decl.contains("new Event('input', { bubbles: true })"));
                    assert!(decl.contains("new Event('change', { bubbles: true })"));
                    assert!(decl.contains("match.selected = true"));
                    assert!(decl.contains("el.value = match.value"));
                    let needle = params["arguments"][0]["value"].as_str().unwrap_or("");
                    let value = if obj_id == "obj-702" {
                        json!({ "ok": false, "error": "not_select", "tag": "button" })
                    } else {
                        eval_select(needle)
                    };
                    json!({
                        "id": id,
                        "result": { "result": { "type": "object", "value": value } }
                    })
                }
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("document.title") && expr.contains("location.href") {
                        json!({
                            "id": id,
                            "result": {
                                "result": {
                                    "type": "object",
                                    "value": { "title": "Form Page", "url": "http://localhost:3000/form" }
                                }
                            }
                        })
                    } else if expr.contains("document.querySelector") && expr.contains("SELECT") {
                        assert!(expr.contains("new Event('input', { bubbles: true })"));
                        assert!(expr.contains("new Event('change', { bubbles: true })"));
                        assert!(expr.contains("match.selected = true"));
                        assert!(expr.contains("el.value = match.value"));
                        let value = if expr.contains("\"#missing\"") {
                            json!({ "ok": false, "error": "not_found" })
                        } else if expr.contains("\"#not-select\"") {
                            json!({ "ok": false, "error": "not_select", "tag": "div" })
                        } else {
                            let marker = "const needle = ";
                            let after = expr.split_once(marker).expect("select expr needle").1;
                            let end = after.find("; const opts").expect("select expr end");
                            let needle: String =
                                serde_json::from_str(&after[..end]).expect("needle json");
                            eval_select(&needle)
                        };
                        json!({
                            "id": id,
                            "result": { "result": { "type": "object", "value": value } }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": true } }
                        })
                    }
                }
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/select-1");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect select cdp");
    session.snapshot().expect("populate refs");

    let by_val = session
        .execute(BrowserAction::Select {
            target: "#country".to_string(),
            value: "us".to_string(),
        })
        .expect("select by exact value");
    assert_eq!(
        by_val.text,
        "Selected 'United States' (value='us') on #country"
    );

    let by_label = session
        .select("#country", "  canada ")
        .expect("select by case-insensitive trimmed label");
    assert_eq!(by_label.text, "Selected 'Canada' (value='ca') on #country");

    let by_ref = session.select("e1", "Germany").expect("select by AX ref");
    assert_eq!(by_ref.text, "Selected 'Germany' (value='de') on e1");

    let mismatch = session
        .select("#country", "Atlantis")
        .expect_err("non-matching option must fail with available options");
    assert!(mismatch.contains("Atlantis"), "err={mismatch}");
    assert!(
        mismatch.contains("'United States' (value='us')"),
        "err={mismatch}"
    );
    assert!(mismatch.contains("'Canada' (value='ca')"), "err={mismatch}");
    assert!(
        mismatch.contains("'Germany' (value='de')"),
        "err={mismatch}"
    );

    let not_select_css = session
        .select("#not-select", "us")
        .expect_err("non-select CSS target must error");
    assert!(not_select_css.contains("<div>"), "err={not_select_css}");
    assert!(not_select_css.contains("<select>"), "err={not_select_css}");

    let not_select_ref = session
        .select("e2", "us")
        .expect_err("non-select AX ref target must error");
    assert!(not_select_ref.contains("<button>"), "err={not_select_ref}");

    let missing_err = session
        .select("#missing", "us")
        .expect_err("missing element must error");
    assert!(missing_err.contains("#missing"), "err={missing_err}");

    let parsed_alias: BrowserAction = serde_json::from_value(
        json!({ "action": "select", "target": "#country", "text": "Canada" }),
    )
    .expect("BrowserAction::Select accepts text alias");
    assert_eq!(
        parsed_alias,
        BrowserAction::Select {
            target: "#country".to_string(),
            value: "Canada".to_string(),
        }
    );

    session.close().expect("close");
    server.join().expect("server exited");
}

#[test]
fn upload_action_calls_set_file_input_files_rejects_missing_and_protected_and_wires_tool() {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock upload cdp");
    let port = listener.local_addr().unwrap().port();
    let commands = Arc::new(Mutex::new(Vec::<(String, Value)>::new()));
    let server_cmds = Arc::clone(&commands);

    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let (_, key) = read_http_upgrade_request(&mut stream);
        send_http_upgrade_response(&mut stream, &key);

        while let Some((op, _, payload)) = read_client_ws_frame(&mut stream) {
            if op == 0x8 {
                write_server_ws_frame(&mut stream, true, 0x8, &[0x03, 0xE8]);
                break;
            }
            if op != 0x1 {
                continue;
            }
            let msg: Value = serde_json::from_slice(&payload).unwrap();
            let id = msg["id"].as_u64().unwrap();
            let method = msg["method"].as_str().unwrap().to_string();
            let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));
            server_cmds
                .lock()
                .unwrap()
                .push((method.clone(), params.clone()));

            let resp = match method.as_str() {
                "Accessibility.getFullAXTree" => json!({
                    "id": id,
                    "result": {
                        "nodes": [
                            {
                                "nodeId": "1",
                                "ignored": false,
                                "role": { "value": "RootWebArea" },
                                "name": { "value": "Upload Page" },
                                "childIds": ["2", "3"]
                            },
                            {
                                "nodeId": "2",
                                "ignored": false,
                                "role": { "value": "button" },
                                "name": { "value": "Choose File" },
                                "backendDOMNodeId": 801,
                                "childIds": []
                            },
                            {
                                "nodeId": "3",
                                "ignored": false,
                                "role": { "value": "combobox" },
                                "name": { "value": "Format" },
                                "backendDOMNodeId": 802,
                                "childIds": []
                            }
                        ]
                    }
                }),
                "DOM.getDocument" => json!({
                    "id": id,
                    "result": { "root": { "nodeId": 1 } }
                }),
                "DOM.querySelector" => {
                    let sel = params["selector"].as_str().unwrap_or("");
                    let node_id = if sel == "input[type=file]" { 42 } else { 0 };
                    json!({ "id": id, "result": { "nodeId": node_id } })
                }
                "DOM.setFileInputFiles" => json!({ "id": id, "result": {} }),
                "DOM.getBoxModel" => json!({
                    "id": id,
                    "result": {
                        "model": {
                            "content": [10.0, 20.0, 50.0, 20.0, 50.0, 40.0, 10.0, 40.0]
                        }
                    }
                }),
                "DOM.resolveNode" => {
                    let dom_id = params["backendNodeId"].as_i64().unwrap_or(0);
                    json!({
                        "id": id,
                        "result": { "object": { "objectId": format!("obj-{dom_id}") } }
                    })
                }
                "Runtime.callFunctionOn" => json!({
                    "id": id,
                    "result": {
                        "result": {
                            "type": "object",
                            "value": { "ok": true, "label": "CSV", "value": "csv" }
                        }
                    }
                }),
                "Runtime.evaluate" => {
                    let expr = params["expression"].as_str().unwrap_or("");
                    if expr.contains("document.title") && expr.contains("location.href") {
                        json!({
                            "id": id,
                            "result": {
                                "result": {
                                    "type": "object",
                                    "value": { "title": "Upload Page", "url": "http://localhost:3000/upload" }
                                }
                            }
                        })
                    } else {
                        json!({
                            "id": id,
                            "result": { "result": { "type": "boolean", "value": true } }
                        })
                    }
                }
                _ => json!({ "id": id, "result": {} }),
            };
            write_server_ws_frame(&mut stream, true, 0x1, resp.to_string().as_bytes());
        }
    });

    let tmp = tempfile::tempdir().expect("tempdir");
    let csv_path = tmp.path().join("points.csv");
    let geojson_path = tmp.path().join("map.geojson");
    let env_path = tmp.path().join(".env");
    std::fs::write(&csv_path, "lat,lon\n37.77,-122.41\n").unwrap();
    std::fs::write(
        &geojson_path,
        r#"{"type":"FeatureCollection","features":[]}"#,
    )
    .unwrap();
    std::fs::write(&env_path, "SECRET_KEY=supersecret\n").unwrap();

    let csv_canon = std::fs::canonicalize(&csv_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();
    let geojson_canon = std::fs::canonicalize(&geojson_path)
        .unwrap()
        .to_string_lossy()
        .into_owned();

    let ws_url = format!("ws://127.0.0.1:{port}/devtools/page/upload-1");
    let mut session = BrowserSession::connect_cdp(&ws_url).expect("connect upload cdp");
    session.snapshot().expect("populate refs");

    let missing_path = tmp.path().join("does-not-exist.csv");
    let missing_err = session
        .upload(
            "input[type=file]",
            &[missing_path.to_string_lossy().into_owned()],
        )
        .expect_err("missing upload file must error");
    assert!(missing_err.contains("does not exist"), "err={missing_err}");

    let dir_err = session
        .upload(
            "input[type=file]",
            &[tmp.path().to_string_lossy().into_owned()],
        )
        .expect_err("directory upload must error");
    assert!(dir_err.contains("not a regular file"), "err={dir_err}");

    let ssh_err = session
        .upload("input[type=file]", &["~/.ssh/id_rsa".to_string()])
        .expect_err("~/.ssh/id_rsa must be refused");
    assert!(ssh_err.contains("protected"), "err={ssh_err}");

    let aws_err = session
        .upload("input[type=file]", &["~/.aws/credentials".to_string()])
        .expect_err("~/.aws/credentials must be refused");
    assert!(aws_err.contains("protected"), "err={aws_err}");

    let blyte_env_err = session
        .upload("input[type=file]", &["~/.config/blyte/env".to_string()])
        .expect_err("~/.config/blyte/env must be refused");
    assert!(blyte_env_err.contains("protected"), "err={blyte_env_err}");

    let dotenv_err = session
        .upload(
            "input[type=file]",
            &[env_path.to_string_lossy().into_owned()],
        )
        .expect_err(".env file must be refused");
    assert!(dotenv_err.contains("protected"), "err={dotenv_err}");

    #[cfg(unix)]
    {
        let link_path = tmp.path().join("innocent.csv");
        std::os::unix::fs::symlink(&env_path, &link_path).unwrap();
        let symlink_err = session
            .upload(
                "input[type=file]",
                &[link_path.to_string_lossy().into_owned()],
            )
            .expect_err("symlink to .env must be refused");
        assert!(symlink_err.contains("protected"), "err={symlink_err}");
    }

    assert!(
        commands
            .lock()
            .unwrap()
            .iter()
            .all(|(m, _)| m != "DOM.setFileInputFiles"),
        "rejected upload attempts must never call DOM.setFileInputFiles"
    );

    let missing_selector = session
        .upload("#no-such-input", &[csv_path.to_string_lossy().into_owned()])
        .expect_err("missing file input selector must error");
    assert!(
        missing_selector.contains("#no-such-input"),
        "err={missing_selector}"
    );

    let uploaded_css = session
        .execute(BrowserAction::Upload {
            target: "input[type=file]".to_string(),
            files: vec![csv_path.to_string_lossy().into_owned()],
        })
        .expect("upload single file via CSS selector");
    assert_eq!(uploaded_css.text, "Uploaded 1 file(s) to input[type=file]");

    let uploaded_ref = session
        .upload(
            "e1",
            &[
                csv_path.to_string_lossy().into_owned(),
                geojson_path.to_string_lossy().into_owned(),
            ],
        )
        .expect("upload two files via AX ref");
    assert_eq!(uploaded_ref.text, "Uploaded 2 file(s) to e1");

    let enabled = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let shared_browser = Arc::new(Mutex::new(session));
    let access = Arc::new(blyte_cli::session::SurfaceBrowserToolAccess::new(
        Arc::clone(&enabled),
        Arc::clone(&shared_browser),
    ));
    let prev_global = blyte_agent::tools::global_browser_tools().unwrap();
    let prev_started = blyte_agent::tools::blyte_started_by();
    blyte_agent::tools::set_global_browser_tools(None);
    blyte_agent::tools::set_blyte_started_by(None);
    {
        let _guard = blyte_agent::tools::BrowserToolsGuard::enter(Some(access));
        let spec = blyte_agent::tools::browser_tool_spec();
        let actions = spec.parameters["properties"]["action"]["enum"]
            .as_array()
            .unwrap();
        for expected in ["hover", "select", "upload"] {
            assert!(
                actions.iter().any(|v| v.as_str() == Some(expected)),
                "browser_tool_spec missing action `{expected}`"
            );
        }
        assert!(spec.parameters["properties"].get("files").is_some());
        assert!(spec.parameters["properties"].get("value").is_some());

        struct StubShell;
        impl blyte_agent::shell::Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<blyte_agent::shell::Output, String> {
                Ok(blyte_agent::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        let tool_hover = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            tmp.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "hover", "target": "e1" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!tool_hover.is_error, "err={}", tool_hover.content);
        assert_eq!(tool_hover.content, "Hovered e1 at (30.0, 30.0)");

        let tool_select = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            tmp.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "select", "target": "e2", "text": "CSV" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(!tool_select.is_error, "err={}", tool_select.content);
        assert_eq!(tool_select.content, "Selected 'CSV' (value='csv') on e2");

        let tool_upload_files = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            tmp.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "upload", "target": "input[type=file]", "files": ["points.csv"] }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(
            !tool_upload_files.is_error,
            "err={}",
            tool_upload_files.content
        );
        assert_eq!(
            tool_upload_files.content,
            "Uploaded 1 file(s) to input[type=file]"
        );

        let tool_upload_text = blyte_agent::tools::execute_with_timeout_for_tool_mode(
            tmp.path(),
            &StubShell,
            &blyte_agent::fs::LocalFs,
            "browser",
            &json!({ "action": "upload", "target": "e1", "text": "map.geojson" }),
            Duration::from_secs(5),
            blyte_agent::tools::ToolMode::Conversation,
        );
        assert!(
            !tool_upload_text.is_error,
            "err={}",
            tool_upload_text.content
        );
        assert_eq!(tool_upload_text.content, "Uploaded 1 file(s) to e1");
    }
    blyte_agent::tools::set_blyte_started_by(prev_started);
    blyte_agent::tools::set_global_browser_tools(prev_global);

    shared_browser.lock().unwrap().close().unwrap();
    server.join().expect("server exited");

    let recorded = commands.lock().unwrap();
    let set_files_calls: Vec<&Value> = recorded
        .iter()
        .filter(|(m, _)| m == "DOM.setFileInputFiles")
        .map(|(_, p)| p)
        .collect();
    assert_eq!(set_files_calls.len(), 4, "calls={set_files_calls:?}");
    assert_eq!(set_files_calls[0]["nodeId"].as_i64(), Some(42));
    assert_eq!(set_files_calls[0]["files"], json!([csv_canon]));
    assert_eq!(set_files_calls[1]["backendNodeId"].as_i64(), Some(801));
    assert_eq!(
        set_files_calls[1]["files"],
        json!([csv_canon, geojson_canon])
    );
    assert_eq!(set_files_calls[2]["nodeId"].as_i64(), Some(42));
    assert_eq!(set_files_calls[2]["files"], json!([csv_canon]));
    assert_eq!(set_files_calls[3]["backendNodeId"].as_i64(), Some(801));
    assert_eq!(set_files_calls[3]["files"], json!([geojson_canon]));
}
