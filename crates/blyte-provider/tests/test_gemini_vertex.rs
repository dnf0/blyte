//! Tests for Gemini Vertex AI provider mode, authentication, URL generation,
//! effort suffixes, token caching, and pricing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_provider::gemini::{vertex_url, Gemini};
use blyte_provider::registry::{detect_provider_kind, ProviderKind};
use blyte_provider::{
    pricing, pricing_on, resolve_provider, Message, Provider, ProviderError, Request, ToolSpec,
    Usage, UserPart,
};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn clear_vertex_env() {
    std::env::remove_var("GOOGLE_CLOUD_PROJECT");
    std::env::remove_var("CLOUDSDK_CORE_PROJECT");
    std::env::remove_var("GOOGLE_CLOUD_LOCATION");
    std::env::remove_var("GEMINI_API_KEY");
    std::env::remove_var("GOOGLE_API_KEY");
    std::env::remove_var("BLYTE_MODEL");
}

#[test]
fn test_detect_provider_kind_vertex() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_vertex_env();

    assert_eq!(
        detect_provider_kind(Some("vertex/gemini-4-argon")),
        ProviderKind::Gemini
    );
    assert_eq!(
        detect_provider_kind(Some("vertex/gemini-4-argon-high")),
        ProviderKind::Gemini
    );
    assert_eq!(detect_provider_kind(Some("vertex")), ProviderKind::Gemini);
}

#[test]
fn test_resolve_provider_vertex_missing_key() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_vertex_env();

    match resolve_provider(Some("vertex/gemini-4-argon")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GOOGLE_CLOUD_PROJECT"),
        Ok(_) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got Ok"),
        Err(e) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got: {e}"),
    }

    match resolve_provider(Some("vertex")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GOOGLE_CLOUD_PROJECT"),
        Ok(_) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got Ok"),
        Err(e) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got: {e}"),
    }
}

#[test]
fn test_resolve_provider_cloudsdk_core_project_fallback() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_vertex_env();
    std::env::set_var("CLOUDSDK_CORE_PROJECT", "fallback-proj");

    let p = resolve_provider(Some("vertex/gemini-4-argon")).unwrap();
    assert_eq!(p.model_id(), "vertex/gemini-4-argon");

    clear_vertex_env();
}

#[test]
fn test_vertex_url_pure_function() {
    assert_eq!(
        vertex_url("p", "global", "gemini-4-argon"),
        "https://aiplatform.googleapis.com/v1/projects/p/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
    );
    assert_eq!(
        vertex_url("p", "us-central1", "gemini-4-argon"),
        "https://us-central1-aiplatform.googleapis.com/v1/projects/p/locations/us-central1/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
    );
}

