//! Monorepo detection, CI workflow `working-directory`/`just`/`pnpm` parsing,
//! and `blyte init --print` template fallback when no toolchain is detected.

use std::path::Path;
use std::process::Command;

use blyte_cli::config::{detect, discover_monorepo_subprojects, load, RepoConfig};
use blyte_cli::gate_drift::{extract_check_keys, CheckKey};
use blyte_cli::init::{
    detect_ci, detect_ci_left_out, detect_ci_setup, detect_env, detect_monorepo_setup,
};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn write(p: &Path, text: &str) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

fn blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("BLYTE_MODEL_SHELL")
        .output()
        .unwrap()
}

#[test]
fn init_print_empty_repo_prints_valid_commented_template_and_exits_zero() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    git(
        r,
        &["commit", "--allow-empty", "-qm", "init", "--no-gpg-sign"],
    );

    let init_out = blyte(r, &["init", "--no-verify"]);
    assert_eq!(init_out.status.code(), Some(1));
    let init_err = String::from_utf8_lossy(&init_out.stderr);
    assert!(
        init_err.contains("no toolchain detected") && init_err.contains("blyte init --print"),
        "stderr:\n{init_err}"
    );
    assert!(!r.join("blyte.toml").exists());

    let print_out = blyte(r, &["init", "--print"]);
    let stdout = String::from_utf8_lossy(&print_out.stdout);
    let stderr = String::from_utf8_lossy(&print_out.stderr);
    assert_eq!(
        print_out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(!r.join("blyte.toml").exists());
    assert!(stdout.contains("[dispatch]"), "{stdout}");
    assert!(stdout.contains("# setup ="), "{stdout}");
    assert!(stdout.contains("# gate ="), "{stdout}");
    assert!(stdout.contains("# [dispatch.env]"), "{stdout}");
    assert!(stdout.contains("# [surface]"), "{stdout}");
    assert!(stdout.contains("# publish ="), "{stdout}");
    assert!(stdout.contains("# land_check ="), "{stdout}");

    let parsed: RepoConfig =
        toml::from_str(&stdout).expect("printed template must be valid blyte.toml TOML");
    assert_eq!(parsed, RepoConfig::default());
}

#[test]
fn init_print_empty_repo_uses_detected_land_check_in_template() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    write(&r.join("scripts/land.sh"), "#!/usr/bin/env bash\nexit 0\n");
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let out = blyte(r, &["init", "--print"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout.contains("# land_check = \"scripts/land.sh --check {pr}\""),
        "{stdout}"
    );
    let _: RepoConfig = toml::from_str(&stdout).expect("valid TOML");
}

#[test]
fn init_detects_monorepo_subprojects_without_root_manifests() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);

    write(
        &r.join("apps/backend/pyproject.toml"),
        "[project]\nname = \"backend\"\n[dependency-groups]\ndev = [\"ruff>=0.8\", \"pytest>=8.0\"]\n",
    );
    write(&r.join("apps/backend/uv.lock"), "");
    write(
        &r.join("apps/frontend/package.json"),
        r#"{"name":"frontend","scripts":{"lint":"eslint .","typecheck":"tsc --noEmit","test":"vitest run"}}"#,
    );
    write(&r.join("apps/frontend/pnpm-lock.yaml"), "");
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    assert_eq!(
        discover_monorepo_subprojects(r),
        vec!["apps/backend", "apps/frontend"]
    );
    assert_eq!(
        detect(r).unwrap(),
        vec![
            "(cd apps/backend && uv run ruff check .)",
            "(cd apps/backend && uv run pytest -q)",
            "(cd apps/frontend && pnpm run lint)",
            "(cd apps/frontend && pnpm run typecheck)",
            "(cd apps/frontend && pnpm test)",
        ]
    );
    assert_eq!(
        detect_env(r).get("UV_FROZEN").map(String::as_str),
        Some("1")
    );
    assert_eq!(
        detect_monorepo_setup(r),
        vec![
            "(cd apps/backend && uv sync)",
            "(cd apps/frontend && pnpm install --frozen-lockfile)",
        ]
    );

    let print_out = blyte(r, &["init", "--print", "--no-verify"]);
    let stdout = String::from_utf8_lossy(&print_out.stdout);
    let stderr = String::from_utf8_lossy(&print_out.stderr);
    assert_eq!(
        print_out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("(cd apps/backend && uv run ruff check .)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("(cd apps/frontend && pnpm run typecheck)"),
        "{stdout}"
    );
    assert!(
        stdout.contains(
            "setup = \"(cd apps/backend && uv sync) && (cd apps/frontend && pnpm install --frozen-lockfile)\""
        ),
        "{stdout}"
    );
    assert!(stdout.contains("UV_FROZEN = \"1\""), "{stdout}");
    let parsed: RepoConfig = toml::from_str(&stdout).expect("valid TOML");
    assert!(parsed.dispatch.gate.is_some());

    let write_out = blyte(r, &["init", "--no-verify"]);
    assert_eq!(
        write_out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&write_out.stderr)
    );
    let cfg = load(r).unwrap().unwrap();
    let gate = cfg.dispatch.gate.unwrap();
    assert!(
        gate.contains("(cd apps/backend && uv run pytest -q)"),
        "{gate}"
    );
    assert!(gate.contains("(cd apps/frontend && pnpm test)"), "{gate}");
}

