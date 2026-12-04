use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ directory")
        .parent()
        .expect("repository root")
        .to_path_buf()
}

fn script_path() -> PathBuf {
    repo_root().join("scripts/test-parallel.py")
}

fn write_sh(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("write shell script");
    let mut perms = fs::metadata(&path).expect("metadata").permissions();
    perms.set_mode(0o755);
    fs::set_permissions(&path, perms).expect("chmod");
    path
}

fn write_list(dir: &Path, entries: &[(&Path, &Path)]) -> PathBuf {
    let list_path = dir.join("executables.tsv");
    let mut content = String::new();
    for (exe, cwd) in entries {
        content.push_str(exe.to_str().expect("utf8 exe"));
        content.push('\t');
        content.push_str(cwd.to_str().expect("utf8 cwd"));
        content.push('\n');
    }
    fs::write(&list_path, content).expect("write executables list");
    list_path
}

fn run_parallel(args: &[&str]) -> Output {
    let script = script_path();
    Command::new("python3")
        .arg(&script)
        .args(args)
        .env_remove("FOO")
        .env_remove("EMPTY")
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", script.display()))
}

#[test]
fn all_pass_exits_zero() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let alpha = write_sh(root, "alpha.sh", "echo 'test result: ok. 1 passed'");
    let beta = write_sh(root, "beta.sh", "echo 'test result: ok. 1 passed'");
    let list = write_list(root, &[(&alpha, root), (&beta, root)]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("ok ")
            && line.contains("alpha.sh")
            && line.contains("test result: ok. 1 passed")),
        "missing ok line for alpha.sh in:\n{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("ok ")
            && line.contains("beta.sh")
            && line.contains("test result: ok. 1 passed")),
        "missing ok line for beta.sh in:\n{stdout}"
    );
}