#[test]
fn test_vertex_effort_suffix() {
    let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon-high");

    // puts gemini-4-argon in the URL
    assert_eq!(
        g.endpoint_url(),
        "https://aiplatform.googleapis.com/v1/projects/p/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
    );

    // sets the thinking level as today
    assert_eq!(g.thinking_level(), Some("high"));
    assert_eq!(g.effort(), Some("high".to_string()));

    let req = Request {
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    };
    let b = g.body(&req);
    assert_eq!(
        b["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
}

#[test]
fn test_vertex_model_id() {
    let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon");
    assert_eq!(g.model_id(), "vertex/gemini-4-argon");

    let g_high = Gemini::new_vertex("p", "global").with_model("gemini-4-argon-high");
    assert_eq!(g_high.model_id(), "vertex/gemini-4-argon");
}

#[test]
fn test_vertex_pricing() {
    let intro = pricing_on("vertex/gemini-4-argon", (2026, 11, 30)).expect("known price");
    assert_eq!(intro.input, 2.00);
    assert_eq!(intro.cached, 0.10);
    assert_eq!(intro.output, 10.00);

    let post_intro = pricing_on("vertex/gemini-4-argon", (2026, 12, 1)).expect("known price");
    assert_eq!(post_intro.input, 4.00);
    assert_eq!(post_intro.cached, 0.20);
    assert_eq!(post_intro.output, 20.00);

    let usage = Usage {
        input: 1_000_000,
        cached: 1_000_000,
        cache_write: 0,
        output: 1_000_000,
        thinking: 500_000,
    };
    assert!((intro.cost(&usage) - 17.10).abs() < 1e-6);
    assert!((post_intro.cost(&usage) - 34.20).abs() < 1e-6);

    let live = pricing("vertex/gemini-4-argon").expect("known price");
    assert_eq!(live, pricing("gemini-4-argon").expect("known price"));
    assert!(live == intro || live == post_intro);
}

#[test]
fn test_vertex_token_cache() {
    let call_count = Arc::new(AtomicUsize::new(0));
    let count_clone = call_count.clone();

    let fake_token_source = move || {
        let n = count_clone.fetch_add(1, Ordering::SeqCst);
        Ok(format!("mock-token-{n}"))
    };

    let start = Instant::now();
    let current_time = Arc::new(Mutex::new(start));
    let time_clone = current_time.clone();
    let clock = move || *time_clone.lock().unwrap();

    let g = Gemini::new_vertex("p", "global")
        .with_model("gemini-4-argon")
        .with_token_source(fake_token_source)
        .with_clock(clock);

    // Initial request: fetches once
    let t1 = g.get_token().unwrap();
    assert_eq!(t1, "mock-token-0");
    assert_eq!(call_count.load(Ordering::SeqCst), 1);

    // Second request within 45 minutes (e.g. 10 minutes later): reuses cached token
    *current_time.lock().unwrap() = start + Duration::from_secs(10 * 60);
    let t2 = g.get_token().unwrap();
    assert_eq!(t2, "mock-token-0");
    assert_eq!(call_count.load(Ordering::SeqCst), 1);

    *current_time.lock().unwrap() = start + Duration::from_secs(34 * 60);
    let t3 = g.get_token().unwrap();
    assert_eq!(t3, "mock-token-0");
    assert_eq!(call_count.load(Ordering::SeqCst), 1);

    // Request after 45 minutes (46 minutes later): cache has expired, fetches again
    *current_time.lock().unwrap() = start + Duration::from_secs(46 * 60);
    let t4 = g.get_token().unwrap();
    assert_eq!(t4, "mock-token-1");
    assert_eq!(call_count.load(Ordering::SeqCst), 2);

    // Subsequent request within new 45 minute window: reuses new token
    *current_time.lock().unwrap() = start + Duration::from_secs(50 * 60);
    let t5 = g.get_token().unwrap();
    assert_eq!(t5, "mock-token-1");
    assert_eq!(call_count.load(Ordering::SeqCst), 2);
}

#[test]
fn test_vertex_token_cache_invalidate_on_401() {
    let call_count = Arc::new(AtomicUsize::new(0));
    let count_clone = call_count.clone();

    let g = Gemini::new_vertex("p", "global").with_token_source(move || {
        let n = count_clone.fetch_add(1, Ordering::SeqCst);
        Ok(format!("token-{n}"))
    });

    let t1 = g.get_token().unwrap();
    assert_eq!(t1, "token-0");
    assert_eq!(call_count.load(Ordering::SeqCst), 1);

    // Simulate 401: invalidation causes next fetch to get a new token
    g.invalidate_token();

    let t2 = g.get_token().unwrap();
    assert_eq!(t2, "token-1");
    assert_eq!(call_count.load(Ordering::SeqCst), 2);
}

#[test]
fn test_vertex_token_failure_error_message() {
    let g = Gemini::new_vertex("p", "global").with_token_source(|| {
        Err(ProviderError::Auth(
            "failed to obtain access token; run `gcloud auth application-default login`"
                .to_string(),
        ))
    });

    let err = g.get_token().unwrap_err();
    let msg = err.to_string();
    assert!(
        msg.contains("gcloud auth application-default login"),
        "error message should instruct running login: {msg}"
    );
}

#[test]
fn test_vertex_from_env_custom_location() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_vertex_env();
    std::env::set_var("GOOGLE_CLOUD_PROJECT", "custom-proj");
    std::env::set_var("GOOGLE_CLOUD_LOCATION", "europe-west4");

    let g = Gemini::vertex_from_env().unwrap();
    assert_eq!(g.location(), Some("europe-west4"));
    assert_eq!(g.project(), Some("custom-proj"));
    assert_eq!(
        g.endpoint_url(),
        "https://europe-west4-aiplatform.googleapis.com/v1/projects/custom-proj/locations/europe-west4/publishers/google/models/gemini-3.8-flash:streamGenerateContent?alt=sse"
    );

    clear_vertex_env();
}

#[test]
fn vertex_user_parts_wire_shape() {
    let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon");
    let req = Request {
        messages: vec![Message::UserParts(vec![
            UserPart::Text("look".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: Arc::from("QUJD"),
            },
        ])],
        ..Default::default()
    };
    let b = g.body(&req);
    assert_eq!(
        b["contents"][0],
        serde_json::json!({
            "role": "user",
            "parts": [
                {"text": "look"},
                {"inlineData": {"mimeType": "image/png", "data": "QUJD"}}
            ]
        })
    );
}

#[test]
fn vertex_401_retry_replays_identical_serialized_body() {
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let captured_bodies: Arc<Mutex<Vec<Vec<u8>>>> = Arc::new(Mutex::new(Vec::new()));
    let captured_auth: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let bodies_bg = Arc::clone(&captured_bodies);
    let auth_bg = Arc::clone(&captured_auth);

    std::thread::spawn(move || {
        for attempt in 0..2 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut head = Vec::new();
            let mut b = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut b).unwrap_or(0) == 0 {
                    break;
                }
                head.push(b[0]);
            }
            let head_str = String::from_utf8_lossy(&head).to_string();
            let content_len = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("content-length")
                        .then(|| v.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            let auth_hdr = head_str
                .lines()
                .find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    k.eq_ignore_ascii_case("authorization")
                        .then(|| v.trim().to_string())
                })
                .unwrap_or_default();
            let mut body = vec![0u8; content_len];
            if content_len > 0 {
                stream.read_exact(&mut body).unwrap();
            }
            bodies_bg.lock().unwrap().push(body);
            auth_bg.lock().unwrap().push(auth_hdr);

            if attempt == 0 {
                let err_body = r#"{"error":{"message":"expired"}}"#;
                let resp = format!(
                    "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    err_body.len(),
                    err_body
                );
                let _ = stream.write_all(resp.as_bytes());
            } else {
                let sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"retried-ok\"}]},\"finishReason\":\"STOP\"}]}\n\n";
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    sse.len(),
                    sse
                );
                let _ = stream.write_all(resp.as_bytes());
            }
        }
    });

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_bg = Arc::clone(&calls);
    let g = Gemini::new_vertex("retry-proj", "global")
        .with_token_source(move || {
            let n = calls_bg.fetch_add(1, Ordering::SeqCst);
            Ok(format!("tok-{n}"))
        })
        .with_api_root(format!("http://{addr}"));

    let req = Request {
        system: "sys".into(),
        messages: vec![Message::User("hello vertex".into())],
        ..Default::default()
    };
    let resp = g.complete(&req).unwrap();
    assert_eq!(resp.text, "retried-ok");
    assert_eq!(calls.load(Ordering::SeqCst), 2);

    let bodies = captured_bodies.lock().unwrap();
    assert_eq!(bodies.len(), 2);
    assert_eq!(bodies[0], bodies[1]);
    let auths = captured_auth.lock().unwrap();
    assert_eq!(*auths, vec!["Bearer tok-0", "Bearer tok-1"]);
}

