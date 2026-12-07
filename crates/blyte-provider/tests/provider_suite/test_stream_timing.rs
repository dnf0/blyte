//! Timing of a streamed Gemini call: when its first data arrived and the longest silence in it.
//! The reader sleeps before each step, so lower bounds hold; upper bounds are kept loose.

use std::collections::VecDeque;
use std::io::{self, BufReader, Read};
use std::time::{Duration, Instant};

use blyte_provider::gemini::Gemini;
use blyte_provider::{ProviderError, StreamTiming};

/// One read from the scripted stream: sleep `pause_ms`, then return `bytes` or fail with `kind`.
struct Step {
    pause_ms: u64,
    result: Result<Vec<u8>, io::ErrorKind>,
}

struct Scripted {
    steps: VecDeque<Step>,
}

impl Read for Scripted {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let Some(step) = self.steps.pop_front() else {
            return Ok(0);
        };
        std::thread::sleep(Duration::from_millis(step.pause_ms));
        match step.result {
            Ok(bytes) => {
                let n = bytes.len().min(buf.len());
                buf[..n].copy_from_slice(&bytes[..n]);
                Ok(n)
            }
            Err(kind) => Err(io::Error::new(kind, "scripted failure")),
        }
    }
}

fn data(text: &str) -> Step {
    Step {
        pause_ms: 0,
        result: Ok(format!(
            "data: {{\"candidates\":[{{\"content\":{{\"role\":\"model\",\"parts\":[{{\"text\":\"{text}\"}}]}}}}]}}\n\n"
        )
        .into_bytes()),
    }
}

fn after(pause_ms: u64, mut step: Step) -> Step {
    step.pause_ms = pause_ms;
    step
}

fn timed(
    steps: Vec<Step>,
) -> (
    Result<blyte_provider::Response, ProviderError>,
    StreamTiming,
) {
    let reader = BufReader::new(Scripted {
        steps: steps.into(),
    });
    let mut timing = StreamTiming::default();
    let result =
        Gemini::parse_stream_timed(reader, Duration::from_secs(60), Instant::now(), &mut timing);
    (result, timing)
}

#[test]
fn timing_of_a_stream_with_a_pause() {
    let before = Instant::now();
    let (result, timing) = timed(vec![after(40, data("a")), data("b"), after(120, data("c"))]);
    let elapsed_ms = u64::try_from(before.elapsed().as_millis()).unwrap_or(u64::MAX);
    result.unwrap();
    assert_eq!(timing.data_events, 3);
    let first = timing.first_data_ms.expect("first data was seen");
    assert!(
        (40..=elapsed_ms).contains(&first),
        "first_data_ms {first} (elapsed {elapsed_ms})"
    );
    assert!(
        (120..=elapsed_ms).contains(&timing.max_gap_ms),
        "max_gap_ms {} (elapsed {elapsed_ms})",
        timing.max_gap_ms
    );
}

#[test]
fn timing_of_an_empty_stream() {
    let (_result, timing) = timed(vec![Step {
        pause_ms: 50,
        result: Ok(Vec::new()),
    }]);
    assert_eq!(timing.first_data_ms, None);
    assert_eq!(timing.data_events, 0);
    assert!(timing.max_gap_ms >= 50, "max_gap_ms {}", timing.max_gap_ms);
}

#[test]
fn timing_is_filled_when_the_read_fails() {
    let (result, timing) = timed(vec![
        data("a"),
        Step {
            pause_ms: 60,
            result: Err(io::ErrorKind::TimedOut),
        },
    ]);
    assert!(result.is_err());
    assert!(timing.first_data_ms.is_some());
    assert_eq!(timing.data_events, 1);
    assert!(timing.max_gap_ms >= 60, "max_gap_ms {}", timing.max_gap_ms);
}

#[test]
fn comment_and_event_lines_are_not_data() {
    let bytes = concat!(
        ": ping\n",
        "event: x\n",
        "\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"a\"}]}}]}\n\n",
    );
    let (result, timing) = timed(vec![Step {
        pause_ms: 0,
        result: Ok(bytes.as_bytes().to_vec()),
    }]);
    result.unwrap();
    assert_eq!(timing.data_events, 1);
}

