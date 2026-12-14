//! `blyte dashboard` local HTTP server and job collector (plan 2026-09-30).

use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone)]
pub struct Sources {
    pub roots: Vec<PathBuf>,
    pub runs_dirs: Vec<PathBuf>,
    pub hours: u64,
}

#[derive(serde::Deserialize)]
struct DashboardConfig {
    roots: Option<Vec<String>>,
    runs_dirs: Option<Vec<String>>,
}

fn expand_home(path_str: &str, home: &Path) -> PathBuf {
    if let Some(rest) = path_str.strip_prefix("~/") {
        home.join(rest)
    } else if path_str == "~" {
        home.to_path_buf()
    } else {
        PathBuf::from(path_str)
    }
}

impl Sources {
    pub fn from_args(args: &crate::cli::DashboardArgs) -> Self {
        Self::from_args_with_where(args).0
    }

    pub fn from_args_with_where(args: &crate::cli::DashboardArgs) -> (Self, String) {
        if !args.roots.is_empty() || !args.runs_dirs.is_empty() {
            return (
                Self {
                    roots: args.roots.clone(),
                    runs_dirs: args.runs_dirs.clone(),
                    hours: args.hours,
                },
                "--root/--runs-dir".to_string(),
            );
        }

        let mut roots = Vec::new();
        let mut runs_dirs = Vec::new();
        let mut dashboard_contributed = false;

        if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            let config_path = home.join(".config/blyte/dashboard.toml");
            if let Ok(content) = std::fs::read_to_string(&config_path) {
                if let Ok(cfg) = toml::from_str::<DashboardConfig>(&content) {
                    if let Some(r) = cfg.roots {
                        for p in r {
                            let expanded = expand_home(&p, &home);
                            if !roots.contains(&expanded) {
                                roots.push(expanded);
                                dashboard_contributed = true;
                            }
                        }
                    }
                    if let Some(d) = cfg.runs_dirs {
                        for p in d {
                            let expanded = expand_home(&p, &home);
                            if !runs_dirs.contains(&expanded) {
                                runs_dirs.push(expanded);
                                dashboard_contributed = true;
                            }
                        }
                    }
                }
            }
        }

        let mut dispatch_contributed = false;
        for reg in crate::registry::registered() {
            let already_listed = roots
                .iter()
                .any(|r| r == &reg || std::fs::canonicalize(r).map(|c| c == reg).unwrap_or(false));
            if !already_listed {
                roots.push(reg);
                dispatch_contributed = true;
            }
        }

        let mut parts = Vec::new();
        if dashboard_contributed {
            parts.push("dashboard.toml");
        }
        if dispatch_contributed {
            parts.push("dispatch history");
        }
        let where_from = parts.join(" and ");

        (
            Self {
                roots,
                runs_dirs,
                hours: args.hours,
            },
            where_from,
        )
    }
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct CommitRecord {
    pub sha: String,
    pub subject: String,
}

#[derive(serde::Serialize, Debug, Clone)]
pub struct Job {
    pub key: String,
    pub id: String,
    pub repo: String,
    pub status: String,
    pub gate_running: bool,
    pub title: String,
    pub task: String,
    pub plan: Option<String>,
    pub now: String,
    pub started_at: Option<u64>,
    pub finished_at: Option<u64>,
    pub elapsed_s: Option<u64>,
    pub cost_usd: Option<f64>,
    pub turns: u64,
    pub gate_attempts: u64,
    pub gate_failures: Vec<String>,
    pub model: Option<String>,
    pub last_tool: Option<String>,
    pub worktree: Option<String>,
    pub worktree_exists: Option<bool>,
    pub log: String,
    pub commits: Vec<CommitRecord>,
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    pub tags: Vec<String>,
    pub verdict: Option<String>,
    pub problems: Vec<String>,
    pub root: Option<PathBuf>,
    pub plan_file: Option<String>,
    pub plan_task: Option<String>,
    pub request: Option<String>,
    pub task_file: Option<String>,
    #[serde(skip)]
    pub research: bool,
    #[serde(skip)]
    pub start_plan: Option<String>,
    #[serde(skip)]
    pub file_tags: Vec<String>,
    #[serde(skip)]
    pub verdict_notes: Option<String>,
    #[serde(skip)]
    pub verdict_ts: Option<u64>,
    #[serde(skip)]
    pub log_mtime: Option<u64>,
}

#[derive(serde::Serialize, Debug, Clone)]
pub struct Summary {
    pub running: usize,
    pub last_24h: usize,
    pub repos: usize,
    pub finished_24h: usize,
    pub passed_24h: usize,
    pub cost_24h_usd: f64,
}

#[derive(serde::Serialize, Debug, Clone)]
pub struct DashboardResponse {
    pub generated_at: u64,
    pub summary: Summary,
    pub jobs: Vec<Job>,
}

pub(crate) fn strip_ansi(s: &str) -> std::borrow::Cow<'_, str> {
    let bytes = s.as_bytes();
    let Some(first_esc) = bytes.iter().position(|&b| b == 0x1b) else {
        return std::borrow::Cow::Borrowed(s);
    };

    let mut out = String::with_capacity(s.len());
    let mut seg_start = 0;
    let mut i = first_esc;

    while i < bytes.len() {
        if bytes[i] == 0x1b && i + 1 < bytes.len() && bytes[i + 1] == b'[' {
            out.push_str(&s[seg_start..i]);
            i += 2;
            while i < bytes.len() {
                let b = bytes[i];
                if (0x40..=0x7e).contains(&b) {
                    i += 1;
                    break;
                }
                if b == b'\n' || b == 0x1b {
                    out.push(b as char);
                    i += 1;
                    break;
                }
                i += 1;
            }
            seg_start = i;
        } else {
            i += 1;
        }
        if let Some(rel) = bytes[i..].iter().position(|&b| b == 0x1b) {
            i += rel;
        } else {
            break;
        }
    }

    out.push_str(&s[seg_start..]);
    std::borrow::Cow::Owned(out)
}

const MAX_TITLE_CHARS: usize = 120;

fn truncate_title(s: &str) -> String {
    let normalized = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = normalized.trim();
    if trimmed.chars().count() <= MAX_TITLE_CHARS {
        return trimmed.to_string();
    }
    let prefix: String = trimmed.chars().take(MAX_TITLE_CHARS - 1).collect();
    if let Some(pos) = prefix.rfind(' ') {
        if prefix[..pos].chars().count() >= MAX_TITLE_CHARS / 2 {
            let cut = prefix[..pos].trim_end_matches(|c: char| {
                c.is_whitespace() || matches!(c, ',' | ';' | ':' | '-')
            });
            if !cut.is_empty() {
                return format!("{cut}…");
            }
        }
    }
    format!("{}…", prefix.trim_end())
}

fn strip_prefix_case_insensitive<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    if prefix.is_empty() {
        return None;
    }
    let mut text_chars = text.char_indices();
    for p_ch in prefix.chars() {
        let (_, t_ch) = text_chars.next()?;
        if !t_ch.to_lowercase().eq(p_ch.to_lowercase()) {
            return None;
        }
    }
    let rest_idx = text_chars.next().map(|(i, _)| i).unwrap_or(text.len());
    Some(&text[rest_idx..])
}

fn strip_id_prefixes(text: &str, id: &str) -> String {
    let mut cur = text.trim();
    if id.is_empty() {
        return cur.to_string();
    }
    let prefixes = [
        format!("Task {id}:"),
        format!("Task {id} -"),
        format!("Task {id} —"),
        format!("Task {id} –"),
        format!("Task {id} "),
        format!("{id}:"),
        format!("{id} -"),
        format!("{id} —"),
        format!("{id} –"),
        format!("{id} "),
    ];
    loop {
        let mut stripped = false;
        for prefix in &prefixes {
            if let Some(rest) = strip_prefix_case_insensitive(cur, prefix) {
                cur = rest
                    .trim_start_matches([' ', '\t', ':', '-', '—', '–'])
                    .trim();
                stripped = true;
                break;
            }
        }
        if !stripped {
            break;
        }
    }
    if cur.eq_ignore_ascii_case(id)
        || strip_prefix_case_insensitive(cur, &format!("Task {id}"))
            .is_some_and(|rest| rest.trim_matches([' ', '\t', ':']).is_empty())
    {
        return String::new();
    }
    cur.to_string()
}

fn normalize_heading_key(text: &str) -> String {
    let lower = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    lower
        .trim_matches(|c: char| {
            c.is_whitespace() || matches!(c, ':' | '.' | '-' | '—' | '–' | '*' | '_')
        })
        .to_string()
}

fn strip_trailing_parens(s: &str) -> &str {
    let trimmed = s.trim();
    if let Some(open) = trimmed.rfind('(') {
        if trimmed.ends_with(')') && open > 0 {
            return trimmed[..open].trim();
        }
    }
    trimmed
}

fn is_generic_task_heading(raw_heading: &str, id: &str) -> bool {
    let stripped = strip_id_prefixes(raw_heading, id);
    if stripped.is_empty() {
        return true;
    }
    let norm = normalize_heading_key(&stripped);
    let base = normalize_heading_key(strip_trailing_parens(&norm));
    let matches_generic = |k: &str| {
        matches!(
            k,
            "problem"
                | "the problem"
                | "problem statement"
                | "context"
                | "background"
                | "motivation"
                | "context & background"
                | "background & context"
                | "scope"
                | "scope & sibling runs"
                | "scope and sibling runs"
                | "sibling runs"
                | "scope & constraints"
                | "constraints"
                | "non-goals"
                | "out of scope"
                | "objective"
                | "objectives"
                | "goal"
                | "goals"
                | "purpose"
                | "task"
                | "the task"
                | "task description"
                | "summary"
                | "overview"
                | "tl;dr"
                | "tldr"
                | "description"
                | "requirements"
                | "requirement"
                | "specification"
                | "spec"
                | "details"
                | "acceptance criteria"
                | "deliverables"
                | "behaviour & architecture"
                | "behavior & architecture"
                | "behaviour and architecture"
                | "behavior and architecture"
                | "architecture"
                | "design"
                | "implementation"
                | "implementation plan"
                | "approach"
                | "plan"
                | "changes to make"
                | "changes"
                | "files to change"
                | "files"
                | "edits"
                | "tests required"
                | "tests"
                | "testing"
                | "verification"
                | "test plan"
                | "checks"
                | "commit message"
                | "commit"
                | "rules"
                | "notes"
                | "references"
                | "report"
                | "audit"
                | "findings"
        )
    };
    matches_generic(&norm) || matches_generic(&base)
}

fn is_generic_report_heading(raw_heading: &str, id: &str) -> bool {
    let stripped = strip_id_prefixes(raw_heading, id);
    if stripped.is_empty() {
        return true;
    }
    let norm = normalize_heading_key(&stripped);
    let base = normalize_heading_key(strip_trailing_parens(&norm));
    let matches_generic = |k: &str| {
        matches!(
            k,
            "report"
                | "research report"
                | "summary"
                | "executive summary"
                | "audit"
                | "findings"
                | "key findings"
                | "investigation"
                | "analysis"
                | "overview"
                | "conclusion"
                | "notes"
                | "results"
                | "tl;dr"
                | "tldr"
        )
    };
    matches_generic(&norm) || matches_generic(&base)
}

fn is_preferred_summary_section(raw_heading: &str, id: &str) -> bool {
    let stripped = strip_id_prefixes(raw_heading, id);
    let norm = normalize_heading_key(&stripped);
    let base = normalize_heading_key(strip_trailing_parens(&norm));
    matches!(
        base.as_str(),
        "objective"
            | "objectives"
            | "goal"
            | "goals"
            | "task"
            | "the task"
            | "task description"
            | "problem"
            | "the problem"
            | "problem statement"
    )
}

fn is_scope_section(raw_heading: &str, id: &str) -> bool {
    let stripped = strip_id_prefixes(raw_heading, id);
    let norm = normalize_heading_key(&stripped);
    let base = normalize_heading_key(strip_trailing_parens(&norm));
    matches!(
        base.as_str(),
        "scope"
            | "scope & sibling runs"
            | "scope and sibling runs"
            | "sibling runs"
            | "scope & constraints"
            | "constraints"
            | "commit message"
            | "rules"
    )
}

fn is_trivial_commit_subject(subject: &str) -> bool {
    let norm = subject.trim().to_lowercase();
    if norm.is_empty() {
        return true;
    }
    if norm.starts_with("fixup!")
        || norm.starts_with("squash!")
        || norm.starts_with("amend!")
        || norm.starts_with("merge branch ")
        || norm.starts_with("merge pull request ")
        || norm.starts_with("merge remote-tracking branch ")
    {
        return true;
    }
    matches!(
        norm.as_str(),
        "wip"
            | "tmp"
            | "temp"
            | "fmt"
            | "format"
            | "cargo fmt"
            | "lint"
            | "clippy"
            | "fix"
            | "cleanup"
            | "clean up"
            | "save"
            | "checkpoint"
            | "update"
            | "address review"
            | "apply review suggestions"
    )
}

fn primary_commit_title(commits: &[CommitRecord]) -> Option<String> {
    let chosen = commits
        .iter()
        .map(|c| c.subject.trim())
        .find(|s| !s.is_empty() && !is_trivial_commit_subject(s))
        .or_else(|| {
            commits
                .iter()
                .map(|c| c.subject.trim())
                .find(|s| !s.is_empty())
        })?;
    Some(truncate_title(chosen))
}

fn extract_report_h1_title(report_md: &str, id: &str) -> Option<String> {
    let mut in_fence = false;
    for line in report_md.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() || trimmed.starts_with('>') {
            continue;
        }
        if let Some((1, heading)) = parse_heading(trimmed) {
            if !is_generic_report_heading(heading, id) {
                let cleaned = strip_id_prefixes(heading, id);
                if !cleaned.is_empty() {
                    return Some(truncate_title(&cleaned));
                }
            }
        }
    }
    None
}

