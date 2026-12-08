//! The ChatGPT-login adapter: reuse a Codex CLI login (never refresh), speak the Responses API
//! over SSE. Recorded data only; a temporary CODEX_HOME, never the real one.

use blyte_provider::chatgpt::ChatGpt;
use blyte_provider::registry::{detect_provider_kind, ProviderKind};
use blyte_provider::{Message, ProviderError, Request, ToolSpec, UserPart};
use serde_json::json;

fn b64url(s: &str) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let b = s.as_bytes();
    let mut out = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..(c.len() + 1) {
            out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
        }
    }
    out
}

fn jwt(exp: u64, account: &str) -> String {
    let payload =
        json!({"exp": exp, "https://api.openai.com/auth": {"chatgpt_account_id": account}});
    format!(
        "{}.{}.sig",
        b64url(r#"{"alg":"none"}"#),
        b64url(&payload.to_string())
    )
}

fn home(auth: serde_json::Value) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    std::fs::write(d.path().join("auth.json"), auth.to_string()).unwrap();
    d
}

const NOW: u64 = 1_800_000_000;

#[test]
fn a_valid_login_is_reused_and_the_account_id_comes_from_the_token_when_absent() {
    let h =
        home(json!({"tokens": {"access_token": jwt(NOW + 3600, "acct-123"), "account_id": null}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5");
    assert_eq!(p.account_id(), "acct-123");
    assert_eq!(blyte_provider::Provider::model_id(&p), "chatgpt/gpt-5.5");
}

#[test]
fn an_auth_json_with_no_tokens_object_is_an_auth_error() {
    let h = home(json!({}));
    assert!(matches!(
        ChatGpt::from_codex_home(h.path(), NOW),
        Err(ProviderError::Auth(_))
    ));
}

#[test]
fn a_token_about_to_expire_is_refused_with_how_to_refresh_it() {
    let h = home(json!({"tokens": {"access_token": jwt(NOW + 60, "a"), "account_id": "a"}}));
    match ChatGpt::from_codex_home(h.path(), NOW) {
        Err(ProviderError::Auth(m)) => {
            assert!(m.contains("run any codex command to refresh"), "{m}")
        }
        Err(e) => panic!("wrong error: {e:?}"),
        Ok(_) => panic!("an expiring token must be refused"),
    }
}

#[test]
fn a_missing_login_is_a_missing_key() {
    let d = tempfile::tempdir().unwrap();
    assert!(matches!(
        ChatGpt::from_codex_home(d.path(), NOW),
        Err(ProviderError::MissingKey(_))
    ));
}

#[test]
fn the_body_is_a_stateless_streaming_responses_request() {
    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5");
    let b = p.body(&Request {
        system: String::new(),
        messages: vec![
            Message::User("fix it".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "read".into(),
                arguments: json!({"path": "a"}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "read".into(),
                content: "A".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        tools: vec![ToolSpec {
            name: "read".into(),
            description: "Read".into(),
            parameters: json!({"type": "object"}),
        }],
        max_output_tokens: None,
        timeout: None,
    });
    assert_eq!(b["store"], false);
    assert_eq!(b["stream"], true);
    assert_eq!(b["instructions"], "You are a helpful assistant.");
    let input = b["input"].as_array().unwrap();
    assert_eq!(input[0]["content"][0]["type"], "input_text");
    assert_eq!(input[1]["type"], "function_call");
    assert!(input[1]["arguments"].is_string());
    assert_eq!(input[2]["type"], "function_call_output");
    assert_eq!(input[2]["call_id"], "c1");
    assert_eq!(b["tools"][0]["type"], "function");
    assert_eq!(b["tools"][0]["name"], "read");
}

#[test]
fn sse_yields_tool_calls_text_and_usage() {
    let sse = [
        r#"data: {"type":"response.created","response":{}}"#,
        r#"data: {"type":"response.output_item.done","item":{"type":"function_call","call_id":"c9","name":"bash","arguments":"{\"command\":\"ls\"}"}}"#,
        r#"data: {"type":"response.output_item.done","item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Looking."}]}}"#,
        r#"data: {"type":"response.completed","response":{"usage":{"input_tokens":1000,"input_tokens_details":{"cached_tokens":600},"output_tokens":300,"output_tokens_details":{"reasoning_tokens":100}}}}"#,
        "",
    ].join("\n\n");
    let r = ChatGpt::parse_sse(&sse).unwrap();
    assert_eq!(r.tool_calls.len(), 1);
    assert_eq!(r.tool_calls[0].id, "c9");
    assert_eq!(r.tool_calls[0].arguments, json!({"command": "ls"}));
    assert_eq!(r.text, "Looking.");
    assert_eq!(
        (
            r.usage.input,
            r.usage.cached,
            r.usage.output,
            r.usage.thinking
        ),
        (400, 600, 200, 100)
    );
}

#[test]
fn a_failed_response_is_an_error() {
    let sse = r#"data: {"type":"response.failed","response":{"error":{"message":"quota"}}}"#;
    assert!(ChatGpt::parse_sse(sse).is_err());
}

#[test]
fn the_prefix_routes_before_the_ollama_colon_rule() {
    assert_eq!(
        detect_provider_kind(Some("chatgpt/gpt-5.5")),
        ProviderKind::ChatGpt
    );
}

#[test]
fn user_parts_wire_shape() {
    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5");
    let b = p.body(&Request {
        messages: vec![Message::UserParts(vec![
            UserPart::Text("look".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: std::sync::Arc::from("QUJD"),
            },
        ])],
        ..Default::default()
    });
    assert_eq!(
        b["input"][0],
        json!({
            "type": "message",
            "role": "user",
            "content": [
                {"type": "input_text", "text": "look"},
                {"type": "input_image", "image_url": "data:image/png;base64,QUJD"}
            ]
        })
    );
}

#[test]
fn parse_sse_skips_delta_json_and_handles_missing_event_fallback() {
    let sse = [
        "event: response.created",
        "data: {not-json-at-all",
        "",
        "event: response.output_text.delta",
        "data: {{{invalid delta json should be skipped}}}",
        "",
        "event: response.function_call_arguments.delta",
        "data: not valid json either",
        "",
        "event: response.output_item.done",
        r#"data: {"type":"response.output_item.done","item":{"type":"message","content":[{"type":"output_text","text":"streamed ok"}]}}"#,
        "",
        r#"data: {"type":"response.completed","response":{"status":"completed","usage":{"input_tokens":10,"output_tokens":5}}}"#,
        "",
    ]
    .join("\n");

    let r = ChatGpt::parse_sse(&sse).unwrap();
    assert_eq!(r.text, "streamed ok");
    assert_eq!(r.finish_reason.as_deref(), Some("completed"));
    assert_eq!(r.usage.input, 10);
    assert_eq!(r.usage.output, 5);
}

#[test]
fn chatgpt_streams_sse_line_by_line_over_http_without_10mb_cap() {
    use blyte_provider::Provider;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut b).unwrap_or(0) == 0 {
                    break;
                }
                head.push(b[0]);
            }
            let head_str = String::from_utf8_lossy(&head);
            let content_len = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                let _ = stream.read_exact(&mut body);
            }

            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers.as_bytes());
            let delta_line = format!(
                "event: response.output_text.delta\ndata: {}\n\n",
                "x".repeat(4096)
            );
            let delta_chunk = format!("{:x}\r\n{}\r\n", delta_line.len(), delta_line);
            for _ in 0..2700 {
                if stream.write_all(delta_chunk.as_bytes()).is_err() {
                    return;
                }
            }
            let final_events = concat!(
                "event: response.output_item.done\n",
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"beyond-10mb\"}]}}\n\n",
                "event: response.completed\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":5,\"output_tokens\":2}}}\n\n",
            );
            let final_chunk = format!("{:x}\r\n{}\r\n0\r\n\r\n", final_events.len(), final_events);
            let _ = stream.write_all(final_chunk.as_bytes());
            let _ = stream.flush();
        }
    });

    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5")
        .with_base_url(format!("http://{addr}"));
    let r = p
        .complete(&Request {
            messages: vec![Message::User("hi".into())],
            ..Default::default()
        })
        .unwrap();
    assert_eq!(r.text, "beyond-10mb");
    assert_eq!(r.finish_reason.as_deref(), Some("completed"));
}

