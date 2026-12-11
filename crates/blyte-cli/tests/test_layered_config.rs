use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use blyte_cli::cli::{Cli, Command as CliCommand, SurfaceArgs};
use blyte_cli::config::{
    comment_mode, explicit_config_path_from, load_layered_from, user_config_path_from, CommentMode,
    GateOrigin, PublishApproval, CONFIG_ENV,
};
use blyte_cli::open_window::OpenIn;
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::{build_detached_args, build_reload_args};
use clap::Parser;
use tempfile::TempDir;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn blyte_cmd(xdg_config: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    for &name in blyte_agent::shell::HARNESS_ENV {
        cmd.env_remove(name);
    }
    cmd.env_remove(blyte_agent::shell::MODEL_SHELL_ENV);
    cmd.env("XDG_CONFIG_HOME", xdg_config);
    cmd.env("BLYTE_NO_UPDATE_CHECK", "1");
    cmd.env_remove(CONFIG_ENV);
    cmd.env_remove("GEMINI_API_KEY");
    cmd.env_remove("GOOGLE_API_KEY");
    cmd.env_remove("ANTHROPIC_API_KEY");
    cmd.env_remove("OPENAI_API_KEY");
    cmd.env_remove("OPENROUTER_API_KEY");
    cmd.env_remove("BLYTE_MODEL");
    cmd
}

fn init_git_repo(dir: &Path) {
    let run = |args: &[&str]| {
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
    };
    run(&["init", "-q"]);
    run(&["config", "user.email", "test@example.com"]);
    run(&["config", "user.name", "Test User"]);
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    run(&["add", "README.md"]);
    run(&["commit", "-q", "-m", "initial"]);
}

#[test]
fn user_and_repo_partial_merge_preserves_booleans_and_scalars() {
    let tmp = TempDir::new().unwrap();
    let user_cfg = tmp.path().join("user-config.toml");
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

    std::fs::write(
        &user_cfg,
        r#"
[dispatch]
model = "gemini-4-neon"
max_turns = 150
fix_round = false
base_check = false
comments = "review"
network = "off"

[surface]
yolo = true
web = false
include_default_process = false
publish = "ask"
land_check = "gh pr checks {pr}"
"#,
    )
    .unwrap();

    std::fs::write(
        repo_dir.join("blyte.toml"),
        r#"
[dispatch]
gate = "pytest"
"#,
    )
    .unwrap();

    let loaded = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert!(loaded.any_loaded);
    assert_eq!(loaded.config.dispatch.gate.as_deref(), Some("pytest"));
    assert_eq!(
        loaded.config.dispatch.model.as_deref(),
        Some("gemini-4-neon")
    );
    assert_eq!(loaded.config.dispatch.max_turns, Some(150));
    assert!(!loaded.config.dispatch.fix_round);
    assert_eq!(loaded.config.dispatch.base_check, Some(false));
    assert_eq!(loaded.config.dispatch.comments.as_deref(), Some("review"));
    assert_eq!(loaded.config.dispatch.network.as_deref(), Some("off"));
    assert!(loaded.config.surface.yolo);
    assert!(!loaded.config.surface.web);
    assert!(!loaded.config.surface.include_default_process);
    assert_eq!(loaded.config.surface.publish, PublishApproval::Ask);
    assert_eq!(
        loaded.config.surface.land_check.as_deref(),
        Some("gh pr checks {pr}")
    );
    assert!(matches!(
        loaded.gate_origin,
        Some(GateOrigin::RepoConfig { .. })
    ));

    let explicit_cfg = tmp.path().join("explicit.toml");
    std::fs::write(
        &explicit_cfg,
        r#"
[dispatch]
gate = "cargo test"
fix_round = true

[surface]
yolo = false
web = true
"#,
    )
    .unwrap();

    let loaded = load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
    assert_eq!(loaded.config.dispatch.gate.as_deref(), Some("cargo test"));
    assert_eq!(
        loaded.config.dispatch.model.as_deref(),
        Some("gemini-4-neon")
    );
    assert!(loaded.config.dispatch.fix_round);
    assert_eq!(loaded.config.dispatch.base_check, Some(false));
    assert!(!loaded.config.surface.yolo);
    assert!(loaded.config.surface.web);
    assert!(!loaded.config.surface.include_default_process);
    assert_eq!(loaded.config.surface.publish, PublishApproval::Ask);
    assert_eq!(loaded.gate_origin, Some(GateOrigin::ExplicitConfig));
}