fn is_bare_task_id(text: &str, id: &str) -> bool {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return true;
    }
    if !id.is_empty() && trimmed.eq_ignore_ascii_case(id) {
        return true;
    }
    let after_task = strip_prefix_case_insensitive(trimmed, "Task ")
        .map(str::trim)
        .unwrap_or(trimmed);
    if after_task.is_empty() {
        return true;
    }
    let single_token = !after_task.chars().any(char::is_whitespace);
    if single_token {
        let is_id_token = after_task
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'));
        if is_id_token {
            return true;
        }
    }
    false
}

fn plan_task_summary(plan_task: &str, id: &str) -> Option<String> {
    let trimmed = plan_task.trim();
    if is_bare_task_id(trimmed, id) {
        return None;
    }
    let cleaned = strip_id_prefixes(trimmed, id);
    if cleaned.is_empty() || is_generic_task_heading(&cleaned, id) {
        return None;
    }
    Some(truncate_title(&cleaned))
}

fn clean_body_line(line: &str, id: &str) -> Option<String> {
    let mut s = line.trim();
    if s.is_empty()
        || s.starts_with('>')
        || s.starts_with("<!--")
        || s.starts_with("```")
        || s.starts_with("~~~")
        || s.starts_with("Plan:")
        || s.starts_with("From the plan ")
        || s.starts_with("Begin. You are implementing")
        || s.starts_with("You are implementing ")
    {
        return None;
    }
    if s.chars()
        .all(|c| matches!(c, '-' | '*' | '_' | '=' | '|' | '+' | ' ' | '\t'))
    {
        return None;
    }
    if let Some(rest) = s
        .strip_prefix("- ")
        .or_else(|| s.strip_prefix("* "))
        .or_else(|| s.strip_prefix("+ "))
    {
        s = rest.trim();
    } else {
        let digits = s.chars().take_while(|c| c.is_ascii_digit()).count();
        if digits > 0 {
            let after_digits = &s[digits..];
            if let Some(rest) = after_digits
                .strip_prefix(". ")
                .or_else(|| after_digits.strip_prefix(") "))
            {
                s = rest.trim();
            }
        }
    }
    if s.is_empty() {
        return None;
    }
    let plain = s.replace("**", "").replace("__", "").replace('`', "");
    let cleaned = strip_id_prefixes(plain.trim(), id);
    if cleaned.is_empty() {
        return None;
    }
    Some(truncate_title(&cleaned))
}

fn extract_task_title(task: &str, id: &str) -> String {
    for line in task.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("Task: \"") {
            let rest = &trimmed[pos + "Task: \"".len()..];
            if let Some(end) = rest.find('"') {
                let raw = rest[..end].trim();
                let cleaned = strip_id_prefixes(raw, id);
                if !cleaned.is_empty() {
                    return truncate_title(&cleaned);
                }
                if !raw.is_empty() {
                    return truncate_title(raw);
                }
            }
        }
    }

    let mut in_fence = false;
    let mut saw_any_content = false;
    let mut saw_any_heading = false;
    let mut first_non_generic_h1: Option<String> = None;
    let mut leading_non_generic_heading: Option<String> = None;
    let mut opening_line: Option<String> = None;
    let mut preferred_section_line: Option<String> = None;
    let mut any_non_scope_line: Option<String> = None;
    let mut any_body_line: Option<String> = None;
    let mut in_preferred_section = false;
    let mut in_scope_section = false;

    for line in task.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence || trimmed.is_empty() {
            continue;
        }

        if let Some((level, heading)) = parse_heading(trimmed) {
            let is_first = !saw_any_content;
            saw_any_content = true;
            saw_any_heading = true;
            if !is_generic_task_heading(heading, id) {
                let cleaned = strip_id_prefixes(heading, id);
                if !cleaned.is_empty() {
                    let candidate = truncate_title(&cleaned);
                    if is_first && leading_non_generic_heading.is_none() {
                        leading_non_generic_heading = Some(candidate.clone());
                    }
                    if level == 1 && first_non_generic_h1.is_none() {
                        first_non_generic_h1 = Some(candidate);
                    }
                }
            }
            in_preferred_section = is_preferred_summary_section(heading, id);
            in_scope_section = is_scope_section(heading, id);
            continue;
        }

        if let Some(candidate) = clean_body_line(trimmed, id) {
            saw_any_content = true;
            if !saw_any_heading && opening_line.is_none() {
                opening_line = Some(candidate.clone());
            }
            if in_preferred_section && preferred_section_line.is_none() {
                preferred_section_line = Some(candidate.clone());
            }
            if !in_scope_section && any_non_scope_line.is_none() {
                any_non_scope_line = Some(candidate.clone());
            }
            if any_body_line.is_none() {
                any_body_line = Some(candidate);
            }
        }
    }

    if let Some(t) = leading_non_generic_heading
        .or(first_non_generic_h1)
        .or(opening_line)
        .or(preferred_section_line)
        .or(any_non_scope_line)
        .or(any_body_line)
    {
        return t;
    }

    for line in task.lines() {
        let trimmed = line.trim_start_matches(['#', ' ']).trim();
        if !trimmed.is_empty() {
            let cleaned = strip_id_prefixes(trimmed, id);
            return truncate_title(if cleaned.is_empty() {
                trimmed
            } else {
                &cleaned
            });
        }
    }
    String::new()
}

#[cfg(test)]
fn extract_title(text: &str) -> String {
    extract_task_title(text, "")
}

#[cfg(test)]
fn job_title(text: &str, job_id: &str) -> String {
    extract_task_title(text, job_id)
}

/// Resolve a deterministic, human-readable title for a run or job using:
/// 1. Primary commit subject for code runs with commits;
/// 2. First non-generic H1 heading from `.wt/<id>.report.md` for research runs;
/// 3. Substantive `plan_task` summary if present, else cleaned task text skipping generic headings.
pub fn resolve_run_title(
    id: &str,
    research: bool,
    commits: &[CommitRecord],
    report_md: Option<&str>,
    plan_task: Option<&str>,
    task: &str,
) -> String {
    if !research && !commits.is_empty() {
        if let Some(subject) = primary_commit_title(commits) {
            return subject;
        }
    }

    if research {
        if let Some(md) = report_md {
            if let Some(h1) = extract_report_h1_title(md, id) {
                return h1;
            }
        }
    }

    if let Some(pt) = plan_task {
        if let Some(summary) = plan_task_summary(pt, id) {
            return summary;
        }
    }

    extract_task_title(task, id)
}

type DiffstatCacheKey = (PathBuf, String);
type DiffstatValue = Option<(u64, u64)>;

static DIFFSTAT_CACHE: OnceLock<Mutex<HashMap<DiffstatCacheKey, DiffstatValue>>> = OnceLock::new();
static GIT_DIFFSTAT_SUBPROCESS_COUNT: AtomicU64 = AtomicU64::new(0);

#[doc(hidden)]
pub fn diffstat_subprocess_count() -> u64 {
    GIT_DIFFSTAT_SUBPROCESS_COUNT.load(Ordering::Relaxed)
}

fn parse_numstat(output: &str) -> (u64, u64) {
    let mut insertions: u64 = 0;
    let mut deletions: u64 = 0;
    for line in output.lines() {
        let mut parts = line.split('\t');
        let (Some(ins_s), Some(del_s), Some(_)) = (parts.next(), parts.next(), parts.next()) else {
            continue;
        };
        if let Ok(n) = ins_s.trim().parse::<u64>() {
            insertions = insertions.saturating_add(n);
        }
        if let Ok(n) = del_s.trim().parse::<u64>() {
            deletions = deletions.saturating_add(n);
        }
    }
    (insertions, deletions)
}

fn run_git_numstat(repo_root: &Path, args: &[&str]) -> Option<(u64, u64)> {
    GIT_DIFFSTAT_SUBPROCESS_COUNT.fetch_add(1, Ordering::Relaxed);
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo_root)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    Some(parse_numstat(&text))
}

fn is_hex_commit_sha(s: &str) -> bool {
    let len = s.len();
    (7..=40).contains(&len) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn compute_git_diffstat_uncached(
    repo_root: &Path,
    base_sha: Option<&str>,
    commits: &[CommitRecord],
) -> Option<(u64, u64)> {
    if commits.is_empty() || git_common_dir(repo_root).is_none() {
        return None;
    }
    let tip = commits.last()?.sha.trim();
    let first = commits.first()?.sha.trim();
    if tip.is_empty() || first.is_empty() {
        return None;
    }
    if let Some(base) = base_sha.map(str::trim).filter(|s| is_hex_commit_sha(s)) {
        let range = format!("{base}..{tip}");
        if let Some(stat) = run_git_numstat(repo_root, &["diff", "--numstat", &range]) {
            return Some(stat);
        }
    }
    if commits.len() == 1 {
        return run_git_numstat(repo_root, &["show", "--numstat", "--format=", tip]);
    }
    let range = format!("{first}^..{tip}");
    run_git_numstat(repo_root, &["diff", "--numstat", &range]).or_else(|| {
        run_git_numstat(
            repo_root,
            &[
                "diff",
                "--numstat",
                &format!("4b825dc642cb6eb9a060e54bf8d69288fbee4904..{tip}"),
            ],
        )
    })
}

pub(crate) fn cached_git_diffstat(
    repo_root: &Path,
    base_sha: Option<&str>,
    commits: &[CommitRecord],
) -> Option<(u64, u64)> {
    let tip = commits.last()?.sha.trim();
    if tip.is_empty() {
        return None;
    }
    let valid_base = base_sha.map(str::trim).filter(|s| is_hex_commit_sha(s));
    let cache_tag = match valid_base {
        Some(base) => format!("base:{base}..{tip}"),
        None => {
            let first = commits.first().map(|c| c.sha.trim()).unwrap_or("");
            format!("commits:{first}..{tip}")
        }
    };
    let cache = DIFFSTAT_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let key = (repo_root.to_path_buf(), cache_tag);
    if let Ok(guard) = cache.lock() {
        if let Some(&cached) = guard.get(&key) {
            return cached;
        }
    }
    let computed = compute_git_diffstat_uncached(repo_root, valid_base, commits);
    if let Ok(mut guard) = cache.lock() {
        guard.insert(key, computed);
    }
    computed
}

fn extract_plan(task: &str) -> Option<String> {
    for line in task.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Plan: ") {
            let plan = rest.trim();
            if !plan.is_empty() {
                return Some(plan.to_string());
            }
        }
    }
    None
}