#[test]
fn parse_stream_matches_parse_stream_timed() {
    let sse = concat!(
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Hel\"}]}}]}\n\n",
        "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"lo\"}]},\"finishReason\":\"STOP\"}]}\n\n",
    );
    let plain = Gemini::parse_stream(
        std::io::Cursor::new(sse.as_bytes()),
        Duration::from_secs(60),
        Instant::now(),
    )
    .unwrap();
    let mut timing = StreamTiming::default();
    let timed = Gemini::parse_stream_timed(
        std::io::Cursor::new(sse.as_bytes()),
        Duration::from_secs(60),
        Instant::now(),
        &mut timing,
    )
    .unwrap();
    assert_eq!(plain, timed);
    assert_eq!(timing.data_events, 2);
}

#[test]
fn first_output_ms_skips_thought_parts() {
    let thought = Step {
        pause_ms: 30,
        result: Ok(
            "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"hmm\",\"thought\":true}]}}]}\n\n"
                .as_bytes()
                .to_vec(),
        ),
    };
    let answer = after(40, data("hello"));
    let (result, timing) = timed(vec![thought, answer]);
    result.unwrap();
    let first_data = timing.first_data_ms.expect("first data seen");
    let first_output = timing.first_output_ms.expect("first output seen");
    assert!(first_data >= 30, "first_data_ms {first_data}");
    assert!(
        first_output >= first_data + 35,
        "first_output_ms {first_output} should follow thought chunk at {first_data}"
    );
}

fn read_http_request(stream: &mut std::net::TcpStream) {
    let mut buf = [0u8; 1024];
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
                for line in head.lines() {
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
}

fn spawn_chunked_server(
    content_type: &'static str,
    chunks: Vec<(u64, String)>,
) -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        read_http_request(&mut stream);
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: {content_type}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        );
        stream.write_all(headers.as_bytes()).expect("write headers");
        stream.flush().expect("flush headers");
        for (pause_ms, payload) in chunks {
            if pause_ms > 0 {
                std::thread::sleep(Duration::from_millis(pause_ms));
            }
            let frame = format!("{:x}\r\n{}\r\n", payload.len(), payload);
            stream.write_all(frame.as_bytes()).expect("write chunk");
            stream.flush().expect("flush chunk");
        }
        stream.write_all(b"0\r\n\r\n").expect("write eof");
        stream.flush().expect("flush eof");
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut drain = [0u8; 64];
        let _ = stream.read(&mut drain);
    });
    (format!("http://{addr}"), handle)
}

fn spawn_error_server(status: u16, body: &'static str) -> (String, std::thread::JoinHandle<()>) {
    use std::io::Write;
    use std::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
    let addr = listener.local_addr().expect("local addr");
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("accept");
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        read_http_request(&mut stream);
        let resp = format!(
            "HTTP/1.1 {status} Error\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(resp.as_bytes()).expect("write error");
        stream.flush().expect("flush error");
        let _ = stream.shutdown(std::net::Shutdown::Write);
        let mut drain = [0u8; 64];
        let _ = stream.read(&mut drain);
    });
    (format!("http://{addr}"), handle)
}

fn sample_req() -> blyte_provider::Request {
    blyte_provider::Request {
        system: "be concise".into(),
        messages: vec![blyte_provider::Message::User("hi".into())],
        tools: Vec::new(),
        max_output_tokens: Some(64),
        timeout: None,
    }
}

