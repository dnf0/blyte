//! No tool result can overflow the model's context: output is bounded by size, not only lines,
//! and the grep fallback never searches dependency or build directories.

use blyte_agent::fs::LocalFs;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools::{
    bound_output, bound_output_with, execute, grep_command, MAX_OUTPUT_CHARS,
};
use serde_json::json;

#[test]
fn a_huge_single_line_is_capped() {
    let out = bound_output(&"a".repeat(5_000_000));
    assert!(
        out.chars().count() <= MAX_OUTPUT_CHARS + 200,
        "{} chars",
        out.chars().count()
    );
    assert!(out.contains("chars elided by blyte"), "{out}");
}

#[test]
fn single_line_json_payload_under_cap_passes_through_intact() {
    let payload = format!(
        r#"{{"id":"page-1","content":"{}","tail":"end"}}"#,
        "x".repeat(9_000)
    );
    assert!(payload.chars().count() > 9_000);
    assert!(payload.chars().count() <= MAX_OUTPUT_CHARS);
    assert_eq!(bound_output(&payload), payload);
    assert_eq!(bound_output_with(&payload, 400, 500), payload);
}

#[test]
fn single_line_payload_over_cap_keeps_head_and_tail() {
    let head_marker = r#"{"head":"START_MARKER","body":""#;
    let tail_marker = r#"","tail":"END_MARKER"}"#;
    let filler_len = 100_000 - head_marker.len() - tail_marker.len();
    let payload = format!("{head_marker}{}{tail_marker}", "a".repeat(filler_len));
    assert_eq!(payload.chars().count(), 100_000);

    let out = bound_output(&payload);
    assert!(out.starts_with(head_marker), "head must be kept");
    assert!(out.ends_with(tail_marker), "tail must be kept");
    assert!(
        out.contains(&format!(
            "[... {} chars elided by blyte ...]",
            100_000 - MAX_OUTPUT_CHARS
        )),
        "expected elision count in marker"
    );
    assert!(
        out.chars().count() <= MAX_OUTPUT_CHARS + 200,
        "{} chars",
        out.chars().count()
    );
}

#[test]
fn many_long_lines_are_capped_in_total() {
    let text: String = (0..300)
        .map(|i| format!("{i} {}\n", "x".repeat(450)))
        .collect();
    let out = bound_output(&text);
    assert!(out.len() <= MAX_OUTPUT_CHARS + 200, "{} chars", out.len());
    assert!(out.contains("elided by blyte"));
    assert!(out.starts_with("0 "), "the head is kept");
    assert!(
        out.trim_end().starts_with("0 ") && out.contains("299 "),
        "the tail is kept"
    );
}

#[test]
fn ordinary_output_is_untouched() {
    let text = "exit 0\nall 11 tests passed\n";
    assert_eq!(bound_output(text), text);
}

#[test]
fn five_hundred_line_output_under_char_cap_is_not_elided() {
    let json_lines: String = (0..500)
        .map(|i| format!(r#"  {{"item": {i}, "ok": true}},"#))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(json_lines.chars().count() < MAX_OUTPUT_CHARS);
    assert_eq!(bound_output(&json_lines), json_lines);
    assert_eq!(bound_output_with(&json_lines, 400, 500), json_lines);

    let many_short_lines: String = (1..=2_500).map(|i| format!("line {i}\n")).collect();
    assert!(many_short_lines.chars().count() < MAX_OUTPUT_CHARS);
    let bounded = bound_output(&many_short_lines);
    assert!(bounded.contains("lines elided by blyte"), "{bounded}");
    assert!(bounded.contains("line 1\n"));
    assert!(bounded.contains("line 2500"));
}

#[test]
fn every_tool_result_is_bounded() {
    let d = tempfile::tempdir().unwrap();
    // One 2 MB line, as minified JavaScript produces.
    let r = execute(
        d.path(),
        &LocalShell,
        &LocalFs,
        "bash",
        &json!({"command": "head -c 2000000 /dev/zero | tr '\\0' a"}),
    );
    assert!(
        r.content.chars().count() <= MAX_OUTPUT_CHARS + 200,
        "{} chars",
        r.content.chars().count()
    );
    assert!(r.content.starts_with("exit 0"));
    assert!(r.content.contains("chars elided by blyte"));

    std::fs::write(d.path().join("min.js"), "b".repeat(3_000_000)).unwrap();
    let r = execute(
        d.path(),
        &LocalShell,
        &LocalFs,
        "read",
        &json!({"path": "min.js"}),
    );
    assert!(
        r.content.chars().count() <= MAX_OUTPUT_CHARS + 200,
        "{} chars",
        r.content.chars().count()
    );
    assert!(r.content.contains("chars elided by blyte"));
}

#[test]
fn the_grep_fallback_skips_dependency_and_build_directories() {
    let cmd = grep_command(false, "test.*\\.ts", ".", "");
    for dir in ["node_modules", ".git", "target", ".venv", "dist", "build"] {
        assert!(cmd.contains(&format!("--exclude-dir={dir}")), "{cmd}");
    }
    let rg = grep_command(true, "x", ".", "*.rs");
    assert!(rg.starts_with("rg "), "{rg}");
    assert!(rg.contains("--glob"), "{rg}");
}
