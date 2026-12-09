//! Tests for `[[surface.auth_checks]]` config loading, user config merging, and CLI auth runner.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use blyte_cli::auth_checks::{
    run_custom_auth_check, run_custom_auth_login, run_custom_auth_login_streaming,
};
use blyte_cli::config::{
    load, load_auth_checks_with_user_path, load_user_auth_checks_from, user_auth_checks_path_from,
    CustomAuthCheckConfig, DEFAULT_CUSTOM_AUTH_CHECK_TIMEOUT_SECS,
};

#[test]
fn test_auth_checks_parse_and_defaults() {
    let tmp_absent = tempfile::tempdir().unwrap();
    std::fs::write(tmp_absent.path().join("blyte.toml"), "[dispatch]\n").unwrap();
    let cfg_absent = load(tmp_absent.path())
        .unwrap()
        .expect("should load blyte.toml");
    assert!(cfg_absent.surface.auth_checks.is_empty());

    let tmp_populated = tempfile::tempdir().unwrap();
    std::fs::write(
        tmp_populated.path().join("blyte.toml"),
        r#"
[[surface.auth_checks]]
name = "AWS SSO"
check = "aws-sso list --check"
login = "aws-sso login -S default"

[[surface.auth_checks]]
name = "GitHub"
check = "gh auth status"
login = "gh auth login"
timeout_secs = 25

[[surface.auth_checks]]
name = "FastCheck"
check = "true"
login = "true"
timeout_secs = 0

[[surface.auth_checks]]
name = "SlowCheck"
check = "true"
login = "true"
timeout_secs = 999
"#,
    )
    .unwrap();
    let cfg = load(tmp_populated.path())
        .unwrap()
        .expect("should load blyte.toml");
    assert_eq!(cfg.surface.auth_checks.len(), 4);

    let aws = &cfg.surface.auth_checks[0];
    assert_eq!(aws.name, "AWS SSO");
    assert_eq!(aws.check, "aws-sso list --check");
    assert_eq!(aws.login, "aws-sso login -S default");
    assert_eq!(aws.timeout_secs, None);
    assert_eq!(
        aws.effective_timeout_secs(),
        DEFAULT_CUSTOM_AUTH_CHECK_TIMEOUT_SECS
    );

    let gh = &cfg.surface.auth_checks[1];
    assert_eq!(gh.name, "GitHub");
    assert_eq!(gh.timeout_secs, Some(25));
    assert_eq!(gh.effective_timeout_secs(), 25);

    let fast = &cfg.surface.auth_checks[2];
    assert_eq!(fast.timeout_secs, Some(1));
    assert_eq!(fast.effective_timeout_secs(), 1);

    let slow = &cfg.surface.auth_checks[3];
    assert_eq!(slow.timeout_secs, Some(60));
    assert_eq!(slow.effective_timeout_secs(), 60);

    let serialized = serde_json::to_string(aws).unwrap();
    let deserialized: CustomAuthCheckConfig = serde_json::from_str(&serialized).unwrap();
    assert_eq!(&deserialized, aws);
}

#[test]
fn test_auth_checks_validation_errors() {
    let cases = [
        (
            "[[surface.auth_checks]]\nname = \"  \"\ncheck = \"true\"\nlogin = \"true\"\n",
            "name",
        ),
        (
            "[[surface.auth_checks]]\nname = \"AWS\"\ncheck = \" \"\nlogin = \"aws-sso login\"\n",
            "check",
        ),
        (
            "[[surface.auth_checks]]\nname = \"AWS\"\ncheck = \"aws-sso list\"\nlogin = \"\"\n",
            "login",
        ),
        (
            "[[surface.auth_checks]]\nname = \"AWS\"\ncheck = \"true\"\nlogin = \"true\"\ntimeout = 10\n",
            "timeout",
        ),
    ];

    for (toml_body, expected_substr) in cases {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(tmp.path().join("blyte.toml"), toml_body).unwrap();
        let err = load(tmp.path()).unwrap_err();
        assert!(
            err.contains(expected_substr),
            "expected error containing `{expected_substr}`, got: {err}"
        );
    }
}

