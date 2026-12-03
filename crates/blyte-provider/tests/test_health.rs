//! Offline tests for deterministic, non-LLM provider health checks and auth error classification.

use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use blyte_provider::health::{
    check_provider_health, check_provider_health_with_probe, check_vertex_adc_health_with_command,
    classify_auth_error, CommandGcloudProbe, ProviderHealthConfig, ProviderHealthStatus,
    CHATGPT_RECOVERY_COMMAND, GCLOUD_ADC_RECOVERY_COMMAND,
};
use blyte_provider::{ProviderError, ProviderKind};

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn clear_provider_env() {
    for key in [
        "GOOGLE_CLOUD_PROJECT",
        "CLOUDSDK_CORE_PROJECT",
        "GOOGLE_CLOUD_LOCATION",
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "OPENROUTER_API_KEY",
        "OLLAMA_API_KEY",
        "OLLAMA_HOST",
        "BLYTE_MODEL",
        "CODEX_HOME",
    ] {
        std::env::remove_var(key);
    }
}

fn sh_probe(script: &'static str) -> CommandGcloudProbe<impl Fn() -> Command> {
    CommandGcloudProbe::new(move || {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", script]);
        cmd
    })
}

fn base64url_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        }
    }
    out
}

fn make_fake_jwt(exp: u64, account_id: &str) -> String {
    let header = base64url_encode(br#"{"alg":"RS256"}"#);
    let payload_json = serde_json::json!({
        "exp": exp,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": account_id
        }
    });
    let payload = base64url_encode(payload_json.to_string().as_bytes());
    format!("{header}.{payload}.sig")
}

#[test]
fn gcloud_valid_token_is_healthy_and_never_leaks_token() {
    let secret_token = "ya29.SUPER_SECRET_ACCESS_TOKEN_DO_NOT_LEAK_12345";
    let script = format!("printf '%s\\n' '{secret_token}'");
    let probe = CommandGcloudProbe::new(move || {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", &script]);
        cmd
    });

    let status = check_provider_health_with_probe(
        ProviderHealthConfig::vertex_with_project("demo-project"),
        Duration::from_secs(5),
        &probe,
    );

    assert_eq!(status, ProviderHealthStatus::Healthy);
    assert!(status.is_healthy());
    assert!(!status.is_auth_expired());
    assert_eq!(status.recovery_command(), None);

    let debug_repr = format!("{status:?}");
    let json_repr = serde_json::to_string(&status).expect("serialize health status");
    assert!(!debug_repr.contains(secret_token));
    assert!(!json_repr.contains(secret_token));

    let round_trip: ProviderHealthStatus =
        serde_json::from_str(&json_repr).expect("deserialize health status");
    assert_eq!(round_trip, status);
}

#[test]
fn gcloud_invalid_grant_and_reauth_return_auth_expired() {
    for stderr in [
        "ERROR: (gcloud.auth.application-default.print-access-token) There was a problem refreshing your current auth tokens: ('invalid_grant: Bad Request', {'error': 'invalid_grant'})",
        "ERROR: (gcloud.auth.application-default.print-access-token) Reauthentication is needed. Please run:\n  $ gcloud auth application-default login",
        "ERROR: (gcloud.auth.application-default.print-access-token) Could not automatically determine credentials.",
        "ERROR: (gcloud.auth.application-default.print-access-token) There was a problem refreshing your current auth tokens. Please run: gcloud auth application-default login",
    ] {
        let script = format!("printf '%s\\n' \"{}\" >&2; exit 1", stderr.replace('"', "\\\""));
        let probe = CommandGcloudProbe::new(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &script]);
            cmd
        });

        let status = check_provider_health_with_probe(
            ProviderHealthConfig::vertex_with_project("demo-project"),
            Duration::from_secs(5),
            &probe,
        );

        match &status {
            ProviderHealthStatus::AuthExpired {
                provider,
                message,
                recovery_command,
            } => {
                assert_eq!(provider, "vertex");
                assert!(!message.is_empty());
                assert_eq!(
                    recovery_command.as_deref(),
                    Some(GCLOUD_ADC_RECOVERY_COMMAND)
                );
            }
            other => panic!("expected AuthExpired for stderr `{stderr}`, got {other:?}"),
        }
        assert!(status.is_auth_expired());
        assert_eq!(status.recovery_command(), Some(GCLOUD_ADC_RECOVERY_COMMAND));
    }
}