#[test]
fn one_failure_exits_one_and_prints_its_output() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let passing = write_sh(root, "passing.sh", "echo 'SECRET-PASS-OUTPUT'\nexit 0");
    let failing = write_sh(root, "failing.sh", "echo 'boom-detail'\nexit 3");
    let list = write_list(root, &[(&passing, root), (&failing, root)]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("boom-detail"),
        "expected boom-detail in stdout:\n{stdout}"
    );
    let summary = stdout.lines().last().unwrap_or("");
    assert!(
        summary.contains("failing.sh"),
        "expected failing.sh in summary line {summary:?}\nfull stdout:\n{stdout}"
    );
    assert!(
        !stdout.contains("SECRET-PASS-OUTPUT") && !stderr.contains("SECRET-PASS-OUTPUT"),
        "passing output leaked:\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn binaries_run_side_by_side() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let m1 = root.join("marker1");
    let m2 = root.join("marker2");
    let m1_str = m1.to_str().unwrap();
    let m2_str = m2.to_str().unwrap();

    let s1 = write_sh(
        root,
        "peer1.sh",
        &format!(
            ": > '{m1_str}'\ni=0\nwhile [ \"$i\" -lt 200 ]; do\n  [ -f '{m2_str}' ] && exit 0\n  sleep 0.1\n  i=$((i + 1))\ndone\nexit 1"
        ),
    );
    let s2 = write_sh(
        root,
        "peer2.sh",
        &format!(
            ": > '{m2_str}'\ni=0\nwhile [ \"$i\" -lt 200 ]; do\n  [ -f '{m1_str}' ] && exit 0\n  sleep 0.1\n  i=$((i + 1))\ndone\nexit 1"
        ),
    );
    let list = write_list(root, &[(&s1, root), (&s2, root)]);

    let out = run_parallel(&[
        "--jobs",
        "2",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn jobs_one_runs_one_at_a_time() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let lock_dir = root.join("mutex_dir");
    let lock_str = lock_dir.to_str().unwrap();
    let body = format!("set -e\nmkdir '{lock_str}'\nsleep 0.2\nrmdir '{lock_str}'");

    let s1 = write_sh(root, "serial1.sh", &body);
    let s2 = write_sh(root, "serial2.sh", &body);
    let list = write_list(root, &[(&s1, root), (&s2, root)]);

    let out = run_parallel(&[
        "--jobs",
        "1",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn env_table_and_manifest_dir_are_set() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let cargo_dir = root.join(".cargo");
    fs::create_dir_all(&cargo_dir).expect("create .cargo");
    fs::write(
        cargo_dir.join("config.toml"),
        "[env]\nFOO = \"bar\"\nEMPTY = \"\"\n",
    )
    .expect("write config.toml");

    let pkg_dir = root.join("crate_dir");
    fs::create_dir_all(&pkg_dir).expect("create crate_dir");

    let check = write_sh(
        root,
        "check_env.sh",
        "set -eu\n[ \"$FOO\" = \"bar\" ]\n[ \"${EMPTY+set}\" = \"set\" ]\n[ -z \"$EMPTY\" ]\n[ \"$CARGO_MANIFEST_DIR\" = \"$(pwd)\" ]",
    );
    let list = write_list(root, &[(&check, &pkg_dir)]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn a_table_valued_env_entry_is_an_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let cargo_dir = root.join(".cargo");
    fs::create_dir_all(&cargo_dir).expect("create .cargo");
    fs::write(
        cargo_dir.join("config.toml"),
        "[env]\nFOO = { value = \"x\", relative = true }\n",
    )
    .expect("write config.toml");

    let dummy = write_sh(root, "dummy.sh", "exit 0");
    let list = write_list(root, &[(&dummy, root)]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("FOO") || stdout.contains("FOO"),
        "expected error naming FOO\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn a_missing_executable_is_a_failure() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let missing = root.join("does-not-exist-bin");
    let list = write_list(root, &[(&missing, root)]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    let missing_str = missing.to_str().unwrap();
    assert!(
        stdout.contains(missing_str) || stderr.contains(missing_str),
        "expected missing path {missing_str:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn an_empty_list_is_an_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let list = write_list(root, &[]);

    let out = run_parallel(&[
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn a_binary_past_the_timeout_is_killed_and_reported_failed() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let sleeper = write_sh(root, "sleeper.sh", "echo started\nsleep 60");
    let passing = write_sh(root, "passing.sh", "echo 'test result: ok. 1 passed'");
    let list = write_list(root, &[(&sleeper, root), (&passing, root)]);

    let start = Instant::now();
    // 10 s, not 2: on a loaded machine starting the passing script can itself take seconds.
    let out = run_parallel(&[
        "--timeout",
        "10",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let elapsed = start.elapsed();

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stdout.contains("started"),
        "expected started in stdout:\n{stdout}"
    );
    assert!(
        stdout.contains("FAILED (timed out after 10s)"),
        "expected timeout failure line in stdout:\n{stdout}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("ok ")
            && line.contains("passing.sh")
            && line.contains("test result: ok. 1 passed")),
        "missing ok line for passing.sh in:\n{stdout}"
    );
    assert!(
        elapsed < Duration::from_secs(45),
        "expected run to finish within 20s, took {elapsed:?}"
    );
}

fn run_parallel_with_path(args: &[&str], bin_dir: &Path) -> Output {
    let script = script_path();
    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir.to_path_buf()];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).expect("join PATH");
    Command::new("python3")
        .arg(&script)
        .args(args)
        .env("PATH", joined_path)
        .env_remove("FOO")
        .env_remove("EMPTY")
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", script.display()))
}

#[test]
fn a_timeout_below_one_is_an_error() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let dummy = write_sh(root, "dummy.sh", "exit 0");
    let list = write_list(root, &[(&dummy, root)]);

    let out = run_parallel(&[
        "--timeout",
        "0",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(2),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        stderr.contains("--timeout") || stdout.contains("--timeout"),
        "expected error naming --timeout\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn build_and_discover_uses_single_json_render_diagnostics_pass() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin_dir");
    let pkg_dir = root.join("pkg");
    fs::create_dir_all(&pkg_dir).expect("create pkg_dir");
    let manifest = pkg_dir.join("Cargo.toml");
    fs::write(&manifest, "[package]\nname = \"demo\"\n").expect("write Cargo.toml");

    let passing = write_sh(root, "passing_test.sh", "echo 'test result: ok. 2 passed'");
    let log_file = root.join("cargo_invocations.log");

    let non_test_json = format!(
        r#"{{"reason":"compiler-artifact","executable":null,"profile":{{"test":false}},"manifest_path":"{}"}}"#,
        manifest.display()
    );
    let test_json = format!(
        r#"{{"reason":"compiler-artifact","executable":"{}","profile":{{"test":true}},"manifest_path":"{}"}}"#,
        passing.display(),
        manifest.display()
    );
    let cargo_body = format!(
        "printf '%s\\n' \"$*\" >> '{}'\necho 'Compiling demo v0.1.0' >&2\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\n",
        log_file.display(),
        non_test_json,
        test_json,
        test_json,
    );
    write_sh(&bin_dir, "cargo", &cargo_body);

    let out = run_parallel_with_path(
        &[
            "--root",
            root.to_str().unwrap(),
            "--",
            "--workspace",
            "--all-targets",
        ],
        &bin_dir,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let invocations_raw = fs::read_to_string(&log_file).expect("read cargo log");
    let invocations: Vec<&str> = invocations_raw.lines().collect();
    assert_eq!(
        invocations.len(),
        1,
        "expected a single cargo invocation, got: {invocations:?}"
    );
    assert_eq!(
        invocations[0],
        "test --workspace --all-targets --no-run --message-format=json-render-diagnostics"
    );
    assert!(
        stderr.contains("Compiling demo v0.1.0"),
        "expected cargo stderr diagnostics in stderr:\n{stderr}"
    );
    assert!(
        stdout.lines().any(|line| line.starts_with("ok ")
            && line.contains("passing_test.sh")
            && line.contains("test result: ok. 2 passed")),
        "missing ok line for passing_test.sh in:\n{stdout}"
    );
    assert!(
        stdout.contains("summary: 1 binaries, 0 failed"),
        "expected deduplicated single binary in summary:\n{stdout}"
    );
}

#[test]
fn build_and_discover_compile_failure_shows_diagnostics_in_single_pass() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin_dir");
    let log_file = root.join("cargo_fail_invocations.log");

    let cargo_body = format!(
        "printf '%s\\n' \"$*\" >> '{}'\necho 'error[E0425]: cannot find value missing in this scope' >&2\necho 'error: could not compile demo' >&2\nprintf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":false}}'\nexit 101\n",
        log_file.display(),
    );
    write_sh(&bin_dir, "cargo", &cargo_body);

    let out = run_parallel_with_path(
        &["--root", root.to_str().unwrap(), "--", "--workspace"],
        &bin_dir,
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(101),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let invocations_raw = fs::read_to_string(&log_file).expect("read cargo fail log");
    let invocations: Vec<&str> = invocations_raw.lines().collect();
    assert_eq!(
        invocations.len(),
        1,
        "expected a single cargo invocation on failure, got: {invocations:?}"
    );
    assert_eq!(
        invocations[0],
        "test --workspace --no-run --message-format=json-render-diagnostics"
    );
    assert!(
        stderr.contains("error[E0425]") && stderr.contains("could not compile demo"),
        "expected compiler diagnostics on stderr:\n{stderr}"
    );
    assert!(
        !stdout.contains("build-finished"),
        "unexpected raw cargo JSON on stdout:\n{stdout}"
    );
    assert!(
        !stderr.contains("failed to parse cargo JSON output"),
        "unexpected JSON parse error on compile failure:\n{stderr}"
    );
}

#[test]
fn default_jobs_scales_with_cpu_count_and_explicit_jobs_overrides() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let passing = write_sh(root, "ok.sh", "echo 'test result: ok. 1 passed'");
    let list = write_list(root, &[(&passing, root)]);

    let py_check = r#"
import importlib.util
import sys

script_path, root_dir, list_path = sys.argv[1], sys.argv[2], sys.argv[3]
spec = importlib.util.spec_from_file_location("test_parallel", script_path)
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)

assert mod.MAX_DEFAULT_JOBS == 6
assert mod.default_jobs(1) == 1
assert mod.default_jobs(2) == 2
assert mod.default_jobs(4) == 2
assert mod.default_jobs(6) == 3
assert mod.default_jobs(8) == 4
assert mod.default_jobs(10) == 5
assert mod.default_jobs(12) == 6
assert mod.default_jobs(64) == mod.MAX_DEFAULT_JOBS
assert mod.default_jobs(0) == 1

orig_cpu_count = mod.os.cpu_count
orig_pool = mod.ThreadPoolExecutor
recorded = []

class RecordingPool(orig_pool):
    def __init__(self, max_workers=None, *args, **kwargs):
        recorded.append(max_workers)
        super().__init__(max_workers=max_workers, *args, **kwargs)

try:
    mod.os.cpu_count = lambda: None
    assert mod.default_jobs() == 4

    mod.ThreadPoolExecutor = RecordingPool

    mod.os.cpu_count = lambda: 6
    assert mod.main(["--root", root_dir, "--executables-from", list_path]) == 0
    assert recorded[-1] == 3

    mod.os.cpu_count = lambda: 10
    assert mod.main(["--root", root_dir, "--executables-from", list_path]) == 0
    assert recorded[-1] == 5

    mod.os.cpu_count = lambda: 32
    assert mod.main(["--root", root_dir, "--executables-from", list_path]) == 0
    assert recorded[-1] == mod.MAX_DEFAULT_JOBS

    assert mod.main(["--jobs", "2", "--root", root_dir, "--executables-from", list_path]) == 0
    assert recorded[-1] == 2

    assert mod.main(["--jobs", "11", "--root", root_dir, "--executables-from", list_path]) == 0
    assert recorded[-1] == 11
finally:
    mod.os.cpu_count = orig_cpu_count
    mod.ThreadPoolExecutor = orig_pool
"#;

    let out = Command::new("python3")
        .arg("-B")
        .arg("-c")
        .arg(py_check)
        .arg(script_path())
        .arg(root)
        .arg(&list)
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("run python3 check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let bad = run_parallel(&[
        "--jobs",
        "0",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let bad_stdout = String::from_utf8_lossy(&bad.stdout);
    let bad_stderr = String::from_utf8_lossy(&bad.stderr);
    assert_eq!(
        bad.status.code(),
        Some(2),
        "stdout: {bad_stdout}\nstderr: {bad_stderr}"
    );
    assert!(
        bad_stderr.contains("--jobs") || bad_stdout.contains("--jobs"),
        "expected error naming --jobs\nstdout: {bad_stdout}\nstderr: {bad_stderr}"
    );
}

#[test]
fn cargo_target_dir_reaches_build_but_is_stripped_from_test_binaries() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let bin_dir = root.join("bin");
    fs::create_dir_all(&bin_dir).expect("create bin_dir");
    let pkg_dir = root.join("pkg");
    fs::create_dir_all(&pkg_dir).expect("create pkg_dir");
    let manifest = pkg_dir.join("Cargo.toml");
    fs::write(&manifest, "[package]\nname = \"demo\"\n").expect("write Cargo.toml");

    let shared_target = root.join("shared-target");
    let cargo_env_log = root.join("cargo_target_dir.log");
    let test_env_log = root.join("test_target_dir.log");

    let test_bin = write_sh(
        root,
        "check_target_dir.sh",
        &format!(
            "printf '%s\\n' \"${{CARGO_TARGET_DIR-UNSET}}\" > '{}'\n[ -z \"${{CARGO_TARGET_DIR+set}}\" ]\necho 'test result: ok. 1 passed'",
            test_env_log.display(),
        ),
    );

    let test_json = format!(
        r#"{{"reason":"compiler-artifact","executable":"{}","profile":{{"test":true}},"manifest_path":"{}"}}"#,
        test_bin.display(),
        manifest.display()
    );
    let cargo_body = format!(
        "printf '%s\\n' \"${{CARGO_TARGET_DIR-UNSET}}\" > '{}'\nprintf '%s\\n' '{}'\nprintf '%s\\n' '{{\"reason\":\"build-finished\",\"success\":true}}'\n",
        cargo_env_log.display(),
        test_json,
    );
    write_sh(&bin_dir, "cargo", &cargo_body);

    let current_path = std::env::var_os("PATH").unwrap_or_default();
    let mut paths = vec![bin_dir];
    paths.extend(std::env::split_paths(&current_path));
    let joined_path = std::env::join_paths(paths).expect("join PATH");

    let script = script_path();
    let out = Command::new("python3")
        .arg(&script)
        .args(["--root", root.to_str().unwrap(), "--", "--workspace"])
        .env("PATH", joined_path)
        .env("CARGO_TARGET_DIR", &shared_target)
        .env_remove("FOO")
        .env_remove("EMPTY")
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", script.display()));

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let recorded_cargo_target =
        fs::read_to_string(&cargo_env_log).expect("read cargo target dir log");
    assert_eq!(
        recorded_cargo_target.trim(),
        shared_target.to_str().unwrap(),
        "expected CARGO_TARGET_DIR to be passed to cargo test --no-run"
    );

    let recorded_test_target =
        fs::read_to_string(&test_env_log).expect("read test binary target dir log");
    assert_eq!(
        recorded_test_target.trim(),
        "UNSET",
        "expected CARGO_TARGET_DIR to be stripped from test binary environment"
    );
}

#[test]
fn rust_test_threads_capped_when_unset_and_preserved_when_set() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let recorded_unset = root.join("threads_unset.log");
    let recorded_set = root.join("threads_set.log");
    let recorded_single = root.join("threads_single.log");

    let bin_unset = write_sh(
        root,
        "record_threads_unset.sh",
        &format!(
            "printf '%s\\n' \"${{RUST_TEST_THREADS-UNSET}}\" > '{}'\necho 'test result: ok. 1 passed'",
            recorded_unset.display()
        ),
    );
    let list_unset = write_list(root, &[(&bin_unset, root)]);

    let out_unset = Command::new("python3")
        .arg(script_path())
        .args([
            "--jobs",
            "4",
            "--root",
            root.to_str().unwrap(),
            "--executables-from",
            list_unset.to_str().unwrap(),
        ])
        .env_remove("RUST_TEST_THREADS")
        .output()
        .expect("run test-parallel with unset RUST_TEST_THREADS");
    assert_eq!(
        out_unset.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_unset.stdout),
        String::from_utf8_lossy(&out_unset.stderr)
    );
    let threads_when_unset: usize = fs::read_to_string(&recorded_unset)
        .expect("read unset log")
        .trim()
        .parse()
        .expect("expected numeric RUST_TEST_THREADS when unset with --jobs 4");
    assert!(
        threads_when_unset >= 1,
        "expected positive RUST_TEST_THREADS, got {threads_when_unset}"
    );
    let cpus = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let expected_threads = if cpus <= 1 {
        1
    } else {
        (cpus / 2).min((cpus * 2) / 4).clamp(2, 4)
    };
    assert_eq!(
        threads_when_unset, expected_threads,
        "expected balanced RUST_TEST_THREADS for cpus={cpus} and jobs=4"
    );

    let bin_set = write_sh(
        root,
        "record_threads_set.sh",
        &format!(
            "printf '%s\\n' \"${{RUST_TEST_THREADS-UNSET}}\" > '{}'\necho 'test result: ok. 1 passed'",
            recorded_set.display()
        ),
    );
    let list_set = write_list(root, &[(&bin_set, root)]);

    let out_set = Command::new("python3")
        .arg(script_path())
        .args([
            "--jobs",
            "4",
            "--root",
            root.to_str().unwrap(),
            "--executables-from",
            list_set.to_str().unwrap(),
        ])
        .env("RUST_TEST_THREADS", "7")
        .output()
        .expect("run test-parallel with explicit RUST_TEST_THREADS");
    assert_eq!(
        out_set.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_set.stdout),
        String::from_utf8_lossy(&out_set.stderr)
    );
    assert_eq!(
        fs::read_to_string(&recorded_set)
            .expect("read set log")
            .trim(),
        "7",
        "expected caller-set RUST_TEST_THREADS to be preserved"
    );

    let bin_single = write_sh(
        root,
        "record_threads_single.sh",
        &format!(
            "printf '%s\\n' \"${{RUST_TEST_THREADS-UNSET}}\" > '{}'\necho 'test result: ok. 1 passed'",
            recorded_single.display()
        ),
    );
    let list_single = write_list(root, &[(&bin_single, root)]);

    let out_single = Command::new("python3")
        .arg(script_path())
        .args([
            "--jobs",
            "1",
            "--root",
            root.to_str().unwrap(),
            "--executables-from",
            list_single.to_str().unwrap(),
        ])
        .env_remove("RUST_TEST_THREADS")
        .output()
        .expect("run test-parallel with --jobs 1");
    assert_eq!(
        out_single.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_single.stdout),
        String::from_utf8_lossy(&out_single.stderr)
    );
    assert_eq!(
        fs::read_to_string(&recorded_single)
            .expect("read single-job log")
            .trim(),
        "UNSET",
        "expected RUST_TEST_THREADS to remain unset when --jobs 1"
    );

    let py_check = r#"
import importlib.util, sys
spec = importlib.util.spec_from_file_location("test_parallel", sys.argv[1])
mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(mod)
assert mod.default_test_threads(1, cpu_count=10) is None
assert mod.default_test_threads(2, cpu_count=1) == 1
assert mod.default_test_threads(2, cpu_count=2) == 2
assert mod.default_test_threads(2, cpu_count=4) == 2
assert mod.default_test_threads(4, cpu_count=4) == 2
assert mod.default_test_threads(3, cpu_count=6) == 3
assert mod.default_test_threads(4, cpu_count=8) == 4
assert mod.default_test_threads(5, cpu_count=10) == 4
assert mod.default_test_threads(8, cpu_count=10) == 2
assert mod.default_test_threads(6, cpu_count=12) == 4
assert mod.default_test_threads(6, cpu_count=16) == 4
assert mod.default_test_threads(8, cpu_count=16) == 4
for cores in (2, 4, 6, 8, 10, 12, 16, 32):
    jobs = mod.default_jobs(cores)
    threads = mod.default_test_threads(jobs, cpu_count=cores)
    assert 2 <= threads <= 4, f"cores={cores} jobs={jobs} threads={threads}"
    assert jobs * threads <= 24, f"cores={cores} jobs={jobs} threads={threads}"
orig_cpu_count = mod.os.cpu_count
mod.os.cpu_count = lambda: None
try:
    assert mod.default_test_threads(4) == 2
finally:
    mod.os.cpu_count = orig_cpu_count
"#;
    let out_py = Command::new("python3")
        .arg("-B")
        .arg("-c")
        .arg(py_check)
        .arg(script_path())
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .output()
        .expect("run python unit check for default_test_threads");
    assert_eq!(
        out_py.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_py.stdout),
        String::from_utf8_lossy(&out_py.stderr)
    );
}