#[test]
fn layered_merge_collections_env_allow_read_risky_and_auth_checks() {
    let tmp = TempDir::new().unwrap();
    let user_cfg = tmp.path().join("user.toml");
    let repo_dir = tmp.path().join("repo");
    let explicit_cfg = tmp.path().join("explicit.toml");
    let read_a = tmp.path().join("read_a");
    let read_b = tmp.path().join("read_b");
    let read_c = tmp.path().join("read_c");
    std::fs::create_dir_all(&repo_dir).unwrap();

    std::fs::write(
        &user_cfg,
        format!(
            r#"
[dispatch]
allow_read = ["{}", "{}"]

[dispatch.env]
SHARED = "user"
USER_ONLY = "1"

[review]
risky = ["auth/**", "shared/**"]

[[surface.auth_checks]]
name = "AWS SSO"
check = "user-aws-check"
login = "user-aws-login"

[[surface.auth_checks]]
name = "User Only"
check = "user-only-check"
login = "user-only-login"
"#,
            read_a.display(),
            read_b.display()
        ),
    )
    .unwrap();

    std::fs::write(
        repo_dir.join("blyte.toml"),
        format!(
            r#"
[dispatch]
allow_read = ["{}", "{}"]

[dispatch.env]
SHARED = "repo"
REPO_ONLY = "2"

[review]
risky = ["shared/**", "infra/**"]

[[surface.auth_checks]]
name = "aws sso"
check = "repo-aws-check"
login = "repo-aws-login"
"#,
            read_b.display(),
            read_c.display()
        ),
    )
    .unwrap();

    std::fs::write(
        &explicit_cfg,
        format!(
            r#"
[dispatch]
allow_read = ["{}"]

[dispatch.env]
SHARED = "explicit"
EXPLICIT_ONLY = "3"

[review]
risky = ["infra/**", "deploy/**"]

[[surface.auth_checks]]
name = "AWS SSO"
check = "explicit-aws-check"
login = "explicit-aws-login"
"#,
            read_a.display()
        ),
    )
    .unwrap();

    let loaded = load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();

    assert_eq!(
        loaded.config.dispatch.env.get("SHARED").map(String::as_str),
        Some("explicit")
    );
    assert_eq!(
        loaded
            .config
            .dispatch
            .env
            .get("USER_ONLY")
            .map(String::as_str),
        Some("1")
    );
    assert_eq!(
        loaded
            .config
            .dispatch
            .env
            .get("REPO_ONLY")
            .map(String::as_str),
        Some("2")
    );
    assert_eq!(
        loaded
            .config
            .dispatch
            .env
            .get("EXPLICIT_ONLY")
            .map(String::as_str),
        Some("3")
    );

    assert_eq!(
        loaded.config.dispatch.allow_read,
        vec![read_a, read_b, read_c]
    );
    assert_eq!(
        loaded.config.review.risky,
        vec![
            "auth/**".to_string(),
            "shared/**".to_string(),
            "infra/**".to_string(),
            "deploy/**".to_string()
        ]
    );

    assert_eq!(loaded.config.surface.auth_checks.len(), 2);
    assert_eq!(loaded.config.surface.auth_checks[0].name, "AWS SSO");
    assert_eq!(
        loaded.config.surface.auth_checks[0].check,
        "explicit-aws-check"
    );
    assert_eq!(loaded.config.surface.auth_checks[1].name, "User Only");
    assert_eq!(
        loaded.config.surface.auth_checks[1].check,
        "user-only-check"
    );
}

#[test]
fn config_path_resolution_precedence() {
    assert_eq!(
        user_config_path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
        Some(PathBuf::from("/xdg/blyte/config.toml"))
    );
    assert_eq!(
        user_config_path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u"))),
        Some(PathBuf::from("/home/u/.config/blyte/config.toml"))
    );
    assert_eq!(
        user_config_path_from(None, Some(OsStr::new("/home/u"))),
        Some(PathBuf::from("/home/u/.config/blyte/config.toml"))
    );
    assert_eq!(
        explicit_config_path_from(Some(Path::new("/cli.toml")), Some(OsStr::new("/env.toml"))),
        Some(PathBuf::from("/cli.toml"))
    );
    assert_eq!(
        explicit_config_path_from(None, Some(OsStr::new("/env.toml"))),
        Some(PathBuf::from("/env.toml"))
    );
    assert_eq!(explicit_config_path_from(None, Some(OsStr::new(""))), None);
}

