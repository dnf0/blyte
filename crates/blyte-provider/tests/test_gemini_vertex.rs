//! Tests for Gemini Vertex AI provider mode, authentication, URL generation,
//! effort suffixes, token caching, and pricing.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_provider::gemini::{vertex_url, Gemini};
use blyte_provider::registry::{detect_provider_kind, ProviderKind};
use blyte_provider::{
    pricing, pricing_on, resolve_provider, Message, Provider, ProviderError, Request, Usage,
    UserPart,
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