#[test]
fn test_auth_checks_user_config_and_merge_precedence() {
    assert_eq!(
        user_auth_checks_path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
        Some(PathBuf::from("/xdg/blyte/auth-checks.toml"))
    );
    assert_eq!(
        user_auth_checks_path_from(None, Some(OsStr::new("/home/u"))),
        Some(PathBuf::from("/home/u/.config/blyte/auth-checks.toml"))
    );
    assert_eq!(
        user_auth_checks_path_from(Some(OsStr::new("")), Some(OsStr::new(""))),
        None
    );

    let tmp = tempfile::tempdir().unwrap();
    let missing_user = tmp.path().join("does-not-exist.toml");
    assert!(load_user_auth_checks_from(&missing_user)
        .unwrap()
        .is_empty());

    let user_file = tmp.path().join("auth-checks.toml");
    std::fs::write(
        &user_file,
        r#"
[[auth_checks]]
name = "AWS SSO"
check = "aws-sso list --user"
login = "aws-sso login --user"

[[surface.auth_checks]]
name = "GitHub"
check = "gh auth status"
login = "gh auth login"
"#,
    )
    .unwrap();

    let repo_without_toml = tempfile::tempdir().unwrap();
    let only_user =
        load_auth_checks_with_user_path(repo_without_toml.path(), Some(&user_file)).unwrap();
    assert_eq!(only_user.len(), 2);
    assert_eq!(only_user[0].name, "AWS SSO");
    assert_eq!(only_user[1].name, "GitHub");

    let repo_with_override = tempfile::tempdir().unwrap();
    std::fs::write(
        repo_with_override.path().join("blyte.toml"),
        r#"
[[surface.auth_checks]]
name = "AWS SSO"
check = "aws-sso list --repo"
login = "aws-sso login --repo"
timeout_secs = 10

[[surface.auth_checks]]
name = "Vault"
check = "vault token lookup"
login = "vault login"
"#,
    )
    .unwrap();

    let merged =
        load_auth_checks_with_user_path(repo_with_override.path(), Some(&user_file)).unwrap();
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].name, "AWS SSO");
    assert_eq!(merged[0].check, "aws-sso list --repo");
    assert_eq!(merged[0].login, "aws-sso login --repo");
    assert_eq!(merged[0].timeout_secs, Some(10));
    assert_eq!(merged[1].name, "GitHub");
    assert_eq!(merged[1].check, "gh auth status");
    assert_eq!(merged[2].name, "Vault");
    assert_eq!(merged[2].check, "vault token lookup");

    let broken_user = tmp.path().join("broken.toml");
    std::fs::write(
        &broken_user,
        "[[auth_checks]]\nname = \"Bad\"\ncheck = \"\"\nlogin = \"x\"\n",
    )
    .unwrap();
    let err =
        load_auth_checks_with_user_path(repo_without_toml.path(), Some(&broken_user)).unwrap_err();
    assert!(
        err.contains("check"),
        "expected validation error for user config, got: {err}"
    );
}

#[test]
fn test_auth_checks_run_check_healthy_and_cwd() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join("marker.txt"), "ok").unwrap();

    let cfg = CustomAuthCheckConfig {
        name: "MarkerCheck".to_string(),
        check: "test -f marker.txt".to_string(),
        login: "echo login".to_string(),
        timeout_secs: Some(5),
    };
    let result = run_custom_auth_check(&cfg, tmp.path());
    assert_eq!(result.name, "MarkerCheck");
    assert!(result.healthy, "expected healthy, got: {result:?}");
    assert!(result.message.is_empty());
    assert_eq!(result.login_command, "echo login");
    assert!(result.can_reauth);

    let no_login_cfg = CustomAuthCheckConfig {
        name: "NoLogin".to_string(),
        check: "exit 0".to_string(),
        login: "   ".to_string(),
        timeout_secs: None,
    };
    let no_login_res = run_custom_auth_check(&no_login_cfg, tmp.path());
    assert!(no_login_res.healthy);
    assert!(!no_login_res.can_reauth);
    assert!(no_login_res.login_command.is_empty());
}

