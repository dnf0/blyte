//! Offline mock HTTP SSE streaming tests for Anthropic and OpenAI/OpenRouter.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{mpsc, Mutex};
use std::time::{Duration, Instant};

use blyte_provider::anthropic::Anthropic;
use blyte_provider::gemini::Gemini;
use blyte_provider::ollama::Ollama;
use blyte_provider::openai::OpenAi;
use blyte_provider::{Message, Provider, ProviderError, Request, ToolSpec, Usage};
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct CapturedRequest {
    request_line: String,
    headers: Vec<(String, String)>,
    body: Value,
}

impl CapturedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_http_request(stream: &mut TcpStream) -> CapturedRequest {
    let mut buf = [0u8; 2048];
    let mut total = Vec::new();
    let mut header_end = None;
    let mut content_len = 0usize;

    while let Ok(n) = stream.read(&mut buf) {
        if n == 0 {
            break;
        }
        total.extend_from_slice(&buf[..n]);
        if header_end.is_none() {
            if let Some(pos) = total.windows(4).position(|w| w == b"\r\n\r\n") {
                let end = pos + 4;
                header_end = Some(end);
                let head = String::from_utf8_lossy(&total[..end]);
                for line in head.lines().skip(1) {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(end) = header_end {
            if total.len() >= end + content_len {
                break;
            }
        }
    }

    let end = header_end.expect("HTTP request should have header terminator");
    let head = String::from_utf8_lossy(&total[..end]);
    let mut lines = head.lines();
    let request_line = lines.next().unwrap_or_default().to_string();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let body_bytes = &total[end..end + content_len];
    let body = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);

    CapturedRequest {
        request_line,
        headers,
        body,
    }
}

fn write_chunk(stream: &mut TcpStream, data: &str) {
    let chunk = format!("{:x}\r\n{}\r\n", data.len(), data);
    stream.write_all(chunk.as_bytes()).unwrap();
    stream.flush().unwrap();
}

fn finish_chunked(stream: &mut TcpStream) {
    stream.write_all(b"0\r\n\r\n").unwrap();
    stream.flush().unwrap();
    let _ = stream.shutdown(std::net::Shutdown::Write);
}

fn sample_request() -> Request {
    Request {
        system: "You are helpful.".to_string(),
        messages: vec![Message::User("Hello".to_string())],
        tools: vec![ToolSpec {
            name: "read_file".to_string(),
            description: "Read a file".to_string(),
            parameters: json!({
                "type": "object",
                "properties": { "path": { "type": "string" } },
                "required": ["path"]
            }),
        }],
        max_output_tokens: Some(1024),
        timeout: Some(Duration::from_secs(10)),
    }
}

fn spawn_sse_server(body: String) -> (String, mpsc::Receiver<CapturedRequest>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = mpsc::channel();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let captured = read_http_request(&mut stream);
            let _ = tx.send(captured);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    (format!("http://{addr}"), rx)
}

fn spawn_status_server(status: u16, body: String) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = read_http_request(&mut stream);
            let resp = format!(
                "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    format!("http://{addr}")
}

#[test]
fn anthropic_streaming_live_text_deltas_headers_usage_and_cache_control() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (req_tx, req_rx) = mpsc::channel();
    let (first_chunk_tx, first_chunk_rx) = mpsc::channel::<()>();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let captured = read_http_request(&mut stream);
        req_tx.send(captured).unwrap();

        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();

        write_chunk(
            &mut stream,
            concat!(
                "event: message_start\n",
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"model\":\"claude-sonnet-4-5\",\"stop_reason\":null,\"usage\":{\"input_tokens\":1200,\"cache_creation_input_tokens\":300,\"cache_read_input_tokens\":400,\"output_tokens\":1}}}\n\n",
                "event: ping\n",
                "data: {\"type\":\"ping\"}\n\n",
                "event: content_block_start\n",
                "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"secret thought\"}}\n\n",
                "event: content_block_stop\n",
                "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
                "event: content_block_start\n",
                "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Hello\"}}\n\n"
            ),
        );

        first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_text should receive first text_delta before server finishes stream");

        write_chunk(
            &mut stream,
            concat!(
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\", world\"}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"!\"}}\n\n",
                "event: content_block_stop\n",
                "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
                "event: message_delta\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\",\"stop_sequence\":null},\"usage\":{\"output_tokens\":80}}\n\n",
                "event: message_stop\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            ),
        );
        finish_chunked(&mut stream);
    });