#[test]
fn init_detects_direct_and_container_monorepo_layouts() {
    let d1 = tempfile::tempdir().unwrap();
    write(
        &d1.path().join("backend/pyproject.toml"),
        "[project]\nname = \"b\"\n[tool.ruff]\n",
    );
    write(
        &d1.path().join("frontend/package.json"),
        r#"{"scripts":{"check":"biome check ."}}"#,
    );
    assert_eq!(
        detect(d1.path()).unwrap(),
        vec![
            "(cd backend && python3 -m ruff check .)",
            "(cd frontend && npm run check)",
        ]
    );

    let d2 = tempfile::tempdir().unwrap();
    write(
        &d2.path().join("packages/ui/package.json"),
        r#"{"scripts":{"type-check":"tsc --noEmit"}}"#,
    );
    write(
        &d2.path().join("services/api/go.mod"),
        "module example.com/api\n",
    );
    write(
        &d2.path().join("crates/core/Cargo.toml"),
        "[package]\nname = \"core\"\n",
    );
    let steps = detect(d2.path()).unwrap();
    assert!(
        steps.contains(&"(cd crates/core && cargo test --workspace --all-targets)".to_string()),
        "{steps:?}"
    );
    assert!(
        steps.contains(&"(cd packages/ui && npm run type-check)".to_string()),
        "{steps:?}"
    );
    assert!(
        steps.contains(&"(cd services/api && go test ./...)".to_string()),
        "{steps:?}"
    );
}

#[test]
fn init_detects_ci_workflow_with_working_directory_and_pnpm_without_root_manifests() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    write(
        &r.join(".github/workflows/checks.yml"),
        "\
name: Checks
on: [push, pull_request]
jobs:
  backend:
    runs-on: ubuntu-latest
    defaults:
      run:
        working-directory: apps/backend
    steps:
      - uses: actions/checkout@v4
      - run: uv sync --frozen
      - run: uv run ruff check .
      - run: uv run pytest
  frontend:
    runs-on: ubuntu-latest
    defaults:
      run:
        working-directory: apps/frontend
    steps:
      - uses: actions/checkout@v4
      - run: pnpm install --frozen-lockfile
      - run: pnpm lint
      - run: pnpm typecheck
      - run: pnpm test
",
    );
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    assert_eq!(
        detect_ci(r),
        vec![
            "cd apps/backend && uv run ruff check .",
            "cd apps/backend && uv run pytest",
            "cd apps/frontend && pnpm lint",
            "cd apps/frontend && pnpm typecheck",
            "cd apps/frontend && pnpm test",
        ]
    );
    assert_eq!(
        detect_ci_setup(r),
        vec![
            "(cd apps/backend && uv sync --frozen)",
            "(cd apps/frontend && pnpm install --frozen-lockfile)",
        ]
    );

    let out = blyte(r, &["init", "--print", "--no-verify"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        stdout.contains("cd apps/backend && uv run pytest"),
        "{stdout}"
    );
    assert!(stdout.contains("cd apps/frontend && pnpm lint"), "{stdout}");
    assert!(
        stdout.contains("cd apps/frontend && pnpm typecheck"),
        "{stdout}"
    );
    assert!(
        stdout.contains("land_check = \"gh pr checks {pr} --watch\""),
        "{stdout}"
    );
    let _: RepoConfig = toml::from_str(&stdout).expect("valid TOML");
}

