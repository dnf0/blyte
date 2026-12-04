use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use blyte_cli::dispatch::{
    apply_build_politeness_and_sccache, apply_build_politeness_and_sccache_with,
    default_cargo_build_jobs_for_cpus, find_sccache_in_path, resolve_cargo_build_jobs,
    resolve_sccache_config, sccache_socket_path, DEFAULT_SCCACHE_CACHE_SIZE,
    MAX_UNIX_SOCKET_PATH_BYTES,
};

#[test]
fn default_cargo_build_jobs_scales_with_cpus() {
    assert_eq!(default_cargo_build_jobs_for_cpus(0), 1);
    assert_eq!(default_cargo_build_jobs_for_cpus(1), 1);
    assert_eq!(default_cargo_build_jobs_for_cpus(2), 2);
    assert_eq!(default_cargo_build_jobs_for_cpus(3), 2);
    assert_eq!(default_cargo_build_jobs_for_cpus(4), 2);
    assert_eq!(default_cargo_build_jobs_for_cpus(6), 3);
    assert_eq!(default_cargo_build_jobs_for_cpus(8), 4);
    assert_eq!(default_cargo_build_jobs_for_cpus(12), 6);
    assert_eq!(default_cargo_build_jobs_for_cpus(16), 8);
}

#[test]
fn resolve_cargo_build_jobs_preserves_explicit_and_caller_overrides() {
    let empty = BTreeMap::new();
    assert_eq!(
        resolve_cargo_build_jobs(&empty, None, 12),
        Some("6".to_string())
    );
    assert_eq!(
        resolve_cargo_build_jobs(&empty, Some(std::ffi::OsStr::new("")), 8),
        Some("4".to_string())
    );
    assert_eq!(
        resolve_cargo_build_jobs(&empty, Some(std::ffi::OsStr::new("10")), 12),
        None
    );

    let mut explicit = BTreeMap::new();
    explicit.insert("CARGO_BUILD_JOBS".to_string(), "3".to_string());
    assert_eq!(resolve_cargo_build_jobs(&explicit, None, 12), None);
    assert_eq!(
        resolve_cargo_build_jobs(&explicit, Some(std::ffi::OsStr::new("10")), 12),
        None
    );
}

#[test]
fn resolve_sccache_config_auto_enables_and_respects_opt_outs() {
    let main_checkout = Path::new("/tmp/repo");
    let wt_dir = Path::new("/tmp/repo/.wt/TASK_1");
    let fake_bin = PathBuf::from("/usr/local/bin/sccache");
    let empty_env = BTreeMap::new();
    let no_caller = |_: &str| -> Option<OsString> { None };

    let cfg = resolve_sccache_config(
        main_checkout,
        wt_dir,
        &empty_env,
        &no_caller,
        Some(fake_bin.clone()),
    )
    .expect("sccache should auto-activate when binary is present");
    assert_eq!(cfg.rustc_wrapper, fake_bin);
    assert_eq!(cfg.cargo_incremental, "0");
    assert_eq!(cfg.sccache_dir, main_checkout.join(".wt/sccache"));
    assert_eq!(
        cfg.sccache_cache_size.as_deref(),
        Some(DEFAULT_SCCACHE_CACHE_SIZE)
    );
    #[cfg(unix)]
    {
        let sock = cfg
            .sccache_server_uds
            .as_ref()
            .expect("unix should set SCCACHE_SERVER_UDS");
        assert!(
            sock.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES,
            "socket path too long: {}",
            sock.display()
        );
    }

    assert!(
        resolve_sccache_config(main_checkout, wt_dir, &empty_env, &no_caller, None).is_none(),
        "must not activate when sccache binary is absent"
    );

    let caller_disabled =
        |k: &str| -> Option<OsString> { (k == "BLYTE_NO_SCCACHE").then(|| OsString::from("1")) };
    assert!(
        resolve_sccache_config(
            main_checkout,
            wt_dir,
            &empty_env,
            &caller_disabled,
            Some(fake_bin.clone()),
        )
        .is_none(),
        "BLYTE_NO_SCCACHE=1 in caller env must disable sccache"
    );

    let mut cfg_disabled = BTreeMap::new();
    cfg_disabled.insert("BLYTE_NO_SCCACHE".to_string(), "1".to_string());
    assert!(
        resolve_sccache_config(
            main_checkout,
            wt_dir,
            &cfg_disabled,
            &no_caller,
            Some(fake_bin.clone()),
        )
        .is_none(),
        "BLYTE_NO_SCCACHE=1 in [dispatch.env] must disable sccache"
    );

    let caller_wrapper = |k: &str| -> Option<OsString> {
        (k == "RUSTC_WRAPPER").then(|| OsString::from("/custom/wrapper"))
    };
    assert!(
        resolve_sccache_config(
            main_checkout,
            wt_dir,
            &empty_env,
            &caller_wrapper,
            Some(fake_bin.clone()),
        )
        .is_none(),
        "explicit caller RUSTC_WRAPPER must skip sccache auto-activation"
    );

    let mut cfg_wrapper = BTreeMap::new();
    cfg_wrapper.insert("RUSTC_WRAPPER".to_string(), "/custom/wrapper".to_string());
    assert!(
        resolve_sccache_config(
            main_checkout,
            wt_dir,
            &cfg_wrapper,
            &no_caller,
            Some(fake_bin.clone()),
        )
        .is_none(),
        "explicit [dispatch.env] RUSTC_WRAPPER must skip sccache auto-activation"
    );

    let caller_size = |k: &str| -> Option<OsString> {
        (k == "SCCACHE_CACHE_SIZE").then(|| OsString::from("25G"))
    };
    let custom_size_cfg = resolve_sccache_config(
        main_checkout,
        wt_dir,
        &empty_env,
        &caller_size,
        Some(fake_bin),
    )
    .expect("sccache should still activate when SCCACHE_CACHE_SIZE is customized");
    assert_eq!(custom_size_cfg.sccache_cache_size, None);
}

