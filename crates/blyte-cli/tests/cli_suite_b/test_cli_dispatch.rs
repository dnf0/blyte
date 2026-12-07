use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;

use blyte_cli::cli::Cli;
use clap::Parser;

#[test]
fn test_parse_no_args_launches_interactive() {
    let cli = Cli::try_parse_from(["blyte"]).expect("should parse");
    assert_eq!(cli.prompt, None);
    assert_eq!(cli.context, "folded");
    assert_eq!(cli.max_turns, 25);
    assert_eq!(cli.max_gates, 10);
    assert!(cli.rollback);
    assert_eq!(cli.model, None);
    assert_eq!(cli.container, None);
}

#[test]
fn test_parse_single_shot_prompt() {
    let cli = Cli::try_parse_from([
        "blyte",
        "fix issue",
        "--gate",
        "pytest",
        "--context",
        "conversational",
    ])
    .expect("should parse");
    assert_eq!(cli.prompt, Some("fix issue".to_string()));
    assert_eq!(cli.gate, Some("pytest".to_string()));
    assert_eq!(cli.context, "conversational");
}

#[test]
fn test_parse_custom_execution_flags() {
    let cli = Cli::try_parse_from([
        "blyte",
        "solve bug",
        "--model",
        "gemini-2.5-pro",
        "--container",
        "docker-workspace",
        "--max-turns",
        "42",
        "--max-gates",
        "10",
        "--rollback",
    ])
    .expect("should parse");
    assert_eq!(cli.prompt.as_deref(), Some("solve bug"));
    assert_eq!(cli.model.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(cli.container.as_deref(), Some("docker-workspace"));
    assert_eq!(cli.max_turns, 42);
    assert_eq!(cli.max_gates, 10);
    assert!(cli.rollback);
}

#[test]
fn test_parse_rollback_disabled() {
    let cli_eq = Cli::try_parse_from(["blyte", "task", "--rollback=false"]).expect("should parse");
    assert!(!cli_eq.rollback);

    let cli_preceding =
        Cli::try_parse_from(["blyte", "--rollback=false", "task"]).expect("should parse");
    assert!(!cli_preceding.rollback);
    assert_eq!(cli_preceding.prompt.as_deref(), Some("task"));

    let cli_true = Cli::try_parse_from(["blyte", "--rollback=true", "task"]).expect("should parse");
    assert!(cli_true.rollback);
    assert_eq!(cli_true.prompt.as_deref(), Some("task"));

    let cli_flag_preceding =
        Cli::try_parse_from(["blyte", "--rollback", "task"]).expect("should parse");
    assert!(cli_flag_preceding.rollback);
    assert_eq!(cli_flag_preceding.prompt.as_deref(), Some("task"));
}

#[test]
fn test_context_validation() {
    let cli = Cli::try_parse_from(["blyte", "task", "--context", "conversational"])
        .expect("should parse");
    assert_eq!(cli.context, "conversational");

    let invalid = Cli::try_parse_from(["blyte", "task", "--context", "invalid-strategy"]);
    assert!(
        invalid.is_err(),
        "invalid context strategy must be rejected"
    );
}

#[test]
fn test_sandbox_flag() {
    let default = Cli::try_parse_from(["blyte", "task"]).expect("should parse");
    assert_eq!(default.sandbox, "on");

    let on = Cli::try_parse_from(["blyte", "task", "--sandbox", "on"]).expect("should parse");
    assert_eq!(on.sandbox, "on");

    let off = Cli::try_parse_from(["blyte", "task", "--sandbox", "off"]).expect("should parse");
    assert_eq!(off.sandbox, "off");

    let off_eq = Cli::try_parse_from(["blyte", "task", "--sandbox=off"]).expect("should parse");
    assert_eq!(off_eq.sandbox, "off");

    let invalid = Cli::try_parse_from(["blyte", "task", "--sandbox", "maybe"]);
    assert!(invalid.is_err(), "invalid sandbox option must be rejected");
}

#[cfg(unix)]
fn init_dispatch_repo() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    for args in [
        &["init", "-q", "-b", "main"][..],
        &["config", "user.email", "t@t"],
        &["config", "user.name", "t"],
    ] {
        assert!(Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .status()
            .unwrap()
            .success());
    }
    std::fs::write(dir.path().join("f.txt"), "a\n").unwrap();
    std::fs::write(dir.path().join("task.md"), "Do nothing.\n").unwrap();
    assert!(Command::new("git")
        .args(["add", "."])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-qm", "init", "--no-gpg-sign"])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success());
    dir
}

#[cfg(unix)]
fn write_fake_gcloud(bin_dir: &Path, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    std::fs::create_dir_all(bin_dir).unwrap();
    let script_path = bin_dir.join("gcloud");
    std::fs::write(&script_path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

#[cfg(unix)]
fn path_with_prefix(prefix: &Path) -> String {
    let existing = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".to_string());
    format!("{}:{existing}", prefix.display())
}

#[cfg(unix)]
fn branch_exists(repo: &Path, branch: &str) -> bool {
    let out = Command::new("git")
        .args(["branch", "--list", branch])
        .current_dir(repo)
        .output()
        .unwrap();
    !String::from_utf8_lossy(&out.stdout).trim().is_empty()
}

#[cfg(unix)]
fn base_dispatch_command(repo: &Path, id: &str, extra_args: &[&str]) -> Command {
    let home = repo.join(".git/test-home");
    std::fs::create_dir_all(&home).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_blyte"));
    cmd.args([
        "dispatch",
        id,
        "task.md",
        "--gate",
        "true",
        "--max-turns",
        "0",
        "--no-base-check",
        "--sandbox",
        "off",
    ]);
    cmd.args(extra_args);
    cmd.current_dir(repo)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", home.join(".config"))
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .env("BLYTE_GATE_SLOT_DIR", repo.join(".git/gate-slots"))
        .env_remove("BLYTE_MODEL_SHELL")
        .env_remove("BLYTE_SKIP_AUTH_HEALTH_CHECK")
        .env_remove("BLYTE_MODEL")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_API_KEY")
        .env_remove("OLLAMA_HOST")
        .env_remove("GOOGLE_CLOUD_PROJECT")
        .env_remove("CLOUDSDK_CORE_PROJECT");
    cmd
}

#[cfg(unix)]
#[test]
fn dispatch_fast_fails_before_worktree_on_expired_vertex_adc() {
    let repo = init_dispatch_repo();
    let fake_bin = repo.path().join(".git/fake-bin");
    write_fake_gcloud(
        &fake_bin,
        "echo 'ERROR: (gcloud.auth.application-default.print-access-token) Reauthentication is needed (invalid_grant: ya29.secret_should_not_leak). Please run: gcloud auth application-default login' >&2\nexit 1",
    );

    let out = base_dispatch_command(
        repo.path(),
        "AUTH_EXP",
        &["--model", "vertex/gemini-2.5-pro"],
    )
    .env("GOOGLE_CLOUD_PROJECT", "demo-project")
    .env("PATH", path_with_prefix(&fake_bin))
    .output()
    .unwrap();

    assert!(
        !out.status.success(),
        "expected non-zero exit when Vertex ADC is expired; stdout={}",
        String::from_utf8_lossy(&out.stdout)
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("gcloud auth application-default login"),
        "expected recovery command in stderr: {stderr}"
    );
    assert!(
        !stderr.contains("ya29.secret_should_not_leak"),
        "error message must not leak token material: {stderr}"
    );
    assert!(
        !repo.path().join(".wt/AUTH_EXP").exists(),
        "worktree must not be created when pre-dispatch auth fails"
    );
    assert!(
        !repo.path().join(".wt/AUTH_EXP.start.json").exists(),
        "start record must not be created when pre-dispatch auth fails"
    );
    assert!(
        !repo.path().join(".wt/AUTH_EXP.json").exists(),
        "summary record must not be created when pre-dispatch auth fails"
    );
    assert!(
        !branch_exists(repo.path(), "wip/AUTH_EXP"),
        "wip branch must not be created when pre-dispatch auth fails"
    );
}

#[cfg(unix)]
#[test]
fn dispatch_fast_fails_before_worktree_on_vertex_missing_project() {
    let repo = init_dispatch_repo();
    let out = base_dispatch_command(
        repo.path(),
        "AUTH_NOPROJ",
        &["--model", "vertex/gemini-2.5-pro"],
    )
    .output()
    .unwrap();

    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("GOOGLE_CLOUD_PROJECT"),
        "expected missing project error in stderr: {stderr}"
    );
    assert!(!repo.path().join(".wt/AUTH_NOPROJ").exists());
    assert!(!repo.path().join(".wt/AUTH_NOPROJ.start.json").exists());
    assert!(!branch_exists(repo.path(), "wip/AUTH_NOPROJ"));
}

#[cfg(unix)]
#[test]
fn dispatch_proceeds_when_vertex_adc_health_check_is_healthy() {
    let repo = init_dispatch_repo();
    let fake_bin = repo.path().join(".git/fake-bin");
    write_fake_gcloud(&fake_bin, "echo 'ya29.fake-healthy-token'\nexit 0");

    let out = base_dispatch_command(
        repo.path(),
        "AUTH_OK",
        &["--model", "vertex/gemini-2.5-pro"],
    )
    .env("GOOGLE_CLOUD_PROJECT", "demo-project")
    .env("PATH", path_with_prefix(&fake_bin))
    .output()
    .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("provider auth check failed"),
        "healthy Vertex ADC must not trigger pre-dispatch auth failure: {stderr}"
    );
    assert!(
        repo.path().join(".wt/AUTH_OK").exists(),
        "worktree should be created when auth is healthy; stderr={stderr}"
    );
    assert!(
        repo.path().join(".wt/AUTH_OK.start.json").exists(),
        "start record should be created when auth is healthy; stderr={stderr}"
    );
    assert!(
        branch_exists(repo.path(), "wip/AUTH_OK"),
        "wip branch should be created when auth is healthy"
    );
}

#[cfg(unix)]
#[test]
fn dispatch_skips_auth_health_check_for_local_mock_endpoint() {
    let repo = init_dispatch_repo();
    let fake_bin = repo.path().join(".git/fake-bin");
    let marker = repo.path().join(".git/gcloud-was-called");
    write_fake_gcloud(&fake_bin, &format!("touch '{}'\nexit 1", marker.display()));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let out = base_dispatch_command(repo.path(), "MOCK_OK", &[])
        .env("OPENAI_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("BLYTE_MODEL", "openai/gemini-3.8-flash")
        .env("PATH", path_with_prefix(&fake_bin))
        .output()
        .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !marker.exists(),
        "local mock endpoint must never invoke gcloud"
    );
    assert!(
        repo.path().join(".wt/MOCK_OK").exists(),
        "worktree should be created for local mock endpoint; stderr={stderr}"
    );
    assert!(
        repo.path().join(".wt/MOCK_OK.start.json").exists(),
        "start record should be created for local mock endpoint; stderr={stderr}"
    );
    assert!(branch_exists(repo.path(), "wip/MOCK_OK"));
    drop(listener);
}

#[cfg(unix)]
#[test]
fn dispatch_skips_auth_health_check_when_skip_env_is_set() {
    let repo = init_dispatch_repo();
    let fake_bin = repo.path().join(".git/fake-bin");
    let marker = repo.path().join(".git/gcloud-skip-called");
    write_fake_gcloud(
        &fake_bin,
        &format!(
            "touch '{}'\necho 'Reauthentication is needed' >&2\nexit 1",
            marker.display()
        ),
    );

    let out = base_dispatch_command(
        repo.path(),
        "SKIP_OK",
        &["--model", "vertex/gemini-2.5-pro"],
    )
    .env("GOOGLE_CLOUD_PROJECT", "demo-project")
    .env("BLYTE_SKIP_AUTH_HEALTH_CHECK", "1")
    .env("PATH", path_with_prefix(&fake_bin))
    .output()
    .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !marker.exists(),
        "BLYTE_SKIP_AUTH_HEALTH_CHECK=1 must bypass gcloud health probe"
    );
    assert!(
        repo.path().join(".wt/SKIP_OK.start.json").exists(),
        "dispatch should proceed when health check is explicitly skipped; stderr={stderr}"
    );
}

#[cfg(unix)]
#[test]
fn dispatch_does_not_fast_fail_on_transient_connectivity_error() {
    let repo = init_dispatch_repo();
    let fake_bin = repo.path().join(".git/fake-bin");
    write_fake_gcloud(
        &fake_bin,
        "echo 'ERROR: HTTPSConnectionPool: NameResolutionError temporary failure in name resolution' >&2\nexit 1",
    );

    let out = base_dispatch_command(
        repo.path(),
        "CONN_OK",
        &["--model", "vertex/gemini-2.5-pro"],
    )
    .env("GOOGLE_CLOUD_PROJECT", "demo-project")
    .env("PATH", path_with_prefix(&fake_bin))
    .output()
    .unwrap();

    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("provider auth check failed"),
        "transient connectivity error must not trigger pre-dispatch auth abort: {stderr}"
    );
    assert!(
        repo.path().join(".wt/CONN_OK.start.json").exists(),
        "dispatch should proceed on transient connectivity error; stderr={stderr}"
    );
}