    let provider = Anthropic::new("sk-ant-test")
        .with_model("claude-sonnet-4-5")
        .with_api_root(format!("http://{addr}"));
    let req = sample_request();

    let mut chunks = Vec::new();
    let mut signaled = false;
    let resp = provider
        .complete_streaming(&req, &mut |delta| {
            chunks.push(delta.to_string());
            if !signaled && delta == "Hello" {
                signaled = true;
                let _ = first_chunk_tx.send(());
            }
        })
        .expect("Anthropic streaming should succeed");

    server.join().unwrap();

    let captured = req_rx.recv().unwrap();
    assert_eq!(captured.request_line, "POST /messages HTTP/1.1");
    assert_eq!(captured.header("x-api-key"), Some("sk-ant-test"));
    assert_eq!(captured.header("anthropic-version"), Some("2023-06-01"));
    assert_eq!(captured.header("accept"), Some("text/event-stream"));
    assert_eq!(captured.body["stream"], json!(true));
    assert_eq!(
        captured.body["system"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(
        captured.body["tools"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );
    assert_eq!(
        captured.body["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );

    assert_eq!(chunks, vec!["Hello", ", world", "!"]);
    assert_eq!(resp.text, "Hello, world!");
    assert!(resp.tool_calls.is_empty());
    assert_eq!(resp.finish_reason.as_deref(), Some("end_turn"));
    assert_eq!(
        resp.usage,
        Usage {
            input: 1200,
            cached: 400,
            cache_write: 300,
            output: 80,
            thinking: 0,
        }
    );
}

#[test]
fn anthropic_streaming_tool_calls_reconstruction() {
    let sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":50,\"output_tokens\":2}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"Checking files.\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\" \\\"src/lib.rs\\\"}\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_2\",\"name\":\"pwd\",\"input\":{}}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":42}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();

    let (url, _rx) = spawn_sse_server(sse);
    let provider = Anthropic::new("sk-ant-test").with_api_root(url);
    let mut chunks = Vec::new();
    let resp = provider
        .complete_streaming(&sample_request(), &mut |c| chunks.push(c.to_string()))
        .expect("tool_use streaming should succeed");

    assert_eq!(chunks, vec!["Checking files."]);
    assert_eq!(resp.text, "Checking files.");
    assert_eq!(resp.finish_reason.as_deref(), Some("tool_use"));
    assert_eq!(resp.tool_calls.len(), 2);
    assert_eq!(resp.tool_calls[0].id, "toolu_1");
    assert_eq!(resp.tool_calls[0].name, "read_file");
    assert_eq!(resp.tool_calls[0].arguments, json!({"path": "src/lib.rs"}));
    assert_eq!(resp.tool_calls[1].id, "toolu_2");
    assert_eq!(resp.tool_calls[1].name, "pwd");
    assert_eq!(resp.tool_calls[1].arguments, json!({}));
    assert_eq!(resp.usage.input, 50);
    assert_eq!(resp.usage.output, 42);
}

#[test]
fn anthropic_streaming_mid_stream_sse_error_propagates() {
    let sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_err\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":10,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"partial\"}}\n\n",
        "event: error\n",
        "data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Overloaded\"}}\n\n"
    )
    .to_string();

    let (url, _rx) = spawn_sse_server(sse);
    let provider = Anthropic::new("sk-ant-test").with_api_root(url);
    let mut chunks = Vec::new();
    let err = provider
        .complete_streaming(&sample_request(), &mut |c| chunks.push(c.to_string()))
        .unwrap_err();

    assert_eq!(chunks, vec!["partial"]);
    match err {
        ProviderError::Api { status, body } => {
            assert_eq!(status, 503);
            assert!(body.contains("overloaded_error"));
            assert!(body.contains("Overloaded"));
        }
        other => panic!("expected ProviderError::Api, got {other:?}"),
    }
}

#[test]
fn anthropic_streaming_http_error_and_truncated_stream_errors() {
    let err_url = spawn_status_server(
        429,
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"Too many requests"}}"#
            .to_string(),
    );
    let p_err = Anthropic::new("sk-ant-test").with_api_root(err_url);
    let http_err = p_err
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(http_err, ProviderError::Api { status: 429, .. }));