#[test]
fn test_auth_checks_run_check_unhealthy_stderr_and_redaction() {
    let tmp = tempfile::tempdir().unwrap();

    let stderr_cfg = CustomAuthCheckConfig {
        name: "AWS SSO".to_string(),
        check: "echo 'SSO session expired for profile default' >&2; exit 2".to_string(),
        login: "aws-sso login -S default".to_string(),
        timeout_secs: Some(5),
    };
    let stderr_res = run_custom_auth_check(&stderr_cfg, tmp.path());
    assert!(!stderr_res.healthy);
    assert_eq!(stderr_res.name, "AWS SSO");
    assert!(
        stderr_res.message.contains("SSO session expired"),
        "expected captured stderr, got: {}",
        stderr_res.message
    );
    assert_eq!(stderr_res.login_command, "aws-sso login -S default");
    assert!(stderr_res.can_reauth);

    let stdout_fallback_cfg = CustomAuthCheckConfig {
        name: "StdoutCheck".to_string(),
        check: "echo 'token expired on stdout'; exit 1".to_string(),
        login: "my-cli login".to_string(),
        timeout_secs: Some(5),
    };
    let stdout_res = run_custom_auth_check(&stdout_fallback_cfg, tmp.path());
    assert!(!stdout_res.healthy);
    assert!(
        stdout_res.message.contains("token expired on stdout"),
        "expected stdout summary, got: {}",
        stdout_res.message
    );

    let silent_fail_cfg = CustomAuthCheckConfig {
        name: "SilentFail".to_string(),
        check: "exit 7".to_string(),
        login: "my-cli login".to_string(),
        timeout_secs: Some(5),
    };
    let silent_res = run_custom_auth_check(&silent_fail_cfg, tmp.path());
    assert!(!silent_res.healthy);
    assert!(
        silent_res.message.contains("exit code 7"),
        "expected exit code in message, got: {}",
        silent_res.message
    );

    let fake_gh_token = format!("ghp_{}", "a".repeat(36));
    let secret_cfg = CustomAuthCheckConfig {
        name: "SecretLeak".to_string(),
        check: format!(
            "echo 'auth failed for {fake_gh_token} Bearer supersecrettoken999' >&2; exit 1"
        ),
        login: "gh auth login".to_string(),
        timeout_secs: Some(5),
    };
    let secret_res = run_custom_auth_check(&secret_cfg, tmp.path());
    assert!(!secret_res.healthy);
    assert!(
        !secret_res.message.contains(&fake_gh_token),
        "GitHub token must be redacted, got: {}",
        secret_res.message
    );
    assert!(
        !secret_res.message.contains("supersecrettoken999"),
        "Bearer token must be redacted, got: {}",
        secret_res.message
    );

    let long_cfg = CustomAuthCheckConfig {
        name: "LongErr".to_string(),
        check: "printf 'x%.0s' $(seq 1 1000) >&2; exit 1".to_string(),
        login: "true".to_string(),
        timeout_secs: Some(5),
    };
    let long_res = run_custom_auth_check(&long_cfg, tmp.path());
    assert!(!long_res.healthy);
    assert!(
        long_res.message.chars().count() <= 401,
        "message should be bounded, got {} chars",
        long_res.message.chars().count()
    );
    assert!(long_res.message.ends_with('…'));
}

#[test]
fn test_auth_checks_run_check_timeout_kills_child() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = CustomAuthCheckConfig {
        name: "HangingCheck".to_string(),
        check: "sleep 30".to_string(),
        login: "my-cli login".to_string(),
        timeout_secs: Some(1),
    };

    let started = Instant::now();
    let result = run_custom_auth_check(&cfg, tmp.path());
    let elapsed = started.elapsed();

    assert!(!result.healthy);
    assert!(
        result.message.contains("timed out"),
        "expected timeout message, got: {}",
        result.message
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "timeout cleanup should not wait for child sleep; took {elapsed:?}"
    );
}

#[test]
fn test_auth_checks_run_check_spawn_and_empty_errors() {
    let missing_dir = Path::new("/nonexistent/blyte-auth-check-test-dir-999999");
    let cfg = CustomAuthCheckConfig {
        name: "MissingCwd".to_string(),
        check: "true".to_string(),
        login: "true".to_string(),
        timeout_secs: Some(5),
    };
    let res = run_custom_auth_check(&cfg, missing_dir);
    assert!(!res.healthy);
    assert!(
        res.message.contains("failed to start"),
        "expected spawn error message, got: {}",
        res.message
    );

    let tmp = tempfile::tempdir().unwrap();
    let empty_cfg = CustomAuthCheckConfig {
        name: "EmptyCheck".to_string(),
        check: "   ".to_string(),
        login: "true".to_string(),
        timeout_secs: Some(5),
    };
    let empty_res = run_custom_auth_check(&empty_cfg, tmp.path());
    assert!(!empty_res.healthy);
    assert!(
        empty_res.message.contains("empty check command"),
        "expected empty check error, got: {}",
        empty_res.message
    );
}

