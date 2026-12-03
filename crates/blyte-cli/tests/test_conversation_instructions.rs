use std::ffi::OsString;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, MutexGuard};

use blyte_agent::context::Conversational;
use blyte_agent::conversation::Answers;
use blyte_agent::fs::LocalFs;
use blyte_agent::rules::MAX_RULES_CHARS;
use blyte_agent::run::{Budget, Runner, CONVERSATION_FIXED};
use blyte_agent::shell::LocalShell;
use blyte_agent::state::State;
use blyte_cli::conversation_text::{
    build_with_sandbox, DEFAULT_PROCESS, REFERENCE, REFERENCE_DISPATCH_TOOL,
    SANDBOX_OFF_NO_REPO_PARAGRAPH, SANDBOX_OFF_PARAGRAPH, SANDBOX_ON_NO_REPO_PARAGRAPH,
    SANDBOX_ON_PARAGRAPH,
};
use blyte_cli::repl::{ReplConfig, ReplSession};
use blyte_provider::{Provider, ProviderError, Request, Response};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct XdgGuard {
    _lock: MutexGuard<'static, ()>,
    prev: Option<OsString>,
}

impl XdgGuard {
    fn set(dir: &Path) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let prev = std::env::var_os("XDG_CONFIG_HOME");
        std::env::set_var("XDG_CONFIG_HOME", dir);
        Self { _lock: lock, prev }
    }
}

impl Drop for XdgGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
    }
}

struct RecordingProvider {
    seen: Mutex<Vec<Request>>,
}

impl Provider for RecordingProvider {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.seen.lock().unwrap().push(req.clone());
        Ok(Response {
            text: "done".into(),
            ..Default::default()
        })
    }

    fn model_id(&self) -> String {
        "recording".into()
    }
}

#[test]
fn shell_mode_gives_the_reference_and_the_default_process() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let _guard = XdgGuard::set(xdg.path());

    let built = build_with_sandbox(false, Answers::Nobody, root.path(), true, 0).unwrap();
    let ref_first = REFERENCE.lines().next().unwrap();
    let proc_first = DEFAULT_PROCESS.lines().next().unwrap();
    assert!(
        built.instructions.contains(ref_first),
        "{}",
        built.instructions
    );
    assert!(
        built.instructions.contains(proc_first),
        "{}",
        built.instructions
    );
    assert_eq!(built.start_lines[0], "user rules: none");
    assert_eq!(built.start_lines[1], "repository rules: none");
}

#[test]
fn tool_mode_gives_the_tool_reference_and_no_process() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let _guard = XdgGuard::set(xdg.path());

    let built = build_with_sandbox(true, Answers::Nobody, root.path(), true, 0).unwrap();
    let tool_first = REFERENCE_DISPATCH_TOOL.lines().next().unwrap();
    assert!(
        built.instructions.contains(tool_first),
        "{}",
        built.instructions
    );
    assert!(
        !built.instructions.contains("## Process"),
        "{}",
        built.instructions
    );
    assert_eq!(built.start_lines[0], "user rules: none");
    assert_eq!(built.start_lines[1], "repository rules: none");
}

#[test]
fn instructions_do_not_contain_the_skill_or_the_old_preamble() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let _guard = XdgGuard::set(xdg.path());

    for dispatch_tool in [false, true] {
        let built =
            build_with_sandbox(dispatch_tool, Answers::Person, root.path(), true, 0).unwrap();
        assert!(
            !built.instructions.contains("# blyte as your implementer"),
            "{}",
            built.instructions
        );
        assert!(
            !built.instructions.contains("Start on the work at once"),
            "{}",
            built.instructions
        );
        assert!(
            !built
                .instructions
                .contains("Get oriented with a few cheap calls"),
            "{}",
            built.instructions
        );
    }
}