    let truncated_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_trunc\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"cut off\"}}\n\n"
    )
    .to_string();
    let (trunc_url, _rx) = spawn_sse_server(truncated_sse);
    let p_trunc = Anthropic::new("sk-ant-test").with_api_root(trunc_url);
    let trunc_err = p_trunc
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(trunc_err, ProviderError::Parse(_)));

    let bad_tool_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_bad\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"t1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"path\\\":\"}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let (bad_tool_url, _rx) = spawn_sse_server(bad_tool_sse);
    let p_bad_tool = Anthropic::new("sk-ant-test").with_api_root(bad_tool_url);
    let bad_tool_err = p_bad_tool
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(bad_tool_err, ProviderError::Parse(_)));
}

#[test]
fn openai_streaming_live_text_deltas_and_usage() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (req_tx, req_rx) = mpsc::channel();
    let (first_chunk_tx, first_chunk_rx) = mpsc::channel::<()>();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let captured = read_http_request(&mut stream);
        req_tx.send(captured).unwrap();

        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();

        write_chunk(
            &mut stream,
            concat!(
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Live \"},\"finish_reason\":null}]}\n\n"
            ),
        );

        first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_text should receive first delta.content before [DONE]");

        write_chunk(
            &mut stream,
            concat!(
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"stream!\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[],\"usage\":{\"prompt_tokens\":1000,\"completion_tokens\":300,\"prompt_tokens_details\":{\"cached_tokens\":600},\"completion_tokens_details\":{\"reasoning_tokens\":50}}}\n\n",
                "data: [DONE]\n\n"
            ),
        );
        finish_chunked(&mut stream);
    });

    let provider = OpenAi::new("sk-openai-test")
        .with_model("gpt-5.5")
        .with_base_url(format!("http://{addr}"));
    let req = sample_request();

    let mut chunks = Vec::new();
    let mut signaled = false;
    let resp = provider
        .complete_streaming(&req, &mut |delta| {
            chunks.push(delta.to_string());
            if !signaled && delta == "Live " {
                signaled = true;
                let _ = first_chunk_tx.send(());
            }
        })
        .expect("OpenAI streaming should succeed");

    server.join().unwrap();

    let captured = req_rx.recv().unwrap();
    assert_eq!(captured.request_line, "POST /chat/completions HTTP/1.1");
    assert_eq!(
        captured.header("authorization"),
        Some("Bearer sk-openai-test")
    );
    assert_eq!(captured.header("accept"), Some("text/event-stream"));
    assert_eq!(captured.body["stream"], json!(true));
    assert_eq!(
        captured.body["stream_options"],
        json!({"include_usage": true})
    );
    assert_eq!(captured.body["max_completion_tokens"], json!(1024));

    assert_eq!(chunks, vec!["Live ", "stream!"]);
    assert_eq!(resp.text, "Live stream!");
    assert!(resp.tool_calls.is_empty());
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(
        resp.usage,
        Usage {
            input: 400,
            cached: 600,
            cache_write: 0,
            output: 250,
            thinking: 50,
        }
    );
}