#[test]
fn chatgpt_deadline_overflow_returns_error() {
    use blyte_provider::Provider;
    use std::time::Duration;

    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5")
        .with_base_url("http://127.0.0.1:1")
        .with_stream_timeouts(Duration::from_secs(1), Duration::MAX);

    match p.complete(&Request {
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    }) {
        Err(ProviderError::Transport(msg)) => {
            assert!(msg.contains("deadline overflow"), "{msg}");
        }
        Err(other) => panic!("expected Transport deadline overflow error, got {other:?}"),
        Ok(_) => panic!("expected deadline overflow to fail"),
    }
}

#[test]
fn chatgpt_enforces_deadline_when_timeout_exceeds_idle_and_server_stalls_near_deadline() {
    use blyte_provider::Provider;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut b).unwrap_or(0) == 0 {
                    break;
                }
                head.push(b[0]);
            }
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers.as_bytes());
            let delta = "event: response.output_text.delta\ndata: {\"delta\":\"a\"}\n\n";
            let chunk = format!("{:x}\r\n{}\r\n", delta.len(), delta);
            let _ = stream.write_all(chunk.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(350));
            let _ = stream.write_all(chunk.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(10));
        }
    });

    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5")
        .with_base_url(format!("http://{addr}"))
        .with_stream_timeouts(Duration::from_millis(400), Duration::from_secs(10));

    let started = Instant::now();
    let err = p
        .complete(&Request {
            messages: vec![Message::User("hi".into())],
            timeout: Some(Duration::from_millis(450)),
            ..Default::default()
        })
        .expect_err("stalled stream past request timeout should fail");
    let elapsed = started.elapsed();
    assert!(err.is_timeout(), "expected timeout error, got {err:?}");
    assert!(
        elapsed < Duration::from_millis(750),
        "expected stream to stop near 450ms deadline rather than blocking for base_idle, took {elapsed:?}"
    );
}