#[test]
fn sccache_socket_path_respects_unix_path_limit_and_isolates_worktrees() {
    let short_cache = Path::new("/tmp/r/.wt/sccache");
    let sock_a = sccache_socket_path(short_cache, Path::new("/tmp/r/.wt/TASK_A"));
    let sock_b = sccache_socket_path(short_cache, Path::new("/tmp/r/.wt/TASK_B"));
    assert!(sock_a.starts_with(short_cache), "{}", sock_a.display());
    assert!(sock_b.starts_with(short_cache), "{}", sock_b.display());
    assert_ne!(sock_a, sock_b);
    assert!(sock_a.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES);

    let long_segment = "a".repeat(95);
    let long_cache = PathBuf::from(format!("/tmp/{long_segment}/.wt/sccache"));
    let fallback_sock = sccache_socket_path(&long_cache, Path::new("/tmp/wt"));
    assert!(
        fallback_sock
            .to_string_lossy()
            .starts_with("/tmp/blyte-sccache-"),
        "expected /tmp fallback for long path, got {}",
        fallback_sock.display()
    );
    assert!(fallback_sock.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES);
}

#[test]
fn find_sccache_in_path_finds_executable_only() {
    let tmp = tempfile::tempdir().unwrap();
    let empty_dir = tmp.path().join("empty");
    let bin_dir = tmp.path().join("bin");
    std::fs::create_dir_all(&empty_dir).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    assert_eq!(find_sccache_in_path(Some(empty_dir.as_os_str())), None);

    let fake = bin_dir.join(if cfg!(windows) {
        "sccache.exe"
    } else {
        "sccache"
    });
    std::fs::write(&fake, "#!/bin/sh\nexit 0\n").unwrap();

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            find_sccache_in_path(Some(bin_dir.as_os_str())),
            None,
            "non-executable sccache must be ignored"
        );
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let joined = std::env::join_paths([&empty_dir, &bin_dir]).unwrap();
    assert_eq!(find_sccache_in_path(Some(joined.as_os_str())), Some(fake));
}

