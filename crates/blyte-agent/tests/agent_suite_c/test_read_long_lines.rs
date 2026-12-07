//! Both `read` and command output keep long lines intact when total output fits under
//! `MAX_OUTPUT_CHARS`, eliding head and tail only past `MAX_OUTPUT_CHARS`.

use blyte_agent::fs::LocalFs;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools::{execute, MAX_OUTPUT_CHARS};
use serde_json::json;

fn write(d: &tempfile::TempDir, name: &str, body: &str) {
    std::fs::write(d.path().join(name), body).unwrap();
}

#[test]
fn read_keeps_a_long_line_whole() {
    let d = tempfile::tempdir().unwrap();
    let line = format!("start {} end", "x".repeat(1_500));
    write(&d, "plan.md", &format!("# Plan\n{line}\nlast\n"));
    let o = execute(
        d.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({"path": "plan.md"}),
    );
    assert!(
        o.content.contains(&line),
        "the whole 1,510-character line must come back"
    );
    assert!(!o.content.contains("elided by blyte"));
}

#[test]
fn read_caps_a_minified_line_over_output_cap() {
    let d = tempfile::tempdir().unwrap();
    let body = format!("START{}END", "y".repeat(100_000));
    write(&d, "app.min.js", &body);
    let o = execute(
        d.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({"path": "app.min.js"}),
    );
    assert!(o.content.contains("chars elided by blyte"));
    assert!(o.content.contains("START"), "head kept");
    assert!(o.content.ends_with("END"), "tail kept");
    assert!(
        o.content.chars().count() <= MAX_OUTPUT_CHARS + 200,
        "{}",
        o.content.chars().count()
    );
}

#[test]
fn command_output_keeps_long_lines_under_output_cap() {
    let d = tempfile::tempdir().unwrap();
    let line = format!("head_{}_tail", "z".repeat(1_500));
    write(&d, "plan.md", &format!("{line}\n"));
    let o = execute(
        d.path(),
        &LocalShell,
        &LocalFs,
        "bash",
        &json!({"command": "cat plan.md"}),
    );
    assert!(
        o.content.contains(&line),
        "long line under MAX_OUTPUT_CHARS must not be clipped"
    );
    assert!(!o.content.contains("elided by blyte"));
}