#[test]
fn openrouter_streaming_keepalive_cache_control_and_usage() {
    let sse = concat!(
        ": OPENROUTER PROCESSING\n\n",
        "data: {\"id\":\"gen-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"Hi \"},\"finish_reason\":null}],\"usage\":null}\n\n",
        ": OPENROUTER PROCESSING\n\n",
        "data: {\"id\":\"gen-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"OpenRouter\"},\"finish_reason\":null}],\"usage\":null}\n\n",
        "data: {\"id\":\"gen-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":200,\"completion_tokens\":25,\"prompt_tokens_details\":{\"cached_tokens\":120}}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();

    let (url, req_rx) = spawn_sse_server(sse);

    let provider = {
        let _guard = ENV_LOCK.lock().unwrap();
        let prev = std::env::var("OPENROUTER_API_KEY").ok();
        std::env::set_var("OPENROUTER_API_KEY", "sk-or-test");
        let p = OpenAi::openrouter_from_env()
            .expect("openrouter_from_env should succeed")
            .with_model("anthropic/claude-sonnet-4-5")
            .with_base_url(url);
        match prev {
            Some(v) => std::env::set_var("OPENROUTER_API_KEY", v),
            None => std::env::remove_var("OPENROUTER_API_KEY"),
        }
        p
    };

    let mut chunks = Vec::new();
    let resp = provider
        .complete_streaming(&sample_request(), &mut |c| chunks.push(c.to_string()))
        .expect("OpenRouter streaming should succeed");

    let captured = req_rx.recv().unwrap();
    assert_eq!(captured.header("authorization"), Some("Bearer sk-or-test"));
    assert_eq!(captured.body["stream"], json!(true));
    assert_eq!(
        captured.body["stream_options"],
        json!({"include_usage": true})
    );
    assert_eq!(
        captured.body["messages"][0]["content"][0]["cache_control"],
        json!({"type": "ephemeral"})
    );

    assert_eq!(chunks, vec!["Hi ", "OpenRouter"]);
    assert_eq!(resp.text, "Hi OpenRouter");
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(
        resp.usage,
        Usage {
            input: 80,
            cached: 120,
            cache_write: 0,
            output: 25,
            thinking: 0,
        }
    );
}

#[test]
fn openai_streaming_tool_calls_reconstruction() {
    let sse = concat!(
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null,\"tool_calls\":[{\"index\":0,\"id\":\"call_alpha\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_beta\",\"type\":\"function\",\"function\":{\"name\":\"bash\",\"arguments\":\"{\\\"cmd\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Cargo.toml\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"function\":{\"arguments\":\"\\\"cargo test\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":2,\"id\":\"call_gamma\",\"type\":\"function\",\"function\":{\"name\":\"pwd\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"chatcmpl-tc\",\"choices\":[],\"usage\":{\"prompt_tokens\":60,\"completion_tokens\":30}}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();

    let (url, _rx) = spawn_sse_server(sse);
    let provider = OpenAi::new("sk-openai-test").with_base_url(url);
    let mut chunks = Vec::new();
    let resp = provider
        .complete_streaming(&sample_request(), &mut |c| chunks.push(c.to_string()))
        .expect("OpenAI tool call streaming should succeed");

    assert!(chunks.is_empty());
    assert!(resp.text.is_empty());
    assert_eq!(resp.finish_reason.as_deref(), Some("tool_calls"));
    assert_eq!(resp.tool_calls.len(), 3);
    assert_eq!(resp.tool_calls[0].id, "call_alpha");
    assert_eq!(resp.tool_calls[0].name, "read_file");
    assert_eq!(resp.tool_calls[0].arguments, json!({"path": "Cargo.toml"}));
    assert_eq!(resp.tool_calls[1].id, "call_beta");
    assert_eq!(resp.tool_calls[1].name, "bash");
    assert_eq!(resp.tool_calls[1].arguments, json!({"cmd": "cargo test"}));
    assert_eq!(resp.tool_calls[2].id, "call_gamma");
    assert_eq!(resp.tool_calls[2].name, "pwd");
    assert_eq!(resp.tool_calls[2].arguments, json!({}));
    assert_eq!(resp.usage.input, 60);
    assert_eq!(resp.usage.output, 30);
}

#[test]
fn openai_streaming_error_handling_http_stream_truncated_and_malformed() {
    let err_url = spawn_status_server(
        500,
        r#"{"error":{"message":"Internal error","type":"server_error"}}"#.to_string(),
    );
    let p_http = OpenAi::new("sk-test").with_base_url(err_url);
    let http_err = p_http
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(http_err, ProviderError::Api { status: 500, .. }));

    let mid_err_sse = concat!(
        "data: {\"id\":\"chatcmpl-e\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"half\"},\"finish_reason\":null}]}\n\n",
        "data: {\"error\":{\"code\":502,\"message\":\"Upstream provider error\"}}\n\n"
    )
    .to_string();
    let (mid_url, _rx) = spawn_sse_server(mid_err_sse);
    let p_mid = OpenAi::new("sk-test").with_base_url(mid_url);
    let mut chunks = Vec::new();
    let mid_err = p_mid
        .complete_streaming(&sample_request(), &mut |c| chunks.push(c.to_string()))
        .unwrap_err();
    assert_eq!(chunks, vec!["half"]);
    match mid_err {
        ProviderError::Api { status, body } => {
            assert_eq!(status, 502);
            assert!(body.contains("Upstream provider error"));
        }
        other => panic!("expected ProviderError::Api, got {other:?}"),
    }

    let trunc_sse = "data: {\"id\":\"chatcmpl-t\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"cut\"},\"finish_reason\":null}]}\n\n".to_string();
    let (trunc_url, _rx) = spawn_sse_server(trunc_sse);
    let p_trunc = OpenAi::new("sk-test").with_base_url(trunc_url);
    let trunc_err = p_trunc
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(trunc_err, ProviderError::Parse(_)));

    let malformed_sse = "data: {not-valid-json\n\n".to_string();
    let (malformed_url, _rx) = spawn_sse_server(malformed_sse);
    let p_malformed = OpenAi::new("sk-test").with_base_url(malformed_url);
    let malformed_err = p_malformed
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(malformed_err, ProviderError::Parse(_)));

    let bad_args_sse = concat!(
        "data: {\"id\":\"chatcmpl-ba\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"function\":{\"name\":\"read_file\",\"arguments\":\"{\\\"path\\\":\"}}]},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (bad_args_url, _rx) = spawn_sse_server(bad_args_sse);
    let p_bad_args = OpenAi::new("sk-test").with_base_url(bad_args_url);
    let bad_args_err = p_bad_args
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(bad_args_err, ProviderError::Parse(_)));
}

