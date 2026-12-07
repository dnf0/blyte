//! `glob` follows fd/ripgrep conventions: `.gitignore`d files and `.git` are skipped, other
//! dotfiles are kept, directories match. Local workspaces expand in-process; containers list the
//! repository with one `git ls-files` and match here.
#![cfg(unix)]

use std::path::Path;
use std::process::Command;

use blyte_agent::fs::LocalFs;
use blyte_agent::search::{glob_filter, glob_paths};
use blyte_agent::shell::{LocalShell, Output, Shell};
use blyte_agent::tools::{execute, set_read_roots};
use serde_json::json;

struct NoShell;
impl Shell for NoShell {
    fn exec(&self, command: &str, _: &Path, _: std::time::Duration) -> Result<Output, String> {
        panic!("glob spawned a command: {command}");
    }
    fn describe(&self) -> String {
        String::new()
    }
}

/// Host files presented as a container's (not local), so the tool takes the container route.
struct NotLocal;
impl blyte_agent::fs::Fs for NotLocal {
    fn read(&self, p: &Path) -> Result<String, String> {
        blyte_agent::fs::Fs::read(&LocalFs, p)
    }
    fn write(&self, p: &Path, c: &str) -> Result<(), String> {
        blyte_agent::fs::Fs::write(&LocalFs, p, c)
    }
    fn canonicalize(&self, p: &Path) -> Result<std::path::PathBuf, String> {
        blyte_agent::fs::Fs::canonicalize(&LocalFs, p)
    }
}

fn repo() -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(r)
        .status()
        .unwrap();
    for dir in [
        "src/deep",
        "target/debug",
        "node_modules/pkg",
        ".github/workflows",
    ] {
        std::fs::create_dir_all(r.join(dir)).unwrap();
    }
    std::fs::write(r.join(".gitignore"), "target/\nnode_modules/\n*.log\n").unwrap();
    for f in [
        "a.rs",
        ".env.example",
        "src/b.rs",
        "src/deep/c.rs",
        "target/debug/build.rs",
        "node_modules/pkg/i.js",
        "debug.log",
        ".github/workflows/ci.yml",
    ] {
        std::fs::write(r.join(f), "x").unwrap();
    }
    d
}

#[test]
fn ignored_files_and_dot_git_are_skipped_and_dotfiles_kept() {
    let d = repo();
    assert_eq!(
        glob_paths(d.path(), "**/*.rs", 200).unwrap(),
        vec!["a.rs", "src/b.rs", "src/deep/c.rs"]
    );
    assert_eq!(
        glob_paths(d.path(), "*", 200).unwrap(),
        vec![".env.example", ".github", ".gitignore", "a.rs", "src"]
    );
    assert_eq!(
        glob_paths(d.path(), "**/*.yml", 200).unwrap(),
        vec![".github/workflows/ci.yml"]
    );
    assert_eq!(
        glob_paths(d.path(), "**/*.log", 200).unwrap(),
        Vec::<String>::new()
    );
    assert_eq!(
        glob_paths(d.path(), "src/*", 200).unwrap(),
        vec!["src/b.rs", "src/deep"]
    );
}

#[test]
fn limits_and_patterns_it_does_not_handle() {
    let d = repo();
    assert_eq!(glob_paths(d.path(), "**/*.rs", 2).unwrap().len(), 2);
    assert_eq!(glob_paths(d.path(), "src/", 200).unwrap(), vec!["src"]);
    assert_eq!(
        glob_paths(d.path(), "./src/*.rs", 200).unwrap(),
        vec!["src/b.rs"]
    );
    assert_eq!(glob_paths(d.path(), "././src/", 200).unwrap(), vec!["src"]);
    assert!(glob_paths(d.path(), "/etc/*", 200).is_none());
    assert!(glob_paths(d.path(), "../*", 200).is_none());
    assert!(glob_paths(d.path(), "./../*", 200).is_none());
    assert!(glob_paths(d.path(), ".//etc/*", 200).is_none());
    assert!(glob_paths(d.path(), "", 200).is_none());
    assert!(glob_paths(d.path(), ".", 200).is_none());
    assert!(glob_paths(d.path(), "./", 200).is_none());
}

#[test]
fn benign_dot_slash_and_trailing_slash_work_without_spawning() {
    let d = repo();
    let dot_slash = execute(
        d.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "./src/**/*.rs"}),
    );
    assert!(!dot_slash.is_error, "{dot_slash:?}");
    assert_eq!(dot_slash.content, "2 file(s):\nsrc/b.rs\nsrc/deep/c.rs");

    let trailing = execute(
        d.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "src/"}),
    );
    assert!(!trailing.is_error, "{trailing:?}");
    assert_eq!(trailing.content, "1 file(s):\nsrc");
}