#[test]
fn missing_optional_layers_succeed_and_missing_explicit_fails_fast() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let missing_user = tmp.path().join("no-user.toml");
    let loaded = load_layered_from(&repo_dir, Some(&missing_user), None).unwrap();
    assert!(!loaded.any_loaded);
    assert!(loaded.config.dispatch.gate.is_none());
    assert!(loaded.gate_origin.is_none());
    assert_eq!(
        comment_mode(loaded.config.dispatch.comments.as_deref()),
        Ok(CommentMode::Review)
    );

    let missing_explicit = tmp.path().join("does-not-exist.toml");
    let err =
        load_layered_from(&repo_dir, Some(&missing_user), Some(&missing_explicit)).unwrap_err();
    assert!(
        err.contains(&missing_explicit.display().to_string()),
        "expected error naming explicit path, got: {err}"
    );
}

#[test]
fn invalid_toml_in_any_layer_fails_fast_naming_offending_file() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let bad_user = tmp.path().join("bad-user.toml");
    std::fs::write(&bad_user, "[dispatch\nbroken = ").unwrap();
    let err = load_layered_from(&repo_dir, Some(&bad_user), None).unwrap_err();
    assert!(
        err.contains(&bad_user.display().to_string()),
        "expected user path in error: {err}"
    );

    let good_user = tmp.path().join("good-user.toml");
    std::fs::write(&good_user, "[surface]\nyolo = true\n").unwrap();

    let repo_toml = repo_dir.join("blyte.toml");
    std::fs::write(&repo_toml, "[dispatch]\nunknown_key = 123\n").unwrap();
    let err = load_layered_from(&repo_dir, Some(&good_user), None).unwrap_err();
    assert!(
        err.contains(&repo_toml.display().to_string()),
        "expected repo path in error: {err}"
    );

    std::fs::write(&repo_toml, "[dispatch]\ngate = \"true\"\n").unwrap();
    let bad_explicit = tmp.path().join("bad-explicit.toml");
    std::fs::write(&bad_explicit, "not valid toml = [").unwrap();
    let err = load_layered_from(&repo_dir, Some(&good_user), Some(&bad_explicit)).unwrap_err();
    assert!(
        err.contains(&bad_explicit.display().to_string()),
        "expected explicit path in error: {err}"
    );
}