#[test]
fn gcloud_network_and_dns_failures_return_connectivity_error() {
    for stderr in [
        "ERROR: (gcloud.auth.application-default.print-access-token) There was a problem refreshing your current auth tokens: HTTPSConnectionPool(host='oauth2.googleapis.com', port=443): Max retries exceeded (Caused by NewConnectionError('Failed to establish a new connection: [Errno -3] Temporary failure in name resolution'))",
        "ConnectionError: Failed to establish a new connection: [Errno 101] Network is unreachable",
        "urllib3.exceptions.ReadTimeoutError: HTTPSConnectionPool: Read timed out.",
    ] {
        let script = format!("printf '%s\\n' \"{}\" >&2; exit 1", stderr.replace('"', "\\\""));
        let probe = CommandGcloudProbe::new(move || {
            let mut cmd = Command::new("sh");
            cmd.args(["-c", &script]);
            cmd
        });

        let status = check_provider_health_with_probe(
            ProviderHealthConfig::vertex_with_project("demo-project"),
            Duration::from_secs(5),
            &probe,
        );

        match status {
            ProviderHealthStatus::ConnectivityError { provider, message } => {
                assert_eq!(provider, "vertex");
                assert!(!message.is_empty());
            }
            other => panic!("expected ConnectivityError for stderr `{stderr}`, got {other:?}"),
        }
    }
}

#[test]
fn gcloud_hanging_past_timeout_is_killed_cleanly_and_returns_connectivity_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let pid_file = dir.path().join("hang.pid");
    let script = format!(
        "printf '%s\\n' $$ > '{}'; exec sleep 300",
        pid_file.display()
    );
    let mut cmd = Command::new("sh");
    cmd.args(["-c", &script]);

    let started = Instant::now();
    let status = check_vertex_adc_health_with_command(&mut cmd, Duration::from_millis(120));
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(5),
        "health probe hung too long: {elapsed:?}"
    );
    match status {
        ProviderHealthStatus::ConnectivityError { provider, message } => {
            assert_eq!(provider, "vertex");
            assert!(
                message.to_ascii_lowercase().contains("timed out"),
                "expected timeout message, got: {message}"
            );
        }
        other => panic!("expected ConnectivityError on timeout, got {other:?}"),
    }

    if let Ok(pid_str) = std::fs::read_to_string(&pid_file) {
        if let Ok(pid) = pid_str.trim().parse::<i32>() {
            let still_running = Command::new("kill")
                .args(["-0", &pid.to_string()])
                .stderr(std::process::Stdio::null())
                .status()
                .expect("kill -0")
                .success();
            assert!(!still_running, "timed-out child process {pid} still alive");
        }
    }
}

#[test]
fn vertex_missing_project_returns_misconfigured_without_running_probe() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();

    let probe = sh_probe("echo 'should not run' >&2; exit 42");
    let status = check_provider_health_with_probe(
        ProviderHealthConfig::from_model(Some("vertex/gemini-4-argon")),
        Duration::from_secs(2),
        &probe,
    );

    match status {
        ProviderHealthStatus::Misconfigured { provider, message } => {
            assert_eq!(provider, "vertex");
            assert!(message.contains("GOOGLE_CLOUD_PROJECT"), "{message}");
        }
        other => panic!("expected Misconfigured, got {other:?}"),
    }
}