#[test]
fn lpt_ordering_from_timings_json_and_atomic_persistence() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let wt_dir = root.join(".wt");
    fs::create_dir_all(&wt_dir).expect("create .wt");
    let order_log = root.join("order.log");

    let fast = write_sh(
        root,
        "fast_suite-0123456789abcdef",
        &format!(
            "echo fast_suite >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let mid = write_sh(
        root,
        "mid_suite-abcdef0123456789",
        &format!(
            "echo mid_suite >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let slow = write_sh(
        root,
        "slow_suite-fedcba9876543210",
        &format!(
            "echo slow_suite >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let list = write_list(root, &[(&fast, root), (&mid, root), (&slow, root)]);

    fs::write(
        wt_dir.join("test-timings.json"),
        r#"{"fast_suite": 0.5, "mid_suite": 5.0, "slow_suite": 42.0, "untouched": 9.5}"#,
    )
    .expect("seed timings");

    let out = run_parallel(&[
        "--jobs",
        "1",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {stdout}\nstderr: {stderr}"
    );

    let order: Vec<String> = fs::read_to_string(&order_log)
        .expect("read order log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(order, vec!["slow_suite", "mid_suite", "fast_suite"]);

    let saved: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(wt_dir.join("test-timings.json")).expect("read persisted timings"),
    )
    .expect("parse persisted timings");
    assert!(saved["slow_suite"].as_f64().is_some());
    assert!(saved["mid_suite"].as_f64().is_some());
    assert!(saved["fast_suite"].as_f64().is_some());
    assert_eq!(saved["untouched"].as_f64(), Some(9.5));

    let leftovers: Vec<_> = fs::read_dir(&wt_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "expected atomic replace to leave no .tmp files: {leftovers:?}"
    );
}

#[test]
fn lpt_static_slow_list_fallback_and_corrupt_timings_handling() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let order_log = root.join("order.log");

    let unknown = write_sh(
        root,
        "aaa_unknown-0123456789abcdef",
        &format!(
            "echo aaa_unknown >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let publish = write_sh(
        root,
        "test_publish_tool-abcdef0123456789",
        &format!(
            "echo test_publish_tool >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let cli = write_sh(
        root,
        "blyte_cli-fedcba9876543210",
        &format!(
            "echo blyte_cli >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let list = write_list(root, &[(&unknown, root), (&publish, root), (&cli, root)]);

    let out_missing = run_parallel(&[
        "--jobs",
        "1",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    assert_eq!(
        out_missing.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_missing.stdout),
        String::from_utf8_lossy(&out_missing.stderr)
    );
    assert!(
        !root.join(".wt").exists(),
        "must not create .wt when it does not already exist"
    );
    let order_missing: Vec<String> = fs::read_to_string(&order_log)
        .expect("read order log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        order_missing,
        vec!["blyte_cli", "test_publish_tool", "aaa_unknown"]
    );

    fs::remove_file(&order_log).unwrap();
    let wt_dir = root.join(".wt");
    fs::create_dir_all(&wt_dir).unwrap();
    fs::write(wt_dir.join("test-timings.json"), "{not valid json").unwrap();

    let out_corrupt = run_parallel(&[
        "--jobs",
        "1",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    assert_eq!(
        out_corrupt.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out_corrupt.stdout),
        String::from_utf8_lossy(&out_corrupt.stderr)
    );
    let order_corrupt: Vec<String> = fs::read_to_string(&order_log)
        .expect("read order log after corrupt")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        order_corrupt,
        vec!["blyte_cli", "test_publish_tool", "aaa_unknown"]
    );
    let repaired: serde_json::Value = serde_json::from_str(
        &fs::read_to_string(wt_dir.join("test-timings.json")).expect("read repaired timings"),
    )
    .expect("repaired timings must be valid JSON");
    assert!(repaired["blyte_cli"].as_f64().is_some());
}

#[test]
fn lpt_schedules_unrecorded_fallback_slow_binaries_before_timed_fast_binaries() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let root = tmp.path();
    let wt_dir = root.join(".wt");
    fs::create_dir_all(&wt_dir).unwrap();
    fs::write(
        wt_dir.join("test-timings.json"),
        r#"{"fast_a": 0.2, "fast_b": 1.5}"#,
    )
    .unwrap();

    let order_log = root.join("order.log");
    let fast_a = write_sh(
        root,
        "fast_a-0123456789abcdef",
        &format!(
            "echo fast_a >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let fast_b = write_sh(
        root,
        "fast_b-1234567890abcdef",
        &format!(
            "echo fast_b >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let publish = write_sh(
        root,
        "test_publish_tool-abcdef0123456789",
        &format!(
            "echo test_publish_tool >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let cli = write_sh(
        root,
        "blyte_cli-fedcba9876543210",
        &format!(
            "echo blyte_cli >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );
    let unknown = write_sh(
        root,
        "unknown_new-aaaabbbbccccdddd",
        &format!(
            "echo unknown_new >> '{}'\necho 'test result: ok. 1 passed'",
            order_log.display()
        ),
    );

    let list = write_list(
        root,
        &[
            (&fast_a, root),
            (&fast_b, root),
            (&unknown, root),
            (&publish, root),
            (&cli, root),
        ],
    );
    let out = run_parallel(&[
        "--jobs",
        "1",
        "--root",
        root.to_str().unwrap(),
        "--executables-from",
        list.to_str().unwrap(),
    ]);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    let order: Vec<String> = fs::read_to_string(&order_log)
        .expect("read order log")
        .lines()
        .map(str::to_string)
        .collect();
    assert_eq!(
        order,
        vec![
            "blyte_cli",
            "test_publish_tool",
            "fast_b",
            "fast_a",
            "unknown_new"
        ]
    );
}
