use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates/ directory")
        .parent()
        .expect("repository root")
        .to_path_buf()
}

fn run_script(args: &[&str]) -> Output {
    let root = repo_root();
    let script = root.join("scripts/test-changed.py");
    Command::new("python3")
        .arg(&script)
        .args(args)
        .current_dir(&root)
        .output()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", script.display()))
}

fn run_with_files(files: &[&str]) -> Output {
    run_with_files_mode(files, true)
}

fn run_with_files_mode(files: &[&str], print_only: bool) -> Output {
    let tmp = tempfile::tempdir().expect("tempdir");
    let list_path = tmp.path().join("changed.txt");
    let mut content = files.join("\n");
    if !content.is_empty() {
        content.push('\n');
    }
    std::fs::write(&list_path, content).expect("write file list");
    let list_str = list_path.to_str().unwrap();
    if print_only {
        run_script(&["--print", "--files-from", list_str])
    } else {
        run_script(&["--files-from", list_str])
    }
}

fn assert_packages_and_args(
    files: &[&str],
    expected_first_line: &str,
    expected_args_line: &str,
) -> String {
    let out = run_with_files(files);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0 for {files:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
    let first_line = stdout.lines().next().unwrap_or("");
    assert_eq!(
        first_line, expected_first_line,
        "unexpected first line for {files:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
    let args_line = stdout
        .lines()
        .find(|line| line.starts_with("args: "))
        .unwrap_or("");
    assert_eq!(
        args_line, expected_args_line,
        "unexpected args line for {files:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
    stdout
}

fn assert_packages(files: &[&str], expected_first_line: &str) {
    let out = run_with_files(files);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0 for {files:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
    let first_line = stdout.lines().next().unwrap_or("");
    assert_eq!(
        first_line, expected_first_line,
        "unexpected first line for {files:?}\nstdout: {stdout}\nstderr: {stderr}"
    );
}

#[test]
fn cli_source_affects_only_blyte() {
    assert_packages(&["crates/blyte-cli/src/main.rs"], "packages: blyte");
}

#[test]
fn cli_embedded_markdown_affects_blyte() {
    assert_packages(
        &["crates/blyte-cli/assets/conversation/process.md"],
        "packages: blyte",
    );
}

#[test]
fn agent_source_affects_blyte_and_agent() {
    assert_packages(
        &["crates/blyte-agent/src/lib.rs"],
        "packages: blyte blyte-agent",
    );
}

#[test]
fn provider_source_affects_all() {
    assert_packages(&["crates/blyte-provider/src/lib.rs"], "packages: (all)");
}

#[test]
fn docs_and_root_readme_affect_nothing() {
    assert_packages(&["docs/usage.md", "README.md"], "packages: (none)");
}

#[test]
fn empty_list_affects_nothing() {
    assert_packages(&[], "packages: (none)");
}

#[test]
fn cargo_lock_affects_all() {
    assert_packages(&["Cargo.lock"], "packages: (all)");
}

#[test]
fn scripts_file_affects_all() {
    assert_packages(&["scripts/anything.sh"], "packages: (all)");
}

#[test]
fn docs_plus_cli_source_affects_only_blyte() {
    assert_packages(
        &["docs/usage.md", "crates/blyte-cli/src/main.rs"],
        "packages: blyte",
    );
}

#[test]
fn missing_files_from_path_exits_2_and_names_path() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let missing = tmp.path().join("does-not-exist.txt");
    let missing_str = missing.to_str().unwrap();
    let out = run_script(&["--print", "--files-from", missing_str]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
    assert!(
        stderr.contains(missing_str),
        "expected stderr to contain {missing_str:?}, got: {stderr}"
    );
}

#[test]
fn unknown_argument_exits_2() {
    let out = run_script(&["--nope"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(2), "stderr: {stderr}");
}

#[test]
fn docs_only_change_skips_cargo_tests_and_prints_summary() {
    let out = run_with_files_mode(&["docs/roadmap.md", "docs/security.md"], false);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "expected exit 0\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert_eq!(stdout.lines().next().unwrap_or(""), "packages: (none)");
    assert!(
        stdout.contains("test-changed: docs-only change (2 files), skipping cargo tests"),
        "expected docs-only skip summary, got:\n{stdout}"
    );

    let single = run_with_files_mode(&["docs/roadmap.md"], false);
    let single_stdout = String::from_utf8_lossy(&single.stdout);
    assert_eq!(single.status.code(), Some(0));
    assert!(
        single_stdout.contains("test-changed: docs-only change (1 file), skipping cargo tests"),
        "expected singular docs-only skip summary, got:\n{single_stdout}"
    );

    let root_docs = run_with_files_mode(&["CHANGELOG.md", "LICENSE"], false);
    let root_stdout = String::from_utf8_lossy(&root_docs.stdout);
    assert_eq!(root_docs.status.code(), Some(0));
    assert_eq!(root_stdout.lines().next().unwrap_or(""), "packages: (none)");
    assert!(
        root_stdout.contains("test-changed: docs-only change (2 files), skipping cargo tests"),
        "expected root docs skip summary, got:\n{root_stdout}"
    );
}

#[test]
fn embedded_markdown_still_runs_full_blyte_tests() {
    assert_packages_and_args(
        &["crates/blyte-cli/assets/conversation/process.md"],
        "packages: blyte",
        "args: -p blyte --all-targets",
    );
}

#[test]
fn non_doc_metadata_and_ci_files_still_run_workspace() {
    for path in [
        ".github/workflows/ci.yml",
        ".github/PULL_REQUEST_TEMPLATE.md",
        "Cargo.toml",
        "blyte.toml",
    ] {
        assert_packages_and_args(
            &[path],
            "packages: (all)",
            "args: --workspace --all-targets",
        );
    }
}

#[test]
fn surface_ui_only_change_selects_targeted_surface_tests() {
    let expected_args =
        "args: -p blyte --test cli_suite_a --test cli_suite_b --test cli_suite_d --test cli_suite_e --test test_serve --test test_session";

    let html_stdout = assert_packages_and_args(
        &["crates/blyte-cli/assets/surface/index.html"],
        "packages: blyte",
        expected_args,
    );
    assert!(
        html_stdout
            .contains("test-changed: surface-UI-only change (1 file), running targeted tests:"),
        "expected surface-UI summary, got:\n{html_stdout}"
    );
    assert!(
        !html_stdout.contains("--all-targets"),
        "surface-UI-only change must not run --all-targets:\n{html_stdout}"
    );

    assert_packages_and_args(
        &["crates/blyte-cli/tests/cli_suite_a/test_surface_page.rs"],
        "packages: blyte",
        expected_args,
    );

    let combined_stdout = assert_packages_and_args(
        &[
            "crates/blyte-cli/assets/surface/index.html",
            "crates/blyte-cli/tests/cli_suite_a/test_surface_page.rs",
        ],
        "packages: blyte",
        expected_args,
    );
    assert!(
        combined_stdout
            .contains("test-changed: surface-UI-only change (2 files), running targeted tests:"),
        "expected plural surface-UI summary, got:\n{combined_stdout}"
    );
}

#[test]
fn surface_ui_mixed_with_code_runs_full_crate_or_workspace_tests() {
    assert_packages_and_args(
        &[
            "crates/blyte-cli/assets/surface/index.html",
            "crates/blyte-cli/src/serve.rs",
        ],
        "packages: blyte",
        "args: -p blyte --all-targets",
    );

    assert_packages_and_args(
        &[
            "crates/blyte-cli/assets/surface/index.html",
            "crates/blyte-cli/Cargo.toml",
        ],
        "packages: blyte",
        "args: -p blyte --all-targets",
    );

    assert_packages_and_args(
        &["crates/blyte-cli/assets/surface/index.html", "Cargo.toml"],
        "packages: (all)",
        "args: --workspace --all-targets",
    );

    assert_packages_and_args(
        &["crates/blyte-cli/assets/dashboard/index.html"],
        "packages: blyte",
        "args: -p blyte --all-targets",
    );
}
