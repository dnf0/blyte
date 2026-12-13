//! A run may read extra directories with read and grep, and never write there: research runs had to
//! read the code they studied through the shell, 79 turns of 80 (2026-10-01).

use std::sync::Mutex;

use blyte_agent::fs::LocalFs;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools::{execute, set_read_roots};
use serde_json::json;

static READ_ROOTS_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn read_roots_are_readable_and_never_writable() {
    let _lock = READ_ROOTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = tempfile::tempdir().unwrap();
    let ws = t.path().join("scratch");
    let code = t.path().join("repo");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(code.join("src")).unwrap();
    std::fs::write(code.join("src/lib.rs"), "pub fn answer() -> u32 { 42 }\n").unwrap();
    let file = code.join("src/lib.rs").to_string_lossy().to_string();
    let dir = code.to_string_lossy().to_string();

    set_read_roots(vec![]);
    let before = execute(&ws, &LocalShell, &LocalFs, "read", &json!({"path": file}));
    assert_eq!(
        before.content,
        format!(
            "path escapes the workspace: {file}. This run can read the workspace. Do not look for another copy: if the task needs this path, say in your answer that it was not readable."
        )
    );

    set_read_roots(vec![code.clone()]);
    let read = execute(&ws, &LocalShell, &LocalFs, "read", &json!({"path": file}));
    assert!(read.content.contains("answer"), "{}", read.content);
    let grep = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "grep",
        &json!({"pattern": "fn answer", "path": dir}),
    );
    assert!(grep.content.contains("lib.rs"), "{}", grep.content);

    let write = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "write",
        &json!({"path": file, "content": "x"}),
    );
    assert_eq!(write.content, format!("path escapes the workspace: {file}"));
    assert!(std::fs::read_to_string(code.join("src/lib.rs"))
        .unwrap()
        .contains("42"));
    let outside = t.path().join("other.txt");
    std::fs::write(&outside, "secret").unwrap();
    let other = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "read",
        &json!({"path": outside.to_string_lossy()}),
    );
    assert_eq!(
        other.content,
        format!(
            "path escapes the workspace: {}. This run can read the workspace and {}. Do not look for another copy: if the task needs this path, say in your answer that it was not readable.",
            outside.display(),
            code.display()
        )
    );
    set_read_roots(vec![]);
}

#[test]
fn read_roots_allow_wt_scratch_and_block_other_wt_and_outside_paths() {
    let _lock = READ_ROOTS_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = tempfile::tempdir().unwrap();
    let repo = t.path().join("repo");
    let ws = repo.join(".wt/R1");
    let scratch = repo.join(".wt/scratch/fixture");
    let surfaces = repo.join(".wt/surfaces/s0000000000000001");
    let tasks = repo.join(".wt/tasks");
    let outside = t.path().join("outside");
    std::fs::create_dir_all(&ws).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    std::fs::create_dir_all(&surfaces).unwrap();
    std::fs::create_dir_all(&tasks).unwrap();
    std::fs::create_dir_all(&outside).unwrap();

    assert!(std::process::Command::new("git")
        .args(["init", "-q"])
        .current_dir(&repo)
        .status()
        .unwrap()
        .success());
    std::fs::write(repo.join(".gitignore"), ".wt/\n").unwrap();
    std::fs::write(
        scratch.join("bench.rs"),
        "pub fn bench_probe() -> u32 { 7 }\n",
    )
    .unwrap();
    std::fs::write(surfaces.join("entries.jsonl"), "surface_secret_token\n").unwrap();
    std::fs::write(tasks.join("T1.md"), "task_secret_body\n").unwrap();
    std::fs::write(repo.join(".wt/OTHER.log"), "other_run_log_secret\n").unwrap();
    std::fs::write(outside.join("secret.txt"), "outside_repo_secret\n").unwrap();

    #[cfg(unix)]
    std::os::unix::fs::symlink(
        surfaces.join("entries.jsonl"),
        scratch.join("escape_link.jsonl"),
    )
    .unwrap();

    set_read_roots(vec![repo.clone(), repo.join(".wt/scratch")]);

    let scratch_file = scratch.join("bench.rs").to_string_lossy().to_string();
    let read_ok = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "read",
        &json!({"path": scratch_file}),
    );
    assert!(!read_ok.is_error, "{}", read_ok.content);
    assert!(
        read_ok.content.contains("bench_probe"),
        "{}",
        read_ok.content
    );

    let glob_ok = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "glob",
        &json!({"pattern": "**/*.rs", "path": scratch.to_string_lossy()}),
    );
    assert!(!glob_ok.is_error, "{}", glob_ok.content);
    assert!(glob_ok.content.contains("bench.rs"), "{}", glob_ok.content);

    let grep_ok = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "grep",
        &json!({"pattern": "bench_probe", "path": scratch.to_string_lossy()}),
    );
    assert!(!grep_ok.is_error, "{}", grep_ok.content);
    assert!(grep_ok.content.contains("bench.rs"), "{}", grep_ok.content);

    for denied in [
        surfaces.join("entries.jsonl"),
        tasks.join("T1.md"),
        repo.join(".wt/OTHER.log"),
        outside.join("secret.txt"),
    ] {
        let out = execute(
            &ws,
            &LocalShell,
            &LocalFs,
            "read",
            &json!({"path": denied.to_string_lossy()}),
        );
        assert!(
            out.is_error,
            "read of {} must fail: {}",
            denied.display(),
            out.content
        );
        assert!(
            out.content.contains("path escapes the workspace"),
            "unexpected error for {}: {}",
            denied.display(),
            out.content
        );
    }

    #[cfg(unix)]
    {
        let link_out = execute(
            &ws,
            &LocalShell,
            &LocalFs,
            "read",
            &json!({"path": scratch.join("escape_link.jsonl").to_string_lossy()}),
        );
        assert!(link_out.is_error, "{}", link_out.content);
        assert!(
            !link_out.content.contains("surface_secret_token"),
            "{}",
            link_out.content
        );
    }

    let glob_surface = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "glob",
        &json!({"pattern": ".wt/surfaces/*", "path": repo.to_string_lossy()}),
    );
    assert!(
        !glob_surface.content.contains("entries.jsonl"),
        "{}",
        glob_surface.content
    );

    let glob_literal = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "glob",
        &json!({"pattern": ".wt/OTHER.log", "path": repo.to_string_lossy()}),
    );
    assert!(
        glob_literal.content.contains("no files match"),
        "{}",
        glob_literal.content
    );

    let grep_wt = execute(
        &ws,
        &LocalShell,
        &LocalFs,
        "grep",
        &json!({"pattern": "secret", "path": repo.to_string_lossy(), "glob": ".wt/**"}),
    );
    assert!(
        !grep_wt.content.contains("surface_secret_token")
            && !grep_wt.content.contains("task_secret_body")
            && !grep_wt.content.contains("other_run_log_secret"),
        "{}",
        grep_wt.content
    );

    set_read_roots(vec![]);
}