#[test]
fn non_vertex_providers_verify_local_auth_without_llm_calls_or_leaks() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();

    assert!(matches!(
        check_provider_health(ProviderKind::Anthropic, Duration::from_secs(2)),
        ProviderHealthStatus::Misconfigured { ref provider, .. } if provider == "anthropic"
    ));
    assert!(matches!(
        check_provider_health(ProviderKind::OpenAi, Duration::from_secs(2)),
        ProviderHealthStatus::Misconfigured { ref provider, .. } if provider == "openai"
    ));
    assert!(matches!(
        check_provider_health(ProviderKind::Gemini, Duration::from_secs(2)),
        ProviderHealthStatus::Misconfigured { ref provider, .. } if provider == "gemini"
    ));

    let secret_anthropic = "sk-ant-SECRET-KEY-9999";
    let secret_openai = "sk-proj-SECRET-KEY-8888";
    let secret_gemini = "AIzaSy-SECRET-KEY-7777";
    std::env::set_var("ANTHROPIC_API_KEY", secret_anthropic);
    std::env::set_var("OPENAI_API_KEY", secret_openai);
    std::env::set_var("GEMINI_API_KEY", secret_gemini);

    let anthropic_status = check_provider_health(ProviderKind::Anthropic, Duration::from_secs(2));
    let openai_status = check_provider_health(ProviderKind::OpenAi, Duration::from_secs(2));
    let gemini_status = check_provider_health(ProviderKind::Gemini, Duration::from_secs(2));

    assert_eq!(anthropic_status, ProviderHealthStatus::Healthy);
    assert_eq!(openai_status, ProviderHealthStatus::Healthy);
    assert_eq!(gemini_status, ProviderHealthStatus::Healthy);

    let combined = format!("{anthropic_status:?} {openai_status:?} {gemini_status:?}");
    assert!(!combined.contains(secret_anthropic));
    assert!(!combined.contains(secret_openai));
    assert!(!combined.contains(secret_gemini));

    let dir = tempfile::tempdir().expect("tempdir");
    let missing_chatgpt = check_provider_health(
        ProviderHealthConfig::chatgpt().with_codex_home(dir.path()),
        Duration::from_secs(2),
    );
    assert!(matches!(
        missing_chatgpt,
        ProviderHealthStatus::Misconfigured { ref provider, .. } if provider == "chatgpt"
    ));

    let expired_token = make_fake_jwt(1_000, "acct-1");
    let auth_json = serde_json::json!({
        "tokens": {
            "access_token": expired_token,
            "account_id": "acct-1"
        }
    });
    std::fs::write(dir.path().join("auth.json"), auth_json.to_string()).expect("write auth.json");

    let expired_chatgpt = check_provider_health(
        ProviderHealthConfig::chatgpt()
            .with_codex_home(dir.path())
            .with_now_unix(2_000),
        Duration::from_secs(2),
    );
    match &expired_chatgpt {
        ProviderHealthStatus::AuthExpired {
            provider,
            message,
            recovery_command,
        } => {
            assert_eq!(provider, "chatgpt");
            assert!(!message.contains(&expired_token));
            assert_eq!(recovery_command.as_deref(), Some(CHATGPT_RECOVERY_COMMAND));
        }
        other => panic!("expected ChatGPT AuthExpired, got {other:?}"),
    }

    let valid_token = make_fake_jwt(10_000, "acct-1");
    let valid_json = serde_json::json!({
        "tokens": {
            "access_token": valid_token,
            "account_id": "acct-1"
        }
    });
    std::fs::write(dir.path().join("auth.json"), valid_json.to_string()).expect("write auth.json");

    let healthy_chatgpt = check_provider_health(
        ProviderHealthConfig::chatgpt()
            .with_codex_home(dir.path())
            .with_now_unix(2_000),
        Duration::from_secs(2),
    );
    assert_eq!(healthy_chatgpt, ProviderHealthStatus::Healthy);
    assert!(!format!("{healthy_chatgpt:?}").contains(&valid_token));

    clear_provider_env();
}