#[cfg(unix)]
#[test]
fn land_sh_configures_cargo_build_jobs_and_repo_local_sccache() {
    use std::os::unix::fs::PermissionsExt;

    let tmp = tempfile::tempdir().unwrap();
    let main_root = tmp.path().join("repo");
    let bin_dir = tmp.path().join("bin");
    let log_file = tmp.path().join("env.log");
    let pass_script = tmp.path().join("pass_test.sh");
    std::fs::create_dir_all(main_root.join("scripts")).unwrap();
    std::fs::create_dir_all(&bin_dir).unwrap();

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let repo_root = manifest_dir.parent().unwrap().parent().unwrap();
    let write_exec = |p: &Path, body: &str| {
        std::fs::write(p, body).unwrap();
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    };

    std::fs::copy(
        repo_root.join("scripts/land.sh"),
        main_root.join("scripts/land.sh"),
    )
    .unwrap();
    std::fs::set_permissions(
        main_root.join("scripts/land.sh"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    std::fs::copy(
        repo_root.join("scripts/test-parallel.py"),
        main_root.join("scripts/test-parallel.py"),
    )
    .unwrap();
    std::fs::write(main_root.join(".gitignore"), ".wt/\n").unwrap();
    std::fs::write(main_root.join("Cargo.toml"), "[package]\nname = \"demo\"\n").unwrap();

    let git = |args: &[&str]| {
        let out = Command::new("git")
            .args(args)
            .current_dir(&main_root)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?} failed: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "test@example.com"]);
    git(&["config", "user.name", "Test User"]);
    git(&["add", "."]);
    git(&["commit", "--no-gpg-sign", "-m", "initial"]);
    let head_sha = git(&["rev-parse", "HEAD"]);

    let wt_dir = main_root.join(".wt/land-42");
    git(&[
        "worktree",
        "add",
        "--detach",
        wt_dir.to_str().unwrap(),
        &head_sha,
    ]);

    write_exec(
        &pass_script,
        "#!/bin/sh\necho 'test result: ok. 1 passed'\n",
    );
    let gh_json = format!(
        r#"{{"state":"OPEN","isDraft":false,"title":"feat: polite build","headRefName":"feat/polite","headRefOid":"{head_sha}","baseRefName":"main","mergeable":"MERGEABLE"}}"#
    );
    write_exec(
        &bin_dir.join("gh"),
        &format!("#!/bin/sh\nprintf '%s\\n' '{gh_json}'\n"),
    );
    write_exec(
        &bin_dir.join("jq"),
        &format!(
            "#!/bin/sh\ncase \"$2\" in\n  .state) printf 'OPEN\\n' ;;\n  .isDraft) printf 'false\\n' ;;\n  .title) printf 'feat: polite build\\n' ;;\n  .headRefName) printf 'feat/polite\\n' ;;\n  .headRefOid) printf '{head_sha}\\n' ;;\n  .baseRefName) printf 'main\\n' ;;\n  .mergeable) printf 'MERGEABLE\\n' ;;\n  *) exit 1 ;;\nesac\n"
        ),
    );
    write_exec(&bin_dir.join("cargo-deny"), "#!/bin/sh\nexit 0\n");
    write_exec(&bin_dir.join("mkdocs"), "#!/bin/sh\nexit 0\n");
    let fake_sccache = bin_dir.join("sccache");
    write_exec(&fake_sccache, "#!/bin/sh\nexit 0\n");

    let artifact_json = format!(
        r#"{{"reason":"compiler-artifact","executable":"{}","profile":{{"test":true}},"manifest_path":"{}"}}"#,
        pass_script.display(),
        wt_dir.join("Cargo.toml").display()
    );
    let cargo_stub = format!(
        "#!/bin/sh\nset -eu\nif [ \"$1\" = \"clippy\" ]; then\n  printf 'JOBS=%s\\nWRAPPER=%s\\nINCR=%s\\nDIR=%s\\nSIZE=%s\\nUDS=%s\\n' \"${{CARGO_BUILD_JOBS:-}}\" \"${{RUSTC_WRAPPER:-}}\" \"${{CARGO_INCREMENTAL:-}}\" \"${{SCCACHE_DIR:-}}\" \"${{SCCACHE_CACHE_SIZE:-}}\" \"${{SCCACHE_SERVER_UDS:-}}\" > '{}'\nfi\nif [ \"$1\" = \"test\" ]; then\n  printf '%s\\n' '{}'\n  printf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\nfi\nexit 0\n",
        log_file.display(),
        artifact_json
    );
    write_exec(&bin_dir.join("cargo"), &cargo_stub);

    let run = |extra: &[(&str, &str)]| {
        let _ = std::fs::remove_file(&log_file);
        let current_path = std::env::var_os("PATH").unwrap_or_default();
        let mut paths = vec![bin_dir.clone()];
        paths.extend(std::env::split_paths(&current_path));
        let joined = std::env::join_paths(paths).unwrap();
        let mut cmd = Command::new("bash");
        cmd.args(["scripts/land.sh", "--check", "42"])
            .current_dir(&wt_dir)
            .env("PATH", joined)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("BLYTE_LAND_TREE_VERIFIED")
            .env_remove("CARGO_BUILD_JOBS")
            .env_remove("RUSTC_WRAPPER")
            .env_remove("CARGO_INCREMENTAL")
            .env_remove("SCCACHE_DIR")
            .env_remove("SCCACHE_CACHE_SIZE")
            .env_remove("SCCACHE_SERVER_UDS")
            .env_remove("BLYTE_NO_SCCACHE");
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "land.sh failed:\nstdout: {}\nstderr: {}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        std::fs::read_to_string(&log_file).unwrap()
    };

    let main_canon = main_root
        .canonicalize()
        .unwrap_or_else(|_| main_root.clone());
    let default_env = run(&[]);
    let jobs_line = default_env
        .lines()
        .find_map(|l| l.strip_prefix("JOBS="))
        .unwrap();
    let jobs_val: usize = jobs_line.parse().expect("numeric CARGO_BUILD_JOBS");
    assert!(
        jobs_val >= 1,
        "expected positive CARGO_BUILD_JOBS, got {jobs_val}"
    );
    assert!(
        default_env.contains(&format!("WRAPPER={}", fake_sccache.display())),
        "{default_env}"
    );
    assert!(default_env.contains("INCR=0\n"), "{default_env}");
    assert!(
        default_env.contains(&format!("DIR={}", main_canon.join(".wt/sccache").display()))
            || default_env.contains(&format!("DIR={}", main_root.join(".wt/sccache").display())),
        "{default_env}"
    );
    assert!(default_env.contains("SIZE=10G\n"), "{default_env}");
    let uds = default_env
        .lines()
        .find_map(|l| l.strip_prefix("UDS="))
        .unwrap();
    assert!(
        !uds.is_empty() && uds.len() <= MAX_UNIX_SOCKET_PATH_BYTES,
        "uds={uds}"
    );

    let opted_out = run(&[("BLYTE_NO_SCCACHE", "1"), ("CARGO_BUILD_JOBS", "3")]);
    assert!(opted_out.contains("JOBS=3\n"), "{opted_out}");
    assert!(opted_out.contains("WRAPPER=\n"), "{opted_out}");
    assert!(opted_out.contains("DIR=\n"), "{opted_out}");

    let custom_wrapper = run(&[("RUSTC_WRAPPER", "/custom/rustc-wrap")]);
    assert!(
        custom_wrapper.contains("WRAPPER=/custom/rustc-wrap\n"),
        "{custom_wrapper}"
    );
    assert!(custom_wrapper.contains("DIR=\n"), "{custom_wrapper}");
}