#[test]
fn init_detects_just_mise_and_inline_cd_while_preserving_secret_refusal() {
    let d = tempfile::tempdir().unwrap();
    write(
        &d.path().join(".github/workflows/checks.yml"),
        "\
jobs:
  checks:
    steps:
      - run: just install
      - run: just lint-fix
      - run: just check
      - run: just backend-test
      - run: just frontend lint
      - run: mise exec -- uv run ruff check .
      - run: mise run typecheck
      - run: pnpm --dir apps/frontend typecheck
      - run: npm ci
      - run: pnpm build
      - run: cd apps/backend && uv run pytest -q
      - run: |
          cd apps/frontend
          pnpm lint
      - env:
          API_TOKEN: ${{ secrets.API_TOKEN }}
        run: just test-e2e
",
    );

    assert_eq!(
        detect_ci(d.path()),
        vec![
            "just check",
            "just backend-test",
            "just frontend lint",
            "mise exec -- uv run ruff check .",
            "mise run typecheck",
            "pnpm --dir apps/frontend typecheck",
            "cd apps/backend && uv run pytest -q",
            "cd apps/frontend && pnpm lint",
        ]
    );

    let left_out = detect_ci_left_out(d.path());
    assert_eq!(left_out.len(), 1);
    assert_eq!(left_out[0].0, "just test-e2e");
    assert!(
        left_out[0]
            .2
            .contains("env API_TOKEN is set from a CI expression"),
        "{:?}",
        left_out[0]
    );
}

#[test]
fn init_detects_root_justfile_and_falls_through_when_no_check_recipe() {
    let d1 = tempfile::tempdir().unwrap();
    let r1 = d1.path();
    git(r1, &["init", "-q"]);
    write(
        &r1.join("justfile"),
        "set dotenv-load\n\ndev:\n  echo dev\n\ncheck: lint test\n  @true\n\nlint:\n  @true\n\ntest:\n  @true\n",
    );
    git(r1, &["add", "."]);
    git(r1, &["commit", "-qm", "init", "--no-gpg-sign"]);

    assert_eq!(detect(r1).unwrap(), vec!["just check"]);
    let out = blyte(r1, &["init", "--print", "--no-verify"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(0));
    assert!(stdout.contains("just check"), "{stdout}");

    let d2 = tempfile::tempdir().unwrap();
    write(&d2.path().join("justfile"), "dev:\n  echo dev\n");
    write(
        &d2.path().join("apps/backend/pyproject.toml"),
        "[project]\nname = \"backend\"\n[tool.ruff]\n",
    );
    write(&d2.path().join("apps/backend/uv.lock"), "");
    assert_eq!(
        detect(d2.path()).unwrap(),
        vec!["(cd apps/backend && uv run ruff check .)"]
    );
}

#[test]
fn detect_fails_loudly_when_pyproject_toml_cannot_be_read() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("pyproject.toml"), [0xff, 0xfe]).unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let err = detect(r).unwrap_err();
    assert!(err.contains("pyproject.toml"), "{err}");

    let out = blyte(r, &["init", "--no-verify"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("pyproject.toml"), "{stderr}");

    let sub = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(sub.path().join("apps/backend")).unwrap();
    std::fs::write(sub.path().join("apps/backend/pyproject.toml"), [0xff, 0xfe]).unwrap();
    let sub_err = detect(sub.path()).unwrap_err();
    assert!(
        sub_err.contains("apps/backend") && sub_err.contains("pyproject.toml"),
        "{sub_err}"
    );
}

#[test]
fn detect_fails_loudly_when_justfile_cannot_be_read() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("justfile"), [0xff, 0xfe]).unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let err = detect(r).unwrap_err();
    assert!(err.contains("justfile"), "{err}");

    let out = blyte(r, &["init", "--no-verify"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("justfile"), "{stderr}");

    let sub = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(sub.path().join("apps/backend")).unwrap();
    std::fs::write(sub.path().join("apps/backend/.justfile"), [0xff, 0xfe]).unwrap();
    let sub_err = detect(sub.path()).unwrap_err();
    assert!(
        sub_err.contains("apps/backend") && sub_err.contains(".justfile"),
        "{sub_err}"
    );
}

#[test]
fn gate_drift_extracts_keys_from_parenthesized_subproject_steps() {
    assert_eq!(
        extract_check_keys("(cd apps/backend && uv run pytest -q)"),
        vec![CheckKey::Tool("pytest".to_string())]
    );
    assert_eq!(
        extract_check_keys("(cd apps/frontend && pnpm run lint)"),
        vec![CheckKey::Pnpm("lint".to_string())]
    );
}
