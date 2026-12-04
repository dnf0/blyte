use std::path::Path;
use std::process::Command;

use blyte_cli::gate_drift::{format_gate_drift_warning, is_ci_step_covered, missing_ci_steps};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q"]);
    std::fs::write(d.path().join("f.txt"), "a\n").unwrap();
    git(d.path(), &["add", "."]);
    git(
        d.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "init",
            "--no-gpg-sign",
        ],
    );
    d
}

fn repo_with_ci(ci_yml: &str) -> tempfile::TempDir {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(
        r.path().join("Makefile"),
        "lint:\n\t@echo lint\ntest:\n\t@echo test\ntypecheck:\n\t@echo typecheck\nvalidate:\n\t@echo validate\n",
    )
    .unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "add ci",
            "--no-gpg-sign",
        ],
    );
    r
}

fn blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap()
}

const CI_YML_THREE_STEPS: &str = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: make lint
      - run: make test
      - run: make typecheck
"#;

#[test]
fn helper_computes_missing_steps_and_formats_warning() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    let missing = missing_ci_steps(r.path(), "make lint\nmake test", toml).unwrap();
    assert_eq!(missing, vec!["make typecheck"]);
    let warning = format_gate_drift_warning(&missing);
    assert_eq!(
        warning.as_deref(),
        Some(
            "blyte: the gate is missing CI steps: make typecheck (run blyte init --force to refresh blyte.toml)"
        )
    );
}