#[test]
fn empty_and_legacy_files_are_skipped_and_oversized_rules_are_truncated() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();

    let legacy_user = xdg.path().join("blyte").join("process.md");
    std::fs::create_dir_all(legacy_user.parent().unwrap()).unwrap();
    std::fs::write(&legacy_user, "LEGACY_USER_PROCESS").unwrap();

    let legacy_repo = root.path().join(".blyte").join("process.md");
    std::fs::create_dir_all(legacy_repo.parent().unwrap()).unwrap();
    std::fs::write(&legacy_repo, "LEGACY_REPO_PROCESS").unwrap();
    std::fs::write(root.path().join(".blyte").join("rules.md"), "LEGACY_RULES").unwrap();
    std::fs::write(
        root.path().join(".blyte").join("orchestrator.md"),
        "LEGACY_ORCHESTRATOR",
    )
    .unwrap();
    std::fs::create_dir_all(root.path().join(".claude")).unwrap();
    std::fs::write(
        root.path().join(".claude").join("agy-rules.md"),
        "LEGACY_AGY_RULES",
    )
    .unwrap();

    let user_agents = xdg.path().join("blyte").join("AGENTS.md");
    std::fs::write(&user_agents, "   \n\t\n").unwrap();

    let built = {
        let _guard = XdgGuard::set(xdg.path());
        build_with_sandbox(false, Answers::Nobody, root.path(), true, 0).unwrap()
    };
    assert_eq!(built.start_lines[0], "user rules: none");
    assert_eq!(built.start_lines[1], "repository rules: none");
    assert!(!built.instructions.contains("LEGACY_USER_PROCESS"));
    assert!(!built.instructions.contains("LEGACY_REPO_PROCESS"));
    assert!(!built.instructions.contains("LEGACY_RULES"));
    assert!(!built.instructions.contains("LEGACY_ORCHESTRATOR"));
    assert!(!built.instructions.contains("LEGACY_AGY_RULES"));

    std::fs::write(&user_agents, "y".repeat(MAX_RULES_CHARS + 50)).unwrap();
    let built_long = {
        let _guard = XdgGuard::set(xdg.path());
        build_with_sandbox(false, Answers::Nobody, root.path(), true, 0).unwrap()
    };
    assert!(built_long
        .instructions
        .contains("[cut at 12000 characters; the rest is in "));
}

#[test]
fn conversation_model_receives_user_and_repo_agents_md_appended_after_builtin() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let user_file = xdg.path().join("blyte").join("AGENTS.md");
    std::fs::create_dir_all(user_file.parent().unwrap()).unwrap();
    std::fs::write(&user_file, "USER_RULE_MARKER_111\n").unwrap();
    std::fs::write(
        root.path().join("AGENTS.md"),
        "REPO_RULE_MARKER_222\n<!-- blyte:default -->\nSTRIPPED_SKILL\n<!-- /blyte:default -->\n",
    )
    .unwrap();

    let built = {
        let _guard = XdgGuard::set(xdg.path());
        build_with_sandbox(false, Answers::Nobody, root.path(), true, 0).unwrap()
    };

    let mut state = State::new("plan the release", "");
    state.brief.instructions = Some(built.instructions);
    let provider = RecordingProvider {
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: root.path().to_path_buf(),
        budget: Budget {
            max_turns: 1,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: blyte_agent::run::BaseCheck::None,
    };
    runner.run(&mut state);

    let system = &provider.seen.lock().unwrap()[0].system;
    let proc_pos = system
        .find(DEFAULT_PROCESS.lines().next().unwrap())
        .expect("default process");
    let user_pos = system.find("USER_RULE_MARKER_111").expect("user rules");
    let repo_pos = system.find("REPO_RULE_MARKER_222").expect("repo rules");
    assert!(proc_pos < user_pos, "{system}");
    assert!(user_pos < repo_pos, "{system}");
    assert!(!system.contains("STRIPPED_SKILL"), "{system}");
    assert!(system.contains(CONVERSATION_FIXED), "{system}");
}

#[test]
fn session_loads_default_process_and_repo_agents_md() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    std::fs::write(root.path().join("AGENTS.md"), "Repo rule.").unwrap();

    let session = {
        let _guard = XdgGuard::set(xdg.path());
        ReplSession::try_new(&ReplConfig {
            repo_root: root.path().to_path_buf(),
            converse: true,
            ..Default::default()
        })
        .unwrap()
    };

    let instructions = session.state.brief.instructions.as_deref().unwrap();
    let proc_first = DEFAULT_PROCESS.lines().next().unwrap();
    assert!(instructions.contains(proc_first), "{instructions}");
    assert!(instructions.contains("Repo rule."), "{instructions}");
}