fn extract_prompt_task_title(prompt: &str) -> Option<String> {
    for line in prompt.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("Task: \"") {
            let rest = &trimmed[pos + "Task: \"".len()..];
            if let Some(end) = rest.find('"') {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

fn extract_first_task_id(text: &str) -> Option<String> {
    for line in text.lines() {
        let plain = plain_line(line);
        let mut idx = 0;
        while let Some(pos) = plain[idx..].find("Task") {
            let start = idx + pos;
            let after = &plain[start + 4..];
            if after.starts_with(' ') || after.starts_with('\t') {
                let trimmed = after.trim_start();
                let id: String = trimmed
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_' || *c == '-')
                    .collect();
                if !id.is_empty() {
                    return Some(format!("Task {id}"));
                }
            }
            idx = start + 4;
        }
    }
    None
}

fn parse_heading(line: &str) -> Option<(usize, &str)> {
    let trimmed = line.trim_start();
    let hashes = trimmed.chars().take_while(|&c| c == '#').count();
    if hashes > 0 {
        let after = &trimmed[hashes..];
        if after.is_empty() || after.starts_with(' ') || after.starts_with('\t') {
            return Some((hashes, after.trim()));
        }
    }
    None
}

fn extract_task_from_plan(plan_content: &str, title: &str) -> Option<String> {
    let mut target_heading = None;
    let mut offset = 0;

    for line in plan_content.split_inclusive('\n') {
        let line_len = line.len();
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if let Some((level, text)) = parse_heading(trimmed) {
            if text == title {
                target_heading = Some((offset, level));
                break;
            }
        }
        offset += line_len;
    }

    let (start_offset, target_level) = target_heading?;

    // A `#` line inside a fenced code block (a shell comment, say) is not a heading.
    let mut end_offset = plan_content.len();
    let mut curr_offset = 0;
    let mut in_fence = false;
    for line in plan_content.split_inclusive('\n') {
        let line_len = line.len();
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if curr_offset > start_offset && !in_fence {
            let trimmed = line.trim_end_matches(['\r', '\n']);
            if let Some((level, _)) = parse_heading(trimmed) {
                if level <= target_level {
                    end_offset = curr_offset;
                    break;
                }
            }
        }
        curr_offset += line_len;
    }

    Some(plan_content[start_offset..end_offset].to_string())
}

fn extract_now_from_final_message(msg: &str) -> String {
    let pick = msg
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .or_else(|| msg.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("");
    plain_line(pick.trim_start_matches(['#', ' ']))
        .chars()
        .take(200)
        .collect()
}

/// One line of markdown as plain text: no list marker, no `**`, `__` or backticks.
fn plain_line(line: &str) -> String {
    let mut l = line.trim();
    if let Some(rest) = l.strip_prefix("- ").or_else(|| l.strip_prefix("* ")) {
        l = rest;
    } else if let Some((n, rest)) = l.split_once(". ") {
        if !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()) {
            l = rest;
        }
    }
    l.replace("**", "")
        .replace("__", "")
        .replace('`', "")
        .trim()
        .to_string()
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LogInfo {
    turns: u64,
    last_tool: Option<String>,
    gate_attempts: u64,
    gate_running: bool,
    mtime: Option<u64>,
}

const LOG_INFO_CACHE_MAX_ENTRIES: usize = 2048;

#[derive(Clone)]
struct CachedLogInfo {
    mtime: SystemTime,
    len: u64,
    info: LogInfo,
}

static LOG_INFO_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedLogInfo>>> = OnceLock::new();

fn log_info_cache() -> &'static Mutex<HashMap<PathBuf, CachedLogInfo>> {
    LOG_INFO_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

enum OptionalFile<T> {
    Missing,
    Ok(T),
    Err,
}

fn read_optional_string(path: &Path, problems: &mut Vec<String>) -> OptionalFile<String> {
    match std::fs::read_to_string(path) {
        Ok(s) => OptionalFile::Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => OptionalFile::Missing,
        Err(e) => {
            problems.push(format!("{}: {e}", path.display()));
            OptionalFile::Err
        }
    }
}

fn read_optional_json<T: serde::de::DeserializeOwned>(
    path: &Path,
    problems: &mut Vec<String>,
) -> OptionalFile<T> {
    let raw = match read_optional_string(path, problems) {
        OptionalFile::Missing => return OptionalFile::Missing,
        OptionalFile::Err => return OptionalFile::Err,
        OptionalFile::Ok(s) => s,
    };
    match serde_json::from_str(&raw) {
        Ok(v) => OptionalFile::Ok(v),
        Err(e) => {
            problems.push(format!("{}: {e}", path.display()));
            OptionalFile::Err
        }
    }
}

fn read_required_u64_opt(
    report: &serde_json::Value,
    field: &str,
    path: &Path,
    problems: &mut Vec<String>,
) -> Option<u64> {
    match report.get(field) {
        Some(v) => match v.as_u64() {
            Some(n) => Some(n),
            None => {
                problems.push(format!(
                    "{}: invalid '{field}' field (expected non-negative integer)",
                    path.display()
                ));
                None
            }
        },
        None => {
            problems.push(format!(
                "{}: missing required field '{field}'",
                path.display()
            ));
            None
        }
    }
}

fn read_required_u64(
    report: &serde_json::Value,
    field: &str,
    path: &Path,
    problems: &mut Vec<String>,
) -> u64 {
    read_required_u64_opt(report, field, path, problems).unwrap_or_default()
}

fn parse_log_content(raw: &str, mtime: Option<u64>) -> LogInfo {
    let text = strip_ansi(raw);

    let mut max_turn = 0u64;
    let mut last_tool = None;
    let mut gate_attempts = 0u64;
    let mut last_event_line: Option<String> = None;

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(pos) = trimmed.find("[Turn ") {
            let rest = &trimmed[pos + "[Turn ".len()..];
            if let Some(end) = rest.find(']') {
                if let Ok(n) = rest[..end].trim().parse::<u64>() {
                    if n > max_turn {
                        max_turn = n;
                    }
                }
            }
        }

        if let Some(pos) = trimmed.find("● ") {
            let tool = trimmed[pos + "● ".len()..].trim();
            last_tool = Some(tool.chars().take(200).collect());
        }

        if trimmed.starts_with("✓ Gate passed") || trimmed.starts_with("✗ Gate failed") {
            gate_attempts += 1;
        }

        if trimmed.contains("[Turn ")
            || trimmed.contains("● ")
            || trimmed.starts_with("⏳ Gate running")
            || trimmed.starts_with("✓ Gate passed")
            || trimmed.starts_with("✗ Gate failed")
        {
            last_event_line = Some(trimmed.to_string());
        }
    }

    let gate_running = last_event_line
        .map(|l| l.starts_with("⏳ Gate running"))
        .unwrap_or(false);

    LogInfo {
        turns: max_turn,
        last_tool,
        gate_attempts,
        gate_running,
        mtime,
    }
}

fn parse_log_with_cache(
    cache: &Mutex<HashMap<PathBuf, CachedLogInfo>>,
    path: &Path,
    problems: &mut Vec<String>,
    mut on_parse: impl FnMut(),
) -> LogInfo {
    let stamp = std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok().map(|mtime| (mtime, m.len())));
    if let Some((mtime, len)) = stamp {
        if let Ok(guard) = cache.lock() {
            if let Some(entry) = guard.get(path) {
                if entry.mtime == mtime && entry.len == len {
                    return entry.info.clone();
                }
            }
        }
    }

    let mtime_secs = stamp
        .and_then(|(t, _)| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs());

    let raw = match read_optional_string(path, problems) {
        OptionalFile::Ok(s) => s,
        OptionalFile::Missing | OptionalFile::Err => {
            return LogInfo {
                turns: 0,
                last_tool: None,
                gate_attempts: 0,
                gate_running: false,
                mtime: mtime_secs,
            };
        }
    };

    on_parse();
    let info = parse_log_content(&raw, mtime_secs);

    if let Some((mtime, len)) = stamp {
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= LOG_INFO_CACHE_MAX_ENTRIES && !guard.contains_key(path) {
                guard.clear();
            }
            guard.insert(
                path.to_path_buf(),
                CachedLogInfo {
                    mtime,
                    len,
                    info: info.clone(),
                },
            );
        }
    }

    info
}

fn parse_log(path: &Path, problems: &mut Vec<String>) -> LogInfo {
    parse_log_with_cache(log_info_cache(), path, problems, || {})
}

fn file_mtime(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
}

fn started_with_job(pid: i64, started_at: Option<u64>, now: u64) -> bool {
    match (get_process_etime(pid), started_at) {
        (Some(elapsed), Some(started_at)) => now.saturating_sub(elapsed) <= started_at + 60,
        _ => true,
    }
}

fn normalize_path(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => match out.components().next_back() {
                Some(std::path::Component::Normal(_)) => {
                    out.pop();
                }
                Some(std::path::Component::RootDir | std::path::Component::Prefix(_)) => {}
                _ => out.push(comp.as_os_str()),
            },
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn git_common_dir(start: &Path) -> Option<PathBuf> {
    if !start.exists() {
        return None;
    }
    let resolved_start = if start.is_absolute() {
        start.to_path_buf()
    } else {
        std::fs::canonicalize(start).ok()?
    };
    for dir in resolved_start.ancestors() {
        let dot_git = dir.join(".git");
        let Ok(meta) = std::fs::metadata(&dot_git) else {
            continue;
        };
        if meta.is_dir() {
            return Some(
                std::fs::canonicalize(&dot_git).unwrap_or_else(|_| normalize_path(&dot_git)),
            );
        }
        if meta.is_file() {
            let content = std::fs::read_to_string(&dot_git).ok()?;
            let first_line = content.lines().next()?.trim();
            let raw_gitdir = first_line.strip_prefix("gitdir:")?.trim();
            if raw_gitdir.is_empty() {
                return None;
            }
            let gitdir_path = Path::new(raw_gitdir);
            let gitdir = if gitdir_path.is_absolute() {
                gitdir_path.to_path_buf()
            } else {
                dir.join(gitdir_path)
            };
            let commondir_file = gitdir.join("commondir");
            let common = if commondir_file.is_file() {
                let raw_common = std::fs::read_to_string(&commondir_file).ok()?;
                let trimmed = raw_common.trim();
                if trimmed.is_empty() {
                    gitdir
                } else {
                    let common_path = Path::new(trimmed);
                    if common_path.is_absolute() {
                        common_path.to_path_buf()
                    } else {
                        gitdir.join(common_path)
                    }
                }
            } else {
                gitdir
            };
            return Some(
                std::fs::canonicalize(&common).unwrap_or_else(|_| normalize_path(&common)),
            );
        }
    }
    None
}

pub fn parse_etime(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }

    let (days, time_str) = match s.split_once('-') {
        Some((d, rest)) => {
            let days = d.parse::<u64>().ok()?;
            (days, rest)
        }
        None => (0, s),
    };

    let parts: Vec<&str> = time_str.split(':').collect();
    match parts.len() {
        2 => {
            let m = parts[0].parse::<u64>().ok()?;
            let sec = parts[1].parse::<u64>().ok()?;
            Some(days * 86400 + m * 60 + sec)
        }
        3 => {
            let h = parts[0].parse::<u64>().ok()?;
            let m = parts[1].parse::<u64>().ok()?;
            let sec = parts[2].parse::<u64>().ok()?;
            Some(days * 86400 + h * 3600 + m * 60 + sec)
        }
        _ => None,
    }
}

fn get_process_etime(pid: i64) -> Option<u64> {
    // macOS: ask the kernel for the start time. `ps` is setuid there, so blyte's own sandbox
    // cannot run it, and this also saves a process per PID.
    #[cfg(target_os = "macos")]
    {
        let mut info: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
        let size = std::mem::size_of::<libc::proc_bsdinfo>() as libc::c_int;
        let ret = unsafe {
            libc::proc_pidinfo(
                pid as libc::c_int,
                libc::PROC_PIDTBSDINFO,
                0,
                &mut info as *mut _ as *mut libc::c_void,
                size,
            )
        };
        if ret == size && info.pbi_start_tvsec > 0 {
            let now = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            return Some(now.saturating_sub(info.pbi_start_tvsec));
        }
    }

    if let Ok(output) = std::process::Command::new("ps")
        .args(["-o", "etime=", "-p", &pid.to_string()])
        .output()
    {
        if output.status.success() {
            let s = String::from_utf8_lossy(&output.stdout);
            if let Some(sec) = parse_etime(&s) {
                return Some(sec);
            }
        }
    }

    None
}

struct RawJob {
    id: String,
    repo: String,
    root: Option<PathBuf>,
    task: String,
    task_file: Option<String>,
    pid: Option<i64>,
    dispatch_pid: Option<i64>,
    started_at: Option<u64>,
    research: bool,
    start_plan: Option<String>,
    start_plan_task: Option<String>,
    request: Option<String>,
    base_sha: Option<String>,
    file_tags: Vec<String>,
    log_path: PathBuf,
    report_path: PathBuf,
    tags_path: PathBuf,
    verdict_path: PathBuf,
    worktree: Option<String>,
    commits: Vec<CommitRecord>,
    changed_files: Vec<String>,
    summary_final_msg: Option<String>,
    summary_model: Option<String>,
    summary_gate_attempts: Option<u64>,
    summary_insertions: Option<u64>,
    summary_deletions: Option<u64>,
    research_report: Option<String>,
    has_summary: bool,
    fix_round_active: bool,
    is_runs_dir: bool,
    problems: Vec<String>,
    problem_mtime: Option<u64>,
}

pub fn repo_name(checkout: &Path) -> String {
    let from_git = git_common_dir(checkout).and_then(|common| {
        if common.file_name().and_then(|n| n.to_str()) == Some(".git") {
            common
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str())
                .map(|n| n.to_string())
        } else {
            None
        }
    });

    let raw = from_git.unwrap_or_else(|| {
        checkout
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| n.to_string())
            .or_else(|| {
                checkout
                    .canonicalize()
                    .ok()
                    .as_deref()
                    .and_then(Path::file_name)
                    .and_then(|n| n.to_str())
                    .map(|n| n.to_string())
            })
            .unwrap_or_else(|| "unknown".to_string())
    });

    if let Some((prefix, _)) = raw.split_once("--") {
        if !prefix.is_empty() {
            return prefix.to_string();
        }
    }
    raw
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    mtime: SystemTime,
    len: u64,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta.modified().ok()?;
    Some(FileStamp {
        mtime,
        len: meta.len(),
    })
}

fn stamp_unix_secs(t: SystemTime) -> Option<u64> {
    t.duration_since(UNIX_EPOCH).ok().map(|d| d.as_secs())
}

#[derive(Clone, Copy, Default)]
struct RunFilePresence {
    has_start: bool,
    has_summary: bool,
    has_report_json: bool,
    has_fixround: bool,
    has_fix_report_json: bool,
    has_report_md: bool,
    has_verdict: bool,
    has_tags: bool,
    has_log: bool,
}

#[derive(Clone)]
struct WtRunEntry {
    id: String,
    files: RunFilePresence,
}

#[derive(Clone)]
struct CachedWtListing {
    dir_mtime: SystemTime,
    entries: Arc<Vec<WtRunEntry>>,
}

type PathStamp = (PathBuf, Option<FileStamp>);

#[derive(Clone, Debug, PartialEq, Eq)]
struct FinishedJobStamps {
    start: Option<FileStamp>,
    summary: Option<FileStamp>,
    report: Option<FileStamp>,
    verdict: Option<FileStamp>,
    tags: Option<FileStamp>,
    log: Option<FileStamp>,
    report_md: Option<FileStamp>,
    task_file: Option<PathStamp>,
    plan_file: Option<PathStamp>,
}

#[derive(Clone)]
struct CachedFinishedJob {
    stamps: FinishedJobStamps,
    job: Arc<Job>,
}

type WtListingCacheMap = HashMap<PathBuf, CachedWtListing>;
type FinishedJobCacheMap = HashMap<(PathBuf, String), CachedFinishedJob>;
type PlanFileCache = HashMap<PathBuf, (Option<FileStamp>, Option<String>)>;

const WT_LISTING_MTIME_SAFETY_WINDOW: Duration = Duration::from_secs(2);
const WT_LISTING_CACHE_MAX_ENTRIES: usize = 256;
const FINISHED_JOB_CACHE_MAX_ENTRIES: usize = 4096;

static WT_LISTING_CACHE: OnceLock<Mutex<WtListingCacheMap>> = OnceLock::new();
static FINISHED_JOB_CACHE: OnceLock<Mutex<FinishedJobCacheMap>> = OnceLock::new();