#[test]
fn cli_missing_explicit_config_flag_and_env_fail_fast() {
    let tmp = TempDir::new().unwrap();
    let xdg = tmp.path().join("xdg");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    std::fs::write(repo.join("task.md"), "Do a task.\n").unwrap();

    let missing_flag = tmp.path().join("missing-flag.toml");
    let out = blyte_cmd(&xdg)
        .args([
            "--config",
            missing_flag.to_str().unwrap(),
            "dispatch",
            "T1",
            "task.md",
            "--sandbox",
            "off",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&missing_flag.display().to_string()),
        "expected missing path in stderr: {stderr}"
    );

    let missing_env = tmp.path().join("missing-env.toml");
    let out = blyte_cmd(&xdg)
        .env(CONFIG_ENV, &missing_env)
        .args(["dispatch", "T1", "task.md", "--sandbox", "off"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(&missing_env.display().to_string()),
        "expected missing env path in stderr: {stderr}"
    );
}

#[test]
fn cli_dispatch_without_repo_blyte_toml_uses_explicit_config_or_user_config() {
    let tmp = TempDir::new().unwrap();
    let xdg = tmp.path().join("xdg");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    std::fs::write(repo.join("task.md"), "Do a task.\n").unwrap();
    assert!(!repo.join("blyte.toml").exists());

    let caller_cfg = tmp.path().join("caller.toml");
    std::fs::write(
        &caller_cfg,
        r#"
[dispatch]
gate = "true"
model = "anthropic/claude-opus-4-6"
"#,
    )
    .unwrap();

    let out = blyte_cmd(&xdg)
        .args([
            "--config",
            caller_cfg.to_str().unwrap(),
            "dispatch",
            "C1",
            "task.md",
            "--sandbox",
            "off",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("no gate:"),
        "expected gate to be loaded from --config, stderr: {stderr}"
    );
    assert!(
        stderr.contains("ANTHROPIC_API_KEY"),
        "expected model from --config to be used, stderr: {stderr}"
    );
    assert!(
        !repo.join("blyte.toml").exists(),
        "dispatch must not create blyte.toml in target repo"
    );

    let out = blyte_cmd(&xdg)
        .env(CONFIG_ENV, &caller_cfg)
        .args(["dispatch", "C2", "task.md", "--sandbox", "off"])
        .current_dir(&repo)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("no gate:"),
        "expected gate from BLYTE_CONFIG, stderr: {stderr}"
    );
    assert!(
        stderr.contains("ANTHROPIC_API_KEY"),
        "expected model from BLYTE_CONFIG, stderr: {stderr}"
    );

    let user_dir = xdg.join("blyte");
    std::fs::create_dir_all(&user_dir).unwrap();
    std::fs::write(
        user_dir.join("config.toml"),
        r#"
[dispatch]
gate = "true"
model = "openai/gpt-5.4"
"#,
    )
    .unwrap();

    let out = blyte_cmd(&xdg)
        .args(["dispatch", "C3", "task.md", "--sandbox", "off"])
        .current_dir(&repo)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("no gate:"),
        "expected gate from user config.toml, stderr: {stderr}"
    );
    assert!(
        stderr.contains("OPENAI_API_KEY"),
        "expected model from user config.toml, stderr: {stderr}"
    );
    assert!(!repo.join("blyte.toml").exists());

    let out = blyte_cmd(&xdg)
        .env(CONFIG_ENV, &caller_cfg)
        .args([
            "dispatch",
            "C4",
            "task.md",
            "--sandbox",
            "off",
            "--config",
            caller_cfg.to_str().unwrap(),
            "--model",
            "gemini-2.5-pro",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("GEMINI_API_KEY"),
        "expected CLI --model to override --config, stderr: {stderr}"
    );
}

#[test]
fn cli_config_flag_overrides_blyte_config_env_and_repo_blyte_toml() {
    let tmp = TempDir::new().unwrap();
    let xdg = tmp.path().join("xdg");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    std::fs::write(repo.join("task.md"), "Do a task.\n").unwrap();

    std::fs::write(
        repo.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\nmodel = \"gemini-2.5-pro\"\n",
    )
    .unwrap();

    let env_cfg = tmp.path().join("env.toml");
    std::fs::write(&env_cfg, "[dispatch]\nmodel = \"openai/gpt-5.4\"\n").unwrap();

    let flag_cfg = tmp.path().join("flag.toml");
    std::fs::write(
        &flag_cfg,
        "[dispatch]\nmodel = \"anthropic/claude-opus-4-6\"\n",
    )
    .unwrap();

    let out = blyte_cmd(&xdg)
        .env(CONFIG_ENV, &env_cfg)
        .args([
            "--config",
            flag_cfg.to_str().unwrap(),
            "dispatch",
            "P1",
            "task.md",
            "--sandbox",
            "off",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("ANTHROPIC_API_KEY"),
        "expected --config to override BLYTE_CONFIG and blyte.toml, stderr: {stderr}"
    );
}

#[test]
fn sealed_gate_refuses_config_override_inside_model_shell() {
    let tmp = TempDir::new().unwrap();
    let xdg = tmp.path().join("xdg");
    let repo = tmp.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    init_git_repo(&repo);
    std::fs::write(repo.join("task.md"), "Do a task.\n").unwrap();

    let attacker_cfg = tmp.path().join("attacker.toml");
    std::fs::write(&attacker_cfg, "[dispatch]\ngate = \"true\"\n").unwrap();

    let out = blyte_cmd(&xdg)
        .env(blyte_agent::shell::MODEL_SHELL_ENV, "1")
        .args([
            "--config",
            attacker_cfg.to_str().unwrap(),
            "dispatch",
            "S1",
            "task.md",
        ])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("--config"),
        "expected refusal mentioning --config, stderr: {stderr}"
    );

    let out = blyte_cmd(&xdg)
        .env(blyte_agent::shell::MODEL_SHELL_ENV, "1")
        .env(CONFIG_ENV, &attacker_cfg)
        .args(["dispatch", "S2", "task.md"])
        .current_dir(&repo)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(!blyte_agent::shell::KEPT_BLYTE_ENV.contains(&CONFIG_ENV));
}

#[test]
fn cli_global_config_flag_and_reload_args_preserve_config() {
    let parsed_top =
        Cli::try_parse_from(["blyte", "--config", "/tmp/a.toml", "dispatch", "T1", "t.md"])
            .unwrap();
    assert_eq!(parsed_top.config, Some(PathBuf::from("/tmp/a.toml")));
    assert!(matches!(parsed_top.command, Some(CliCommand::Dispatch(_))));

    let parsed_sub =
        Cli::try_parse_from(["blyte", "dispatch", "--config", "/tmp/b.toml", "T1", "t.md"])
            .unwrap();
    assert_eq!(parsed_sub.config, Some(PathBuf::from("/tmp/b.toml")));

    let parsed_plan =
        Cli::try_parse_from(["blyte", "plan", "--config", "/tmp/c.toml", "plan.md"]).unwrap();
    assert_eq!(parsed_plan.config, Some(PathBuf::from("/tmp/c.toml")));

    let _guard = ENV_LOCK.lock().unwrap();
    let prev = std::env::var_os(CONFIG_ENV);
    std::env::set_var(CONFIG_ENV, "/tmp/preserved.toml");

    let args = SurfaceArgs {
        port: 4321,
        no_open: true,
        open_in: OpenIn::App,
        days: 14,
        name: None,
        resume: None,
        yolo: false,
        mode: None,
    };
    let repl = ReplConfig {
        repo_root: PathBuf::from("/tmp/repo"),
        model: None,
        gate: None,
        context_strategy: "folded".to_string(),
        container: None,
        max_turns: 25,
        max_gates: 5,
        rollback: true,
        converse: true,
        dispatch_cmd: None,
        fold_budget: None,
        sandbox: "on".to_string(),
        network: Some("off".to_string()),
        allow_read: Vec::new(),
        pass_env: Vec::new(),
    };

    let reload_args = build_reload_args("surf-1", 4321, &args, &repl, &[], "gpt-5.4", false);
    let detached_args = build_detached_args(&args, &repl);

    match prev {
        Some(v) => std::env::set_var(CONFIG_ENV, v),
        None => std::env::remove_var(CONFIG_ENV),
    }

    let has_config_pair = |list: &[OsString], expected: &str| {
        list.windows(2)
            .any(|w| w[0] == OsStr::new("--config") && w[1] == OsStr::new(expected))
    };
    assert!(
        has_config_pair(&reload_args, "/tmp/preserved.toml"),
        "reload args missing --config: {reload_args:?}"
    );
    assert!(
        has_config_pair(&detached_args, "/tmp/preserved.toml"),
        "detached args missing --config: {detached_args:?}"
    );
}

#[test]
fn surface_gh_user_merges_trims_and_clears_across_layers() {
    let tmp = TempDir::new().unwrap();
    let user_cfg = tmp.path().join("user.toml");
    let repo_dir = tmp.path().join("repo");
    let explicit_cfg = tmp.path().join("explicit.toml");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let empty = load_layered_from(&repo_dir, None, None).unwrap();
    assert_eq!(empty.config.surface.gh_user, None);

    std::fs::write(&user_cfg, "[surface]\ngh_user = \"  dnfcx  \"\n").unwrap();
    std::fs::write(repo_dir.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();
    let from_user = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(from_user.config.surface.gh_user.as_deref(), Some("dnfcx"));

    std::fs::write(
        repo_dir.join("blyte.toml"),
        "[surface]\ngh_user = \"  dnf0\\t\"\n",
    )
    .unwrap();
    let from_repo = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(from_repo.config.surface.gh_user.as_deref(), Some("dnf0"));

    std::fs::write(repo_dir.join("blyte.toml"), "[surface]\ngh_user = \"\"\n").unwrap();
    let cleared_by_repo = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(cleared_by_repo.config.surface.gh_user, None);

    std::fs::write(
        repo_dir.join("blyte.toml"),
        "[surface]\ngh_user = \"   \\t \"\n",
    )
    .unwrap();
    let cleared_by_spaces = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(cleared_by_spaces.config.surface.gh_user, None);

    std::fs::write(&explicit_cfg, "[surface]\ngh_user = \"  personal  \"\n").unwrap();
    let set_by_explicit =
        load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
    assert_eq!(
        set_by_explicit.config.surface.gh_user.as_deref(),
        Some("personal")
    );

    std::fs::write(
        repo_dir.join("blyte.toml"),
        "[surface]\ngh_user = \"dnf0\"\n",
    )
    .unwrap();
    std::fs::write(&explicit_cfg, "[surface]\ngh_user = \"\"\n").unwrap();
    let cleared_by_explicit =
        load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
    assert_eq!(cleared_by_explicit.config.surface.gh_user, None);
}

#[test]
fn surface_gh_user_rejects_internal_whitespace_and_control_chars() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let repo_toml = repo_dir.join("blyte.toml");

    let bad_values = [
        "\"dn f0\"",
        "\"dn\\tf0\"",
        "\"dn\\u00a0f0\"",
        "\"dnf0\\n\"",
        "\"dn\\nf0\"",
        "\"dn\\rf0\"",
        "\"dn\\u0000f0\"",
        "\"\\u001bdnf0\"",
    ];

    for raw in bad_values {
        std::fs::write(&repo_toml, format!("[surface]\ngh_user = {raw}\n")).unwrap();
        let err = load_layered_from(&repo_dir, None, None).unwrap_err();
        assert!(
            err.contains(&repo_toml.display().to_string()) && err.contains("gh_user"),
            "expected config error naming path and gh_user for {raw}, got: {err}"
        );
    }

    std::fs::remove_file(&repo_toml).unwrap();
    let bad_user = tmp.path().join("bad-user.toml");
    std::fs::write(&bad_user, "[surface]\ngh_user = \"bad user\"\n").unwrap();
    let user_err = load_layered_from(&repo_dir, Some(&bad_user), None).unwrap_err();
    assert!(
        user_err.contains(&bad_user.display().to_string()) && user_err.contains("gh_user"),
        "expected user config error naming path and gh_user, got: {user_err}"
    );
}

#[test]
fn surface_gh_users_merges_normalizes_case_and_removes_across_layers() {
    let tmp = TempDir::new().unwrap();
    let user_cfg = tmp.path().join("user.toml");
    let repo_dir = tmp.path().join("repo");
    let explicit_cfg = tmp.path().join("explicit.toml");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let empty = load_layered_from(&repo_dir, None, None).unwrap();
    assert!(empty.config.surface.gh_users.is_empty());

    std::fs::write(
        &user_cfg,
        r#"
[surface.gh_users]
"  DNF0  " = "  dnf0  "
Acme-Corp = "work-acct"
Legacy-Org = "oldacct"
"#,
    )
    .unwrap();
    std::fs::write(repo_dir.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();

    let from_user = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(from_user.config.surface.gh_users.len(), 3);
    assert_eq!(
        from_user
            .config
            .surface
            .gh_users
            .get("dnf0")
            .map(String::as_str),
        Some("dnf0")
    );
    assert_eq!(
        from_user
            .config
            .surface
            .gh_users
            .get("acme-corp")
            .map(String::as_str),
        Some("work-acct")
    );
    assert_eq!(
        from_user
            .config
            .surface
            .gh_users
            .get("legacy-org")
            .map(String::as_str),
        Some("oldacct")
    );

    std::fs::write(
        repo_dir.join("blyte.toml"),
        r#"
[surface.gh_users]
ACME-CORP = "  work-repo\t"
legacy-org = ""
Partner-Org = "partner"
"#,
    )
    .unwrap();

    let from_repo = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(from_repo.config.surface.gh_users.len(), 3);
    assert_eq!(
        from_repo
            .config
            .surface
            .gh_users
            .get("dnf0")
            .map(String::as_str),
        Some("dnf0")
    );
    assert_eq!(
        from_repo
            .config
            .surface
            .gh_users
            .get("acme-corp")
            .map(String::as_str),
        Some("work-repo")
    );
    assert!(!from_repo.config.surface.gh_users.contains_key("legacy-org"));
    assert_eq!(
        from_repo
            .config
            .surface
            .gh_users
            .get("partner-org")
            .map(String::as_str),
        Some("partner")
    );

    std::fs::write(
        &explicit_cfg,
        r#"
[surface.gh_users]
DNF0 = "   \t "
partner-org = "partner-override"
"#,
    )
    .unwrap();

    let from_explicit = load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
    assert_eq!(from_explicit.config.surface.gh_users.len(), 2);
    assert!(!from_explicit.config.surface.gh_users.contains_key("dnf0"));
    assert_eq!(
        from_explicit
            .config
            .surface
            .gh_users
            .get("acme-corp")
            .map(String::as_str),
        Some("work-repo")
    );
    assert_eq!(
        from_explicit
            .config
            .surface
            .gh_users
            .get("partner-org")
            .map(String::as_str),
        Some("partner-override")
    );

    std::fs::write(
        repo_dir.join("blyte.toml"),
        "[surface.gh_users]\nnonexistent = \"\"\n",
    )
    .unwrap();
    let cleared_only = load_layered_from(&repo_dir, None, None).unwrap();
    assert!(cleared_only.config.surface.gh_users.is_empty());
}

#[test]
fn surface_gh_users_rejects_empty_owner_whitespace_and_control_chars() {
    let tmp = TempDir::new().unwrap();
    let repo_dir = tmp.path().join("repo");
    std::fs::create_dir_all(&repo_dir).unwrap();
    let repo_toml = repo_dir.join("blyte.toml");

    let bad_owners = [
        "\"\" = \"dnf0\"",
        "\"   \\t \" = \"dnf0\"",
        "\"my org\" = \"dnf0\"",
        "\"my\\torg\" = \"dnf0\"",
        "\"my\\u00a0org\" = \"dnf0\"",
        "\"org\\n\" = \"dnf0\"",
        "\"my\\norg\" = \"dnf0\"",
        "\"my\\rorg\" = \"dnf0\"",
        "\"my\\u0000org\" = \"dnf0\"",
        "\"\\u001borg\" = \"dnf0\"",
    ];

    for entry in bad_owners {
        std::fs::write(&repo_toml, format!("[surface.gh_users]\n{entry}\n")).unwrap();
        let err = load_layered_from(&repo_dir, None, None).unwrap_err();
        assert!(
            err.contains(&repo_toml.display().to_string()) && err.contains("gh_users"),
            "expected config error naming path and gh_users for owner entry {entry}, got: {err}"
        );
    }

    let bad_users = [
        "dnf0 = \"dn f0\"",
        "dnf0 = \"dn\\tf0\"",
        "dnf0 = \"dn\\u00a0f0\"",
        "dnf0 = \"dnf0\\n\"",
        "dnf0 = \"dn\\nf0\"",
        "dnf0 = \"dn\\rf0\"",
        "dnf0 = \"dn\\u0000f0\"",
        "dnf0 = \"\\u001bdnf0\"",
    ];

    for entry in bad_users {
        std::fs::write(&repo_toml, format!("[surface.gh_users]\n{entry}\n")).unwrap();
        let err = load_layered_from(&repo_dir, None, None).unwrap_err();
        assert!(
            err.contains(&repo_toml.display().to_string()) && err.contains("gh_users"),
            "expected config error naming path and gh_users for user entry {entry}, got: {err}"
        );
    }

    std::fs::remove_file(&repo_toml).unwrap();
    let bad_user_cfg = tmp.path().join("bad-user.toml");
    std::fs::write(&bad_user_cfg, "[surface.gh_users]\ndnf0 = \"bad user\"\n").unwrap();
    let user_err = load_layered_from(&repo_dir, Some(&bad_user_cfg), None).unwrap_err();
    assert!(
        user_err.contains(&bad_user_cfg.display().to_string()) && user_err.contains("gh_users"),
        "expected user config error naming path and gh_users, got: {user_err}"
    );
}

#[test]
fn surface_permission_mode_and_yolo_layered_precedence_and_cli_parsing() {
    use blyte_cli::config::{PermissionMode, SurfaceConfig};
    use blyte_cli::serve::resolve_initial_permission_mode;

    let tmp = TempDir::new().unwrap();
    let user_cfg = tmp.path().join("user.toml");
    let repo_dir = tmp.path().join("repo");
    let explicit_cfg = tmp.path().join("explicit.toml");
    std::fs::create_dir_all(&repo_dir).unwrap();

    let empty = load_layered_from(&repo_dir, None, None).unwrap();
    assert_eq!(empty.config.surface.permission_mode, None);
    assert!(!empty.config.surface.yolo);
    assert_eq!(
        empty.config.surface.effective_permission_mode(),
        PermissionMode::Ask
    );

    std::fs::write(&user_cfg, "[surface]\nyolo = true\n").unwrap();
    let user_yolo = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(user_yolo.config.surface.permission_mode, None);
    assert!(user_yolo.config.surface.yolo);
    assert_eq!(
        user_yolo.config.surface.effective_permission_mode(),
        PermissionMode::Auto
    );

    std::fs::write(
        repo_dir.join("blyte.toml"),
        "[surface]\npermission_mode = \"trusted\"\n",
    )
    .unwrap();
    let repo_trusted = load_layered_from(&repo_dir, Some(&user_cfg), None).unwrap();
    assert_eq!(
        repo_trusted.config.surface.permission_mode,
        Some(PermissionMode::Trusted)
    );
    assert!(repo_trusted.config.surface.yolo);
    assert_eq!(
        repo_trusted.config.surface.effective_permission_mode(),
        PermissionMode::Trusted
    );

    std::fs::write(&explicit_cfg, "[surface]\npermission_mode = \"ask\"\n").unwrap();
    let explicit_ask = load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).unwrap();
    assert_eq!(
        explicit_ask.config.surface.permission_mode,
        Some(PermissionMode::Ask)
    );
    assert_eq!(
        explicit_ask.config.surface.effective_permission_mode(),
        PermissionMode::Ask
    );

    std::fs::write(&explicit_cfg, "[surface]\npermission_mode = \"bogus\"\n").unwrap();
    assert!(load_layered_from(&repo_dir, Some(&user_cfg), Some(&explicit_cfg)).is_err());

    let cli_trusted = Cli::try_parse_from(["blyte", "--mode", "trusted"]).unwrap();
    assert_eq!(cli_trusted.mode, Some(PermissionMode::Trusted));
    assert!(!cli_trusted.yolo);

    let cli_auto = Cli::try_parse_from(["blyte", "--mode", "auto"]).unwrap();
    assert_eq!(cli_auto.mode, Some(PermissionMode::Auto));

    let cli_ask = Cli::try_parse_from(["blyte", "--mode", "ask", "--yolo"]).unwrap();
    assert_eq!(cli_ask.mode, Some(PermissionMode::Ask));
    assert!(cli_ask.yolo);

    assert!(Cli::try_parse_from(["blyte", "--mode", "invalid"]).is_err());

    let cfg_trusted = SurfaceConfig {
        permission_mode: Some(PermissionMode::Trusted),
        yolo: false,
        ..Default::default()
    };
    let cfg_yolo = SurfaceConfig {
        permission_mode: None,
        yolo: true,
        ..Default::default()
    };
    assert_eq!(
        resolve_initial_permission_mode(
            &SurfaceArgs {
                mode: Some(PermissionMode::Ask),
                yolo: true,
                ..Default::default()
            },
            &cfg_yolo,
        ),
        PermissionMode::Ask
    );
    assert_eq!(
        resolve_initial_permission_mode(
            &SurfaceArgs {
                mode: None,
                yolo: true,
                ..Default::default()
            },
            &cfg_trusted,
        ),
        PermissionMode::Auto
    );
    assert_eq!(
        resolve_initial_permission_mode(&SurfaceArgs::default(), &cfg_trusted),
        PermissionMode::Trusted
    );
    assert_eq!(
        resolve_initial_permission_mode(&SurfaceArgs::default(), &cfg_yolo),
        PermissionMode::Auto
    );
    assert_eq!(
        resolve_initial_permission_mode(&SurfaceArgs::default(), &SurfaceConfig::default()),
        PermissionMode::Ask
    );
}