#[test]
fn classify_auth_error_detects_adc_reauth_and_401_403_as_non_retryable() {
    let reauth = classify_auth_error(
        "ERROR: (gcloud.auth.application-default.print-access-token) invalid_grant: Reauthentication is needed",
    )
    .expect("should classify invalid_grant");
    assert_eq!(reauth.provider, "vertex");
    assert_eq!(
        reauth.recovery_command.as_deref(),
        Some(GCLOUD_ADC_RECOVERY_COMMAND)
    );
    assert!(!reauth.retryable);

    let api_401 = ProviderError::Api {
        status: 401,
        body: r#"{"error":{"status":"UNAUTHENTICATED","message":"Request had invalid authentication credentials"}}"#.to_string(),
    };
    let info_401 = classify_auth_error(&api_401).expect("401 should classify as auth error");
    assert!(!info_401.retryable);
    assert!(api_401.is_auth_error());

    let api_403 = ProviderError::Api {
        status: 403,
        body: "Permission denied on Vertex AI endpoint".to_string(),
    };
    let info_403 = classify_auth_error(&api_403).expect("403 should classify as auth error");
    assert_eq!(info_403.provider, "vertex");
    assert_eq!(
        info_403.recovery_command.as_deref(),
        Some(GCLOUD_ADC_RECOVERY_COMMAND)
    );
    assert!(!info_403.retryable);

    let auth_err = ProviderError::Auth(
        "gcloud ADC expired: invalid_grant; run `gcloud auth application-default login`"
            .to_string(),
    );
    let info_auth = auth_err
        .classify_auth_error()
        .expect("ProviderError::Auth should classify");
    assert_eq!(info_auth.provider, "vertex");
    assert_eq!(
        info_auth.recovery_command.as_deref(),
        Some(GCLOUD_ADC_RECOVERY_COMMAND)
    );
    assert!(!info_auth.retryable);

    let transport_network =
        ProviderError::Transport("ConnectionError: Temporary failure in name resolution".into());
    assert_eq!(classify_auth_error(&transport_network), None);
    assert!(!transport_network.is_auth_error());

    let api_503 = ProviderError::Api {
        status: 503,
        body: "Service Unavailable".to_string(),
    };
    assert_eq!(classify_auth_error(&api_503), None);
}

#[test]
fn vertex_401_after_refresh_and_auth_token_error_return_non_retryable_auth() {
    use blyte_provider::gemini::Gemini;
    use blyte_provider::{Message, Provider, Request};
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let calls = Arc::new(AtomicUsize::new(0));
    let calls_ref = Arc::clone(&calls);
    let gemini = Gemini::new_vertex("demo-proj", "global").with_token_source(move || {
        calls_ref.fetch_add(1, Ordering::SeqCst);
        Err(ProviderError::Auth(
            "Google Cloud ADC session expired (invalid_grant); run `gcloud auth application-default login`"
                .to_string(),
        ))
    });
    let req = Request {
        system: String::new(),
        messages: vec![Message::User("hi".to_string())],
        tools: vec![],
        max_output_tokens: Some(16),
        timeout: Some(Duration::from_secs(2)),
    };
    let err = gemini.complete(&req).expect_err("auth error should fail");
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    let info = classify_auth_error(&err).expect("should classify vertex token error");
    assert_eq!(info.provider, "vertex");
    assert_eq!(
        info.recovery_command.as_deref(),
        Some(GCLOUD_ADC_RECOVERY_COMMAND)
    );
    assert!(!info.retryable);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind local listener");
    let addr = listener.local_addr().expect("local addr");
    let server = std::thread::spawn(move || {
        for _ in 0..2 {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut head = Vec::new();
            let mut byte = [0u8; 1];
            while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                head.push(byte[0]);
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
            if content_len > 0 {
                let mut req_body = vec![0u8; content_len];
                let _ = stream.read_exact(&mut req_body);
            }
            let body = r#"{"error":{"code":401,"message":"Invalid Credentials","status":"UNAUTHENTICATED"}}"#;
            let resp = format!(
                "HTTP/1.1 401 Unauthorized\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let token_calls = Arc::new(AtomicUsize::new(0));
    let token_calls_ref = Arc::clone(&token_calls);
    let vertex_401 = Gemini::new_vertex("demo-proj", "global")
        .with_api_root(format!("http://{addr}"))
        .with_token_source(move || {
            let n = token_calls_ref.fetch_add(1, Ordering::SeqCst);
            Ok(format!("tok-{n}"))
        });
    let err_401 = vertex_401
        .complete(&req)
        .expect_err("double 401 should return Auth error");
    server.join().expect("server thread");

    assert_eq!(token_calls.load(Ordering::SeqCst), 2);
    match &err_401 {
        ProviderError::Auth(msg) => {
            assert!(
                msg.contains(GCLOUD_ADC_RECOVERY_COMMAND),
                "expected recovery command in message: {msg}"
            );
        }
        other => panic!("expected ProviderError::Auth after double 401, got {other:?}"),
    }
    let info_401 = classify_auth_error(&err_401).expect("double 401 should classify as auth");
    assert_eq!(info_401.provider, "vertex");
    assert!(!info_401.retryable);
}
