//! Explicit `end_line` ranges are honoured even when reading from line 1, while omitting
//! `end_line` returns the whole file up to the read budget.

use blyte_agent::fs::LocalFs;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools::{execute, READ_LINE_BUDGET};
use serde_json::json;

fn file(d: &tempfile::TempDir, name: &str, lines: usize) {
    let body: String = (1..=lines).map(|i| format!("{i:08}\n")).collect();
    std::fs::write(d.path().join(name), body).unwrap();
}

fn read(d: &tempfile::TempDir, args: serde_json::Value) -> String {
    execute(d.path(), &LocalShell, &LocalFs, "read", &args).content
}

#[test]
fn explicit_end_line_from_line_one_is_honoured() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "run.rs", 700);
    let o = read(
        &d,
        json!({"path": "run.rs", "start_line": 1, "end_line": 200}),
    );
    assert_eq!(o.lines().count(), 200);
    assert!(o.contains("00000001") && o.ends_with("00000200"));
}

#[test]
fn explicit_end_line_alone_is_honoured_from_line_one() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "run.rs", 700);
    let o = read(&d, json!({"path": "run.rs", "end_line": 50}));
    assert_eq!(o.lines().count(), 50);
    assert!(o.contains("00000001") && o.ends_with("00000050"));
}

#[test]
fn omitted_end_line_returns_whole_file_up_to_budget() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "run.rs", 700);
    let o = read(&d, json!({"path": "run.rs"}));
    assert_eq!(o.lines().count(), 700);
    assert!(o.ends_with("00000700"));
}

#[test]
fn a_range_starting_later_is_honoured() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "run.rs", 700);
    let o = read(
        &d,
        json!({"path": "run.rs", "start_line": 470, "end_line": 490}),
    );
    assert_eq!(o.lines().count(), 21);
    assert!(o.contains("00000470") && o.ends_with("00000490"));
}

#[test]
fn a_range_from_the_top_of_a_file_too_big_to_fit_is_honoured() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "big.rs", READ_LINE_BUDGET + 500);
    let o = read(
        &d,
        json!({"path": "big.rs", "start_line": 1, "end_line": 100}),
    );
    assert_eq!(o.lines().count(), 100);
    assert!(!o.contains("elided"));
}

#[test]
fn an_end_line_before_the_start_line_is_an_error_not_a_panic() {
    let d = tempfile::tempdir().unwrap();
    file(&d, "run.rs", 700);
    let args = json!({"path": "run.rs", "start_line": 220, "end_line": 200});
    let o = execute(d.path(), &LocalShell, &LocalFs, "read", &args);
    assert!(o.is_error);
    assert!(o.content.contains("before start_line"));
}
