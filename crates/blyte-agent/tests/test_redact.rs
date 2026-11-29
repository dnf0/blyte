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
    let secret = "sk-test-0123456789abcdef";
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
    let secret = "sk-test-0123456789abcdef";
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
