use std::ffi::OsString;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use blyte_agent::context::Conversational;
use blyte_agent::fs::LocalFs;
use blyte_agent::redact::{parse_env_file, Redactor, MIN_SECRET_BYTES};
use blyte_agent::run::{run_gate_step, BaseCheck, Budget, Outcome, Runner};
use blyte_agent::shell::{LocalShell, HARNESS_ENV};
use blyte_agent::state::State;
use blyte_agent::tools::execute_with_timeout;
use blyte_provider::{
    Message, Provider, ProviderError, Request, Response, ToolCall, ToolSpec, UserPart,
};
use serde_json::json;

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvGuard {
    key: String,
    previous: Option<OsString>,
}

impl EnvGuard {
    fn set(key: &str, value: &str) -> Self {
        let previous = std::env::var_os(key);
        std::env::set_var(key, value);
        Self {
            key: key.to_string(),
            previous,
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.previous {
            Some(v) => std::env::set_var(&self.key, v),
            None => std::env::remove_var(&self.key),
        }
    }
}

#[test]
fn replaces_known_value_with_redacted_name() {
    let redactor = Redactor::from_pairs(vec![("A".into(), "supersecretvalue".into())]);
    assert_eq!(redactor.apply("x supersecretvalue y"), "x [redacted A] y");
}

#[test]
fn drops_values_shorter_than_min_secret_bytes() {
    assert_eq!(MIN_SECRET_BYTES, 8);
    let redactor = Redactor::from_pairs(vec![
        ("SHORT".into(), "1234567".into()),
        ("EXACT".into(), "12345678".into()),
    ]);
    assert_eq!(
        redactor.apply("keep 1234567 hide 12345678"),
        "keep 1234567 hide [redacted EXACT]"
    );
}

#[test]
fn longest_value_wins_before_shorter_substring() {
    let redactor = Redactor::from_pairs(vec![
        ("A".into(), "abcdefgh".into()),
        ("B".into(), "abcdefghijkl".into()),
    ]);
    assert_eq!(redactor.apply("abcdefghijkl"), "[redacted B]");
}

#[test]
fn duplicate_values_keep_first_sorted_name_and_do_not_re_redact_placeholders() {
    let redactor = Redactor::from_pairs(vec![
        ("Z_KEY".into(), "same-secret-value".into()),
        ("A_KEY".into(), "same-secret-value".into()),
        ("WORD".into(), "redacted".into()),
    ]);
    assert_eq!(
        redactor.apply("same-secret-value and redacted"),
        "[redacted A_KEY] and [redacted WORD]"
    );
}

#[test]
fn parse_env_file_handles_export_quotes_comments_and_plain_lines() {
    let input = "export API_TOKEN=\"tok_12345678\"\n# c\nPLAIN\nHOST=example";
    assert_eq!(
        parse_env_file(input),
        vec![
            ("API_TOKEN".to_string(), "tok_12345678".to_string()),
            ("HOST".to_string(), "example".to_string()),
        ]
    );
    assert_eq!(
        parse_env_file("\n  # indented\nSINGLE='val_12345678'\n"),
        vec![("SINGLE".to_string(), "val_12345678".to_string())]
    );
}

#[test]
fn for_root_redacts_credential_like_env_file_entries_only() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join(".env"),
        "API_TOKEN=tok_12345678\nPROJECT_NAME=demo-project-name\n",
    )
    .unwrap();

    let redactor = Redactor::for_root(dir.path()).unwrap();
    assert_eq!(
        redactor.apply("token=tok_12345678 project=demo-project-name"),
        "token=[redacted API_TOKEN] project=demo-project-name"
    );
}

#[test]
fn for_root_errors_naming_path_when_dotenv_is_a_directory() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let env_dir = dir.path().join(".env");
    std::fs::create_dir(&env_dir).unwrap();

    let err = Redactor::for_root(dir.path()).unwrap_err();
    assert!(
        err.contains(&env_dir.display().to_string()),
        "expected path in error, got: {err}"
    );
}

#[test]
fn execute_with_timeout_redacts_dotenv_token_from_read_tool() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), "API_TOKEN=tok_12345678\n").unwrap();
    std::fs::write(dir.path().join("notes.txt"), "found tok_12345678 here\n").unwrap();

    let outcome = execute_with_timeout(
        dir.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({ "path": "notes.txt" }),
        Duration::from_secs(30),
    );
    assert!(!outcome.is_error, "unexpected error: {}", outcome.content);
    assert!(
        outcome.content.contains("[redacted API_TOKEN]"),
        "got: {}",
        outcome.content
    );
    assert!(
        !outcome.content.contains("tok_12345678"),
        "token leaked: {}",
        outcome.content
    );
}

#[test]
fn execute_with_timeout_errors_when_dotenv_cannot_be_read() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let env_dir = dir.path().join(".env");
    std::fs::create_dir(&env_dir).unwrap();
    std::fs::write(dir.path().join("notes.txt"), "hello\n").unwrap();

    let outcome = execute_with_timeout(
        dir.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({ "path": "notes.txt" }),
        Duration::from_secs(30),
    );
    assert!(outcome.is_error);
    assert!(
        outcome.content.contains(&env_dir.display().to_string()),
        "got: {}",
        outcome.content
    );
}

#[test]
fn run_gate_step_redacts_secrets_and_fails_on_unreadable_dotenv() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join(".env"), "API_TOKEN=tok_12345678\n").unwrap();

    let (passed, out) = run_gate_step(
        &LocalShell,
        "echo leaked tok_12345678",
        dir.path(),
        None,
        &Instant::now,
    );
    assert!(passed);
    assert!(out.contains("[redacted API_TOKEN]"), "got: {out}");
    assert!(!out.contains("tok_12345678"), "token leaked: {out}");

    let bad_dir = tempfile::tempdir().unwrap();
    let env_dir = bad_dir.path().join(".env");
    std::fs::create_dir(&env_dir).unwrap();

    let (passed, out) = run_gate_step(&LocalShell, "echo ok", bad_dir.path(), None, &Instant::now);
    assert!(!passed);
    assert!(
        out.contains(&env_dir.display().to_string()),
        "expected path in gate output, got: {out}"
    );
}