fn wt_listing_cache() -> &'static Mutex<WtListingCacheMap> {
    WT_LISTING_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn finished_job_cache() -> &'static Mutex<FinishedJobCacheMap> {
    FINISHED_JOB_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn is_wt_dir_mtime_stable(dir_mtime: SystemTime, now: SystemTime) -> bool {
    now.duration_since(dir_mtime)
        .is_ok_and(|age| age >= WT_LISTING_MTIME_SAFETY_WINDOW)
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct WtCollectMetrics {
    dir_scans: usize,
    finished_job_cache_hits: usize,
    finished_job_parses: usize,
}

fn load_wt_listing_with_cache(
    listing_cache: &Mutex<WtListingCacheMap>,
    wt_dir: &Path,
    now_sys: SystemTime,
    metrics: &mut WtCollectMetrics,
) -> Arc<Vec<WtRunEntry>> {
    let dir_mtime = std::fs::metadata(wt_dir)
        .ok()
        .and_then(|meta| meta.modified().ok());
    let stable_mtime = dir_mtime.filter(|&mtime| is_wt_dir_mtime_stable(mtime, now_sys));

    if let Some(mtime) = stable_mtime {
        if let Ok(guard) = listing_cache.lock() {
            if let Some(cached) = guard.get(wt_dir) {
                if cached.dir_mtime == mtime {
                    return Arc::clone(&cached.entries);
                }
            }
        }
    }

    metrics.dir_scans += 1;
    let mut by_id: HashMap<String, RunFilePresence> = HashMap::new();
    if let Ok(entries) = std::fs::read_dir(wt_dir) {
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if let Some(id) = fname.strip_suffix(".start.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_start = true;
                }
            } else if let Some(id) = fname.strip_suffix(".fix.report.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_fix_report_json = true;
                }
            } else if let Some(id) = fname.strip_suffix(".report.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_report_json = true;
                }
            } else if let Some(id) = fname.strip_suffix(".fixround.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_fixround = true;
                }
            } else if let Some(id) = fname.strip_suffix(".report.md") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_report_md = true;
                }
            } else if let Some(id) = fname.strip_suffix(".verdict.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_verdict = true;
                }
            } else if let Some(id) = fname.strip_suffix(".tags.json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_tags = true;
                }
            } else if let Some(id) = fname.strip_suffix(".log") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_log = true;
                }
            } else if let Some(id) = fname.strip_suffix(".json") {
                if !id.is_empty() {
                    by_id.entry(id.to_string()).or_default().has_summary = true;
                }
            }
        }
    }

    let mut run_entries: Vec<WtRunEntry> = by_id
        .into_iter()
        .filter(|(_, files)| files.has_start || files.has_report_json)
        .map(|(id, files)| WtRunEntry { id, files })
        .collect();
    run_entries.sort_by(|a, b| a.id.cmp(&b.id));
    let entries = Arc::new(run_entries);

    if let Some(mtime) = stable_mtime {
        if let Ok(mut guard) = listing_cache.lock() {
            if guard.len() >= WT_LISTING_CACHE_MAX_ENTRIES && !guard.contains_key(wt_dir) {
                guard.clear();
            }
            guard.insert(
                wt_dir.to_path_buf(),
                CachedWtListing {
                    dir_mtime: mtime,
                    entries: Arc::clone(&entries),
                },
            );
        }
    }

    entries
}

fn finished_stamps_match(
    wt_dir: &Path,
    repo: &str,
    id: &str,
    files: RunFilePresence,
    report_stamp: Option<FileStamp>,
    log_stamp: Option<FileStamp>,
    cached: &CachedFinishedJob,
) -> bool {
    if cached.job.repo != repo {
        return false;
    }
    let s = &cached.stamps;
    if s.report != report_stamp || s.log != log_stamp {
        return false;
    }
    let start_stamp = files
        .has_start
        .then(|| file_stamp(&wt_dir.join(format!("{id}.start.json"))))
        .flatten();
    if s.start != start_stamp {
        return false;
    }
    let summary_stamp = files
        .has_summary
        .then(|| file_stamp(&wt_dir.join(format!("{id}.json"))))
        .flatten();
    if s.summary != summary_stamp {
        return false;
    }
    let verdict_stamp = files
        .has_verdict
        .then(|| file_stamp(&wt_dir.join(format!("{id}.verdict.json"))))
        .flatten();
    if s.verdict != verdict_stamp {
        return false;
    }
    let tags_stamp = files
        .has_tags
        .then(|| file_stamp(&wt_dir.join(format!("{id}.tags.json"))))
        .flatten();
    if s.tags != tags_stamp {
        return false;
    }
    if cached.job.research {
        let report_md_stamp = files
            .has_report_md
            .then(|| file_stamp(&wt_dir.join(format!("{id}.report.md"))))
            .flatten();
        if s.report_md != report_md_stamp {
            return false;
        }
    }
    if let Some((ref path, expected)) = s.task_file {
        if file_stamp(path) != expected {
            return false;
        }
    }
    if let Some((ref path, expected)) = s.plan_file {
        if file_stamp(path) != expected {
            return false;
        }
    }
    true
}

