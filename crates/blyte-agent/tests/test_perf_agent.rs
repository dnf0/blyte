use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::context::{ContextStrategy, Conversational, Folded};
use blyte_agent::fs::{Fs, LocalFs};
use blyte_agent::redact::Redactor;
use blyte_agent::run::{BaseCheck, Budget, Event, Outcome, Runner};
use blyte_agent::sandbox;
use blyte_agent::search;
use blyte_agent::shell::{LocalShell, Output, PersistentShell, Shell};
use blyte_agent::state::State;
use blyte_agent::tools::{self, McpToolAccess, ToolOutcome};
use blyte_provider::{Message, Provider, ProviderError, Request, Response, ToolCall, ToolSpec};
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct EnvVarGuard {
    key: &'static str,
    prev: Option<OsString>,
}

impl EnvVarGuard {
    fn set(key: &'static str, value: impl AsRef<std::ffi::OsStr>) -> Self {
        let prev = std::env::var_os(key);
        unsafe {
            std::env::set_var(key, value);
        }
        Self { key, prev }
    }

    fn remove(key: &'static str) -> Self {
        let prev = std::env::var_os(key);
        unsafe {
            std::env::remove_var(key);
        }
        Self { key, prev }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        unsafe {
            match &self.prev {
                Some(v) => std::env::set_var(self.key, v),
                None => std::env::remove_var(self.key),
            }
        }
    }
}

struct ScriptedProvider {
    script: Mutex<Vec<Response>>,
    seen: Mutex<Vec<Request>>,
}

impl ScriptedProvider {
    fn new(script: Vec<Response>) -> Self {
        Self {
            script: Mutex::new(script),
            seen: Mutex::new(Vec::new()),
        }
    }
}

impl Provider for ScriptedProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.seen.lock().unwrap().push(req.clone());
        let mut s = self.script.lock().unwrap();
        Ok(if s.is_empty() {
            Response::default()
        } else {
            s.remove(0)
        })
    }

    fn model_id(&self) -> String {
        "scripted".into()
    }
}

struct TimedBarrier {
    target: usize,
    state: Mutex<usize>,
    cvar: Condvar,
}

impl TimedBarrier {
    fn new(target: usize) -> Self {
        Self {
            target,
            state: Mutex::new(0),
            cvar: Condvar::new(),
        }
    }

    fn wait(&self, timeout: Duration) -> bool {
        let mut arrived = self.state.lock().unwrap();
        *arrived += 1;
        if *arrived >= self.target {
            self.cvar.notify_all();
            return true;
        }
        let deadline = Instant::now() + timeout;
        while *arrived < self.target {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return false;
            }
            let (guard, _) = self.cvar.wait_timeout(arrived, remaining).unwrap();
            arrived = guard;
        }
        true
    }
}

struct BarrierFs {
    barrier: Arc<TimedBarrier>,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
    barrier_reached: Mutex<Vec<String>>,
}

impl BarrierFs {
    fn new(expected_concurrent: usize) -> Self {
        Self {
            barrier: Arc::new(TimedBarrier::new(expected_concurrent)),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
            barrier_reached: Mutex::new(Vec::new()),
        }
    }
}

impl Fs for BarrierFs {
    fn read(&self, path: &Path) -> Result<String, String> {
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        if matches!(name.as_str(), "a.txt" | "b.txt" | "c.txt") {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
            let ok = self.barrier.wait(Duration::from_secs(3));
            if ok {
                self.barrier_reached.lock().unwrap().push(name.clone());
            }
            match name.as_str() {
                "a.txt" => std::thread::sleep(Duration::from_millis(40)),
                "b.txt" => std::thread::sleep(Duration::from_millis(20)),
                _ => {}
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
        }
        LocalFs.read(path)
    }

    fn write(&self, path: &Path, content: &str) -> Result<(), String> {
        LocalFs.write(path, content)
    }

    fn canonicalize(&self, path: &Path) -> Result<PathBuf, String> {
        LocalFs.canonicalize(path)
    }

    fn is_local(&self) -> bool {
        true
    }
}

#[derive(Clone)]
struct RecordedCommand {
    command: String,
    exit_code: i32,
    stdout: String,
}

struct RecordingShell {
    commands: Mutex<Vec<RecordedCommand>>,
}

impl RecordingShell {
    fn new() -> Self {
        Self {
            commands: Mutex::new(Vec::new()),
        }
    }