#[test]
fn streaming_honors_request_timeout() {
    let spawn_stall = || {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let _ = read_http_request(&mut stream);
                std::thread::sleep(Duration::from_secs(30));
            }
        });
        format!("http://{addr}")
    };

    let limit = Duration::from_millis(200);
    let req = Request {
        system: String::new(),
        messages: vec![Message::User("hi".into())],
        tools: Vec::new(),
        max_output_tokens: None,
        timeout: Some(limit),
    };

    let anthropic = Anthropic::new("sk-test").with_api_root(spawn_stall());
    let start = Instant::now();
    let err = anthropic.complete_streaming(&req, &mut |_| {}).unwrap_err();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(err.is_timeout(), "expected timeout error, got {err:?}");

    let openai = OpenAi::new("sk-test").with_base_url(spawn_stall());
    let start = Instant::now();
    let err = openai.complete_streaming(&req, &mut |_| {}).unwrap_err();
    assert!(start.elapsed() < Duration::from_secs(10));
    assert!(err.is_timeout(), "expected timeout error, got {err:?}");
}

#[test]
fn streaming_accepts_json_response_when_server_replies_application_json() {
    let anthropic_json = json!({
        "id": "msg_json",
        "type": "message",
        "role": "assistant",
        "content": [{"type": "text", "text": "JSON reply"}],
        "stop_reason": "end_turn",
        "usage": {"input_tokens": 12, "output_tokens": 4}
    })
    .to_string();
    let ant_url = spawn_status_server(200, anthropic_json);
    let ant = Anthropic::new("sk-ant-test").with_api_root(ant_url);
    let mut ant_chunks = Vec::new();
    let ant_resp = ant
        .complete_streaming(&sample_request(), &mut |c| ant_chunks.push(c.to_string()))
        .expect("Anthropic JSON response should succeed");
    assert_eq!(ant_chunks, vec!["JSON reply"]);
    assert_eq!(ant_resp.text, "JSON reply");
    assert_eq!(ant_resp.usage.input, 12);
    assert_eq!(ant_resp.usage.output, 4);

    let openai_json = json!({
        "id": "chatcmpl-json",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {"role": "assistant", "content": "OpenAI JSON"},
            "finish_reason": "stop"
        }],
        "usage": {"prompt_tokens": 20, "completion_tokens": 5}
    })
    .to_string();
    let oai_url = spawn_status_server(200, openai_json);
    let oai = OpenAi::new("sk-openai-test").with_base_url(oai_url);
    let mut oai_chunks = Vec::new();
    let oai_resp = oai
        .complete_streaming(&sample_request(), &mut |c| oai_chunks.push(c.to_string()))
        .expect("OpenAI JSON response should succeed");
    assert_eq!(oai_chunks, vec!["OpenAI JSON"]);
    assert_eq!(oai_resp.text, "OpenAI JSON");
    assert_eq!(oai_resp.usage.input, 20);
    assert_eq!(oai_resp.usage.output, 5);
}