#[test]
fn chatgpt_enforces_base_cap_when_no_request_timeout_and_server_stalls_near_cap() {
    use blyte_provider::Provider;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::time::{Duration, Instant};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    std::thread::spawn(move || {
        if let Ok((mut stream, _)) = listener.accept() {
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut b).unwrap_or(0) == 0 {
                    break;
                }
                head.push(b[0]);
            }
            let headers = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
            let _ = stream.write_all(headers.as_bytes());
            let delta = "event: response.output_text.delta\ndata: {\"delta\":\"a\"}\n\n";
            let chunk = format!("{:x}\r\n{}\r\n", delta.len(), delta);
            let _ = stream.write_all(chunk.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_millis(250));
            let _ = stream.write_all(chunk.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(Duration::from_secs(10));
        }
    });

    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5")
        .with_base_url(format!("http://{addr}"))
        .with_stream_timeouts(Duration::from_secs(5), Duration::from_millis(350));

    let started = Instant::now();
    let err = p
        .complete(&Request {
            messages: vec![Message::User("hi".into())],
            timeout: None,
            ..Default::default()
        })
        .expect_err("stalled stream past base_cap should fail");
    let elapsed = started.elapsed();
    assert!(err.is_timeout(), "expected timeout error, got {err:?}");
    assert!(
        elapsed < Duration::from_secs(2),
        "expected stream to stop near 350ms base_cap rather than blocking for 5s base_idle, took {elapsed:?}"
    );
}

#[test]
fn mid_stream_error_and_response_failed_classify_as_api_errors() {
    let cases = [
        (
            "event: error\ndata: {\"type\":\"error\",\"code\":\"rate_limit_exceeded\",\"message\":\"Too many requests\"}\n\n",
            429,
            true,
            false,
        ),
        (
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\",\"message\":\"Server overloaded\"}}\n\n",
            503,
            true,
            false,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"server_error\",\"message\":\"Internal error\"}}}\n\n",
            500,
            true,
            false,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"insufficient_quota\",\"message\":\"Quota exceeded\"}}}\n\n",
            429,
            true,
            false,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"invalid_api_key\",\"message\":\"Bad token\"}}}\n\n",
            401,
            false,
            true,
        ),
        (
            "event: error\ndata: {\"type\":\"error\",\"error\":{\"type\":\"permission_error\",\"message\":\"Forbidden\"}}\n\n",
            403,
            false,
            true,
        ),
        (
            "data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"context_length_exceeded\",\"message\":\"Too long\"}}}\n\n",
            400,
            false,
            false,
        ),
    ];

    for (sse, expected_status, expected_transient, expected_auth) in cases {
        let err = ChatGpt::parse_sse(sse).expect_err("error SSE event must fail");
        match &err {
            ProviderError::Api { status, body } => {
                assert_eq!(*status, expected_status, "wrong status for SSE: {sse}");
                assert!(!body.is_empty(), "body should carry raw SSE payload");
                assert_eq!(
                    ProviderError::is_transient_http_status(*status),
                    expected_transient,
                    "unexpected transient classification for status {status}"
                );
            }
            other => panic!("expected ProviderError::Api for SSE {sse}, got {other:?}"),
        }
        assert_eq!(
            err.is_auth_error(),
            expected_auth,
            "unexpected auth classification for {err:?}"
        );
    }
}