#[test]
fn env_sources_redact_harness_and_withheld_values() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let harness_var = HARNESS_ENV[0];
    let _harness_guard = EnvGuard::set(harness_var, "key-abcdefgh-123456");
    let _withheld_guard = EnvGuard::set("ZZ_REDACT_TEST_TOKEN", "withheld-secret-999");

    let dir = tempfile::tempdir().unwrap();
    let redactor = Redactor::for_root(dir.path()).unwrap();
    assert_eq!(
        redactor.apply("a key-abcdefgh-123456 b withheld-secret-999 c"),
        format!("a [redacted {harness_var}] b [redacted ZZ_REDACT_TEST_TOKEN] c")
    );
}

#[test]
fn redact_request_covers_system_messages_tool_results_and_tool_arguments() {
    let secret = ["sk", "test", "0123456789abcdef"].join("-");
    let secret = secret.as_str();
    let redactor = Redactor::from_pairs(vec![("API_KEY".into(), secret.into())]);
    let req = Request {
        system: format!("system prompt with {secret}"),
        messages: vec![
            Message::User(format!("user says {secret}")),
            Message::Assistant(format!("assistant says {secret}")),
            Message::ToolCall {
                id: "call-1".into(),
                name: "run_tool".into(),
                arguments: json!({"a": {"b": [format!("x {secret} y")]}}),
                signature: Some("sig-opaque".into()),
            },
            Message::ToolResult {
                id: "call-1".into(),
                name: "run_tool".into(),
                content: format!("result has {secret}"),
                is_error: false,
                images: Vec::new(),
            },
        ],
        tools: vec![],
        max_output_tokens: Some(1024),
        timeout: Some(Duration::from_secs(30)),
    };

    let redacted = redactor.redact_request(&req);
    let debug_form = format!("{redacted:?}");
    let json_form = json!({
        "system": redacted.system,
        "messages": redacted.messages,
        "tools": redacted.tools,
    })
    .to_string();

    assert!(!debug_form.contains(secret), "debug leaked: {debug_form}");
    assert!(!json_form.contains(secret), "json leaked: {json_form}");
    assert_eq!(
        debug_form.matches("[redacted API_KEY]").count(),
        5,
        "debug: {debug_form}"
    );
    assert_eq!(
        json_form.matches("[redacted API_KEY]").count(),
        5,
        "json: {json_form}"
    );
}

#[test]
fn redact_request_leaves_tool_definitions_ids_and_names() {
    let secret = ["sk", "test", "0123456789abcdef"].join("-");
    let secret = secret.as_str();
    let redactor = Redactor::from_pairs(vec![("API_KEY".into(), secret.into())]);
    let tool = ToolSpec {
        name: secret.into(),
        description: format!("tool description mentioning {secret}"),
        parameters: json!({"type": "object"}),
    };
    let req = Request {
        system: "clean".into(),
        messages: vec![
            Message::UserParts(vec![
                UserPart::Text(format!("hello {secret}")),
                UserPart::Image {
                    mime_type: "image/png".into(),
                    data: secret.into(),
                },
            ]),
            Message::ToolCall {
                id: secret.into(),
                name: secret.into(),
                arguments: json!({"ok": "value"}),
                signature: Some(secret.into()),
            },
            Message::ToolResult {
                id: secret.into(),
                name: secret.into(),
                content: "clean".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        tools: vec![tool.clone()],
        max_output_tokens: None,
        timeout: None,
    };

    let redacted = redactor.redact_request(&req);
    assert_eq!(redacted.tools, vec![tool]);
    assert_eq!(
        redacted.messages[0],
        Message::UserParts(vec![
            UserPart::Text("hello [redacted API_KEY]".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: secret.into(),
            },
        ])
    );
    assert_eq!(
        redacted.messages[1],
        Message::ToolCall {
            id: secret.into(),
            name: secret.into(),
            arguments: json!({"ok": "value"}),
            signature: Some(secret.into()),
        }
    );
    assert_eq!(
        redacted.messages[2],
        Message::ToolResult {
            id: secret.into(),
            name: secret.into(),
            content: "clean".into(),
            is_error: false,
            images: Vec::new(),
        }
    );
}

#[test]
fn redact_request_without_known_values_is_identity() {
    let redactor = Redactor::from_pairs(vec![]);
    let req = Request {
        system: "system text".into(),
        messages: vec![
            Message::User("user text".into()),
            Message::Assistant("assistant text".into()),
            Message::ToolCall {
                id: "call-1".into(),
                name: "read".into(),
                arguments: json!({"a": {"b": ["c", 1, true, null]}}),
                signature: Some("sig".into()),
            },
            Message::ToolResult {
                id: "call-1".into(),
                name: "read".into(),
                content: "tool output".into(),
                is_error: false,
                images: Vec::new(),
            },
        ],
        tools: vec![ToolSpec {
            name: "read".into(),
            description: "read a file".into(),
            parameters: json!({"type": "object"}),
        }],
        max_output_tokens: Some(512),
        timeout: Some(Duration::from_secs(15)),
    };

    let redacted = redactor.redact_request(&req);
    assert_eq!(redacted.system, req.system);
    assert_eq!(redacted.messages, req.messages);
    assert_eq!(redacted.tools, req.tools);
    assert_eq!(redacted.max_output_tokens, req.max_output_tokens);
    assert_eq!(redacted.timeout, req.timeout);
}

#[test]
fn streaming_redactor_withholds_partial_secrets_across_chunks() {
    use blyte_agent::redact::StreamingRedactor;

    let custom_secret = "super_secret_token_987654321";
    let redactor = Redactor::from_pairs(vec![("CUSTOM_KEY".into(), custom_secret.into())]);

    let mut plain = StreamingRedactor::new(&redactor);
    let (delta, text) = plain.push("Hello café world ").expect("plain delta");
    assert_eq!(delta, "Hello café world ");
    assert_eq!(text, "Hello café world ");

    let p1 = &custom_secret[..10];
    let p2 = &custom_secret[10..];
    let mut env_stream = StreamingRedactor::new(&redactor);
    let (_, mid) = env_stream.push(&format!("key={p1}")).expect("prefix");
    assert_eq!(mid, "key=");
    assert!(!mid.contains(p1));
    let (_, full) = env_stream.push(&format!("{p2} done")).expect("completed");
    assert_eq!(full, "key=[redacted CUSTOM_KEY] done");

    let gh1 = concat!("gh", "p_1234567890abcd");
    let gh2 = "ef1234567890abcdef1234";
    let mut gh_stream = StreamingRedactor::new(&redactor);
    let (_, mid_gh) = gh_stream.push(&format!("tok={gh1}")).expect("gh prefix");
    assert_eq!(mid_gh, "tok=");
    assert!(!mid_gh.contains(gh1));
    let (_, full_gh) = gh_stream.push(&format!("{gh2}!")).expect("gh complete");
    assert_eq!(full_gh, "tok=[redacted github token]!");

    let hdr = format!("{}: {} ", "Authorization", "Bearer");
    let b1 = "eyJhbGciOiJ";
    let b2 = "IUzI1NiJ9.abcdef1234567890";
    let mut bearer_stream = StreamingRedactor::new(&redactor);
    if let Some((_, bearer_mid)) = bearer_stream.push(&format!("{hdr}{b1}")) {
        assert!(
            !bearer_mid.contains(b1),
            "leaked bearer prefix: {bearer_mid}"
        );
    }
    let (_, bearer_full) = bearer_stream
        .push(&format!("{b2} ok"))
        .expect("bearer complete");
    assert!(
        bearer_full.contains("[redacted bearer token]"),
        "expected bearer redaction: {bearer_full}"
    );
    assert!(!bearer_full.contains(b1));
    assert!(!bearer_full.contains(b2));
}

fn run_git(dir: &std::path::Path, args: &[&str]) {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn for_root_in_a_linked_worktree_reads_the_main_checkout_env() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let main_repo = dir.path().join("main");
    let wt_dir = dir.path().join("linked-wt");
    std::fs::create_dir(&main_repo).unwrap();

    run_git(&main_repo, &["init", "-b", "main"]);
    run_git(&main_repo, &["config", "user.email", "test@example.com"]);
    run_git(&main_repo, &["config", "user.name", "Test"]);
    std::fs::write(main_repo.join("README.md"), "hello\n").unwrap();
    run_git(&main_repo, &["add", "README.md"]);
    run_git(&main_repo, &["commit", "-m", "init"]);

    std::fs::write(main_repo.join(".env"), "API_TOKEN=tok-abcdefgh12345678\n").unwrap();
    run_git(
        &main_repo,
        &[
            "worktree",
            "add",
            wt_dir.to_str().unwrap(),
            "-b",
            "wt-branch",
        ],
    );
    assert!(!wt_dir.join(".env").exists());

    let redactor = Redactor::for_root(&wt_dir).unwrap();
    assert_eq!(
        redactor.apply("secret tok-abcdefgh12345678 here"),
        "secret [redacted API_TOKEN] here"
    );
}

#[test]
fn for_root_outside_a_repository_reads_only_its_own_env() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let parent = tempfile::tempdir().unwrap();
    let child = parent.path().join("child");
    std::fs::create_dir(&child).unwrap();
    std::fs::write(
        parent.path().join(".env"),
        "PARENT_TOKEN=tok-parent-12345678\n",
    )
    .unwrap();
    std::fs::write(child.join(".env"), "CHILD_TOKEN=tok-child-87654321\n").unwrap();

    let redactor = Redactor::for_root(&child).unwrap();
    assert_eq!(
        redactor.apply("tok-child-87654321 and tok-parent-12345678"),
        "[redacted CHILD_TOKEN] and tok-parent-12345678"
    );
}

struct RecordingProvider {
    responses: Mutex<Vec<Response>>,
    seen: Mutex<Vec<Request>>,
}

impl Provider for RecordingProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.seen.lock().unwrap().push(req.clone());
        let mut q = self.responses.lock().unwrap();
        if q.is_empty() {
            Ok(Response {
                text: "done".into(),
                ..Default::default()
            })
        } else {
            Ok(q.remove(0))
        }
    }

    fn model_id(&self) -> String {
        "recording".into()
    }
}