#[test]
fn dispatch_warns_when_gate_is_missing_ci_step() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let out = blyte(r.path(), &["dispatch", "T1", "task.md", "--sandbox", "off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = "blyte: the gate is missing CI steps: make typecheck (run blyte init --force to refresh blyte.toml)";
    assert!(
        stderr.contains(expected),
        "expected gate drift warning in stderr, got:\n{stderr}"
    );
    assert_eq!(
        stderr
            .lines()
            .filter(|l| l.contains("the gate is missing CI steps"))
            .count(),
        1,
        "warning should be printed exactly once"
    );
}

#[test]
fn all_three_steps_in_gate_produces_no_warning() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"[dispatch]
gate = """
make lint
make test
make typecheck
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    // Direct helper check
    let missing = missing_ci_steps(r.path(), "make lint\nmake test\nmake typecheck", toml).unwrap();
    assert!(missing.is_empty());
    assert_eq!(format_gate_drift_warning(&missing), None);

    // End-to-end dispatch check
    let out = blyte(r.path(), &["dispatch", "T2", "task.md", "--sandbox", "off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn left_out_comment_produces_no_warning() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"# make typecheck: from ci.yml, left out: pyright requires node
[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    // Direct helper check
    let missing = missing_ci_steps(r.path(), "make lint\nmake test", toml).unwrap();
    assert!(missing.is_empty());
    assert_eq!(format_gate_drift_warning(&missing), None);

    // End-to-end dispatch check
    let out = blyte(r.path(), &["dispatch", "T3", "task.md", "--sandbox", "off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn explicit_gate_flag_bypasses_check() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let out = blyte(
        r.path(),
        &[
            "dispatch",
            "T4",
            "task.md",
            "--gate",
            "make lint",
            "--sandbox",
            "off",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning with explicit --gate:\n{stderr}"
    );
}

#[test]
fn multiple_missing_ci_steps_are_all_named() {
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: make lint
      - run: make test
      - run: make typecheck
      - run: make validate
"#;
    let r = repo_with_ci(ci_yml);
    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), "make lint\nmake test", toml).unwrap();
    assert_eq!(missing, vec!["make typecheck", "make validate"]);
    let warning = format_gate_drift_warning(&missing).unwrap();
    assert_eq!(
        warning,
        "blyte: the gate is missing CI steps: make typecheck, make validate (run blyte init --force to refresh blyte.toml)"
    );

    let out = blyte(r.path(), &["dispatch", "T5", "task.md", "--sandbox", "off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = "blyte: the gate is missing CI steps: make typecheck, make validate (run blyte init --force to refresh blyte.toml)";
    assert!(
        stderr.contains(expected),
        "expected multiple missing steps in stderr, got:\n{stderr}"
    );
}

#[test]
fn no_ci_workflows_produces_no_warning() {
    let r = repo();
    let toml = r#"[dispatch]
gate = "make test"
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), "make test", toml).unwrap();
    assert!(missing.is_empty());
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(r.path(), &["dispatch", "T6", "task.md", "--sandbox", "off"]);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning when no CI workflows exist:\n{stderr}"
    );
}

#[test]
fn research_flag_bypasses_check() {
    let r = repo_with_ci(CI_YML_THREE_STEPS);
    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "research question\n").unwrap();

    let out = blyte(
        r.path(),
        &[
            "dispatch",
            "Q1",
            "task.md",
            "--research",
            "--no-brief-check",
            "--sandbox",
            "off",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning with --research:\n{stderr}"
    );
}

#[test]
fn service_a_table_row_gate_covers_adapted_tool_run() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: uv run pytest tests/
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(
        r.path().join("pyproject.toml"),
        "[project]\nname = \"service_a\"\n",
    )
    .unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci and pyproject",
            "--no-gpg-sign",
        ],
    );

    let toml = r#"[dispatch]
gate = "uv run --frozen --offline --extra build pytest -q -p no:cacheprovider"
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(
        r.path(),
        "uv run --frozen --offline --extra build pytest -q -p no:cacheprovider",
        toml,
    )
    .unwrap();
    assert!(
        missing.is_empty(),
        "expected no missing steps, got: {missing:?}"
    );
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(
        r.path(),
        &["dispatch", "T_service_a", "task.md", "--sandbox", "off"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn pipeline_app_table_row_gate_pipeline_covers_ci_step() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: pre-commit run --all-files
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(r.path().join(".pre-commit-config.yaml"), "repos: []\n").unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci and pre-commit config",
            "--no-gpg-sign",
        ],
    );

    let gate_cmd = "git diff HEAD~1 | xargs -r pre-commit run --files";
    let toml = format!(
        r#"[dispatch]
gate = "{gate_cmd}"
"#
    );
    std::fs::write(r.path().join("blyte.toml"), &toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), gate_cmd, &toml).unwrap();
    assert!(
        missing.is_empty(),
        "expected no missing steps, got: {missing:?}"
    );
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(
        r.path(),
        &["dispatch", "T_pipeline_app", "task.md", "--sandbox", "off"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn core_services_table_row_gate_covers_adapted_tool_run() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: pytest tests -rx --random-order
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(
        r.path().join("pyproject.toml"),
        "[project]\nname = \"core_services\"\n",
    )
    .unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci and pyproject",
            "--no-gpg-sign",
        ],
    );

    let gate_cmd = "uvx --from uv==0.12.3 uv run --no-sync pytest tests/api -q";
    let toml = format!(
        r#"[dispatch]
gate = "{gate_cmd}"
"#
    );
    std::fs::write(r.path().join("blyte.toml"), &toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), gate_cmd, &toml).unwrap();
    assert!(
        missing.is_empty(),
        "expected no missing steps, got: {missing:?}"
    );
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(
        r.path(),
        &["dispatch", "T_core_services", "task.md", "--sandbox", "off"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn tile_server_table_row_comment_covers_ci_step() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: make test
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(r.path().join("Makefile"), "test:\n\t@echo test\n").unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci and makefile",
            "--no-gpg-sign",
        ],
    );

    let toml = r#"# `make test` has no recipe …, so the gate runs pytest directly
[dispatch]
gate = "pytest"
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), "pytest", toml).unwrap();
    assert!(
        missing.is_empty(),
        "expected no missing steps, got: {missing:?}"
    );
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(
        r.path(),
        &["dispatch", "T_tile_server", "task.md", "--sandbox", "off"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn jobs_dashboard_table_row_missing_project_file_covers_ci_step() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: cargo test --workspace --all-features
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci without Cargo.toml",
            "--no-gpg-sign",
        ],
    );

    assert!(!r.path().join("Cargo.toml").exists());

    let toml = r#"[dispatch]
gate = "echo ok"
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), "echo ok", toml).unwrap();
    assert!(
        missing.is_empty(),
        "expected no missing steps, got: {missing:?}"
    );
    assert_eq!(format_gate_drift_warning(&missing), None);

    let out = blyte(
        r.path(),
        &[
            "dispatch",
            "T_jobs_dashboard",
            "task.md",
            "--sandbox",
            "off",
        ],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        !stderr.contains("blyte: the gate is missing CI steps"),
        "unexpected gate drift warning in stderr:\n{stderr}"
    );
}

#[test]
fn data_platform_real_case_names_missing_typecheck_and_validate() {
    let r = repo();
    let wf_dir = r.path().join(".github").join("workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    let ci_yml = r#"name: CI
on: [push]
jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - run: make lint
      - run: make test
      - run: make typecheck
      - run: make validate
"#;
    std::fs::write(wf_dir.join("ci.yml"), ci_yml).unwrap();
    std::fs::write(
        r.path().join("Makefile"),
        "lint:\n\t@echo lint\ntest:\n\t@echo test\ntypecheck:\n\t@echo typecheck\nvalidate:\n\t@echo validate\n",
    )
    .unwrap();
    git(r.path(), &["add", "."]);
    git(
        r.path(),
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "ci and makefile with 4 targets",
            "--no-gpg-sign",
        ],
    );

    let toml = r#"[dispatch]
gate = """
make lint
make test
"""
"#;
    std::fs::write(r.path().join("blyte.toml"), toml).unwrap();
    std::fs::write(r.path().join("task.md"), "dummy task\n").unwrap();

    let missing = missing_ci_steps(r.path(), "make lint\nmake test", toml).unwrap();
    assert_eq!(missing, vec!["make typecheck", "make validate"]);
    let warning = format_gate_drift_warning(&missing).unwrap();
    assert_eq!(
        warning,
        "blyte: the gate is missing CI steps: make typecheck, make validate (run blyte init --force to refresh blyte.toml)"
    );

    let out = blyte(
        r.path(),
        &["dispatch", "T_data_platform", "task.md", "--sandbox", "off"],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    let expected = "blyte: the gate is missing CI steps: make typecheck, make validate (run blyte init --force to refresh blyte.toml)";
    assert!(
        stderr.contains(expected),
        "expected missing make typecheck and make validate in stderr, got:\n{stderr}"
    );
}

#[test]
fn is_ci_step_covered_handles_key_based_edge_cases() {
    let d = tempfile::tempdir().unwrap();

    // 1. Gate matches by key despite different wrappers/flags
    assert!(is_ci_step_covered(
        d.path(),
        "uv run pytest tests/",
        "uv run --frozen --offline pytest -q",
        ""
    )
    .unwrap());
    assert!(is_ci_step_covered(
        d.path(),
        "pre-commit run --all-files",
        "git diff | xargs -r pre-commit run --files",
        ""
    )
    .unwrap());
    assert!(is_ci_step_covered(
        d.path(),
        "pytest tests -rx",
        "uvx --from uv==0.12.3 uv run --no-sync pytest tests/api -q",
        ""
    )
    .unwrap());
    assert!(is_ci_step_covered(
        d.path(),
        "cargo test --workspace --all-features",
        "cargo test",
        ""
    )
    .unwrap());
    assert!(is_ci_step_covered(d.path(), "npm test", "npm run test", "").unwrap());
    assert!(is_ci_step_covered(d.path(), "npm run lint", "npm run lint --fix", "").unwrap());
    assert!(
        is_ci_step_covered(d.path(), "ruff check --select E,F", "uv run ruff check", "").unwrap()
    );

    // 2. Unrecognised steps are ignored (never warned about)
    assert!(is_ci_step_covered(d.path(), "echo hello", "", "").unwrap());
    assert!(is_ci_step_covered(d.path(), "mkdir -p out", "", "").unwrap());

    // 3. Comments cover the step if they contain the key text
    assert!(is_ci_step_covered(
        d.path(),
        "make test",
        "",
        "# `make test` has no recipe …, so the gate runs pytest directly\n"
    )
    .unwrap());
    assert!(is_ci_step_covered(
        d.path(),
        "pytest tests/",
        "",
        "# pytest: left out: broken upstream\n"
    )
    .unwrap());
    assert!(
        is_ci_step_covered(d.path(), "npm test", "", "# npm test: disabled for now\n").unwrap()
    );

    // 4. Prefix collision in comments: "make test" should not match comment for "make testing"
    std::fs::write(
        d.path().join("Makefile"),
        "test:\n\t@echo\ntesting:\n\t@echo\n",
    )
    .unwrap();
    assert!(!is_ci_step_covered(
        d.path(),
        "make test",
        "",
        "# make testing: from ci.yml, left out: foo\n"
    )
    .unwrap());

    // 5. Missing project file covers the step
    let empty_dir = tempfile::tempdir().unwrap();
    assert!(is_ci_step_covered(empty_dir.path(), "cargo test", "", "").unwrap());
    assert!(is_ci_step_covered(empty_dir.path(), "go test", "", "").unwrap());
    assert!(is_ci_step_covered(empty_dir.path(), "npm test", "", "").unwrap());
    assert!(is_ci_step_covered(empty_dir.path(), "pytest", "", "").unwrap());
    assert!(is_ci_step_covered(empty_dir.path(), "pre-commit run", "", "").unwrap());
    assert!(is_ci_step_covered(empty_dir.path(), "make lint", "", "").unwrap());

    // 6. When project file IS present, step is NOT covered without gate or comment
    std::fs::write(
        d.path().join("Cargo.toml"),
        "[package]\nname=\"foo\"\nversion=\"0.1.0\"\n",
    )
    .unwrap();
    assert!(!is_ci_step_covered(d.path(), "cargo test", "", "").unwrap());
}

#[test]
fn gate_drift_check_errors_on_unreadable_blyte_toml() {
    let d = tempfile::tempdir().unwrap();
    let toml_dir = d.path().join("blyte.toml");
    std::fs::create_dir_all(&toml_dir).unwrap();

    let err = blyte_cli::dispatch::load_gate_drift(d.path(), &toml_dir, "cargo test")
        .expect_err("directory at blyte.toml must be an error");
    assert!(
        err.contains(&toml_dir.display().to_string()),
        "error must name unreadable blyte.toml path, got: {err}"
    );
}

#[test]
fn patch_report_gate_left_out_errors_on_corrupt_or_unreadable_report() {
    let d = tempfile::tempdir().unwrap();
    let left_out = vec![("cargo clippy".to_string(), "too slow".to_string())];

    let corrupt_path = d.path().join("corrupt.report.json");
    std::fs::write(&corrupt_path, "not json").unwrap();
    let err = blyte_cli::dispatch::patch_report_gate_left_out(&corrupt_path, &left_out)
        .expect_err("corrupt report JSON must fail");
    assert!(
        err.contains(&corrupt_path.display().to_string()),
        "error must name corrupt report path, got: {err}"
    );

    let dir_path = d.path().join("dir.report.json");
    std::fs::create_dir_all(&dir_path).unwrap();
    let err = blyte_cli::dispatch::patch_report_gate_left_out(&dir_path, &left_out)
        .expect_err("directory at report path must fail");
    assert!(
        err.contains(&dir_path.display().to_string()),
        "error must name unreadable report path, got: {err}"
    );

    let valid_path = d.path().join("valid.report.json");
    std::fs::write(&valid_path, r#"{"outcome":"verified"}"#).unwrap();
    blyte_cli::dispatch::patch_report_gate_left_out(&valid_path, &left_out).unwrap();
    let patched: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&valid_path).unwrap()).unwrap();
    assert_eq!(
        patched["gate_left_out"],
        serde_json::json!(["cargo clippy (too slow)"])
    );
}

#[test]
fn missing_ci_steps_reads_makefile_at_most_once_and_reuses_loaded_config() {
    let d = tempfile::tempdir().unwrap();
    let wf_dir = d.path().join(".github/workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::write(
        wf_dir.join("ci.yml"),
        "name: CI\non: push\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make lint\n      - run: make test\n      - run: make check\n",
    )
    .unwrap();
    std::fs::write(
        d.path().join("Makefile"),
        "lint:\n\t@echo lint\ntest:\n\t@echo test\ncheck:\n\t@echo check\n",
    )
    .unwrap();

    let reads = std::sync::atomic::AtomicUsize::new(0);
    let missing =
        blyte_cli::gate_drift::missing_ci_steps_with_reader(d.path(), "echo custom", "", |path| {
            reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            std::fs::read_to_string(path)
                .map_err(|e| format!("cannot read {}: {e}", path.display()))
        })
        .unwrap();
    assert_eq!(missing.len(), 3, "got: {missing:?}");
    assert_eq!(
        reads.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "Makefile should be read at most once across all CI steps"
    );

    let drift = blyte_cli::dispatch::load_gate_drift_from_content(
        d.path(),
        "# make check: from ci.yml, left out: slow\n",
        "make lint && make test",
    )
    .unwrap();
    assert!(drift.warning.is_none());
    assert_eq!(
        drift.left_out,
        vec![("make check".to_string(), "slow".to_string())]
    );
}

#[cfg(unix)]
#[test]
fn gate_drift_errors_when_makefile_canonicalize_fails() {
    let d = tempfile::tempdir().unwrap();
    let wf_dir = d.path().join(".github/workflows");
    std::fs::create_dir_all(&wf_dir).unwrap();
    std::fs::write(
        wf_dir.join("ci.yml"),
        "name: CI\non: push\njobs:\n  check:\n    runs-on: ubuntu-latest\n    steps:\n      - run: make lint\n",
    )
    .unwrap();
    let broken_makefile = d.path().join("Makefile");
    std::os::unix::fs::symlink(
        d.path().join("nonexistent-makefile-target"),
        &broken_makefile,
    )
    .unwrap();

    let err = missing_ci_steps(d.path(), "echo custom", "")
        .expect_err("broken Makefile symlink must fail instead of falling back");
    assert!(
        err.contains(&broken_makefile.display().to_string()),
        "error must name broken Makefile path, got: {err}"
    );
    let err2 = is_ci_step_covered(d.path(), "make lint", "echo custom", "")
        .expect_err("is_ci_step_covered must fail on broken Makefile symlink");
    assert!(
        err2.contains(&broken_makefile.display().to_string()),
        "error must name broken Makefile path, got: {err2}"
    );
}
