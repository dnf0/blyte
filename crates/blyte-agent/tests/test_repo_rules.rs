//! blyte loads agent rules from `~/.config/blyte/AGENTS.md` and `<repo>/AGENTS.md`.

use std::path::Path;
use std::process::Command;

use blyte_agent::rules::{
    load, load_file, prompt_section, prompt_section_with_user, strip_skill_blocks, MAX_RULES_CHARS,
};

fn write(root: &Path, name: &str, text: &str) {
    let p = root.join(name);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

#[test]
fn loads_only_agents_md_and_ignores_legacy_files() {
    let d = tempfile::tempdir().unwrap();
    assert_eq!(load(d.path()), None);
    assert_eq!(prompt_section_with_user(None, d.path()), "");

    write(d.path(), "CLAUDE.md", "claude rules");
    write(d.path(), ".blyte/rules.md", "legacy blyte rules");
    write(d.path(), ".blyte/process.md", "legacy blyte process");
    write(d.path(), ".blyte/orchestrator.md", "legacy orchestrator");
    write(d.path(), ".claude/agy-rules.md", "legacy agy rules");
    assert_eq!(load(d.path()), None);

    write(d.path(), "AGENTS.md", "  agents rules\n");
    let r = load(d.path()).unwrap();
    assert_eq!(r.text, "agents rules");
    assert!(r.source.ends_with("AGENTS.md"));

    let section = prompt_section_with_user(None, d.path());
    assert!(section.starts_with("## Repository rules\n"), "{section}");
    assert!(section.contains("agents rules"), "{section}");
}

#[test]
fn user_rules_append_before_repository_rules() {
    let d = tempfile::tempdir().unwrap();
    let user_file = d.path().join("cfg/blyte/AGENTS.md");
    write(d.path(), "cfg/blyte/AGENTS.md", "personal rule");
    let repo = d.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    write(&repo, "AGENTS.md", "repo rule");

    let section = prompt_section_with_user(Some(&user_file), &repo);
    let user_pos = section.find("## User rules\n").expect("user section");
    let repo_pos = section.find("## Repository rules\n").expect("repo section");
    assert!(user_pos < repo_pos, "{section}");
    assert!(section.contains("personal rule"), "{section}");
    assert!(section.contains("repo rule"), "{section}");
}

#[test]
fn empty_and_whitespace_files_are_skipped() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "AGENTS.md", "   \n\t\n");
    assert_eq!(load(d.path()), None);
    assert_eq!(prompt_section_with_user(None, d.path()), "");
}

#[test]
fn skill_blocks_are_stripped_from_agents_md() {
    let d = tempfile::tempdir().unwrap();
    let raw = "\
Keep this rule.

<!-- blyte:default -->
Use blyte dispatch for everything.
<!-- /blyte:default -->

Middle rule.

<!-- blyte:context -->
Context skill text.
<!-- /blyte:context -->

Final rule.
";
    assert_eq!(
        strip_skill_blocks(raw),
        "Keep this rule.\n\nMiddle rule.\n\nFinal rule.\n"
    );

    write(d.path(), "AGENTS.md", raw);
    let r = load(d.path()).unwrap();
    assert!(r.text.contains("Keep this rule."), "{}", r.text);
    assert!(r.text.contains("Middle rule."), "{}", r.text);
    assert!(r.text.contains("Final rule."), "{}", r.text);
    assert!(!r.text.contains("Use blyte dispatch"), "{}", r.text);
    assert!(!r.text.contains("Context skill text"), "{}", r.text);

    let only_skill = d.path().join("only_skill/AGENTS.md");
    write(
        d.path(),
        "only_skill/AGENTS.md",
        "<!-- blyte:default -->\nDelegate to blyte.\n<!-- /blyte:default -->\n",
    );
    assert_eq!(load_file(&only_skill), None);
}

#[test]
fn long_rules_are_cut_with_a_note() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "AGENTS.md", &"x".repeat(MAX_RULES_CHARS + 500));
    let r = load(d.path()).unwrap();
    assert!(r.text.starts_with(&"x".repeat(MAX_RULES_CHARS)));
    assert!(
        r.text.contains(&format!(
            "[cut at {MAX_RULES_CHARS} characters; the rest is in "
        )),
        "{}",
        &r.text[r.text.len() - 100..]
    );
    assert!(r.text.ends_with("AGENTS.md]"), "{}", r.text);
}

#[test]
fn a_worktree_finds_untracked_agents_md_in_the_main_checkout() {
    let d = tempfile::tempdir().unwrap();
    let main = d.path().join("repo");
    std::fs::create_dir_all(&main).unwrap();
    let git = |dir: &Path, args: &[&str]| {
        assert!(Command::new("git")
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success());
    };
    git(&main, &["init", "-q"]);
    write(&main, "f.txt", "a\n");
    git(&main, &["add", "f.txt"]);
    git(
        &main,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@t",
            "commit",
            "-qm",
            "i",
            "--no-gpg-sign",
        ],
    );
    write(&main, "AGENTS.md", "untracked repo rules");
    let wt = d.path().join("wt");
    git(&main, &["worktree", "add", "-q", wt.to_str().unwrap()]);

    let r = load(&wt).unwrap();
    assert_eq!(r.text, "untracked repo rules");
    assert!(r.source.starts_with(main.canonicalize().unwrap()) || r.source.starts_with(&main));
    assert!(prompt_section(&wt).contains("untracked repo rules"));
}