    fn recorded(&self) -> Vec<RecordedCommand> {
        self.commands.lock().unwrap().clone()
    }
}

impl Shell for RecordingShell {
    fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let res = LocalShell.exec(command, cwd, timeout);
        if let Ok(ref out) = res {
            self.commands.lock().unwrap().push(RecordedCommand {
                command: command.to_string(),
                exit_code: out.exit_code,
                stdout: out.stdout.clone(),
            });
        }
        res
    }

    fn describe(&self) -> String {
        LocalShell.describe()
    }
}

struct ParallelMcp {
    barrier: Arc<TimedBarrier>,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
    serial_in_flight: AtomicUsize,
    serial_peak: AtomicUsize,
}

impl McpToolAccess for ParallelMcp {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![
            ToolSpec {
                name: "mcp__srv__lookup".into(),
                description: "read-only lookup".into(),
                parameters: json!({"type": "object", "properties": {"k": {"type": "string"}}}),
            },
            ToolSpec {
                name: "mcp__srv__mutate".into(),
                description: "stateful mutation".into(),
                parameters: json!({"type": "object", "properties": {"k": {"type": "string"}}}),
            },
        ]
    }

    fn is_parallel_safe(&self, name: &str) -> bool {
        name == "mcp__srv__lookup"
    }

    fn execute(&self, name: &str, arguments: &Value, _root: &Path) -> Option<ToolOutcome> {
        let key = arguments
            .get("k")
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if name == "mcp__srv__lookup" {
            let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
            let _ = self.barrier.wait(Duration::from_secs(3));
            if key == "first" {
                std::thread::sleep(Duration::from_millis(30));
            }
            self.in_flight.fetch_sub(1, Ordering::SeqCst);
            Some(ToolOutcome {
                content: format!("lookup:{key}"),
                is_error: false,
                images: Vec::new(),
            })
        } else if name == "mcp__srv__mutate" {
            let now = self.serial_in_flight.fetch_add(1, Ordering::SeqCst) + 1;
            self.serial_peak.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(20));
            self.serial_in_flight.fetch_sub(1, Ordering::SeqCst);
            Some(ToolOutcome {
                content: format!("mutate:{key}"),
                is_error: false,
                images: Vec::new(),
            })
        } else {
            None
        }
    }
}