fn finalize_raw_job(
    raw: RawJob,
    now: u64,
    cutoff: u64,
    check_worktree_exists: bool,
    plan_cache: &mut PlanFileCache,
) -> Option<(Job, Option<PathStamp>)> {
    let plan = extract_plan(&raw.task);
    let prompt_task_title = extract_prompt_task_title(&raw.task);
    let plan_file = raw.start_plan.clone().or_else(|| plan.clone());
    let plan_task = raw.start_plan_task.clone().or_else(|| {
        prompt_task_title
            .clone()
            .or_else(|| extract_first_task_id(&raw.task))
    });
    let title = resolve_run_title(
        &raw.id,
        raw.research,
        &raw.commits,
        raw.research_report.as_deref(),
        plan_task.as_deref(),
        &raw.task,
    );

    let mut problems = raw.problems;

    let mut plan_file_stamp = None;
    let task_content = if let (Some(ref p_str), Some(ref t_title)) = (&plan, &prompt_task_title) {
        let p_path = if let Some(home) = std::env::var_os("HOME").map(PathBuf::from) {
            expand_home(p_str, &home)
        } else {
            PathBuf::from(p_str)
        };
        let (cached_stamp, cached_plan) = plan_cache
            .entry(p_path.clone())
            .or_insert_with(|| (file_stamp(&p_path), std::fs::read_to_string(&p_path).ok()));
        plan_file_stamp = Some((p_path.clone(), *cached_stamp));
        if let Some(plan_text) = cached_plan {
            match extract_task_from_plan(plan_text, t_title) {
                Some(section) => section,
                None => {
                    problems.push(format!(
                        "{}: missing task '{}' in plan",
                        p_path.display(),
                        t_title
                    ));
                    String::new()
                }
            }
        } else {
            raw.task.clone()
        }
    } else {
        raw.task.clone()
    };

    let mut file_tags = raw.file_tags.clone();
    if let OptionalFile::Ok(arr) = read_optional_json::<Vec<String>>(&raw.tags_path, &mut problems)
    {
        for t in arr {
            if !file_tags.contains(&t) {
                file_tags.push(t);
            }
        }
    }

    let mut tags = Vec::new();
    tags.push(format!("repo: {}", raw.repo));
    if let Some(ref p) = plan {
        if let Some(stem) = Path::new(p).file_stem().and_then(|s| s.to_str()) {
            tags.push(format!("plan: {stem}"));
        }
    }
    for t in &file_tags {
        if !tags.contains(t) {
            tags.push(t.clone());
        }
    }

    let (verdict, verdict_notes, verdict_ts) =
        match read_optional_json::<serde_json::Value>(&raw.verdict_path, &mut problems) {
            OptionalFile::Ok(val) => {
                let v = val["verdict"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                if v.is_none() {
                    problems.push(format!(
                        "{}: missing required field 'verdict'",
                        raw.verdict_path.display()
                    ));
                }
                let notes = val["notes"].as_str().map(|s| s.to_string());
                let ts = val["ts"].as_u64().or_else(|| file_mtime(&raw.verdict_path));
                (v, notes, ts)
            }
            OptionalFile::Missing | OptionalFile::Err => (None, None, None),
        };

    let log_info = parse_log(&raw.log_path, &mut problems);

    let report_state = read_optional_json::<serde_json::Value>(&raw.report_path, &mut problems);
    let report_mtime = file_mtime(&raw.report_path);

    let pid_alive = |p: i64| {
        p > 0
            && unsafe { libc::kill(p as libc::pid_t, 0) == 0 }
            && (!raw.is_runs_dir || started_with_job(p, raw.started_at, now))
    };
    let is_alive = raw.pid.is_some_and(pid_alive) || raw.dispatch_pid.is_some_and(pid_alive);
    let post_report_running = !raw.is_runs_dir && !raw.has_summary && is_alive;

    let (
        status,
        gate_running,
        cost_usd,
        turns,
        gate_attempts,
        gate_failures,
        model,
        finished_at,
        elapsed_s,
        now_str,
    ) = match report_state {
        OptionalFile::Ok(report) if post_report_running => {
            let cost = report["cost_usd"].as_f64();
            let turns = read_required_u64(&report, "turns", &raw.report_path, &mut problems);
            let gate_attempts = match read_required_u64_opt(
                &report,
                "gate_attempts",
                &raw.report_path,
                &mut problems,
            ) {
                Some(report_gate_attempts) => report_gate_attempts.max(log_info.gate_attempts),
                None => 0,
            };
            let model = report["model_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| raw.summary_model.clone());
            let gate_running = if raw.fix_round_active {
                log_info.gate_running
            } else {
                false
            };
            let elapsed_s = raw.started_at.map(|s| now.saturating_sub(s));
            let now_str = if raw.fix_round_active {
                "fixing review findings".to_string()
            } else {
                "reviewing".to_string()
            };

            (
                "running".to_string(),
                gate_running,
                cost,
                turns,
                gate_attempts,
                Vec::new(),
                model,
                None,
                elapsed_s,
                now_str,
            )
        }
        OptionalFile::Ok(report) => {
            let outcome = match report.get("outcome") {
                Some(v) => match v.as_str() {
                    Some(s) if !s.is_empty() => s.to_string(),
                    _ => {
                        problems.push(format!(
                            "{}: invalid 'outcome' field (expected non-empty string)",
                            raw.report_path.display()
                        ));
                        "error".to_string()
                    }
                },
                None => {
                    problems.push(format!(
                        "{}: missing required field 'outcome'",
                        raw.report_path.display()
                    ));
                    "error".to_string()
                }
            };
            let cost = report["cost_usd"].as_f64();
            let turns = read_required_u64(&report, "turns", &raw.report_path, &mut problems);
            let gate_attempts =
                read_required_u64(&report, "gate_attempts", &raw.report_path, &mut problems);
            let model = report["model_id"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .or_else(|| raw.summary_model.clone());

            let gate_failures = match report.get("gate_failures") {
                None | Some(serde_json::Value::Null) => Vec::new(),
                Some(serde_json::Value::Array(arr)) => {
                    let skip = arr.len().saturating_sub(2);
                    let mut failures = Vec::new();
                    for (idx, v) in arr.iter().enumerate() {
                        match v.as_str() {
                            Some(s) => {
                                if idx >= skip {
                                    let count = s.chars().count();
                                    if count > 1500 {
                                        failures.push(s.chars().skip(count - 1500).collect());
                                    } else {
                                        failures.push(s.to_string());
                                    }
                                }
                            }
                            None => {
                                problems.push(format!(
                                    "{}: gate_failures[{idx}] is not a string",
                                    raw.report_path.display()
                                ));
                            }
                        }
                    }
                    failures
                }
                Some(_) => {
                    problems.push(format!(
                        "{}: invalid 'gate_failures' field (expected array)",
                        raw.report_path.display()
                    ));
                    Vec::new()
                }
            };

            let finished_at = report_mtime;
            let elapsed_s = if let Some(dur) = report["duration_seconds"].as_f64() {
                Some(dur.round() as u64)
            } else if let (Some(fin), Some(st)) = (finished_at, raw.started_at) {
                if fin >= st {
                    Some(fin - st)
                } else {
                    None
                }
            } else {
                None
            };

            let report_final_msg = report["final_message"].as_str();
            let now_from_msg = raw
                .summary_final_msg
                .as_deref()
                .or(report_final_msg)
                .map(extract_now_from_final_message)
                .filter(|s| !s.is_empty());
            let now_str = if let Some(s) = now_from_msg {
                s
            } else if let Some(ref tool) = log_info.last_tool {
                tool.clone()
            } else {
                String::new()
            };

            (
                outcome,
                false,
                cost,
                turns,
                gate_attempts,
                gate_failures,
                model,
                finished_at,
                elapsed_s,
                now_str,
            )
        }
        OptionalFile::Err if post_report_running => {
            let gate_running = if raw.fix_round_active {
                log_info.gate_running
            } else {
                false
            };
            let elapsed_s = raw.started_at.map(|s| now.saturating_sub(s));
            let now_str = if raw.fix_round_active {
                "fixing review findings".to_string()
            } else {
                "reviewing".to_string()
            };
            (
                "running".to_string(),
                gate_running,
                None,
                log_info.turns,
                raw.summary_gate_attempts.unwrap_or(log_info.gate_attempts),
                Vec::new(),
                raw.summary_model.clone(),
                None,
                elapsed_s,
                now_str,
            )
        }
        OptionalFile::Err => {
            let finished_at = report_mtime;
            let elapsed_s = match (finished_at, raw.started_at) {
                (Some(fin), Some(st)) if fin >= st => Some(fin - st),
                _ => None,
            };
            let now_str = log_info.last_tool.clone().unwrap_or_default();
            (
                "error".to_string(),
                false,
                None,
                log_info.turns,
                raw.summary_gate_attempts.unwrap_or(log_info.gate_attempts),
                Vec::new(),
                raw.summary_model.clone(),
                finished_at,
                elapsed_s,
                now_str,
            )
        }
        OptionalFile::Missing => {
            let status = if is_alive {
                "running".to_string()
            } else {
                "stopped".to_string()
            };
            let gate_running = if status == "running" {
                log_info.gate_running
            } else {
                false
            };
            let cost = None;
            let turns = log_info.turns;
            let gate_attempts = raw.summary_gate_attempts.unwrap_or(log_info.gate_attempts);
            let gate_failures = Vec::new();
            let model = raw.summary_model.clone();
            let finished_at = None;
            let elapsed_s = if status == "running" {
                raw.started_at.map(|s| now.saturating_sub(s))
            } else {
                None
            };
            let now_str = log_info.last_tool.clone().unwrap_or_default();

            (
                status,
                gate_running,
                cost,
                turns,
                gate_attempts,
                gate_failures,
                model,
                finished_at,
                elapsed_s,
                now_str,
            )
        }
    };

    let keep = if status == "running" {
        true
    } else {
        let effective_finished = finished_at.or(log_info.mtime).or(if !problems.is_empty() {
            raw.problem_mtime
        } else {
            None
        });
        if let Some(fin) = effective_finished {
            fin >= cutoff
        } else {
            false
        }
    };
    if !keep {
        return None;
    }

    let task_truncated: String = task_content.chars().take(2000).collect();
    let worktree_exists = if check_worktree_exists {
        raw.worktree.as_deref().map(|wt| Path::new(wt).is_dir())
    } else {
        None
    };
    let computed_diffstat = if status != "running"
        && !raw.commits.is_empty()
        && (raw.summary_insertions.is_none() || raw.summary_deletions.is_none())
    {
        raw.root
            .as_deref()
            .and_then(|root| cached_git_diffstat(root, raw.base_sha.as_deref(), &raw.commits))
    } else {
        None
    };
    let insertions = raw
        .summary_insertions
        .or_else(|| computed_diffstat.map(|(ins, _)| ins));
    let deletions = raw
        .summary_deletions
        .or_else(|| computed_diffstat.map(|(_, del)| del));

    Some((
        Job {
            key: format!("{}/{}", raw.repo, raw.id),
            id: raw.id,
            repo: raw.repo,
            status,
            gate_running,
            title,
            task: task_truncated,
            plan,
            now: now_str,
            started_at: raw.started_at,
            finished_at,
            elapsed_s,
            cost_usd,
            turns,
            gate_attempts,
            gate_failures,
            model,
            last_tool: log_info.last_tool,
            worktree: raw.worktree,
            worktree_exists,
            log: raw.log_path.display().to_string(),
            commits: raw.commits,
            changed_files: raw.changed_files,
            insertions,
            deletions,
            tags,
            verdict,
            problems,
            root: raw.root,
            plan_file,
            plan_task,
            request: raw.request,
            task_file: raw.task_file,
            start_plan: raw.start_plan,
            file_tags,
            verdict_notes,
            verdict_ts,
            log_mtime: log_info.mtime,
            research: raw.research,
        },
        plan_file_stamp,
    ))
}

#[allow(clippy::too_many_arguments)]
fn collect_wt_dir_jobs_with_caches(
    wt_dir: &Path,
    now: u64,
    cutoff: u64,
    now_sys: SystemTime,
    check_worktree_exists: bool,
    seen_keys: &mut HashSet<String>,
    plan_cache: &mut PlanFileCache,
    listing_cache: &Mutex<WtListingCacheMap>,
    job_cache: &Mutex<FinishedJobCacheMap>,
    metrics: &mut WtCollectMetrics,
    out_jobs: &mut Vec<Job>,
) -> Result<(), String> {
    let Some(parent) = wt_dir.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(format!(
            "cannot determine repo name: worktree directory '{}' has no parent directory",
            wt_dir.display()
        ));
    };
    let repo = repo_name(parent);
    let listing = load_wt_listing_with_cache(listing_cache, wt_dir, now_sys, metrics);

    for entry in listing.iter() {
        let id = &entry.id;
        let files = entry.files;
        let key = format!("{repo}/{id}");
        if !seen_keys.insert(key) {
            continue;
        }

        let report_path = wt_dir.join(format!("{id}.report.json"));
        let log_path = wt_dir.join(format!("{id}.log"));
        let report_stamp = files
            .has_report_json
            .then(|| file_stamp(&report_path))
            .flatten();
        let log_stamp = files.has_log.then(|| file_stamp(&log_path)).flatten();
        let report_mtime = report_stamp.and_then(|s| stamp_unix_secs(s.mtime));
        let log_mtime = log_stamp.and_then(|s| stamp_unix_secs(s.mtime));

        if report_mtime.is_some_and(|m| m < cutoff)
            && log_mtime.is_none_or(|m| m < cutoff)
            && (files.has_summary || !files.has_start)
        {
            continue;
        }

        let can_use_finished_cache = files.has_report_json || files.has_summary;
        if can_use_finished_cache {
            let cached_opt = job_cache
                .lock()
                .ok()
                .and_then(|guard| guard.get(&(wt_dir.to_path_buf(), id.clone())).cloned());
            if let Some(cached) = cached_opt {
                if finished_stamps_match(wt_dir, &repo, id, files, report_stamp, log_stamp, &cached)
                {
                    metrics.finished_job_cache_hits += 1;
                    let effective_finished = cached.job.finished_at.or(cached.job.log_mtime);
                    if effective_finished.is_some_and(|fin| fin >= cutoff) {
                        let mut job = (*cached.job).clone();
                        job.worktree_exists = if check_worktree_exists {
                            job.worktree.as_deref().map(|wt| Path::new(wt).is_dir())
                        } else {
                            None
                        };
                        out_jobs.push(job);
                    }
                    continue;
                }
            }
        }

        let mut problems = Vec::new();
        let start_path = wt_dir.join(format!("{id}.start.json"));
        let start_stamp = files.has_start.then(|| file_stamp(&start_path)).flatten();
        let start_val = if files.has_start {
            match read_optional_json::<serde_json::Value>(&start_path, &mut problems) {
                OptionalFile::Ok(v) => Some(v),
                OptionalFile::Missing | OptionalFile::Err => None,
            }
        } else {
            None
        };
        let start_mtime = start_stamp.and_then(|s| stamp_unix_secs(s.mtime));
        let pid = start_val.as_ref().and_then(|v| v["pid"].as_i64());
        let dispatch_pid = start_val.as_ref().and_then(|v| v["dispatch_pid"].as_i64());
        let start_pid_alive = |p: i64| p > 0 && unsafe { libc::kill(p as libc::pid_t, 0) == 0 };
        let start_alive =
            pid.is_some_and(start_pid_alive) || dispatch_pid.is_some_and(start_pid_alive);

        if !files.has_summary
            && report_mtime.is_some_and(|m| m < cutoff)
            && log_mtime.is_none_or(|m| m < cutoff)
            && !start_alive
        {
            continue;
        }

        if report_mtime.is_none() && log_mtime.is_none_or(|m| m < cutoff) {
            let has_recent_problem =
                !problems.is_empty() && start_mtime.is_some_and(|m| m >= cutoff);
            if !start_alive && !has_recent_problem {
                continue;
            }
        }

        metrics.finished_job_parses += 1;
        let started_at = start_val.as_ref().and_then(|v| v["started_at"].as_u64());
        let research = start_val
            .as_ref()
            .and_then(|v| v.get("research"))
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let start_plan = start_val
            .as_ref()
            .and_then(|v| v["plan"].as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());
        let start_plan_task = start_val
            .as_ref()
            .and_then(|v| v["plan_task"].as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());
        let request = start_val
            .as_ref()
            .and_then(|v| v["request"].as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty());
        let base_sha = start_val
            .as_ref()
            .and_then(|v| {
                v.get("base_sha")
                    .and_then(|b| b.as_str())
                    .map(str::trim)
                    .filter(|s| is_hex_commit_sha(s))
                    .or_else(|| {
                        v.get("base")
                            .and_then(|b| b.as_str())
                            .map(str::trim)
                            .filter(|s| is_hex_commit_sha(s))
                    })
            })
            .map(|s| s.to_string());
        let task_file = start_val
            .as_ref()
            .and_then(|v| v["task_file"].as_str())
            .map(|s| s.to_string());
        let task_file_stamp = task_file
            .as_deref()
            .map(|p| (PathBuf::from(p), file_stamp(Path::new(p))));
        let task = match task_file.as_deref() {
            Some(p) => match read_optional_string(Path::new(p), &mut problems) {
                OptionalFile::Ok(s) => s,
                OptionalFile::Missing | OptionalFile::Err => String::new(),
            },
            None => String::new(),
        };
        let mut file_tags = Vec::new();
        if let Some(tags_arr) = start_val.as_ref().and_then(|v| v["tags"].as_array()) {
            for t in tags_arr {
                if let Some(s) = t.as_str() {
                    file_tags.push(s.to_string());
                }
            }
        }
        if let Some(s) = start_val
            .as_ref()
            .and_then(|v| v["session"].as_str())
            .filter(|s| !s.is_empty())
        {
            let prefix: String = s.chars().take(8).collect();
            let tag = format!("session:{prefix}");
            if !file_tags.contains(&tag) {
                file_tags.push(tag);
            }
        }

        let summary_path = wt_dir.join(format!("{id}.json"));
        let summary_stamp = files
            .has_summary
            .then(|| file_stamp(&summary_path))
            .flatten();
        let mut commits = Vec::new();
        let mut changed_files = Vec::new();
        let mut summary_final_msg = None;
        let mut summary_model = None;
        let mut summary_gate_attempts = None;
        let mut summary_insertions = None;
        let mut summary_deletions = None;
        let mut worktree = None;
        if files.has_summary {
            if let OptionalFile::Ok(val) =
                read_optional_json::<serde_json::Value>(&summary_path, &mut problems)
            {
                if let Some(arr) = val["commits"].as_array() {
                    for c in arr {
                        if let (Some(sha), Some(subject)) =
                            (c["sha"].as_str(), c["subject"].as_str())
                        {
                            commits.push(CommitRecord {
                                sha: sha.to_string(),
                                subject: subject.to_string(),
                            });
                        }
                    }
                }
                if let Some(arr) = val["changed_files"].as_array() {
                    for f in arr {
                        if let Some(s) = f.as_str() {
                            changed_files.push(s.to_string());
                        }
                    }
                }
                summary_final_msg = val["final_message"].as_str().map(|s| s.to_string());
                summary_model = val
                    .get("model")
                    .or_else(|| val.get("model_id"))
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.to_string());
                summary_gate_attempts = val.get("gate_attempts").and_then(|v| v.as_u64());
                summary_insertions = val.get("insertions").and_then(|v| v.as_u64());
                summary_deletions = val.get("deletions").and_then(|v| v.as_u64());
                worktree = val["worktree"].as_str().map(|s| s.to_string());
            }
        }

        let report_md_path = wt_dir.join(format!("{id}.report.md"));
        let report_md_stamp = (research && files.has_report_md)
            .then(|| file_stamp(&report_md_path))
            .flatten();
        let research_report = if research && files.has_report_md {
            std::fs::read_to_string(&report_md_path).ok()
        } else {
            None
        };

        let tags_path = wt_dir.join(format!("{id}.tags.json"));
        let verdict_path = wt_dir.join(format!("{id}.verdict.json"));
        let tags_stamp = files.has_tags.then(|| file_stamp(&tags_path)).flatten();
        let verdict_stamp = files
            .has_verdict
            .then(|| file_stamp(&verdict_path))
            .flatten();

        let fix_round_active =
            if !files.has_summary && files.has_fixround && !files.has_fix_report_json {
                matches!(
                    crate::fix_round::load_record(&wt_dir.join(format!("{id}.fixround.json"))),
                    Ok(Some(crate::fix_round::FixRoundRecord::Started { .. }))
                )
            } else {
                false
            };

        let raw = RawJob {
            id: id.clone(),
            repo: repo.clone(),
            root: wt_dir.parent().map(|p| p.to_path_buf()),
            task,
            task_file,
            pid,
            dispatch_pid,
            started_at,
            research,
            start_plan,
            start_plan_task,
            request,
            base_sha,
            file_tags,
            log_path,
            report_path,
            tags_path,
            verdict_path,
            worktree,
            commits,
            changed_files,
            summary_final_msg,
            summary_model,
            summary_gate_attempts,
            summary_insertions,
            summary_deletions,
            research_report,
            has_summary: files.has_summary,
            fix_round_active,
            is_runs_dir: false,
            problems,
            problem_mtime: start_mtime,
        };

        if let Some((job, plan_file_stamp)) =
            finalize_raw_job(raw, now, cutoff, check_worktree_exists, plan_cache)
        {
            if job.status != "running"
                && job.problems.is_empty()
                && (report_stamp.is_some() || summary_stamp.is_some())
            {
                let stamps = FinishedJobStamps {
                    start: start_stamp,
                    summary: summary_stamp,
                    report: report_stamp,
                    verdict: verdict_stamp,
                    tags: tags_stamp,
                    log: log_stamp,
                    report_md: report_md_stamp,
                    task_file: task_file_stamp,
                    plan_file: plan_file_stamp,
                };
                if let Ok(mut guard) = job_cache.lock() {
                    let cache_key = (wt_dir.to_path_buf(), id.clone());
                    if guard.len() >= FINISHED_JOB_CACHE_MAX_ENTRIES
                        && !guard.contains_key(&cache_key)
                    {
                        guard.clear();
                    }
                    guard.insert(
                        cache_key,
                        CachedFinishedJob {
                            stamps,
                            job: Arc::new(job.clone()),
                        },
                    );
                }
            }
            out_jobs.push(job);
        }
    }
    Ok(())
}

fn sort_jobs(jobs: &mut [Job]) {
    jobs.sort_by(|a, b| {
        let a_running = a.status == "running";
        let b_running = b.status == "running";
        match (a_running, b_running) {
            (true, false) => std::cmp::Ordering::Less,
            (false, true) => std::cmp::Ordering::Greater,
            (true, true) => b
                .started_at
                .unwrap_or(0)
                .cmp(&a.started_at.unwrap_or(0))
                .then_with(|| a.key.cmp(&b.key)),
            (false, false) => {
                let a_fin = a.finished_at.or(a.log_mtime).unwrap_or(0);
                let b_fin = b.finished_at.or(b.log_mtime).unwrap_or(0);
                b_fin.cmp(&a_fin).then_with(|| a.key.cmp(&b.key))
            }
        }
    });
}

/// Collects jobs strictly from `root/.wt`, reusing cached directory listings and finished job metadata.
pub(crate) fn collect_jobs_for_root(root: &Path, now: u64, hours: u64) -> Vec<Job> {
    let wt_dir = root.join(".wt");
    if !wt_dir.is_dir() {
        return Vec::new();
    }
    let cutoff = now.saturating_sub(hours.saturating_mul(3600));
    let mut seen_keys = HashSet::new();
    let mut plan_cache = PlanFileCache::new();
    let mut metrics = WtCollectMetrics::default();
    let mut jobs = Vec::new();
    if let Err(err) = collect_wt_dir_jobs_with_caches(
        &wt_dir,
        now,
        cutoff,
        SystemTime::now(),
        false,
        &mut seen_keys,
        &mut plan_cache,
        wt_listing_cache(),
        finished_job_cache(),
        &mut metrics,
        &mut jobs,
    ) {
        panic!("{err}");
    }
    sort_jobs(&mut jobs);
    jobs
}

pub fn collect_jobs(src: &Sources, now: u64) -> Vec<Job> {
    let cutoff = now.saturating_sub(src.hours.saturating_mul(3600));
    let now_sys = SystemTime::now();
    let mut seen_keys = HashSet::new();
    let mut plan_cache = PlanFileCache::new();
    let mut metrics = WtCollectMetrics::default();
    let mut jobs = Vec::new();

    let mut wt_dirs = Vec::new();
    for root in &src.roots {
        let r_wt = root.join(".wt");
        if r_wt.is_dir() && !wt_dirs.contains(&r_wt) {
            wt_dirs.push(r_wt);
        }
        if let Ok(entries) = std::fs::read_dir(root) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    let c_wt = path.join(".wt");
                    if c_wt.is_dir() && !wt_dirs.contains(&c_wt) {
                        wt_dirs.push(c_wt);
                    }
                }
            }
        }
    }

    for wt_dir in &wt_dirs {
        if let Err(err) = collect_wt_dir_jobs_with_caches(
            wt_dir,
            now,
            cutoff,
            now_sys,
            true,
            &mut seen_keys,
            &mut plan_cache,
            wt_listing_cache(),
            finished_job_cache(),
            &mut metrics,
            &mut jobs,
        ) {
            panic!("{err}");
        }
    }

    let mut raw_jobs = Vec::new();

    // 2. Runs-dir layout
    for runs_dir in &src.runs_dirs {
        if let Ok(repo_entries) = std::fs::read_dir(runs_dir) {
            for repo_entry in repo_entries.flatten() {
                let repo_path = repo_entry.path();
                if repo_path.is_dir() {
                    let repo = repo_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("unknown")
                        .to_string();

                    if let Ok(entries) = std::fs::read_dir(&repo_path) {
                        for entry in entries.flatten() {
                            let fname = entry.file_name().to_string_lossy().to_string();
                            if let Some(id) = fname.strip_suffix(".log") {
                                let id = id.to_string();
                                let key = format!("{repo}/{id}");
                                if !seen_keys.insert(key) {
                                    continue;
                                }

                                let report_path = repo_path.join(format!("{id}.report.json"));
                                let log_path = repo_path.join(format!("{id}.log"));
                                let report_mtime = file_mtime(&report_path);
                                let log_mtime = file_mtime(&log_path);

                                if report_mtime.is_some_and(|m| m < cutoff)
                                    && log_mtime.is_none_or(|m| m < cutoff)
                                {
                                    continue;
                                }

                                let mut problems = Vec::new();
                                let pid_path = repo_path.join(format!("{id}.pid"));
                                let (pid, started_at) =
                                    match read_optional_string(&pid_path, &mut problems) {
                                        OptionalFile::Ok(pid_text) => {
                                            let trimmed = pid_text.trim();
                                            let pid = if trimmed.is_empty() {
                                                None
                                            } else {
                                                match trimmed.parse::<i64>() {
                                                    Ok(p) => Some(p),
                                                    Err(e) => {
                                                        problems.push(format!(
                                                            "{}: {e}",
                                                            pid_path.display()
                                                        ));
                                                        None
                                                    }
                                                }
                                            };
                                            let mtime = file_mtime(&pid_path);
                                            (pid, mtime)
                                        }
                                        OptionalFile::Missing | OptionalFile::Err => (None, None),
                                    };

                                if report_mtime.is_none() && log_mtime.is_none_or(|m| m < cutoff) {
                                    let is_alive = pid.is_some_and(|p| {
                                        p > 0
                                            && unsafe { libc::kill(p as libc::pid_t, 0) == 0 }
                                            && started_with_job(p, started_at, now)
                                    });
                                    if !is_alive {
                                        continue;
                                    }
                                }

                                let prompt_path = repo_path.join(format!("{id}.prompt"));
                                let task = match read_optional_string(&prompt_path, &mut problems) {
                                    OptionalFile::Ok(s) => s,
                                    OptionalFile::Missing | OptionalFile::Err => String::new(),
                                };

                                let worktree_path = repo_path.join(format!("{id}.worktree"));
                                let worktree =
                                    match read_optional_string(&worktree_path, &mut problems) {
                                        OptionalFile::Ok(s) => {
                                            let trimmed = s.trim().to_string();
                                            if trimmed.is_empty() {
                                                None
                                            } else {
                                                Some(trimmed)
                                            }
                                        }
                                        OptionalFile::Missing | OptionalFile::Err => None,
                                    };

                                let root = worktree.as_ref().and_then(|wt_str| {
                                    let p = Path::new(wt_str.trim_end_matches('/'));
                                    if let Some(common) = git_common_dir(p) {
                                        if common.file_name().and_then(|n| n.to_str())
                                            == Some(".git")
                                        {
                                            if let Some(parent) = common.parent() {
                                                return Some(parent.to_path_buf());
                                            }
                                        }
                                    }
                                    if p.parent()
                                        .and_then(|par| par.file_name())
                                        .and_then(|n| n.to_str())
                                        == Some(".wt")
                                    {
                                        return p
                                            .parent()
                                            .and_then(|par| par.parent())
                                            .map(Path::to_path_buf);
                                    }
                                    if let (Some(par), Some(grandpar)) =
                                        (p.parent(), p.parent().and_then(|par| par.parent()))
                                    {
                                        if par.file_name().and_then(|n| n.to_str())
                                            == Some("worktrees")
                                            && grandpar.file_name().and_then(|n| n.to_str())
                                                == Some(".claude")
                                        {
                                            return grandpar.parent().map(Path::to_path_buf);
                                        }
                                    }
                                    if let Some(file_name) = p.file_name().and_then(|n| n.to_str())
                                    {
                                        if let Some((base, _)) = file_name.split_once("--") {
                                            if !base.is_empty() {
                                                return p.parent().map(|par| par.join(base));
                                            }
                                        }
                                    }
                                    Some(p.to_path_buf())
                                });

                                raw_jobs.push(RawJob {
                                    id: id.clone(),
                                    repo: repo.clone(),
                                    root,
                                    task,
                                    task_file: None,
                                    pid,
                                    dispatch_pid: None,
                                    started_at,
                                    research: false,
                                    start_plan: None,
                                    start_plan_task: None,
                                    request: None,
                                    base_sha: None,
                                    file_tags: Vec::new(),
                                    log_path,
                                    report_path,
                                    tags_path: repo_path.join(format!("{id}.tags.json")),
                                    verdict_path: repo_path.join(format!("{id}.verdict.json")),
                                    worktree,
                                    commits: Vec::new(),
                                    changed_files: Vec::new(),
                                    summary_final_msg: None,
                                    summary_model: None,
                                    summary_gate_attempts: None,
                                    summary_insertions: None,
                                    summary_deletions: None,
                                    research_report: None,
                                    has_summary: false,
                                    fix_round_active: false,
                                    is_runs_dir: true,
                                    problems,
                                    problem_mtime: log_mtime,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    for raw in raw_jobs {
        if let Some((job, _)) = finalize_raw_job(raw, now, cutoff, true, &mut plan_cache) {
            jobs.push(job);
        }
    }

    sort_jobs(&mut jobs);

    jobs
}

pub fn collect(src: &Sources, now: u64) -> serde_json::Value {
    let jobs = collect_jobs(src, now);
    let running = jobs.iter().filter(|j| j.status == "running").count();
    let last_24h = jobs
        .iter()
        .filter(|j| {
            j.started_at
                .is_some_and(|s| s >= now.saturating_sub(24 * 3600))
        })
        .count();
    let repos = jobs.iter().map(|j| &j.repo).collect::<HashSet<_>>().len();

    let finished_jobs: Vec<_> = jobs
        .iter()
        .filter(|j| {
            j.status != "running"
                && j.finished_at
                    .or(j.log_mtime)
                    .is_some_and(|f| f >= now.saturating_sub(24 * 3600))
        })
        .collect();

    let finished_24h = finished_jobs.len();
    let passed_24h = finished_jobs
        .iter()
        .filter(|j| j.status == "verified")
        .count();
    let sum_cost: f64 = finished_jobs.iter().filter_map(|j| j.cost_usd).sum();
    let cost_24h_usd = (sum_cost * 100.0).round() / 100.0;

    let response = DashboardResponse {
        generated_at: now,
        summary: Summary {
            running,
            last_24h,
            repos,
            finished_24h,
            passed_24h,
            cost_24h_usd,
        },
        jobs,
    };

    serde_json::to_value(&response).unwrap()
}

pub(crate) fn shared_asset(clean_path: &str) -> Option<(u16, &'static str, Vec<u8>)> {
    match clean_path {
        "/favicon.svg" => {
            let svg = include_bytes!("../assets/dashboard/favicon.svg");
            Some((200, "image/svg+xml", svg.to_vec()))
        }
        "/fonts/archivo.woff2" => {
            let font = include_bytes!("../assets/dashboard/fonts/archivo.woff2");
            Some((200, "font/woff2", font.to_vec()))
        }
        "/fonts/plex-mono-400.woff2" => {
            let font = include_bytes!("../assets/dashboard/fonts/plex-mono-400.woff2");
            Some((200, "font/woff2", font.to_vec()))
        }
        "/fonts/plex-mono-500.woff2" => {
            let font = include_bytes!("../assets/dashboard/fonts/plex-mono-500.woff2");
            Some((200, "font/woff2", font.to_vec()))
        }
        _ => None,
    }
}

pub fn route(path: &str, src: &Sources) -> (u16, &'static str, Vec<u8>) {
    let clean_path = match path.split_once('?') {
        Some((p, _)) => p,
        None => path,
    };
    if let Some(asset) = shared_asset(clean_path) {
        return asset;
    }
    match clean_path {
        "/" | "/index.html" => {
            let html = include_str!("../assets/dashboard/index.html");
            (200, "text/html; charset=utf-8", html.as_bytes().to_vec())
        }
        "/api/jobs" => {
            let now = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let val = collect(src, now);
            let body = serde_json::to_vec(&val).unwrap_or_default();
            (200, "application/json", body)
        }
        "/api/plans" => {
            let now = std::time::SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            let query = path.split_once('?').map(|(_, q)| q).unwrap_or("");
            let running_only = query
                .split('&')
                .any(|p| p == "running=1" || p == "running=true");
            let val = crate::plans::collect_plans_filtered(src, now, running_only);
            let body = serde_json::to_vec(&val).unwrap_or_default();
            (200, "application/json", body)
        }
        _ => (404, "text/plain; charset=utf-8", b"Not Found\n".to_vec()),
    }
}

pub(crate) fn serve_http<F>(
    listener: std::net::TcpListener,
    no_store_paths: &'static [&'static str],
    handler: F,
) where
    F: Fn(&str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
{
    let handler = std::sync::Arc::new(handler);
    for stream in listener.incoming().flatten() {
        let handler = std::sync::Arc::clone(&handler);
        std::thread::spawn(move || {
            handle_http_connection(stream, no_store_paths, handler.as_ref());
        });
    }
}

fn handle_http_connection<F>(mut stream: std::net::TcpStream, no_store_paths: &[&str], handler: &F)
where
    F: Fn(&str) -> (u16, &'static str, Vec<u8>),
{
    let mut reader = std::io::BufReader::new(&mut stream);
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.is_empty() {
        return;
    }
    drop(reader);

    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() < 2 || parts[0] != "GET" {
        let not_found = b"Not Found\n";
        let header = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            not_found.len()
        );
        let _ = stream.write_all(header.as_bytes());
        let _ = stream.write_all(not_found);
        let _ = stream.flush();
        return;
    }

    let path = parts[1];
    let (code, ctype, body) = handler(path);
    let clean_path = match path.split_once('?') {
        Some((p, _)) => p,
        None => path,
    };
    let reason = match code {
        200 => "OK",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "OK",
    };
    let extra = if no_store_paths.contains(&clean_path) {
        "Cache-Control: no-store\r\n"
    } else {
        ""
    };
    let header = format!(
        "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}Connection: close\r\n\r\n",
        body.len()
    );
    let _ = stream.write_all(header.as_bytes());
    let _ = stream.write_all(&body);
    let _ = stream.flush();
}

pub fn run(args: &crate::cli::DashboardArgs) -> i32 {
    let (sources, where_from) = Sources::from_args_with_where(args);
    let listener = match std::net::TcpListener::bind(format!("127.0.0.1:{}", args.port)) {
        Ok(l) => l,
        Err(e) => {
            eprintln!("error binding 127.0.0.1:{}: {e}", args.port);
            return 1;
        }
    };

    let local_addr = match listener.local_addr() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("error getting local address: {e}");
            return 1;
        }
    };
    let port = local_addr.port();
    let url = format!("http://127.0.0.1:{port}");
    if sources.roots.is_empty() && sources.runs_dirs.is_empty() {
        eprintln!(
            "blyte dashboard: nothing to watch yet: run blyte dispatch in a repository, or list roots in ~/.config/blyte/dashboard.toml"
        );
    } else {
        eprintln!(
            "blyte dashboard: watching {} repositories and {} run directories ({where_from})",
            sources.roots.len(),
            sources.runs_dirs.len()
        );
    }
    println!("blyte dashboard: {url}");
    let _ = std::io::stdout().flush();

    if args.open {
        let cmd = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        if let Err(e) = std::process::Command::new(cmd).arg(&url).spawn() {
            eprintln!("warning: failed to open browser: {e}");
        }
    }

    let live = args.roots.is_empty() && args.runs_dirs.is_empty();
    let args = args.clone();
    serve_http(listener, &["/api/jobs", "/api/plans"], move |path| {
        if live {
            let src = Sources::from_args(&args);
            route(path, &src)
        } else {
            route(path, &sources)
        }
    });

    0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extract_title_first_markdown_heading() {
        assert_eq!(
            extract_title(
                "From the plan docs/p.md:\n\n### Task G2: an empty gate is skipped\n\nbody"
            ),
            "Task G2: an empty gate is skipped"
        );
    }

    #[test]
    fn extract_title_no_heading_fallback() {
        assert_eq!(extract_title("fix the bug\nmore"), "fix the bug");
    }

    #[test]
    fn extract_title_task_rule_wins() {
        assert_eq!(
            extract_title("# Heading\nTask: \"explicit title\"\nmore"),
            "explicit title"
        );
    }

    #[test]
    fn job_title_strips_task_id_prefix() {
        let text1 = "From the plan docs/p.md:\n\n### Task G2: an empty gate is skipped\n\nbody";
        assert_eq!(job_title(text1, "G2"), "an empty gate is skipped");
        assert_eq!(job_title("Task G3: x", "G2"), "Task G3: x");
        assert_eq!(job_title("Task G2:", "G2"), "Task G2:");
    }

    #[test]
    fn session_tag_from_start_file() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join("repos/repo-a/.wt");
        std::fs::create_dir_all(&wt).unwrap();

        let me = std::process::id();
        std::fs::write(
            wt.join("T1.start.json"),
            format!(r#"{{"id":"T1","pid":{me},"session":"4f83bf80-a445-4090","tags":["x"]}}"#),
        )
        .unwrap();
        std::fs::write(
            wt.join("T2.start.json"),
            format!(r#"{{"id":"T2","pid":{me},"session":"abc"}}"#),
        )
        .unwrap();
        std::fs::write(
            wt.join("T3.start.json"),
            format!(r#"{{"id":"T3","pid":{me},"tags":["x"]}}"#),
        )
        .unwrap();
        std::fs::write(
            wt.join("T4.start.json"),
            format!(r#"{{"id":"T4","pid":{me},"session":"4f83bf80-a445-4090","tags":["session:4f83bf80"]}}"#),
        )
        .unwrap();

        let src = Sources {
            roots: vec![d.path().join("repos")],
            runs_dirs: vec![],
            hours: 24,
        };
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let jobs = collect_jobs(&src, now);

        let t1 = jobs.iter().find(|j| j.id == "T1").unwrap();
        assert!(t1.tags.contains(&"x".to_string()));
        assert!(t1.tags.contains(&"session:4f83bf80".to_string()));

        let t2 = jobs.iter().find(|j| j.id == "T2").unwrap();
        assert!(t2.tags.contains(&"session:abc".to_string()));

        let t3 = jobs.iter().find(|j| j.id == "T3").unwrap();
        assert!(!t3.tags.iter().any(|t| t.starts_with("session:")));

        let t4 = jobs.iter().find(|j| j.id == "T4").unwrap();
        assert_eq!(
            t4.tags
                .iter()
                .filter(|t| t.as_str() == "session:4f83bf80")
                .count(),
            1
        );
    }

    #[test]
    fn strip_ansi_borrows_plain_and_strips_csi_sequences() {
        let plain = "[Turn 4]\n● bash\n✓ Gate passed\n";
        let res = strip_ansi(plain);
        assert!(matches!(res, std::borrow::Cow::Borrowed(_)));
        assert_eq!(res.as_ref(), plain);

        let colored =
            "\x1b[32m[Turn 4]\x1b[0m\n\x1b[1m● bash\x1b[0m\n\x1b[32m✓ Gate passed\x1b[0m\n";
        let stripped = strip_ansi(colored);
        assert!(matches!(stripped, std::borrow::Cow::Owned(_)));
        assert_eq!(stripped.as_ref(), plain);

        assert_eq!(strip_ansi("\x1b[32\nhello").as_ref(), "\nhello");
        assert_eq!(strip_ansi("\x1b[32\x1b[0mhello").as_ref(), "\x1b[0mhello");
        assert_eq!(strip_ansi("\x1bXhello").as_ref(), "\x1bXhello");
        assert_eq!(strip_ansi("tail\x1b").as_ref(), "tail\x1b");
        assert_eq!(strip_ansi("\x1b[32").as_ref(), "");
        assert_eq!(strip_ansi("\x1b[✓mhello").as_ref(), "hello");
    }

    #[test]
    fn git_common_dir_resolves_relative_gitdir_and_commondir() {
        let tmp = tempfile::tempdir().unwrap();
        let main = tmp.path().join("myrepo");
        let worktree_git = main.join(".git/worktrees/wt1");
        let wt = tmp.path().join("wt1");
        std::fs::create_dir_all(&worktree_git).unwrap();
        std::fs::create_dir_all(wt.join("nested")).unwrap();
        std::fs::write(worktree_git.join("commondir"), "../..\n").unwrap();
        std::fs::write(wt.join(".git"), "gitdir: ../myrepo/.git/worktrees/wt1\n").unwrap();

        let common = git_common_dir(&wt.join("nested")).unwrap();
        assert_eq!(common.file_name().and_then(|n| n.to_str()), Some(".git"));
        assert_eq!(
            common
                .parent()
                .and_then(|p| p.file_name())
                .and_then(|n| n.to_str()),
            Some("myrepo")
        );
        assert_eq!(repo_name(&wt.join("nested")), "myrepo");
    }

    #[test]
    fn is_hex_commit_sha_accepts_shas_and_rejects_refs() {
        assert!(is_hex_commit_sha("abcdef1"));
        assert!(is_hex_commit_sha(
            "0123456789abcdef0123456789abcdef01234567"
        ));
        assert!(is_hex_commit_sha("ABCDEF12"));
        assert!(!is_hex_commit_sha(""));
        assert!(!is_hex_commit_sha("abc123"));
        assert!(!is_hex_commit_sha("main"));
        assert!(!is_hex_commit_sha("origin/main"));
        assert!(!is_hex_commit_sha("HEAD"));
        assert!(!is_hex_commit_sha("wip/UX3_TITLES_META"));
        assert!(!is_hex_commit_sha(&"a".repeat(41)));
    }

    #[test]
    fn collect_jobs_marks_run_running_when_inner_pid_exited_but_dispatch_pid_is_alive() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let start = serde_json::json!({
            "id": "REV1",
            "pid": 999_999_999,
            "dispatch_pid": std::process::id(),
            "started_at": now.saturating_sub(30),
        });
        std::fs::write(
            wt.join("REV1.start.json"),
            serde_json::to_string(&start).unwrap(),
        )
        .unwrap();
        std::fs::write(wt.join("REV1.log"), "turn 12\n").unwrap();

        let src = Sources {
            roots: vec![tmp.path().to_path_buf()],
            runs_dirs: Vec::new(),
            hours: 24,
        };
        let jobs = collect_jobs(&src, now);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "REV1");
        assert_eq!(jobs[0].status, "running");
    }

    #[test]
    fn collect_jobs_keeps_run_running_during_review_and_fix_round_until_summary_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let wt = repo.join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let started_at = now.saturating_sub(45);
        let start = serde_json::json!({
            "id": "REV2",
            "pid": 999_999_999,
            "dispatch_pid": std::process::id(),
            "started_at": started_at,
        });
        std::fs::write(
            wt.join("REV2.start.json"),
            serde_json::to_string(&start).unwrap(),
        )
        .unwrap();
        let report = serde_json::json!({
            "outcome": "verified",
            "gate_passed": true,
            "turns": 12,
            "gate_attempts": 1,
            "duration_seconds": 20.0,
            "cost_usd": 0.42,
            "model_id": "claude-opus",
            "final_message": "done implementing",
        });
        std::fs::write(
            wt.join("REV2.report.json"),
            serde_json::to_string(&report).unwrap(),
        )
        .unwrap();
        std::fs::write(
            wt.join("REV2.log"),
            "[Turn 12]\n● bash cargo test\n✓ Gate passed (attempt 1)\n",
        )
        .unwrap();

        let src = Sources {
            roots: vec![repo.to_path_buf()],
            runs_dirs: Vec::new(),
            hours: 24,
        };
        let jobs = collect_jobs(&src, now);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "REV2");
        assert_eq!(jobs[0].status, "running");
        assert_eq!(jobs[0].now, "reviewing");
        assert_eq!(jobs[0].turns, 12);
        assert!(!jobs[0].gate_running);
        assert_eq!(jobs[0].elapsed_s, Some(45));
        assert_eq!(jobs[0].finished_at, None);
        assert_eq!(jobs[0].model.as_deref(), Some("claude-opus"));

        let live = crate::live_runs::collect(repo, now, 7).unwrap();
        assert_eq!(live.running.len(), 1);
        assert!(live.runs.is_empty());
        assert!(live.skipped.is_empty());
        assert_eq!(live.running[0].id, "REV2");
        assert_eq!(live.running[0].activity, "reviewing");
        assert_eq!(live.running[0].turns, 12);
        assert!(!live.running[0].gate_running);

        let fixround_started = crate::fix_round::FixRoundRecord::Started {
            pre_round_sha: "0123456789abcdef0123456789abcdef01234567".to_string(),
            fallbacks_sent: Vec::new(),
            concerns_sent: Vec::new(),
            started_at: now.saturating_sub(10),
        };
        crate::fix_round::write_record(&wt.join("REV2.fixround.json"), &fixround_started).unwrap();
        std::fs::write(
            wt.join("REV2.log"),
            "[Turn 12]\n✓ Gate passed (attempt 1)\n== fix round\n[Turn 1]\n⏳ Gate running\n",
        )
        .unwrap();

        let jobs_fixing = collect_jobs(&src, now);
        assert_eq!(jobs_fixing.len(), 1);
        assert_eq!(jobs_fixing[0].status, "running");
        assert_eq!(jobs_fixing[0].now, "fixing review findings");
        assert!(jobs_fixing[0].gate_running);
        assert_eq!(jobs_fixing[0].turns, 12);

        std::fs::write(
            wt.join("REV2.fix.report.json"),
            serde_json::json!({"outcome": "verified", "turns": 2}).to_string(),
        )
        .unwrap();
        let jobs_second_review = collect_jobs(&src, now);
        assert_eq!(jobs_second_review.len(), 1);
        assert_eq!(jobs_second_review[0].status, "running");
        assert_eq!(jobs_second_review[0].now, "reviewing");
        assert!(!jobs_second_review[0].gate_running);

        std::fs::write(
            wt.join("REV2.json"),
            serde_json::json!({
                "outcome": "verified",
                "seconds": 50,
                "final_message": "done",
                "commits": [],
                "changed_files": [],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt.join("REV2.checks.json"),
            serde_json::json!({"ts": now, "flags": []}).to_string(),
        )
        .unwrap();

        let jobs_done = collect_jobs(&src, now);
        assert_eq!(jobs_done.len(), 1);
        assert_eq!(jobs_done[0].status, "verified");
        assert!(jobs_done[0].finished_at.is_some());
        assert_eq!(jobs_done[0].elapsed_s, Some(20));

        let live_done = crate::live_runs::collect(repo, now, 7).unwrap();
        assert!(live_done.running.is_empty());
        assert_eq!(live_done.runs.len(), 1);
        assert_eq!(live_done.runs[0].id, "REV2");
        assert_eq!(live_done.runs[0].outcome, "verified");
    }

    #[test]
    fn collect_jobs_transitions_out_of_running_when_dispatch_pid_exits_without_summary() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        std::fs::write(
            wt.join("REV3.start.json"),
            serde_json::json!({
                "id": "REV3",
                "pid": 999_999_998,
                "dispatch_pid": 999_999_999,
                "started_at": now.saturating_sub(40),
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt.join("REV3.report.json"),
            serde_json::json!({
                "outcome": "verified",
                "gate_passed": true,
                "turns": 7,
                "gate_attempts": 1,
                "duration_seconds": 15.0,
            })
            .to_string(),
        )
        .unwrap();

        let src = Sources {
            roots: vec![tmp.path().to_path_buf()],
            runs_dirs: Vec::new(),
            hours: 24,
        };
        let jobs = collect_jobs(&src, now);
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "REV3");
        assert_eq!(jobs[0].status, "verified");
        assert_eq!(jobs[0].turns, 7);
        assert_eq!(jobs[0].elapsed_s, Some(15));
        assert!(jobs[0].finished_at.is_some());
    }

    #[test]
    fn collect_jobs_post_report_running_records_problems_for_missing_or_invalid_turns_and_gate_attempts(
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();

        std::fs::write(
            wt.join("PM1.start.json"),
            serde_json::json!({
                "id": "PM1",
                "pid": 999_999_998,
                "dispatch_pid": std::process::id(),
                "started_at": now.saturating_sub(30),
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(wt.join("PM1.log"), "[Turn 7]\n✓ Gate passed (attempt 1)\n").unwrap();
        let missing_report = wt.join("PM1.report.json");
        std::fs::write(
            &missing_report,
            serde_json::json!({
                "outcome": "verified",
                "gate_passed": true,
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            wt.join("PM2.start.json"),
            serde_json::json!({
                "id": "PM2",
                "pid": 999_999_997,
                "dispatch_pid": std::process::id(),
                "started_at": now.saturating_sub(25),
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(wt.join("PM2.log"), "[Turn 5]\n✓ Gate passed (attempt 1)\n").unwrap();
        let invalid_report = wt.join("PM2.report.json");
        std::fs::write(
            &invalid_report,
            serde_json::json!({
                "outcome": "verified",
                "gate_passed": true,
                "turns": "five",
                "gate_attempts": -1,
            })
            .to_string(),
        )
        .unwrap();

        let src = Sources {
            roots: vec![tmp.path().to_path_buf()],
            runs_dirs: Vec::new(),
            hours: 24,
        };
        let jobs = collect_jobs(&src, now);
        let by_id: HashMap<_, _> = jobs.into_iter().map(|j| (j.id.clone(), j)).collect();

        let pm1 = by_id.get("PM1").expect("job PM1 missing");
        assert_eq!(pm1.status, "running");
        assert_eq!(pm1.now, "reviewing");
        assert_eq!(pm1.turns, 0);
        assert_eq!(pm1.gate_attempts, 0);
        assert!(
            pm1.problems
                .iter()
                .any(|p| p.contains(&missing_report.display().to_string()) && p.contains("turns")),
            "expected missing turns problem for {}, got {:?}",
            missing_report.display(),
            pm1.problems
        );
        assert!(
            pm1.problems
                .iter()
                .any(|p| p.contains(&missing_report.display().to_string())
                    && p.contains("gate_attempts")),
            "expected missing gate_attempts problem for {}, got {:?}",
            missing_report.display(),
            pm1.problems
        );

        let pm2 = by_id.get("PM2").expect("job PM2 missing");
        assert_eq!(pm2.status, "running");
        assert_eq!(pm2.now, "reviewing");
        assert_eq!(pm2.turns, 0);
        assert_eq!(pm2.gate_attempts, 0);
        assert!(
            pm2.problems
                .iter()
                .any(|p| p.contains(&invalid_report.display().to_string()) && p.contains("turns")),
            "expected invalid turns problem for {}, got {:?}",
            invalid_report.display(),
            pm2.problems
        );
        assert!(
            pm2.problems
                .iter()
                .any(|p| p.contains(&invalid_report.display().to_string())
                    && p.contains("gate_attempts")),
            "expected invalid gate_attempts problem for {}, got {:?}",
            invalid_report.display(),
            pm2.problems
        );
    }

    #[test]
    fn cached_git_diffstat_ignores_mutable_branch_base_and_advancing_main() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(repo)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        run_git(&["init", "-b", "main"]);
        std::fs::write(repo.join("base.txt"), "one\ntwo\n").unwrap();
        run_git(&["add", "base.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "init"]);

        run_git(&["checkout", "-b", "wip/run1"]);
        std::fs::write(repo.join("feature.txt"), "a\nb\nc\n").unwrap();
        run_git(&["add", "feature.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "feat: first"]);
        let c1 = run_git(&["rev-parse", "HEAD"]);

        std::fs::write(repo.join("feature.txt"), "a\nb\nc\nd\ne\n").unwrap();
        run_git(&["add", "feature.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "feat: second"]);
        let c2 = run_git(&["rev-parse", "HEAD"]);

        run_git(&["checkout", "main"]);
        std::fs::write(repo.join("unrelated.txt"), "u1\nu2\nu3\nu4\nu5\nu6\nu7\n").unwrap();
        run_git(&["add", "unrelated.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "chore: advance main"]);

        let single_commit = vec![CommitRecord {
            sha: c1.clone(),
            subject: "feat: first".to_string(),
        }];
        let stat_single = cached_git_diffstat(repo, Some("main"), &single_commit);
        assert_eq!(stat_single, Some((3, 0)));

        let two_commits = vec![
            CommitRecord {
                sha: c1.clone(),
                subject: "feat: first".to_string(),
            },
            CommitRecord {
                sha: c2.clone(),
                subject: "feat: second".to_string(),
            },
        ];
        let stat_multi = cached_git_diffstat(repo, Some("main"), &two_commits);
        assert_eq!(stat_multi, Some((5, 0)));

        let stat_explicit_same_first = cached_git_diffstat(repo, Some(&c1), &two_commits);
        assert_eq!(stat_explicit_same_first, Some((2, 0)));
    }

    #[test]
    fn parse_log_caches_by_mtime_and_len_and_invalidates_on_change() {
        let tmp = tempfile::tempdir().unwrap();
        let log_path = tmp.path().join("R1.log");
        std::fs::write(
            &log_path,
            "\x1b[32m[Turn 1]\x1b[0m\n● read foo\n⏳ Gate running\n",
        )
        .unwrap();

        let cache = Mutex::new(HashMap::new());
        let mut parses = 0usize;
        let mut problems = Vec::new();

        let first = parse_log_with_cache(&cache, &log_path, &mut problems, || parses += 1);
        assert!(problems.is_empty());
        assert_eq!(parses, 1);
        assert_eq!(first.turns, 1);
        assert_eq!(first.last_tool.as_deref(), Some("read foo"));
        assert_eq!(first.gate_attempts, 0);
        assert!(first.gate_running);

        let second = parse_log_with_cache(&cache, &log_path, &mut problems, || parses += 1);
        assert!(problems.is_empty());
        assert_eq!(parses, 1);
        assert_eq!(second, first);

        let grown =
            "\x1b[32m[Turn 1]\x1b[0m\n● read foo\n[Turn 2]\n● bash cargo test\n✓ Gate passed\n";
        std::fs::write(&log_path, grown).unwrap();
        let third = parse_log_with_cache(&cache, &log_path, &mut problems, || parses += 1);
        assert!(problems.is_empty());
        assert_eq!(parses, 2);
        assert_eq!(third.turns, 2);
        assert_eq!(third.last_tool.as_deref(), Some("bash cargo test"));
        assert_eq!(third.gate_attempts, 1);
        assert!(!third.gate_running);

        let fourth = parse_log_with_cache(&cache, &log_path, &mut problems, || parses += 1);
        assert_eq!(parses, 2);
        assert_eq!(fourth, third);

        let same_len_updated =
            "\x1b[32m[Turn 1]\x1b[0m\n● read foo\n[Turn 9]\n● bash cargo test\n✓ Gate passed\n";
        assert_eq!(same_len_updated.len(), grown.len());
        std::fs::write(&log_path, same_len_updated).unwrap();
        let bumped_mtime = SystemTime::now() + std::time::Duration::from_secs(5);
        std::fs::File::options()
            .write(true)
            .open(&log_path)
            .unwrap()
            .set_modified(bumped_mtime)
            .unwrap();

        let fifth = parse_log_with_cache(&cache, &log_path, &mut problems, || parses += 1);
        assert_eq!(parses, 3);
        assert_eq!(fifth.turns, 9);
    }

    #[test]
    fn parse_log_does_not_cache_missing_or_unreadable_files() {
        let tmp = tempfile::tempdir().unwrap();
        let cache = Mutex::new(HashMap::new());
        let mut parses = 0usize;

        let missing = tmp.path().join("missing.log");
        let mut problems = Vec::new();
        let missing_info = parse_log_with_cache(&cache, &missing, &mut problems, || parses += 1);
        assert!(problems.is_empty());
        assert_eq!(parses, 0);
        assert_eq!(missing_info.turns, 0);
        assert!(missing_info.mtime.is_none());
        assert!(cache.lock().unwrap().is_empty());

        let dir_as_log = tmp.path().join("dir.log");
        std::fs::create_dir(&dir_as_log).unwrap();
        let mut problems1 = Vec::new();
        let _ = parse_log_with_cache(&cache, &dir_as_log, &mut problems1, || parses += 1);
        assert_eq!(problems1.len(), 1);
        assert_eq!(parses, 0);
        assert!(cache.lock().unwrap().is_empty());

        let mut problems2 = Vec::new();
        let _ = parse_log_with_cache(&cache, &dir_as_log, &mut problems2, || parses += 1);
        assert_eq!(problems2.len(), 1);
        assert_eq!(parses, 0);
    }

    #[test]
    fn finished_run_cache_hits_unchanged_and_invalidates_on_file_change_or_add() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let cutoff = now.saturating_sub(24 * 3600);

        let write_finished_run = |id: &str, subject: &str| {
            let start = serde_json::json!({
                "id": id,
                "pid": 999_999_999,
                "started_at": now.saturating_sub(120),
            });
            let summary = serde_json::json!({
                "outcome": "verified",
                "seconds": 30,
                "final_message": format!("done {id}"),
                "commits": [{ "sha": "1111111", "subject": subject }],
                "changed_files": ["src/lib.rs"],
                "insertions": 10,
                "deletions": 2,
            });
            let report = serde_json::json!({
                "outcome": "verified",
                "turns": 4,
                "gate_attempts": 1,
                "duration_seconds": 30.0,
                "cost_usd": 0.25,
            });
            std::fs::write(
                wt.join(format!("{id}.start.json")),
                serde_json::to_string(&start).unwrap(),
            )
            .unwrap();
            std::fs::write(
                wt.join(format!("{id}.json")),
                serde_json::to_string(&summary).unwrap(),
            )
            .unwrap();
            std::fs::write(
                wt.join(format!("{id}.report.json")),
                serde_json::to_string(&report).unwrap(),
            )
            .unwrap();
            std::fs::write(wt.join(format!("{id}.log")), "[Turn 4]\n✓ Gate passed\n").unwrap();
        };

        write_finished_run("FIN1", "feat: first finished run");
        let live_start = serde_json::json!({
            "id": "LIVE1",
            "pid": std::process::id(),
            "started_at": now.saturating_sub(20),
        });
        std::fs::write(
            wt.join("LIVE1.start.json"),
            serde_json::to_string(&live_start).unwrap(),
        )
        .unwrap();
        std::fs::write(wt.join("LIVE1.log"), "[Turn 2]\n● bash cargo test\n").unwrap();

        let listing_cache = Mutex::new(WtListingCacheMap::new());
        let job_cache = Mutex::new(FinishedJobCacheMap::new());

        let dir_mtime_1 = std::fs::metadata(&wt).unwrap().modified().unwrap();
        let past_window_1 = dir_mtime_1 + WT_LISTING_MTIME_SAFETY_WINDOW + Duration::from_secs(1);

        let mut m1 = WtCollectMetrics::default();
        let mut jobs1 = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            past_window_1,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m1,
            &mut jobs1,
        )
        .unwrap();
        assert_eq!(m1.dir_scans, 1);
        assert_eq!(m1.finished_job_cache_hits, 0);
        assert_eq!(m1.finished_job_parses, 2);
        assert_eq!(jobs1.len(), 2);
        assert_eq!(
            jobs1.iter().find(|j| j.id == "FIN1").unwrap().title,
            "feat: first finished run"
        );
        assert_eq!(
            jobs1.iter().find(|j| j.id == "LIVE1").unwrap().status,
            "running"
        );

        let mut m2 = WtCollectMetrics::default();
        let mut jobs2 = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            past_window_1,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m2,
            &mut jobs2,
        )
        .unwrap();
        assert_eq!(m2.dir_scans, 0);
        assert_eq!(m2.finished_job_cache_hits, 1);
        assert_eq!(m2.finished_job_parses, 1);
        assert_eq!(jobs2.len(), 2);

        let within_window_1 = dir_mtime_1 + Duration::from_secs(1);
        let mut m_window = WtCollectMetrics::default();
        let mut jobs_window = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            within_window_1,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m_window,
            &mut jobs_window,
        )
        .unwrap();
        assert_eq!(m_window.dir_scans, 1);
        assert_eq!(m_window.finished_job_cache_hits, 1);
        assert_eq!(m_window.finished_job_parses, 1);

        let updated_summary = serde_json::json!({
            "outcome": "verified",
            "seconds": 35,
            "final_message": "updated summary",
            "commits": [{ "sha": "2222222", "subject": "feat: updated summary title" }],
            "changed_files": ["src/lib.rs", "src/new.rs"],
            "insertions": 25,
            "deletions": 4,
        });
        let fin1_summary_path = wt.join("FIN1.json");
        std::fs::write(
            &fin1_summary_path,
            serde_json::to_string(&updated_summary).unwrap(),
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&fin1_summary_path)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();

        let mut m3 = WtCollectMetrics::default();
        let mut jobs3 = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            past_window_1,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m3,
            &mut jobs3,
        )
        .unwrap();
        assert_eq!(m3.finished_job_cache_hits, 0);
        assert_eq!(m3.finished_job_parses, 2);
        assert_eq!(
            jobs3.iter().find(|j| j.id == "FIN1").unwrap().title,
            "feat: updated summary title"
        );

        write_finished_run("FIN2", "feat: second finished run");
        let dir_mtime_2 = std::fs::metadata(&wt).unwrap().modified().unwrap();
        let past_window_2 = dir_mtime_2 + WT_LISTING_MTIME_SAFETY_WINDOW + Duration::from_secs(1);

        let mut m4 = WtCollectMetrics::default();
        let mut jobs4 = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            past_window_2,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m4,
            &mut jobs4,
        )
        .unwrap();
        assert_eq!(m4.dir_scans, 1);
        assert_eq!(m4.finished_job_cache_hits, 1);
        assert_eq!(m4.finished_job_parses, 2);
        assert_eq!(jobs4.len(), 3);
        assert_eq!(
            jobs4.iter().find(|j| j.id == "FIN2").unwrap().title,
            "feat: second finished run"
        );

        let mut m5 = WtCollectMetrics::default();
        let mut jobs5 = Vec::new();
        collect_wt_dir_jobs_with_caches(
            &wt,
            now,
            cutoff,
            past_window_2,
            false,
            &mut HashSet::new(),
            &mut PlanFileCache::new(),
            &listing_cache,
            &job_cache,
            &mut m5,
            &mut jobs5,
        )
        .unwrap();
        assert_eq!(m5.dir_scans, 0);
        assert_eq!(m5.finished_job_cache_hits, 2);
        assert_eq!(m5.finished_job_parses, 1);
        assert_eq!(jobs5.len(), 3);
    }

    #[test]
    fn collect_wt_dir_jobs_fails_when_wt_dir_has_no_parent() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let cutoff = now.saturating_sub(24 * 3600);
        let listing_cache = Mutex::new(WtListingCacheMap::new());
        let job_cache = Mutex::new(FinishedJobCacheMap::new());

        for bad_dir in [Path::new("/"), Path::new(""), Path::new(".wt")] {
            let mut metrics = WtCollectMetrics::default();
            let mut jobs = Vec::new();
            let err = collect_wt_dir_jobs_with_caches(
                bad_dir,
                now,
                cutoff,
                SystemTime::now(),
                false,
                &mut HashSet::new(),
                &mut PlanFileCache::new(),
                &listing_cache,
                &job_cache,
                &mut metrics,
                &mut jobs,
            )
            .unwrap_err();
            assert!(
                err.contains("parent directory") && err.contains(&bad_dir.display().to_string()),
                "expected error naming missing parent directory for '{}', got: {err}",
                bad_dir.display()
            );
            assert!(jobs.is_empty());
        }
    }
}