#[test]
fn anthropic_streaming_populates_last_stream_timing() {
    use blyte_provider::anthropic::Anthropic;
    use blyte_provider::Provider;

    let chunks = vec![
        (
            25,
            concat!(
                "event: message_start\n",
                "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"type\":\"message\",\"role\":\"assistant\",\"content\":[],\"usage\":{\"input_tokens\":10,\"cache_creation_input_tokens\":25,\"output_tokens\":0}}}\n\n",
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"hmm\"}}\n\n"
            )
            .to_string(),
        ),
        (
            45,
            concat!(
                "event: content_block_delta\n",
                "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
                "event: message_delta\n",
                "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":5}}\n\n",
                "event: message_stop\n",
                "data: {\"type\":\"message_stop\"}\n\n"
            )
            .to_string(),
        ),
    ];

    let (base_url, handle) = spawn_chunked_server("text/event-stream", chunks);
    let provider = Anthropic::new("test-key").with_api_root(base_url);
    assert_eq!(provider.last_stream_timing(), None);

    let mut streamed = String::new();
    let resp = provider
        .complete_streaming(&sample_req(), &mut |t| streamed.push_str(t))
        .expect("anthropic stream succeeds");
    handle.join().expect("server thread");

    assert_eq!(streamed, "hello");
    assert_eq!(resp.usage.input, 10);
    assert_eq!(resp.usage.cache_write, 25);

    let timing = provider
        .last_stream_timing()
        .expect("anthropic timing populated");
    let first_data = timing.first_data_ms.expect("first_data_ms");
    let first_output = timing.first_output_ms.expect("first_output_ms");
    assert_eq!(timing.data_events, 5);
    assert!(first_data >= 20, "first_data_ms={first_data}");
    assert!(
        first_output >= first_data + 35,
        "first_output_ms={first_output} should follow thinking chunk at {first_data}"
    );
    assert!(timing.max_gap_ms >= 35, "max_gap_ms={}", timing.max_gap_ms);

    let cloned = provider.clone_handle().expect("clone_handle");
    assert_eq!(cloned.last_stream_timing(), None);

    let (err_url, err_handle) =
        spawn_error_server(500, "{\"type\":\"error\",\"error\":{\"message\":\"boom\"}}");
    let err_provider = Anthropic::new("test-key").with_api_root(err_url);
    assert!(err_provider
        .complete_streaming(&sample_req(), &mut |_| {})
        .is_err());
    err_handle.join().expect("err server thread");
    let err_timing = err_provider
        .last_stream_timing()
        .expect("timing populated on HTTP error");
    assert_eq!(err_timing.first_data_ms, None);
    assert_eq!(err_timing.first_output_ms, None);
    assert_eq!(err_timing.data_events, 0);
}

#[test]
fn openai_streaming_populates_last_stream_timing() {
    use blyte_provider::openai::OpenAi;
    use blyte_provider::Provider;

    let chunks = vec![
        (
            25,
            "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":null},\"finish_reason\":null}]}\n\n"
                .to_string(),
        ),
        (
            45,
            concat!(
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"world\"},\"finish_reason\":null}]}\n\n",
                "data: {\"id\":\"chatcmpl-1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
                "data: [DONE]\n\n"
            )
            .to_string(),
        ),
    ];

    let (base_url, handle) = spawn_chunked_server("text/event-stream", chunks);
    let provider = OpenAi::new("test-key").with_base_url(base_url);
    assert_eq!(provider.last_stream_timing(), None);

    let mut streamed = String::new();
    let resp = provider
        .complete_streaming(&sample_req(), &mut |t| streamed.push_str(t))
        .expect("openai stream succeeds");
    handle.join().expect("server thread");

    assert_eq!(streamed, "world");
    assert_eq!(resp.text, "world");

    let timing = provider
        .last_stream_timing()
        .expect("openai timing populated");
    let first_data = timing.first_data_ms.expect("first_data_ms");
    let first_output = timing.first_output_ms.expect("first_output_ms");
    assert_eq!(timing.data_events, 4);
    assert!(first_data >= 20, "first_data_ms={first_data}");
    assert!(
        first_output >= first_data + 35,
        "first_output_ms={first_output} should follow role-only chunk at {first_data}"
    );
    assert!(timing.max_gap_ms >= 35, "max_gap_ms={}", timing.max_gap_ms);
}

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