#[test]
fn test_include_thoughts_defaults_to_omitted_and_opt_in_works() {
    let g = Gemini::new_vertex("proj", "global").with_model("gemini-3.8-flash-high");
    let req = Request {
        messages: vec![Message::User("hi".into())],
        ..Default::default()
    };
    let body_default = g.body(&req);
    assert_eq!(
        body_default["generationConfig"]["thinkingConfig"]["thinkingLevel"],
        "high"
    );
    assert!(body_default["generationConfig"]["thinkingConfig"]
        .get("includeThoughts")
        .is_none());

    let body_opt_in = g.with_thought_summaries(true).body(&req);
    assert_eq!(
        body_opt_in["generationConfig"]["thinkingConfig"]["includeThoughts"],
        true
    );
}

#[test]
fn test_vertex_proactive_background_token_refresh_deduplicated_and_nonblocking() {
    use std::sync::atomic::AtomicU64;
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_bg = Arc::clone(&calls);

    let (started_tx, started_rx) = mpsc::channel::<()>();
    let started_tx = Arc::new(Mutex::new(Some(started_tx)));
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let base = Instant::now();
    let offset_secs = Arc::new(AtomicU64::new(0));
    let offset_bg = Arc::clone(&offset_secs);

    let g = Gemini::new_vertex("proj", "global")
        .with_token_source(move || {
            let n = calls_bg.fetch_add(1, Ordering::SeqCst);
            if n == 1 {
                if let Some(tx) = started_tx.lock().unwrap().take() {
                    let _ = tx.send(());
                }
                let _ = release_rx
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
            }
            Ok(format!("tok-{n}"))
        })
        .with_clock(move || base + Duration::from_secs(offset_bg.load(Ordering::SeqCst)));

    assert_eq!(g.get_token().unwrap(), "tok-0");
    assert_eq!(calls.load(Ordering::SeqCst), 1);

    offset_secs.store(36 * 60, Ordering::SeqCst);

    let t0 = Instant::now();
    assert_eq!(g.get_token().unwrap(), "tok-0");
    assert_eq!(g.get_token().unwrap(), "tok-0");
    assert_eq!(g.get_token().unwrap(), "tok-0");
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "soft-refresh window must return cached token immediately without blocking"
    );

    started_rx
        .recv_timeout(Duration::from_secs(2))
        .expect("background refresh thread should start");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        2,
        "concurrent calls during soft-refresh window must spawn only one refresh"
    );

    let _ = release_tx.send(());

    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        if g.get_token().unwrap() == "tok-1" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for background refresh to populate tok-1"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[derive(Debug, Clone)]
struct RecordedHttpRequest {
    method: String,
    path: String,
    auth: Option<String>,
    api_key: Option<String>,
    body: serde_json::Value,
}

struct MockHttpResponse {
    status_line: &'static str,
    content_type: &'static str,
    body: String,
}

impl MockHttpResponse {
    fn json(status_line: &'static str, value: &serde_json::Value) -> Self {
        Self {
            status_line,
            content_type: "application/json",
            body: value.to_string(),
        }
    }

    fn sse(text: &str, prompt_tokens: u64, cached_tokens: u64) -> Self {
        let chunk = serde_json::json!({
            "candidates": [{
                "content": {"parts": [{"text": text}]},
                "finishReason": "STOP"
            }],
            "usageMetadata": {
                "promptTokenCount": prompt_tokens,
                "cachedContentTokenCount": cached_tokens,
                "candidatesTokenCount": 12
            }
        });
        Self {
            status_line: "200 OK",
            content_type: "text/event-stream",
            body: format!("data: {chunk}\n\n"),
        }
    }
}