fn spawn_raw_response_server(raw_response: &'static [u8]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = read_http_request(&mut stream);
            let _ = stream.write_all(raw_response);
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    });

    format!("http://{addr}")
}

#[test]
fn anthropic_streaming_rejects_tool_use_missing_index_id_or_name() {
    let missing_index_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let (url, _rx) = spawn_sse_server(missing_index_sse);
    let err = Anthropic::new("sk-ant-test")
        .with_api_root(url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => assert!(
            msg.contains("index"),
            "expected missing index parse error, got: {msg}"
        ),
        other => panic!("expected ProviderError::Parse, got {other:?}"),
    }

    let missing_id_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_2\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"name\":\"read_file\",\"input\":{}}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let (url, _rx) = spawn_sse_server(missing_id_sse);
    let err = Anthropic::new("sk-ant-test")
        .with_api_root(url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => assert!(
            msg.contains("id"),
            "expected missing id parse error, got: {msg}"
        ),
        other => panic!("expected ProviderError::Parse, got {other:?}"),
    }

    let missing_name_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_3\",\"usage\":{\"input_tokens\":5,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_1\",\"input\":{}}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n"
    )
    .to_string();
    let (url, _rx) = spawn_sse_server(missing_name_sse);
    let err = Anthropic::new("sk-ant-test")
        .with_api_root(url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => assert!(
            msg.contains("name"),
            "expected missing name parse error, got: {msg}"
        ),
        other => panic!("expected ProviderError::Parse, got {other:?}"),
    }
}