#[test]
fn runner_redacts_rules_file_in_system_prompt_and_tool_results_sent_to_provider() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let secret = "tok-runner-0123456789";
    std::fs::write(dir.path().join(".env"), format!("API_TOKEN={secret}\n")).unwrap();
    std::fs::write(
        dir.path().join("AGENTS.md"),
        format!("Never print {secret} in logs.\n"),
    )
    .unwrap();
    std::fs::write(dir.path().join("data.txt"), format!("value={secret}\n")).unwrap();

    let provider = RecordingProvider {
        responses: Mutex::new(vec![
            Response {
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "call-read".into(),
                    name: "read".into(),
                    arguments: json!({"path": "data.txt"}),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "done".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("inspect data.txt", "true");
    state.runtime.conversation = Some(vec![Message::ToolResult {
        id: "prior-call".into(),
        name: "read".into(),
        content: format!("prior output {secret}"),
        is_error: false,
        images: Vec::new(),
    }]);
    let (outcome, _report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);

    let seen = provider.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);

    assert!(
        seen[0].system.contains("[redacted API_TOKEN]"),
        "system: {}",
        seen[0].system
    );
    assert!(
        !seen[0].system.contains(secret),
        "system leaked secret: {}",
        seen[0].system
    );
    let prior_result = seen[0]
        .messages
        .iter()
        .find_map(|m| match m {
            Message::ToolResult { id, content, .. } if id == "prior-call" => Some(content.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(
        prior_result.contains("[redacted API_TOKEN]"),
        "prior tool result: {prior_result}"
    );
    assert!(
        !prior_result.contains(secret),
        "prior tool result leaked secret: {prior_result}"
    );

    let second_req_tool_result = seen[1]
        .messages
        .iter()
        .find_map(|m| match m {
            Message::ToolResult { id, content, .. } if id == "call-read" => Some(content.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(
        second_req_tool_result.contains("[redacted API_TOKEN]"),
        "tool result: {second_req_tool_result}"
    );
    assert!(
        !second_req_tool_result.contains(secret),
        "tool result leaked secret: {second_req_tool_result}"
    );
}

#[test]
fn runner_fails_without_sending_when_for_root_fails() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let env_dir = dir.path().join(".env");
    std::fs::create_dir(&env_dir).unwrap();

    let provider = RecordingProvider {
        responses: Mutex::new(vec![]),
        seen: Mutex::new(Vec::new()),
    };

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 2,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("do work", "true");
    let (outcome, _report) = runner.run(&mut state);
    match outcome {
        Outcome::Error(msg) => assert!(
            msg.contains(&env_dir.display().to_string()),
            "expected path in error, got: {msg}"
        ),
        other => panic!("expected Outcome::Error, got {other:?}"),
    }
    assert!(provider.seen.lock().unwrap().is_empty());
}

fn pem_marker(edge: &str, kind: &str) -> String {
    let dashes = "-".repeat(5);
    let body = if kind.is_empty() {
        [edge, "PRIVATE", "KEY"].join(" ")
    } else {
        [edge, kind, "PRIVATE", "KEY"].join(" ")
    };
    format!("{dashes}{body}{dashes}")
}

#[test]
fn redacts_pem_private_key_blocks_full_and_truncated() {
    let redactor = Redactor::from_pairs(vec![]);
    let full = format!(
        "before\n{}\nMIIEpAIBAAKCAQEA1234567890\nabcdefghijklmnop\n{}\nafter",
        pem_marker("BEGIN", "RSA"),
        pem_marker("END", "RSA"),
    );
    assert_eq!(
        redactor.apply(&full),
        "before\n[redacted private key]\nafter"
    );

    let openssh = format!(
        "{}\nb3BlbnNzaC1rZXktdjE=\n{}",
        pem_marker("BEGIN", "OPENSSH"),
        pem_marker("END", "OPENSSH"),
    );
    assert_eq!(redactor.apply(&openssh), "[redacted private key]");

    let generic = format!(
        "x {}\nMIIEvQIBADANBgkqhkiG9w0B\n{} y",
        pem_marker("BEGIN", ""),
        pem_marker("END", ""),
    );
    assert_eq!(redactor.apply(&generic), "x [redacted private key] y");

    let truncated = format!(
        "start\n{}\nMHcCAQEEI1234567890truncated",
        pem_marker("BEGIN", "EC"),
    );
    assert_eq!(redactor.apply(&truncated), "start\n[redacted private key]");
}

#[test]
fn redacts_github_tokens() {
    let redactor = Redactor::from_pairs(vec![]);
    let tokens = [
        ["ghp", "1234567890abcdef1234567890abcdef1234"].join("_"),
        ["gho", "1234567890abcdef1234567890abcdef1234"].join("_"),
        ["ghu", "1234567890abcdef1234567890abcdef1234"].join("_"),
        ["ghs", "1234567890abcdef1234567890abcdef1234"].join("_"),
        ["ghr", "1234567890abcdef1234567890abcdef1234"].join("_"),
        [
            "github",
            "pat",
            "11ABCDEFG0123456789012",
            "abcdefghijklmnopqrstuvwxyz0123456789",
        ]
        .join("_"),
    ];
    for tok in &tokens {
        let input = format!("token={tok} done");
        assert_eq!(
            redactor.apply(&input),
            "token=[redacted github token] done",
            "failed for {tok}"
        );
    }
}

#[test]
fn redacts_aws_access_key_ids_on_word_boundaries() {
    let redactor = Redactor::from_pairs(vec![]);
    let akia_example = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
    let asia_example = ["ASIA", "1234567890ABCDEF"].concat();
    assert_eq!(
        redactor.apply(&format!("id={akia_example} ok")),
        "id=[redacted aws key] ok"
    );
    assert_eq!(
        redactor.apply(&format!("temp {asia_example}!")),
        "temp [redacted aws key]!"
    );

    let non_matches = [
        format!("MY{akia_example}"),
        format!("{akia_example}9"),
        ["AKIA", "TEST", "SECRET", "12345"].join("_"),
        ["AKIA", "iosfodnn7example"].concat(),
        ["AKIA", "123456789012345"].concat(),
    ];
    for s in &non_matches {
        assert_eq!(redactor.apply(s), *s, "should not redact {s}");
    }
}

#[test]
fn redacts_provider_and_api_keys() {
    let redactor = Redactor::from_pairs(vec![]);
    let keys = [
        ["sk", "ant", "api03", "abcdefghijklmnopqrstuvwxyz012345"].join("-"),
        ["sk", "proj", "abcdefghijklmnopqrstuvwxyz012345"].join("-"),
        ["sk", "live", "51H7xYzAbCdEfGhIjKlMnOpQr"].join("_"),
        ["rk", "live", "51H7xYzAbCdEfGhIjKlMnOpQr"].join("_"),
        ["sk", "0123456789abcdefghij"].join("-"),
        ["AIza", "SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe"].concat(),
        [
            "xoxb",
            "123456789012",
            "1234567890123",
            "aBcDeFgHiJkLmNoPqRsTuVwX",
        ]
        .join("-"),
        ["xoxa", "123456789012", "abcdef123456"].join("-"),
        ["xoxp", "123456789012", "123456789012", "abcdef"].join("-"),
        ["xoxr", "123456789012", "abcdef123456"].join("-"),
        ["xoxs", "123456789012", "abcdef123456"].join("-"),
    ];
    for key in &keys {
        let input = format!("key=\"{key}\"");
        assert_eq!(
            redactor.apply(&input),
            "key=\"[redacted api key]\"",
            "failed for {key}"
        );
    }
}

#[test]
fn redacts_inline_url_passwords_preserving_scheme_user_and_host() {
    let redactor = Redactor::from_pairs(vec![]);
    assert_eq!(
        redactor.apply("connect postgres://alice:s3cr3tPass!@db.example.com:5432/app"),
        "connect postgres://alice:[redacted password]@db.example.com:5432/app"
    );
    assert_eq!(
        redactor.apply("https://deploy:tok_hidden_pw@git.internal/org/repo.git"),
        "https://deploy:[redacted password]@git.internal/org/repo.git"
    );
    assert_eq!(
        redactor.apply("redis://:mysecretredispass@127.0.0.1:6379/0"),
        "redis://:[redacted password]@127.0.0.1:6379/0"
    );
}

#[test]
fn redacts_authorization_bearer_headers_case_insensitively() {
    let redactor = Redactor::from_pairs(vec![]);
    assert_eq!(
        redactor.apply("Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig"),
        "Authorization: Bearer [redacted bearer token]"
    );
    assert_eq!(
        redactor.apply("authorization: bearer opaque_token_12345"),
        "authorization: bearer [redacted bearer token]"
    );
    assert_eq!(
        redactor.apply("curl -H \"AUTHORIZATION: Bearer 12345678\" https://api.example.com"),
        "curl -H \"AUTHORIZATION: Bearer [redacted bearer token]\" https://api.example.com"
    );
    assert_eq!(
        redactor.apply("Authorization: Bearer short77"),
        "Authorization: Bearer short77"
    );
    assert_eq!(
        redactor.apply("Authorization: Bearer <token>"),
        "Authorization: Bearer <token>"
    );
}

#[test]
fn preserves_non_secrets_and_existing_redaction_markers() {
    let redactor = Redactor::from_pairs(vec![]);
    let short_strings = format!(
        "short strings: {} {} {} {} {}",
        ["ghp", "short"].join("_"),
        ["sk", "short"].join("-"),
        ["sk", "1234567890123456789"].join("-"),
        ["AIza", "Short"].concat(),
        ["xoxb", "123"].join("-"),
    );
    let kebab_ids = format!(
        "kebab identifier {} and {}",
        ["disk", "0123456789abcdefghij"].join("-"),
        ["task", "0123456789abcdefghij"].join("-"),
    );
    let safe_samples = [
        "https://example.com/path?x=1&y=2",
        "https://alice@example.com/repo.git",
        "http://localhost:8080/api/v1/health",
        "https://example.com:8443/users/a@b.com",
        "commit 92b88e77fcceab5a0c36c5f86d3e94dd1290ead0",
        "uuid 550e8400-e29b-41d4-a716-446655440000",
        short_strings.as_str(),
        kebab_ids.as_str(),
        "already [redacted API_KEY] and [redacted bearer token] and [redacted]",
        "Authorization: Bearer [redacted API_KEY]",
        "Authorization: Bearer [redacted bearer token]",
        "Authorization: Bearer [redacted]",
        "postgres://alice:[redacted DB_PASS]@db.example.com:5432/app",
        "postgres://alice:[redacted password]@db.example.com:5432/app",
    ];
    for sample in safe_samples {
        assert_eq!(
            redactor.apply(sample),
            sample,
            "false positive on: {sample}"
        );
    }
}

#[test]
fn known_secret_label_takes_precedence_and_redaction_is_idempotent() {
    let known_gh = ["ghp", "1234567890abcdef1234567890abcdef1234"].join("_");
    let unknown_gh = ["ghp", "zzzzzzzzzz9876543210zzzzzzzzzz9876"].join("_");
    let redactor = Redactor::from_pairs(vec![("GH_TOKEN".into(), known_gh.clone())]);

    let input = format!("Authorization: Bearer {known_gh}\nother={unknown_gh}");
    let once = redactor.apply(&input);
    assert_eq!(
        once,
        "Authorization: Bearer [redacted GH_TOKEN]\nother=[redacted github token]"
    );
    assert_eq!(redactor.apply(&once), once);
}

#[test]
fn execute_redacts_unknown_secret_patterns_in_tool_results() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let unknown_key = ["ghp", "999988887777666655554444333322221111"].join("_");
    let unknown_url = "postgres://admin:supersecretpw@db.internal:5432/prod";
    let file_body = format!(
        "token={unknown_key}\ndb={unknown_url}\nhash=92b88e77fcceab5a0c36c5f86d3e94dd1290ead0\n"
    );
    std::fs::write(dir.path().join("notes.txt"), &file_body).unwrap();

    let out = blyte_agent::tools::execute(
        dir.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({ "path": "notes.txt" }),
    );
    assert!(!out.is_error, "read failed: {}", out.content);
    assert!(
        !out.content.contains(&unknown_key),
        "content: {}",
        out.content
    );
    assert!(
        !out.content.contains("supersecretpw"),
        "content: {}",
        out.content
    );
    assert!(
        out.content.contains("[redacted github token]"),
        "content: {}",
        out.content
    );
    assert!(
        out.content
            .contains("postgres://admin:[redacted password]@db.internal:5432/prod"),
        "content: {}",
        out.content
    );
    assert!(
        out.content
            .contains("92b88e77fcceab5a0c36c5f86d3e94dd1290ead0"),
        "commit hash should stay intact: {}",
        out.content
    );
}

#[test]
fn runner_redacts_unknown_secret_patterns_in_outgoing_requests_without_known_secrets() {
    let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = tempfile::tempdir().unwrap();
    let unknown_aws = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
    let unknown_bearer = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.unknown";
    let unknown_sk = ["sk", "ant", "api03", "abcdefghijklmnopqrstuvwxyz012345"].join("-");
    std::fs::write(
        dir.path().join("AGENTS.md"),
        format!("Header Authorization: Bearer {unknown_bearer}\n"),
    )
    .unwrap();
    std::fs::write(dir.path().join("leak.txt"), format!("aws={unknown_aws}\n")).unwrap();

    let provider = RecordingProvider {
        responses: Mutex::new(vec![
            Response {
                text: String::new(),
                tool_calls: vec![ToolCall {
                    id: "call-read".into(),
                    name: "read".into(),
                    arguments: json!({"path": "leak.txt"}),
                    signature: None,
                }],
                ..Default::default()
            },
            Response {
                text: "done".into(),
                ..Default::default()
            },
        ]),
        seen: Mutex::new(Vec::new()),
    };

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("inspect leak.txt", "true");
    state.runtime.conversation = Some(vec![Message::User(format!("key {unknown_sk}"))]);
    let (outcome, _report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);

    let seen = provider.seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert!(
        seen[0]
            .system
            .contains("Authorization: Bearer [redacted bearer token]"),
        "system: {}",
        seen[0].system
    );
    assert!(!seen[0].system.contains(unknown_bearer));

    let user_msg = seen[0].messages.iter().find_map(|m| match m {
        Message::User(s) if s.contains("[redacted api key]") => Some(s.as_str()),
        _ => None,
    });
    assert!(
        user_msg.is_some(),
        "expected redacted api key in messages: {:?}",
        seen[0].messages
    );
    assert!(
        !format!("{:?}", seen[0].messages).contains(&unknown_sk),
        "leaked unknown_sk"
    );

    let tool_res = seen[1]
        .messages
        .iter()
        .find_map(|m| match m {
            Message::ToolResult { id, content, .. } if id == "call-read" => Some(content.as_str()),
            _ => None,
        })
        .unwrap();
    assert!(
        tool_res.contains("[redacted aws key]"),
        "tool_res: {tool_res}"
    );
    assert!(!tool_res.contains(&unknown_aws));
}

fn test_b64(input: &[u8], url_safe: bool, pad: bool) -> String {
    let table: &[u8; 64] = if url_safe {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_"
    } else {
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"
    };
    let mut out = String::new();
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(table[((triple >> 18) & 0x3F) as usize] as char);
        out.push(table[((triple >> 12) & 0x3F) as usize] as char);
        if chunk.len() > 1 {
            out.push(table[((triple >> 6) & 0x3F) as usize] as char);
        } else if pad {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(table[(triple & 0x3F) as usize] as char);
        } else if pad {
            out.push('=');
        }
    }
    out
}

fn test_hex(input: &[u8], upper: bool) -> String {
    let mut out = String::with_capacity(input.len() * 2);
    for &b in input {
        if upper {
            out.push_str(&format!("{b:02X}"));
        } else {
            out.push_str(&format!("{b:02x}"));
        }
    }
    out
}

#[test]
fn redacts_known_secret_base64_base64url_and_hex_encodings() {
    let secret = "sec>>??secret1";
    let redactor = Redactor::from_pairs(vec![
        ("TEST_SECRET".into(), secret.into()),
        ("SHORT_VAL".into(), "1234567".into()),
    ]);

    let std_padded = test_b64(secret.as_bytes(), false, true);
    let std_unpadded = test_b64(secret.as_bytes(), false, false);
    let url_padded = test_b64(secret.as_bytes(), true, true);
    let url_unpadded = test_b64(secret.as_bytes(), true, false);
    let hex_lower = test_hex(secret.as_bytes(), false);
    let hex_upper = test_hex(secret.as_bytes(), true);
    let with_nl_b64 = test_b64(format!("{secret}\n").as_bytes(), false, true);

    assert!(std_padded.contains('+') || std_padded.contains('/'));
    assert!(std_padded.ends_with('='));
    assert!(url_padded.contains('-') || url_padded.contains('_'));
    assert_ne!(std_padded, url_padded);
    assert_ne!(std_padded, std_unpadded);
    assert_ne!(hex_lower, hex_upper);

    for encoded in [
        &std_padded,
        &std_unpadded,
        &url_padded,
        &url_unpadded,
        &hex_lower,
        &hex_upper,
        &with_nl_b64,
    ] {
        let input = format!("payload={encoded} ok");
        let out = redactor.apply(&input);
        assert_eq!(
            out, "payload=[redacted TEST_SECRET] ok",
            "failed for {encoded}"
        );
        assert!(!out.contains(encoded));
    }

    let short_b64 = test_b64(b"1234567", false, true);
    assert_eq!(redactor.apply(&short_b64), short_b64);
}

#[test]
fn redacts_unknown_encoded_high_confidence_secrets() {
    let redactor = Redactor::from_pairs(vec![]);

    let unknown_ant = ["sk", "ant", "api03", "abcdefghijklmnopqrstuvwxyz012345"].join("-");
    let unknown_slack = ["xoxp", "123456789012", "123456789012", "abcdef987654"].join("-");
    let unknown_gh = ["ghp", "1234567890abcdef1234567890abcdef1234"].join("_");
    let unknown_aws = ["AKIA", "IOSFODNN7EXAMPLE"].concat();
    let unknown_google = ["AIza", "SyDaGmWKa4JsXZ-HjGw7ISLn_3namBGewQe"].concat();
    let unknown_pem = [
        "-----BEGIN RSA PRIVATE KEY-----",
        "MIIEpAIBAAKCAQEA1234567890",
        "-----END RSA PRIVATE KEY-----",
    ]
    .join("\n");

    let ant_b64 = test_b64(unknown_ant.as_bytes(), false, true);
    let ant_b64_unpadded = test_b64(unknown_ant.as_bytes(), false, false);
    let ant_hex_lower = test_hex(unknown_ant.as_bytes(), false);
    let ant_hex_upper = test_hex(unknown_ant.as_bytes(), true);
    let slack_b64 = test_b64(unknown_slack.as_bytes(), false, true);
    let slack_hex = test_hex(unknown_slack.as_bytes(), false);
    let gh_b64 = test_b64(unknown_gh.as_bytes(), false, true);
    let aws_b64 = test_b64(unknown_aws.as_bytes(), false, true);
    let google_b64 = test_b64(unknown_google.as_bytes(), false, true);
    let pem_b64 = test_b64(unknown_pem.as_bytes(), false, true);
    let url_safe_secret = format!("q=?>>{unknown_ant}");
    let url_safe_b64 = test_b64(url_safe_secret.as_bytes(), true, false);
    assert!(url_safe_b64.contains('-') || url_safe_b64.contains('_'));

    for encoded in [
        &ant_b64,
        &ant_b64_unpadded,
        &ant_hex_lower,
        &ant_hex_upper,
        &slack_b64,
        &slack_hex,
        &gh_b64,
        &aws_b64,
        &google_b64,
        &pem_b64,
        &url_safe_b64,
    ] {
        let input = format!("blob={encoded};");
        let out = redactor.apply(&input);
        assert_eq!(
            out, "blob=[redacted encoded secret];",
            "failed for {encoded}"
        );
        assert!(!out.contains(encoded));
    }

    let hex_with_0x = format!("0x{ant_hex_lower}");
    assert_eq!(redactor.apply(&hex_with_0x), "[redacted encoded secret]");

    let split_b64 = format!("{}\n{}", &ant_b64[..28], &ant_b64[28..]);
    assert_eq!(
        redactor.apply(&format!("header\n{split_b64}\ndone")),
        "header\n[redacted encoded secret]\ndone"
    );

    let split_hex = format!("{}\\\n  {}", &slack_hex[..30], &slack_hex[30..]);
    assert_eq!(
        redactor.apply(&format!("HEX={split_hex}\nnext")),
        "HEX=[redacted encoded secret]\nnext"
    );

    let normal_b64 = test_b64(
        b"hello world, this is ordinary non-secret data!",
        false,
        true,
    );
    let normal_json_b64 = test_b64(br#"{"user":"alice","role":"viewer"}"#, false, true);
    assert_eq!(redactor.apply(&normal_b64), normal_b64);
    assert_eq!(redactor.apply(&normal_json_b64), normal_json_b64);
}

#[test]
fn redacts_line_split_known_and_unknown_secrets() {
    let known = "my_super_secret_token_987654";
    let redactor = Redactor::from_pairs(vec![("MY_TOKEN".into(), known.into())]);

    let known_nl = format!("val={}\n{}", &known[..12], &known[12..]);
    assert_eq!(redactor.apply(&known_nl), "val=[redacted MY_TOKEN]");

    let known_crlf_indent = format!("val={}\r\n    {}", &known[..10], &known[10..]);
    assert_eq!(
        redactor.apply(&known_crlf_indent),
        "val=[redacted MY_TOKEN]"
    );

    let known_bs = format!("val={}\\\n  {}", &known[..14], &known[14..]);
    assert_eq!(redactor.apply(&known_bs), "val=[redacted MY_TOKEN]");

    let known_b64 = test_b64(known.as_bytes(), false, true);
    let known_b64_split = format!("{}\n  {}", &known_b64[..16], &known_b64[16..]);
    assert_eq!(redactor.apply(&known_b64_split), "[redacted MY_TOKEN]");

    let empty_redactor = Redactor::from_pairs(vec![]);

    let split_sk_early = "Here is the key\nsk-ant-api03-abc\n  defghijklmnopqrstuvwxyz012345\ndone";
    assert_eq!(
        empty_redactor.apply(split_sk_early),
        "Here is the key\n[redacted api key]\ndone"
    );

    let split_sk_late = "sk-ant-api03-1234567890abcdef1234\n567890abcdef12345678\ndone";
    assert_eq!(
        empty_redactor.apply(split_sk_late),
        "[redacted api key]\ndone"
    );

    let split_sk_bs = "token=sk-ant-api03-1234567890\\\n  abcdefghij1234567890\nstatus=ok";
    assert_eq!(
        empty_redactor.apply(split_sk_bs),
        "token=[redacted api key]\nstatus=ok"
    );

    let split_xoxp = "xoxp-123456789012\r\n  -123456789012-abcdef\nnext_key=value";
    assert_eq!(
        empty_redactor.apply(split_xoxp),
        "[redacted api key]\nnext_key=value"
    );

    let split_ghp = "ghp_1234567890abcd\n  ef1234567890abcdef1234\nother=1";
    assert_eq!(
        empty_redactor.apply(split_ghp),
        "[redacted github token]\nother=1"
    );

    let split_aws = "AKIAIOSFOD\nNN7EXAMPLE\nHELLO";
    assert_eq!(empty_redactor.apply(split_aws), "[redacted aws key]\nHELLO");

    let split_aiza = "AIzaSyDaGmWKa4JsXZ\\\n  -HjGw7ISLn_3namBGewQe";
    assert_eq!(empty_redactor.apply(split_aiza), "[redacted api key]");

    let non_secret_disk = "disk-\n0123456789abcdefghij";
    assert_eq!(empty_redactor.apply(non_secret_disk), non_secret_disk);
}

#[test]
fn redacts_opaque_high_entropy_tokens_in_secret_assignment_contexts() {
    let redactor = Redactor::from_pairs(vec![]);
    let opaque1 = "aB9xK2mP7qR4vW8zL3nT6yC1dF5hJ0";
    let opaque2 = "mK9pL2vN8xQ4rT7wY1zB5cD3fG6hJ0";
    let opaque_hex = "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b";
    let opaque_pw = "Tr0ub4dor&3!xK9#mP2@qW7z";

    let cases = [
        (
            format!("API_SECRET={opaque1}"),
            "API_SECRET=[redacted secret]".to_string(),
        ),
        (
            format!(r#"{{"client_secret": "{opaque2}"}}"#),
            r#"{"client_secret": "[redacted secret]"}"#.to_string(),
        ),
        (
            format!(r#"api_key = "{opaque1}""#),
            r#"api_key = "[redacted secret]""#.to_string(),
        ),
        (
            format!("ACCESS_TOKEN: {opaque1}"),
            "ACCESS_TOKEN: [redacted secret]".to_string(),
        ),
        (
            format!("AUTH_TOKEN='{opaque_hex}'"),
            "AUTH_TOKEN='[redacted secret]'".to_string(),
        ),
        (
            format!("REFRESH_TOKEN={opaque1}"),
            "REFRESH_TOKEN=[redacted secret]".to_string(),
        ),
        (
            format!("PRIVATE_KEY={opaque2}"),
            "PRIVATE_KEY=[redacted secret]".to_string(),
        ),
        (
            format!("SECRET_KEY={opaque1}"),
            "SECRET_KEY=[redacted secret]".to_string(),
        ),
        (
            format!(r#"DB_PASSWORD="{opaque_pw}""#),
            r#"DB_PASSWORD="[redacted secret]""#.to_string(),
        ),
        (
            format!("BEARER_TOKEN={opaque1}"),
            "BEARER_TOKEN=[redacted secret]".to_string(),
        ),
        (
            format!(r#"const clientSecret = "{opaque2}";"#),
            r#"const clientSecret = "[redacted secret]";"#.to_string(),
        ),
        (
            format!("x-api-key: {opaque1}"),
            "x-api-key: [redacted secret]".to_string(),
        ),
        (
            format!(r#"let s = "API_SECRET={opaque1}";"#),
            r#"let s = "API_SECRET=[redacted secret]";"#.to_string(),
        ),
        (
            format!("Authorization: Bearer {opaque1}"),
            "Authorization: Bearer [redacted bearer token]".to_string(),
        ),
        (
            format!("Proxy-Authorization: Bearer {opaque2}"),
            "Proxy-Authorization: Bearer [redacted bearer token]".to_string(),
        ),
    ];

    for (input, expected) in cases {
        let out = redactor.apply(&input);
        assert_eq!(out, expected, "input: {input}");
        assert_eq!(redactor.apply(&out), out, "not idempotent for: {input}");
    }

    let req = Request {
        system: String::new(),
        messages: vec![Message::ToolCall {
            id: "c1".into(),
            name: "configure".into(),
            arguments: json!({
                "client_secret": opaque1,
                "normal_field": opaque2,
                "api_key": "your_api_key_here_123456"
            }),
            signature: None,
        }],
        tools: vec![],
        max_output_tokens: None,
        timeout: None,
    };
    let redacted_req = redactor.redact_request(&req);
    let Message::ToolCall { arguments, .. } = &redacted_req.messages[0] else {
        panic!("expected ToolCall");
    };
    assert_eq!(arguments["client_secret"], "[redacted secret]");
    assert_eq!(arguments["normal_field"], opaque2);
    assert_eq!(arguments["api_key"], "your_api_key_here_123456");
}

#[test]
fn does_not_redact_normal_code_hashes_uuids_paths_base64_or_placeholders() {
    let redactor = Redactor::from_pairs(vec![]);

    let rust_code = r#"
pub struct AuthConfig {
    api_key: EncryptedSecretProviderValue,
    client_secret: MyCustomSecretStringType,
}
fn load() {
    let api_key = get_v2_api_key_from_env;
    let access_token = loadOAuth2ClientSecretValue;
    let password = config.get_database_password_v2();
    let api_key_path = "/etc/secrets/api_key_prod_v2.txt";
    if api_key == "aB9xK2mP7qR4vW8zL3nT6yC1dF5hJ0" {
        return;
    }
}
"#;
    assert_eq!(redactor.apply(rust_code), rust_code);

    let ts_and_py_code = r#"
const apiKey = process.env.MY_PRODUCTION_API_KEY;
const apiKeyPath = "./certs/production_signing_key_v2.pem";
const client_secret: RefreshableOAuthClientSecret = fetch_oauth2_client_secret();
password = os.environ.get("DB_PASSWORD")
refresh_token = "this_is_a_normal_snake_case_identifier"
"#;
    assert_eq!(redactor.apply(ts_and_py_code), ts_and_py_code);

    let non_secrets = [
        "commit 92b88e77fcceab5a0c36c5f86d3e94dd1290ead0",
        "COMMIT_SHA=92b88e77fcceab5a0c36c5f86d3e94dd1290ead0",
        "tree 4b825dc642cb6eb9a060e54bf8d69288fbee4904",
        "550e8400-e29b-41d4-a716-446655440000",
        "API_KEY=550e8400-e29b-41d4-a716-446655440000",
        r#"{"client_secret": "550e8400-e29b-41d4-a716-446655440000"}"#,
        "PRIVATE_KEY=/home/alice/.ssh/id_ed25519_production_2025",
        "PRIVATE_KEY=./certs/production_signing_key_v2.pem",
        "AUTH_TOKEN=https://auth.example.com/oauth2/token/1234567890",
        "API_KEY=true",
        "API_KEY=false",
        "API_KEY=${PRODUCTION_API_KEY_VALUE_V2}",
        "API_KEY=your_api_key_here",
        "API_KEY=your_api_key_here_12345678",
        "API_KEY=example_token_1234567890",
        r#"{"api_secret": "example_token_1234567890"}"#,
        "API_SECRET=REDACTED",
        "API_SECRET=REDACTED_SECRET_VALUE_1234",
        "API_SECRET=EXAMPLE",
        "API_SECRET=EXAMPLE_SECRET_1234567890",
        "AUTH_TOKEN=test-token",
        "AUTH_TOKEN=test-token-1234567890abcdef",
        "CLIENT_SECRET=dummy_secret",
        "CLIENT_SECRET=dummy_secret_value_12345678",
        "PASSWORD=changeme",
        "PASSWORD=changeme_password_12345678",
        "Authorization: Bearer your_api_key_here",
        "Authorization: Bearer example_token_1234567890",
        "Authorization: Bearer REDACTED",
        "data=SGVsbG8sIHdvcmxkISBUaGlzIGlzIG9yZGluYXJ5IGJhc2U2NCBkYXRhLg==",
    ];

    for sample in non_secrets {
        assert_eq!(
            redactor.apply(sample),
            sample,
            "false positive on: {sample}"
        );
    }
}

#[test]
fn streaming_redactor_handles_encoded_line_split_and_assigned_opaque_secrets() {
    use blyte_agent::redact::StreamingRedactor;
    let secret = "streamed_secret_value_123456";
    let redactor = Redactor::from_pairs(vec![("STREAM_KEY".into(), secret.into())]);

    let encoded = test_b64(secret.as_bytes(), false, true);
    let mut enc_stream = StreamingRedactor::new(&redactor);
    let (d1, _) = enc_stream
        .push(&format!("b64={}", &encoded[..10]))
        .expect("prefix");
    assert_eq!(d1, "b64=");
    let (d2, full) = enc_stream
        .push(&format!("{} end", &encoded[10..]))
        .expect("rest");
    assert_eq!(d2, "[redacted STREAM_KEY] end");
    assert_eq!(full, "b64=[redacted STREAM_KEY] end");

    let mut split_stream = StreamingRedactor::new(&redactor);
    let (s1, _) = split_stream
        .push(&format!("val={}\n  ", &secret[..10]))
        .expect("prefix");
    assert_eq!(s1, "val=");
    let (s2, sfull) = split_stream
        .push(&format!("{} ok", &secret[10..]))
        .expect("rest");
    assert_eq!(s2, "[redacted STREAM_KEY] ok");
    assert_eq!(sfull, "val=[redacted STREAM_KEY] ok");

    let empty = Redactor::from_pairs(vec![]);
    let opaque = "aB9xK2mP7qR4vW8zL3nT6yC1dF5hJ0";
    let mut assign_stream = StreamingRedactor::new(&empty);
    let (a1, _) = assign_stream
        .push(&format!("API_SECRET={}", &opaque[..12]))
        .expect("prefix");
    assert_eq!(a1, "API_SECRET=");
    let (a2, afull) = assign_stream
        .push(&format!("{} done", &opaque[12..]))
        .expect("rest");
    assert_eq!(a2, "[redacted secret] done");
    assert_eq!(afull, "API_SECRET=[redacted secret] done");

    let mut proxy_stream = StreamingRedactor::new(&empty);
    let (p1, _) = proxy_stream
        .push(&format!("Proxy-Authorization: Bearer {}", &opaque[..5]))
        .expect("prefix");
    assert_eq!(p1, "Proxy-Authorization: Bearer ");
    let (p2, pfull) = proxy_stream
        .push(&format!("{} ok", &opaque[5..]))
        .expect("rest");
    assert_eq!(p2, "[redacted bearer token] ok");
    assert_eq!(
        pfull,
        "Proxy-Authorization: Bearer [redacted bearer token] ok"
    );

    let mut unknown_split_stream = StreamingRedactor::new(&empty);
    let (u1, _) = unknown_split_stream
        .push("key=sk-ant-api03-abc\n  ")
        .expect("prefix");
    assert_eq!(u1, "key=");
    let (u2, ufull) = unknown_split_stream
        .push("defghijklmnopqrstuvwxyz012345 done")
        .expect("rest");
    assert_eq!(u2, "[redacted api key] done");
    assert_eq!(ufull, "key=[redacted api key] done");
}