struct MockVertexServer {
    addr: std::net::SocketAddr,
    recorded: Arc<Mutex<Vec<RecordedHttpRequest>>>,
    stop: Arc<std::sync::atomic::AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl MockVertexServer {
    fn start<F>(handler: F) -> Self
    where
        F: Fn(usize, &RecordedHttpRequest) -> MockHttpResponse + Send + 'static,
    {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::atomic::AtomicBool;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock server");
        let addr = listener.local_addr().expect("mock server addr");
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let recorded_bg = Arc::clone(&recorded);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = std::thread::spawn(move || {
            let mut idx = 0usize;
            for stream in listener.incoming() {
                if stop_bg.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    continue;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let mut header_end = None;
                let mut content_len: usize = 0;

                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 {
                        break;
                    }
                    raw.extend_from_slice(&buf[..n]);
                    if header_end.is_none() {
                        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                            header_end = Some(pos + 4);
                            let head = String::from_utf8_lossy(&raw[..pos]);
                            for line in head.lines() {
                                if let Some((k, v)) = line.split_once(':') {
                                    if k.eq_ignore_ascii_case("content-length") {
                                        content_len = v.trim().parse().unwrap_or(0);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(end) = header_end {
                        if raw.len() >= end + content_len {
                            break;
                        }
                    }
                }

                let Some(end) = header_end else {
                    continue;
                };
                let head_str = String::from_utf8_lossy(&raw[..end - 4]);
                let mut lines = head_str.lines();
                let req_line = lines.next().unwrap_or_default();
                let mut parts = req_line.split_whitespace();
                let method = parts.next().unwrap_or_default().to_string();
                let path = parts.next().unwrap_or_default().to_string();
                let mut auth = None;
                let mut api_key = None;
                for line in lines {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("authorization") {
                            auth = Some(v.trim().to_string());
                        } else if k.eq_ignore_ascii_case("x-goog-api-key") {
                            api_key = Some(v.trim().to_string());
                        }
                    }
                }
                let body_slice = &raw[end..(end + content_len).min(raw.len())];
                let body: serde_json::Value =
                    serde_json::from_slice(body_slice).unwrap_or(serde_json::Value::Null);

                let req = RecordedHttpRequest {
                    method,
                    path,
                    auth,
                    api_key,
                    body,
                };
                let resp = handler(idx, &req);
                idx += 1;
                recorded_bg.lock().expect("mock recorded lock").push(req);

                let wire = format!(
                    "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    resp.status_line,
                    resp.content_type,
                    resp.body.len(),
                    resp.body
                );
                let _ = stream.write_all(wire.as_bytes());
                let _ = stream.flush();
            }
        });

        Self {
            addr,
            recorded,
            stop,
            handle: Some(handle),
        }
    }

    fn publisher_api_root(&self, project: &str, location: &str) -> String {
        format!(
            "http://{}/v1/projects/{project}/locations/{location}/publishers/google/models",
            self.addr
        )
    }

    fn requests(&self) -> Vec<RecordedHttpRequest> {
        self.recorded.lock().expect("mock recorded lock").clone()
    }
}

impl Drop for MockVertexServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

struct EnvVarGuard {
    key: &'static str,
    prev: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::set_var(key, val);
        Self { key, prev }
    }

    fn remove(key: &'static str) -> Self {
        let prev = std::env::var(key).ok();
        std::env::remove_var(key);
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

fn sample_tool(name: &str) -> ToolSpec {
    ToolSpec {
        name: name.into(),
        description: format!("Run {name}"),
        parameters: serde_json::json!({
            "type": "object",
            "properties": {
                "path": {"type": "string"}
            },
            "required": ["path"]
        }),
    }
}

#[test]
fn vertex_explicit_cache_hit_reuses_resource_across_turns() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");
    let _unset_ttl = EnvVarGuard::remove("BLYTE_VERTEX_CACHE_TTL_SECS");

    let created = Arc::new(AtomicUsize::new(0));
    let created_bg = Arc::clone(&created);
    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            let n = created_bg.fetch_add(1, Ordering::SeqCst) + 1;
            MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": format!("projects/cache-proj/locations/us-central1/cachedContents/c-{n}"),
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            )
        } else {
            let text = req.body["contents"][0]["parts"][0]["text"]
                .as_str()
                .unwrap_or("ok");
            MockHttpResponse::sse(&format!("reply:{text}"), 2500, 2400)
        }
    });

    let g = Gemini::new_vertex("cache-proj", "us-central1")
        .with_model("gemini-4-argon-high")
        .with_token_source(|| Ok("tok-cache".to_string()))
        .with_api_root(server.publisher_api_root("cache-proj", "us-central1"))
        .with_vertex_cache_min_bytes(64);

    let turn1 = Request {
        system: "You are a helpful coding assistant with detailed repository rules.".into(),
        messages: vec![Message::User("turn-1".into())],
        tools: vec![sample_tool("read_file")],
        ..Default::default()
    };
    let resp1 = g.complete(&turn1).expect("turn 1 succeeds");
    assert_eq!(resp1.text, "reply:turn-1");
    assert_eq!(resp1.usage.cached, 2400);
    assert_eq!(resp1.usage.input, 100);

    let turn2 = Request {
        system: turn1.system.clone(),
        messages: vec![Message::User("turn-2".into())],
        tools: turn1.tools.clone(),
        ..Default::default()
    };
    let resp2 = g.complete(&turn2).expect("turn 2 succeeds");
    assert_eq!(resp2.text, "reply:turn-2");
    assert_eq!(resp2.usage.cached, 2400);

    let reqs = server.requests();
    assert_eq!(
        reqs.len(),
        3,
        "1 cachedContents POST + 2 streamGenerateContent POSTs"
    );
    assert_eq!(reqs[0].method, "POST");
    assert_eq!(
        reqs[0].path,
        "/v1/projects/cache-proj/locations/us-central1/cachedContents"
    );
    assert_eq!(reqs[0].auth.as_deref(), Some("Bearer tok-cache"));
    assert_eq!(
        reqs[0].body["model"],
        "projects/cache-proj/locations/us-central1/publishers/google/models/gemini-4-argon"
    );
    assert_eq!(reqs[0].body["ttl"], "1800s");
    assert!(reqs[0].body.get("systemInstruction").is_some());
    assert!(reqs[0].body.get("tools").is_some());

    for stream_req in [&reqs[1], &reqs[2]] {
        assert!(stream_req.path.contains(":streamGenerateContent"));
        assert_eq!(
            stream_req.body["cachedContent"],
            "projects/cache-proj/locations/us-central1/cachedContents/c-1"
        );
        assert!(stream_req.body.get("systemInstruction").is_none());
        assert!(stream_req.body.get("tools").is_none());
        assert!(stream_req.body.get("toolConfig").is_none());
    }
}

#[test]
fn vertex_explicit_cache_invalidates_on_system_or_tools_change() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let created = Arc::new(AtomicUsize::new(0));
    let created_bg = Arc::clone(&created);
    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            let n = created_bg.fetch_add(1, Ordering::SeqCst) + 1;
            MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": format!("projects/inv-proj/locations/global/cachedContents/k-{n}"),
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            )
        } else {
            MockHttpResponse::sse("ok", 1000, 900)
        }
    });

    let g = Gemini::new_vertex("inv-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-inv".to_string()))
        .with_api_root(server.publisher_api_root("inv-proj", "global"))
        .with_vertex_cache_min_bytes(64);

    let r1 = Request {
        system: "System prompt version one with enough characters for cache creation.".into(),
        messages: vec![Message::User("u1".into())],
        tools: vec![sample_tool("read_file")],
        ..Default::default()
    };
    g.complete(&r1).expect("r1 succeeds");

    let r2 = Request {
        system: "System prompt version TWO with enough characters for cache creation.".into(),
        messages: vec![Message::User("u2".into())],
        tools: r1.tools.clone(),
        ..Default::default()
    };
    g.complete(&r2).expect("r2 succeeds");

    let r3 = Request {
        system: r2.system.clone(),
        messages: vec![Message::User("u3".into())],
        tools: vec![sample_tool("read_file"), sample_tool("write_file")],
        ..Default::default()
    };
    g.complete(&r3).expect("r3 succeeds");

    let reqs = server.requests();
    let create_reqs: Vec<_> = reqs
        .iter()
        .filter(|r| r.path.ends_with("/cachedContents"))
        .collect();
    let stream_reqs: Vec<_> = reqs
        .iter()
        .filter(|r| r.path.contains(":streamGenerateContent"))
        .collect();
    assert_eq!(create_reqs.len(), 3);
    assert_eq!(stream_reqs.len(), 3);
    assert_eq!(
        stream_reqs[0].body["cachedContent"],
        "projects/inv-proj/locations/global/cachedContents/k-1"
    );
    assert_eq!(
        stream_reqs[1].body["cachedContent"],
        "projects/inv-proj/locations/global/cachedContents/k-2"
    );
    assert_eq!(
        stream_reqs[2].body["cachedContent"],
        "projects/inv-proj/locations/global/cachedContents/k-3"
    );
}