#[test]
fn apply_build_politeness_and_sccache_skips_sccache_without_wt_dir() {
    let tmp = tempfile::tempdir().unwrap();
    let plain_dir = tmp.path().join("in-place-folder");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let empty_env = BTreeMap::new();

    let mut direct_cmd = Command::new("true");
    let direct_cfg = apply_build_politeness_and_sccache(
        &mut direct_cmd,
        &plain_dir,
        &plain_dir,
        &empty_env,
        true,
    );
    assert!(
        direct_cfg.is_none(),
        "sccache must not activate when main_checkout has no .wt/ directory"
    );
    assert!(
        !plain_dir.join(".wt").exists(),
        "apply_build_politeness_and_sccache must not create .wt/ inside a plain folder"
    );

    let fake_bin = PathBuf::from("/usr/local/bin/sccache");
    let no_caller = |_: &str| -> Option<OsString> { None };
    let mut injected_cmd = Command::new("true");
    let injected_cfg = apply_build_politeness_and_sccache_with(
        &mut injected_cmd,
        &plain_dir,
        &plain_dir,
        &empty_env,
        true,
        &no_caller,
        Some(fake_bin.clone()),
    );
    assert!(injected_cfg.is_none());
    assert!(!plain_dir.join(".wt").exists());
    let injected_envs: Vec<_> = injected_cmd.get_envs().collect();
    assert!(
        injected_envs
            .iter()
            .any(|(k, v)| *k == "CARGO_BUILD_JOBS" && v.is_some()),
        "CARGO_BUILD_JOBS should still be applied when .wt/ is absent"
    );
    assert!(
        !injected_envs
            .iter()
            .any(|(k, _)| *k == "RUSTC_WRAPPER" || *k == "SCCACHE_DIR"),
        "sccache env vars must not be set when .wt/ is absent: {injected_envs:?}"
    );

    let repo_dir = tmp.path().join("repo-with-wt");
    std::fs::create_dir_all(repo_dir.join(".wt")).unwrap();
    let wt_dir = repo_dir.join(".wt/TASK_1");
    let mut repo_cmd = Command::new("true");
    let repo_cfg = apply_build_politeness_and_sccache_with(
        &mut repo_cmd,
        &repo_dir,
        &wt_dir,
        &empty_env,
        true,
        &no_caller,
        Some(fake_bin),
    )
    .expect("sccache should activate when main_checkout/.wt exists");
    assert_eq!(repo_cfg.sccache_dir, repo_dir.join(".wt/sccache"));
    assert!(
        repo_dir.join(".wt/sccache").is_dir(),
        ".wt/sccache should be created when main_checkout/.wt exists"
    );
}