#[test]
fn invalid_patterns_and_shell_metacharacters_return_error_without_shell_execution() {
    let d = repo();
    let marker = d.path().join("pwned");
    let marker_str = marker.display();
    let bad_patterns = [
        format!("$(touch {marker_str})"),
        format!("./$(touch {marker_str})"),
        format!("*.rs; touch {marker_str}"),
        format!("'$(touch {marker_str})'"),
        format!("`touch {marker_str}`"),
        "[unclosed".to_string(),
        "/etc/*".to_string(),
        "../*".to_string(),
    ];
    for pattern in &bad_patterns {
        let local = execute(
            d.path(),
            &NoShell,
            &LocalFs,
            "glob",
            &json!({"pattern": pattern}),
        );
        assert!(
            local.is_error,
            "local glob should reject {pattern:?}, got {local:?}"
        );
        assert!(
            !marker.exists(),
            "local glob executed shell code for {pattern:?}"
        );

        let container = execute(
            d.path(),
            &NoShell,
            &NotLocal,
            "glob",
            &json!({"pattern": pattern}),
        );
        assert!(
            container.is_error,
            "container glob should reject {pattern:?}, got {container:?}"
        );
        assert!(
            !marker.exists(),
            "container glob executed shell code for {pattern:?}"
        );
    }
}

#[test]
fn a_file_listing_is_filtered_with_directories_derived() {
    let listing = "a.rs\nsrc/b.rs\nsrc/deep/c.rs\n.github/workflows/ci.yml\n";
    assert_eq!(
        glob_filter(listing, "src/*", 200).unwrap(),
        vec!["src/b.rs", "src/deep"]
    );
    assert_eq!(
        glob_filter(listing, "**/*.rs", 200).unwrap(),
        vec!["a.rs", "src/b.rs", "src/deep/c.rs"]
    );
    assert_eq!(
        glob_filter(listing, "*", 200).unwrap(),
        vec![".github", "a.rs", "src"]
    );
    assert!(glob_filter(listing, "/abs/*", 200).is_none());
}

#[test]
fn the_local_tool_expands_without_spawning() {
    let d = repo();
    let o = execute(
        d.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "src/**/*.rs"}),
    );
    assert_eq!(o.content, "2 file(s):\nsrc/b.rs\nsrc/deep/c.rs");
    let none = execute(
        d.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "*.zz"}),
    );
    assert_eq!(none.content, "no files match *.zz");
}

#[test]
fn the_container_route_lists_with_git_and_matches_the_same() {
    let d = repo();
    let o = execute(
        d.path(),
        &LocalShell,
        &NotLocal,
        "glob",
        &json!({"pattern": "**/*.rs"}),
    );
    assert_eq!(o.content, "3 file(s):\na.rs\nsrc/b.rs\nsrc/deep/c.rs");
}

#[test]
fn outside_a_git_repository_the_container_route_falls_back_to_the_shell() {
    let d = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(d.path().join("target")).unwrap();
    std::fs::write(d.path().join("target/x.rs"), "x").unwrap();
    let o = execute(
        d.path(),
        &LocalShell,
        &NotLocal,
        "glob",
        &json!({"pattern": "**/*.rs"}),
    );
    assert_eq!(o.content, "1 file(s):\ntarget/x.rs");
}

#[test]
fn path_searches_under_a_read_root_and_rejects_paths_outside() {
    let ws = tempfile::tempdir().unwrap();
    let code = repo();
    let dir = code.path().to_string_lossy().to_string();

    let rejected = execute(
        ws.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "src/**/*.rs", "path": &dir}),
    );
    let grep_rejected = execute(
        ws.path(),
        &NoShell,
        &LocalFs,
        "grep",
        &json!({"pattern": "x", "path": &dir}),
    );
    assert!(rejected.is_error);
    assert_eq!(rejected.content, grep_rejected.content);

    set_read_roots(vec![code.path().to_path_buf()]);
    let o = execute(
        ws.path(),
        &NoShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "src/**/*.rs", "path": &dir}),
    );
    assert!(!o.is_error, "{o:?}");
    assert_eq!(
        o.content,
        format!("2 file(s):\n{dir}/src/b.rs\n{dir}/src/deep/c.rs")
    );
    let container = execute(
        ws.path(),
        &LocalShell,
        &NotLocal,
        "glob",
        &json!({"pattern": "src/**/*.rs", "path": &dir}),
    );
    assert_eq!(
        container.content,
        format!("2 file(s):\n{dir}/src/b.rs\n{dir}/src/deep/c.rs")
    );
    set_read_roots(vec![]);
}

#[test]
fn glob_reports_cap_and_total_when_truncated() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    Command::new("git")
        .args(["init", "-q"])
        .current_dir(r)
        .status()
        .unwrap();
    let total = blyte_agent::tools::MAX_MATCHES + 25;
    for i in 0..total {
        std::fs::write(r.join(format!("f_{i:04}.txt")), "x").unwrap();
    }

    let local = execute(r, &NoShell, &LocalFs, "glob", &json!({"pattern": "*.txt"}));
    assert!(!local.is_error, "{}", local.content);
    let expected_notice = format!(
        "[capped at {} of {total} matches;",
        blyte_agent::tools::MAX_MATCHES
    );
    assert!(
        local.content.contains(&expected_notice),
        "expected glob cap notice, got tail: {}",
        &local.content[local.content.len().saturating_sub(200)..]
    );

    let container = execute(
        r,
        &LocalShell,
        &NotLocal,
        "glob",
        &json!({"pattern": "*.txt"}),
    );
    assert!(!container.is_error, "{}", container.content);
    assert!(
        container.content.contains(&expected_notice),
        "expected container glob cap notice, got tail: {}",
        &container.content[container.content.len().saturating_sub(200)..]
    );
}