#[test]
fn vertex_explicit_cache_recovers_from_404_evicts_and_recreates() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let created = Arc::new(AtomicUsize::new(0));
    let created_bg = Arc::clone(&created);
    let stream_calls = Arc::new(AtomicUsize::new(0));
    let stream_calls_bg = Arc::clone(&stream_calls);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            let n = created_bg.fetch_add(1, Ordering::SeqCst) + 1;
            MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": format!("projects/evict-proj/locations/global/cachedContents/e-{n}"),
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            )
        } else {
            let s = stream_calls_bg.fetch_add(1, Ordering::SeqCst);
            if s == 1 {
                MockHttpResponse::json(
                    "404 Not Found",
                    &serde_json::json!({
                        "error": {"code": 404, "message": "CachedContent not found or expired"}
                    }),
                )
            } else {
                MockHttpResponse::sse(&format!("ok-{s}"), 1000, 0)
            }
        }
    });

    let g = Gemini::new_vertex("evict-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-evict".to_string()))
        .with_api_root(server.publisher_api_root("evict-proj", "global"))
        .with_vertex_cache_min_bytes(64);

    let req = Request {
        system: "Long system prompt for expired cache eviction recovery verification.".into(),
        messages: vec![Message::User("hello".into())],
        tools: vec![sample_tool("bash")],
        ..Default::default()
    };

    assert_eq!(g.complete(&req).expect("turn 1").text, "ok-0");
    assert_eq!(g.complete(&req).expect("turn 2 fallback").text, "ok-2");
    assert_eq!(g.complete(&req).expect("turn 3 recreated").text, "ok-3");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 6);
    assert!(reqs[0].path.ends_with("/cachedContents"));
    assert_eq!(
        reqs[1].body["cachedContent"],
        "projects/evict-proj/locations/global/cachedContents/e-1"
    );
    assert_eq!(
        reqs[2].body["cachedContent"],
        "projects/evict-proj/locations/global/cachedContents/e-1"
    );
    assert!(reqs[3].body.get("cachedContent").is_none());
    assert!(reqs[3].body.get("systemInstruction").is_some());
    assert!(reqs[3].body.get("tools").is_some());
    assert!(reqs[4].path.ends_with("/cachedContents"));
    assert_eq!(
        reqs[5].body["cachedContent"],
        "projects/evict-proj/locations/global/cachedContents/e-2"
    );
}

#[test]
fn vertex_explicit_cache_recovers_from_400_expired_cached_content() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let stream_calls = Arc::new(AtomicUsize::new(0));
    let stream_calls_bg = Arc::clone(&stream_calls);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": "projects/bad400-proj/locations/global/cachedContents/c-1",
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            )
        } else {
            let s = stream_calls_bg.fetch_add(1, Ordering::SeqCst);
            if s == 0 {
                MockHttpResponse::json(
                    "400 Bad Request",
                    &serde_json::json!({
                        "error": {"code": 400, "message": "Invalid cachedContent: cache expired"}
                    }),
                )
            } else {
                MockHttpResponse::sse("recovered-from-400", 500, 0)
            }
        }
    });

    let g = Gemini::new_vertex("bad400-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-400".to_string()))
        .with_api_root(server.publisher_api_root("bad400-proj", "global"))
        .with_vertex_cache_min_bytes(64);

    let req = Request {
        system: "Long system prompt for HTTP 400 cachedContent recovery verification.".into(),
        messages: vec![Message::User("hello".into())],
        tools: vec![sample_tool("grep")],
        ..Default::default()
    };

    let resp = g.complete(&req).expect("400 cachedContent recovers");
    assert_eq!(resp.text, "recovered-from-400");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 3);
    assert!(reqs[0].path.ends_with("/cachedContents"));
    assert!(reqs[1].body.get("cachedContent").is_some());
    assert!(reqs[2].body.get("cachedContent").is_none());
    assert!(reqs[2].body.get("systemInstruction").is_some());
    assert!(reqs[2].body.get("tools").is_some());
}

