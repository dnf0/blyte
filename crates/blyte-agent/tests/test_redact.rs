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