#[test]
fn test_auth_checks_run_login_ok_err_and_timeout() {
    let tmp = tempfile::tempdir().unwrap();

    let ok_cfg = CustomAuthCheckConfig {
        name: "AWS SSO".to_string(),
        check: "true".to_string(),
        login: "touch logged_in.txt".to_string(),
        timeout_secs: None,
    };
    run_custom_auth_login(&ok_cfg, tmp.path(), Duration::from_secs(5))
        .expect("login command exiting 0 should succeed");
    assert!(tmp.path().join("logged_in.txt").exists());

    let fail_cfg = CustomAuthCheckConfig {
        name: "AWS SSO".to_string(),
        check: "true".to_string(),
        login: "echo 'browser login cancelled by user' >&2; exit 3".to_string(),
        timeout_secs: None,
    };
    let err = run_custom_auth_login(&fail_cfg, tmp.path(), Duration::from_secs(5)).unwrap_err();
    assert!(
        err.contains("exit code 3") && err.contains("browser login cancelled"),
        "expected exit code and stderr detail, got: {err}"
    );

    let timeout_cfg = CustomAuthCheckConfig {
        name: "SlowLogin".to_string(),
        check: "true".to_string(),
        login: "sleep 30".to_string(),
        timeout_secs: None,
    };
    let started = Instant::now();
    let timeout_err =
        run_custom_auth_login(&timeout_cfg, tmp.path(), Duration::from_millis(200)).unwrap_err();
    assert!(
        timeout_err.contains("timed out"),
        "expected timeout error, got: {timeout_err}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "login timeout should kill child quickly"
    );

    let empty_login_cfg = CustomAuthCheckConfig {
        name: "NoLogin".to_string(),
        check: "true".to_string(),
        login: "  ".to_string(),
        timeout_secs: None,
    };
    let empty_err =
        run_custom_auth_login(&empty_login_cfg, tmp.path(), Duration::from_secs(5)).unwrap_err();
    assert!(
        empty_err.contains("no login command"),
        "expected empty login error, got: {empty_err}"
    );
}

#[test]
fn test_auth_checks_redactor_failure_fails_loudly_without_leaking_output() {
    let tmp = tempfile::tempdir().unwrap();
    let env_dir = tmp.path().join(".env");
    std::fs::create_dir(&env_dir).unwrap();
    let env_dir_str = env_dir.display().to_string();

    let cfg = CustomAuthCheckConfig {
        name: "RedactorFail".to_string(),
        check: "echo 'RAW_UNREDACTED_CHECK_SECRET_987654321' >&2; exit 2".to_string(),
        login: "echo 'RAW_UNREDACTED_LOGIN_SECRET_987654321' >&2; exit 3".to_string(),
        timeout_secs: Some(5),
    };

    let check_res = run_custom_auth_check(&cfg, tmp.path());
    assert!(!check_res.healthy);
    assert!(
        check_res
            .message
            .contains("failed to initialize secret redactor"),
        "expected redactor error in check message, got: {}",
        check_res.message
    );
    assert!(
        check_res.message.contains(&env_dir_str),
        "expected unreadable .env path `{env_dir_str}` in check message, got: {}",
        check_res.message
    );
    assert!(
        !check_res
            .message
            .contains("RAW_UNREDACTED_CHECK_SECRET_987654321"),
        "unredacted check output must not leak when redactor fails, got: {}",
        check_res.message
    );

    let login_err = run_custom_auth_login(&cfg, tmp.path(), Duration::from_secs(5)).unwrap_err();
    assert!(
        login_err.contains("failed to initialize secret redactor"),
        "expected redactor error in login error, got: {login_err}"
    );
    assert!(
        login_err.contains(&env_dir_str),
        "expected unreadable .env path `{env_dir_str}` in login error, got: {login_err}"
    );
    assert!(
        !login_err.contains("RAW_UNREDACTED_LOGIN_SECRET_987654321"),
        "unredacted login output must not leak when redactor fails, got: {login_err}"
    );

    let timeout_secret_cfg = CustomAuthCheckConfig {
        name: "RedactorFailTimeout".to_string(),
        check: "true".to_string(),
        login: "echo 'RAW_UNREDACTED_TIMEOUT_SECRET_987654321'; sleep 30".to_string(),
        timeout_secs: Some(5),
    };
    let leaked_live = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let leaked_live_cb = std::sync::Arc::clone(&leaked_live);
    let timeout_err = run_custom_auth_login_streaming(
        &timeout_secret_cfg,
        tmp.path(),
        Duration::from_millis(250),
        move |line| {
            leaked_live_cb.lock().unwrap().push(line.to_string());
        },
    )
    .unwrap_err();
    assert!(
        leaked_live.lock().unwrap().is_empty(),
        "live callback must not receive unredacted lines when redactor fails"
    );
    assert!(
        timeout_err.contains("timed out")
            && timeout_err.contains("failed to initialize secret redactor"),
        "expected redactor error in timeout message, got: {timeout_err}"
    );
    assert!(
        !timeout_err.contains("RAW_UNREDACTED_TIMEOUT_SECRET_987654321"),
        "unredacted timeout output must not leak when redactor fails, got: {timeout_err}"
    );
}