#[test]
fn vertex_explicit_cache_negative_caches_400_on_create() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            MockHttpResponse::json(
                "400 Bad Request",
                &serde_json::json!({
                    "error": {"code": 400, "message": "Cached content is too small (min 2048 tokens)"}
                }),
            )
        } else {
            MockHttpResponse::sse("uncached-ok", 400, 0)
        }
    });

    let g = Gemini::new_vertex("neg-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-neg".to_string()))
        .with_api_root(server.publisher_api_root("neg-proj", "global"))
        .with_vertex_cache_min_bytes(64);

    let req = Request {
        system: "System prompt that triggers Vertex minimum token count 400 error.".into(),
        messages: vec![Message::User("turn 1".into())],
        tools: vec![sample_tool("read")],
        ..Default::default()
    };

    assert_eq!(
        g.complete(&req).expect("turn 1 succeeds").text,
        "uncached-ok"
    );
    assert_eq!(
        g.complete(&req).expect("turn 2 succeeds").text,
        "uncached-ok"
    );

    let reqs = server.requests();
    assert_eq!(
        reqs.len(),
        3,
        "1 failed cachedContents POST + 2 uncached streamGenerateContent POSTs"
    );
    assert!(reqs[0].path.ends_with("/cachedContents"));
    assert!(reqs[1].path.contains(":streamGenerateContent"));
    assert!(reqs[1].body.get("cachedContent").is_none());
    assert!(reqs[1].body.get("systemInstruction").is_some());
    assert!(reqs[1].body.get("tools").is_some());
    assert!(reqs[2].path.contains(":streamGenerateContent"));
    assert!(reqs[2].body.get("cachedContent").is_none());
    assert!(reqs[2].body.get("systemInstruction").is_some());
}

#[test]
fn vertex_explicit_cache_opt_out_via_env_never_calls_cached_contents() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _opt_out = EnvVarGuard::set("BLYTE_VERTEX_EXPLICIT_CACHE", "0");

    let server = MockVertexServer::start(move |_idx, req| {
        assert!(
            !req.path.ends_with("/cachedContents"),
            "BLYTE_VERTEX_EXPLICIT_CACHE=0 must never POST /cachedContents"
        );
        MockHttpResponse::sse("opt-out-ok", 400, 0)
    });

    let g = Gemini::new_vertex("optout-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-optout".to_string()))
        .with_api_root(server.publisher_api_root("optout-proj", "global"))
        .with_vertex_cache_min_bytes(1);

    let req = Request {
        system: "Large system prompt that would otherwise trigger explicit caching.".into(),
        messages: vec![Message::User("hi".into())],
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let resp = g.complete(&req).expect("opt-out call succeeds");
    assert_eq!(resp.text, "opt-out-ok");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].path.contains(":streamGenerateContent"));
    assert!(reqs[0].body.get("cachedContent").is_none());
    assert!(reqs[0].body.get("systemInstruction").is_some());
    assert!(reqs[0].body.get("tools").is_some());
}

#[test]
fn non_vertex_api_key_requests_never_call_cached_contents() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let server = MockVertexServer::start(move |_idx, req| {
        assert!(
            !req.path.ends_with("/cachedContents"),
            "non-Vertex API key requests must never call /cachedContents"
        );
        MockHttpResponse::sse("api-key-ok", 400, 0)
    });

    let g = Gemini::new_api_key("test-gemini-api-key")
        .with_model("gemini-4-argon")
        .with_api_root(format!("http://{}", server.addr))
        .with_vertex_cache_min_bytes(1);

    let req = Request {
        system: "Large system prompt sent over AI Studio API key authentication.".into(),
        messages: vec![Message::User("hi".into())],
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let resp = g.complete(&req).expect("api key call succeeds");
    assert_eq!(resp.text, "api-key-ok");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert_eq!(reqs[0].api_key.as_deref(), Some("test-gemini-api-key"));
    assert!(reqs[0].body.get("cachedContent").is_none());
    assert!(reqs[0].body.get("systemInstruction").is_some());
    assert!(reqs[0].body.get("tools").is_some());
}

#[test]
fn vertex_explicit_cache_skips_payloads_below_default_threshold() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let server = MockVertexServer::start(move |_idx, req| {
        assert!(
            !req.path.ends_with("/cachedContents"),
            "small prompts below 8192 bytes must not POST /cachedContents"
        );
        MockHttpResponse::sse("small-ok", 50, 0)
    });

    let g = Gemini::new_vertex("small-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-small".to_string()))
        .with_api_root(server.publisher_api_root("small-proj", "global"));

    let req = Request {
        system: "short system prompt".into(),
        messages: vec![Message::User("hi".into())],
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let resp = g.complete(&req).expect("small call succeeds");
    assert_eq!(resp.text, "small-ok");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 1);
    assert!(reqs[0].body.get("cachedContent").is_none());
    assert!(reqs[0].body.get("systemInstruction").is_some());
}

fn alternating_text_messages(count: usize, prefix: &str) -> Vec<Message> {
    (0..count)
        .map(|i| {
            if i % 2 == 0 {
                Message::User(format!("{prefix}-user-{i}"))
            } else {
                Message::Assistant(format!("{prefix}-assistant-{i}"))
            }
        })
        .collect()
}

fn concat_json_arrays(a: &serde_json::Value, b: &serde_json::Value) -> Vec<serde_json::Value> {
    let mut combined = a.as_array().cloned().unwrap_or_default();
    combined.extend(b.as_array().cloned().unwrap_or_default());
    combined
}