#[test]
fn openai_streaming_rejects_tool_calls_delta_missing_index() {
    let missing_index_first_sse = concat!(
        "data: {\"id\":\"chatcmpl-ni1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"function\":{\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (url, _rx) = spawn_sse_server(missing_index_first_sse);
    let err = OpenAi::new("sk-test")
        .with_base_url(url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => assert!(
            msg.contains("index"),
            "expected missing index parse error, got: {msg}"
        ),
        other => panic!("expected ProviderError::Parse, got {other:?}"),
    }

    let missing_index_after_pending_sse = concat!(
        "data: {\"id\":\"chatcmpl-ni2\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":\"\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-ni2\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"id\":\"call_2\",\"type\":\"function\",\"function\":{\"name\":\"pwd\",\"arguments\":\"{}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: [DONE]\n\n"
    )
    .to_string();
    let (url, _rx) = spawn_sse_server(missing_index_after_pending_sse);
    let err = OpenAi::new("sk-test")
        .with_base_url(url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match err {
        ProviderError::Parse(msg) => assert!(
            msg.contains("index"),
            "expected missing index parse error, got: {msg}"
        ),
        other => panic!("expected ProviderError::Parse, got {other:?}"),
    }
}

#[test]
fn streaming_surfaces_unreadable_http_error_response_body() {
    let bad_chunked_error = b"HTTP/1.1 502 Bad Gateway\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\nZZZZ\r\n";

    let ant_url = spawn_raw_response_server(bad_chunked_error);
    let ant_err = Anthropic::new("sk-ant-test")
        .with_api_root(ant_url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match ant_err {
        ProviderError::Transport(msg) => {
            assert!(
                msg.contains("502") && msg.contains("error response body"),
                "expected unreadable HTTP 502 error response body message, got: {msg}"
            );
        }
        other => panic!("expected ProviderError::Transport, got {other:?}"),
    }

    let oai_url = spawn_raw_response_server(bad_chunked_error);
    let oai_err = OpenAi::new("sk-test")
        .with_base_url(oai_url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    match oai_err {
        ProviderError::Transport(msg) => {
            assert!(
                msg.contains("502") && msg.contains("error response body"),
                "expected unreadable HTTP 502 error response body message, got: {msg}"
            );
        }
        other => panic!("expected ProviderError::Transport, got {other:?}"),
    }
}

#[test]
fn ollama_streaming_live_ndjson_thinking_tool_calls_usage_and_num_predict() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (req_tx, req_rx) = mpsc::channel();
    let (first_chunk_tx, first_chunk_rx) = mpsc::channel::<()>();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let captured = read_http_request(&mut stream);
        req_tx.send(captured).unwrap();

        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Type: application/x-ndjson\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .unwrap();
        stream.flush().unwrap();

        write_chunk(
            &mut stream,
            concat!(
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"thinking\":\"private thought\"},\"done\":false}\n",
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"Live \"},\"done\":false}\n"
            ),
        );

        first_chunk_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("on_text should receive first Ollama NDJSON chunk before done=true");

        write_chunk(
            &mut stream,
            concat!(
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"Ollama!\"},\"done\":false}\n",
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"tool_calls\":[{\"id\":\"call_ol1\",\"type\":\"function\",\"function\":{\"name\":\"read_file\",\"arguments\":{\"path\":\"Cargo.toml\"}}}]},\"done\":false}\n",
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":91,\"eval_count\":19}\n"
            ),
        );
        finish_chunked(&mut stream);
    });

    let provider = Ollama::from_env_or_default()
        .with_model("qwen3:14b+think")
        .with_api_root(format!("http://{addr}"))
        .with_api_key("ol-test-key");
    let req = sample_request();

    let mut chunks = Vec::new();
    let mut signaled = false;
    let resp = provider
        .complete_streaming(&req, &mut |delta| {
            chunks.push(delta.to_string());
            if !signaled && delta == "Live " {
                signaled = true;
                let _ = first_chunk_tx.send(());
            }
        })
        .expect("Ollama NDJSON streaming should succeed");

    server.join().unwrap();

    let captured = req_rx.recv().unwrap();
    assert_eq!(captured.request_line, "POST /api/chat HTTP/1.1");
    assert_eq!(captured.header("authorization"), Some("Bearer ol-test-key"));
    assert_eq!(captured.body["stream"], json!(true));
    assert_eq!(captured.body["think"], json!(true));
    assert_eq!(captured.body["options"]["num_predict"], json!(1024));

    assert_eq!(chunks, vec!["Live ", "Ollama!"]);
    assert_eq!(resp.text, "Live Ollama!");
    assert_eq!(resp.finish_reason.as_deref(), Some("stop"));
    assert_eq!(resp.tool_calls.len(), 1);
    assert_eq!(resp.tool_calls[0].id, "call_ol1");
    assert_eq!(resp.tool_calls[0].name, "read_file");
    assert_eq!(resp.tool_calls[0].arguments, json!({"path": "Cargo.toml"}));
    assert_eq!(
        resp.usage,
        Usage {
            input: 91,
            cached: 0,
            cache_write: 0,
            output: 19,
            thinking: 0,
        }
    );
}

fn spawn_status_with_retry_after_server(
    status: u16,
    retry_after: &'static str,
    body: &'static str,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = read_http_request(&mut stream);
            let resp = format!(
                "HTTP/1.1 {status} Too Many Requests\r\nContent-Type: application/json\r\nRetry-After: {retry_after}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(resp.as_bytes());
            let _ = stream.flush();
            let _ = stream.shutdown(std::net::Shutdown::Write);
        }
    });

    format!("http://{addr}")
}