#[test]
fn test_auth_checks_login_streams_redacted_lines_live_before_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let release_file = tmp.path().join("release.flag");
    let fake_gh_token = format!("ghp_{}", "a".repeat(36));

    let cfg = CustomAuthCheckConfig {
        name: "AWS SSO".to_string(),
        check: "true".to_string(),
        login: format!(
            "echo 'Open https://device.sso.example.com/login'; \
             echo 'Code: ABCD-EFGH Bearer supersecret999 {fake_gh_token}'; \
             echo 'Waiting for browser confirmation' >&2; \
             while [ ! -f '{}' ]; do sleep 0.02; done",
            release_file.display()
        ),
        timeout_secs: None,
    };

    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let cwd = tmp.path().to_path_buf();
    let handle = std::thread::spawn(move || {
        run_custom_auth_login_streaming(&cfg, &cwd, Duration::from_secs(25), move |line| {
            let _ = tx.send(line.to_string());
        })
    });

    let mut received = Vec::new();
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match rx.recv_timeout(remaining) {
            Ok(line) => {
                received.push(line);
                let joined = received.join("\n");
                if joined.contains("https://device.sso.example.com/login")
                    && joined.contains("ABCD-EFGH")
                    && joined.contains("Waiting for browser confirmation")
                {
                    break;
                }
            }
            Err(_) => break,
        }
    }

    assert!(
        !handle.is_finished(),
        "login command should still be running when live lines arrive"
    );
    let live_joined = received.join("\n");
    assert!(
        live_joined.contains("https://device.sso.example.com/login"),
        "expected device URL in live output, got: {live_joined}"
    );
    assert!(
        live_joined.contains("ABCD-EFGH"),
        "expected device code in live output, got: {live_joined}"
    );
    assert!(
        live_joined.contains("Waiting for browser confirmation"),
        "expected stderr line in live output, got: {live_joined}"
    );
    assert!(
        !live_joined.contains("supersecret999"),
        "Bearer token must be redacted in live output, got: {live_joined}"
    );
    assert!(
        !live_joined.contains(&fake_gh_token),
        "GitHub token must be redacted in live output, got: {live_joined}"
    );

    std::fs::write(&release_file, "done\n").unwrap();
    handle
        .join()
        .unwrap()
        .expect("login command should succeed after release");
}

#[test]
fn test_auth_checks_login_timeout_includes_redacted_tail() {
    let tmp = tempfile::tempdir().unwrap();
    let fake_gh_token = format!("ghp_{}", "b".repeat(36));
    let long_prefix = "p".repeat(500);

    let cfg = CustomAuthCheckConfig {
        name: "DeviceCodeSSO".to_string(),
        check: "true".to_string(),
        login: format!(
            "echo '{long_prefix}'; \
             echo 'Open https://device.sso.example.com/verify code WXYZ-5678'; \
             echo 'token Bearer timeoutsecret123 {fake_gh_token}' >&2; \
             sleep 30"
        ),
        timeout_secs: None,
    };

    let started = Instant::now();
    let err = run_custom_auth_login(&cfg, tmp.path(), Duration::from_millis(1000)).unwrap_err();
    let elapsed = started.elapsed();

    assert!(
        elapsed < Duration::from_secs(15),
        "timeout should terminate child quickly, took {elapsed:?}"
    );
    assert!(err.contains("timed out"), "expected timeout error: {err}");
    assert!(
        err.contains("https://device.sso.example.com/verify"),
        "expected device URL in timeout tail, got: {err}"
    );
    assert!(
        err.contains("WXYZ-5678"),
        "expected device code in timeout tail, got: {err}"
    );
    assert!(
        !err.contains("timeoutsecret123"),
        "Bearer secret must be redacted in timeout tail, got: {err}"
    );
    assert!(
        !err.contains(&fake_gh_token),
        "GitHub token must be redacted in timeout tail, got: {err}"
    );
}

#[test]
fn test_auth_checks_login_timeout_surfaces_reader_thread_panic() {
    let tmp = tempfile::tempdir().unwrap();
    let cfg = CustomAuthCheckConfig {
        name: "PanickingStream".to_string(),
        check: "true".to_string(),
        login: "echo 'trigger stdout line'; sleep 30".to_string(),
        timeout_secs: None,
    };

    let err =
        run_custom_auth_login_streaming(&cfg, tmp.path(), Duration::from_millis(500), |_line| {
            panic!("boom in live callback");
        })
        .unwrap_err();
    assert!(
        err.contains("output error") && err.contains("stdout") && err.contains("panicked"),
        "expected reader thread panic to be surfaced on timeout, got: {err}"
    );
}
