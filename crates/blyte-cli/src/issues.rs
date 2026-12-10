//! Inspection and clearing of unattended friction reports logged by `report_issue`.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// A single friction report entry recorded in `issues.jsonl`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueEntry {
    pub ts: u64,
    pub repo: String,
    pub run_id: String,
    pub category: String,
    pub summary: String,
    pub turn: usize,
}

/// Result of reading `issues.jsonl`, including any skipped malformed lines.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LoadResult {
    pub entries: Vec<IssueEntry>,
    pub skipped_lines: usize,
}

/// Machine-readable report emitted by `blyte issues --json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuesReport {
    pub total: usize,
    pub by_category: BTreeMap<String, usize>,
    pub issues: Vec<IssueEntry>,
}

/// Returns the default path for the unattended friction issues log:
/// `$XDG_STATE_HOME/blyte/issues.jsonl` when `XDG_STATE_HOME` is set and non-empty,
/// otherwise `$HOME/.local/state/blyte/issues.jsonl`.
pub fn default_path() -> Option<PathBuf> {
    path_from(
        std::env::var_os("XDG_STATE_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// Resolves the issues log path from explicit `XDG_STATE_HOME` and `HOME` values.
pub fn path_from(xdg: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(xdg) = xdg.filter(|s| !s.is_empty()) {
        return Some(Path::new(xdg).join("blyte").join("issues.jsonl"));
    }
    if let Some(home) = home.filter(|s| !s.is_empty()) {
        return Some(
            Path::new(home)
                .join(".local")
                .join("state")
                .join("blyte")
                .join("issues.jsonl"),
        );
    }
    None
}

/// Validates that `category` is one of `blyte_agent::tools::REPORT_ISSUE_CATEGORIES`.
pub fn validate_category(category: &str) -> Result<&str, String> {
    if blyte_agent::tools::REPORT_ISSUE_CATEGORIES.contains(&category) {
        Ok(category)
    } else {
        Err(format!(
            "unknown category `{category}`; expected one of: {}",
            blyte_agent::tools::REPORT_ISSUE_CATEGORIES.join(", ")
        ))
    }
}

/// Reads and parses `issues.jsonl`, ignoring blank lines and counting malformed lines.
pub fn read_log(path: &Path) -> std::io::Result<LoadResult> {
    let file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(LoadResult::default()),
        Err(e) => return Err(e),
    };
    let mut reader = BufReader::new(file);
    let mut result = LoadResult::default();
    let mut buf = Vec::new();
    loop {
        buf.clear();
        let n = reader.read_until(b'\n', &mut buf)?;
        if n == 0 {
            break;
        }
        let Ok(line) = std::str::from_utf8(&buf) else {
            result.skipped_lines += 1;
            continue;
        };
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        match serde_json::from_str::<IssueEntry>(trimmed) {
            Ok(entry) => result.entries.push(entry),
            Err(_) => result.skipped_lines += 1,
        }
    }
    Ok(result)
}

/// Removes `path` if present, returning `Ok(true)` when removed and `Ok(false)` when absent.
pub fn clear_log(path: &Path) -> std::io::Result<bool> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e),
    }
}

struct RepoMatcher {
    raw: String,
    repo_of_raw: String,
    canonical: Option<String>,
}

impl RepoMatcher {
    fn new(path: &Path) -> Self {
        let raw = path.to_string_lossy().into_owned();
        let repo_of_raw = crate::usage_log::repo_of(path);
        let canonical = std::fs::canonicalize(path)
            .ok()
            .map(|c| crate::usage_log::repo_of(&c));
        Self {
            raw,
            repo_of_raw,
            canonical,
        }
    }

    fn matches(&self, entry_repo: &str) -> bool {
        if entry_repo == self.raw
            || entry_repo == self.repo_of_raw
            || Path::new(entry_repo) == Path::new(&self.raw)
        {
            return true;
        }
        if let Some(ref canon) = self.canonical {
            if entry_repo == canon || Path::new(entry_repo) == Path::new(canon) {
                return true;
            }
            if let Ok(entry_canon) = std::fs::canonicalize(entry_repo) {
                if crate::usage_log::repo_of(&entry_canon) == *canon {
                    return true;
                }
            }
        }
        false
    }
}