#[test]
fn mid_stream_error_without_recognized_status_code_or_type_fails_loudly() {
    let cases = [
        r#"data: {"type":"response.failed","response":{"error":{"message":"quota"}}}"#,
        "event: error\ndata: {\"type\":\"error\",\"error\":{\"message\":\"something broke\"}}\n\n",
        "event: error\ndata: {\"type\":\"error\",\"code\":\"mystery_failure\",\"message\":\"unknown\"}\n\n",
    ];

    for sse in cases {
        let err = ChatGpt::parse_sse(sse).expect_err("unrecognized SSE error must fail");
        match err {
            ProviderError::Parse(msg) => {
                assert!(
                    msg.contains("status") && msg.contains("code") && msg.contains("type"),
                    "error message must name missing status/code/type, got: {msg}"
                );
            }
            other => panic!(
                "expected ProviderError::Parse for SSE without recognized status/code/type ({sse}), got {other:?}"
            ),
        }
    }
}

#[test]
fn response_incomplete_records_finish_reason_and_usage() {
    let sse_with_status = [
        r#"event: response.output_item.done"#,
        r#"data: {"type":"response.output_item.done","item":{"type":"message","role":"assistant","content":[{"type":"output_text","text":"Partial output"}]}}"#,
        "",
        r#"event: response.incomplete"#,
        r#"data: {"type":"response.incomplete","response":{"status":"incomplete","incomplete_details":{"reason":"max_output_tokens"},"usage":{"input_tokens":800,"input_tokens_details":{"cached_tokens":300},"output_tokens":4096,"output_tokens_details":{"reasoning_tokens":500}}}}"#,
        "",
    ]
    .join("\n");

    let r = ChatGpt::parse_sse(&sse_with_status).unwrap();
    assert_eq!(r.text, "Partial output");
    assert_eq!(r.finish_reason.as_deref(), Some("incomplete"));
    assert_eq!(
        (
            r.usage.input,
            r.usage.cached,
            r.usage.output,
            r.usage.thinking
        ),
        (500, 300, 3596, 500)
    );

    let sse_reason_only = concat!(
        "event: response.incomplete\n",
        "data: {\"type\":\"response.incomplete\",\"response\":{\"incomplete_details\":{\"reason\":\"content_filter\"},\"usage\":{\"input_tokens\":50,\"output_tokens\":10}}}\n\n"
    );
    let r2 = ChatGpt::parse_sse(sse_reason_only).unwrap();
    assert_eq!(r2.finish_reason.as_deref(), Some("content_filter"));
    assert_eq!(r2.usage.input, 50);
    assert_eq!(r2.usage.output, 10);

    let sse_minimal =
        "event: response.incomplete\ndata: {\"type\":\"response.incomplete\",\"response\":{}}\n\n";
    let r3 = ChatGpt::parse_sse(sse_minimal).unwrap();
    assert_eq!(r3.finish_reason.as_deref(), Some("incomplete"));
}

#[test]
fn tool_result_images_wire_shape() {
    use blyte_provider::ImagePart;

    let h = home(json!({"tokens": {"access_token": jwt(NOW + 3600, "a"), "account_id": "a"}}));
    let p = ChatGpt::from_codex_home(h.path(), NOW)
        .unwrap()
        .with_model("gpt-5.5");

    let empty_body = p.body(&Request {
        messages: vec![
            Message::User("check page".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                arguments: json!({}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                content: "text only".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        ..Default::default()
    });
    assert_eq!(
        empty_body["input"][2],
        json!({
            "type": "function_call_output",
            "call_id": "c1",
            "output": "text only"
        })
    );

    let img_body = p.body(&Request {
        messages: vec![
            Message::User("check page".into()),
            Message::ToolCall {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                arguments: json!({}),
                signature: None,
            },
            Message::ToolResult {
                id: "c1".into(),
                name: "browser_screenshot".into(),
                content: "captured viewport".into(),
                is_error: false,
                images: vec![ImagePart::new("image/png", "QUJD")],
            },
        ],
        ..Default::default()
    });
    assert_eq!(
        img_body["input"][2],
        json!({
            "type": "function_call_output",
            "call_id": "c1",
            "output": [
                {"type": "input_text", "text": "captured viewport"},
                {"type": "input_image", "image_url": "data:image/png;base64,QUJD"}
            ]
        })
    );
}
