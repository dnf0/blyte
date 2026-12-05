use std::path::Path;
use std::process::Command;
use std::sync::{Arc, Mutex};

use blyte_agent::approval::{Approver, NoApprover};
use blyte_agent::context::Conversational;
use blyte_agent::conversation::{Answers, DEFAULT_PROCESS_SOURCE};
use blyte_agent::fs::LocalFs;
use blyte_agent::run::{BaseCheck, Budget, Runner, CONVERSATION_FIXED};
use blyte_agent::shell::LocalShell;
use blyte_agent::state::State;
use blyte_cli::config::{load_with_fallback, RepoConfig, SurfaceConfig};
use blyte_cli::conversation_text::{
    build_with_sandbox, DEFAULT_PROCESS, REFERENCE, SANDBOX_OFF_PARAGRAPH, SANDBOX_ON_PARAGRAPH,
};
use blyte_cli::repl::ReplConfig;
use blyte_cli::session::AgentRunner;
use blyte_provider::{Provider, ProviderError, Request, Response};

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

fn init_git_repo(dir: &Path) {
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .status()
        .expect("git init");
    assert!(status.success(), "git init failed");
}

#[test]
fn surface_config_include_default_process_defaults_true_and_parses_false() {
    assert!(SurfaceConfig::default().include_default_process);

    let empty_cfg: RepoConfig = toml::from_str("").unwrap();
    assert!(empty_cfg.surface.include_default_process);

    let omitted_cfg: RepoConfig = toml::from_str("[surface]\nweb = false\n").unwrap();
    assert!(omitted_cfg.surface.include_default_process);

    let explicit_true: RepoConfig =
        toml::from_str("[surface]\ninclude_default_process = true\n").unwrap();
    assert!(explicit_true.surface.include_default_process);

    let explicit_false: RepoConfig =
        toml::from_str("[surface]\ninclude_default_process = false\n").unwrap();
    assert!(!explicit_false.surface.include_default_process);

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("blyte.toml"),
        "[surface]\ninclude_default_process = false\n",
    )
    .unwrap();
    let (loaded, from_main) = load_with_fallback(dir.path()).unwrap().unwrap();
    assert!(!from_main);
    assert!(!loaded.surface.include_default_process);
}

#[test]
fn include_default_process_false_omits_default_process_but_keeps_reference_agents_and_env() {
    let repo = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    std::fs::write(
        repo.path().join("blyte.toml"),
        "[surface]\ninclude_default_process = false\n",
    )
    .unwrap();
    std::fs::write(repo.path().join("AGENTS.md"), "REPO_ABLATION_RULE_777\n").unwrap();

    let process_header = format!("## Process (from {DEFAULT_PROCESS_SOURCE})");
    let process_first = DEFAULT_PROCESS.lines().next().unwrap();
    let ref_first = REFERENCE.lines().next().unwrap();

    let built_on = build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    assert!(!built_on.instructions.contains(&process_header));
    assert!(!built_on.instructions.contains(process_first));
    assert!(built_on.instructions.contains(ref_first));
    assert!(built_on.instructions.contains("Never run `git push`"));
    assert!(built_on.instructions.contains(SANDBOX_ON_PARAGRAPH));
    assert!(built_on.instructions.contains("REPO_ABLATION_RULE_777"));

    let built_off = build_with_sandbox(false, Answers::Person, repo.path(), false, 0).unwrap();
    assert!(!built_off.instructions.contains(&process_header));
    assert!(!built_off.instructions.contains(process_first));
    assert!(built_off.instructions.contains(ref_first));
    assert!(built_off.instructions.contains(SANDBOX_OFF_PARAGRAPH));
    assert!(built_off.instructions.contains("REPO_ABLATION_RULE_777"));

    let approver: Arc<dyn Approver> = Arc::new(NoApprover);
    let agent_runner = AgentRunner::try_new(
        &ReplConfig {
            repo_root: repo.path().to_path_buf(),
            ..Default::default()
        },
        approver,
    )
    .unwrap();
    let session_instructions = agent_runner.instructions().unwrap();
    assert!(!session_instructions.contains(&process_header));
    assert!(!session_instructions.contains(process_first));
    assert!(session_instructions.contains(ref_first));
    assert!(session_instructions.contains(SANDBOX_ON_PARAGRAPH));
    assert!(session_instructions.contains("REPO_ABLATION_RULE_777"));

    let mut state = State::new("check system prompt", "");
    state.brief.instructions = Some(session_instructions.to_string());
    let provider = RecordingProvider {
        seen: Mutex::new(Vec::new()),
    };
    let runner = Runner {
        provider: &provider,
        shell: &LocalShell,
        fs: &LocalFs,
        context: &Conversational,
        root: repo.path().to_path_buf(),
        budget: Budget {
            max_turns: 1,
            max_gate_attempts: 1,
            max_duration: None,
        },
        rollback: false,
        on_event: None,
        research: false,
        claim_check: false,
        base_check: BaseCheck::None,
    };
    runner.run(&mut state);

    let system = &provider.seen.lock().unwrap()[0].system;
    assert!(!system.contains(&process_header), "{system}");
    assert!(!system.contains(process_first), "{system}");
    assert!(system.contains(ref_first), "{system}");
    assert!(system.contains(SANDBOX_ON_PARAGRAPH), "{system}");
    assert!(system.contains("REPO_ABLATION_RULE_777"), "{system}");
    assert!(system.contains("## Environment"), "{system}");
    assert!(system.contains(CONVERSATION_FIXED), "{system}");

    let xdg = tempfile::tempdir().unwrap();
    let user_agents = xdg.path().join("blyte").join("AGENTS.md");
    std::fs::create_dir_all(user_agents.parent().unwrap()).unwrap();
    std::fs::write(&user_agents, "USER_ABLATION_RULE_888\n").unwrap();

    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("instructions")
        .current_dir(repo.path())
        .env("XDG_CONFIG_HOME", xdg.path())
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .expect("run blyte instructions");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains(&process_header), "{stdout}");
    assert!(!stdout.contains(process_first), "{stdout}");
    assert!(stdout.contains(ref_first), "{stdout}");
    assert!(stdout.contains("USER_ABLATION_RULE_888"), "{stdout}");
    assert!(stdout.contains("REPO_ABLATION_RULE_777"), "{stdout}");
}