/// Filters, aggregates, sorts (most recent first), and caps issue entries.
pub fn build_report(
    entries: &[IssueEntry],
    repo: Option<&Path>,
    category: Option<&str>,
    since: Option<u64>,
    limit: usize,
) -> IssuesReport {
    let repo_matcher = repo.map(RepoMatcher::new);
    let mut matched: Vec<IssueEntry> = entries
        .iter()
        .filter(|entry| {
            if let Some(cat) = category {
                if entry.category != cat {
                    return false;
                }
            }
            if let Some(since_ts) = since {
                if entry.ts < since_ts {
                    return false;
                }
            }
            if let Some(ref matcher) = repo_matcher {
                if !matcher.matches(&entry.repo) {
                    return false;
                }
            }
            true
        })
        .cloned()
        .collect();

    let total = matched.len();
    let mut by_category = BTreeMap::new();
    for cat in blyte_agent::tools::REPORT_ISSUE_CATEGORIES {
        by_category.insert(cat.to_string(), 0usize);
    }
    for entry in &matched {
        *by_category.entry(entry.category.clone()).or_insert(0) += 1;
    }

    matched.reverse();
    matched.sort_by_key(|a| std::cmp::Reverse(a.ts));
    matched.truncate(limit);

    IssuesReport {
        total,
        by_category,
        issues: matched,
    }
}

fn repo_display_name(repo: &str) -> &str {
    Path::new(repo)
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or(repo)
}

/// Formats an [`IssuesReport`] for human terminal output.
pub fn format_report(report: &IssuesReport) -> String {
    if report.total == 0 {
        return "No reported issues.".to_string();
    }
    let mut header_parts: Vec<String> = blyte_agent::tools::REPORT_ISSUE_CATEGORIES
        .iter()
        .map(|cat| {
            let count = report.by_category.get(*cat).copied().unwrap_or(0);
            format!("{cat}: {count}")
        })
        .collect();
    for (cat, count) in &report.by_category {
        if *count > 0 && !blyte_agent::tools::REPORT_ISSUE_CATEGORIES.contains(&cat.as_str()) {
            header_parts.push(format!("{cat}: {count}"));
        }
    }
    let mut lines = Vec::with_capacity(report.issues.len() + 2);
    lines.push(header_parts.join(" · "));
    for entry in &report.issues {
        lines.push(format!(
            "[{}] {} {} (turn {}): {}",
            entry.category,
            repo_display_name(&entry.repo),
            entry.run_id,
            entry.turn,
            entry.summary
        ));
    }
    if report.issues.len() < report.total {
        lines.push(format!(
            "(showing {} of {} issues)",
            report.issues.len(),
            report.total
        ));
    }
    lines.join("\n")
}

/// Executes the `blyte issues` subcommand using the default log path and standard streams.
pub fn run(args: &crate::cli::IssuesArgs) -> i32 {
    let mut out = std::io::stdout();
    let mut err = std::io::stderr();
    run_with_path(args, default_path().as_deref(), &mut out, &mut err)
}