#[test]
fn vertex_explicit_cache_caches_stable_conversation_prefix_and_reuses_within_stride() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let cache_resource = "projects/prefix-proj/locations/global/cachedContents/conv-prefix-1";
    let cache_resource_clone = cache_resource.to_string();
    let create_count = Arc::new(AtomicUsize::new(0));
    let create_count_clone = Arc::clone(&create_count);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            create_count_clone.fetch_add(1, Ordering::SeqCst);
            return MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": cache_resource_clone,
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            );
        }
        MockHttpResponse::sse("prefix-turn-ok", 4000, 3500)
    });

    let g = Gemini::new_vertex("prefix-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-prefix".to_string()))
        .with_api_root(server.publisher_api_root("prefix-proj", "global"))
        .with_vertex_cache_min_bytes(1);

    let req1 = Request {
        system: "Long system prompt for conversation prefix caching.".into(),
        messages: alternating_text_messages(7, "stride1"),
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let expected_full_1 = g.body(&req1)["contents"].as_array().cloned().unwrap();
    let resp1 = g.complete(&req1).expect("turn 1 succeeds");
    assert_eq!(resp1.text, "prefix-turn-ok");
    assert_eq!(create_count.load(Ordering::SeqCst), 1);

    let mut req2 = req1.clone();
    req2.messages
        .push(Message::Assistant("stride1-assistant-7".into()));
    req2.messages.push(Message::User("stride1-user-8".into()));
    let expected_full_2 = g.body(&req2)["contents"].as_array().cloned().unwrap();
    let resp2 = g.complete(&req2).expect("turn 2 succeeds");
    assert_eq!(resp2.text, "prefix-turn-ok");
    assert_eq!(create_count.load(Ordering::SeqCst), 1);

    let reqs = server.requests();
    assert_eq!(reqs.len(), 3);

    assert_eq!(
        reqs[0].path,
        "/v1/projects/prefix-proj/locations/global/cachedContents"
    );
    assert!(reqs[0].body.get("systemInstruction").is_some());
    assert!(reqs[0].body.get("tools").is_some());
    let cached_prefix = reqs[0].body["contents"]
        .as_array()
        .expect("cached prefix array");
    assert_eq!(cached_prefix.len(), 6);

    assert_eq!(reqs[1].body["cachedContent"], cache_resource);
    assert!(reqs[1].body.get("systemInstruction").is_none());
    assert!(reqs[1].body.get("tools").is_none());
    let tail1 = reqs[1].body["contents"].as_array().expect("tail1 array");
    assert_eq!(tail1.len(), 1);
    assert_eq!(
        concat_json_arrays(&reqs[0].body["contents"], &reqs[1].body["contents"]),
        expected_full_1
    );

    assert_eq!(reqs[2].body["cachedContent"], cache_resource);
    assert!(reqs[2].body.get("systemInstruction").is_none());
    assert!(reqs[2].body.get("tools").is_none());
    let tail2 = reqs[2].body["contents"].as_array().expect("tail2 array");
    assert_eq!(tail2.len(), 3);
    assert_eq!(
        concat_json_arrays(&reqs[0].body["contents"], &reqs[2].body["contents"]),
        expected_full_2
    );
}

#[test]
fn vertex_explicit_cache_advances_on_next_stride_and_on_prefix_mutation() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let create_count = Arc::new(AtomicUsize::new(0));
    let create_count_clone = Arc::clone(&create_count);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            let n = create_count_clone.fetch_add(1, Ordering::SeqCst) + 1;
            return MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": format!("projects/stride-proj/locations/global/cachedContents/conv-{n}"),
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            );
        }
        MockHttpResponse::sse("stride-ok", 5000, 4000)
    });

    let g = Gemini::new_vertex("stride-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-stride".to_string()))
        .with_api_root(server.publisher_api_root("stride-proj", "global"))
        .with_vertex_cache_min_bytes(1);

    let req_7 = Request {
        system: "System prompt for stride progression test.".into(),
        messages: alternating_text_messages(7, "prog"),
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    g.complete(&req_7).expect("7-msg call succeeds");
    assert_eq!(create_count.load(Ordering::SeqCst), 1);

    let req_13 = Request {
        system: req_7.system.clone(),
        messages: alternating_text_messages(13, "prog"),
        tools: req_7.tools.clone(),
        ..Default::default()
    };
    let expected_13 = g.body(&req_13)["contents"].as_array().cloned().unwrap();
    g.complete(&req_13).expect("13-msg call succeeds");
    assert_eq!(create_count.load(Ordering::SeqCst), 2);

    let mut mutated_messages = alternating_text_messages(13, "prog");
    mutated_messages[2] = Message::User("folded-summary-replacing-earlier-turn".into());
    let req_mutated = Request {
        system: req_7.system.clone(),
        messages: mutated_messages,
        tools: req_7.tools.clone(),
        ..Default::default()
    };
    let expected_mutated = g.body(&req_mutated)["contents"]
        .as_array()
        .cloned()
        .unwrap();
    g.complete(&req_mutated)
        .expect("mutated-prefix call succeeds");
    assert_eq!(create_count.load(Ordering::SeqCst), 3);

    let reqs = server.requests();
    assert_eq!(reqs.len(), 6);

    assert_eq!(reqs[0].body["contents"].as_array().unwrap().len(), 6);
    assert_eq!(
        reqs[1].body["cachedContent"],
        "projects/stride-proj/locations/global/cachedContents/conv-1"
    );
    assert_eq!(reqs[1].body["contents"].as_array().unwrap().len(), 1);

    assert_eq!(reqs[2].body["contents"].as_array().unwrap().len(), 12);
    assert_eq!(
        reqs[3].body["cachedContent"],
        "projects/stride-proj/locations/global/cachedContents/conv-2"
    );
    assert_eq!(reqs[3].body["contents"].as_array().unwrap().len(), 1);
    assert_eq!(
        concat_json_arrays(&reqs[2].body["contents"], &reqs[3].body["contents"]),
        expected_13
    );

    assert_eq!(reqs[4].body["contents"].as_array().unwrap().len(), 12);
    assert_eq!(
        reqs[4].body["contents"][2]["parts"][0]["text"],
        "folded-summary-replacing-earlier-turn"
    );
    assert_eq!(
        reqs[5].body["cachedContent"],
        "projects/stride-proj/locations/global/cachedContents/conv-3"
    );
    assert_eq!(reqs[5].body["contents"].as_array().unwrap().len(), 1);
    assert_eq!(
        concat_json_arrays(&reqs[4].body["contents"], &reqs[5].body["contents"]),
        expected_mutated
    );
}