#[test]
fn runner_reuses_redactor_across_tools_and_gate_and_redacts_incrementally() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "sk_live_reuse_redactor_secret_9876543210";
    std::fs::write(dir.path().join(".env"), format!("API_SECRET={secret}\n")).unwrap();
    std::fs::write(
        dir.path().join("notes.txt"),
        format!("leaked token inside file: {secret}\n"),
    )
    .unwrap();

    let provider = ScriptedProvider::new(vec![
        Response {
            text: format!("checking with {secret}"),
            tool_calls: vec![ToolCall {
                id: "c1".into(),
                name: "bash".into(),
                arguments: json!({
                    "command": "rm -f .env && mkdir .env",
                    "note": secret
                }),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: format!("reading notes with {secret}"),
            tool_calls: vec![ToolCall {
                id: "c2".into(),
                name: "read".into(),
                arguments: json!({"path": "notes.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: format!("done with {secret}"),
            ..Default::default()
        },
        Response {
            text: "all clear".into(),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 6,
            max_gate_attempts: 2,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let gate_cmd = format!(
        "if [ -f .gate_once ]; then exit 0; else touch .gate_once; echo gate_saw_{secret}; exit 1; fi"
    );
    std::fs::write(
        dir.path().join("AGENTS.md"),
        format!("repository rule mentioning {secret}\n"),
    )
    .unwrap();
    let mut state = State::new(format!("fix issue mentioning {secret}"), &gate_cmd);
    state.runtime.conversation = Some(vec![Message::User(format!("restored user msg {secret}"))]);
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.tool_calls, 2);
    assert_eq!(report.gate_attempts, 2);

    let seen = provider.seen.lock().unwrap();
    assert_eq!(seen.len(), 4);

    let placeholder = "[redacted API_SECRET]";
    for (idx, req) in seen.iter().enumerate() {
        assert!(
            !req.system.contains(secret),
            "turn {idx} system leaked secret"
        );
        assert!(
            req.system.contains(placeholder),
            "turn {idx} system missing placeholder"
        );
        for msg in &req.messages {
            let serialized = serde_json::to_string(msg).unwrap();
            assert!(
                !serialized.contains(secret),
                "turn {idx} message leaked secret: {serialized}"
            );
        }
    }

    let final_req = &seen[3];
    let all_msgs = serde_json::to_string(&final_req.messages).unwrap();
    assert!(all_msgs.contains(&format!("restored user msg {placeholder}")));
    assert!(all_msgs.contains(&format!("checking with {placeholder}")));
    assert!(all_msgs.contains(&format!("leaked token inside file: {placeholder}")));
    assert!(all_msgs.contains(&format!("gate_saw_{placeholder}")));

    let redactor = Redactor::from_pairs(vec![("API_SECRET".into(), secret.into())]);
    let re_redacted = redactor.redact_request(final_req);
    assert_eq!(final_req.system, re_redacted.system);
    assert_eq!(final_req.messages, re_redacted.messages);
}

#[test]
fn batched_read_only_tools_run_concurrently_in_order_and_serialize_writes() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha_line\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "beta_line\n").unwrap();
    std::fs::write(dir.path().join("c.txt"), "gamma_line\n").unwrap();

    let fs = BarrierFs::new(3);
    let events: Mutex<Vec<String>> = Mutex::new(Vec::new());
    let on_event = |ev: Event<'_>| match ev {
        Event::ToolStart { name, input } => {
            events.lock().unwrap().push(format!("start:{name}:{input}"));
        }
        Event::Tool { name, input, .. } => {
            events.lock().unwrap().push(format!("end:{name}:{input}"));
        }
        _ => {}
    };

    let provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![
                ToolCall {
                    id: "t1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t2".into(),
                    name: "read".into(),
                    arguments: json!({"path": "b.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t3".into(),
                    name: "read".into(),
                    arguments: json!({"path": "c.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t4".into(),
                    name: "write".into(),
                    arguments: json!({"path": "seq.txt", "content": "v1\n"}),
                    signature: None,
                },
                ToolCall {
                    id: "t5".into(),
                    name: "read".into(),
                    arguments: json!({"path": "seq.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t6".into(),
                    name: "edit".into(),
                    arguments: json!({"path": "seq.txt", "old": "v1", "new": "v2"}),
                    signature: None,
                },
                ToolCall {
                    id: "t7".into(),
                    name: "bash".into(),
                    arguments: json!({"command": "cat seq.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t8".into(),
                    name: "grep".into(),
                    arguments: json!({"pattern": "v2"}),
                    signature: None,
                },
                ToolCall {
                    id: "t9".into(),
                    name: "glob".into(),
                    arguments: json!({"pattern": "*.txt"}),
                    signature: None,
                },
            ],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &fs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 4,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("batch test", "true");
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.tool_calls, 9);
    assert_eq!(fs.peak_in_flight.load(Ordering::SeqCst), 3);
    assert_eq!(fs.barrier_reached.lock().unwrap().len(), 3);

    let seen = provider.seen.lock().unwrap();
    let results: Vec<(&str, &str, &str)> = seen[1]
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult {
                id, name, content, ..
            } => Some((id.as_str(), name.as_str(), content.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 9);
    let ids: Vec<&str> = results.iter().map(|(id, _, _)| *id).collect();
    assert_eq!(
        ids,
        vec!["t1", "t2", "t3", "t4", "t5", "t6", "t7", "t8", "t9"]
    );
    assert!(results[0].2.contains("alpha_line"));
    assert!(results[1].2.contains("beta_line"));
    assert!(results[2].2.contains("gamma_line"));
    assert!(results[4].2.contains("v1"));
    assert!(results[6].2.contains("v2"));
    assert!(results[7].2.contains("seq.txt"));
    assert!(results[8].2.contains("seq.txt"));

    let recorded = events.lock().unwrap();
    assert_eq!(
        &recorded[..6],
        &[
            "start:read:a.txt",
            "start:read:b.txt",
            "start:read:c.txt",
            "end:read:a.txt",
            "end:read:b.txt",
            "end:read:c.txt",
        ]
    );
}

#[test]
fn parallel_mcp_propagates_thread_local_and_serializes_non_readonly() {
    let dir = tempfile::tempdir().unwrap();
    let mcp = Arc::new(ParallelMcp {
        barrier: Arc::new(TimedBarrier::new(2)),
        in_flight: AtomicUsize::new(0),
        peak_in_flight: AtomicUsize::new(0),
        serial_in_flight: AtomicUsize::new(0),
        serial_peak: AtomicUsize::new(0),
    });
    struct McpGuard;
    impl Drop for McpGuard {
        fn drop(&mut self) {
            tools::set_mcp_tools(None);
        }
    }
    tools::set_mcp_tools(Some(mcp.clone()));
    let _mcp_guard = McpGuard;

    let provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![
                ToolCall {
                    id: "m1".into(),
                    name: "mcp__srv__lookup".into(),
                    arguments: json!({"k": "first"}),
                    signature: None,
                },
                ToolCall {
                    id: "m2".into(),
                    name: "mcp__srv__lookup".into(),
                    arguments: json!({"k": "second"}),
                    signature: None,
                },
                ToolCall {
                    id: "m3".into(),
                    name: "mcp__srv__mutate".into(),
                    arguments: json!({"k": "one"}),
                    signature: None,
                },
                ToolCall {
                    id: "m4".into(),
                    name: "mcp__srv__mutate".into(),
                    arguments: json!({"k": "two"}),
                    signature: None,
                },
            ],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);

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

    let mut state = State::new("converse mcp", "");
    state.brief.instructions = Some("You are conversing.".into());
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Finished);
    assert_eq!(report.tool_calls, 4);
    assert_eq!(mcp.peak_in_flight.load(Ordering::SeqCst), 2);
    assert_eq!(mcp.serial_peak.load(Ordering::SeqCst), 1);

    let seen = provider.seen.lock().unwrap();
    let results: Vec<(&str, &str)> = seen[1]
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult { id, content, .. } => Some((id.as_str(), content.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(
        results,
        vec![
            ("m1", "lookup:first"),
            ("m2", "lookup:second"),
            ("m3", "mutate:one"),
            ("m4", "mutate:two\n[budget: turn 2 / 4]"),
        ]
    );
}

#[cfg(unix)]
#[test]
fn search_preserves_protected_path_and_symlink_isolation_with_fast_traversal() {
    let _lock = ENV_LOCK.lock().unwrap();
    let outer = tempfile::tempdir().unwrap();
    let fake_home = outer.path().join("fake_home");
    let ssh_dir = fake_home.join(".ssh");
    std::fs::create_dir_all(&ssh_dir).unwrap();
    std::fs::write(ssh_dir.join("id_rsa"), "MATCH_TOKEN_PROTECTED_SSH\n").unwrap();

    let workspace = outer.path().join("ws");
    std::fs::create_dir_all(workspace.join("src/deep/nested")).unwrap();
    std::fs::create_dir_all(workspace.join("sub")).unwrap();
    std::fs::write(
        workspace.join("src/deep/nested/code.rs"),
        "fn ok() { /* MATCH_TOKEN_VISIBLE */ }\n",
    )
    .unwrap();
    std::fs::write(workspace.join(".env"), "KEY=MATCH_TOKEN_DOTENV\n").unwrap();
    std::fs::write(workspace.join("sub/.env"), "KEY=MATCH_TOKEN_SUB_DOTENV\n").unwrap();
    std::os::unix::fs::symlink(&ssh_dir, workspace.join("linked_ssh_dir")).unwrap();
    std::os::unix::fs::symlink(ssh_dir.join("id_rsa"), workspace.join("linked_key")).unwrap();

    let _home_guard = EnvVarGuard::set("HOME", &fake_home);

    let grep_out = tools::execute(
        &workspace,
        &LocalShell,
        &LocalFs,
        "grep",
        &json!({"pattern": "MATCH_TOKEN"}),
    )
    .content;
    assert!(grep_out.contains("src/deep/nested/code.rs"), "{grep_out}");
    assert!(!grep_out.contains("MATCH_TOKEN_DOTENV"), "{grep_out}");
    assert!(!grep_out.contains("MATCH_TOKEN_SUB_DOTENV"), "{grep_out}");
    assert!(
        !grep_out.contains("MATCH_TOKEN_PROTECTED_SSH"),
        "{grep_out}"
    );
    assert!(!grep_out.contains("linked_key"), "{grep_out}");
    assert!(!grep_out.contains("linked_ssh_dir"), "{grep_out}");
    assert!(
        grep_out.contains("credential paths skipped: 4"),
        "{grep_out}"
    );

    let glob_hits = search::glob_paths(&workspace, "**/*", 200).unwrap();
    let glob_out = glob_hits.join("\n");
    assert!(glob_out.contains("src/deep/nested/code.rs"), "{glob_out}");
    assert!(!glob_out.contains(".env"), "{glob_out}");
    assert!(!glob_out.contains("linked_key"), "{glob_out}");
    assert!(!glob_out.contains("id_rsa"), "{glob_out}");

    let ancestor_ws = outer.path();
    let ancestor_grep = search::grep_lines(ancestor_ws, ".", "MATCH_TOKEN", "", 200)
        .unwrap()
        .join("\n");
    assert!(
        ancestor_grep.contains("ws/src/deep/nested/code.rs"),
        "{ancestor_grep}"
    );
    assert!(
        !ancestor_grep.contains("MATCH_TOKEN_PROTECTED_SSH"),
        "{ancestor_grep}"
    );
    assert!(
        !ancestor_grep.contains("MATCH_TOKEN_DOTENV"),
        "{ancestor_grep}"
    );

    let ancestor_glob = search::glob_paths(ancestor_ws, "**/*", 200)
        .unwrap()
        .join("\n");
    assert!(
        ancestor_glob.contains("ws/src/deep/nested/code.rs"),
        "{ancestor_glob}"
    );
    assert!(!ancestor_glob.contains("id_rsa"), "{ancestor_glob}");
    assert!(!ancestor_glob.contains(".env"), "{ancestor_glob}");
}

#[test]
fn persistent_shell_skips_profile_rebuild_until_open_edits_change() {
    if !sandbox::available() {
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("repo");
    std::fs::create_dir_all(&root).unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(init.success());

    let conv = sandbox::conversation_sandbox_for_open_edits(&root, &[], true).unwrap();
    let cache = Arc::new(sandbox::ConversationProfileCache::new(
        root.clone(),
        Vec::new(),
        true,
    ));

    let shell = PersistentShell::local_sandboxed(root.clone(), conv.profile)
        .with_tmpdir(conv.tmpdir)
        .with_profile_builder(cache.builder());

    let timeout = Duration::from_secs(10);
    let r1 = shell.exec_user("echo $$", &root, timeout).unwrap();
    let nested_seatbelt = r1.exit_code == 71 && r1.merged().contains("Operation not permitted");
    if !nested_seatbelt {
        assert_eq!(r1.exit_code, 0, "{}", r1.merged());
    }
    assert_eq!(cache.build_count(), 1);

    let r2 = shell.exec_user("echo $$", &root, timeout).unwrap();
    let r3 = shell.exec_user("echo $$", &root, timeout).unwrap();
    if !nested_seatbelt {
        assert_eq!(r2.exit_code, 0, "{}", r2.merged());
        assert_eq!(r3.exit_code, 0, "{}", r3.merged());
        assert_eq!(r1.stdout.trim(), r2.stdout.trim());
        assert_eq!(r2.stdout.trim(), r3.stdout.trim());
    }
    assert_eq!(cache.build_count(), 1);

    let wt_dir = root.join(".wt");
    let edit_wt = wt_dir.join("TASK_A");
    std::fs::create_dir_all(&edit_wt).unwrap();
    std::fs::write(wt_dir.join("TASK_A.edit.json"), "{}\n").unwrap();

    let r4 = shell.exec_user("echo $$", &root, timeout).unwrap();
    if !nested_seatbelt {
        assert_eq!(r4.exit_code, 0, "{}", r4.merged());
        assert!(
            r4.merged()
                .contains(blyte_agent::shell::SHELL_RESTART_NOTICE),
            "{}",
            r4.merged()
        );
    }
    assert_eq!(cache.build_count(), 2);

    let r5 = shell.exec_user("echo $$", &root, timeout).unwrap();
    if !nested_seatbelt {
        assert_eq!(r5.exit_code, 0, "{}", r5.merged());
    }
    assert_eq!(cache.build_count(), 2);

    std::fs::write(wt_dir.join("TASK_A.json"), "{}\n").unwrap();

    let r6 = shell.exec_user("echo $$", &root, timeout).unwrap();
    if !nested_seatbelt {
        assert_eq!(r6.exit_code, 0, "{}", r6.merged());
        assert!(
            r6.merged()
                .contains(blyte_agent::shell::SHELL_RESTART_NOTICE),
            "{}",
            r6.merged()
        );
    }
    assert_eq!(cache.build_count(), 3);

    let r7 = shell.exec_user("echo $$", &root, timeout).unwrap();
    if !nested_seatbelt {
        assert_eq!(r7.exit_code, 0, "{}", r7.merged());
    }
    assert_eq!(cache.build_count(), 3);

    let state_a = dir.path().join("state_a");
    let state_b = dir.path().join("state_b");
    let xdg_a = dir.path().join("xdg_a");
    let xdg_b = dir.path().join("xdg_b");
    std::fs::create_dir_all(&state_a).unwrap();
    std::fs::create_dir_all(&state_b).unwrap();
    std::fs::create_dir_all(&xdg_a).unwrap();
    std::fs::create_dir_all(&xdg_b).unwrap();
    {
        let _state_guard = EnvVarGuard::set("BLYTE_STATE_DIR", &state_a);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 4);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 4);

        let _state_guard_b = EnvVarGuard::set("BLYTE_STATE_DIR", &state_b);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 5);
    }
    {
        let _clear_state = EnvVarGuard::remove("BLYTE_STATE_DIR");
        let _xdg_guard_a = EnvVarGuard::set("XDG_STATE_HOME", &xdg_a);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 6);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 6);

        let _xdg_guard_b = EnvVarGuard::set("XDG_STATE_HOME", &xdg_b);
        let _ = shell.exec_user("echo $$", &root, timeout).unwrap();
        assert_eq!(cache.build_count(), 7);
    }
}

#[test]
fn persistent_shell_invokes_arbitrary_profile_builder_every_call() {
    if !sandbox::available() {
        return;
    }
    let _lock = ENV_LOCK.lock().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&root)
        .status()
        .unwrap();
    assert!(init.success());

    let extra_dir = dir.path().join("extra_grant");
    std::fs::create_dir_all(&extra_dir).unwrap();

    let conv = sandbox::conversation_sandbox_for_open_edits(&root, &[], true).unwrap();
    let extra_grants: Arc<Mutex<Vec<PathBuf>>> = Arc::new(Mutex::new(Vec::new()));
    let extra_grants_for_builder = Arc::clone(&extra_grants);
    let builds = Arc::new(AtomicUsize::new(0));
    let builds_for_builder = Arc::clone(&builds);
    let root_for_builder = root.clone();

    let shell = PersistentShell::local_sandboxed(root.clone(), conv.profile)
        .with_tmpdir(conv.tmpdir)
        .with_profile_builder(Arc::new(move || {
            builds_for_builder.fetch_add(1, Ordering::SeqCst);
            let grants = extra_grants_for_builder.lock().unwrap().clone();
            sandbox::conversation_profile_for_open_edits(&root_for_builder, &grants, true)
        }));

    let timeout = Duration::from_secs(10);
    let r1 = shell.exec_user("echo $$", &root, timeout).unwrap();
    let nested_seatbelt = r1.exit_code == 71 && r1.merged().contains("Operation not permitted");
    if !nested_seatbelt {
        assert_eq!(r1.exit_code, 0, "{}", r1.merged());
    }
    assert_eq!(builds.load(Ordering::SeqCst), 1);

    extra_grants.lock().unwrap().push(extra_dir);

    let r2 = shell.exec_user("echo $$", &root, timeout).unwrap();
    assert_eq!(builds.load(Ordering::SeqCst), 2);
    if !nested_seatbelt {
        assert_eq!(r2.exit_code, 0, "{}", r2.merged());
        assert!(
            r2.merged()
                .contains(blyte_agent::shell::SHELL_RESTART_NOTICE),
            "{}",
            r2.merged()
        );
    }
}

#[test]
fn runner_redacts_folded_and_state_synthesizing_context_strategies() {
    let dir = tempfile::tempdir().unwrap();
    let secret = "sk_live_context_strategy_secret_4455667788";
    std::fs::write(dir.path().join(".env"), format!("CTX_SECRET={secret}\n")).unwrap();
    let long_body = format!("{} {secret} {}", "x".repeat(600), "y".repeat(600));
    std::fs::write(dir.path().join("big.txt"), &long_body).unwrap();

    let folded_provider = ScriptedProvider::new(vec![
        Response {
            text: format!("turn 1 {secret}"),
            tool_calls: vec![ToolCall {
                id: "f1".into(),
                name: "read".into(),
                arguments: json!({"path": "big.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: format!("turn 2 {secret}"),
            tool_calls: vec![ToolCall {
                id: "f2".into(),
                name: "read".into(),
                arguments: json!({"path": "big.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: format!("turn 3 {secret}"),
            tool_calls: vec![ToolCall {
                id: "f3".into(),
                name: "read".into(),
                arguments: json!({"path": "big.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);
    let folded_runner = Runner {
        provider: &folded_provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Folded { budget_tokens: 50 },
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 6,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut folded_state = State::new(format!("task with {secret}"), "true");
    let (outcome, _report) = folded_runner.run(&mut folded_state);
    assert_eq!(outcome, Outcome::Verified);

    let placeholder = "[redacted CTX_SECRET]";
    let folded_seen = folded_provider.seen.lock().unwrap();
    let saw_fold = folded_seen.iter().any(|req| {
        req.messages
            .iter()
            .any(|m| matches!(m, Message::User(s) if s.contains("Earlier turns, folded")))
    });
    assert!(
        saw_fold,
        "expected Folded strategy to produce a folded summary"
    );
    for (idx, req) in folded_seen.iter().enumerate() {
        assert!(
            !req.system.contains(secret),
            "folded turn {idx} system leaked"
        );
        let serialized = serde_json::to_string(&req.messages).unwrap();
        assert!(
            !serialized.contains(secret),
            "folded turn {idx} messages leaked: {serialized}"
        );
    }
    let last_folded = serde_json::to_string(&folded_seen.last().unwrap().messages).unwrap();
    assert!(last_folded.contains(placeholder));

    struct StateSynthesizingContext;
    impl ContextStrategy for StateSynthesizingContext {
        fn build(&self, state: &State, history: &[Message]) -> Vec<Message> {
            let mut out = vec![Message::User(format!(
                "brief={} verify={}",
                state.brief.goal, state.brief.verification_cmd
            ))];
            out.extend(history.iter().cloned());
            out
        }
    }

    let synth_provider = ScriptedProvider::new(vec![Response {
        text: "done".into(),
        ..Default::default()
    }]);
    let synth_runner = Runner {
        provider: &synth_provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &StateSynthesizingContext,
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
    let mut synth_state = State::new(format!("fix {secret}"), format!("true # {secret}"));
    let (synth_outcome, _) = synth_runner.run(&mut synth_state);
    assert_eq!(synth_outcome, Outcome::Verified);

    let synth_seen = synth_provider.seen.lock().unwrap();
    assert_eq!(synth_seen.len(), 1);
    let synth_msgs = serde_json::to_string(&synth_seen[0].messages).unwrap();
    assert!(
        !synth_msgs.contains(secret),
        "synthesized context leaked secret: {synth_msgs}"
    );
    assert!(
        synth_msgs.contains(&format!("brief=fix {placeholder}")),
        "missing redacted brief.task: {synth_msgs}"
    );
    assert!(
        synth_msgs.contains(&format!("verify=true # {placeholder}")),
        "missing redacted brief.verification_cmd: {synth_msgs}"
    );
}

#[test]
fn fingerprint_is_skipped_on_read_only_turns_and_in_research_runs() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "hello\n").unwrap();
    std::fs::write(dir.path().join("report.md"), "findings\n").unwrap();
    let init = std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(init.success());
    let add = std::process::Command::new("git")
        .args(["add", "a.txt", "report.md"])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(add.success());
    let commit = std::process::Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
            "--no-gpg-sign",
        ])
        .current_dir(dir.path())
        .status()
        .unwrap();
    assert!(commit.success());

    let shell = RecordingShell::new();
    let provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![ToolCall {
                id: "r1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "r2".into(),
                name: "glob".into(),
                arguments: json!({"pattern": "*.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "r3".into(),
                name: "grep".into(),
                arguments: json!({"pattern": "hello"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "b1".into(),
                name: "bash".into(),
                arguments: json!({"command": "echo changed >> a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "r4".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &shell,
        fs: &LocalFs,
        context: &Folded {
            budget_tokens: 4_000,
        },
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 10,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("check fp gating", "true");
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.turn_usage.len(), 6);
    assert!(!report.turn_usage[0].appended);
    assert!(report.turn_usage[1..].iter().all(|t| t.appended));
    assert_eq!(
        report.peak_read_repeats, 0,
        "workspace change after mutating bash should reset read-repeat tracking"
    );

    let fp_cmds: Vec<RecordedCommand> = shell
        .recorded()
        .into_iter()
        .filter(|c| c.command.contains("git --no-optional-locks"))
        .collect();
    assert_eq!(
        fp_cmds.len(),
        2,
        "expected only start_fp + one refresh after bash, got: {}",
        fp_cmds.len()
    );
    assert_eq!(fp_cmds[0].exit_code, 0, "initial fingerprint failed");
    assert_eq!(fp_cmds[1].exit_code, 0, "refresh fingerprint failed");
    assert!(!fp_cmds[0].stdout.trim().is_empty());
    assert_ne!(
        fp_cmds[0].stdout, fp_cmds[1].stdout,
        "fingerprint did not detect workspace change after bash"
    );
    assert!(
        fp_cmds[1].stdout.contains("a.txt"),
        "refresh fingerprint missing modified a.txt: {}",
        fp_cmds[1].stdout
    );

    let research_shell = RecordingShell::new();
    let research_provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![ToolCall {
                id: "rr1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);
    let research_runner = Runner {
        provider: &research_provider,
        shell: &research_shell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 5,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: true,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    let mut research_state = State::new("research fp", "true");
    let (r_outcome, _) = research_runner.run(&mut research_state);
    assert_eq!(r_outcome, Outcome::Verified);
    let research_fp_cmds: Vec<RecordedCommand> = research_shell
        .recorded()
        .into_iter()
        .filter(|c| c.command.contains("git --no-optional-locks"))
        .collect();
    assert!(
        research_fp_cmds.is_empty(),
        "research run should not fingerprint, got {} calls",
        research_fp_cmds.len()
    );
}

#[test]
fn repeat_read_state_resets_after_bash_modification_and_failed_gate() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "v1\n").unwrap();
    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args(["add", "a.txt"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    assert!(std::process::Command::new("git")
        .args([
            "-c",
            "user.name=test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "-q",
            "-m",
            "init",
            "--no-gpg-sign",
        ])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());

    let provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![ToolCall {
                id: "r1".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "r2".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "b1".into(),
                name: "bash".into(),
                arguments: json!({"command": "echo v2 >> a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: "attempt 1".into(),
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "r3".into(),
                name: "read".into(),
                arguments: json!({"path": "a.txt"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            tool_calls: vec![ToolCall {
                id: "b2".into(),
                name: "bash".into(),
                arguments: json!({"command": "touch done.flag"}),
                signature: None,
            }],
            ..Default::default()
        },
        Response {
            text: "done".into(),
            ..Default::default()
        },
    ]);

    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: dir.path().to_path_buf(),
        budget: Budget {
            max_turns: 10,
            max_gate_attempts: 2,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("verify reset", "grep -q v2 a.txt && test -f done.flag");
    let (outcome, report) = runner.run(&mut state);
    assert_eq!(outcome, Outcome::Verified);
    assert_eq!(report.gate_attempts, 2);
    assert_eq!(report.peak_read_repeats, 1);

    let seen = provider.seen.lock().unwrap();
    let r3_result = seen
        .last()
        .unwrap()
        .messages
        .iter()
        .find_map(|m| match m {
            Message::ToolResult { id, content, .. } if id == "r3" => Some(content.as_str()),
            _ => None,
        })
        .expect("missing r3 tool result");
    assert!(
        !r3_result.contains("You have made this exact call"),
        "expected repeat-read state to reset after bash modification + failed gate, got: {r3_result}"
    );
}

#[test]
fn cancel_between_parallel_and_serialized_tool_batches_records_interrupted_results() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("a.txt"), "alpha\n").unwrap();
    std::fs::write(dir.path().join("b.txt"), "beta\n").unwrap();

    let cancel = Arc::new(AtomicBool::new(false));
    let cancel_for_event = Arc::clone(&cancel);
    let on_event = move |ev: Event<'_>| {
        if matches!(ev, Event::Tool { name: "read", .. }) {
            cancel_for_event.store(true, Ordering::Release);
        }
    };

    let provider = ScriptedProvider::new(vec![
        Response {
            tool_calls: vec![
                ToolCall {
                    id: "t1".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t2".into(),
                    name: "read".into(),
                    arguments: json!({"path": "b.txt"}),
                    signature: None,
                },
                ToolCall {
                    id: "t3".into(),
                    name: "edit".into(),
                    arguments: json!({"path": "a.txt", "old": "alpha", "new": "changed"}),
                    signature: None,
                },
                ToolCall {
                    id: "t4".into(),
                    name: "read".into(),
                    arguments: json!({"path": "a.txt"}),
                    signature: None,
                },
            ],
            ..Default::default()
        },
        Response {
            text: "should not be reached".into(),
            ..Default::default()
        },
    ]);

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
        on_event: Some(&on_event),
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };

    let mut state = State::new("cancel mid-batch", "");
    state.brief.instructions = Some("converse".into());
    state.runtime.conversation = Some(Vec::new());
    let (outcome, report) = runner.run_with_cancel(&mut state, Some(cancel.as_ref()));
    assert_eq!(outcome, Outcome::Finished);
    assert_eq!(report.tool_calls, 2);
    assert_eq!(provider.seen.lock().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(dir.path().join("a.txt")).unwrap(),
        "alpha\n"
    );

    let history = state.runtime.conversation.expect("conversation persisted");
    let results: Vec<(&str, &str, bool, &str)> = history
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult {
                id,
                name,
                content,
                is_error,
                ..
            } => Some((id.as_str(), name.as_str(), *is_error, content.as_str())),
            _ => None,
        })
        .collect();
    assert_eq!(results.len(), 4);
    assert_eq!(results[0].0, "t1");
    assert!(!results[0].2);
    assert_eq!(results[1].0, "t2");
    assert!(!results[1].2);
    assert_eq!(results[2], ("t3", "edit", true, "interrupted by user"));
    assert_eq!(results[3], ("t4", "read", true, "interrupted by user"));
}