/// Executes `blyte issues` against an explicit optional log path and output writers.
pub fn run_with_path(
    args: &crate::cli::IssuesArgs,
    log_path: Option<&Path>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let category = match args.category.as_deref() {
        Some(raw) => match validate_category(raw) {
            Ok(valid) => Some(valid),
            Err(msg) => {
                let _ = writeln!(err, "error: {msg}");
                return 2;
            }
        },
        None => None,
    };

    if args.clear {
        let Some(path) = log_path else {
            let _ = writeln!(
                err,
                "blyte issues: cannot determine issues log path (neither XDG_STATE_HOME nor HOME is set)"
            );
            return 1;
        };
        match clear_log(path) {
            Ok(removed) => {
                if args.json {
                    let payload = serde_json::json!({
                        "cleared": removed,
                        "path": path.display().to_string(),
                    });
                    let _ = writeln!(out, "{}", serde_json::to_string_pretty(&payload).unwrap());
                } else if removed {
                    let _ = writeln!(out, "Cleared reported issues ({}).", path.display());
                } else {
                    let _ = writeln!(out, "No reported issues to clear.");
                }
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "blyte issues: failed to clear {}: {e}", path.display());
                return 1;
            }
        }
    }

    let loaded = match log_path {
        Some(path) => match read_log(path) {
            Ok(res) => {
                if res.skipped_lines > 0 {
                    let noun = if res.skipped_lines == 1 {
                        "line"
                    } else {
                        "lines"
                    };
                    let _ = writeln!(
                        err,
                        "warning: skipped {} malformed {noun} in {}",
                        res.skipped_lines,
                        path.display()
                    );
                }
                res
            }
            Err(e) => {
                let _ = writeln!(err, "blyte issues: failed to read {}: {e}", path.display());
                return 1;
            }
        },
        None => LoadResult::default(),
    };

    let report = build_report(
        &loaded.entries,
        args.repo.as_deref(),
        category,
        args.since,
        args.limit,
    );

    if args.json {
        let json_str = serde_json::to_string_pretty(&report).unwrap();
        let _ = writeln!(out, "{json_str}");
    } else {
        let _ = writeln!(out, "{}", format_report(&report));
    }

    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(ts: u64, repo: &str, run_id: &str, category: &str, turn: usize) -> IssueEntry {
        IssueEntry {
            ts,
            repo: repo.to_string(),
            run_id: run_id.to_string(),
            category: category.to_string(),
            summary: format!("issue in {run_id}"),
            turn,
        }
    }

    #[test]
    fn path_from_prefers_xdg_then_home() {
        assert_eq!(
            path_from(Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/xdg/blyte/issues.jsonl"))
        );
        assert_eq!(
            path_from(Some(OsStr::new("")), Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.local/state/blyte/issues.jsonl"))
        );
        assert_eq!(
            path_from(None, Some(OsStr::new("/home/u"))),
            Some(PathBuf::from("/home/u/.local/state/blyte/issues.jsonl"))
        );
        assert_eq!(path_from(None, None), None);
    }

    #[test]
    fn validate_category_accepts_known_and_rejects_unknown() {
        for valid in ["task", "environment", "tool", "gate"] {
            assert_eq!(validate_category(valid), Ok(valid));
        }
        let err = validate_category("network").unwrap_err();
        assert!(err.contains("network"));
        assert!(err.contains("task"));
        assert!(err.contains("gate"));
    }

    #[test]
    fn build_report_orders_most_recent_first_and_caps_displayed() {
        let entries = vec![
            sample_entry(100, "/repos/alpha", "R1", "task", 1),
            sample_entry(300, "/repos/alpha", "R2", "gate", 2),
            sample_entry(200, "/repos/beta", "R3", "tool", 3),
            sample_entry(300, "/repos/beta", "R4", "gate", 4),
        ];
        let report = build_report(&entries, None, None, None, 2);
        assert_eq!(report.total, 4);
        assert_eq!(report.by_category["task"], 1);
        assert_eq!(report.by_category["environment"], 0);
        assert_eq!(report.by_category["tool"], 1);
        assert_eq!(report.by_category["gate"], 2);
        assert_eq!(report.issues.len(), 2);
        assert_eq!(report.issues[0].run_id, "R4");
        assert_eq!(report.issues[1].run_id, "R2");
    }

    #[test]
    fn format_report_renders_empty_and_populated_outputs() {
        let empty = build_report(&[], None, None, None, 50);
        assert_eq!(format_report(&empty), "No reported issues.");

        let entries = vec![
            sample_entry(100, "/repos/alpha", "R1", "task", 1),
            sample_entry(200, "/repos/beta", "R2", "gate", 3),
        ];
        let report = build_report(&entries, None, None, None, 50);
        assert_eq!(
            format_report(&report),
            "task: 1 · environment: 0 · tool: 0 · gate: 1\n\
             [gate] beta R2 (turn 3): issue in R2\n\
             [task] alpha R1 (turn 1): issue in R1"
        );
    }
}
