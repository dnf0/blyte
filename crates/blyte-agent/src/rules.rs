//! Agent rules loaded from `~/.config/blyte/AGENTS.md` and `<repo>/AGENTS.md`.
//!
//! Both files are optional and appended after blyte's built-in instructions (personal first, then
//! repository). Repository rules are checked in the working tree first, then in the linked
//! worktree's main checkout. External-harness skill blocks installed by `blyte skill install` are
//! stripped so blyte runs never read instructions telling them to delegate back to blyte.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The repository rules file name (relative to the repository root).
pub const RULE_FILE: &str = "AGENTS.md";

/// Rules longer than this are cut, with a note, so one large file cannot crowd out the task.
pub const MAX_RULES_CHARS: usize = 48_000;

const SKILL_BLOCKS: [(&str, &str); 2] = [
    ("<!-- blyte:default -->", "<!-- /blyte:default -->"),
    ("<!-- blyte:context -->", "<!-- /blyte:context -->"),
];

/// Loaded rules: where they came from and their text (stripped and capped).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepoRules {
    pub source: PathBuf,
    pub text: String,
}

/// Path to the user's personal `AGENTS.md`, preferring `$XDG_CONFIG_HOME` over `$HOME/.config`.
pub fn user_rules_path() -> Option<PathBuf> {
    user_rules_path_from(
        std::env::var_os("XDG_CONFIG_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Resolve the personal `AGENTS.md` path from explicit `XDG_CONFIG_HOME` and `HOME` values.
pub fn user_rules_path_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(dir) = xdg.filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(dir).join("blyte").join(RULE_FILE));
    }
    home.filter(|v| !v.is_empty()).map(|h| {
        PathBuf::from(h)
            .join(".config")
            .join("blyte")
            .join(RULE_FILE)
    })
}

/// Strip external-harness `blyte:default` and `blyte:context` skill blocks from rules text.
pub fn strip_skill_blocks(text: &str) -> String {
    let mut current = text.to_string();
    for (open, close) in SKILL_BLOCKS {
        while let Some(start) = current.find(open) {
            let after_open = start + open.len();
            let Some(rel_end) = current[after_open..].find(close) else {
                break;
            };
            let end = after_open + rel_end + close.len();
            let before = current[..start].trim_end_matches(['\r', '\n']);
            let after = current[end..].trim_start_matches(['\r', '\n']);
            current = match (before.is_empty(), after.is_empty()) {
                (true, true) => String::new(),
                (true, false) => after.to_string(),
                (false, true) => before.to_string(),
                (false, false) => format!("{before}\n\n{after}"),
            };
        }
    }
    current
}

/// Load a single rules file, stripping skill blocks, skipping missing or empty files, and
/// truncating content past `MAX_RULES_CHARS`.
pub fn load_file(path: &Path) -> Option<RepoRules> {
    let raw = std::fs::read_to_string(path).ok()?;
    let stripped = strip_skill_blocks(&raw);
    let trimmed = stripped.trim();
    if trimmed.is_empty() {
        return None;
    }
    let text = if trimmed.chars().count() > MAX_RULES_CHARS {
        let cut: String = trimmed.chars().take(MAX_RULES_CHARS).collect();
        format!(
            "{cut}\n\n[cut at {MAX_RULES_CHARS} characters; the rest is in {}]",
            path.display()
        )
    } else {
        trimmed.to_string()
    };
    Some(RepoRules {
        source: path.to_path_buf(),
        text,
    })
}

/// Load the user's personal `AGENTS.md`, or `None` when absent or empty.
pub fn load_user() -> Option<RepoRules> {
    load_user_from(user_rules_path().as_deref())
}

/// Load personal rules from an explicit path, or `None` when absent or empty.
pub fn load_user_from(path: Option<&Path>) -> Option<RepoRules> {
    path.and_then(load_file)
}

/// The main checkout's root when `root` is a linked git worktree, else `None`.
fn main_checkout(root: &Path) -> Option<PathBuf> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .current_dir(root)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let common = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let main = common.parent()?.to_path_buf();
    let same = main.canonicalize().ok()? == root.canonicalize().ok()?;
    (!same).then_some(main)
}

/// Load `<repo>/AGENTS.md` for `root` (falling back to the linked worktree's main checkout),
/// or `None` when absent or empty.
pub fn load(root: &Path) -> Option<RepoRules> {
    let mut roots = vec![root.to_path_buf()];
    roots.extend(main_checkout(root));
    for base in &roots {
        if let Some(rules) = load_file(&base.join(RULE_FILE)) {
            return Some(rules);
        }
    }
    None
}

/// The system prompt sections for personal and repository `AGENTS.md` rules (personal first, then
/// repository); empty when neither is present.
pub fn prompt_section(root: &Path) -> String {
    prompt_section_with_user(user_rules_path().as_deref(), root)
}

/// Assemble the prompt sections using an explicit personal rules path and repository root.
pub fn prompt_section_with_user(user_path: Option<&Path>, root: &Path) -> String {
    let mut out = String::new();
    if let Some(u) = load_user_from(user_path) {
        out.push_str(&format!(
            "## User rules\nYour personal rules for agents, from `{}`.\n\n{}\n\n",
            u.source.display(),
            u.text
        ));
    }
    if let Some(r) = load(root) {
        out.push_str(&format!(
            "## Repository rules\nThe repository's own rules for agents, from `{}`. Follow them \
             unless the task says otherwise; where they name a check command, it is the same \
             check that decides completion.\n\n{}\n\n",
            r.source.display(),
            r.text
        ));
    }
    out
}