#[test]
fn omitting_include_default_process_defaults_to_true_and_includes_default_process() {
    let repo = tempfile::tempdir().unwrap();
    init_git_repo(repo.path());
    std::fs::write(repo.path().join("AGENTS.md"), "REPO_DEFAULT_RULE_999\n").unwrap();

    let process_header = format!("## Process (from {DEFAULT_PROCESS_SOURCE})");
    let process_first = DEFAULT_PROCESS.lines().next().unwrap();
    let ref_first = REFERENCE.lines().next().unwrap();

    let without_toml = build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    assert!(without_toml.instructions.contains(&process_header));
    assert!(without_toml.instructions.contains(process_first));
    assert!(without_toml.instructions.contains(ref_first));
    assert!(without_toml.instructions.contains("REPO_DEFAULT_RULE_999"));

    std::fs::write(repo.path().join("blyte.toml"), "[surface]\nweb = true\n").unwrap();
    let with_omitted_field =
        build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    assert_eq!(with_omitted_field.instructions, without_toml.instructions);

    let approver: Arc<dyn Approver> = Arc::new(NoApprover);
    let agent_runner = AgentRunner::try_new(
        &ReplConfig {
            repo_root: repo.path().to_path_buf(),
            ..Default::default()
        },
        approver,
    )
    .unwrap();
    let session_instructions = agent_runner.instructions().unwrap();
    assert!(session_instructions.contains(&process_header));
    assert!(session_instructions.contains(process_first));
    assert!(session_instructions.contains("REPO_DEFAULT_RULE_999"));
}

#[test]
fn worktree_inherits_include_default_process_false_from_main_checkout() {
    let main_repo = tempfile::tempdir().unwrap();
    init_git_repo(main_repo.path());
    let commit = Command::new("git")
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.com",
            "commit",
            "--allow-empty",
            "-m",
            "chore: init",
        ])
        .current_dir(main_repo.path())
        .status()
        .expect("git commit");
    assert!(commit.success());

    let wt_parent = tempfile::tempdir().unwrap();
    let wt_path = wt_parent.path().join("wt");
    let wt_add = Command::new("git")
        .args([
            "worktree",
            "add",
            "-q",
            "-b",
            "wip/ablation",
            wt_path.to_str().unwrap(),
        ])
        .current_dir(main_repo.path())
        .status()
        .expect("git worktree add");
    assert!(wt_add.success());

    std::fs::write(
        main_repo.path().join("blyte.toml"),
        "[surface]\ninclude_default_process = false\n",
    )
    .unwrap();

    let built = build_with_sandbox(false, Answers::Person, &wt_path, true, 0).unwrap();
    let process_header = format!("## Process (from {DEFAULT_PROCESS_SOURCE})");
    assert!(!built.instructions.contains(&process_header));
    assert!(!built
        .instructions
        .contains(DEFAULT_PROCESS.lines().next().unwrap()));
    assert!(built
        .instructions
        .contains(REFERENCE.lines().next().unwrap()));
}
