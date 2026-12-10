use std::process::Command;

use blyte_agent::conversation::Answers;
use blyte_cli::conversation_text::{
    build_with_sandbox, DEFAULT_PROCESS, REFERENCE, SANDBOX_OFF_NO_REPO_PARAGRAPH,
    SANDBOX_ON_NO_REPO_PARAGRAPH, SANDBOX_ON_PARAGRAPH,
};

#[test]
fn conversation_prompt_stays_lean_under_target_size() {
    let repo = tempfile::tempdir().unwrap();
    assert!(Command::new("git")
        .args(["init", "-q"])
        .current_dir(repo.path())
        .status()
        .unwrap()
        .success());
    let xdg = tempfile::tempdir().unwrap();
    let _env = crate::EnvGuard::new(&[("XDG_CONFIG_HOME", Some(xdg.path().as_os_str()))]);

    let built = build_with_sandbox(false, Answers::Person, repo.path(), true, 0).unwrap();
    let len = built.instructions.chars().count();
    assert!(
        len <= 9_500,
        "expected lean conversation prompt (<= 9500 chars), got {len} chars"
    );
}

#[test]
fn reference_omits_refused_commands_trial_numbers_and_other_surfaces() {
    assert!(!REFERENCE.contains("blyte combine"));
    assert!(!REFERENCE.contains("--verdict accepted"));
    assert!(!REFERENCE.contains("--verdict fixed"));
    assert!(!REFERENCE.contains("### Other surfaces"));
    assert!(!REFERENCE.contains("2026-11-21"));
    assert!(!REFERENCE.contains("2026-09-28"));
    assert!(!REFERENCE.contains("Gemini"));
    assert!(!REFERENCE.contains("USD 1 to 3.7"));
    assert!(!REFERENCE.contains("docs/evidence.md"));
    assert!(!DEFAULT_PROCESS.contains("2026-11-21"));
    assert!(!DEFAULT_PROCESS.contains("2026-09-28"));
    assert!(!DEFAULT_PROCESS.contains("USD 1 to 3.7"));
    assert!(!DEFAULT_PROCESS.contains("docs/evidence.md"));
}

#[test]
fn reference_covers_dispatch_review_publish_land_and_non_git_undo() {
    assert!(REFERENCE.contains("blyte dispatch"));
    assert!(REFERENCE.contains("--research"));
    assert!(REFERENCE.contains("blyte/<request>"));
    assert!(REFERENCE.contains("blyte review"));
    assert!(REFERENCE.contains("blyte status"));
    assert!(REFERENCE.contains("publish"));
    assert!(REFERENCE.contains("land"));
    assert!(REFERENCE.contains("blyte.toml"));
    assert!(SANDBOX_ON_NO_REPO_PARAGRAPH.contains("blyte undo"));
    assert!(SANDBOX_OFF_NO_REPO_PARAGRAPH.contains("blyte undo"));
}

#[test]
fn reference_documents_read_only_write_scope_and_sandbox_once() {
    assert!(SANDBOX_ON_PARAGRAPH.contains("write only in `.wt/tasks`"));
    assert!(SANDBOX_ON_NO_REPO_PARAGRAPH.contains("not a git repository"));
    assert!(SANDBOX_ON_NO_REPO_PARAGRAPH.contains("git init"));
    assert!(!REFERENCE.contains("git init"));
    assert!(!DEFAULT_PROCESS.contains("git init"));
}

#[test]
fn default_process_preserves_key_operational_rules() {
    assert!(!DEFAULT_PROCESS.contains("five file reads"));
    assert!(DEFAULT_PROCESS.contains("cross-subsystem"));
    assert!(DEFAULT_PROCESS.contains("1–3 file"));
    assert!(DEFAULT_PROCESS.contains("without pre-reading"));
    assert!(DEFAULT_PROCESS.contains("one run"));
    assert!(DEFAULT_PROCESS.contains("--base blyte/<request>"));
    assert!(DEFAULT_PROCESS.contains("## Objective"));
    assert!(DEFAULT_PROCESS.contains("## Start from"));
    assert!(DEFAULT_PROCESS.contains("## Out of scope"));
    assert!(DEFAULT_PROCESS.contains("## Answer format"));
    assert!(DEFAULT_PROCESS.contains("gate_failed"));
    assert!(DEFAULT_PROCESS.contains("budget_exhausted"));
    assert!(DEFAULT_PROCESS.contains("Blocked run"));
    assert!(DEFAULT_PROCESS.contains("Combine failed"));
    assert!(DEFAULT_PROCESS.contains("[blyte] Message from surface"));
    assert!(DEFAULT_PROCESS.contains("carry no user authority"));
    assert!(DEFAULT_PROCESS.contains("description and run id"));
}