#[test]
fn vertex_explicit_cache_never_splits_tool_call_and_response_pair() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let create_count = Arc::new(AtomicUsize::new(0));
    let create_count_clone = Arc::clone(&create_count);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            let n = create_count_clone.fetch_add(1, Ordering::SeqCst) + 1;
            return MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": format!("projects/toolpair-proj/locations/global/cachedContents/tp-{n}"),
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            );
        }
        MockHttpResponse::sse("toolpair-ok", 3000, 2000)
    });

    let g = Gemini::new_vertex("toolpair-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-toolpair".to_string()))
        .with_api_root(server.publisher_api_root("toolpair-proj", "global"))
        .with_vertex_cache_min_bytes(1);

    let messages_7 = vec![
        Message::User("inspect workspace".into()),
        Message::ToolCall {
            id: "c1".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": "a.rs"}),
            signature: None,
        },
        Message::ToolResult {
            id: "c1".into(),
            name: "read".into(),
            content: "fn a() {}".into(),
            is_error: false,
            images: Vec::new(),
        },
        Message::ToolCall {
            id: "c2".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": "b.rs"}),
            signature: None,
        },
        Message::ToolResult {
            id: "c2".into(),
            name: "read".into(),
            content: "fn b() {}".into(),
            is_error: false,
            images: Vec::new(),
        },
        Message::ToolCall {
            id: "c3".into(),
            name: "read".into(),
            arguments: serde_json::json!({"path": "c.rs"}),
            signature: None,
        },
        Message::ToolResult {
            id: "c3".into(),
            name: "read".into(),
            content: "fn c() {}".into(),
            is_error: false,
            images: Vec::new(),
        },
    ];

    let req = Request {
        system: "System prompt for tool boundary test.".into(),
        messages: messages_7,
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let expected_full = g.body(&req)["contents"].as_array().cloned().unwrap();
    g.complete(&req).expect("tool boundary call succeeds");

    let req_exact_stride = Request {
        system: "System prompt for exact stride length test.".into(),
        messages: alternating_text_messages(6, "exact6"),
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let expected_exact_6 = g.body(&req_exact_stride)["contents"]
        .as_array()
        .cloned()
        .unwrap();
    g.complete(&req_exact_stride)
        .expect("exact stride length call succeeds");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 4);

    let cached_prefix = reqs[0].body["contents"].as_array().expect("cached prefix");
    let tail = reqs[1].body["contents"].as_array().expect("tail contents");
    assert_eq!(cached_prefix.len(), 5);
    assert_eq!(tail.len(), 2);
    assert!(cached_prefix.last().unwrap()["parts"][0]
        .get("functionCall")
        .is_none());
    assert!(cached_prefix.last().unwrap()["parts"][0]
        .get("functionResponse")
        .is_some());
    assert!(tail[0]["parts"][0].get("functionCall").is_some());
    assert!(tail[1]["parts"][0].get("functionResponse").is_some());
    assert_eq!(
        concat_json_arrays(&reqs[0].body["contents"], &reqs[1].body["contents"]),
        expected_full
    );

    assert!(reqs[2].body.get("contents").is_none());
    let tail_exact_6 = reqs[3].body["contents"].as_array().expect("tail exact 6");
    assert_eq!(tail_exact_6.len(), 6);
    assert_eq!(tail_exact_6, &expected_exact_6);
}

#[test]
fn vertex_explicit_cache_prefix_404_retries_with_full_contents_and_metadata() {
    let _env_lock = ENV_LOCK.lock().expect("env lock");
    let _unset_flag = EnvVarGuard::remove("BLYTE_VERTEX_EXPLICIT_CACHE");

    let expired_name = "projects/prefix404-proj/locations/global/cachedContents/expired-conv";
    let expired_name_clone = expired_name.to_string();
    let stream_attempt = Arc::new(AtomicUsize::new(0));
    let stream_attempt_clone = Arc::clone(&stream_attempt);

    let server = MockVertexServer::start(move |_idx, req| {
        if req.path.ends_with("/cachedContents") {
            return MockHttpResponse::json(
                "200 OK",
                &serde_json::json!({
                    "name": expired_name_clone,
                    "expireTime": "2099-01-01T00:00:00Z"
                }),
            );
        }
        let n = stream_attempt_clone.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            MockHttpResponse::json(
                "404 Not Found",
                &serde_json::json!({
                    "error": {
                        "code": 404,
                        "message": "CachedContent not found or expired",
                        "status": "NOT_FOUND"
                    }
                }),
            )
        } else {
            MockHttpResponse::sse("recovered-full-history", 4000, 0)
        }
    });

    let g = Gemini::new_vertex("prefix404-proj", "global")
        .with_model("gemini-4-argon")
        .with_token_source(|| Ok("tok-prefix404".to_string()))
        .with_api_root(server.publisher_api_root("prefix404-proj", "global"))
        .with_vertex_cache_min_bytes(1);

    let req = Request {
        system: "System prompt for prefix 404 recovery.".into(),
        messages: alternating_text_messages(9, "rec"),
        tools: vec![sample_tool("read")],
        ..Default::default()
    };
    let expected_full = g.body(&req)["contents"].as_array().cloned().unwrap();

    let resp = g.complete(&req).expect("404 recovery succeeds");
    assert_eq!(resp.text, "recovered-full-history");

    let reqs = server.requests();
    assert_eq!(reqs.len(), 3);

    assert_eq!(reqs[0].body["contents"].as_array().unwrap().len(), 6);

    assert_eq!(reqs[1].body["cachedContent"], expired_name);
    assert!(reqs[1].body.get("systemInstruction").is_none());
    assert!(reqs[1].body.get("tools").is_none());
    assert_eq!(reqs[1].body["contents"].as_array().unwrap().len(), 3);

    assert!(reqs[2].body.get("cachedContent").is_none());
    assert!(reqs[2].body.get("systemInstruction").is_some());
    assert!(reqs[2].body.get("tools").is_some());
    assert_eq!(
        reqs[2].body["contents"]
            .as_array()
            .expect("full retry contents"),
        &expected_full
    );
}