#[test]
fn chatgpt_streaming_populates_last_stream_timing() {
    use blyte_provider::chatgpt::ChatGpt;
    use blyte_provider::Provider;

    let now: u64 = 1_800_000_000;
    let dir = tempfile::tempdir().expect("tempdir");
    let payload = serde_json::json!({
        "exp": now + 3600,
        "https://api.openai.com/auth": {"chatgpt_account_id": "acct_timing"}
    });
    let jwt = format!(
        "{}.{}.sig",
        b64url(r#"{"alg":"none"}"#),
        b64url(&payload.to_string())
    );
    std::fs::write(
        dir.path().join("auth.json"),
        serde_json::json!({"tokens": {"access_token": jwt, "account_id": null}}).to_string(),
    )
    .expect("write auth.json");

    let chunks = vec![
        (
            25,
            concat!(
                "event: response.reasoning_summary_text.delta\n",
                "data: {\"type\":\"response.reasoning_summary_text.delta\",\"delta\":\"thinking...\"}\n\n"
            )
            .to_string(),
        ),
        (
            45,
            concat!(
                "event: response.output_text.delta\n",
                "data: {\"type\":\"response.output_text.delta\",\"delta\":\"done\"}\n\n",
                "event: response.output_item.done\n",
                "data: {\"type\":\"response.output_item.done\",\"item\":{\"type\":\"message\",\"content\":[{\"type\":\"output_text\",\"text\":\"done\"}]}}\n\n",
                "event: response.completed\n",
                "data: {\"type\":\"response.completed\",\"response\":{\"status\":\"completed\",\"usage\":{\"input_tokens\":20,\"output_tokens\":4}}}\n\n"
            )
            .to_string(),
        ),
    ];

    let (base_url, handle) = spawn_chunked_server("text/event-stream", chunks);
    let provider = ChatGpt::from_codex_home(dir.path(), now)
        .expect("chatgpt from codex home")
        .with_base_url(base_url);
    assert_eq!(provider.last_stream_timing(), None);

    let mut streamed = String::new();
    let resp = provider
        .complete_streaming(&sample_req(), &mut |t| streamed.push_str(t))
        .expect("chatgpt stream succeeds");
    handle.join().expect("server thread");

    assert_eq!(streamed, "done");
    assert_eq!(resp.text, "done");

    let timing = provider
        .last_stream_timing()
        .expect("chatgpt timing populated");
    let first_data = timing.first_data_ms.expect("first_data_ms");
    let first_output = timing.first_output_ms.expect("first_output_ms");
    assert_eq!(timing.data_events, 4);
    assert!(first_data >= 20, "first_data_ms={first_data}");
    assert!(
        first_output >= first_data + 35,
        "first_output_ms={first_output} should follow reasoning chunk at {first_data}"
    );
    assert!(timing.max_gap_ms >= 35, "max_gap_ms={}", timing.max_gap_ms);
}

#[test]
fn ollama_streaming_populates_last_stream_timing() {
    use blyte_provider::ollama::Ollama;
    use blyte_provider::Provider;

    let chunks = vec![
        (
            25,
            "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\",\"thinking\":\"hmm\"},\"done\":false}\n"
                .to_string(),
        ),
        (
            45,
            concat!(
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"answer\"},\"done\":false}\n",
                "{\"model\":\"qwen3:14b\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":12,\"eval_count\":3}\n"
            )
            .to_string(),
        ),
    ];

    let (base_url, handle) = spawn_chunked_server("application/x-ndjson", chunks);
    let provider = Ollama::from_env_or_default()
        .with_model("qwen3:14b")
        .with_api_root(base_url);
    assert_eq!(provider.last_stream_timing(), None);

    let mut streamed = String::new();
    let resp = provider
        .complete_streaming(&sample_req(), &mut |t| streamed.push_str(t))
        .expect("ollama stream succeeds");
    handle.join().expect("server thread");

    assert_eq!(streamed, "answer");
    assert_eq!(resp.text, "answer");

    let timing = provider
        .last_stream_timing()
        .expect("ollama timing populated");
    let first_data = timing.first_data_ms.expect("first_data_ms");
    let first_output = timing.first_output_ms.expect("first_output_ms");
    assert_eq!(timing.data_events, 3);
    assert!(first_data >= 20, "first_data_ms={first_data}");
    assert!(
        first_output >= first_data + 35,
        "first_output_ms={first_output} should follow thinking chunk at {first_data}"
    );
    assert!(timing.max_gap_ms >= 35, "max_gap_ms={}", timing.max_gap_ms);
}