#[test]
fn one_shot_prints_user_and_repository_rule_start_lines() {
    let root = tempfile::tempdir().unwrap();
    let xdg = tempfile::tempdir().unwrap();
    let repo_agents = root.path().join("AGENTS.md");
    std::fs::write(&repo_agents, "Repo agent rule.\n").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .current_dir(root.path())
        .env("XDG_CONFIG_HOME", xdg.path())
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OLLAMA_API_KEY")
        .env_remove("OLLAMA_HOST")
        .args(["--converse", "--", "plan the release"])
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("blyte: user rules: none"), "{stderr}");
    assert!(
        stderr.contains("blyte: repository rules:") && stderr.contains("AGENTS.md"),
        "{stderr}"
    );
}

#[test]
fn assembled_instructions_explain_working_without_a_git_repository_only_outside_git() {
    let root = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(status.success());
    let xdg = tempfile::tempdir().unwrap();
    let _guard = XdgGuard::set(xdg.path());

    let built = build_with_sandbox(false, Answers::Person, root.path(), true, 0).unwrap();
    assert!(
        built.instructions.contains("git init"),
        "{}",
        built.instructions
    );
    assert!(
        built.instructions.contains("not a git repository"),
        "{}",
        built.instructions
    );

    let built_off = build_with_sandbox(false, Answers::Person, root.path(), false, 0).unwrap();
    assert!(
        built_off.instructions.contains("git init"),
        "{}",
        built_off.instructions
    );
    assert!(
        built_off.instructions.contains("not a git repository"),
        "{}",
        built_off.instructions
    );
    assert!(
        !built_off.instructions.contains("unsandboxed"),
        "{}",
        built_off.instructions
    );

    let repo_on = build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    assert!(
        !repo_on.instructions.contains("git init"),
        "git repo prompt should not contain non-git guidance:\n{}",
        repo_on.instructions
    );
    assert!(
        !repo_on.instructions.contains("not a git repository"),
        "{}",
        repo_on.instructions
    );
}

#[test]
fn assembled_instructions_for_non_repository_describe_in_place_runs_and_undo() {
    let root = tempfile::tempdir().unwrap();
    let repo = tempfile::tempdir().unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap();
    assert!(status.success());
    let xdg = tempfile::tempdir().unwrap();
    let _guard = XdgGuard::set(xdg.path());

    let built = build_with_sandbox(false, Answers::Person, root.path(), true, 0).unwrap();
    assert!(
        built.instructions.contains("blyte undo"),
        "{}",
        built.instructions
    );
    assert!(
        built.instructions.contains("blyte review <id>"),
        "{}",
        built.instructions
    );
    assert!(
        built.instructions.contains("in place"),
        "{}",
        built.instructions
    );
    assert!(
        built.instructions.contains(SANDBOX_ON_NO_REPO_PARAGRAPH),
        "{}",
        built.instructions
    );
    assert!(
        !built.instructions.contains(SANDBOX_ON_PARAGRAPH),
        "{}",
        built.instructions
    );

    let built_off = build_with_sandbox(false, Answers::Person, root.path(), false, 0).unwrap();
    assert!(
        built_off.instructions.contains("blyte undo"),
        "{}",
        built_off.instructions
    );
    assert!(
        built_off
            .instructions
            .contains(SANDBOX_OFF_NO_REPO_PARAGRAPH),
        "{}",
        built_off.instructions
    );
    assert!(
        !built_off
            .instructions
            .contains(SANDBOX_ON_NO_REPO_PARAGRAPH),
        "{}",
        built_off.instructions
    );

    let repo_on = build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    assert!(
        repo_on.instructions.contains(SANDBOX_ON_PARAGRAPH),
        "{}",
        repo_on.instructions
    );
    assert!(
        !repo_on.instructions.contains(SANDBOX_ON_NO_REPO_PARAGRAPH),
        "{}",
        repo_on.instructions
    );

    let repo_off = build_with_sandbox(false, Answers::Person, repo.path(), false, 0).unwrap();
    assert!(
        repo_off.instructions.contains(SANDBOX_OFF_PARAGRAPH),
        "{}",
        repo_off.instructions
    );
    assert!(
        !repo_off
            .instructions
            .contains(SANDBOX_OFF_NO_REPO_PARAGRAPH),
        "{}",
        repo_off.instructions
    );
}
