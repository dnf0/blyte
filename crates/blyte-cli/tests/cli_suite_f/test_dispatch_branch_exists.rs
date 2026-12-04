use std::path::Path;
use std::process::Command;

use blyte_cli::dispatch::branch_exists_message;

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    git(d.path(), &["init", "-q", "-b", "main"]);
    std::fs::write(d.path().join("f.txt"), "a\n").unwrap();
    std::fs::write(d.path().join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();
    git(d.path(), &["add", "."]);
    git(d.path(), &["commit", "-qm", "init", "--no-gpg-sign"]);
    d
}

fn blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_STATE_DIR", dir.join(".state"))
        .env("BLYTE_GATE_SLOT_DIR", dir.join(".slots"))
        .env("BLYTE_GATE_SLOTS", "16")
        .env("BLYTE_ENV_FILE", "")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENAI_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_API_KEY")
        .env("HOME", dir)
        .env("XDG_CONFIG_HOME", dir)
        .output()
        .unwrap()
}

#[test]
fn dispatch_explains_existing_unmerged_wip_branch() {
    let r = repo();
    git(r.path(), &["checkout", "-qb", "wip/A1"]);
    std::fs::write(r.path().join("f.txt"), "b\n").unwrap();
    git(r.path(), &["commit", "-qam", "work", "--no-gpg-sign"]);
    git(r.path(), &["checkout", "-q", "main"]);

    std::fs::write(r.path().join("task.md"), "Do work.\n").unwrap();
    let out = blyte(r.path(), &["dispatch", "A1", "task.md", "--sandbox", "off"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "error: branch wip/A1 already exists from an earlier run and is not merged. Review it with `blyte review A1`, delete it (`git branch -D wip/A1`) if it is not needed, or dispatch with a new ID."
        ),
        "unexpected stderr: {stderr}"
    );
    assert_eq!(
        branch_exists_message(r.path(), "wip/A1", "A1"),
        "error: branch wip/A1 already exists from an earlier run and is not merged. Review it with `blyte review A1`, delete it (`git branch -D wip/A1`) if it is not needed, or dispatch with a new ID."
    );
}

#[test]
fn dispatch_explains_existing_merged_wip_branch() {
    let r = repo();
    git(r.path(), &["branch", "wip/A1"]);

    assert_eq!(
        branch_exists_message(r.path(), "wip/A1", "A1"),
        "error: branch wip/A1 already exists from an earlier run, and its work is already merged. Run `blyte clean` to remove it, or dispatch with a new ID."
    );

    std::fs::write(r.path().join("task.md"), "Do work.\n").unwrap();
    let out = blyte(
        r.path(),
        &[
            "dispatch",
            "A1",
            "task.md",
            "--no-base-check",
            "--sandbox",
            "off",
        ],
    );
    assert_eq!(out.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "dispatch: replaced the earlier run A1 (merged); its records are in .wt/archive/A1-"
        ),
        "unexpected stderr: {stderr}"
    );
}

#[test]
fn refused_dispatch_writes_refusal_and_prints_json() {
    let r = repo();
    git(r.path(), &["checkout", "-qb", "wip/A1"]);
    std::fs::write(r.path().join("f.txt"), "b\n").unwrap();
    git(r.path(), &["commit", "-qam", "work", "--no-gpg-sign"]);
    git(r.path(), &["checkout", "-q", "main"]);

    let wt = r.path().join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    let earlier_summary = r#"{"outcome":"verified","turns":3,"cost_usd":0.1}"#;
    std::fs::write(wt.join("A1.json"), earlier_summary).unwrap();

    std::fs::write(r.path().join("task.md"), "Do work.\n").unwrap();
    let out = blyte(r.path(), &["dispatch", "A1", "task.md", "--sandbox", "off"]);
    assert_eq!(out.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains(
            "error: branch wip/A1 already exists from an earlier run and is not merged. Review it with `blyte review A1`, delete it (`git branch -D wip/A1`) if it is not needed, or dispatch with a new ID."
        ),
        "unexpected stderr: {stderr}"
    );

    let stdout_json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(stdout_json["outcome"], "refused");
    assert_eq!(stdout_json["exit"], 2);
    assert_eq!(stdout_json["id"], "A1");
    let stdout_error = stdout_json["error"].as_str().unwrap();
    assert!(
        stdout_error.contains("already exists from an earlier run"),
        "unexpected error: {stdout_error}"
    );

    let refused_path = wt.join("A1.refused.json");
    assert!(refused_path.is_file());
    let refused_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&refused_path).unwrap()).unwrap();
    assert_eq!(refused_json["id"], "A1");
    assert!(refused_json["refused_at"].as_u64().is_some());
    assert_eq!(refused_json["error"].as_str(), Some(stdout_error));

    assert_eq!(
        std::fs::read(wt.join("A1.json")).unwrap(),
        earlier_summary.as_bytes()
    );
}

#[test]
fn wait_reports_refused_dispatch_not_earlier_run() {
    let r = repo();
    git(r.path(), &["checkout", "-qb", "wip/A1"]);
    std::fs::write(r.path().join("f.txt"), "b\n").unwrap();
    git(r.path(), &["commit", "-qam", "work", "--no-gpg-sign"]);
    git(r.path(), &["checkout", "-q", "main"]);

    let wt = r.path().join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    std::fs::write(
        wt.join("A1.json"),
        r#"{"outcome":"verified","turns":3,"cost_usd":0.1}"#,
    )
    .unwrap();

    std::fs::write(r.path().join("task.md"), "Do work.\n").unwrap();
    let dispatch_out = blyte(r.path(), &["dispatch", "A1", "task.md", "--sandbox", "off"]);
    assert_eq!(dispatch_out.status.code(), Some(2));

    let wait_out = blyte(r.path(), &["wait", "A1"]);
    assert_eq!(wait_out.status.code(), Some(0));
    let stdout = String::from_utf8(wait_out.stdout).unwrap();
    let stderr = String::from_utf8(wait_out.stderr).unwrap();
    assert_eq!(stdout, "A1 refused - -\n");
    assert!(
        stderr.contains("A1: error: branch wip/A1 already exists"),
        "unexpected stderr: {stderr}"
    );
    assert!(!stdout.contains("A1 verified"), "stdout: {stdout}");
}