#[test]
fn http_retry_after_header_captured_by_providers() {
    let ant_url = spawn_status_with_retry_after_server(
        429,
        "19",
        r#"{"type":"error","error":{"type":"rate_limit_error","message":"slow down"}}"#,
    );
    let ant_err = Anthropic::new("sk-ant-test")
        .with_api_root(ant_url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(ant_err, ProviderError::Api { status: 429, .. }));
    assert_eq!(ant_err.retry_after(), Some(Duration::from_secs(19)));

    let oai_url =
        spawn_status_with_retry_after_server(529, "27", r#"{"error":{"message":"overloaded"}}"#);
    let oai_err = OpenAi::new("sk-oai-test")
        .with_base_url(oai_url)
        .complete(&sample_request())
        .unwrap_err();
    assert!(matches!(oai_err, ProviderError::Api { status: 529, .. }));
    assert_eq!(oai_err.retry_after(), Some(Duration::from_secs(27)));

    let gem_url = spawn_status_with_retry_after_server(
        429,
        "33",
        r#"{"error":{"code":429,"message":"quota burst"}}"#,
    );
    let gem_err = Gemini::new_api_key("gem-test")
        .with_api_root(gem_url)
        .complete(&sample_request())
        .unwrap_err();
    assert!(matches!(gem_err, ProviderError::Api { status: 429, .. }));
    assert_eq!(gem_err.retry_after(), Some(Duration::from_secs(33)));

    let ol_url = spawn_status_with_retry_after_server(408, "12", r#"{"error":"timeout"}"#);
    let ol_err = Ollama::from_env_or_default()
        .with_api_root(ol_url)
        .complete_streaming(&sample_request(), &mut |_| {})
        .unwrap_err();
    assert!(matches!(ol_err, ProviderError::Api { status: 408, .. }));
    assert_eq!(ol_err.retry_after(), Some(Duration::from_secs(12)));
}

fn spawn_stall_after_first_chunk_server(
    content_type: &'static str,
    first_chunk: &'static str,
) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let _ = read_http_request(&mut stream);
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(head.as_bytes());
            let chunk = format!("{:x}\r\n{}\r\n", first_chunk.len(), first_chunk);
            let _ = stream.write_all(chunk.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(15));
        }
    });
    format!("http://{addr}")
}

#[test]
fn streaming_preserves_idle_timeout_when_request_timeout_exceeds_idle() {
    let long_req_timeout = Request {
        system: String::new(),
        messages: vec![Message::User("hi".into())],
        tools: Vec::new(),
        max_output_tokens: None,
        timeout: Some(Duration::from_secs(10)),
    };
    let short_idle = Duration::from_millis(200);
    let long_cap = Duration::from_secs(30);

    let ant_url = spawn_stall_after_first_chunk_server(
        "text/event-stream",
        "event: message_start\ndata: {\"type\":\"message_start\",\"message\":{\"id\":\"m1\",\"usage\":{\"input_tokens\":1,\"output_tokens\":0}}}\n\n",
    );
    let ant = Anthropic::new("sk-ant-test")
        .with_api_root(ant_url)
        .with_stream_timeouts(short_idle, long_cap);
    let start = Instant::now();
    let ant_err = ant
        .complete_streaming(&long_req_timeout, &mut |_| {})
        .unwrap_err();
    let ant_elapsed = start.elapsed();
    assert!(ant_err.is_timeout(), "expected timeout, got {ant_err:?}");
    assert!(
        ant_elapsed < Duration::from_secs(3),
        "Anthropic stalled stream should hit 200ms idle timeout rather than 10s req.timeout, took {ant_elapsed:?}"
    );

    let oai_url = spawn_stall_after_first_chunk_server(
        "text/event-stream",
        "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"hi\"},\"finish_reason\":null}]}\n\n",
    );
    let oai = OpenAi::new("sk-oai-test")
        .with_base_url(oai_url)
        .with_stream_timeouts(short_idle, long_cap);
    let start = Instant::now();
    let oai_err = oai
        .complete_streaming(&long_req_timeout, &mut |_| {})
        .unwrap_err();
    let oai_elapsed = start.elapsed();
    assert!(oai_err.is_timeout(), "expected timeout, got {oai_err:?}");
    assert!(
        oai_elapsed < Duration::from_secs(3),
        "OpenAI stalled stream should hit 200ms idle timeout rather than 10s req.timeout, took {oai_elapsed:?}"
    );

    let ol_url = spawn_stall_after_first_chunk_server(
        "application/x-ndjson",
        "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"hi\"},\"done\":false}\n",
    );
    let ol = Ollama::from_env_or_default()
        .with_api_root(ol_url)
        .with_stream_timeouts(short_idle, long_cap);
    let start = Instant::now();
    let ol_err = ol
        .complete_streaming(&long_req_timeout, &mut |_| {})
        .unwrap_err();
    let ol_elapsed = start.elapsed();
    assert!(ol_err.is_timeout(), "expected timeout, got {ol_err:?}");
    assert!(
        ol_elapsed < Duration::from_secs(3),
        "Ollama stalled stream should hit 200ms idle timeout rather than 10s req.timeout, took {ol_elapsed:?}"
    );
}
