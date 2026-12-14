//! Worktree cleanup for finished runs: `blyte clean`, on review, and at dispatch.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum RemovalReason {
    Merged,
    MergedInto(String),
    MergedThrough(String),
    SessionMerged(String),
    CombineCompleted(String),
    Verdict(String),
    NoChanges,
    ResearchReport,
    ResearchReportInWorktree,
    ResearchEndedWithoutReport(String),
    ResearchStoppedWithoutSummary(u64),
    OlderThan(u64),
}

impl std::fmt::Display for RemovalReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Merged => write!(f, "merged"),
            Self::MergedInto(base) => write!(f, "merged into {base}"),
            Self::MergedThrough(child) => write!(f, "merged through {child}"),
            Self::SessionMerged(branch) => write!(f, "{branch} merged"),
            Self::CombineCompleted(state) => write!(f, "combine worktree ({state})"),
            Self::Verdict(v) => {
                if v.is_empty() {
                    write!(f, "verdict")
                } else {
                    write!(f, "verdict {v}")
                }
            }
            Self::NoChanges => write!(f, "no changes"),
            Self::ResearchReport => write!(f, "research report"),
            Self::ResearchReportInWorktree => {
                write!(f, "research report (copied out on removal)")
            }
            Self::ResearchEndedWithoutReport(outcome) => {
                write!(f, "research run ended without a report ({outcome})")
            }
            Self::ResearchStoppedWithoutSummary(d) => {
                write!(
                    f,
                    "research run stopped without a summary, started more than {d} days ago"
                )
            }
            Self::OlderThan(d) => write!(f, "finished over {d} days ago"),
        }
    }
}

fn is_discarded_verdict_reason(reason: &RemovalReason) -> bool {
    matches!(
        reason,
        RemovalReason::Verdict(v) if v == "redone" || v == "dismissed"
    )
}

#[derive(Debug, PartialEq, Eq)]
pub enum KeptReason {
    UncommittedChanges,
    Running,
    NoVerdict,
    NotMergedYet,
    NoReport,
    UnreadableSummary,
    InUse,
    CannotCheckInUse(String),
    UsedRecently(u64),
    HoldsRuns(String),
    UnreadableStartRecord(String),
    UnreadableVerdict(String),
    UnreadableChildState(String),
    Custom(String),
}

impl std::fmt::Display for KeptReason {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UncommittedChanges => write!(f, "uncommitted changes"),
            Self::Running => write!(f, "running"),
            Self::NoVerdict => write!(f, "no verdict"),
            Self::NotMergedYet => write!(f, "not merged yet"),
            Self::NoReport => write!(f, "no report"),
            Self::UnreadableSummary => write!(f, "unreadable summary"),
            Self::InUse => write!(f, "in use by a running process"),
            Self::CannotCheckInUse(err) => {
                write!(f, "cannot tell whether it is in use: {err}")
            }
            Self::UsedRecently(d) => write!(f, "used in the last {d} days"),
            Self::HoldsRuns(path) => write!(f, "holds runs: review them from {path}"),
            Self::UnreadableStartRecord(reason) => write!(f, "unreadable start record: {reason}"),
            Self::UnreadableVerdict(reason) => write!(f, "unreadable verdict: {reason}"),
            Self::UnreadableChildState(reason) => write!(f, "unreadable child state: {reason}"),
            Self::Custom(s) => write!(f, "{s}"),
        }
    }
}

fn read_verdict_file(path: &Path) -> Result<Option<String>, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let value: serde_json::Value =
        serde_json::from_str(&content).map_err(|err| format!("{}: {err}", path.display()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{}: not a JSON object", path.display()))?;
    match obj.get("verdict") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => Ok(Some(s.clone())),
        Some(serde_json::Value::String(_)) => {
            Err(format!("{}: empty verdict field", path.display()))
        }
        Some(_) => Err(format!("{}: verdict field is not a string", path.display())),
        None => Err(format!("{}: missing verdict field", path.display())),
    }
}

fn read_child_summary_verified(path: &Path) -> Result<bool, String> {
    let content = match std::fs::read_to_string(path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    let value: serde_json::Value =
        serde_json::from_str(&content).map_err(|err| format!("{}: {err}", path.display()))?;
    let obj = value
        .as_object()
        .ok_or_else(|| format!("{}: not a JSON object", path.display()))?;
    match obj.get("outcome") {
        Some(serde_json::Value::String(s)) => Ok(s == "verified"),
        Some(_) => Err(format!("{}: outcome field is not a string", path.display())),
        None => Err(format!("{}: missing outcome field", path.display())),
    }
}

fn dir_size_and_newest_file_mtime(path: &Path) -> (u64, Option<std::time::SystemTime>) {
    let mut total = 0u64;
    let mut newest: Option<std::time::SystemTime> = None;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return (0, None);
    };
    if meta.file_type().is_symlink() {
        return (0, None);
    }
    if meta.is_file() {
        return (meta.len(), meta.modified().ok());
    }
    if meta.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return (0, None);
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            } else if ft.is_dir() {
                let (sub_size, sub_mtime) = dir_size_and_newest_file_mtime(&entry.path());
                total += sub_size;
                if let Some(t) = sub_mtime {
                    if newest.is_none_or(|cur| t > cur) {
                        newest = Some(t);
                    }
                }
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total += m.len();
                    if let Ok(t) = m.modified() {
                        if newest.is_none_or(|cur| t > cur) {
                            newest = Some(t);
                        }
                    }
                }
            }
        }
    }
    (total, newest)
}

/// Recursively computes directory size in bytes without following symlinks.
pub fn dir_size(path: &Path) -> u64 {
    let mut total = 0;
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if meta.file_type().is_symlink() {
        return 0;
    }
    if meta.is_file() {
        return meta.len();
    }
    if meta.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return 0;
        };
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() {
                continue;
            } else if ft.is_dir() {
                total += dir_size(&entry.path());
            } else if ft.is_file() {
                if let Ok(m) = entry.metadata() {
                    total += m.len();
                }
            }
        }
    }
    total
}

/// Formats byte count into human-readable representation: e.g. "812 MB", "12.3 GB".
pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    let (val, unit) = if b >= GB {
        (b / GB, "GB")
    } else if b >= MB {
        (b / MB, "MB")
    } else if b >= KB {
        (b / KB, "KB")
    } else {
        return format!("{bytes} B");
    };

    let s = if val >= 100.0 {
        format!("{val:.0}")
    } else {
        let formatted = format!("{val:.1}");
        formatted
            .strip_suffix(".0")
            .unwrap_or(&formatted)
            .to_string()
    };
    format!("{s} {unit}")
}

/// Checks whether a process with the given PID is alive.
pub fn is_pid_alive(pid: i64) -> bool {
    if pid <= 0 {
        return false;
    }
    let ret = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if ret == 0 {
        true
    } else {
        std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
    }
}

fn read_pid_field(start: &serde_json::Value, field: &str) -> Result<Option<i64>, String> {
    match start.get(field) {
        None => Ok(None),
        Some(v) => v
            .as_i64()
            .map(Some)
            .ok_or_else(|| format!("start record field \"{field}\" is not an integer")),
    }
}

pub fn run_process_alive(start: &serde_json::Value) -> Result<bool, String> {
    let pid = read_pid_field(start, "pid")?;
    let dispatch_pid = read_pid_field(start, "dispatch_pid")?;
    if pid.is_none() && dispatch_pid.is_none() {
        return Err("start record has neither \"pid\" nor \"dispatch_pid\"".to_string());
    }
    Ok(pid.is_some_and(is_pid_alive) || dispatch_pid.is_some_and(is_pid_alive))
}

/// Finds the root repository (resolving the main checkout if inside a linked worktree).
pub fn find_repo_root() -> Result<PathBuf, String> {
    let out = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .output()
        .map_err(|e| format!("git not found: {e}"))?;
    if !out.status.success() {
        return Err("not a git repository".to_string());
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let (Some(toplevel), Some(git_dir), Some(common_dir)) =
        (lines.next(), lines.next(), lines.next())
    else {
        return Err("not a git repository".to_string());
    };
    let root = PathBuf::from(toplevel.trim());
    let git_dir = git_dir.trim();
    let common_dir = common_dir.trim();
    if git_dir != common_dir {
        let common = PathBuf::from(common_dir);
        let main = (|| -> Option<PathBuf> {
            if common.file_name()? != ".git" {
                return None;
            }
            let parent = common.parent()?;
            let parent_canon = parent.canonicalize().ok()?;
            let root_canon = root.canonicalize().ok()?;
            if parent_canon == root_canon {
                return None;
            }
            Some(parent.to_path_buf())
        })();
        main.ok_or_else(|| {
            format!(
                "cannot find main checkout for linked worktree {}",
                root.display()
            )
        })
    } else {
        Ok(root)
    }
}

/// Checks whether a run is a research run from its start file in `records_dir`.
pub fn is_research_in(records_dir: &Path, id: &str) -> bool {
    let start_path = records_dir.join(format!("{id}.start.json"));
    if let Ok(s) = std::fs::read_to_string(&start_path) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&s) {
            return val
                .get("research")
                .and_then(|r| r.as_bool())
                .unwrap_or(false);
        }
    }
    false
}

/// Checks whether a run is a research run from its start file.
pub fn is_research(root: &Path, id: &str) -> bool {
    is_research_in(&root.join(".wt"), id)
}

/// Checks whether a worktree has uncommitted changes via `git status --porcelain`.
pub fn has_uncommitted_changes(wt_path: &Path) -> bool {
    let out = std::process::Command::new("git")
        .args([
            "-C",
            wt_path.to_str().unwrap_or(""),
            "status",
            "--porcelain",
        ])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            !o.stdout.is_empty() && !String::from_utf8_lossy(&o.stdout).trim().is_empty()
        }
        _ => true,
    }
}

fn git_tree_sha(root: &Path, ref_name: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", &format!("{ref_name}^{{tree}}")])
        .current_dir(root)
        .output()
        .ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

fn is_cherry_merged_into_target(root: &Path, commit_sha: &str, target: &str) -> bool {
    let cherry_out = std::process::Command::new("git")
        .args(["cherry", target, commit_sha])
        .current_dir(root)
        .output();
    if let Ok(o) = cherry_out {
        if o.status.success() {
            let s = String::from_utf8_lossy(&o.stdout);
            let lines: Vec<&str> = s
                .lines()
                .map(|l| l.trim())
                .filter(|l| !l.is_empty())
                .collect();
            if !lines.is_empty() && lines.iter().all(|l| l.starts_with('-')) {
                return true;
            }
        }
    }
    false
}

fn is_merge_tree_merged_into_target(
    root: &Path,
    commit_sha: &str,
    target: &str,
    target_tree: Option<&str>,
) -> bool {
    let target_tree_sha = match target_tree {
        Some(t) => Some(t.to_string()),
        None => git_tree_sha(root, target),
    };
    if let Some(target_tree_sha) = target_tree_sha {
        let merge_tree_out = std::process::Command::new("git")
            .args(["merge-tree", "--write-tree", target, commit_sha])
            .current_dir(root)
            .output();
        if let Ok(mt_o) = merge_tree_out {
            if mt_o.status.success() {
                let mt_stdout = String::from_utf8_lossy(&mt_o.stdout);
                if let Some(first_line) = mt_stdout.lines().next() {
                    if first_line.trim() == target_tree_sha {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn parse_started_at(val: &serde_json::Value) -> Option<u64> {
    let s = val.get("started_at")?;
    if let Some(n) = s.as_u64() {
        Some(n)
    } else if let Some(n) = s.as_i64() {
        if n >= 0 {
            Some(n as u64)
        } else {
            None
        }
    } else if let Some(f) = s.as_f64() {
        if f >= 0.0 {
            Some(f as u64)
        } else {
            None
        }
    } else if let Some(st) = s.as_str() {
        st.parse::<u64>().ok()
    } else {
        None
    }
}

fn check_history_merged_with_base(
    root: &Path,
    tip_sha: &str,
    target: &str,
    merge_base: &str,
    started_at: Option<&serde_json::Value>,
) -> bool {
    let diff_out = std::process::Command::new("git")
        .args(["diff", "--name-only", merge_base, tip_sha])
        .current_dir(root)
        .output();
    let Ok(diff_o) = diff_out else {
        return false;
    };
    if !diff_o.status.success() {
        return false;
    }
    let files: Vec<String> = String::from_utf8_lossy(&diff_o.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    if files.is_empty() {
        return false;
    }

    let since_arg = started_at
        .and_then(|v| {
            if let Some(n) = v.as_i64() {
                if n >= 100_000_000 {
                    Some(format!("--since={n}"))
                } else {
                    Some("--since=1970-01-01T00:00:00Z".to_string())
                }
            } else if let Some(n) = v.as_u64() {
                if n >= 100_000_000 {
                    Some(format!("--since={n}"))
                } else {
                    Some("--since=1970-01-01T00:00:00Z".to_string())
                }
            } else {
                v.as_str().map(|s| format!("--since={s}"))
            }
        })
        .unwrap_or_else(|| "--since=1970-01-01T00:00:00Z".to_string());

    let mut cmd = std::process::Command::new("git");
    cmd.args([
        "rev-list",
        "--first-parent",
        &since_arg,
        "-n",
        "20",
        target,
        "--",
    ]);
    for f in &files {
        cmd.arg(f);
    }
    cmd.current_dir(root);
    let Ok(rev_o) = cmd.output() else {
        return false;
    };
    if !rev_o.status.success() {
        return false;
    }

    let commits: Vec<String> = String::from_utf8_lossy(&rev_o.stdout)
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();

    for c in commits {
        let mt_out = std::process::Command::new("git")
            .args(["merge-tree", "--write-tree", &c, tip_sha])
            .current_dir(root)
            .output();
        let Ok(mt_o) = mt_out else {
            continue;
        };
        if !mt_o.status.success() {
            continue;
        }
        let mt_stdout = String::from_utf8_lossy(&mt_o.stdout);
        let Some(first_line) = mt_stdout.lines().next() else {
            continue;
        };
        let mt_tree = first_line.trim();

        if let Some(c_tree) = git_tree_sha(root, &c) {
            if mt_tree == c_tree {
                return true;
            }
        }
    }

    false
}

/// Reads `.wt/<id>.start.json` from disk now.
///
/// A missing file is `Ok(None)`. A read error, or content that is not a JSON object
/// (including an empty or half-written file), is an error naming the path and the reason.
pub fn read_start_record(root: &Path, id: &str) -> Result<Option<serde_json::Value>, String> {
    let path = root.join(".wt").join(format!("{id}.start.json"));
    let content = match std::fs::read_to_string(&path) {
        Ok(content) => content,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("{}: {err}", path.display())),
    };
    match serde_json::from_str::<serde_json::Value>(&content) {
        Ok(value) if value.is_object() => Ok(Some(value)),
        Ok(_) => Err(format!("{}: not a JSON object", path.display())),
        Err(err) => Err(format!("{}: {err}", path.display())),
    }
}

#[derive(Debug, Clone)]
pub struct RefEntry {
    pub objectname: String,
    pub symref: Option<String>,
    pub tree: Option<String>,
}

fn load_refs(root: &Path) -> (HashMap<String, RefEntry>, bool) {
    let mut refs = HashMap::new();
    let out = std::process::Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname)%09%(objectname)%09%(symref)%09%(tree)",
            "refs/heads",
            "refs/remotes/origin",
        ])
        .current_dir(root)
        .output();
    let Ok(o) = out else {
        return (refs, false);
    };
    if !o.status.success() {
        return (refs, false);
    }
    for line in String::from_utf8_lossy(&o.stdout).lines() {
        let mut cols = line.split('\t');
        let Some(refname) = cols.next() else {
            continue;
        };
        let Some(objectname) = cols.next() else {
            continue;
        };
        let symref = cols.next().unwrap_or("");
        let tree = cols.next().unwrap_or("");
        if refname.is_empty() || objectname.is_empty() {
            continue;
        }
        refs.insert(
            refname.to_string(),
            RefEntry {
                objectname: objectname.to_string(),
                symref: if symref.is_empty() {
                    None
                } else {
                    Some(symref.to_string())
                },
                tree: if tree.is_empty() {
                    None
                } else {
                    Some(tree.to_string())
                },
            },
        );
    }
    (refs, true)
}

fn lookup_ref<'b>(
    refs: &'b HashMap<String, RefEntry>,
    name: &str,
) -> Option<(&'b str, &'b RefEntry)> {
    if name.starts_with("refs/") {
        return refs.get_key_value(name).map(|(k, v)| (k.as_str(), v));
    }
    let head_key = format!("refs/heads/{name}");
    if let Some((k, v)) = refs.get_key_value(&head_key) {
        return Some((k.as_str(), v));
    }
    let remote_key = format!("refs/remotes/{name}");
    if let Some((k, v)) = refs.get_key_value(&remote_key) {
        return Some((k.as_str(), v));
    }
    None
}

fn find_default_branch_from_refs(refs: &HashMap<String, RefEntry>) -> String {
    if let Some(head_entry) = refs.get("refs/remotes/origin/HEAD") {
        if let Some(ref symref) = head_entry.symref {
            let target = symref.strip_prefix("refs/remotes/").unwrap_or(symref);
            let branch_name = target.strip_prefix("origin/").unwrap_or(target);
            if refs.contains_key(&format!("refs/heads/{branch_name}")) {
                return branch_name.to_string();
            }
            if refs.contains_key(symref) || refs.contains_key(&format!("refs/remotes/{target}")) {
                return target.to_string();
            }
            return branch_name.to_string();
        }
    }
    if refs.contains_key("refs/heads/main") {
        return "main".to_string();
    }
    if refs.contains_key("refs/heads/master") {
        return "master".to_string();
    }
    "main".to_string()
}

/// Context for cleaning a repository, caching metadata to avoid redundant git calls and disk reads.
pub struct CleanContext<'a> {
    pub root: &'a Path,
    pub start_files: HashMap<String, serde_json::Value>,
    pub all_run_ids: Vec<String>,
    pub refs: HashMap<String, RefEntry>,
    pub refs_loaded: bool,
    pub wip_branch_tips: HashMap<String, String>,
    pub default_branch: String,
    pub origin_default: Option<String>,
    pub default_tree: Option<String>,
    pub origin_default_tree: Option<String>,
    pub wip_contains_cache: HashMap<String, Vec<String>>,
    pub merged_cache: HashMap<String, Option<RemovalReason>>,
    pub branch_contains_calls: usize,
    pub cherry_pick_set: Option<HashSet<String>>,
    pub rev_list_cache: HashMap<String, Vec<String>>,
    pub ancestor_cache: HashMap<(String, String), bool>,
    pub contains_target: HashSet<(String, String)>,
    pub merge_base_cache: HashMap<(String, String), Option<String>>,
    pub cherry_cache: HashMap<(String, String), bool>,
    pub merge_tree_cache: HashMap<(String, String), bool>,
}

impl<'a> CleanContext<'a> {
    pub fn new(root: &'a Path) -> Self {
        Self::new_inner(root, true)
    }

    /// Creates a `CleanContext` without scanning `.wt/*.start.json`, for commit/branch merge checks.
    pub fn new_for_merge_check(root: &'a Path) -> Self {
        Self::new_inner(root, false)
    }

    fn new_inner(root: &'a Path, load_start_files: bool) -> Self {
        let mut start_files = HashMap::new();
        let mut all_run_ids = Vec::new();
        if load_start_files {
            let wt_dir = root.join(".wt");
            if let Ok(entries) = std::fs::read_dir(&wt_dir) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    if let Some(id) = name.strip_suffix(".start.json") {
                        all_run_ids.push(id.to_string());
                        if let Ok(content) = std::fs::read_to_string(entry.path()) {
                            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&content) {
                                start_files.insert(id.to_string(), val);
                            }
                        }
                    }
                }
            }
            all_run_ids.sort();
        }

        let (refs, refs_loaded) = load_refs(root);

        let mut wip_branch_tips = HashMap::new();
        for (refname, entry) in &refs {
            if let Some(short) = refname.strip_prefix("refs/heads/") {
                if short.starts_with("wip/") {
                    wip_branch_tips.insert(short.to_string(), entry.objectname.clone());
                }
            }
        }

        let default_branch = if refs_loaded {
            find_default_branch_from_refs(&refs)
        } else {
            find_default_branch(root)
        };
        let name = default_branch
            .strip_prefix("origin/")
            .unwrap_or(&default_branch);
        let remote = format!("origin/{name}");
        let origin_default = if remote != default_branch
            && if refs_loaded {
                refs.contains_key(&format!("refs/remotes/{remote}"))
            } else {
                git_ok(root, &["rev-parse", "--verify", "--quiet", &remote])
            } {
            Some(remote)
        } else {
            None
        };

        let default_tree = if refs_loaded {
            lookup_ref(&refs, &default_branch).and_then(|(_, e)| e.tree.clone())
        } else {
            git_tree_sha(root, &default_branch)
        };
        let origin_default_tree = origin_default.as_deref().and_then(|r| {
            if refs_loaded {
                lookup_ref(&refs, r).and_then(|(_, e)| e.tree.clone())
            } else {
                git_tree_sha(root, r)
            }
        });

        let mut ancestor_cache = HashMap::new();
        let mut contains_target = HashSet::new();

        if refs_loaded {
            let mut default_targets: Vec<String> = Vec::new();
            if lookup_ref(&refs, &default_branch).is_some() {
                default_targets.push(default_branch.clone());
            }
            if let Some(ref origin_def) = origin_default {
                if lookup_ref(&refs, origin_def).is_some() {
                    default_targets.push(origin_def.clone());
                }
            }

            let mut seen_target_shas = HashSet::new();
            for target in &default_targets {
                let Some((_, target_entry)) = lookup_ref(&refs, target) else {
                    continue;
                };
                let target_sha = target_entry.objectname.clone();
                if !seen_target_shas.insert(target_sha.clone()) {
                    continue;
                }

                let merged_out = std::process::Command::new("git")
                    .args([
                        "for-each-ref",
                        &format!("--merged={target}"),
                        "--format=%(refname:short)",
                        "refs/heads",
                    ])
                    .current_dir(root)
                    .output();
                if let Ok(o) = merged_out {
                    if o.status.success() {
                        let merged_set: HashSet<String> = String::from_utf8_lossy(&o.stdout)
                            .lines()
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty())
                            .collect();
                        for (refname, entry) in &refs {
                            if let Some(short) = refname.strip_prefix("refs/heads/") {
                                ancestor_cache.insert(
                                    (entry.objectname.clone(), target_sha.clone()),
                                    merged_set.contains(short),
                                );
                            }
                        }
                    }
                }

                let contains_out = std::process::Command::new("git")
                    .args([
                        "for-each-ref",
                        &format!("--contains={target}"),
                        "--format=%(refname:short)",
                        "refs/heads",
                    ])
                    .current_dir(root)
                    .output();
                if let Ok(o) = contains_out {
                    if o.status.success() {
                        for line in String::from_utf8_lossy(&o.stdout).lines() {
                            let short = line.trim();
                            if short.is_empty() {
                                continue;
                            }
                            if let Some(entry) = refs.get(&format!("refs/heads/{short}")) {
                                contains_target
                                    .insert((entry.objectname.clone(), target_sha.clone()));
                            }
                        }
                    }
                }
            }
        }

        Self {
            root,
            start_files,
            all_run_ids,
            refs,
            refs_loaded,
            wip_branch_tips,
            default_branch,
            origin_default,
            default_tree,
            origin_default_tree,
            wip_contains_cache: HashMap::new(),
            merged_cache: HashMap::new(),
            branch_contains_calls: 0,
            cherry_pick_set: None,
            rev_list_cache: HashMap::new(),
            ancestor_cache,
            contains_target,
            merge_base_cache: HashMap::new(),
            cherry_cache: HashMap::new(),
            merge_tree_cache: HashMap::new(),
        }
    }

    pub fn remove_branch(&mut self, branch_name: &str) {
        self.wip_branch_tips.remove(branch_name);
        self.refs.remove(&format!("refs/heads/{branch_name}"));
    }

    pub fn tree_sha(&self, ref_name: &str) -> Option<String> {
        if let Some((_, entry)) = lookup_ref(&self.refs, ref_name) {
            if entry.tree.is_some() {
                return entry.tree.clone();
            }
        }
        if self.refs_loaded
            && (ref_name.starts_with("refs/heads/") || ref_name.starts_with("refs/remotes/origin/"))
        {
            return None;
        }
        git_tree_sha(self.root, ref_name)
    }

    fn ref_exists(&self, refname: &str) -> bool {
        if lookup_ref(&self.refs, refname).is_some() {
            return true;
        }
        if self.refs_loaded
            && (refname.starts_with("refs/heads/") || refname.starts_with("refs/remotes/origin/"))
        {
            return false;
        }
        git_ok(self.root, &["rev-parse", "--verify", "--quiet", refname])
    }

    fn resolve_base_targets(&self, base: &str) -> Option<(String, Vec<String>)> {
        resolve_base_targets_with(base, |cand| self.ref_exists(cand))
    }

    fn target_key(&self, target: &str) -> String {
        lookup_ref(&self.refs, target)
            .map(|(_, e)| e.objectname.clone())
            .unwrap_or_else(|| target.to_string())
    }

    fn target_is_ancestor_of(&self, target: &str, commit_sha: &str) -> bool {
        let key = (commit_sha.to_string(), self.target_key(target));
        self.contains_target.contains(&key)
    }

    fn merge_base(&mut self, target: &str, commit_sha: &str) -> Option<String> {
        let key = (self.target_key(target), commit_sha.to_string());
        if let Some(cached) = self.merge_base_cache.get(&key) {
            return cached.clone();
        }
        let mb_out = std::process::Command::new("git")
            .args(["merge-base", target, commit_sha])
            .current_dir(self.root)
            .output();
        let mb = match mb_out {
            Ok(o) if o.status.success() => {
                let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            }
            _ => None,
        };
        self.merge_base_cache.insert(key, mb.clone());
        mb
    }

    fn compute_cherry_pick_set(&self) -> HashSet<String> {
        let unremoved_ids = find_blyte_worktrees(self.root);
        let candidate_ids: &[String] = if unremoved_ids.is_empty() {
            &self.all_run_ids
        } else {
            &unremoved_ids
        };

        let mut min_started_at: Option<u64> = None;
        let mut all_valid = true;

        for id in candidate_ids {
            let start_val = self.start_files.get(id);
            let parsed = start_val.and_then(parse_started_at);
            match parsed {
                Some(ts) => {
                    min_started_at = Some(min_started_at.map_or(ts, |m| m.min(ts)));
                }
                None => {
                    all_valid = false;
                }
            }
        }

        let since_arg = if let (true, Some(min_ts)) = (all_valid, min_started_at) {
            if min_ts >= 86_400 + 100_000_000 {
                format!("--since={}", min_ts - 86_400)
            } else {
                "--since=1970-01-01T00:00:00Z".to_string()
            }
        } else {
            "--since=1970-01-01T00:00:00Z".to_string()
        };

        let mut targets = Vec::new();
        let mut seen = HashSet::new();

        if lookup_ref(&self.refs, &self.default_branch).is_some()
            || (!self.refs_loaded
                && git_ok(
                    self.root,
                    &["rev-parse", "--verify", "--quiet", &self.default_branch],
                ))
        {
            let key = lookup_ref(&self.refs, &self.default_branch)
                .map(|(k, _)| k.to_string())
                .unwrap_or_else(|| self.default_branch.clone());
            if seen.insert(key) {
                targets.push(self.default_branch.clone());
            }
        }

        if let Some(ref origin_def) = self.origin_default {
            if lookup_ref(&self.refs, origin_def).is_some()
                || (!self.refs_loaded
                    && git_ok(self.root, &["rev-parse", "--verify", "--quiet", origin_def]))
            {
                let key = lookup_ref(&self.refs, origin_def)
                    .map(|(k, _)| k.to_string())
                    .unwrap_or_else(|| origin_def.clone());
                if seen.insert(key) {
                    targets.push(origin_def.clone());
                }
            }
        }

        for id in &self.all_run_ids {
            if let Some(base_str) = self
                .start_files
                .get(id)
                .and_then(|s| s.get("base"))
                .and_then(|b| b.as_str())
            {
                if let Some((_, base_targets)) = self.resolve_base_targets(base_str) {
                    for bt in base_targets {
                        let key = lookup_ref(&self.refs, &bt)
                            .map(|(k, _)| k.to_string())
                            .unwrap_or_else(|| bt.clone());
                        if seen.insert(key) {
                            targets.push(bt);
                        }
                    }
                }
            }
        }

        if targets.is_empty() {
            return HashSet::new();
        }

        let mut cmd = std::process::Command::new("git");
        cmd.args(["log", "--format=%B", &since_arg]);
        for t in &targets {
            cmd.arg(t);
        }
        cmd.current_dir(self.root);

        let mut set = HashSet::new();
        if let Ok(o) = cmd.output() {
            if o.status.success() {
                let text = String::from_utf8_lossy(&o.stdout);
                for line in text.lines() {
                    let trimmed = line.trim();
                    if let Some(rest) = trimmed.strip_prefix("(cherry picked from commit ") {
                        if let Some(sha) = rest.strip_suffix(')') {
                            let sha = sha.trim();
                            if is_commit_id(sha) {
                                set.insert(sha.to_lowercase());
                            }
                        }
                    }
                }
            }
        }

        set
    }

    pub fn get_cherry_pick_set(&mut self) -> &HashSet<String> {
        if self.cherry_pick_set.is_none() {
            let set = self.compute_cherry_pick_set();
            self.cherry_pick_set = Some(set);
        }
        self.cherry_pick_set.as_ref().unwrap()
    }

    fn is_ancestor_of_target(&mut self, commit_sha: &str, target: &str) -> bool {
        let key = (commit_sha.to_string(), self.target_key(target));
        if let Some(&cached) = self.ancestor_cache.get(&key) {
            return cached;
        }
        let is_anc = std::process::Command::new("git")
            .args(["merge-base", "--is-ancestor", commit_sha, target])
            .current_dir(self.root)
            .output()
            .map(|c| c.status.success())
            .unwrap_or(false);
        self.ancestor_cache.insert(key, is_anc);
        is_anc
    }

    fn is_ancestor_of_default(&mut self, commit_sha: &str) -> bool {
        let def = self.default_branch.clone();
        if self.is_ancestor_of_target(commit_sha, &def) {
            return true;
        }
        if let Some(origin_def) = self.origin_default.clone() {
            if self.is_ancestor_of_target(commit_sha, &origin_def) {
                return true;
            }
        }
        false
    }

    fn get_run_commits_against_default(&mut self, tip_sha: &str) -> Vec<String> {
        if let Some(cached) = self.rev_list_cache.get(tip_sha) {
            return cached.clone();
        }
        let out = std::process::Command::new("git")
            .args(["rev-list", &format!("{}..{}", self.default_branch, tip_sha)])
            .current_dir(self.root)
            .output();
        let commits: Vec<String> = match out {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                .lines()
                .map(|l| l.trim().to_lowercase())
                .filter(|l| !l.is_empty())
                .collect(),
            _ => Vec::new(),
        };
        self.rev_list_cache
            .insert(tip_sha.to_string(), commits.clone());
        commits
    }

    fn is_in_cherry_pick_record(&mut self, tip_sha: &str) -> bool {
        if self.get_cherry_pick_set().is_empty() {
            return false;
        }
        let commits = self.get_run_commits_against_default(tip_sha);
        if commits.is_empty() {
            return false;
        }
        let cherry_set = self.get_cherry_pick_set();
        commits.iter().all(|c| cherry_set.contains(c))
    }

    pub fn get_branch_tip(&self, branch_name: &str) -> Option<String> {
        if let Some(sha) = self.wip_branch_tips.get(branch_name) {
            return Some(sha.clone());
        }
        if let Some(entry) = self.refs.get(&format!("refs/heads/{branch_name}")) {
            return Some(entry.objectname.clone());
        }
        if self.refs_loaded {
            return None;
        }
        get_branch_tip(self.root, branch_name)
    }

    pub fn is_research_run(&self, id: &str) -> bool {
        self.start_files
            .get(id)
            .and_then(|v| v.get("research"))
            .and_then(|r| r.as_bool())
            .unwrap_or_else(|| is_research(self.root, id))
    }

    pub fn get_wip_branches_containing(&mut self, tip_sha: &str) -> Vec<String> {
        if let Some(cached) = self.wip_contains_cache.get(tip_sha) {
            return cached.clone();
        }

        self.branch_contains_calls += 1;

        let out = std::process::Command::new("git")
            .args([
                "branch",
                "--list",
                "--format=%(refname:short)",
                "wip/*",
                "--contains",
                tip_sha,
            ])
            .current_dir(self.root)
            .output();

        let mut branches = Vec::new();
        if let Ok(o) = out {
            if o.status.success() {
                for line in String::from_utf8_lossy(&o.stdout).lines() {
                    let trimmed = line.trim().trim_start_matches(['*', '+', ' ']).trim();
                    if !trimmed.is_empty() {
                        branches.push(trimmed.to_string());
                    }
                }
            }
        }
        self.wip_contains_cache
            .insert(tip_sha.to_string(), branches.clone());
        branches
    }

    pub fn get_children_of(&mut self, id: &str, tip_sha: &str) -> Vec<String> {
        let mut children = Vec::new();
        let mut seen = HashSet::new();

        for (candidate_id, start_val) in &self.start_files {
            if candidate_id == id {
                continue;
            }
            if let Some(base_str) = start_val.get("base").and_then(|v| v.as_str()) {
                let base_str = base_str.trim().trim_end_matches('/');
                let target1 = format!("wip/{id}");
                let target2 = format!("refs/heads/wip/{id}");
                if (base_str == target1 || base_str == target2) && seen.insert(candidate_id.clone())
                {
                    children.push(candidate_id.clone());
                }
            }
        }

        let has_other_without_base = self.start_files.iter().any(|(candidate_id, val)| {
            candidate_id != id && val.get("base").is_none_or(|b| b.is_null())
        });

        if !tip_sha.is_empty() && has_other_without_base {
            let tip_sha_owned = tip_sha.to_string();
            let containing_branches = self.get_wip_branches_containing(&tip_sha_owned);
            for b in containing_branches {
                let clean_b = b.strip_prefix("refs/heads/").unwrap_or(&b);
                if let Some(candidate_id) = clean_b.strip_prefix("wip/") {
                    if candidate_id == id {
                        continue;
                    }
                    if !self.start_files.contains_key(candidate_id) {
                        continue;
                    }
                    let has_base = self
                        .start_files
                        .get(candidate_id)
                        .and_then(|val| val.get("base"))
                        .is_some_and(|b| !b.is_null());
                    if !has_base && seen.insert(candidate_id.to_string()) {
                        children.push(candidate_id.to_string());
                    }
                }
            }
        }

        children.sort();
        children
    }

    pub fn is_child_run_merged(
        &mut self,
        child: &str,
        visited: &mut HashSet<String>,
    ) -> Result<bool, String> {
        if self.is_research_run(child) {
            return Ok(false);
        }

        let branch_name = format!("wip/{child}");
        let tip = self.get_branch_tip(&branch_name);

        if tip.is_none() {
            let verdict_path = self.root.join(".wt").join(format!("{child}.verdict.json"));
            let (has_accepted_verdict, is_redone) = match read_verdict_file(&verdict_path)? {
                Some(v) => (v == "accepted" || v == "fixed", v == "redone"),
                None => (false, false),
            };

            if is_redone {
                return Ok(false);
            }

            let summary_path = self.root.join(".wt").join(format!("{child}.json"));
            let is_verified = read_child_summary_verified(&summary_path)?;

            let wt_gone = !self.root.join(".wt").join(child).is_dir();

            return Ok(has_accepted_verdict || (is_verified && wt_gone));
        }

        Ok(self.check_run_merged_internal(child, visited)?.is_some())
    }

    pub fn check_run_merged(&mut self, id: &str) -> Result<Option<RemovalReason>, String> {
        let mut visited = HashSet::new();
        self.check_run_merged_internal(id, &mut visited)
    }

    fn check_run_merged_internal(
        &mut self,
        id: &str,
        visited: &mut HashSet<String>,
    ) -> Result<Option<RemovalReason>, String> {
        if visited.contains(id) {
            return Ok(None);
        }

        if let Some(cached) = self.merged_cache.get(id) {
            return Ok(cached.clone());
        }

        visited.insert(id.to_string());

        let branch_name = format!("wip/{id}");
        let tip_sha = self.get_branch_tip(&branch_name);

        let result = self.decide_run_merged(id, tip_sha.as_deref(), visited);

        visited.remove(id);

        if let Ok(ref val) = result {
            self.merged_cache.insert(id.to_string(), val.clone());
        }
        result
    }

    fn check_history_merged(
        &mut self,
        tip_sha: &str,
        target: &str,
        started_at: Option<&serde_json::Value>,
    ) -> bool {
        if self.target_is_ancestor_of(target, tip_sha) {
            return false;
        }
        let Some(merge_base) = self.merge_base(target, tip_sha) else {
            return false;
        };
        check_history_merged_with_base(self.root, tip_sha, target, &merge_base, started_at)
    }

    fn is_squash_merged_into_target(&mut self, commit_sha: &str, target: &str) -> bool {
        if self.target_is_ancestor_of(target, commit_sha) {
            return false;
        }
        let Some(merge_base) = self.merge_base(target, commit_sha) else {
            return false;
        };
        is_squash_merged_with_base(self.root, commit_sha, target, &merge_base)
    }

    fn is_cherry_merged_into_target(&mut self, commit_sha: &str, target: &str) -> bool {
        let key = (commit_sha.to_string(), self.target_key(target));
        if let Some(&cached) = self.cherry_cache.get(&key) {
            return cached;
        }
        let merged = is_cherry_merged_into_target(self.root, commit_sha, target);
        self.cherry_cache.insert(key, merged);
        merged
    }

    fn is_merge_tree_merged_into_target(
        &mut self,
        commit_sha: &str,
        target: &str,
        target_tree: Option<&str>,
    ) -> bool {
        let key = (commit_sha.to_string(), self.target_key(target));
        if let Some(&cached) = self.merge_tree_cache.get(&key) {
            return cached;
        }
        let resolved_tree = match target_tree {
            Some(t) => Some(t.to_string()),
            None => self.tree_sha(target),
        };
        let merged = match resolved_tree.as_deref() {
            Some(tree) => {
                is_merge_tree_merged_into_target(self.root, commit_sha, target, Some(tree))
            }
            None => false,
        };
        self.merge_tree_cache.insert(key, merged);
        merged
    }

    fn merged_into_kind(&mut self, commit_sha: &str, target: &str) -> Option<&'static str> {
        if self.is_ancestor_of_target(commit_sha, target) {
            return Some("ancestor");
        }
        if self.is_cherry_merged_into_target(commit_sha, target) {
            return Some("cherry-pick");
        }
        if self.is_merge_tree_merged_into_target(commit_sha, target, None) {
            return Some("squash");
        }
        if self.is_squash_merged_into_target(commit_sha, target) {
            return Some("squash");
        }
        None
    }

    fn merged_into(&mut self, commit_sha: &str, target: &str) -> bool {
        self.merged_into_kind(commit_sha, target).is_some()
    }

    pub fn is_commit_merged_kind(&mut self, commit_sha: &str) -> Option<&'static str> {
        let def = self.default_branch.clone();
        if let Some(kind) = self.merged_into_kind(commit_sha, &def) {
            return Some(kind);
        }
        if let Some(origin_def) = self.origin_default.clone() {
            if let Some(kind) = self.merged_into_kind(commit_sha, &origin_def) {
                return Some(kind);
            }
        }
        None
    }

    pub fn is_commit_merged_with_targets(
        &mut self,
        commit_sha: &str,
        extra_targets: &[&str],
    ) -> bool {
        let def = self.default_branch.clone();
        if self.merged_into(commit_sha, &def) {
            return true;
        }
        if let Some(origin_def) = self.origin_default.clone() {
            if self.merged_into(commit_sha, &origin_def) {
                return true;
            }
        }
        for &extra in extra_targets {
            if self.ref_exists(extra) && self.merged_into(commit_sha, extra) {
                return true;
            }
        }
        false
    }

    pub fn is_commit_merged(&mut self, commit_sha: &str) -> bool {
        self.is_commit_merged_with_targets(commit_sha, &[])
    }

    pub fn is_branch_merged_with_targets(
        &mut self,
        branch_name: &str,
        extra_targets: &[&str],
    ) -> bool {
        let Some(tip) = self.get_branch_tip(branch_name) else {
            return false;
        };
        self.is_commit_merged_with_targets(&tip, extra_targets)
    }

    pub fn is_branch_merged_checked(&mut self, branch_name: &str) -> Result<bool, String> {
        if let Some(id) = branch_name.strip_prefix("wip/") {
            Ok(self.check_run_merged(id)?.is_some())
        } else {
            Ok(self.is_branch_merged_with_targets(branch_name, &[]))
        }
    }

    pub fn is_branch_merged(&mut self, branch_name: &str) -> bool {
        match self.is_branch_merged_checked(branch_name) {
            Ok(merged) => merged,
            Err(err) => {
                eprintln!("error: {err}");
                false
            }
        }
    }

    fn decide_run_merged(
        &mut self,
        id: &str,
        tip_sha: Option<&str>,
        visited: &mut HashSet<String>,
    ) -> Result<Option<RemovalReason>, String> {
        let base_opt = self.start_files.get(id).and_then(|s| {
            s.get("base")
                .and_then(|b| b.as_str())
                .map(|b| b.to_string())
        });
        let base_targets = base_opt
            .as_deref()
            .and_then(|b| self.resolve_base_targets(b));
        let started_at = self
            .start_files
            .get(id)
            .and_then(|s| s.get("started_at"))
            .cloned();

        if let Some(tip_sha) = tip_sha {
            if self.is_ancestor_of_default(tip_sha) {
                return Ok(Some(RemovalReason::Merged));
            }

            if self.is_in_cherry_pick_record(tip_sha) {
                return Ok(Some(RemovalReason::Merged));
            }

            if let Some((ref display_name, ref targets)) = base_targets {
                for target in targets {
                    if self.is_ancestor_of_target(tip_sha, target) {
                        return Ok(Some(RemovalReason::MergedInto(display_name.clone())));
                    }
                    if self.is_cherry_merged_into_target(tip_sha, target) {
                        return Ok(Some(RemovalReason::MergedInto(display_name.clone())));
                    }
                    if self.is_merge_tree_merged_into_target(tip_sha, target, None) {
                        return Ok(Some(RemovalReason::MergedInto(display_name.clone())));
                    }
                }
            }
        }

        let children = self.get_children_of(id, tip_sha.unwrap_or(""));
        for child in children {
            if visited.contains(&child) {
                continue;
            }
            if self.is_child_run_merged(&child, visited)? {
                return Ok(Some(RemovalReason::MergedThrough(child)));
            }
        }

        if let Some(tip_sha) = tip_sha {
            let def = self.default_branch.clone();
            if self.is_cherry_merged_into_target(tip_sha, &def) {
                return Ok(Some(RemovalReason::Merged));
            }
            if let Some(origin_def) = self.origin_default.clone() {
                if self.is_cherry_merged_into_target(tip_sha, &origin_def) {
                    return Ok(Some(RemovalReason::Merged));
                }
            }

            let def_tree = self.default_tree.clone();
            if self.is_merge_tree_merged_into_target(tip_sha, &def, def_tree.as_deref()) {
                return Ok(Some(RemovalReason::Merged));
            }
            if let Some(origin_def) = self.origin_default.clone() {
                let origin_tree = self.origin_default_tree.clone();
                if self.is_merge_tree_merged_into_target(
                    tip_sha,
                    &origin_def,
                    origin_tree.as_deref(),
                ) {
                    return Ok(Some(RemovalReason::Merged));
                }
            }

            if self.check_history_merged(tip_sha, &def, started_at.as_ref()) {
                return Ok(Some(RemovalReason::Merged));
            }
            if let Some(origin_def) = self.origin_default.clone() {
                if self.check_history_merged(tip_sha, &origin_def, started_at.as_ref()) {
                    return Ok(Some(RemovalReason::Merged));
                }
            }
            if let Some((ref display_name, ref targets)) = base_targets {
                for target in targets {
                    if self.check_history_merged(tip_sha, target, started_at.as_ref()) {
                        return Ok(Some(RemovalReason::MergedInto(display_name.clone())));
                    }
                }
            }

            if let Some(reason) = self.squash_merged_reason(tip_sha, &base_targets) {
                return Ok(Some(reason));
            }
        }

        Ok(None)
    }

    fn squash_merged_reason(
        &mut self,
        tip_sha: &str,
        base_targets: &Option<(String, Vec<String>)>,
    ) -> Option<RemovalReason> {
        let def = self.default_branch.clone();
        if self.is_squash_merged_into_target(tip_sha, &def) {
            return Some(RemovalReason::Merged);
        }
        if let Some(origin_def) = self.origin_default.clone() {
            if self.is_squash_merged_into_target(tip_sha, &origin_def) {
                return Some(RemovalReason::Merged);
            }
        }
        if let Some((ref display_name, ref targets)) = base_targets {
            for target in targets {
                if self.is_squash_merged_into_target(tip_sha, target) {
                    return Some(RemovalReason::MergedInto(display_name.clone()));
                }
            }
        }
        None
    }

    pub fn check_removable(
        &mut self,
        id: &str,
        older_than_days: u64,
    ) -> Result<RemovalReason, KeptReason> {
        let wt_dir = self.root.join(".wt");
        let summary_path = wt_dir.join(format!("{id}.json"));
        let verdict_path = wt_dir.join(format!("{id}.verdict.json"));
        let report_path = wt_dir.join(format!("{id}.report.md"));

        match read_start_record(self.root, id) {
            Err(reason) => return Err(KeptReason::UnreadableStartRecord(reason)),
            Ok(Some(value)) => {
                self.start_files.insert(id.to_string(), value);
            }
            Ok(None) => {
                self.start_files.remove(id);
            }
        }
        let start_json = self.start_files.get(id);
        let summary_exists = summary_path.is_file();

        // Check if run is finished: no live process (pid not running) or a summary from this run exists.
        if let Some(start) = start_json {
            let alive = match run_process_alive(start) {
                Ok(alive) => alive,
                Err(err) => {
                    let start_path = wt_dir.join(format!("{id}.start.json"));
                    return Err(KeptReason::UnreadableStartRecord(format!(
                        "{}: {err}",
                        start_path.display()
                    )));
                }
            };
            if alive {
                if !summary_exists {
                    return Err(KeptReason::Running);
                }
                let Some(started_at) = parse_started_at(start) else {
                    return Err(KeptReason::Running);
                };
                let summary_mtime = std::fs::metadata(&summary_path)
                    .ok()
                    .and_then(|m| m.modified().ok())
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|d| d.as_secs());
                if summary_mtime.is_none_or(|mtime| mtime < started_at) {
                    return Err(KeptReason::Running);
                }
            }
        }

        let is_res = self.is_research_run(id);

        // Rule 2: Discarded (the verdict is redone, or the outcome is no_changes)
        let verdict_str = match read_verdict_file(&verdict_path) {
            Ok(Some(v)) => v,
            Ok(None) => String::new(),
            Err(err) => return Err(KeptReason::UnreadableVerdict(err)),
        };

        if verdict_str == "redone" || verdict_str == "dismissed" {
            return Ok(RemovalReason::Verdict(verdict_str));
        }

        if summary_exists {
            if let Ok(summary_str) = std::fs::read_to_string(&summary_path) {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(&summary_str) {
                    if val.get("outcome").and_then(|o| o.as_str()) == Some("no_changes") {
                        return Ok(RemovalReason::NoChanges);
                    }
                }
            }
        }

        // Rule 3: Research run and its report was copied out (.wt/<id>.report.md exists)
        if is_res && report_path.is_file() {
            return Ok(RemovalReason::ResearchReport);
        }

        if is_res {
            let wt_report_path = wt_dir.join(id).join("report.md");
            if wt_report_path.is_file() && !report_path.is_file() {
                return Ok(RemovalReason::ResearchReportInWorktree);
            }
            if summary_exists {
                let outcome = std::fs::read_to_string(&summary_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .and_then(|v| {
                        v.get("outcome")
                            .and_then(|o| o.as_str())
                            .filter(|s| !s.is_empty())
                            .map(|s| s.to_string())
                    });
                return match outcome {
                    Some(outcome) => Ok(RemovalReason::ResearchEndedWithoutReport(outcome)),
                    None => Err(KeptReason::UnreadableSummary),
                };
            }
            let start_path = wt_dir.join(format!("{id}.start.json"));
            if let Ok(meta) = std::fs::metadata(&start_path) {
                if let Ok(mtime) = meta.modified() {
                    let age = std::time::SystemTime::now()
                        .duration_since(mtime)
                        .unwrap_or(std::time::Duration::ZERO);
                    if age >= std::time::Duration::from_secs(older_than_days.saturating_mul(86400))
                    {
                        return Ok(RemovalReason::ResearchStoppedWithoutSummary(
                            older_than_days,
                        ));
                    }
                }
            }
        }

        // Rule 1: Merged (its work is on the default branch or base branch or follow-up)
        if !is_res {
            match self.check_run_merged(id) {
                Ok(Some(reason)) => return Ok(reason),
                Ok(None) => {}
                Err(err) => return Err(KeptReason::UnreadableChildState(err)),
            }
        }

        // Rule 4: Finished more than older_than days ago, by the summary file's mtime
        if summary_exists {
            if let Ok(meta) = std::fs::metadata(&summary_path) {
                if let Ok(mtime) = meta.modified() {
                    let age = std::time::SystemTime::now()
                        .duration_since(mtime)
                        .unwrap_or(std::time::Duration::ZERO);
                    if age >= std::time::Duration::from_secs(older_than_days.saturating_mul(86400))
                    {
                        return Ok(RemovalReason::OlderThan(older_than_days));
                    }
                }
            }
        }

        // A verdict of accepted or fixed on its own no longer makes a worktree removable
        if !verdict_str.is_empty() {
            return Err(KeptReason::NotMergedYet);
        }

        if is_res {
            Err(KeptReason::NoReport)
        } else {
            Err(KeptReason::NoVerdict)
        }
    }
}

/// Identifies the default branch (origin/HEAD's target, else main, else master).
pub fn find_default_branch(root: &Path) -> String {
    let sym_out = std::process::Command::new("git")
        .args(["symbolic-ref", "--short", "refs/remotes/origin/HEAD"])
        .current_dir(root)
        .output();
    if let Ok(o) = sym_out {
        if o.status.success() {
            let target = String::from_utf8_lossy(&o.stdout);
            let target = target.trim();
            let branch_name = target.strip_prefix("origin/").unwrap_or(target);
            let local_check = std::process::Command::new("git")
                .args([
                    "rev-parse",
                    "--verify",
                    &format!("refs/heads/{branch_name}"),
                ])
                .current_dir(root)
                .output();
            if local_check.map(|c| c.status.success()).unwrap_or(false) {
                return branch_name.to_string();
            }
            let remote_check = std::process::Command::new("git")
                .args(["rev-parse", "--verify", target])
                .current_dir(root)
                .output();
            if remote_check.map(|c| c.status.success()).unwrap_or(false) {
                return target.to_string();
            }
            return branch_name.to_string();
        }
    }

    let main_check = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/main"])
        .current_dir(root)
        .output();
    if main_check.map(|c| c.status.success()).unwrap_or(false) {
        return "main".to_string();
    }

    let master_check = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/master"])
        .current_dir(root)
        .output();
    if master_check.map(|c| c.status.success()).unwrap_or(false) {
        return "master".to_string();
    }

    "main".to_string()
}

/// Determines if a string is a commit SHA (hex-only, length 7 to 64).
fn is_commit_id(s: &str) -> bool {
    (s.len() >= 7 && s.len() <= 64) && s.chars().all(|c| c.is_ascii_hexdigit())
}

fn resolve_base_targets_with<F>(base: &str, mut ref_exists: F) -> Option<(String, Vec<String>)>
where
    F: FnMut(&str) -> bool,
{
    let base = base.trim();
    if base.is_empty() {
        return None;
    }

    if base == "HEAD"
        || base.starts_with("HEAD~")
        || base.starts_with("HEAD^")
        || base.starts_with("HEAD@")
        || base.starts_with("HEAD:")
    {
        return None;
    }

    if base == "FETCH_HEAD" || base == "ORIG_HEAD" || base == "MERGE_HEAD" {
        return None;
    }

    if is_commit_id(base) {
        return None;
    }

    let clean = if let Some(stripped) = base.strip_prefix("refs/heads/") {
        stripped
    } else if let Some(stripped) = base.strip_prefix("refs/remotes/") {
        stripped
    } else {
        base
    };

    let is_wip = clean == "wip"
        || clean.starts_with("wip/")
        || clean == "origin/wip"
        || clean.starts_with("origin/wip/");
    if is_wip {
        return None;
    }

    let (display_name, candidates) = if let Some(without_origin) = clean.strip_prefix("origin/") {
        if without_origin.is_empty()
            || without_origin == "wip"
            || without_origin.starts_with("wip/")
            || without_origin == "HEAD"
            || without_origin.starts_with("HEAD~")
            || without_origin.starts_with("HEAD^")
            || is_commit_id(without_origin)
        {
            return None;
        }
        let cand1 = format!("refs/remotes/{clean}");
        let cand2 = format!("refs/heads/{without_origin}");
        (without_origin.to_string(), vec![cand1, cand2])
    } else {
        let cand1 = format!("refs/heads/{clean}");
        let cand2 = format!("refs/remotes/origin/{clean}");
        (clean.to_string(), vec![cand1, cand2])
    };

    let mut resolved = Vec::new();
    for cand in candidates {
        if ref_exists(&cand) {
            resolved.push(cand);
        }
    }

    if resolved.is_empty() {
        None
    } else {
        Some((display_name, resolved))
    }
}

/// Returns the commit SHA at the tip of `branch_name` if it exists.
pub fn get_branch_tip(root: &Path, branch_name: &str) -> Option<String> {
    let check = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--verify",
            &format!("refs/heads/{branch_name}"),
        ])
        .current_dir(root)
        .output()
        .ok()?;
    if !check.status.success() {
        return None;
    }

    let tip_out = std::process::Command::new("git")
        .args(["rev-parse", &format!("refs/heads/{branch_name}")])
        .current_dir(root)
        .output()
        .ok()?;
    if tip_out.status.success() {
        Some(String::from_utf8_lossy(&tip_out.stdout).trim().to_string())
    } else {
        None
    }
}

/// Checks whether a branch's work is on the default branch when any of:
/// - `git merge-base --is-ancestor <tip> <default>` succeeds;
/// - every commit `git cherry <default> <branch>` lists is marked `-`;
/// - merging it would change nothing: `git merge-tree --write-tree <default> <branch>` exits 0
///   and the tree id it prints (first line) equals `git rev-parse <default>^{tree}`;
/// - every commit's subject on <branch> appears as a whole line in the messages of <default>'s commits since the branch forked (a GitHub squash merge lists them).
pub fn is_branch_merged(root: &Path, branch_name: &str) -> bool {
    let mut ctx = CleanContext::new(root);
    ctx.is_branch_merged(branch_name)
}

fn git_ok(root: &Path, args: &[&str]) -> bool {
    std::process::Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

fn is_squash_merged_with_base(root: &Path, commit_sha: &str, target: &str, base: &str) -> bool {
    let subj_out = std::process::Command::new("git")
        .args([
            "log",
            "--no-merges",
            "--format=%s",
            &format!("{target}..{commit_sha}"),
        ])
        .current_dir(root)
        .output();
    let Ok(subj_o) = subj_out else {
        return false;
    };
    if !subj_o.status.success() {
        return false;
    }
    let subj_stdout = String::from_utf8_lossy(&subj_o.stdout);
    let subjects: Vec<&str> = subj_stdout
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .collect();
    if subjects.is_empty() {
        return false;
    }

    let hay_out = std::process::Command::new("git")
        .args(["log", "--format=%B", &format!("{base}..{target}")])
        .current_dir(root)
        .output();
    let Ok(hay_o) = hay_out else {
        return false;
    };
    if !hay_o.status.success() {
        return false;
    }
    let hay_stdout = String::from_utf8_lossy(&hay_o.stdout);
    let mut haystack_lines = HashSet::new();
    for line in hay_stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        haystack_lines.insert(trimmed.to_string());
        if let Some(stripped) = trimmed
            .strip_prefix("* ")
            .or_else(|| trimmed.strip_prefix("- "))
        {
            let stripped = stripped.trim();
            if !stripped.is_empty() {
                haystack_lines.insert(stripped.to_string());
            }
        }
    }

    subjects.iter().all(|s| haystack_lines.contains(*s))
}

/// Lists all `.wt/<id>` directories that have a corresponding `.wt/<id>.start.json`.
pub fn find_blyte_worktrees(root: &Path) -> Vec<String> {
    let wt_dir = root.join(".wt");
    if !wt_dir.is_dir() {
        return Vec::new();
    }
    let mut ids = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&wt_dir) {
        for entry in entries.flatten() {
            if let Ok(ft) = entry.file_type() {
                if ft.is_dir() {
                    let name = entry.file_name().to_string_lossy().to_string();
                    let start_file = wt_dir.join(format!("{name}.start.json"));
                    if start_file.is_file() {
                        ids.push(name);
                    }
                }
            }
        }
    }
    ids.sort();
    ids
}

#[derive(Debug, Default)]
pub struct CleanRepoStats {
    pub removed_worktrees: usize,
    pub freed_bytes: u64,
    pub had_errors: bool,
    pub archived_runs: usize,
    pub archived_requests: usize,
    pub archived_bytes: u64,
    pub expired_archive_entries: usize,
    pub swept_transient_files: usize,
}

/// Default idle threshold in days for session worktrees.
pub const DEFAULT_SESSION_IDLE_DAYS: u64 = 7;

/// Parses `lsof -a -d cwd -Fn` output into a list of working directory paths.
pub fn parse_lsof_cwd_output(stdout: &str) -> Vec<PathBuf> {
    stdout
        .lines()
        .filter_map(|line| line.strip_prefix('n'))
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Lists the current working directories of all running processes via `lsof -a -d cwd -Fn`.
pub fn list_running_process_cwds() -> Result<Vec<PathBuf>, String> {
    let out = std::process::Command::new("lsof")
        .args(["-a", "-d", "cwd", "-Fn"])
        .output()
        .map_err(|e| e.to_string())?;
    // A failed lsof may have listed only some processes, so its output is not trusted.
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if stderr.is_empty() {
            return Err(format!("lsof exited with {}", out.status));
        }
        return Err(format!("lsof exited with {}: {stderr}", out.status));
    }
    let paths = parse_lsof_cwd_output(&String::from_utf8_lossy(&out.stdout));
    if paths.is_empty() {
        return Err("lsof listed no working directories".to_string());
    }
    Ok(paths)
}

/// Returns true if `wt_path` is a session worktree of `root`:
/// - directly under `<root>/.wt/` with no `<root>/.wt/<name>.start.json`, or
/// - under `<root>/.claude/worktrees/` (excluding any nested `.wt` run worktrees).
pub fn is_session_worktree(root: &Path, wt_path: &Path) -> bool {
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let wt_canon = wt_path
        .canonicalize()
        .unwrap_or_else(|_| wt_path.to_path_buf());
    let Some(wt_parent) = wt_canon.parent() else {
        return false;
    };
    let Some(wt_name) = wt_canon.file_name().and_then(|n| n.to_str()) else {
        return false;
    };

    let wt_dir_canon = root_canon
        .join(".wt")
        .canonicalize()
        .unwrap_or_else(|_| root_canon.join(".wt"));
    if wt_parent == wt_dir_canon {
        if wt_name == "base-check" {
            return false;
        }
        let start_file = wt_dir_canon.join(format!("{wt_name}.start.json"));
        return !start_file.is_file();
    }

    let claude_wt_dir_canon = root_canon
        .join(".claude")
        .join("worktrees")
        .canonicalize()
        .unwrap_or_else(|_| root_canon.join(".claude").join("worktrees"));
    if let Ok(rel) = wt_canon.strip_prefix(&claude_wt_dir_canon) {
        if !rel.as_os_str().is_empty() && !has_wt_component(rel) {
            return true;
        }
    }

    false
}

/// Returns true if `<wt_path>/.wt/` contains any `*.start.json` file.
pub fn has_dispatched_runs(wt_path: &Path) -> bool {
    let wt_dir = wt_path.join(".wt");
    let Ok(entries) = std::fs::read_dir(&wt_dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".start.json")
            && entry.file_type().map(|ft| ft.is_file()).unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// Returns true if any process working directory in `cwds` is `wt_path` or a subdirectory of it.
/// Compares canonical paths.
pub fn is_worktree_in_use(wt_path: &Path, cwds: &[PathBuf]) -> bool {
    let wt_canon = wt_path
        .canonicalize()
        .unwrap_or_else(|_| wt_path.to_path_buf());
    cwds.iter().any(|cwd| {
        let cwd_canon = cwd.canonicalize().unwrap_or_else(|_| cwd.clone());
        cwd_canon.starts_with(&wt_canon)
    })
}

/// Returns whether `index` and `HEAD` in the worktree's git admin directory
/// (`git -C <wt> rev-parse --absolute-git-dir`) are both more than `idle_days` days old.
/// Errors name what could not be read.
pub fn is_worktree_idle(wt_path: &Path, idle_days: u64) -> Result<bool, String> {
    let o = std::process::Command::new("git")
        .arg("-C")
        .arg(wt_path.as_os_str())
        .args(["rev-parse", "--absolute-git-dir"])
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !o.status.success() {
        return Err(format!(
            "git rev-parse --absolute-git-dir failed: {}",
            String::from_utf8_lossy(&o.stderr).trim()
        ));
    }
    let git_dir_str = String::from_utf8_lossy(&o.stdout).trim().to_string();
    if git_dir_str.is_empty() {
        return Err("git rev-parse --absolute-git-dir printed nothing".to_string());
    }
    let git_dir = PathBuf::from(git_dir_str);
    let now = std::time::SystemTime::now();
    let threshold = std::time::Duration::from_secs(idle_days.saturating_mul(86400));
    for name in ["index", "HEAD"] {
        let p = git_dir.join(name);
        let mtime = std::fs::metadata(&p)
            .and_then(|m| m.modified())
            .map_err(|e| format!("cannot read the time of {}: {e}", p.display()))?;
        let age = now
            .duration_since(mtime)
            .unwrap_or(std::time::Duration::ZERO);
        if idle_days > 0 && age <= threshold {
            return Ok(false);
        }
    }
    Ok(true)
}

fn check_worktree_lock_path(root: &Path, wt_path: &Path) -> Result<Option<PathBuf>, String> {
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve repository root {}: {e}", root.display()))?;
    let wt_canon = wt_path
        .canonicalize()
        .map_err(|e| format!("cannot resolve worktree path {}: {e}", wt_path.display()))?;
    let wt_dir = root_canon.join(".wt");
    match std::fs::symlink_metadata(&wt_dir) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "cannot inspect worktree directory {}: {e}",
                wt_dir.display()
            ));
        }
    }
    let wt_dir_canon = wt_dir.canonicalize().map_err(|e| {
        format!(
            "cannot resolve worktree directory {}: {e}",
            wt_dir.display()
        )
    })?;
    if wt_canon.parent() != Some(wt_dir_canon.as_path()) {
        return Ok(None);
    }
    let Some(name) = wt_canon.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    let is_locked_worktree = name == "land-check"
        || name == "base-check"
        || name
            .strip_prefix("combine-")
            .is_some_and(|req| !req.is_empty());
    if !is_locked_worktree {
        return Ok(None);
    }
    Ok(Some(wt_dir_canon.join(format!("{name}.lock"))))
}

pub fn is_check_worktree_locked(root: &Path, wt_path: &Path) -> Result<bool, String> {
    match check_worktree_lock_path(root, wt_path)? {
        Some(lock_path) => is_worktree_lock_active(&lock_path),
        None => Ok(false),
    }
}

fn combine_worktree_request_id(root: &Path, wt_path: &Path) -> Result<Option<String>, String> {
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("cannot resolve repository root {}: {e}", root.display()))?;
    let wt_canon = wt_path
        .canonicalize()
        .map_err(|e| format!("cannot resolve worktree path {}: {e}", wt_path.display()))?;
    let wt_dir = root_canon.join(".wt");
    match std::fs::symlink_metadata(&wt_dir) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "cannot inspect worktree directory {}: {e}",
                wt_dir.display()
            ));
        }
    }
    let wt_dir_canon = wt_dir.canonicalize().map_err(|e| {
        format!(
            "cannot resolve worktree directory {}: {e}",
            wt_dir.display()
        )
    })?;
    if wt_canon.parent() != Some(wt_dir_canon.as_path()) {
        return Ok(None);
    }
    let Some(name) = wt_canon.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    let Some(request) = name.strip_prefix("combine-") else {
        return Ok(None);
    };
    if request.is_empty() {
        return Ok(None);
    }
    Ok(Some(request.to_string()))
}

fn remove_git_worktree(root: &Path, wt_path: &Path, force: bool) -> Result<(), String> {
    let mut cmd = std::process::Command::new("git");
    cmd.args(["worktree", "remove"]);
    if force {
        cmd.arg("--force");
    }
    let output = cmd.arg(wt_path).current_dir(root).output().map_err(|e| {
        format!(
            "cannot run git worktree remove for {}: {e}",
            wt_path.display()
        )
    })?;
    if output.status.success() {
        return Ok(());
    }
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
    let detail = if !stderr.is_empty() {
        stderr
    } else if !stdout.is_empty() {
        stdout
    } else {
        format!("exit status {}", output.status)
    };
    Err(format!(
        "git worktree remove failed for {}: {detail}",
        wt_path.display()
    ))
}

fn resolve_worktree_gitdir(wt_path: &Path) -> Result<Option<PathBuf>, String> {
    let dot_git = wt_path.join(".git");
    let meta = match std::fs::symlink_metadata(&dot_git) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(format!(
                "cannot inspect git link {}: {e}",
                dot_git.display()
            ));
        }
    };
    if meta.file_type().is_dir() {
        return Ok(Some(dot_git));
    }
    if !meta.file_type().is_file() {
        return Ok(None);
    }
    let raw = std::fs::read_to_string(&dot_git)
        .map_err(|e| format!("cannot read git link {}: {e}", dot_git.display()))?;
    let Some(gitdir_str) = raw
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return Err(format!(
            "git link {} is missing gitdir entry",
            dot_git.display()
        ));
    };
    let gitdir_path = Path::new(gitdir_str);
    let resolved_gitdir = if gitdir_path.is_absolute() {
        gitdir_path.to_path_buf()
    } else {
        wt_path.join(gitdir_path)
    };
    Ok(Some(resolved_gitdir))
}

fn is_worktree_git_locked(wt_path: &Path) -> Result<bool, String> {
    let Some(resolved_gitdir) = resolve_worktree_gitdir(wt_path)? else {
        return Ok(false);
    };
    let lock_file = resolved_gitdir.join("locked");
    match std::fs::symlink_metadata(&lock_file) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!(
            "cannot inspect git worktree lock {}: {e}",
            lock_file.display()
        )),
    }
}

fn has_active_git_operation(wt_path: &Path) -> Result<bool, String> {
    let Some(resolved_gitdir) = resolve_worktree_gitdir(wt_path)? else {
        return Ok(false);
    };
    for marker in [
        "MERGE_HEAD",
        "CHERRY_PICK_HEAD",
        "REBASE_HEAD",
        "REVERT_HEAD",
        "rebase-merge",
        "rebase-apply",
        "sequencer",
    ] {
        let marker_path = resolved_gitdir.join(marker);
        match std::fs::symlink_metadata(&marker_path) {
            Ok(_) => return Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "cannot inspect git operation state {}: {e}",
                    marker_path.display()
                ));
            }
        }
    }
    Ok(false)
}

pub(crate) fn is_run_currently_running(root: &Path, id: &str) -> Result<bool, String> {
    let wt_dir = root.join(".wt");
    let start_path = wt_dir.join(format!("{id}.start.json"));
    let raw = match std::fs::read_to_string(&start_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => {
            return Err(format!(
                "cannot read start record {}: {e}",
                start_path.display()
            ));
        }
    };
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("cannot parse start record {}: {e}", start_path.display()))?;
    let Some(pid_val) = val.get("pid") else {
        return Ok(false);
    };
    if pid_val.is_null() {
        return Ok(false);
    }
    let pid = pid_val
        .as_i64()
        .ok_or_else(|| format!("start record {} has non-integer pid", start_path.display()))?;
    if !is_pid_alive(pid) {
        return Ok(false);
    }
    let summary_path = wt_dir.join(format!("{id}.json"));
    if !summary_path.exists() {
        return Ok(true);
    }
    let Some(started_at) = val.get("started_at").and_then(|v| v.as_u64()) else {
        return Ok(true);
    };
    let summary_meta = match std::fs::metadata(&summary_path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => {
            return Err(format!(
                "cannot stat summary {}: {e}",
                summary_path.display()
            ));
        }
    };
    let modified = summary_meta.modified().map_err(|e| {
        format!(
            "cannot read modification time of {}: {e}",
            summary_path.display()
        )
    })?;
    let summary_mtime = unix_secs_from_system_time(modified).map_err(|e| {
        format!(
            "invalid modification time for {}: {e}",
            summary_path.display()
        )
    })?;
    Ok(summary_mtime < started_at)
}

fn file_mtime_older_than(
    path: &Path,
    days: u64,
    now: std::time::SystemTime,
) -> Result<bool, String> {
    let mtime = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .map_err(|e| format!("cannot read the time of {}: {e}", path.display()))?;
    if days == 0 {
        return Ok(true);
    }
    let threshold = std::time::Duration::from_secs(days.saturating_mul(86400));
    let age = now.duration_since(mtime).map_err(|e| {
        format!(
            "modification time of {} is in the future: {e}",
            path.display()
        )
    })?;
    Ok(age > threshold)
}

fn worktree_newest_file_mtime(dir: &Path) -> Option<std::time::SystemTime> {
    let mut newest: Option<std::time::SystemTime> = None;
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    for entry in entries.flatten() {
        if entry.file_name() == ".git" {
            continue;
        }
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        if ft.is_dir() {
            if let Some(t) = worktree_newest_file_mtime(&entry.path()) {
                if newest.is_none_or(|cur| t > cur) {
                    newest = Some(t);
                }
            }
        } else if ft.is_file() {
            if let Ok(t) = entry.metadata().and_then(|m| m.modified()) {
                if newest.is_none_or(|cur| t > cur) {
                    newest = Some(t);
                }
            }
        }
    }
    newest
}

fn worktree_has_no_recent_edits(wt_path: &Path, days: u64, now: std::time::SystemTime) -> bool {
    if days == 0 {
        return true;
    }
    let threshold = std::time::Duration::from_secs(days.saturating_mul(86400));
    match worktree_newest_file_mtime(wt_path) {
        Some(mtime) => now.duration_since(mtime).is_ok_and(|age| age > threshold),
        None => true,
    }
}

fn is_combine_expired(
    root: &Path,
    wt_path: &Path,
    request: &str,
    older_than_days: u64,
) -> Result<bool, KeptReason> {
    if is_worktree_git_locked(wt_path).map_err(KeptReason::UnreadableChildState)? {
        return Ok(false);
    }
    if has_active_git_operation(wt_path).map_err(KeptReason::UnreadableChildState)?
        || !is_worktree_clean(wt_path)
    {
        return Ok(false);
    }
    let record_path = root
        .join(".wt")
        .join("combined")
        .join(format!("{request}.json"));
    let now = std::time::SystemTime::now();
    if !file_mtime_older_than(&record_path, older_than_days, now)
        .map_err(KeptReason::UnreadableChildState)?
    {
        return Ok(false);
    }
    match is_worktree_idle(wt_path, older_than_days) {
        Ok(idle) => Ok(idle),
        Err(_) => Ok(false),
    }
}

fn combine_worktree_completed_state(
    ctx: &mut CleanContext<'_>,
    wt: &GitWorktreeInfo,
    request: &str,
    older_than_days: u64,
) -> Result<&'static str, KeptReason> {
    let published = crate::requests::load_published_record(ctx.root, request)
        .map_err(KeptReason::UnreadableChildState)?;
    if published.archived_at.is_some() {
        return Ok("archived");
    }
    if published.landed_head.is_some() {
        return Ok("landed");
    }
    let Some(rec) = crate::requests::load_combine_record(ctx.root, request)
        .map_err(KeptReason::UnreadableChildState)?
    else {
        return Err(KeptReason::NotMergedYet);
    };
    match rec.state {
        crate::combine::CombineState::Conflict => {
            if is_combine_expired(ctx.root, &wt.path, request, older_than_days)? {
                return Ok("expired");
            }
            return Err(KeptReason::Custom("combine conflict".to_string()));
        }
        crate::combine::CombineState::CheckFailed => {
            if is_combine_expired(ctx.root, &wt.path, request, older_than_days)? {
                return Ok("expired");
            }
            return Err(KeptReason::Custom("combine check failed".to_string()));
        }
        crate::combine::CombineState::Combined => {}
    }

    let mut any_branch_gone = false;
    let mut all_valid = !rec.runs.is_empty();
    for run in &rec.runs {
        let branch = format!("wip/{}", run.id);
        match ctx.get_branch_tip(&branch) {
            None => any_branch_gone = true,
            Some(tip) if tip == run.tip => {}
            Some(_) => {
                all_valid = false;
                break;
            }
        }
    }
    if all_valid && any_branch_gone {
        return Ok("done");
    }

    let tip = rec.commits.last().unwrap_or(&rec.base).as_str();
    let is_pushed = published.pushed_commit.as_deref() == Some(tip)
        || published
            .pull_request_url
            .as_deref()
            .is_some_and(|u| !u.trim().is_empty());

    if rec.commits.is_empty()
        || !wt
            .head_sha
            .as_deref()
            .is_some_and(|sha| sha != rec.base.as_str())
    {
        if !is_pushed && is_combine_expired(ctx.root, &wt.path, request, older_than_days)? {
            return Ok("expired");
        }
        return Err(KeptReason::NotMergedYet);
    }

    if has_active_git_operation(&wt.path).map_err(KeptReason::UnreadableChildState)?
        || !is_worktree_clean(&wt.path)
    {
        return Err(KeptReason::UncommittedChanges);
    }

    let merged = if let Some(ref branch) = wt.branch {
        ctx.is_branch_merged_checked(branch)
            .map_err(KeptReason::UnreadableChildState)?
    } else if let Some(ref sha) = wt.head_sha {
        ctx.is_commit_merged(sha)
    } else {
        false
    };
    if merged {
        return Ok("merged");
    }
    if !is_pushed && is_combine_expired(ctx.root, &wt.path, request, older_than_days)? {
        return Ok("expired");
    }
    Err(KeptReason::NotMergedYet)
}

const DEFAULT_ABANDONED_OLDER_THAN_DAYS: u64 = 14;

pub fn check_session_worktree_removable_with_ctx(
    ctx: &mut CleanContext<'_>,
    wt: &GitWorktreeInfo,
    cwds: &Result<Vec<PathBuf>, String>,
    idle_days: u64,
) -> Result<RemovalReason, KeptReason> {
    check_session_worktree_removable_with_ctx_and_age(
        ctx,
        wt,
        cwds,
        idle_days,
        DEFAULT_ABANDONED_OLDER_THAN_DAYS,
    )
}

fn check_session_worktree_removable_with_ctx_and_age(
    ctx: &mut CleanContext<'_>,
    wt: &GitWorktreeInfo,
    cwds: &Result<Vec<PathBuf>, String>,
    idle_days: u64,
    older_than_days: u64,
) -> Result<RemovalReason, KeptReason> {
    match is_check_worktree_locked(ctx.root, &wt.path) {
        Ok(true) => return Err(KeptReason::InUse),
        Ok(false) => {}
        Err(err) => return Err(KeptReason::CannotCheckInUse(err)),
    }

    if let Some(request) =
        combine_worktree_request_id(ctx.root, &wt.path).map_err(KeptReason::UnreadableChildState)?
    {
        let state = combine_worktree_completed_state(ctx, wt, &request, older_than_days)?;
        match cwds {
            Ok(list) => {
                if is_worktree_in_use(&wt.path, list) {
                    return Err(KeptReason::InUse);
                }
            }
            Err(err) => {
                return Err(KeptReason::CannotCheckInUse(err.clone()));
            }
        }
        return Ok(RemovalReason::CombineCompleted(state.to_string()));
    }

    let wt_name = wt_direct_child_name(ctx.root, &wt.path);
    if wt_name.as_deref() == Some("land-check") {
        if has_dispatched_runs(&wt.path) {
            let display_path = display_worktree_path(&wt.path, ctx.root);
            return Err(KeptReason::HoldsRuns(display_path));
        }
        if !is_worktree_clean(&wt.path) {
            return Err(KeptReason::UncommittedChanges);
        }
        match cwds {
            Ok(list) => {
                if is_worktree_in_use(&wt.path, list) {
                    return Err(KeptReason::InUse);
                }
            }
            Err(err) => {
                return Err(KeptReason::CannotCheckInUse(err.clone()));
            }
        }
        match is_worktree_idle(&wt.path, idle_days) {
            Ok(true) => {}
            Ok(false) => return Err(KeptReason::UsedRecently(idle_days)),
            Err(e) => {
                return Err(KeptReason::Custom(format!(
                    "cannot tell when it was last used: {e}"
                )))
            }
        }
        let is_merged = if let Some(ref branch) = wt.branch {
            ctx.is_branch_merged_checked(branch)
                .map_err(KeptReason::UnreadableChildState)?
        } else if let Some(ref sha) = wt.head_sha {
            ctx.is_commit_merged(sha)
        } else {
            false
        };
        if is_merged {
            let branch_label = wt.branch.clone().unwrap_or_else(|| {
                wt.head_sha
                    .as_deref()
                    .map(|s| s[..s.len().min(7)].to_string())
                    .unwrap_or_else(|| "detached".to_string())
            });
            return Ok(RemovalReason::SessionMerged(branch_label));
        }
        return Ok(RemovalReason::OlderThan(idle_days));
    }

    if let Some(ref name) = wt_name {
        let wt_dir = ctx.root.join(".wt");
        let edit_path = wt_dir.join(format!("{name}.edit.json"));
        let start_path = wt_dir.join(format!("{name}.start.json"));
        if edit_path.is_file() && !start_path.is_file() {
            if has_dispatched_runs(&wt.path) {
                let display_path = display_worktree_path(&wt.path, ctx.root);
                return Err(KeptReason::HoldsRuns(display_path));
            }
            match cwds {
                Ok(list) => {
                    if is_worktree_in_use(&wt.path, list) {
                        return Err(KeptReason::InUse);
                    }
                }
                Err(err) => {
                    return Err(KeptReason::CannotCheckInUse(err.clone()));
                }
            }
            let now = std::time::SystemTime::now();
            let edit_old = match file_mtime_older_than(&edit_path, older_than_days, now) {
                Ok(old) => old,
                Err(e) => {
                    return Err(KeptReason::Custom(format!(
                        "cannot tell when it was last used: {e}"
                    )))
                }
            };
            if !edit_old {
                return Err(KeptReason::UsedRecently(older_than_days));
            }
            match is_worktree_idle(&wt.path, older_than_days) {
                Ok(true) => {}
                Ok(false) => return Err(KeptReason::UsedRecently(older_than_days)),
                Err(e) => {
                    return Err(KeptReason::Custom(format!(
                        "cannot tell when it was last used: {e}"
                    )))
                }
            }
            if !worktree_has_no_recent_edits(&wt.path, older_than_days, now) {
                return Err(KeptReason::UsedRecently(older_than_days));
            }
            return Ok(RemovalReason::OlderThan(older_than_days));
        }
    }

    let is_merged = if let Some(ref branch) = wt.branch {
        ctx.is_branch_merged_checked(branch)
            .map_err(KeptReason::UnreadableChildState)?
    } else if let Some(ref sha) = wt.head_sha {
        ctx.is_commit_merged(sha)
    } else {
        false
    };
    if !is_merged {
        return Err(KeptReason::NotMergedYet);
    }

    if has_dispatched_runs(&wt.path) {
        let display_path = display_worktree_path(&wt.path, ctx.root);
        return Err(KeptReason::HoldsRuns(display_path));
    }

    if !is_worktree_clean(&wt.path) {
        return Err(KeptReason::UncommittedChanges);
    }

    match cwds {
        Ok(list) => {
            if is_worktree_in_use(&wt.path, list) {
                return Err(KeptReason::InUse);
            }
        }
        Err(err) => {
            return Err(KeptReason::CannotCheckInUse(err.clone()));
        }
    }

    match is_worktree_idle(&wt.path, idle_days) {
        Ok(true) => {}
        Ok(false) => return Err(KeptReason::UsedRecently(idle_days)),
        Err(e) => {
            return Err(KeptReason::Custom(format!(
                "cannot tell when it was last used: {e}"
            )))
        }
    }

    let branch_label = wt.branch.clone().unwrap_or_else(|| {
        wt.head_sha
            .as_deref()
            .map(|s| s[..s.len().min(7)].to_string())
            .unwrap_or_else(|| "detached".to_string())
    });
    Ok(RemovalReason::SessionMerged(branch_label))
}

fn branch_checked_out_elsewhere(
    worktrees: &[GitWorktreeInfo],
    removed_wt_paths: &HashSet<PathBuf>,
    current_wt_canon: &Path,
    branch_name: &str,
) -> bool {
    for wt in worktrees {
        if !wt.path.exists() {
            continue;
        }
        let wt_canon = wt
            .path
            .canonicalize()
            .unwrap_or_else(|_| wt.path.to_path_buf());
        if wt_canon == current_wt_canon || removed_wt_paths.contains(&wt_canon) {
            continue;
        }
        if wt.branch.as_deref() == Some(branch_name) {
            return true;
        }
    }
    false
}

/// Cleans one repository.
pub fn clean_repo(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
) -> CleanRepoStats {
    clean_repo_with_options(
        root,
        older_than_days,
        dry_run,
        skip_id,
        quiet,
        DEFAULT_SESSION_IDLE_DAYS,
        None,
    )
}

/// Cleans one repository with configurable session worktree idle threshold and process cwd list.
pub fn clean_repo_with_options(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
    session_idle_days: u64,
    process_cwds: Option<Result<Vec<PathBuf>, String>>,
) -> CleanRepoStats {
    clean_repo_internal(
        root,
        older_than_days,
        dry_run,
        skip_id,
        quiet,
        session_idle_days,
        process_cwds,
        false,
        CachePruneConfig::default(),
    )
}

/// Top-level disposable environment and build cache directories pruned from kept idle worktrees.
pub const PRUNABLE_WORKTREE_CACHE_DIRS: &[&str] = &[".venv", "venv", "target", "node_modules"];

/// Reserved `.wt/` subdirectory names managed as warm caches or metadata, never pruned here.
const RESERVED_CACHE_WT_DIRS: &[&str] = &[
    "base-check",
    "land-check",
    "land-target",
    "sccache",
    "surfaces",
    "tasks",
];

/// Minimum idle duration in seconds before pruning heavy caches from non-run `.wt/` worktrees.
pub const MANUAL_WORKTREE_PRUNE_IDLE_SECS: u64 = 3600;

fn wt_direct_child_name(root: &Path, wt_path: &Path) -> Option<String> {
    let wt_dir_canon = root.join(".wt").canonicalize().ok()?;
    let wt_canon = wt_path.canonicalize().ok()?;
    if wt_canon.parent() != Some(wt_dir_canon.as_path()) {
        return None;
    }
    wt_canon
        .file_name()
        .and_then(|n| n.to_str())
        .map(str::to_string)
}

fn has_open_edit_record(root: &Path, name: &str) -> bool {
    let wt_dir = root.join(".wt");
    let edit_path = wt_dir.join(format!("{name}.edit.json"));
    match std::fs::symlink_metadata(&edit_path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return false,
        Err(_) => return true,
    }
    let summary_path = wt_dir.join(format!("{name}.json"));
    let raw = match std::fs::read_to_string(&summary_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return true,
        Err(_) => return true,
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return false;
    };
    matches!(
        val.get("outcome").and_then(|v| v.as_str()),
        Some("gate_failed" | "review_findings" | "out_of_scope" | "error")
    )
}

fn find_candidate_cache_dirs(wt_path: &Path) -> Vec<(&'static str, PathBuf)> {
    let mut found = Vec::new();
    for &name in PRUNABLE_WORKTREE_CACHE_DIRS {
        let path = wt_path.join(name);
        if let Ok(meta) = std::fs::symlink_metadata(&path) {
            if meta.file_type().is_dir() {
                found.push((name, path));
            }
        }
    }
    found
}

fn is_gitignored_and_untracked(wt_path: &Path, dir_name: &str) -> bool {
    let ignored = std::process::Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(wt_path.as_os_str())
        .args(["check-ignore", "-q", "--", dir_name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ignored {
        return false;
    }
    let tracked = std::process::Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(wt_path.as_os_str())
        .args(["ls-files", "--", dir_name])
        .output();
    match tracked {
        Ok(out) if out.status.success() => out.stdout.is_empty(),
        _ => false,
    }
}

fn is_run_record_active(root: &Path, id: &str) -> bool {
    let start = match read_start_record(root, id) {
        Ok(Some(v)) => v,
        Ok(None) => return false,
        Err(_) => return true,
    };
    let alive = match run_process_alive(&start) {
        Ok(a) => a,
        Err(_) => return true,
    };
    if !alive {
        return false;
    }
    let summary_path = root.join(".wt").join(format!("{id}.json"));
    if !summary_path.is_file() {
        return true;
    }
    let Some(started_at) = parse_started_at(&start) else {
        return true;
    };
    let summary_mtime = std::fs::metadata(&summary_path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs());
    summary_mtime.is_none_or(|mtime| mtime < started_at)
}

fn is_worktree_git_idle_for(
    wt_path: &Path,
    min_idle: std::time::Duration,
    now: std::time::SystemTime,
) -> bool {
    if min_idle.is_zero() {
        return true;
    }
    let Ok(Some(git_dir)) = resolve_worktree_gitdir(wt_path) else {
        return false;
    };
    for name in ["index", "HEAD"] {
        let p = git_dir.join(name);
        let Ok(mtime) = std::fs::metadata(&p).and_then(|m| m.modified()) else {
            return false;
        };
        match now.duration_since(mtime) {
            Ok(age) if age >= min_idle => {}
            _ => return false,
        }
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn prune_kept_worktree_caches(
    root: &Path,
    wt_path: &Path,
    wt_name: &str,
    is_finished_run: bool,
    skip_id: Option<&str>,
    cwds_cache: &mut Option<Result<Vec<PathBuf>, String>>,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> (u64, bool) {
    if skip_id == Some(wt_name) {
        return (0, false);
    }
    if RESERVED_CACHE_WT_DIRS.contains(&wt_name) {
        return (0, false);
    }
    if has_open_edit_record(root, wt_name) {
        return (0, false);
    }

    let candidates = find_candidate_cache_dirs(wt_path);
    if candidates.is_empty() {
        return (0, false);
    }

    if std::fs::symlink_metadata(wt_path.join(".git")).is_err() {
        return (0, false);
    }

    if is_run_record_active(root, wt_name) {
        return (0, false);
    }

    let lock_path = match check_worktree_lock_path(root, wt_path) {
        Ok(p) => p,
        Err(_) => return (0, false),
    };
    let _lock_guard = match lock_path {
        Some(ref lp) if dry_run => match is_worktree_lock_active(lp) {
            Ok(false) => None,
            _ => return (0, false),
        },
        Some(ref lp) => match try_acquire_worktree_lock(lp) {
            Ok(Some(guard)) => Some(guard),
            _ => return (0, false),
        },
        None => None,
    };

    let cwds = cwds_cache.get_or_insert_with(list_running_process_cwds);
    match cwds {
        Ok(list) => {
            if is_worktree_in_use(wt_path, list) {
                return (0, false);
            }
        }
        Err(_) => return (0, false),
    }

    let min_idle = if is_finished_run {
        std::time::Duration::ZERO
    } else {
        std::time::Duration::from_secs(MANUAL_WORKTREE_PRUNE_IDLE_SECS)
    };
    if !min_idle.is_zero() && !is_worktree_git_idle_for(wt_path, min_idle, now) {
        return (0, false);
    }

    let mut freed = 0u64;
    let mut had_errors = false;

    for (dir_name, dir_path) in candidates {
        if !is_gitignored_and_untracked(wt_path, dir_name) {
            continue;
        }

        let (size, newest_mtime) = if min_idle.is_zero() {
            (dir_size(&dir_path), None)
        } else {
            let (s, newest) = dir_size_and_newest_file_mtime(&dir_path);
            let last_modified = newest.or_else(|| {
                std::fs::symlink_metadata(&dir_path)
                    .ok()
                    .and_then(|m| m.modified().ok())
            });
            (s, last_modified)
        };

        if !min_idle.is_zero() {
            let is_idle = newest_mtime
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age >= min_idle);
            if !is_idle {
                continue;
            }
        }

        if dry_run {
            if !quiet {
                println!(
                    "would prune .wt/{wt_name}/{dir_name} ({})",
                    format_size(size)
                );
            }
            freed += size;
        } else {
            if !std::fs::symlink_metadata(&dir_path).is_ok_and(|m| m.file_type().is_dir()) {
                continue;
            }
            if is_run_record_active(root, wt_name) || has_open_edit_record(root, wt_name) {
                return (freed, had_errors);
            }
            match std::fs::remove_dir_all(&dir_path) {
                Ok(()) => {
                    freed += size;
                    if !quiet {
                        println!("pruned .wt/{wt_name}/{dir_name} ({})", format_size(size));
                    }
                }
                Err(err) => {
                    eprintln!("error: could not prune .wt/{wt_name}/{dir_name}: {err}");
                    had_errors = true;
                }
            }
        }
    }

    (freed, had_errors)
}

fn canonicalize_worktree_path(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize()
        .map_err(|e| format!("cannot resolve worktree path {}: {e}", path.display()))
}

fn canonicalize_worktree_if_present(path: &Path) -> Result<Option<PathBuf>, String> {
    match path.canonicalize() {
        Ok(canon) => Ok(Some(canon)),
        Err(e)
            if e.kind() == std::io::ErrorKind::NotFound
                && std::fs::symlink_metadata(path)
                    .is_err_and(|meta_err| meta_err.kind() == std::io::ErrorKind::NotFound) =>
        {
            Ok(None)
        }
        Err(e) => Err(format!(
            "cannot resolve worktree path {}: {e}",
            path.display()
        )),
    }
}

fn should_delete_session_branch(
    ctx: &mut CleanContext<'_>,
    is_abandoned_edit: bool,
    branch: &str,
) -> Result<bool, String> {
    if is_abandoned_edit {
        ctx.is_branch_merged_checked(branch)
            .map_err(|err| format!("cannot check merge status of branch {branch}: {err}"))
    } else {
        Ok(true)
    }
}

#[allow(clippy::too_many_arguments)]
fn clean_repo_internal(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
    session_idle_days: u64,
    process_cwds: Option<Result<Vec<PathBuf>, String>>,
    include_caches: bool,
    cache_config: CachePruneConfig,
) -> CleanRepoStats {
    let mut removed_worktrees = 0;
    let mut freed_bytes = 0;
    let mut had_errors = false;
    let mut archived_runs = 0;
    let mut archived_requests = 0;
    let mut archived_bytes = 0;
    let mut expired_archive_entries = 0;
    let mut swept_transient_files = 0;
    let mut needs_worktree_prune = false;
    let mut cwds_cache = process_cwds;

    let mut ctx = CleanContext::new(root);
    let is_linked = is_linked_worktree(root);
    let all_worktrees = if !is_linked {
        parse_worktree_list(root)
    } else {
        Vec::new()
    };

    let wt_dir = root.join(".wt");
    let mut preexisting_wt_ids = HashSet::new();
    if let Ok(entries) = std::fs::read_dir(&wt_dir) {
        for entry in entries.flatten() {
            if entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                preexisting_wt_ids.insert(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    let mut removed_wt_paths = HashSet::new();

    let ids = find_blyte_worktrees(root);
    for id in ids {
        if skip_id == Some(&id) {
            continue;
        }

        let wt_path = root.join(".wt").join(&id);
        match ctx.check_removable(&id, older_than_days) {
            Err(kept_reason) => {
                if matches!(
                    kept_reason,
                    KeptReason::UnreadableVerdict(_) | KeptReason::UnreadableChildState(_)
                ) {
                    eprintln!("error: {kept_reason}");
                    had_errors = true;
                }
                if !quiet {
                    println!("kept .wt/{id} ({kept_reason})");
                }
                if !matches!(
                    kept_reason,
                    KeptReason::Running
                        | KeptReason::UnreadableStartRecord(_)
                        | KeptReason::InUse
                        | KeptReason::CannotCheckInUse(_)
                ) {
                    let (pruned_bytes, prune_err) = prune_kept_worktree_caches(
                        root,
                        &wt_path,
                        &id,
                        true,
                        skip_id,
                        &mut cwds_cache,
                        cache_config.now,
                        dry_run,
                        quiet,
                    );
                    freed_bytes += pruned_bytes;
                    if prune_err {
                        had_errors = true;
                    }
                }
            }
            Ok(removal_reason) => {
                let is_res = ctx.is_research_run(&id);
                let force_discard = is_discarded_verdict_reason(&removal_reason);
                if !is_res && !force_discard && has_uncommitted_changes(&wt_path) {
                    if !quiet {
                        println!("kept .wt/{id} (uncommitted changes)");
                    }
                    let (pruned_bytes, prune_err) = prune_kept_worktree_caches(
                        root,
                        &wt_path,
                        &id,
                        true,
                        skip_id,
                        &mut cwds_cache,
                        cache_config.now,
                        dry_run,
                        quiet,
                    );
                    freed_bytes += pruned_bytes;
                    if prune_err {
                        had_errors = true;
                    }
                    continue;
                }

                let size = dir_size(&wt_path);
                let branch_name = format!("wip/{id}");
                let branch_exists = ctx.get_branch_tip(&branch_name).is_some();
                let is_merged = if !branch_exists {
                    false
                } else if matches!(
                    removal_reason,
                    RemovalReason::Merged
                        | RemovalReason::MergedInto(_)
                        | RemovalReason::MergedThrough(_)
                ) {
                    true
                } else {
                    match ctx.check_run_merged(&id) {
                        Ok(Some(_)) => true,
                        Ok(None) => false,
                        Err(err) => {
                            eprintln!("error: {err}");
                            had_errors = true;
                            if !quiet {
                                println!("kept .wt/{id} (unreadable child state: {err})");
                            }
                            continue;
                        }
                    }
                };

                if dry_run {
                    if !quiet {
                        println!(
                            "would remove .wt/{id} ({removal_reason}, {})",
                            format_size(size)
                        );
                        if is_merged {
                            println!("would delete branch {branch_name} (merged)");
                        }
                    }
                    freed_bytes += size;
                    removed_worktrees += 1;
                } else {
                    if removal_reason == RemovalReason::ResearchReportInWorktree {
                        let src = wt_path.join("report.md");
                        let dst = root.join(".wt").join(format!("{id}.report.md"));
                        if let Err(err) = std::fs::copy(&src, &dst) {
                            eprintln!(
                                "error: could not copy {} to {}: {err}",
                                src.display(),
                                dst.display()
                            );
                            if !quiet {
                                println!("kept .wt/{id} (report copy failed)");
                            }
                            continue;
                        }
                    }

                    if let Err(reason) = ctx.check_removable(&id, older_than_days) {
                        if matches!(
                            reason,
                            KeptReason::UnreadableVerdict(_) | KeptReason::UnreadableChildState(_)
                        ) {
                            eprintln!("error: {reason}");
                            had_errors = true;
                        }
                        if !quiet {
                            println!("kept .wt/{id} ({reason})");
                        }
                        continue;
                    }

                    let wt_canon = match canonicalize_worktree_path(&wt_path) {
                        Ok(path) => path,
                        Err(err) => {
                            eprintln!("error: {err}");
                            had_errors = true;
                            if !quiet {
                                println!("kept .wt/{id} (cannot resolve worktree path)");
                            }
                            continue;
                        }
                    };

                    let had_prior_record = crate::removal_record::path(root, &id).exists();
                    if let Err(err) =
                        crate::removal_record::record_removal(root, &id, &removal_reason)
                    {
                        eprintln!("error: could not write removal record for {id}: {err}");
                        had_errors = true;
                        if !quiet {
                            println!("kept .wt/{id} (removal record write failed)");
                        }
                        continue;
                    }

                    let removed_ok = if is_res {
                        std::fs::remove_dir_all(&wt_path).is_ok()
                    } else if force_discard {
                        needs_worktree_prune = true;
                        match remove_git_worktree(root, &wt_path, true) {
                            Ok(()) => true,
                            Err(err) => {
                                eprintln!("error: {err}");
                                had_errors = true;
                                false
                            }
                        }
                    } else {
                        let rm_out = std::process::Command::new("git")
                            .args(["worktree", "remove"])
                            .arg(&wt_path)
                            .current_dir(root)
                            .output();
                        needs_worktree_prune = true;
                        rm_out.map(|o| o.status.success()).unwrap_or(false)
                    };

                    if removed_ok {
                        removed_wt_paths.insert(wt_canon);
                        freed_bytes += size;
                        removed_worktrees += 1;
                        if !quiet {
                            println!("removed .wt/{id} ({removal_reason}, {})", format_size(size));
                        }
                        if is_merged {
                            let del_out = std::process::Command::new("git")
                                .args(["branch", "-D", &branch_name])
                                .current_dir(root)
                                .output();
                            if del_out.map(|o| o.status.success()).unwrap_or(false) {
                                ctx.remove_branch(&branch_name);
                                if !quiet {
                                    println!("deleted branch {branch_name} (merged)");
                                }
                            }
                        }
                    } else {
                        if !had_prior_record {
                            let _ = std::fs::remove_file(crate::removal_record::path(root, &id));
                        }
                        if !quiet {
                            println!("kept .wt/{id} (worktree remove failed)");
                        }
                    }
                }
            }
        }
    }

    if !is_linked {
        let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
        let main_canon = all_worktrees
            .first()
            .map(|wt| wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone()));

        let mut session_indices: Vec<(String, usize)> = all_worktrees
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(idx, wt)| {
                if wt.is_bare || !wt.path.exists() {
                    return None;
                }
                let wt_canon = wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone());
                if wt_canon == root_canon || Some(&wt_canon) == main_canon.as_ref() {
                    return None;
                }
                if !is_session_worktree(root, &wt.path) {
                    return None;
                }
                Some((display_worktree_path(&wt.path, root), idx))
            })
            .collect();
        session_indices.sort_by(|a, b| a.0.cmp(&b.0));

        if !session_indices.is_empty() {
            for (display_path, idx) in session_indices {
                let wt = &all_worktrees[idx];
                let wt_name_opt = wt_direct_child_name(root, &wt.path);
                if skip_id.is_some() && wt_name_opt.as_deref() == skip_id {
                    continue;
                }
                let wt_canon = wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone());
                let is_abandoned_edit = wt_name_opt.as_deref().is_some_and(|name| {
                    wt_dir.join(format!("{name}.edit.json")).is_file()
                        && !wt_dir.join(format!("{name}.start.json")).is_file()
                });
                let check_res = {
                    let cwds = cwds_cache.get_or_insert_with(list_running_process_cwds);
                    check_session_worktree_removable_with_ctx_and_age(
                        &mut ctx,
                        wt,
                        cwds,
                        session_idle_days,
                        older_than_days,
                    )
                };
                match check_res {
                    Err(kept_reason) => {
                        if matches!(
                            kept_reason,
                            KeptReason::UnreadableVerdict(_) | KeptReason::UnreadableChildState(_)
                        ) {
                            eprintln!("error: {kept_reason}");
                            had_errors = true;
                        }
                        if !quiet {
                            println!("kept {display_path} ({kept_reason})");
                        }
                        if !matches!(
                            kept_reason,
                            KeptReason::Running
                                | KeptReason::InUse
                                | KeptReason::CannotCheckInUse(_)
                                | KeptReason::UnreadableStartRecord(_)
                        ) {
                            if let Some(ref wt_name) = wt_name_opt {
                                let (pruned_bytes, prune_err) = prune_kept_worktree_caches(
                                    root,
                                    &wt.path,
                                    wt_name,
                                    false,
                                    skip_id,
                                    &mut cwds_cache,
                                    cache_config.now,
                                    dry_run,
                                    quiet,
                                );
                                freed_bytes += pruned_bytes;
                                if prune_err {
                                    had_errors = true;
                                }
                            }
                        }
                    }
                    Ok(removal_reason) => {
                        let size = dir_size(&wt.path);
                        let branch_reason = match &removal_reason {
                            RemovalReason::CombineCompleted(_) => removal_reason.to_string(),
                            _ => "merged".to_string(),
                        };
                        if dry_run {
                            removed_wt_paths.insert(wt_canon.clone());
                            if !quiet {
                                println!(
                                    "would remove {display_path} ({removal_reason}, {})",
                                    format_size(size)
                                );
                            }
                            if let Some(ref branch_name) = wt.branch {
                                if !branch_checked_out_elsewhere(
                                    &all_worktrees,
                                    &removed_wt_paths,
                                    &wt_canon,
                                    branch_name,
                                ) && ctx.get_branch_tip(branch_name).is_some()
                                {
                                    match should_delete_session_branch(
                                        &mut ctx,
                                        is_abandoned_edit,
                                        branch_name,
                                    ) {
                                        Ok(true) => {
                                            if !quiet {
                                                println!(
                                                    "would delete branch {branch_name} ({branch_reason})"
                                                );
                                            }
                                        }
                                        Ok(false) => {}
                                        Err(err) => {
                                            eprintln!("error: {err}");
                                            had_errors = true;
                                        }
                                    }
                                }
                            }
                            freed_bytes += size;
                            removed_worktrees += 1;
                        } else {
                            let _check_wt_lock = match check_worktree_lock_path(root, &wt.path) {
                                Ok(Some(lock_path)) => {
                                    match try_acquire_worktree_lock(&lock_path) {
                                        Ok(Some(guard)) => Some(guard),
                                        Ok(None) => {
                                            if !quiet {
                                                println!(
                                                    "kept {display_path} ({})",
                                                    KeptReason::InUse
                                                );
                                            }
                                            continue;
                                        }
                                        Err(err) => {
                                            eprintln!("error: {err}");
                                            had_errors = true;
                                            continue;
                                        }
                                    }
                                }
                                Ok(None) => None,
                                Err(err) => {
                                    eprintln!("error: {err}");
                                    had_errors = true;
                                    continue;
                                }
                            };
                            let is_combine_completed =
                                matches!(removal_reason, RemovalReason::CombineCompleted(_));
                            let mut rm_cmd = std::process::Command::new("git");
                            rm_cmd.arg("worktree").arg("remove");
                            if is_combine_completed || is_abandoned_edit {
                                rm_cmd.arg("--force");
                            }
                            let rm_out = rm_cmd.arg(&wt.path).current_dir(root).output();
                            let rm_succeeded = matches!(&rm_out, Ok(o) if o.status.success());
                            if rm_succeeded {
                                needs_worktree_prune = true;
                                removed_wt_paths.insert(wt_canon.clone());
                                if is_abandoned_edit {
                                    if let Some(ref name) = wt_name_opt {
                                        let _ = std::fs::remove_file(
                                            wt_dir.join(format!("{name}.edit.json")),
                                        );
                                    }
                                }
                                freed_bytes += size;
                                removed_worktrees += 1;
                                if !quiet {
                                    println!(
                                        "removed {display_path} ({removal_reason}, {})",
                                        format_size(size)
                                    );
                                }
                                if let Some(ref branch_name) = wt.branch {
                                    if !branch_checked_out_elsewhere(
                                        &all_worktrees,
                                        &removed_wt_paths,
                                        &wt_canon,
                                        branch_name,
                                    ) && ctx.get_branch_tip(branch_name).is_some()
                                    {
                                        match should_delete_session_branch(
                                            &mut ctx,
                                            is_abandoned_edit,
                                            branch_name,
                                        ) {
                                            Ok(true) => {
                                                let del_out = std::process::Command::new("git")
                                                    .args(["branch", "-D", branch_name])
                                                    .current_dir(root)
                                                    .output();
                                                match del_out {
                                                    Ok(o) if o.status.success() => {
                                                        ctx.remove_branch(branch_name);
                                                        if !quiet {
                                                            println!(
                                                                "deleted branch {branch_name} ({branch_reason})"
                                                            );
                                                        }
                                                    }
                                                    Ok(o) => {
                                                        eprintln!(
                                                            "error: could not delete branch {branch_name}: {}",
                                                            String::from_utf8_lossy(&o.stderr)
                                                                .trim()
                                                        );
                                                        had_errors = true;
                                                    }
                                                    Err(e) => {
                                                        eprintln!(
                                                            "error: could not delete branch {branch_name}: {e}"
                                                        );
                                                        had_errors = true;
                                                    }
                                                }
                                            }
                                            Ok(false) => {}
                                            Err(err) => {
                                                eprintln!("error: {err}");
                                                had_errors = true;
                                            }
                                        }
                                    }
                                }
                            } else {
                                match rm_out {
                                    Ok(o) => {
                                        let stderr =
                                            String::from_utf8_lossy(&o.stderr).trim().to_string();
                                        let stdout =
                                            String::from_utf8_lossy(&o.stdout).trim().to_string();
                                        let msg = if !stderr.is_empty() {
                                            stderr
                                        } else if !stdout.is_empty() {
                                            stdout
                                        } else {
                                            format!("exit status {}", o.status)
                                        };
                                        eprintln!("error: could not remove {display_path}: {msg}");
                                        had_errors = true;
                                    }
                                    Err(e) => {
                                        eprintln!("error: could not remove {display_path}: {e}");
                                        had_errors = true;
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    if needs_worktree_prune {
        let _ = std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .output();
    }

    if !is_linked
        && sweep_orphaned_wip_branches(
            root,
            &mut ctx,
            &all_worktrees,
            &removed_wt_paths,
            &preexisting_wt_ids,
            skip_id,
            dry_run,
            quiet,
        )
    {
        had_errors = true;
    }

    if !quiet && !is_linked {
        report_other_worktrees_with_ctx(root, &mut ctx, &all_worktrees);
    }

    if !is_linked
        && run_clean_surfaces_at(
            root,
            older_than_days,
            dry_run,
            quiet,
            std::time::SystemTime::now(),
        )
    {
        had_errors = true;
    }

    if !is_linked {
        let (passed_freed, passed_err) =
            sweep_expired_passed_trees(root, cache_config.now, dry_run, quiet);
        freed_bytes += passed_freed;
        if passed_err {
            had_errors = true;
        }

        let (arc_runs, arc_reqs, arc_bytes, arc_err) = archive_cold_runs_and_requests(
            root,
            older_than_days,
            skip_id,
            cache_config.now,
            dry_run,
            quiet,
        );
        archived_runs += arc_runs;
        archived_requests += arc_reqs;
        archived_bytes += arc_bytes;
        if arc_err {
            had_errors = true;
        }

        let (exp_archive_count, exp_archive_freed, exp_archive_err) =
            sweep_expired_archive_entries(root, cache_config.now, dry_run, quiet);
        expired_archive_entries += exp_archive_count;
        freed_bytes += exp_archive_freed;
        if exp_archive_err {
            had_errors = true;
        }

        let (swept_count, swept_freed, swept_err) =
            sweep_old_transient_logs(root, older_than_days, cache_config.now, dry_run, quiet);
        swept_transient_files += swept_count;
        freed_bytes += swept_freed;
        if swept_err {
            had_errors = true;
        }

        let (log_freed, log_err) =
            truncate_log_file_if_oversized(&wt_dir.join("clean.log"), CLEAN_LOG_MAX_BYTES, dry_run);
        freed_bytes += log_freed;
        if log_err {
            had_errors = true;
        }
    }

    let (cache_freed, cache_err) =
        clean_caches_with_config(root, include_caches, cache_config, dry_run, quiet);
    freed_bytes += cache_freed;
    if cache_err {
        had_errors = true;
    }

    CleanRepoStats {
        removed_worktrees,
        freed_bytes,
        had_errors,
        archived_runs,
        archived_requests,
        archived_bytes,
        expired_archive_entries,
        swept_transient_files,
    }
}

/// Retention period in days for archived entries under `.wt/archive/` before automatic expiration.
pub const ARCHIVE_RETENTION_DAYS: u64 = 3;

/// Canonical per-run sidecar extensions stored directly under `.wt/` as `<id>.<ext>`.
///
/// Ordered with `"start.json"` last so archival moves every other sidecar before renaming
/// `<id>.start.json`, preventing concurrent readers from observing a half-moved run.
pub const RUN_ARTIFACT_EXTENSIONS: &[&str] = &[
    "json",
    "report.json",
    "report.md",
    "log",
    "setup.log",
    "task.md",
    "verdict.json",
    "checks.json",
    "model-review.json",
    "fixround.json",
    "fix.report.json",
    "hold.json",
    "reported.json",
    "removed.json",
    "refused.json",
    "tags.json",
    "edit.json",
    "dispatch.out",
    "edit-finish.out",
    "start.json",
];

/// Collects all existing per-run artifact files for `id` under `wt_dir` (including
/// `.wt/tasks/<id>.md` if present), returning `(source_path, archive_relative_path, size_bytes)`
/// with `<id>.start.json` ordered strictly last.
pub fn collect_run_artifacts(
    wt_dir: &Path,
    id: &str,
) -> Result<Vec<(PathBuf, PathBuf, u64)>, String> {
    let mut artifacts = Vec::new();
    for &ext in RUN_ARTIFACT_EXTENSIONS {
        if ext == "start.json" {
            continue;
        }
        let file_name = format!("{id}.{ext}");
        let src = wt_dir.join(&file_name);
        match std::fs::symlink_metadata(&src) {
            Ok(meta) => artifacts.push((src, PathBuf::from(file_name), meta.len())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("could not inspect {}: {e}", src.display())),
        }
    }

    let task_file = wt_dir.join("tasks").join(format!("{id}.md"));
    match std::fs::symlink_metadata(&task_file) {
        Ok(meta) => artifacts.push((
            task_file,
            PathBuf::from("tasks").join(format!("{id}.md")),
            meta.len(),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("could not inspect {}: {e}", task_file.display())),
    }

    let start_name = format!("{id}.start.json");
    let start_src = wt_dir.join(&start_name);
    match std::fs::symlink_metadata(&start_src) {
        Ok(meta) => artifacts.push((start_src, PathBuf::from(start_name), meta.len())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("could not inspect {}: {e}", start_src.display())),
    }

    Ok(artifacts)
}

fn format_utc_year_month_secs(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    format!("{year:04}-{m:02}")
}

fn format_utc_year_month(ts: std::time::SystemTime) -> Result<String, String> {
    let secs = unix_secs_from_system_time(ts)?;
    Ok(format_utc_year_month_secs(secs))
}

fn is_safe_single_component(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && !id.contains('/')
        && !id.contains('\\')
        && !id.contains('\0')
}

fn dir_has_core_run_file(dir: &Path, id: &str) -> bool {
    dir.is_dir()
        && [
            format!("{id}.start.json"),
            format!("{id}.json"),
            format!("{id}.report.json"),
            format!("{id}.report.md"),
            format!("{id}.log"),
        ]
        .iter()
        .any(|name| dir.join(name).is_file())
}

/// Looks up an archived run directory for `id` under `<records_dir>/archive/*/<id>/`.
///
/// Intended strictly for explicit single-ID cold-read fallbacks (never called during poll loops).
/// Returns the newest matching `<YYYY-MM>/<id>` (or `<YYYY-MM>/<id>-<n>` on same-month collision).
pub fn find_archived_run_dir(records_dir: &Path, id: &str) -> Option<PathBuf> {
    if !is_safe_single_component(id) {
        return None;
    }
    let archive_root = records_dir.join("archive");
    let entries = std::fs::read_dir(&archive_root).ok()?;
    let mut buckets: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let ft = entry.file_type().ok()?;
            if !ft.is_dir() {
                return None;
            }
            let name = entry.file_name().to_str()?.to_string();
            Some((name, entry.path()))
        })
        .collect();
    buckets.sort_by(|a, b| b.0.cmp(&a.0));

    for (_, bucket_path) in buckets {
        let base_dir = bucket_path.join(id);
        let mut best_collision: Option<PathBuf> = None;
        let mut suffix: u64 = 2;
        loop {
            let candidate = bucket_path.join(format!("{id}-{suffix}"));
            if !candidate.exists() {
                break;
            }
            if dir_has_core_run_file(&candidate, id) {
                best_collision = Some(candidate);
            }
            suffix += 1;
        }
        if let Some(found) = best_collision {
            return Some(found);
        }
        if dir_has_core_run_file(&base_dir, id) {
            return Some(base_dir);
        }
    }
    None
}

fn is_mtime_older_than_days(
    mtime: std::time::SystemTime,
    older_than_days: u64,
    now: std::time::SystemTime,
) -> bool {
    if older_than_days == 0 {
        return true;
    }
    let threshold = std::time::Duration::from_secs(older_than_days.saturating_mul(86_400));
    now.duration_since(mtime).is_ok_and(|age| age > threshold)
}

fn run_finish_mtime(wt_dir: &Path, id: &str) -> Option<std::time::SystemTime> {
    let mut newest: Option<std::time::SystemTime> = None;
    for ext in ["json", "report.json", "start.json"] {
        let path = wt_dir.join(format!("{id}.{ext}"));
        if let Ok(mtime) = std::fs::metadata(&path).and_then(|m| m.modified()) {
            if newest.is_none_or(|cur| mtime > cur) {
                newest = Some(mtime);
            }
        }
    }
    newest
}

fn path_is_absent(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
}

fn resolve_run_archive_dest_dir(archive_month_dir: &Path, id: &str) -> PathBuf {
    let base = archive_month_dir.join(id);
    if !base.join(format!("{id}.start.json")).exists() {
        return base;
    }
    let mut suffix: u64 = 2;
    loop {
        let candidate = archive_month_dir.join(format!("{id}-{suffix}"));
        if !candidate.exists() {
            return candidate;
        }
        suffix += 1;
    }
}

fn archive_single_run_with_rename<F>(
    wt_dir: &Path,
    id: &str,
    dest_dir: &Path,
    mut rename_fn: F,
) -> Result<(usize, u64), String>
where
    F: FnMut(&Path, &Path) -> std::io::Result<()>,
{
    let artifacts = collect_run_artifacts(wt_dir, id)?;
    if artifacts.is_empty() {
        return Ok((0, 0));
    }
    std::fs::create_dir_all(dest_dir)
        .map_err(|e| format!("could not create {}: {e}", dest_dir.display()))?;
    let mut moved_files = 0usize;
    let mut moved_bytes = 0u64;
    for (src, rel, size) in artifacts {
        let dst = dest_dir.join(&rel);
        if let Some(parent) = dst.parent() {
            if parent != dest_dir {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("could not create {}: {e}", parent.display()))?;
            }
        }
        match rename_fn(&src, &dst) {
            Ok(()) => {
                moved_files += 1;
                moved_bytes += size;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!(
                    "could not rename {} to {}: {e}",
                    src.display(),
                    dst.display()
                ));
            }
        }
    }
    Ok((moved_files, moved_bytes))
}

fn request_name_from_combined_file(name: &str) -> Option<&str> {
    if let Some(req) = name.strip_suffix(".published.json") {
        if !req.is_empty() {
            return Some(req);
        }
    } else if let Some(req) = name.strip_suffix(".attempt.json") {
        if !req.is_empty() {
            return Some(req);
        }
    } else if let Some(req) = name.strip_suffix(".json") {
        if !req.is_empty() {
            return Some(req);
        }
    }
    None
}

fn archive_cold_runs_and_requests(
    root: &Path,
    older_than_days: u64,
    skip_id: Option<&str>,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> (usize, usize, u64, bool) {
    let wt_dir = root.join(".wt");
    let entries = match std::fs::read_dir(&wt_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, 0, 0, false),
        Err(e) => {
            eprintln!("error: could not read {}: {e}", wt_dir.display());
            return (0, 0, 0, true);
        }
    };

    let mut had_errors = false;
    let mut start_run_ids: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if let Some(id) = name_str.strip_suffix(".start.json") {
            if !id.is_empty() && is_safe_single_component(id) {
                start_run_ids.push(id.to_string());
            }
        }
    }
    start_run_ids.sort();

    let combined_dir = wt_dir.join("combined");
    let mut combined_requests: Vec<String> = Vec::new();
    if let Ok(comb_entries) = std::fs::read_dir(&combined_dir) {
        let mut seen_comb = HashSet::new();
        for entry in comb_entries.flatten() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if let Some(req) = request_name_from_combined_file(name_str) {
                if seen_comb.insert(req.to_string()) {
                    combined_requests.push(req.to_string());
                }
            }
        }
    }
    combined_requests.sort();

    if start_run_ids.is_empty() && combined_requests.is_empty() {
        return (0, 0, 0, false);
    }

    let mut start_records: HashMap<String, serde_json::Value> = HashMap::new();
    let mut run_to_request: HashMap<String, String> = HashMap::new();
    let mut all_requests: HashSet<String> = combined_requests.iter().cloned().collect();
    let mut request_constituent_runs: HashMap<String, HashSet<String>> = HashMap::new();

    for id in &start_run_ids {
        if let Ok(Some(val)) = read_start_record(root, id) {
            if let Some(req) = val
                .get("request")
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                let req_owned = req.to_string();
                all_requests.insert(req_owned.clone());
                run_to_request.insert(id.clone(), req_owned.clone());
                request_constituent_runs
                    .entry(req_owned)
                    .or_default()
                    .insert(id.clone());
            }
            start_records.insert(id.clone(), val);
        }
    }

    let mut active_requests: HashSet<String> = HashSet::new();
    let mut unparseable_requests: HashSet<String> = HashSet::new();
    for req in &all_requests {
        match crate::requests::load_published_record(root, req) {
            Ok(published) => {
                if published.landed_head.is_none() && published.archived_at.is_none() {
                    active_requests.insert(req.clone());
                }
            }
            Err(err) => {
                eprintln!("error: {err}");
                had_errors = true;
                active_requests.insert(req.clone());
                unparseable_requests.insert(req.clone());
            }
        }
    }

    let mut protected_run_ids_lower: HashSet<String> = HashSet::new();
    for req in &combined_requests {
        let is_active = active_requests.contains(req);
        match crate::requests::load_combine_record(root, req) {
            Ok(Some(rec)) => {
                for r in &rec.runs {
                    request_constituent_runs
                        .entry(req.clone())
                        .or_default()
                        .insert(r.id.clone());
                    if is_active {
                        protected_run_ids_lower.insert(r.id.to_ascii_lowercase());
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("error: {err}");
                had_errors = true;
                unparseable_requests.insert(req.clone());
            }
        }
        match crate::requests::load_attempt_record(root, req) {
            Ok(Some(attempt)) => {
                for r in &attempt.runs {
                    request_constituent_runs
                        .entry(req.clone())
                        .or_default()
                        .insert(r.id.clone());
                    if is_active {
                        protected_run_ids_lower.insert(r.id.to_ascii_lowercase());
                    }
                }
            }
            Ok(None) => {}
            Err(err) => {
                eprintln!("error: {err}");
                had_errors = true;
                unparseable_requests.insert(req.clone());
            }
        }
    }

    let mut archived_runs = 0usize;
    let mut archived_requests = 0usize;
    let mut archived_bytes = 0u64;
    let mut archived_run_ids_lower: HashSet<String> = HashSet::new();

    for id in &start_run_ids {
        if skip_id == Some(id.as_str()) {
            continue;
        }
        if !path_is_absent(&wt_dir.join(id)) {
            continue;
        }
        let Some(start_val) = start_records.get(id) else {
            continue;
        };
        if !matches!(run_process_alive(start_val), Ok(false)) {
            continue;
        }
        if !path_is_absent(&wt_dir.join(format!("{id}.hold.json"))) {
            continue;
        }
        if protected_run_ids_lower.contains(&id.to_ascii_lowercase()) {
            continue;
        }
        if let Some(req) = run_to_request.get(id) {
            if active_requests.contains(req) {
                continue;
            }
        }
        let Some(finish_mtime) = run_finish_mtime(&wt_dir, id) else {
            continue;
        };
        if !is_mtime_older_than_days(finish_mtime, older_than_days, now) {
            continue;
        }
        let year_month = match format_utc_year_month(finish_mtime) {
            Ok(ym) => ym,
            Err(err) => {
                eprintln!("error: could not archive run {id}: {err}");
                had_errors = true;
                continue;
            }
        };

        if dry_run {
            match collect_run_artifacts(&wt_dir, id) {
                Ok(artifacts) if !artifacts.is_empty() => {
                    let bytes: u64 = artifacts.iter().map(|(_, _, sz)| *sz).sum();
                    archived_runs += 1;
                    archived_bytes += bytes;
                    archived_run_ids_lower.insert(id.to_ascii_lowercase());
                }
                Ok(_) => {}
                Err(err) => {
                    eprintln!("error: could not archive run {id}: {err}");
                    had_errors = true;
                }
            }
        } else {
            let month_dir = wt_dir.join("archive").join(&year_month);
            let dest_dir = resolve_run_archive_dest_dir(&month_dir, id);
            match archive_single_run_with_rename(&wt_dir, id, &dest_dir, |src, dst| {
                std::fs::rename(src, dst)
            }) {
                Ok((moved_files, moved_bytes)) if moved_files > 0 => {
                    if let Err(e) = set_path_mtime(&dest_dir, now) {
                        eprintln!(
                            "error: could not update mtime for {}: {e}",
                            dest_dir.display()
                        );
                        had_errors = true;
                    }
                    archived_runs += 1;
                    archived_bytes += moved_bytes;
                    archived_run_ids_lower.insert(id.to_ascii_lowercase());
                }
                Ok(_) => {}
                Err(err) => {
                    eprintln!("error: could not archive run {id}: {err}");
                    had_errors = true;
                }
            }
        }
    }

    let remaining_flat_run_ids_lower: HashSet<String> = start_run_ids
        .iter()
        .map(|id| id.to_ascii_lowercase())
        .filter(|lower| !archived_run_ids_lower.contains(lower))
        .collect();

    for req in &combined_requests {
        if active_requests.contains(req) || unparseable_requests.contains(req) {
            continue;
        }
        if !path_is_absent(&wt_dir.join(format!("combine-{req}"))) {
            continue;
        }
        let mut any_constituent_remaining = false;
        if let Some(runs) = request_constituent_runs.get(req) {
            for run_id in runs {
                let lower = run_id.to_ascii_lowercase();
                if remaining_flat_run_ids_lower.contains(&lower) {
                    any_constituent_remaining = true;
                    break;
                }
                if !dry_run
                    && (!path_is_absent(&wt_dir.join(format!("{run_id}.start.json")))
                        || !path_is_absent(&wt_dir.join(run_id)))
                {
                    any_constituent_remaining = true;
                    break;
                }
            }
        }
        if any_constituent_remaining {
            continue;
        }

        let pub_path = combined_dir.join(format!("{req}.published.json"));
        let Ok(pub_mtime) = std::fs::metadata(&pub_path).and_then(|m| m.modified()) else {
            continue;
        };
        if !is_mtime_older_than_days(pub_mtime, older_than_days, now) {
            continue;
        }
        let year_month = match format_utc_year_month(pub_mtime) {
            Ok(ym) => ym,
            Err(err) => {
                eprintln!("error: could not archive request {req}: {err}");
                had_errors = true;
                continue;
            }
        };

        let mut req_files: Vec<(PathBuf, String, u64)> = Vec::new();
        let mut inspect_err = false;
        for ext in ["json", "attempt.json", "published.json"] {
            let file_name = format!("{req}.{ext}");
            let src = combined_dir.join(&file_name);
            match std::fs::symlink_metadata(&src) {
                Ok(meta) => req_files.push((src, file_name, meta.len())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!("error: could not inspect {}: {e}", src.display());
                    had_errors = true;
                    inspect_err = true;
                    break;
                }
            }
        }
        if inspect_err || req_files.is_empty() {
            continue;
        }

        if dry_run {
            let bytes: u64 = req_files.iter().map(|(_, _, sz)| *sz).sum();
            archived_requests += 1;
            archived_bytes += bytes;
        } else {
            let dest_dir = wt_dir.join("archive").join(&year_month).join("combined");
            if let Err(e) = std::fs::create_dir_all(&dest_dir) {
                eprintln!("error: could not create {}: {e}", dest_dir.display());
                had_errors = true;
                continue;
            }
            let mut req_moved_bytes = 0u64;
            let mut req_failed = false;
            for (src, file_name, size) in req_files {
                let dst = dest_dir.join(&file_name);
                match std::fs::rename(&src, &dst) {
                    Ok(()) => {
                        req_moved_bytes += size;
                        if let Err(e) = set_path_mtime(&dst, now) {
                            eprintln!("error: could not update mtime for {}: {e}", dst.display());
                            had_errors = true;
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        eprintln!(
                            "error: could not rename {} to {}: {e}",
                            src.display(),
                            dst.display()
                        );
                        had_errors = true;
                        req_failed = true;
                        break;
                    }
                }
            }
            if !req_failed {
                archived_requests += 1;
                archived_bytes += req_moved_bytes;
            }
        }
    }

    if !quiet && (archived_runs > 0 || archived_requests > 0) {
        let verb = if dry_run { "would archive" } else { "archived" };
        let runs_part = if archived_runs == 1 {
            "1 cold run".to_string()
        } else {
            format!("{archived_runs} cold runs")
        };
        let reqs_part = if archived_requests == 1 {
            "1 completed request".to_string()
        } else {
            format!("{archived_requests} completed requests")
        };
        let summary = match (archived_runs > 0, archived_requests > 0) {
            (true, true) => format!("{runs_part} and {reqs_part}"),
            (true, false) => runs_part,
            (false, true) => reqs_part,
            (false, false) => String::new(),
        };
        println!(
            "{verb} {summary} into .wt/archive/ ({})",
            format_size(archived_bytes)
        );
    }

    (archived_runs, archived_requests, archived_bytes, had_errors)
}

#[cfg(unix)]
fn set_path_mtime(path: &Path, time: std::time::SystemTime) -> std::io::Result<()> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let (tv_sec, tv_nsec) = match time.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => (d.as_secs() as libc::time_t, d.subsec_nanos() as _),
        Err(e) => {
            let d = e.duration();
            let secs = d.as_secs() as libc::time_t;
            let nanos = d.subsec_nanos() as i64;
            if nanos == 0 {
                (-secs, 0 as _)
            } else {
                (-secs - 1, (1_000_000_000 - nanos) as _)
            }
        }
    };
    let times = [
        libc::timespec {
            tv_sec: 0,
            tv_nsec: libc::UTIME_OMIT,
        },
        libc::timespec { tv_sec, tv_nsec },
    ];
    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;
    // SAFETY: `c_path` is a valid NUL-terminated C string and `times` is a 2-element timespec array.
    let rc = unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            c_path.as_ptr(),
            times.as_ptr(),
            libc::AT_SYMLINK_NOFOLLOW,
        )
    };
    if rc == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}

#[cfg(not(unix))]
fn set_path_mtime(path: &Path, time: std::time::SystemTime) -> std::io::Result<()> {
    if path.is_dir() {
        return Ok(());
    }
    let file = std::fs::OpenOptions::new().write(true).open(path)?;
    file.set_modified(time)
}

fn is_year_month_dir_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return false;
    }
    if !bytes[0..4].iter().all(u8::is_ascii_digit) || !bytes[5..7].iter().all(u8::is_ascii_digit) {
        return false;
    }
    matches!(
        &name[5..7],
        "01" | "02" | "03" | "04" | "05" | "06" | "07" | "08" | "09" | "10" | "11" | "12"
    )
}

fn is_archive_entry_expired(mtime: std::time::SystemTime, now: std::time::SystemTime) -> bool {
    let threshold = std::time::Duration::from_secs(ARCHIVE_RETENTION_DAYS.saturating_mul(86_400));
    now.duration_since(mtime).is_ok_and(|age| age >= threshold)
}

fn remove_dir_if_empty(dir: &Path, had_errors: &mut bool) {
    let mut entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            eprintln!("error: could not read {}: {e}", dir.display());
            *had_errors = true;
            return;
        }
    };
    if entries.next().is_some() {
        return;
    }
    match std::fs::remove_dir(dir) {
        Ok(()) => {}
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound
                    | std::io::ErrorKind::DirectoryNotEmpty
                    | std::io::ErrorKind::AlreadyExists
            ) => {}
        Err(e) => {
            eprintln!("error: could not remove {}: {e}", dir.display());
            *had_errors = true;
        }
    }
}

fn read_sorted_dir_entries(dir: &Path) -> std::io::Result<Vec<(String, PathBuf)>> {
    let entries = std::fs::read_dir(dir)?;
    let mut list: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            Some((name, entry.path()))
        })
        .collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(list)
}

fn sweep_expired_archive_entries(
    root: &Path,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> (usize, u64, bool) {
    let archive_root = root.join(".wt").join("archive");
    let top_entries = match read_sorted_dir_entries(&archive_root) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, 0, false),
        Err(e) => {
            eprintln!("error: could not read {}: {e}", archive_root.display());
            return (0, 0, true);
        }
    };

    let mut expired_count = 0usize;
    let mut freed_bytes = 0u64;
    let mut had_errors = false;

    for (name, path) in top_entries {
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => {
                eprintln!("error: could not inspect {}: {e}", path.display());
                had_errors = true;
                continue;
            }
        };
        if !meta.file_type().is_dir() {
            continue;
        }

        if is_year_month_dir_name(&name) {
            let sub_entries = match read_sorted_dir_entries(&path) {
                Ok(entries) => entries,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => {
                    eprintln!("error: could not read {}: {e}", path.display());
                    had_errors = true;
                    continue;
                }
            };

            for (sub_name, sub_path) in sub_entries {
                let sub_meta = match std::fs::symlink_metadata(&sub_path) {
                    Ok(m) => m,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(e) => {
                        eprintln!("error: could not inspect {}: {e}", sub_path.display());
                        had_errors = true;
                        continue;
                    }
                };
                if !sub_meta.file_type().is_dir() {
                    continue;
                }

                if sub_name == "combined" {
                    let combined_entries = match read_sorted_dir_entries(&sub_path) {
                        Ok(entries) => entries,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(e) => {
                            eprintln!("error: could not read {}: {e}", sub_path.display());
                            had_errors = true;
                            continue;
                        }
                    };
                    for (_, file_path) in combined_entries {
                        let file_meta = match std::fs::symlink_metadata(&file_path) {
                            Ok(m) => m,
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                            Err(e) => {
                                eprintln!("error: could not inspect {}: {e}", file_path.display());
                                had_errors = true;
                                continue;
                            }
                        };
                        if !file_meta.file_type().is_file() {
                            continue;
                        }
                        let mtime = match file_meta.modified() {
                            Ok(m) => m,
                            Err(e) => {
                                eprintln!(
                                    "error: could not read mtime for {}: {e}",
                                    file_path.display()
                                );
                                had_errors = true;
                                continue;
                            }
                        };
                        if !is_archive_entry_expired(mtime, now) {
                            continue;
                        }
                        let size = file_meta.len();
                        if dry_run {
                            expired_count += 1;
                            freed_bytes += size;
                        } else {
                            match std::fs::remove_file(&file_path) {
                                Ok(()) => {
                                    expired_count += 1;
                                    freed_bytes += size;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                Err(e) => {
                                    eprintln!(
                                        "error: could not remove {}: {e}",
                                        file_path.display()
                                    );
                                    had_errors = true;
                                }
                            }
                        }
                    }
                    if !dry_run {
                        remove_dir_if_empty(&sub_path, &mut had_errors);
                    }
                } else {
                    let mtime = match sub_meta.modified() {
                        Ok(m) => m,
                        Err(e) => {
                            eprintln!(
                                "error: could not read mtime for {}: {e}",
                                sub_path.display()
                            );
                            had_errors = true;
                            continue;
                        }
                    };
                    if !is_archive_entry_expired(mtime, now) {
                        continue;
                    }
                    let size = dir_size(&sub_path);
                    if dry_run {
                        expired_count += 1;
                        freed_bytes += size;
                    } else {
                        match std::fs::remove_dir_all(&sub_path) {
                            Ok(()) => {
                                expired_count += 1;
                                freed_bytes += size;
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                            Err(e) => {
                                eprintln!("error: could not remove {}: {e}", sub_path.display());
                                had_errors = true;
                            }
                        }
                    }
                }
            }

            if !dry_run {
                remove_dir_if_empty(&path, &mut had_errors);
            }
        } else {
            let mtime = match meta.modified() {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("error: could not read mtime for {}: {e}", path.display());
                    had_errors = true;
                    continue;
                }
            };
            if !is_archive_entry_expired(mtime, now) {
                continue;
            }
            let size = dir_size(&path);
            if dry_run {
                expired_count += 1;
                freed_bytes += size;
            } else {
                match std::fs::remove_dir_all(&path) {
                    Ok(()) => {
                        expired_count += 1;
                        freed_bytes += size;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        eprintln!("error: could not remove {}: {e}", path.display());
                        had_errors = true;
                    }
                }
            }
        }
    }

    if !dry_run {
        remove_dir_if_empty(&archive_root, &mut had_errors);
    }

    if expired_count > 0 && !quiet {
        let verb = if dry_run { "would remove" } else { "removed" };
        let noun = if expired_count == 1 {
            "expired archive entry"
        } else {
            "expired archive entries"
        };
        println!(
            "{verb} {expired_count} {noun} ({})",
            format_size(freed_bytes)
        );
    }

    (expired_count, freed_bytes, had_errors)
}

enum TransientWtEntry {
    Log,
    CombineLock(String),
}

fn classify_transient_wt_entry(wt_dir: &Path, name: &str) -> Option<TransientWtEntry> {
    if let Some(rest) = name
        .strip_prefix("bash-")
        .and_then(|s| s.strip_suffix(".log"))
    {
        if !rest.is_empty() {
            let stem = name.strip_suffix(".log")?;
            if path_is_absent(&wt_dir.join(format!("{stem}.start.json"))) {
                return Some(TransientWtEntry::Log);
            }
        }
        return None;
    }
    if let Some(rest) = name
        .strip_prefix("land-")
        .and_then(|s| s.strip_suffix(".check.log"))
    {
        if !rest.is_empty() {
            return Some(TransientWtEntry::Log);
        }
        return None;
    }
    for prefix in ["land-", "init-", "combine-"] {
        if let Some(rest) = name
            .strip_prefix(prefix)
            .and_then(|s| s.strip_suffix(".setup.log"))
        {
            if !rest.is_empty() {
                let stem = name.strip_suffix(".setup.log")?;
                if path_is_absent(&wt_dir.join(format!("{stem}.start.json"))) {
                    return Some(TransientWtEntry::Log);
                }
            }
            return None;
        }
    }
    if let Some(req) = name
        .strip_prefix("combine-")
        .and_then(|s| s.strip_suffix(".lock"))
    {
        if !req.is_empty() {
            return Some(TransientWtEntry::CombineLock(req.to_string()));
        }
    }
    None
}

fn sweep_old_transient_logs(
    root: &Path,
    older_than_days: u64,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> (usize, u64, bool) {
    let wt_dir = root.join(".wt");
    let entries = match std::fs::read_dir(&wt_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, 0, false),
        Err(e) => {
            eprintln!("error: could not read {}: {e}", wt_dir.display());
            return (0, 0, true);
        }
    };

    let mut candidates: Vec<(String, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_str()?.to_string();
            Some((name, entry.path()))
        })
        .collect();
    candidates.sort_by(|a, b| a.0.cmp(&b.0));

    let mut swept_count = 0usize;
    let mut freed_bytes = 0u64;
    let mut had_errors = false;

    for (name, path) in candidates {
        let Some(kind) = classify_transient_wt_entry(&wt_dir, &name) else {
            continue;
        };
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }
        let Ok(mtime) = meta.modified() else {
            continue;
        };
        if !is_mtime_older_than_days(mtime, older_than_days, now) {
            continue;
        }
        let size = meta.len();

        match kind {
            TransientWtEntry::Log => {
                if dry_run {
                    swept_count += 1;
                    freed_bytes += size;
                } else {
                    match std::fs::remove_file(&path) {
                        Ok(()) => {
                            swept_count += 1;
                            freed_bytes += size;
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                        Err(e) => {
                            eprintln!("error: could not remove {}: {e}", path.display());
                            had_errors = true;
                        }
                    }
                }
            }
            TransientWtEntry::CombineLock(req) => {
                let combine_wt = wt_dir.join(format!("combine-{req}"));
                if !path_is_absent(&combine_wt) {
                    continue;
                }
                if dry_run {
                    match is_worktree_lock_active(&path) {
                        Ok(false) => {
                            swept_count += 1;
                            freed_bytes += size;
                        }
                        Ok(true) => {}
                        Err(err) => {
                            eprintln!("error: {err}");
                            had_errors = true;
                        }
                    }
                } else {
                    match try_acquire_worktree_lock(&path) {
                        Ok(Some(_guard)) => {
                            if !path_is_absent(&combine_wt) {
                                continue;
                            }
                            match std::fs::remove_file(&path) {
                                Ok(()) => {
                                    swept_count += 1;
                                    freed_bytes += size;
                                }
                                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                                Err(e) => {
                                    eprintln!("error: could not remove {}: {e}", path.display());
                                    had_errors = true;
                                }
                            }
                        }
                        Ok(None) => {}
                        Err(err) => {
                            eprintln!("error: {err}");
                            had_errors = true;
                        }
                    }
                }
            }
        }
    }

    if swept_count > 0 && !quiet {
        let verb = if dry_run { "would remove" } else { "removed" };
        let noun = if swept_count == 1 {
            "transient log/lock"
        } else {
            "transient logs/locks"
        };
        println!(
            "{verb} {swept_count} old {noun} ({})",
            format_size(freed_bytes)
        );
    }

    (swept_count, freed_bytes, had_errors)
}

/// Maximum size in bytes retained for `.wt/clean.log` after cleanup truncation (1 MiB).
pub const CLEAN_LOG_MAX_BYTES: u64 = 1024 * 1024;

#[allow(clippy::too_many_arguments)]
fn sweep_orphaned_wip_branches(
    root: &Path,
    ctx: &mut CleanContext<'_>,
    all_worktrees: &[GitWorktreeInfo],
    removed_wt_paths: &HashSet<PathBuf>,
    preexisting_wt_ids: &HashSet<String>,
    skip_id: Option<&str>,
    dry_run: bool,
    quiet: bool,
) -> bool {
    let mut had_errors = false;
    let mut branches: Vec<String> = ctx.wip_branch_tips.keys().cloned().collect();
    branches.sort();

    let wt_dir = root.join(".wt");
    for branch_name in branches {
        let Some(id) = branch_name.strip_prefix("wip/") else {
            continue;
        };
        if id.is_empty() || skip_id == Some(id) {
            continue;
        }
        if preexisting_wt_ids.contains(id) || wt_dir.join(id).exists() {
            continue;
        }
        let mut checked_out = false;
        let mut canon_failed = false;
        for wt in all_worktrees {
            if wt.branch.as_deref() != Some(branch_name.as_str()) {
                continue;
            }
            match canonicalize_worktree_if_present(&wt.path) {
                Ok(Some(wt_canon)) => {
                    if !removed_wt_paths.contains(&wt_canon) {
                        checked_out = true;
                        break;
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    eprintln!("error: {err} (while checking branch {branch_name})");
                    had_errors = true;
                    canon_failed = true;
                    break;
                }
            }
        }
        if checked_out || canon_failed || is_run_record_active(root, id) {
            continue;
        }

        let verdict_path = wt_dir.join(format!("{id}.verdict.json"));
        let verdict = match read_verdict_file(&verdict_path) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("error: {err}");
                had_errors = true;
                continue;
            }
        };

        let delete_reason = match verdict.as_deref() {
            Some(v @ ("redone" | "dismissed")) => Some(format!("verdict {v}")),
            _ => {
                let summary_path = wt_dir.join(format!("{id}.json"));
                let is_no_changes = std::fs::read_to_string(&summary_path)
                    .ok()
                    .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
                    .is_some_and(|v| {
                        v.get("outcome").and_then(|o| o.as_str()) == Some("no_changes")
                    });
                if is_no_changes {
                    Some("no changes".to_string())
                } else {
                    match ctx.check_run_merged(id) {
                        Ok(Some(RemovalReason::Merged)) => Some("merged".to_string()),
                        Ok(_) => None,
                        Err(err) => {
                            eprintln!("error: {err}");
                            had_errors = true;
                            continue;
                        }
                    }
                }
            }
        };

        let Some(reason) = delete_reason else {
            continue;
        };

        if dry_run {
            if !quiet {
                println!("would delete branch {branch_name} ({reason})");
            }
        } else {
            let del_out = std::process::Command::new("git")
                .args(["branch", "-D", &branch_name])
                .current_dir(root)
                .output();
            match del_out {
                Ok(o) if o.status.success() => {
                    ctx.remove_branch(&branch_name);
                    if !quiet {
                        println!("deleted branch {branch_name} ({reason})");
                    }
                }
                Ok(o) => {
                    eprintln!(
                        "error: could not delete branch {branch_name}: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                    had_errors = true;
                }
                Err(e) => {
                    eprintln!("error: could not delete branch {branch_name}: {e}");
                    had_errors = true;
                }
            }
        }
    }

    had_errors
}

fn sweep_expired_passed_trees(
    root: &Path,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> (u64, bool) {
    match sweep_expired_passed_trees_inner(root, now, dry_run, quiet) {
        Ok(res) => res,
        Err(err) => {
            eprintln!("error: {err}");
            (0, true)
        }
    }
}

fn sweep_expired_passed_trees_inner(
    root: &Path,
    now: std::time::SystemTime,
    dry_run: bool,
    quiet: bool,
) -> Result<(u64, bool), String> {
    let passed_dir = root.join(".wt").join("passed");
    let entries = match std::fs::read_dir(&passed_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((0, false)),
        Err(e) => {
            return Err(format!("could not read {}: {e}", passed_dir.display()));
        }
    };
    let now_secs = unix_secs_from_system_time(now)
        .map_err(|e| format!("cannot sweep {}: {e}", passed_dir.display()))?;
    let mut freed_bytes = 0u64;
    let mut had_errors = false;
    let mut removed_count = 0usize;

    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.ends_with(".json") {
            continue;
        }
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if !meta.file_type().is_file() {
            continue;
        }

        let expired = match std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
            .and_then(|v| v.get("ts").and_then(|t| t.as_u64()))
        {
            Some(ts) => now_secs.saturating_sub(ts) > crate::passed_trees::MAX_AGE_SECS,
            None => meta
                .modified()
                .ok()
                .and_then(|mtime| now.duration_since(mtime).ok())
                .is_some_and(|age| age.as_secs() > crate::passed_trees::MAX_AGE_SECS),
        };
        if !expired {
            continue;
        }

        let size = meta.len();
        if dry_run {
            freed_bytes += size;
            removed_count += 1;
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => {
                    freed_bytes += size;
                    removed_count += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    eprintln!("error: could not remove {}: {e}", path.display());
                    had_errors = true;
                }
            }
        }
    }

    if removed_count > 0 && !quiet {
        let verb = if dry_run { "would remove" } else { "removed" };
        println!(
            "{verb} {removed_count} expired .wt/passed entries ({})",
            format_size(freed_bytes)
        );
    }

    Ok((freed_bytes, had_errors))
}

fn truncate_log_file_if_oversized(log_path: &Path, max_bytes: u64, dry_run: bool) -> (u64, bool) {
    use std::io::{Read, Seek, SeekFrom};

    let meta = match std::fs::symlink_metadata(log_path) {
        Ok(m) if m.file_type().is_file() => m,
        Ok(_) => return (0, false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, false),
        Err(e) => {
            eprintln!("error: could not inspect {}: {e}", log_path.display());
            return (0, true);
        }
    };
    let len = meta.len();
    if len <= max_bytes {
        return (0, false);
    }
    if dry_run {
        return (len.saturating_sub(max_bytes), false);
    }

    let mut file = match std::fs::File::open(log_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (0, false),
        Err(e) => {
            eprintln!("error: could not open {}: {e}", log_path.display());
            return (0, true);
        }
    };
    let start = len.saturating_sub(max_bytes);
    if let Err(e) = file.seek(SeekFrom::Start(start)) {
        eprintln!("error: could not seek {}: {e}", log_path.display());
        return (0, true);
    }
    let mut tail = Vec::new();
    if let Err(e) = file.read_to_end(&mut tail) {
        eprintln!("error: could not read {}: {e}", log_path.display());
        return (0, true);
    }
    let slice = if let Some(pos) = tail.iter().position(|&b| b == b'\n') {
        if pos + 1 < tail.len() {
            &tail[pos + 1..]
        } else {
            &tail[..]
        }
    } else {
        &tail[..]
    };
    let Some(parent) = log_path.parent() else {
        return (0, false);
    };
    let seq = LOCK_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = parent.join(format!("clean.log.tmp.{}.{seq}", std::process::id()));
    if let Err(e) = std::fs::write(&tmp_path, slice) {
        let _ = std::fs::remove_file(&tmp_path);
        eprintln!("error: could not write {}: {e}", tmp_path.display());
        return (0, true);
    }
    if let Err(e) = std::fs::rename(&tmp_path, log_path) {
        let _ = std::fs::remove_file(&tmp_path);
        eprintln!("error: could not replace {}: {e}", log_path.display());
        return (0, true);
    }
    (len.saturating_sub(slice.len() as u64), false)
}

/// Default threshold above which an idle `.wt/land-target` directory is pruned automatically.
pub const LAND_TARGET_AUTO_PRUNE_BYTES: u64 = 10 * 1024 * 1024 * 1024;

/// Default idle age in days after which `.wt/land-target` is pruned automatically.
pub const LAND_TARGET_STALE_DAYS: u64 = 7;

/// Default threshold above which an idle `.wt/base-check/target` directory is pruned automatically.
pub const BASE_CHECK_TARGET_AUTO_PRUNE_BYTES: u64 = 5 * 1024 * 1024 * 1024;

/// Default idle age in days after which `.wt/base-check/target` is pruned automatically.
pub const BASE_CHECK_TARGET_STALE_DAYS: u64 = 7;

/// Default idle age in days after which `.wt/sccache` is pruned automatically.
pub const SCCACHE_STALE_DAYS: u64 = 14;

/// Configurable thresholds and reference clock for automatic build-cache pruning.
#[derive(Debug, Clone, Copy)]
pub struct CachePruneConfig {
    pub land_target_max_bytes: u64,
    pub land_target_stale_days: u64,
    pub base_target_max_bytes: u64,
    pub base_target_stale_days: u64,
    pub sccache_stale_days: u64,
    pub now: std::time::SystemTime,
}

impl Default for CachePruneConfig {
    fn default() -> Self {
        Self {
            land_target_max_bytes: LAND_TARGET_AUTO_PRUNE_BYTES,
            land_target_stale_days: LAND_TARGET_STALE_DAYS,
            base_target_max_bytes: BASE_CHECK_TARGET_AUTO_PRUNE_BYTES,
            base_target_stale_days: BASE_CHECK_TARGET_STALE_DAYS,
            sccache_stale_days: SCCACHE_STALE_DAYS,
            now: std::time::SystemTime::now(),
        }
    }
}

/// Prunes `.wt/land-target` when idle and oversized or stale, `.wt/base-check/target` when idle and
/// oversized or stale, `.wt/sccache` when stale, and all caches when `include_caches` is true.
pub fn clean_caches_with_threshold(
    root: &Path,
    include_caches: bool,
    land_target_max_bytes: u64,
    dry_run: bool,
    quiet: bool,
) -> (u64, bool) {
    clean_caches_with_config(
        root,
        include_caches,
        CachePruneConfig {
            land_target_max_bytes,
            ..CachePruneConfig::default()
        },
        dry_run,
        quiet,
    )
}

/// Prunes idle build caches using explicit size and staleness thresholds.
pub fn clean_caches_with_config(
    root: &Path,
    include_caches: bool,
    config: CachePruneConfig,
    dry_run: bool,
    quiet: bool,
) -> (u64, bool) {
    let mut freed_bytes = 0u64;
    let mut had_errors = false;
    let wt_dir = root.join(".wt");

    let land_target = wt_dir.join("land-target");
    if land_target.exists() {
        let land_lock = wt_dir.join("land-check.lock");
        let (size, newest_file_mtime) = dir_size_and_newest_file_mtime(&land_target);
        let last_modified = newest_file_mtime.or_else(|| {
            std::fs::symlink_metadata(&land_target)
                .ok()
                .and_then(|m| m.modified().ok())
        });
        let is_oversized = size > config.land_target_max_bytes;
        let stale_threshold =
            std::time::Duration::from_secs(config.land_target_stale_days.saturating_mul(86400));
        let is_stale = last_modified.is_some_and(|mtime| {
            config
                .now
                .duration_since(mtime)
                .is_ok_and(|age| age > stale_threshold)
        });
        let should_prune = include_caches || is_oversized || is_stale;
        if should_prune {
            let reason = if include_caches {
                "cache"
            } else if is_oversized {
                "oversized cache"
            } else {
                "stale cache"
            };
            if dry_run {
                match is_worktree_lock_active(&land_lock) {
                    Ok(true) => {
                        if !quiet {
                            println!("kept .wt/land-target (in use)");
                        }
                    }
                    Ok(false) => {
                        if !quiet {
                            println!(
                                "would remove .wt/land-target ({reason}, {})",
                                format_size(size)
                            );
                        }
                        freed_bytes += size;
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        had_errors = true;
                    }
                }
            } else {
                match try_acquire_worktree_lock(&land_lock) {
                    Ok(Some(_guard)) => match std::fs::remove_dir_all(&land_target) {
                        Ok(()) => {
                            freed_bytes += size;
                            if !quiet {
                                println!(
                                    "removed .wt/land-target ({reason}, {})",
                                    format_size(size)
                                );
                            }
                        }
                        Err(err) => {
                            eprintln!("error: could not remove .wt/land-target: {err}");
                            had_errors = true;
                        }
                    },
                    Ok(None) => {
                        if !quiet {
                            println!("kept .wt/land-target (in use)");
                        }
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        had_errors = true;
                    }
                }
            }
        }
    }

    let base_target = wt_dir.join("base-check").join("target");
    if base_target.exists() {
        let base_lock = wt_dir.join("base-check.lock");
        let (size, newest_file_mtime) = dir_size_and_newest_file_mtime(&base_target);
        let last_modified = newest_file_mtime.or_else(|| {
            std::fs::symlink_metadata(&base_target)
                .ok()
                .and_then(|m| m.modified().ok())
        });
        let is_oversized = size > config.base_target_max_bytes;
        let stale_threshold =
            std::time::Duration::from_secs(config.base_target_stale_days.saturating_mul(86400));
        let is_stale = last_modified.is_some_and(|mtime| {
            config
                .now
                .duration_since(mtime)
                .is_ok_and(|age| age > stale_threshold)
        });
        let should_prune = include_caches || is_oversized || is_stale;
        if should_prune {
            let reason = if include_caches {
                "cache"
            } else if is_oversized {
                "oversized cache"
            } else {
                "stale cache"
            };
            if dry_run {
                match is_worktree_lock_active(&base_lock) {
                    Ok(true) => {
                        if !quiet {
                            println!("kept .wt/base-check/target (in use)");
                        }
                    }
                    Ok(false) => {
                        if !quiet {
                            println!(
                                "would remove .wt/base-check/target ({reason}, {})",
                                format_size(size)
                            );
                        }
                        freed_bytes += size;
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        had_errors = true;
                    }
                }
            } else {
                match try_acquire_worktree_lock(&base_lock) {
                    Ok(Some(_guard)) => match std::fs::remove_dir_all(&base_target) {
                        Ok(()) => {
                            freed_bytes += size;
                            if !quiet {
                                println!(
                                    "removed .wt/base-check/target ({reason}, {})",
                                    format_size(size)
                                );
                            }
                        }
                        Err(err) => {
                            eprintln!("error: could not remove .wt/base-check/target: {err}");
                            had_errors = true;
                        }
                    },
                    Ok(None) => {
                        if !quiet {
                            println!("kept .wt/base-check/target (in use)");
                        }
                    }
                    Err(err) => {
                        eprintln!("error: {err}");
                        had_errors = true;
                    }
                }
            }
        }
    }

    let sccache_dir = wt_dir.join("sccache");
    if sccache_dir.exists() {
        let (size, newest_file_mtime) = dir_size_and_newest_file_mtime(&sccache_dir);
        let last_modified = newest_file_mtime.or_else(|| {
            std::fs::symlink_metadata(&sccache_dir)
                .ok()
                .and_then(|m| m.modified().ok())
        });
        let stale_threshold =
            std::time::Duration::from_secs(config.sccache_stale_days.saturating_mul(86400));
        let is_stale = last_modified.is_some_and(|mtime| {
            config
                .now
                .duration_since(mtime)
                .is_ok_and(|age| age > stale_threshold)
        });
        if include_caches || is_stale {
            let reason = if include_caches {
                "cache"
            } else {
                "stale cache"
            };
            if dry_run {
                if !quiet {
                    println!("would remove .wt/sccache ({reason}, {})", format_size(size));
                }
                freed_bytes += size;
            } else {
                match std::fs::remove_dir_all(&sccache_dir) {
                    Ok(()) => {
                        freed_bytes += size;
                        if !quiet {
                            println!("removed .wt/sccache ({reason}, {})", format_size(size));
                        }
                    }
                    Err(err) => {
                        eprintln!("error: could not remove .wt/sccache: {err}");
                        had_errors = true;
                    }
                }
            }
        }
    }

    (freed_bytes, had_errors)
}

/// Number of bytes in one gibibyte (`1024^3`).
pub const GIB_BYTES: u64 = 1024 * 1024 * 1024;

/// Default available-disk threshold below which build caches are automatically pruned (5 GiB).
pub const DEFAULT_MIN_FREE_BYTES: u64 = 5 * GIB_BYTES;

/// Default hard minimum available-disk floor required after cache pruning (2 GiB).
pub const DEFAULT_HARD_MIN_FREE_BYTES: u64 = 2 * GIB_BYTES;

/// Environment variable overriding the minimum free disk space threshold in bytes (`0` disables).
pub const MIN_FREE_BYTES_ENV: &str = "BLYTE_MIN_FREE_BYTES";

/// Environment variable overriding the minimum free disk space threshold in GiB (`0` disables).
pub const MIN_FREE_GIB_ENV: &str = "BLYTE_MIN_FREE_GIB";

/// Returns available disk space in bytes for unprivileged users on the filesystem containing `path`.
#[cfg(unix)]
pub fn available_disk_bytes(path: &Path) -> Result<u64, String> {
    use std::ffi::CString;
    use std::mem::MaybeUninit;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|e| format!("invalid path {}: {e}", path.display()))?;
    let mut stat = MaybeUninit::<libc::statvfs>::zeroed();
    // SAFETY: `c_path` is a valid NUL-terminated path and `stat` points to writable `statvfs` storage.
    let ret = unsafe { libc::statvfs(c_path.as_ptr(), stat.as_mut_ptr()) };
    if ret != 0 {
        let err = std::io::Error::last_os_error();
        return Err(format!("statvfs failed for {}: {err}", path.display()));
    }
    // SAFETY: `libc::statvfs` returned 0, so `stat` has been initialized by the OS.
    let stat = unsafe { stat.assume_init() };
    #[allow(clippy::unnecessary_cast)]
    let block_size = if stat.f_frsize > 0 {
        stat.f_frsize as u64
    } else {
        stat.f_bsize as u64
    };
    #[allow(clippy::unnecessary_cast)]
    let avail_blocks = stat.f_bavail as u64;
    Ok(avail_blocks.saturating_mul(block_size))
}

/// Fallback disk space probe on non-Unix platforms (reports unbounded free space).
#[cfg(not(unix))]
pub fn available_disk_bytes(_path: &Path) -> Result<u64, String> {
    Ok(u64::MAX)
}

fn format_disk_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    let (val, unit) = if b >= GIB {
        (b / GIB, "GiB")
    } else if b >= MIB {
        (b / MIB, "MiB")
    } else if b >= KIB {
        (b / KIB, "KiB")
    } else {
        return format!("{bytes} B");
    };

    let s = if val >= 100.0 {
        format!("{val:.0}")
    } else {
        let formatted = format!("{val:.1}");
        formatted
            .strip_suffix(".0")
            .unwrap_or(&formatted)
            .to_string()
    };
    format!("{s} {unit}")
}

/// Resolves the effective minimum free disk space threshold in bytes using `lookup` for overrides.
///
/// Checks `BLYTE_MIN_FREE_BYTES` first, then `BLYTE_MIN_FREE_GIB`, falling back to `default_bytes`.
/// A resolved value of `0` disables the low-disk guard.
pub fn resolve_min_free_bytes_with<F>(default_bytes: u64, lookup: F) -> Result<u64, String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(raw) = lookup(MIN_FREE_BYTES_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return trimmed.parse::<u64>().map_err(|_| {
                format!(
                    "invalid {MIN_FREE_BYTES_ENV} value {trimmed:?}: expected a non-negative integer number of bytes"
                )
            });
        }
    }
    if let Some(raw) = lookup(MIN_FREE_GIB_ENV) {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            if let Ok(gib) = trimmed.parse::<u64>() {
                return Ok(gib.saturating_mul(GIB_BYTES));
            }
            if let Ok(gib) = trimmed.parse::<f64>() {
                if gib.is_finite() && gib >= 0.0 {
                    let bytes = gib * (GIB_BYTES as f64);
                    if bytes >= (u64::MAX as f64) {
                        return Ok(u64::MAX);
                    }
                    return Ok(bytes.round() as u64);
                }
            }
            return Err(format!(
                "invalid {MIN_FREE_GIB_ENV} value {trimmed:?}: expected a non-negative number of GiB"
            ));
        }
    }
    Ok(default_bytes)
}

fn resolve_min_free_bytes(default_bytes: u64) -> Result<u64, String> {
    let read_env = |name: &str| match std::env::var(name) {
        Ok(val) => Ok(Some(val)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => {
            Err(format!("invalid {name} value: expected valid UTF-8"))
        }
    };
    let bytes_val = read_env(MIN_FREE_BYTES_ENV)?;
    let gib_val = read_env(MIN_FREE_GIB_ENV)?;
    resolve_min_free_bytes_with(default_bytes, |name| {
        if name == MIN_FREE_BYTES_ENV {
            bytes_val.clone()
        } else if name == MIN_FREE_GIB_ENV {
            gib_val.clone()
        } else {
            None
        }
    })
}

/// Checks available disk space for `main_root`, auto-pruning unlocked build caches when low and
/// failing fast if free space remains below the hard floor.
///
/// Honors `BLYTE_MIN_FREE_BYTES` and `BLYTE_MIN_FREE_GIB` environment overrides (with `0` disabling
/// the guard). Returns `Ok(())` immediately without touching caches when available space is at
/// least the effective threshold.
pub fn ensure_disk_space_or_prune_caches(
    main_root: &Path,
    min_free_bytes: u64,
) -> Result<(), String> {
    let mut stderr = std::io::stderr();
    ensure_disk_space_or_prune_caches_to(main_root, min_free_bytes, &mut stderr)
}

/// Like [`ensure_disk_space_or_prune_caches`], writing any prune notice or probe warning to `notice_out`.
pub fn ensure_disk_space_or_prune_caches_to<W: std::io::Write>(
    main_root: &Path,
    min_free_bytes: u64,
    notice_out: &mut W,
) -> Result<(), String> {
    let threshold = resolve_min_free_bytes(min_free_bytes)?;
    ensure_disk_space_or_prune_caches_with(main_root, threshold, available_disk_bytes, notice_out)
}

fn filter_cross_repo_candidates(
    main_root: &Path,
    repos: &[PathBuf],
) -> Result<Vec<PathBuf>, String> {
    let main_canon = main_root.canonicalize().map_err(|e| {
        format!(
            "cannot resolve repository root {}: {e}",
            main_root.display()
        )
    })?;
    let mut candidates = Vec::new();
    for repo in repos {
        let repo_canon = repo.canonicalize().map_err(|e| {
            format!(
                "cannot resolve registered repository {}: {e}",
                repo.display()
            )
        })?;
        if repo_canon != main_canon {
            candidates.push(repo.clone());
        }
    }
    Ok(candidates)
}

fn cross_repo_candidates(main_root: &Path) -> Result<Vec<PathBuf>, String> {
    if std::env::var_os("BLYTE_STATE_DIR").is_none() && crate::registry::is_transient(main_root) {
        return Ok(Vec::new());
    }
    let repos = crate::registry::registered();
    filter_cross_repo_candidates(main_root, &repos)
}

/// Injectable low-disk auto-prune guard used by [`ensure_disk_space_or_prune_caches`] and tests.
pub fn ensure_disk_space_or_prune_caches_with<F, W>(
    main_root: &Path,
    min_free_bytes: u64,
    probe: F,
    notice_out: &mut W,
) -> Result<(), String>
where
    F: FnMut(&Path) -> Result<u64, String>,
    W: std::io::Write,
{
    ensure_disk_space_or_prune_caches_inner(
        main_root,
        || cross_repo_candidates(main_root),
        min_free_bytes,
        probe,
        notice_out,
    )
}

/// Like [`ensure_disk_space_or_prune_caches_with`], with an explicit list of other registered
/// repositories to prune if `main_root` remains below `min_free_bytes`.
pub fn ensure_disk_space_or_prune_caches_with_repos<F, W>(
    main_root: &Path,
    extra_repos: &[PathBuf],
    min_free_bytes: u64,
    probe: F,
    notice_out: &mut W,
) -> Result<(), String>
where
    F: FnMut(&Path) -> Result<u64, String>,
    W: std::io::Write,
{
    ensure_disk_space_or_prune_caches_inner(
        main_root,
        || Ok(extra_repos.to_vec()),
        min_free_bytes,
        probe,
        notice_out,
    )
}

fn ensure_disk_space_or_prune_caches_inner<R, F, W>(
    main_root: &Path,
    resolve_extra_repos: R,
    min_free_bytes: u64,
    mut probe: F,
    notice_out: &mut W,
) -> Result<(), String>
where
    R: FnOnce() -> Result<Vec<PathBuf>, String>,
    F: FnMut(&Path) -> Result<u64, String>,
    W: std::io::Write,
{
    if min_free_bytes == 0 {
        return Ok(());
    }

    let available_before = match probe(main_root) {
        Ok(bytes) => bytes,
        Err(err) => {
            let _ = writeln!(
                notice_out,
                "blyte: warning: could not check available disk space for {}: {err}",
                main_root.display()
            );
            return Ok(());
        }
    };

    if available_before >= min_free_bytes {
        return Ok(());
    }

    let (mut freed_bytes, _had_errors) =
        clean_caches_with_config(main_root, true, CachePruneConfig::default(), false, true);

    let mut available_after = match probe(main_root) {
        Ok(bytes) => bytes,
        Err(_) => available_before.saturating_add(freed_bytes),
    };

    if available_after < min_free_bytes {
        let extra_repos = resolve_extra_repos()?;
        if !extra_repos.is_empty() {
            let main_canon = main_root.canonicalize().map_err(|e| {
                format!(
                    "cannot resolve repository root {}: {e}",
                    main_root.display()
                )
            })?;
            for repo in &extra_repos {
                let repo_canon = repo.canonicalize().map_err(|e| {
                    format!(
                        "cannot resolve registered repository {}: {e}",
                        repo.display()
                    )
                })?;
                if repo_canon == main_canon {
                    continue;
                }
                let (repo_freed, _) =
                    clean_caches_with_config(repo, true, CachePruneConfig::default(), false, true);
                if repo_freed > 0 {
                    freed_bytes += repo_freed;
                    available_after = match probe(main_root) {
                        Ok(bytes) => bytes,
                        Err(_) => available_after.saturating_add(repo_freed),
                    };
                    if available_after >= min_free_bytes {
                        break;
                    }
                }
            }
        }
    }

    if freed_bytes > 0 {
        let _ = writeln!(
            notice_out,
            "blyte: low disk space ({} free); pruned {} of build caches",
            format_disk_bytes(available_before),
            format_disk_bytes(freed_bytes),
        );
    }

    let hard_floor = DEFAULT_HARD_MIN_FREE_BYTES.min(min_free_bytes);
    if available_after < hard_floor {
        return Err(format!(
            "insufficient disk space ({} free after pruning caches); free space or run 'blyte clean --all --caches' before retrying",
            format_disk_bytes(available_after),
        ));
    }

    Ok(())
}

/// Cleans one repository, optionally also reclaiming build caches when `include_caches` is true.
pub fn clean_repo_with_caches(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
    include_caches: bool,
) -> CleanRepoStats {
    clean_repo_internal(
        root,
        older_than_days,
        dry_run,
        skip_id,
        quiet,
        DEFAULT_SESSION_IDLE_DAYS,
        None,
        include_caches,
        CachePruneConfig::default(),
    )
}

/// Cleans one repository with an explicit `.wt/land-target` auto-prune threshold.
pub fn clean_repo_with_caches_and_threshold(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
    include_caches: bool,
    land_target_max_bytes: u64,
) -> CleanRepoStats {
    clean_repo_internal(
        root,
        older_than_days,
        dry_run,
        skip_id,
        quiet,
        DEFAULT_SESSION_IDLE_DAYS,
        None,
        include_caches,
        CachePruneConfig {
            land_target_max_bytes,
            ..CachePruneConfig::default()
        },
    )
}

/// Cleans one repository with an explicit [`CachePruneConfig`].
pub fn clean_repo_with_cache_config(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    skip_id: Option<&str>,
    quiet: bool,
    include_caches: bool,
    cache_config: CachePruneConfig,
) -> CleanRepoStats {
    clean_repo_internal(
        root,
        older_than_days,
        dry_run,
        skip_id,
        quiet,
        DEFAULT_SESSION_IDLE_DAYS,
        None,
        include_caches,
        cache_config,
    )
}

fn unix_secs_from_system_time(now: std::time::SystemTime) -> Result<u64, String> {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))
}

fn run_clean_surfaces_at(
    root: &Path,
    older_than_days: u64,
    dry_run: bool,
    quiet: bool,
    now: std::time::SystemTime,
) -> bool {
    match unix_secs_from_system_time(now)
        .and_then(|now_secs| clean_surfaces(root, older_than_days, dry_run, now_secs))
    {
        Ok(lines) => {
            if !quiet {
                for line in lines {
                    println!("{line}");
                }
            }
            false
        }
        Err(err) => {
            eprintln!("blyte: {err}");
            true
        }
    }
}

const LEGACY_SURFACE_PROBE_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(300);

#[derive(serde::Deserialize)]
struct LegacySurfaceFile {
    port: u16,
    session_id: String,
}

fn is_legacy_surface_running(port: u16, expected_session_id: &str) -> bool {
    if port == 0 {
        return false;
    }
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(LEGACY_SURFACE_PROBE_TIMEOUT)
        .timeout_read(LEGACY_SURFACE_PROBE_TIMEOUT)
        .timeout_write(LEGACY_SURFACE_PROBE_TIMEOUT)
        .timeout(LEGACY_SURFACE_PROBE_TIMEOUT)
        .redirects(0)
        .build();
    let url = format!("http://127.0.0.1:{port}/api/health");
    let resp = match agent.get(&url).call() {
        Ok(r) => r,
        Err(_) => return false,
    };
    if resp.status() != 200 {
        return false;
    }
    let val: serde_json::Value = match resp.into_json() {
        Ok(v) => v,
        Err(_) => return false,
    };
    val.get("session_id").and_then(|v| v.as_str()) == Some(expected_session_id)
}

fn path_present(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("failed to inspect {}: {e}", path.display())),
    }
}

fn remove_file_if_present(
    path: &Path,
    label: &str,
    dry_run: bool,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    if !path_present(path)? {
        return Ok(());
    }
    let verb = if dry_run { "would remove" } else { "removed" };
    if !dry_run {
        std::fs::remove_file(path)
            .map_err(|e| format!("failed to remove {}: {e}", path.display()))?;
    }
    lines.push(format!("{verb} {label}"));
    Ok(())
}

fn remove_dir_if_present(
    path: &Path,
    label: &str,
    dry_run: bool,
    lines: &mut Vec<String>,
) -> Result<(), String> {
    if !path_present(path)? {
        return Ok(());
    }
    let verb = if dry_run { "would remove" } else { "removed" };
    if !dry_run {
        std::fs::remove_dir_all(path)
            .map_err(|e| format!("failed to remove {}: {e}", path.display()))?;
    }
    lines.push(format!("{verb} {label}"));
    Ok(())
}

fn newest_file_mtime_in(
    dir: &Path,
    newest: &mut Option<std::time::SystemTime>,
) -> Result<(), String> {
    let entries = std::fs::read_dir(dir)
        .map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
    for entry in entries {
        let entry =
            entry.map_err(|e| format!("failed to read directory {}: {e}", dir.display()))?;
        let path = entry.path();
        let meta = std::fs::symlink_metadata(&path)
            .map_err(|e| format!("failed to inspect {}: {e}", path.display()))?;
        if meta.is_dir() {
            newest_file_mtime_in(&path, newest)?;
        } else {
            let mtime = meta
                .modified()
                .map_err(|e| format!("failed to read modified time of {}: {e}", path.display()))?;
            if newest.is_none_or(|cur| mtime > cur) {
                *newest = Some(mtime);
            }
        }
    }
    Ok(())
}

fn newest_file_mtime(dir: &Path) -> Result<std::time::SystemTime, String> {
    let mut newest = None;
    newest_file_mtime_in(dir, &mut newest)?;
    newest.ok_or_else(|| format!("surface directory {} contains no files", dir.display()))
}

/// Returns one line per thing removed (or, with dry_run, that would be removed).
pub fn clean_surfaces(
    main_checkout: &Path,
    older_than_days: u64,
    dry_run: bool,
    now_secs: u64,
) -> Result<Vec<String>, String> {
    let mut lines = Vec::new();
    let wt_dir = main_checkout.join(".wt");
    let old_surface_path = wt_dir.join("surface.json");
    let old_sessions_dir = wt_dir.join("sessions");

    match std::fs::read_to_string(&old_surface_path) {
        Ok(raw) => {
            let info: LegacySurfaceFile = serde_json::from_str(&raw)
                .map_err(|e| format!("failed to parse {}: {e}", old_surface_path.display()))?;
            if !is_legacy_surface_running(info.port, &info.session_id) {
                let token_path = blyte_agent::sandbox::surface_token_path(main_checkout)?;
                let token_label = token_path.display().to_string();
                remove_file_if_present(&old_surface_path, ".wt/surface.json", dry_run, &mut lines)?;
                remove_dir_if_present(&old_sessions_dir, ".wt/sessions/", dry_run, &mut lines)?;
                remove_file_if_present(&token_path, &token_label, dry_run, &mut lines)?;
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            remove_dir_if_present(&old_sessions_dir, ".wt/sessions/", dry_run, &mut lines)?;
        }
        Err(e) => {
            return Err(format!(
                "failed to read {}: {e}",
                old_surface_path.display()
            ));
        }
    }

    let state_dir = crate::surface_registry::state_dir()?;
    let listing = crate::surface_dir::list_records_for_root(main_checkout, Some(&state_dir))?;
    for record in &listing.unreadable {
        lines.push(format!(
            "skipped surface record {}: {}",
            record.path.display(),
            record.reason
        ));
    }
    let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(now_secs);
    let max_age = std::time::Duration::from_secs(older_than_days.saturating_mul(86_400));

    for located in listing.records {
        if crate::surface_dir::is_running(&located.record) {
            continue;
        }
        let dir = &located.dir;
        let newest = newest_file_mtime(dir)?;
        let is_older = match now.duration_since(newest) {
            Ok(age) => age > max_age,
            Err(_) => false,
        };
        if !is_older {
            continue;
        }
        let token_path = blyte_agent::sandbox::surface_token_path_for_id(&located.record.id)?;
        let conversation_path =
            crate::conversation_store::conversation_path_for_id(&located.record.id)?;
        let dir_label = if dir.starts_with(main_checkout) {
            format!(".wt/surfaces/{}", located.record.id)
        } else {
            dir.display().to_string()
        };
        let token_label = token_path.display().to_string();
        let conversation_label = conversation_path.display().to_string();
        remove_dir_if_present(dir, &dir_label, dry_run, &mut lines)?;
        remove_file_if_present(&token_path, &token_label, dry_run, &mut lines)?;
        remove_file_if_present(&conversation_path, &conversation_label, dry_run, &mut lines)?;
    }

    Ok(lines)
}

#[derive(Debug)]
pub struct GitWorktreeInfo {
    pub path: PathBuf,
    pub head_sha: Option<String>,
    pub branch: Option<String>,
    pub is_bare: bool,
}

/// Parses git worktrees from `git worktree list --porcelain`.
pub fn parse_worktree_list(root: &Path) -> Vec<GitWorktreeInfo> {
    let out = std::process::Command::new("git")
        .args(["worktree", "list", "--porcelain"])
        .current_dir(root)
        .output();
    let Ok(o) = out else {
        return Vec::new();
    };
    if !o.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&o.stdout);

    let mut list = Vec::new();
    let mut cur_path: Option<PathBuf> = None;
    let mut cur_head: Option<String> = None;
    let mut cur_branch: Option<String> = None;
    let mut cur_bare = false;

    let mut finish_entry = |path: &mut Option<PathBuf>,
                            head: &mut Option<String>,
                            branch: &mut Option<String>,
                            bare: &mut bool| {
        if let Some(p) = path.take() {
            list.push(GitWorktreeInfo {
                path: p,
                head_sha: head.take(),
                branch: branch.take(),
                is_bare: *bare,
            });
            *bare = false;
        }
    };

    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() {
            finish_entry(&mut cur_path, &mut cur_head, &mut cur_branch, &mut cur_bare);
        } else if let Some(p) = line.strip_prefix("worktree ") {
            finish_entry(&mut cur_path, &mut cur_head, &mut cur_branch, &mut cur_bare);
            cur_path = Some(PathBuf::from(p.trim()));
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            cur_head = Some(h.trim().to_string());
        } else if let Some(b) = line.strip_prefix("branch ") {
            let b_str = b.trim();
            let b_name = b_str.strip_prefix("refs/heads/").unwrap_or(b_str);
            cur_branch = Some(b_name.to_string());
        } else if line == "bare" {
            cur_bare = true;
        }
    }
    finish_entry(&mut cur_path, &mut cur_head, &mut cur_branch, &mut cur_bare);
    list
}

/// Formats a worktree path for display and for git CLI commands:
/// relative to `root` if inside `root` or a sibling (same parent directory);
/// otherwise absolute.
pub fn display_worktree_path(target: &Path, root: &Path) -> String {
    let target_canon = target
        .canonicalize()
        .unwrap_or_else(|_| target.to_path_buf());
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());

    // Inside the repository root
    if let Ok(rel) = target_canon.strip_prefix(&root_canon) {
        if !rel.as_os_str().is_empty() {
            return rel.to_string_lossy().replace('\\', "/");
        }
    }

    // Sibling (same parent directory, e.g. ../app--side)
    if target_canon != root_canon {
        if let (Some(root_parent), Some(target_parent)) =
            (root_canon.parent(), target_canon.parent())
        {
            if root_parent == target_parent {
                if let Some(file_name) = target_canon.file_name() {
                    let rel = Path::new("..").join(file_name);
                    return rel.to_string_lossy().replace('\\', "/");
                }
            }
        }
    }

    // Otherwise show the absolute path
    target_canon.to_string_lossy().replace('\\', "/")
}

/// Returns true if `root` is a linked worktree (its git-dir differs from its git-common-dir).
pub fn is_linked_worktree(root: &Path) -> bool {
    let out = std::process::Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ])
        .current_dir(root)
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let text = String::from_utf8_lossy(&o.stdout);
            let mut lines = text.lines();
            let (Some(gd_str), Some(cd_str)) = (lines.next(), lines.next()) else {
                return false;
            };
            let gd_str = gd_str.trim();
            let cd_str = cd_str.trim();
            if gd_str == cd_str {
                return false;
            }
            let gd_path = PathBuf::from(gd_str);
            let cd_path = PathBuf::from(cd_str);
            let gd_canon = gd_path.canonicalize().unwrap_or(gd_path);
            let cd_canon = cd_path.canonicalize().unwrap_or(cd_path);
            gd_canon != cd_canon
        }
        _ => false,
    }
}

/// Returns true if any path component is `.wt`.
pub fn has_wt_component(path: &Path) -> bool {
    path.components().any(|c| c.as_os_str() == ".wt")
}

/// Checks whether a worktree's working tree is clean:
/// `git status --porcelain` lists nothing other than `.DS_Store` files, at any depth.
pub fn is_worktree_clean(wt_path: &Path) -> bool {
    let out = std::process::Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(wt_path.as_os_str())
        .args(["status", "--porcelain", "-u"])
        .output();
    match out {
        Ok(o) if o.status.success() => {
            let stdout = String::from_utf8_lossy(&o.stdout);
            for line in stdout.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if line.len() < 3 {
                    return false;
                }
                let mut path_part = line[3..].trim();
                if let Some((_, new_path)) = path_part.split_once(" -> ") {
                    path_part = new_path.trim();
                }
                let unquoted = path_part
                    .strip_prefix('"')
                    .and_then(|p| p.strip_suffix('"'))
                    .unwrap_or(path_part);
                if Path::new(unquoted).file_name() != Some(std::ffi::OsStr::new(".DS_Store")) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

fn report_other_worktrees_with_ctx(
    root: &Path,
    ctx: &mut CleanContext<'_>,
    worktrees: &[GitWorktreeInfo],
) {
    let root_canon = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let main_canon = worktrees
        .first()
        .map(|wt| wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone()));

    let mut other_count = 0;
    let mut other_bytes = 0;

    for (idx, wt) in worktrees.iter().enumerate() {
        if idx == 0 {
            continue;
        }
        if wt.is_bare {
            continue;
        }
        if !wt.path.exists() {
            continue;
        }

        let wt_canon = wt.path.canonicalize().unwrap_or_else(|_| wt.path.clone());
        if wt_canon == root_canon || wt.path == root {
            continue;
        }
        if Some(&wt_canon) == main_canon.as_ref() {
            continue;
        }
        if has_wt_component(&wt.path)
            || has_wt_component(&wt_canon)
            || is_session_worktree(root, &wt.path)
        {
            continue;
        }

        let is_merged = if let Some(ref branch) = wt.branch {
            match ctx.is_branch_merged_checked(branch) {
                Ok(merged) => merged,
                Err(err) => {
                    eprintln!("error: {err}");
                    false
                }
            }
        } else if let Some(ref sha) = wt.head_sha {
            ctx.is_commit_merged(sha)
        } else {
            false
        };

        if !is_merged {
            continue;
        }

        if !is_worktree_clean(&wt.path) {
            continue;
        }

        let size = dir_size(&wt.path);
        let path_str = display_worktree_path(&wt.path, root);
        let branch_label = wt.branch.as_deref().unwrap_or_else(|| {
            wt.head_sha
                .as_deref()
                .map(|s| &s[..s.len().min(7)])
                .unwrap_or("detached")
        });

        println!(
            "merged worktree {path_str} ({branch_label}, {}): git worktree remove {path_str}",
            format_size(size)
        );

        other_count += 1;
        other_bytes += size;
    }

    if other_count > 0 {
        println!(
            "{other_count} other worktrees are merged and clean ({}); remove them with the commands above",
            format_size(other_bytes)
        );
    }
}

enum LockOutcome {
    Acquired(WorktreeLockGuard),
    AlreadyRunning,
    Error(String),
}

fn acquire_clean_lock(root: &Path) -> LockOutcome {
    let lock_path = root.join(".wt").join("clean.lock");
    match try_acquire_worktree_lock(&lock_path) {
        Ok(Some(guard)) => LockOutcome::Acquired(guard),
        Ok(None) => LockOutcome::AlreadyRunning,
        Err(e) => LockOutcome::Error(e),
    }
}

/// Runs the `blyte clean` command.
pub fn run(args: &crate::cli::CleanArgs) -> i32 {
    if (args.quiet && args.dry_run) || (args.skip.is_some() && (args.all || args.dry_run)) {
        eprintln!("error: --quiet cannot be combined with --dry-run and --skip cannot be combined with --all or --dry-run");
        return 2;
    }

    let _global_lock = if args.all && args.quiet {
        if let Some(state_dir) = crate::registry::state_dir() {
            let lock_path = state_dir.join("clean-all.lock");
            match try_acquire_worktree_lock(&lock_path) {
                Ok(Some(guard)) => {
                    let _ = truncate_log_file_if_oversized(
                        &state_dir.join("clean-all.log"),
                        CLEAN_LOG_MAX_BYTES,
                        false,
                    );
                    Some(guard)
                }
                Ok(None) => return 0,
                Err(e) => {
                    eprintln!("error: {e}");
                    return 1;
                }
            }
        } else {
            None
        }
    } else {
        None
    };

    let repos = if args.all {
        let tidy_res = if args.dry_run {
            crate::registry::missing_registered()
        } else {
            crate::registry::prune_missing()
        };
        match tidy_res {
            Ok(removed) if !removed.is_empty() => {
                if !args.quiet {
                    let verb = if args.dry_run {
                        "would forget"
                    } else {
                        "forgot"
                    };
                    let list = removed
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ");
                    println!(
                        "{verb} {} repositories that no longer exist: {list}",
                        removed.len()
                    );
                }
            }
            Ok(_) => {}
            Err(err) => {
                let path = crate::registry::state_dir()
                    .map(|d| d.join("repos").display().to_string())
                    .unwrap_or_default();
                eprintln!("error: could not tidy the repository registry {path}: {err}");
            }
        }
        crate::registry::registered()
    } else {
        match find_repo_root() {
            Ok(root) => vec![root],
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        }
    };

    let _single_lock_guard = if args.quiet && !args.all {
        let Some(root) = repos.first() else {
            eprintln!("error: blyte clean --quiet found no repository to clean");
            return 1;
        };
        match acquire_clean_lock(root) {
            LockOutcome::Acquired(guard) => Some(guard),
            LockOutcome::AlreadyRunning => return 0,
            LockOutcome::Error(e) => {
                eprintln!("error: {e}");
                return 1;
            }
        }
    } else {
        None
    };

    let mut total_freed = 0;
    let mut had_errors = false;
    for repo in &repos {
        let _repo_lock = if args.quiet && args.all {
            match acquire_clean_lock(repo) {
                LockOutcome::Acquired(guard) => Some(guard),
                LockOutcome::AlreadyRunning => continue,
                LockOutcome::Error(e) => {
                    eprintln!("error: {e}");
                    had_errors = true;
                    continue;
                }
            }
        } else {
            None
        };
        let stats = clean_repo_with_caches(
            repo,
            args.older_than,
            args.dry_run,
            args.skip.as_deref(),
            args.quiet,
            args.caches,
        );
        total_freed += stats.freed_bytes;
        if stats.had_errors {
            had_errors = true;
        }
    }

    if !args.quiet {
        if args.dry_run {
            println!("would free {}", format_size(total_freed));
        } else {
            println!("freed {}", format_size(total_freed));
        }
    }

    if had_errors {
        1
    } else {
        0
    }
}

fn delete_wip_branch_strict(root: &Path, branch_name: &str) -> Result<(), String> {
    let del_out = std::process::Command::new("git")
        .args(["branch", "-D", branch_name])
        .current_dir(root)
        .output()
        .map_err(|e| format!("git branch -D {branch_name}: {e}"))?;
    if !del_out.status.success() {
        return Err(format!(
            "git branch -D {branch_name}: {}",
            String::from_utf8_lossy(&del_out.stderr).trim()
        ));
    }
    Ok(())
}

/// Removes a finished run `<id>` when its work is merged (or it made no changes) and its worktree
/// has no uncommitted changes.
pub fn remove_finished_run(root: &Path, id: &str) -> Result<Option<String>, String> {
    let wt_path = root.join(".wt").join(id);
    let branch_name = format!("wip/{id}");
    let mut ctx = CleanContext::new(root);

    if wt_path.exists() {
        let reason = match ctx.check_removable(id, u64::MAX) {
            Ok(
                r @ (RemovalReason::Merged
                | RemovalReason::MergedInto(_)
                | RemovalReason::MergedThrough(_)
                | RemovalReason::NoChanges),
            ) => r,
            Err(KeptReason::UnreadableVerdict(err) | KeptReason::UnreadableChildState(err)) => {
                return Err(err);
            }
            Ok(
                RemovalReason::SessionMerged(_)
                | RemovalReason::CombineCompleted(_)
                | RemovalReason::Verdict(_)
                | RemovalReason::OlderThan(_)
                | RemovalReason::ResearchReport
                | RemovalReason::ResearchReportInWorktree
                | RemovalReason::ResearchEndedWithoutReport(_)
                | RemovalReason::ResearchStoppedWithoutSummary(_),
            )
            | Err(_) => return Ok(None),
        };
        if has_uncommitted_changes(&wt_path) {
            return Ok(None);
        }

        let had_prior_record = crate::removal_record::path(root, id).exists();
        crate::removal_record::record_removal(root, id, &reason)?;

        let wt_rel = format!(".wt/{id}");
        let rm_out = std::process::Command::new("git")
            .args(["worktree", "remove", &wt_rel])
            .current_dir(root)
            .output()
            .map_err(|e| {
                if !had_prior_record {
                    let _ = std::fs::remove_file(crate::removal_record::path(root, id));
                }
                format!("git worktree remove {wt_rel}: {e}")
            })?;
        if !rm_out.status.success() {
            if !had_prior_record {
                let _ = std::fs::remove_file(crate::removal_record::path(root, id));
            }
            return Err(format!(
                "git worktree remove {wt_rel}: {}",
                String::from_utf8_lossy(&rm_out.stderr).trim()
            ));
        }

        if ctx.get_branch_tip(&branch_name).is_some() {
            delete_wip_branch_strict(root, &branch_name)?;
        }

        return Ok(Some(reason.to_string()));
    }

    if ctx.get_branch_tip(&branch_name).is_some() {
        let Some(reason) = ctx.check_run_merged(id)? else {
            return Ok(None);
        };
        let had_prior_record = crate::removal_record::path(root, id).exists();
        crate::removal_record::record_removal(root, id, &reason)?;
        if let Err(err) = delete_wip_branch_strict(root, &branch_name) {
            if !had_prior_record {
                let _ = std::fs::remove_file(crate::removal_record::path(root, id));
            }
            return Err(err);
        }
        return Ok(Some(reason.to_string()));
    }

    Ok(None)
}

static LOCK_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub struct WorktreeLockGuard {
    #[cfg(unix)]
    _file: std::fs::File,
}

#[cfg(unix)]
impl Drop for WorktreeLockGuard {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;
        // SAFETY: `self._file` is an open fd owned by this guard; unlocking releases the flock before close.
        unsafe {
            libc::flock(self._file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

fn validate_worktree_lock_path(lock_path: &Path) -> Result<&Path, String> {
    let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return Err(format!(
            "lock path {} is missing a parent directory",
            lock_path.display()
        ));
    };
    let Some(file_name) = lock_path.file_name() else {
        return Err(format!(
            "lock path {} is missing a file name",
            lock_path.display()
        ));
    };
    if file_name.to_str().is_none() {
        return Err(format!(
            "lock path {} has a non-UTF-8 file name",
            lock_path.display()
        ));
    }
    Ok(parent)
}

#[cfg(unix)]
pub fn is_worktree_lock_active(lock_path: &Path) -> Result<bool, String> {
    use std::os::unix::io::AsRawFd;

    let file = match std::fs::OpenOptions::new().read(true).open(lock_path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("failed to open {}: {e}", lock_path.display())),
    };
    let ret = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if ret == 0 {
        // SAFETY: `file` is an open fd we just locked; unlocking releases the flock before close.
        unsafe {
            libc::flock(file.as_raw_fd(), libc::LOCK_UN);
        }
        return Ok(false);
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN) {
        return Ok(true);
    }
    Err(format!("failed to inspect {}: {err}", lock_path.display()))
}

#[cfg(not(unix))]
pub fn is_worktree_lock_active(lock_path: &Path) -> Result<bool, String> {
    Err(format!(
        "worktree locking is not supported on this platform ({})",
        lock_path.display()
    ))
}

#[cfg(unix)]
pub fn try_acquire_worktree_lock(lock_path: &Path) -> Result<Option<WorktreeLockGuard>, String> {
    use std::io::{Seek, SeekFrom, Write};
    use std::os::unix::io::AsRawFd;

    let parent = validate_worktree_lock_path(lock_path)?;
    std::fs::create_dir_all(parent)
        .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_path)
        .map_err(|e| format!("failed to open {}: {e}", lock_path.display()))?;
    let ret = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if ret == 0 {
        file.set_len(0)
            .map_err(|e| format!("failed to truncate {}: {e}", lock_path.display()))?;
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("failed to seek {}: {e}", lock_path.display()))?;
        writeln!(file, "{}", std::process::id())
            .map_err(|e| format!("failed to write {}: {e}", lock_path.display()))?;
        file.flush()
            .map_err(|e| format!("failed to flush {}: {e}", lock_path.display()))?;
        return Ok(Some(WorktreeLockGuard { _file: file }));
    }
    let err = std::io::Error::last_os_error();
    if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN) {
        return Ok(None);
    }
    Err(format!("failed to acquire {}: {err}", lock_path.display()))
}

#[cfg(not(unix))]
pub fn try_acquire_worktree_lock(lock_path: &Path) -> Result<Option<WorktreeLockGuard>, String> {
    let _ = validate_worktree_lock_path(lock_path)?;
    Err(format!(
        "worktree locking is not supported on this platform ({})",
        lock_path.display()
    ))
}

pub const BACKGROUND_CLEAN_DEBOUNCE_SECS: u64 = 60;

/// Global debounce interval (24 hours) for background cross-repo `blyte clean --all --quiet`.
pub const BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS: u64 = 24 * 60 * 60;

pub fn unix_timestamp_secs(now: std::time::SystemTime) -> Result<u64, String> {
    now.duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| format!("system clock is before Unix epoch: {e}"))
}

pub fn try_claim_background_clean_slot(root: &Path, now_secs: u64) -> Result<bool, std::io::Error> {
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir)?;
    match is_worktree_lock_active(&wt_dir.join("clean.lock")) {
        Ok(true) => return Ok(false),
        Ok(false) => {}
        Err(e) => return Err(std::io::Error::other(e)),
    }
    let stamp_path = wt_dir.join("clean.last");
    if let Ok(contents) = std::fs::read_to_string(&stamp_path) {
        if let Ok(last_secs) = contents.trim().parse::<u64>() {
            if now_secs.saturating_sub(last_secs) < BACKGROUND_CLEAN_DEBOUNCE_SECS {
                return Ok(false);
            }
        }
    }
    let pid = std::process::id();
    let seq = LOCK_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = wt_dir.join(format!("clean.last.tmp.{pid}.{seq}"));
    std::fs::write(&tmp_path, format!("{now_secs}\n"))?;
    if let Err(e) = std::fs::rename(&tmp_path, &stamp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(true)
}

/// Claims the global daily debounce slot at `<state_dir>/clean-all.last` if unlocked and older
/// than [`BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS`].
pub fn try_claim_background_clean_all_slot(
    state_dir: &Path,
    now_secs: u64,
) -> Result<bool, std::io::Error> {
    std::fs::create_dir_all(state_dir)?;
    match is_worktree_lock_active(&state_dir.join("clean-all.lock")) {
        Ok(true) => return Ok(false),
        Ok(false) => {}
        Err(e) => return Err(std::io::Error::other(e)),
    }
    let stamp_path = state_dir.join("clean-all.last");
    if let Ok(contents) = std::fs::read_to_string(&stamp_path) {
        if let Ok(last_secs) = contents.trim().parse::<u64>() {
            if now_secs.saturating_sub(last_secs) < BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS {
                return Ok(false);
            }
        }
    }
    let pid = std::process::id();
    let seq = LOCK_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = state_dir.join(format!("clean-all.last.tmp.{pid}.{seq}"));
    std::fs::write(&tmp_path, format!("{now_secs}\n"))?;
    if let Err(e) = std::fs::rename(&tmp_path, &stamp_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(true)
}

fn spawn_background_clean_all(exe: &Path, root: &Path, now_secs: u64) -> Result<(), String> {
    if std::env::var_os("BLYTE_STATE_DIR").is_none() && crate::registry::is_transient(root) {
        return Ok(());
    }
    let Some(state_dir) = crate::registry::state_dir() else {
        return Ok(());
    };
    if !try_claim_background_clean_all_slot(&state_dir, now_secs)
        .map_err(|e| format!("failed to claim background clean-all slot: {e}"))?
    {
        return Ok(());
    }
    let log_path = state_dir.join("clean-all.log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .map_err(|e| format!("failed to open {}: {e}", log_path.display()))?;
    let stderr_file = log_file
        .try_clone()
        .map_err(|e| format!("failed to clone {}: {e}", log_path.display()))?;
    let mut cmd =
        blyte_agent::shell::nice_command(exe, blyte_agent::shell::BACKGROUND_NICE_PRIORITY);
    cmd.args(["clean", "--all", "--quiet"])
        .current_dir(root)
        .env_remove(blyte_agent::shell::MODEL_SHELL_ENV)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(log_file))
        .stderr(std::process::Stdio::from(stderr_file));
    let _child = cmd
        .spawn()
        .map_err(|e| format!("failed to spawn background clean --all: {e}"))?;
    Ok(())
}

/// Returns `true` only when `exe` is the `blyte` CLI executable (`blyte` or `blyte.exe`).
pub(crate) fn is_blyte_cli_executable(exe: &Path) -> bool {
    exe.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.eq_ignore_ascii_case("blyte") || name.eq_ignore_ascii_case("blyte.exe")
        })
}

/// Starts `blyte clean --quiet [--skip <ID>]` in the background without waiting for it, and
/// triggers a daily low-priority `blyte clean --all --quiet` sweep over registered repos.
pub fn spawn_background_clean(root: &Path, skip_id: Option<&str>) {
    let res: Result<(), String> = (|| {
        let exe = std::env::current_exe()
            .map_err(|e| format!("failed to locate current executable: {e}"))?;
        if !is_blyte_cli_executable(&exe) {
            return Ok(());
        }
        let now_secs = unix_timestamp_secs(std::time::SystemTime::now())?;
        if try_claim_background_clean_slot(root, now_secs)
            .map_err(|e| format!("failed to claim background clean slot: {e}"))?
        {
            let wt_dir = root.join(".wt");
            let log_path = wt_dir.join("clean.log");
            let log_file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&log_path)
                .map_err(|e| format!("failed to open {}: {e}", log_path.display()))?;
            let stderr_file = log_file
                .try_clone()
                .map_err(|e| format!("failed to clone {}: {e}", log_path.display()))?;
            let mut cmd = blyte_agent::shell::nice_command(
                &exe,
                blyte_agent::shell::BACKGROUND_NICE_PRIORITY,
            );
            cmd.arg("clean").arg("--quiet");
            if let Some(id) = skip_id {
                cmd.arg("--skip").arg(id);
            }
            cmd.current_dir(root)
                .env_remove(blyte_agent::shell::MODEL_SHELL_ENV)
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::from(log_file))
                .stderr(std::process::Stdio::from(stderr_file));
            let _child = cmd
                .spawn()
                .map_err(|e| format!("failed to spawn background clean: {e}"))?;
        }
        spawn_background_clean_all(&exe, root, now_secs)?;
        Ok(())
    })();
    if let Err(e) = res {
        eprintln!("warning: could not start the background clean: {e}");
    }
}

/// Removes a run's worktree on review after recording the verdict under the same rules.
/// Removes the worktree only when the rules allow it now (e.g. redone, or work already merged);
/// otherwise prints nothing extra beyond the verdict line, except for accepted/fixed prints
/// `worktree .wt/<id> kept until wip/<id> is merged`.
pub fn clean_on_review(root: &Path, id: &str) {
    let wt_path = root.join(".wt").join(id);
    if !wt_path.exists() {
        spawn_background_clean(root, Some(id));
        return;
    }

    let mut ctx = CleanContext::new(root);
    let branch_name = format!("wip/{id}");
    let branch_exists = ctx.get_branch_tip(&branch_name).is_some();

    let verdict_path = root.join(".wt").join(format!("{id}.verdict.json"));
    let verdict_str = match read_verdict_file(&verdict_path) {
        Ok(Some(v)) => v,
        Ok(None) => String::new(),
        Err(err) => {
            eprintln!("error: {err}");
            spawn_background_clean(root, Some(id));
            return;
        }
    };

    let is_res = ctx.is_research_run(id);
    let removal_reason = match ctx.check_removable(id, 14) {
        Ok(r)
            if is_res || is_discarded_verdict_reason(&r) || !has_uncommitted_changes(&wt_path) =>
        {
            Some(r)
        }
        Err(err @ (KeptReason::UnreadableVerdict(_) | KeptReason::UnreadableChildState(_))) => {
            eprintln!("error: {err}");
            spawn_background_clean(root, Some(id));
            return;
        }
        _ => None,
    };

    let Some(removal_reason) = removal_reason else {
        if verdict_str == "accepted" || verdict_str == "fixed" {
            println!("worktree .wt/{id} kept until {branch_name} is merged");
        }
        spawn_background_clean(root, Some(id));
        return;
    };

    if removal_reason == RemovalReason::ResearchReportInWorktree {
        let src = wt_path.join("report.md");
        let dst = root.join(".wt").join(format!("{id}.report.md"));
        if let Err(err) = std::fs::copy(&src, &dst) {
            eprintln!(
                "error: could not copy {} to {}: {err}",
                src.display(),
                dst.display()
            );
            spawn_background_clean(root, Some(id));
            return;
        }
    }

    let had_prior_record = crate::removal_record::path(root, id).exists();
    if let Err(err) = crate::removal_record::record_removal(root, id, &removal_reason) {
        eprintln!("error: could not write removal record for {id}: {err}");
        spawn_background_clean(root, Some(id));
        return;
    }

    let force_discard = is_discarded_verdict_reason(&removal_reason);
    let removed_ok = if is_res {
        std::fs::remove_dir_all(&wt_path).is_ok()
    } else if force_discard {
        let ok = match remove_git_worktree(root, &wt_path, true) {
            Ok(()) => true,
            Err(err) => {
                eprintln!("error: {err}");
                false
            }
        };
        let _ = std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .output();
        ok
    } else {
        let rm_out = std::process::Command::new("git")
            .args(["worktree", "remove"])
            .arg(&wt_path)
            .current_dir(root)
            .output();
        let _ = std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .output();
        rm_out.map(|o| o.status.success()).unwrap_or(false)
    };

    if !removed_ok {
        if !had_prior_record {
            let _ = std::fs::remove_file(crate::removal_record::path(root, id));
        }
        if verdict_str == "accepted" || verdict_str == "fixed" {
            println!("worktree .wt/{id} kept until {branch_name} is merged");
        }
        spawn_background_clean(root, Some(id));
        return;
    }

    if branch_exists {
        let is_merged = if matches!(
            removal_reason,
            RemovalReason::Merged | RemovalReason::MergedInto(_) | RemovalReason::MergedThrough(_)
        ) {
            true
        } else {
            match ctx.check_run_merged(id) {
                Ok(Some(_)) => true,
                Ok(None) => false,
                Err(err) => {
                    eprintln!("error: {err}");
                    false
                }
            }
        };
        if is_merged {
            let del_out = std::process::Command::new("git")
                .args(["branch", "-D", &branch_name])
                .current_dir(root)
                .output();
            if del_out.map(|o| o.status.success()).unwrap_or(false) {
                ctx.wip_branch_tips.remove(&branch_name);
                println!("removed .wt/{id}; branch {branch_name} deleted");
            } else {
                println!("removed .wt/{id}; branch {branch_name} kept");
            }
        } else {
            println!("removed .wt/{id}; branch {branch_name} kept");
        }
    } else {
        println!("removed .wt/{id}");
    }

    spawn_background_clean(root, Some(id));
}

fn check_worktree_safe_to_remove(
    root: &Path,
    wt_path: &Path,
    cwds: &Result<Vec<PathBuf>, String>,
) -> Result<(), String> {
    match is_check_worktree_locked(root, wt_path) {
        Ok(true) => {
            return Err(format!(
                "{} is locked by an active check",
                wt_path.display()
            ))
        }
        Ok(false) => {}
        Err(err) => {
            return Err(format!(
                "cannot verify check lock for {}: {err}",
                wt_path.display()
            ));
        }
    }
    match is_worktree_git_locked(wt_path) {
        Ok(true) => return Err(format!("{} is git-locked", wt_path.display())),
        Ok(false) => {}
        Err(err) => return Err(err),
    }
    match cwds {
        Ok(list) => {
            if is_worktree_in_use(wt_path, list) {
                return Err(format!(
                    "{} is in use by another process",
                    wt_path.display()
                ));
            }
        }
        Err(err) => {
            return Err(format!(
                "cannot verify running processes for {}: {err}",
                wt_path.display()
            ));
        }
    }
    Ok(())
}

/// Immediately cleans `.wt/combine-<request>`, its `blyte/<request>` branch, and any constituent
/// `wip/<id>` worktrees/branches whose work is now merged into the default branch after `land`.
pub fn clean_after_land(root: &Path, request: &str) {
    let cwds = list_running_process_cwds();
    clean_after_land_with_cwds(root, request, &cwds);
}

/// Immediately cleans `.wt/combine-<request>` and merged constituent worktrees using a supplied
/// list of running process working directories.
pub fn clean_after_land_with_cwds(root: &Path, request: &str, cwds: &Result<Vec<PathBuf>, String>) {
    let wt_dir = root.join(".wt");
    let combine_wt = wt_dir.join(format!("combine-{request}"));
    let combine_branch = format!("blyte/{request}");
    let mut needs_prune = false;

    let combine_wt_removed = if combine_wt.exists() || combine_wt.symlink_metadata().is_ok() {
        match check_worktree_safe_to_remove(root, &combine_wt, cwds) {
            Err(reason) => {
                eprintln!(
                    "warning: clean after land kept {}: {reason}",
                    combine_wt.display()
                );
                false
            }
            Ok(()) => {
                needs_prune = true;
                match remove_git_worktree(root, &combine_wt, true) {
                    Ok(()) => true,
                    Err(err) => {
                        eprintln!("warning: clean after land {err}");
                        false
                    }
                }
            }
        }
    } else {
        true
    };

    let mut ctx = CleanContext::new(root);
    if combine_wt_removed && ctx.get_branch_tip(&combine_branch).is_some() {
        if let Err(err) = delete_wip_branch_strict(root, &combine_branch) {
            eprintln!("warning: clean after land could not delete {combine_branch}: {err}");
        } else {
            ctx.remove_branch(&combine_branch);
        }
    }

    let mut run_ids = std::collections::BTreeSet::new();
    match crate::requests::load_combine_record(root, request) {
        Ok(Some(rec)) => {
            for r in rec.runs {
                run_ids.insert(r.id);
            }
        }
        Ok(None) => {}
        Err(err) => {
            eprintln!(
                "warning: clean after land could not load combine record for {request}: {err}"
            );
        }
    }
    match std::fs::read_dir(&wt_dir) {
        Ok(entries) => {
            for entry_res in entries {
                let entry = match entry_res {
                    Ok(e) => e,
                    Err(err) => {
                        eprintln!(
                            "warning: clean after land could not read entry in {}: {err}",
                            wt_dir.display()
                        );
                        continue;
                    }
                };
                let name = entry.file_name();
                let Some(name_str) = name.to_str() else {
                    continue;
                };
                let Some(run_id) = name_str.strip_suffix(".start.json") else {
                    continue;
                };
                let path = entry.path();
                let raw = match std::fs::read_to_string(&path) {
                    Ok(s) => s,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(err) => {
                        eprintln!(
                            "warning: clean after land could not read {}: {err}",
                            path.display()
                        );
                        continue;
                    }
                };
                let val = match serde_json::from_str::<serde_json::Value>(&raw) {
                    Ok(v) => v,
                    Err(err) => {
                        eprintln!(
                            "warning: clean after land could not parse {}: {err}",
                            path.display()
                        );
                        continue;
                    }
                };
                if val.get("request").and_then(|v| v.as_str()) == Some(request) {
                    run_ids.insert(run_id.to_string());
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            eprintln!(
                "warning: clean after land could not read {}: {err}",
                wt_dir.display()
            );
        }
    }

    for id in run_ids {
        match is_run_currently_running(root, &id) {
            Ok(true) => continue,
            Ok(false) => {}
            Err(err) => {
                eprintln!("warning: clean after land could not check process state of {id}: {err}");
                continue;
            }
        }
        let branch_name = format!("wip/{id}");
        let is_merged = match ctx.check_run_merged(&id) {
            Ok(Some(_)) => true,
            Ok(None) => false,
            Err(err) => {
                eprintln!("warning: clean after land could not check merge status of {id}: {err}");
                false
            }
        };
        if !is_merged {
            continue;
        }
        let run_wt = wt_dir.join(&id);
        let wt_removed = if run_wt.exists() {
            if let Err(reason) = check_worktree_safe_to_remove(root, &run_wt, cwds) {
                eprintln!(
                    "warning: clean after land kept {}: {reason}",
                    run_wt.display()
                );
                false
            } else if has_uncommitted_changes(&run_wt) {
                false
            } else {
                let had_prior = crate::removal_record::path(root, &id).exists();
                if let Err(err) =
                    crate::removal_record::record_removal(root, &id, &RemovalReason::Merged)
                {
                    eprintln!("warning: clean after land could not record removal for {id}: {err}");
                    false
                } else {
                    needs_prune = true;
                    match remove_git_worktree(root, &run_wt, false) {
                        Ok(()) => true,
                        Err(err) => {
                            if !had_prior {
                                let _ =
                                    std::fs::remove_file(crate::removal_record::path(root, &id));
                            }
                            eprintln!("warning: clean after land {err}");
                            false
                        }
                    }
                }
            }
        } else {
            true
        };

        if wt_removed && ctx.get_branch_tip(&branch_name).is_some() {
            if let Err(err) = delete_wip_branch_strict(root, &branch_name) {
                eprintln!("warning: clean after land could not delete {branch_name}: {err}");
            } else {
                ctx.remove_branch(&branch_name);
            }
        }
    }

    if needs_prune {
        match std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .output()
        {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                eprintln!(
                    "warning: clean after land git worktree prune failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                );
            }
            Err(err) => {
                eprintln!("warning: clean after land could not run git worktree prune: {err}");
            }
        }
    }
}

/// Immediately cleans `.wt/combine-<superseded_request>`, its `blyte/<superseded_request>` branch,
/// and any unlocked constituent `wip/<id>` worktrees/branches not belonging to `current_request`.
pub fn clean_superseded_request(
    root: &Path,
    superseded_request: &str,
    current_request: Option<&str>,
) -> Vec<String> {
    let cwds = list_running_process_cwds();
    clean_superseded_request_with_cwds(root, superseded_request, current_request, &cwds)
}

/// Immediately cleans a superseded request's combine worktree, combine branch, and constituent
/// `wip/<id>` worktrees/branches using a supplied list of running process working directories.
pub fn clean_superseded_request_with_cwds(
    root: &Path,
    superseded_request: &str,
    current_request: Option<&str>,
    cwds: &Result<Vec<PathBuf>, String>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let mut warn = |msg: String| {
        eprintln!("blyte: warning: {msg}");
        warnings.push(msg);
    };

    if current_request == Some(superseded_request) {
        return warnings;
    }

    let wt_dir = root.join(".wt");
    let combine_wt = wt_dir.join(format!("combine-{superseded_request}"));
    let combine_branch = format!("blyte/{superseded_request}");
    let mut needs_prune = false;

    let combine_wt_removed = if combine_wt.exists() || combine_wt.symlink_metadata().is_ok() {
        match check_worktree_safe_to_remove(root, &combine_wt, cwds) {
            Err(reason) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' kept {}: {reason}",
                    combine_wt.display()
                ));
                false
            }
            Ok(()) => {
                needs_prune = true;
                match remove_git_worktree(root, &combine_wt, true) {
                    Ok(()) => true,
                    Err(err) => {
                        warn(format!(
                            "clean superseded request '{superseded_request}': {err}"
                        ));
                        false
                    }
                }
            }
        }
    } else {
        true
    };

    let mut ctx = CleanContext::new(root);
    if combine_wt_removed && ctx.get_branch_tip(&combine_branch).is_some() {
        if let Err(err) = delete_wip_branch_strict(root, &combine_branch) {
            warn(format!(
                "clean superseded request '{superseded_request}' could not delete {combine_branch}: {err}"
            ));
        } else {
            ctx.remove_branch(&combine_branch);
        }
    }

    let mut excluded_run_ids = std::collections::BTreeSet::new();
    let mut can_clean_constituents = true;

    if let Some(curr) = current_request {
        match crate::requests::load_combine_record(root, curr) {
            Ok(Some(rec)) => {
                for r in rec.runs {
                    excluded_run_ids.insert(r.id);
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' could not load combine record for current request '{curr}': {err}"
                ));
                can_clean_constituents = false;
            }
        }
    }

    let mut run_ids = std::collections::BTreeSet::new();
    if can_clean_constituents {
        match crate::requests::load_combine_record(root, superseded_request) {
            Ok(Some(rec)) => {
                for r in rec.runs {
                    run_ids.insert(r.id);
                }
            }
            Ok(None) => {}
            Err(err) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' could not load combine record: {err}"
                ));
            }
        }

        match std::fs::read_dir(&wt_dir) {
            Ok(entries) => {
                for entry_res in entries {
                    let entry = match entry_res {
                        Ok(e) => e,
                        Err(err) => {
                            warn(format!(
                                "clean superseded request '{superseded_request}' could not read entry in {}: {err}",
                                wt_dir.display()
                            ));
                            can_clean_constituents = false;
                            break;
                        }
                    };
                    let name = entry.file_name();
                    let Some(name_str) = name.to_str() else {
                        continue;
                    };
                    let Some(run_id) = name_str.strip_suffix(".start.json") else {
                        continue;
                    };
                    let path = entry.path();
                    let raw = match std::fs::read_to_string(&path) {
                        Ok(s) => s,
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                        Err(err) => {
                            warn(format!(
                                "clean superseded request '{superseded_request}' could not read {}: {err}",
                                path.display()
                            ));
                            excluded_run_ids.insert(run_id.to_string());
                            continue;
                        }
                    };
                    let val = match serde_json::from_str::<serde_json::Value>(&raw) {
                        Ok(v) => v,
                        Err(err) => {
                            warn(format!(
                                "clean superseded request '{superseded_request}' could not parse {}: {err}",
                                path.display()
                            ));
                            excluded_run_ids.insert(run_id.to_string());
                            continue;
                        }
                    };
                    if val.get("research").and_then(|v| v.as_bool()) == Some(true) {
                        continue;
                    }
                    match val.get("request").and_then(|v| v.as_str()) {
                        Some(req) if req == superseded_request => {
                            run_ids.insert(run_id.to_string());
                        }
                        Some(_) => {
                            excluded_run_ids.insert(run_id.to_string());
                        }
                        None => {}
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' could not read {}: {err}",
                    wt_dir.display()
                ));
                can_clean_constituents = false;
            }
        }
    }

    if can_clean_constituents {
        for id in run_ids {
            if excluded_run_ids.contains(&id) {
                continue;
            }
            match is_run_currently_running(root, &id) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(err) => {
                    warn(format!(
                        "clean superseded request '{superseded_request}' could not check process state of {id}: {err}"
                    ));
                    continue;
                }
            }

            let branch_name = format!("wip/{id}");
            let run_wt = wt_dir.join(&id);
            let wt_removed = if run_wt.exists() || run_wt.symlink_metadata().is_ok() {
                if let Err(reason) = check_worktree_safe_to_remove(root, &run_wt, cwds) {
                    warn(format!(
                        "clean superseded request '{superseded_request}' kept {}: {reason}",
                        run_wt.display()
                    ));
                    false
                } else {
                    match has_active_git_operation(&run_wt) {
                        Ok(true) => {
                            warn(format!(
                                "clean superseded request '{superseded_request}' kept {}: git operation in progress",
                                run_wt.display()
                            ));
                            false
                        }
                        Err(err) => {
                            warn(format!(
                                "clean superseded request '{superseded_request}' kept {}: {err}",
                                run_wt.display()
                            ));
                            false
                        }
                        Ok(false) => {
                            if has_uncommitted_changes(&run_wt) {
                                warn(format!(
                                    "clean superseded request '{superseded_request}' kept {}: uncommitted changes",
                                    run_wt.display()
                                ));
                                false
                            } else {
                                let is_merged = match ctx.check_run_merged(&id) {
                                    Ok(Some(_)) => true,
                                    Ok(None) => false,
                                    Err(err) => {
                                        warn(format!(
                                            "clean superseded request '{superseded_request}' could not check merge status of {id}: {err}"
                                        ));
                                        false
                                    }
                                };
                                let had_prior = crate::removal_record::path(root, &id).exists();
                                let recorded_merged = if is_merged {
                                    match crate::removal_record::record_removal(
                                        root,
                                        &id,
                                        &RemovalReason::Merged,
                                    ) {
                                        Ok(()) => true,
                                        Err(err) => {
                                            warn(format!(
                                                "clean superseded request '{superseded_request}' could not record removal for {id}: {err}"
                                            ));
                                            false
                                        }
                                    }
                                } else {
                                    false
                                };
                                if is_merged && !recorded_merged {
                                    false
                                } else {
                                    needs_prune = true;
                                    match remove_git_worktree(root, &run_wt, false) {
                                        Ok(()) => true,
                                        Err(err) => {
                                            if recorded_merged && !had_prior {
                                                let _ = std::fs::remove_file(
                                                    crate::removal_record::path(root, &id),
                                                );
                                            }
                                            warn(format!(
                                                "clean superseded request '{superseded_request}': {err}"
                                            ));
                                            false
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                true
            };

            if wt_removed && ctx.get_branch_tip(&branch_name).is_some() {
                if let Err(err) = delete_wip_branch_strict(root, &branch_name) {
                    warn(format!(
                        "clean superseded request '{superseded_request}' could not delete {branch_name}: {err}"
                    ));
                } else {
                    ctx.remove_branch(&branch_name);
                }
            }
        }
    }

    if needs_prune {
        match std::process::Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .output()
        {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' git worktree prune failed: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                ));
            }
            Err(err) => {
                warn(format!(
                    "clean superseded request '{superseded_request}' could not run git worktree prune: {err}"
                ));
            }
        }
    }

    warnings
}

/// Snapshot of ref tips used to key cached merge checks.
#[derive(Debug, Clone)]
pub struct RefTipsSnapshot {
    pub default_branch_tip: Option<String>,
    pub origin_default_tip: Option<String>,
    pub branch_tips: HashMap<String, String>,
}

impl RefTipsSnapshot {
    /// Captures local and `origin/<default>` branch tips in a single git invocation.
    pub fn load(root: &Path) -> Result<Self, String> {
        let mut branch_tips = HashMap::new();
        let mut remote_tips = HashMap::new();
        let out = std::process::Command::new("git")
            .args([
                "for-each-ref",
                "--format=%(refname) %(objectname)",
                "refs/heads",
                "refs/remotes/origin",
            ])
            .current_dir(root)
            .output()
            .map_err(|e| format!("failed to run git for-each-ref: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git for-each-ref failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some((refname, sha)) = line.split_once(' ') {
                if let Some(name) = refname.strip_prefix("refs/heads/") {
                    branch_tips.insert(name.to_string(), sha.to_string());
                } else if let Some(name) = refname.strip_prefix("refs/remotes/") {
                    remote_tips.insert(name.to_string(), sha.to_string());
                }
            }
        }
        let default_branch = find_default_branch(root);
        let default_branch_tip = branch_tips.get(&default_branch).cloned();
        let origin_default_tip = remote_tips
            .get(&format!("origin/{default_branch}"))
            .cloned();
        Ok(Self {
            default_branch_tip,
            origin_default_tip,
            branch_tips,
        })
    }

    /// Returns the tip SHA of a local branch (without `refs/heads/`).
    pub fn branch_tip(&self, branch: &str) -> Option<&str> {
        self.branch_tips.get(branch).map(String::as_str)
    }
}

const MERGE_CACHE_MAX_REPOS: usize = 256;
const MERGE_CACHE_MAX_ENTRIES_PER_REPO: usize = 16_384;

fn git_is_ancestor(root: &Path, ancestor: &str, descendant: &str) -> bool {
    std::process::Command::new("git")
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(root)
        .output()
        .is_ok_and(|o| o.status.success())
}

fn check_tip_advance(
    root: &Path,
    old_default: Option<&str>,
    old_origin: Option<&str>,
    new_default: Option<&str>,
    new_origin: Option<&str>,
) -> (bool, usize) {
    let mut checks = 0usize;
    let check_one = |old: Option<&str>, new: Option<&str>, checks: &mut usize| -> bool {
        if old == new {
            return true;
        }
        match (old, new) {
            (None, Some(_)) => true,
            (Some(_), None) | (None, None) => false,
            (Some(o), Some(n)) => {
                *checks += 1;
                git_is_ancestor(root, o, n)
            }
        }
    };
    let def_ff = check_one(old_default, new_default, &mut checks);
    if !def_ff {
        return (false, checks);
    }
    let origin_ff = if old_origin == old_default && new_origin == new_default {
        true
    } else {
        check_one(old_origin, new_origin, &mut checks)
    };
    (origin_ff, checks)
}

#[derive(Debug, Default)]
struct RepoMergeCache {
    default_branch_tip: Option<String>,
    origin_default_tip: Option<String>,
    entries: HashMap<String, Option<String>>,
}

enum MergeCacheSync {
    UpToDate,
    NeedsAdvance {
        old_default: Option<String>,
        old_origin: Option<String>,
    },
}

/// In-memory ref-tip-cached wrapper around `CleanContext` merge detection.
///
/// Preserves positive (`Some(_)`) merge entries across fast-forward advances of the default branch
/// and only invalidates unmerged (`None`) entries, resetting all entries for a repository only on
/// non-fast-forward changes.
#[derive(Debug, Default)]
pub struct RefTipMergeCache {
    repos: HashMap<PathBuf, RepoMergeCache>,
    #[cfg(test)]
    merge_base_checks: usize,
}

impl RefTipMergeCache {
    /// Creates an empty ref-tip merge cache.
    pub fn new() -> Self {
        Self::default()
    }

    fn check_sync(&self, root: &Path, snapshot: &RefTipsSnapshot) -> MergeCacheSync {
        match self.repos.get(root) {
            Some(repo)
                if repo.default_branch_tip == snapshot.default_branch_tip
                    && repo.origin_default_tip == snapshot.origin_default_tip =>
            {
                MergeCacheSync::UpToDate
            }
            Some(repo) => MergeCacheSync::NeedsAdvance {
                old_default: repo.default_branch_tip.clone(),
                old_origin: repo.origin_default_tip.clone(),
            },
            None => MergeCacheSync::UpToDate,
        }
    }

    fn apply_advance(
        &mut self,
        root: &Path,
        snapshot: &RefTipsSnapshot,
        expected_old: (Option<String>, Option<String>),
        fast_forward: bool,
        checks: usize,
    ) -> bool {
        #[cfg(test)]
        {
            self.merge_base_checks += checks;
        }
        #[cfg(not(test))]
        let _ = checks;

        let Some(repo) = self.repos.get_mut(root) else {
            return true;
        };
        if repo.default_branch_tip != expected_old.0 || repo.origin_default_tip != expected_old.1 {
            return repo.default_branch_tip == snapshot.default_branch_tip
                && repo.origin_default_tip == snapshot.origin_default_tip;
        }
        if fast_forward {
            repo.entries.retain(|_, v| v.is_some());
        } else {
            repo.entries.clear();
        }
        repo.default_branch_tip = snapshot.default_branch_tip.clone();
        repo.origin_default_tip = snapshot.origin_default_tip.clone();
        true
    }

    fn sync_for_snapshot(&mut self, root: &Path, snapshot: &RefTipsSnapshot) {
        if let MergeCacheSync::NeedsAdvance {
            old_default,
            old_origin,
        } = self.check_sync(root, snapshot)
        {
            let (fast_forward, checks) = check_tip_advance(
                root,
                old_default.as_deref(),
                old_origin.as_deref(),
                snapshot.default_branch_tip.as_deref(),
                snapshot.origin_default_tip.as_deref(),
            );
            self.apply_advance(
                root,
                snapshot,
                (old_default, old_origin),
                fast_forward,
                checks,
            );
        }
    }

    /// Returns the merge kind (`"ancestor"`, `"cherry-pick"`, or `"squash"`) if `branch` is
    /// already merged into the default branch, reusing cached results across fast-forward advances.
    pub fn branch_merged_kind<'a>(
        &mut self,
        root: &'a Path,
        snapshot: &RefTipsSnapshot,
        branch: &str,
        ctx: &mut Option<CleanContext<'a>>,
    ) -> Option<String> {
        let tip = snapshot.branch_tip(branch)?;
        self.commit_merged_kind(root, snapshot, tip, ctx)
    }

    /// Returns the merge kind for a commit SHA directly, preserving merged entries across
    /// fast-forward default-branch advances.
    pub fn commit_merged_kind<'a>(
        &mut self,
        root: &'a Path,
        snapshot: &RefTipsSnapshot,
        sha: &str,
        ctx: &mut Option<CleanContext<'a>>,
    ) -> Option<String> {
        self.sync_for_snapshot(root, snapshot);
        if let Some(cached) = self.get_commit_merged_kind(root, snapshot, sha) {
            return cached;
        }
        let clean_ctx = ctx.get_or_insert_with(|| CleanContext::new_for_merge_check(root));
        let kind = clean_ctx.is_commit_merged_kind(sha).map(str::to_string);
        self.insert_commit_merged_kind(root, snapshot, sha, kind.clone());
        kind
    }

    /// Looks up a cached merge result for `sha` under `root` and `snapshot` without running git.
    pub fn get_commit_merged_kind(
        &self,
        root: &Path,
        snapshot: &RefTipsSnapshot,
        sha: &str,
    ) -> Option<Option<String>> {
        let repo = self.repos.get(root)?;
        if repo.default_branch_tip != snapshot.default_branch_tip
            || repo.origin_default_tip != snapshot.origin_default_tip
        {
            return None;
        }
        repo.entries.get(sha).cloned()
    }

    /// Inserts a computed merge result for `sha` under `root` and `snapshot`.
    pub fn insert_commit_merged_kind(
        &mut self,
        root: &Path,
        snapshot: &RefTipsSnapshot,
        sha: &str,
        kind: Option<String>,
    ) {
        if self.repos.len() >= MERGE_CACHE_MAX_REPOS && !self.repos.contains_key(root) {
            self.repos.clear();
        }
        let repo = self
            .repos
            .entry(root.to_path_buf())
            .or_insert_with(|| RepoMergeCache {
                default_branch_tip: snapshot.default_branch_tip.clone(),
                origin_default_tip: snapshot.origin_default_tip.clone(),
                entries: HashMap::new(),
            });
        if repo.default_branch_tip != snapshot.default_branch_tip
            || repo.origin_default_tip != snapshot.origin_default_tip
        {
            return;
        }
        if repo.entries.len() >= MERGE_CACHE_MAX_ENTRIES_PER_REPO && !repo.entries.contains_key(sha)
        {
            repo.entries.clear();
        }
        repo.entries.insert(sha.to_string(), kind);
    }

    /// Returns the total number of cached entries across repositories (for diagnostics and testing).
    pub fn len(&self) -> usize {
        self.repos.values().map(|r| r.entries.len()).sum()
    }

    /// Returns whether the cache is empty.
    pub fn is_empty(&self) -> bool {
        self.repos.values().all(|r| r.entries.is_empty())
    }

    #[cfg(test)]
    pub(crate) fn merge_base_checks(&self) -> usize {
        self.merge_base_checks
    }
}

/// Returns the recorded `base_sha` from `.wt/<id>.start.json`, if present.
pub fn run_start_base_sha(root: &Path, id: &str) -> Result<Option<String>, String> {
    let path = root.join(".wt").join(format!("{id}.start.json"));
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    Ok(val
        .get("base_sha")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string))
}

/// Process-wide ref-tip-cached merge detector shared across surface API calls and request status checks.
pub fn global_merge_cache() -> &'static std::sync::Mutex<RefTipMergeCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<RefTipMergeCache>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(RefTipMergeCache::new()))
}

/// Returns the merge kind for `sha` using `cache`, acquiring the mutex only for cache lookup and
/// insertion so `CleanContext` and `git merge-base` subprocesses never run while holding the lock.
pub fn cached_commit_merged_kind_in<'a>(
    cache: &std::sync::Mutex<RefTipMergeCache>,
    root: &'a Path,
    snapshot: &RefTipsSnapshot,
    sha: &str,
    ctx: &mut Option<CleanContext<'a>>,
) -> Result<Option<String>, String> {
    for _ in 0..3 {
        let advance = {
            let guard = cache
                .lock()
                .map_err(|_| "merge cache lock poisoned".to_string())?;
            match guard.check_sync(root, snapshot) {
                MergeCacheSync::UpToDate => {
                    if let Some(cached) = guard.get_commit_merged_kind(root, snapshot, sha) {
                        return Ok(cached);
                    }
                    None
                }
                MergeCacheSync::NeedsAdvance {
                    old_default,
                    old_origin,
                } => Some((old_default, old_origin)),
            }
        };

        let Some((old_default, old_origin)) = advance else {
            break;
        };

        let (fast_forward, checks) = check_tip_advance(
            root,
            old_default.as_deref(),
            old_origin.as_deref(),
            snapshot.default_branch_tip.as_deref(),
            snapshot.origin_default_tip.as_deref(),
        );

        let mut guard = cache
            .lock()
            .map_err(|_| "merge cache lock poisoned".to_string())?;
        if guard.apply_advance(
            root,
            snapshot,
            (old_default, old_origin),
            fast_forward,
            checks,
        ) {
            if let Some(cached) = guard.get_commit_merged_kind(root, snapshot, sha) {
                return Ok(cached);
            }
            break;
        }
    }

    let clean_ctx = ctx.get_or_insert_with(|| CleanContext::new_for_merge_check(root));
    let kind = clean_ctx.is_commit_merged_kind(sha).map(str::to_string);
    {
        let mut guard = cache
            .lock()
            .map_err(|_| "merge cache lock poisoned".to_string())?;
        guard.insert_commit_merged_kind(root, snapshot, sha, kind.clone());
    }
    Ok(kind)
}

/// Returns the merge kind for `branch` using `cache`, acquiring the mutex only for cache lookup
/// and insertion so `CleanContext` git subprocesses never run while holding the lock.
pub fn cached_branch_merged_kind_in<'a>(
    cache: &std::sync::Mutex<RefTipMergeCache>,
    root: &'a Path,
    snapshot: &RefTipsSnapshot,
    branch: &str,
    ctx: &mut Option<CleanContext<'a>>,
) -> Result<Option<String>, String> {
    let Some(tip) = snapshot.branch_tip(branch) else {
        return Ok(None);
    };
    cached_commit_merged_kind_in(cache, root, snapshot, tip, ctx)
}

/// Returns the merge kind for `sha` using the process-wide merge cache without holding its lock
/// across `CleanContext` git subprocesses.
pub fn cached_commit_merged_kind<'a>(
    root: &'a Path,
    snapshot: &RefTipsSnapshot,
    sha: &str,
    ctx: &mut Option<CleanContext<'a>>,
) -> Result<Option<String>, String> {
    cached_commit_merged_kind_in(global_merge_cache(), root, snapshot, sha, ctx)
}

/// Returns the merge kind for `branch` using the process-wide merge cache without holding its lock
/// across `CleanContext` git subprocesses.
pub fn cached_branch_merged_kind<'a>(
    root: &'a Path,
    snapshot: &RefTipsSnapshot,
    branch: &str,
    ctx: &mut Option<CleanContext<'a>>,
) -> Result<Option<String>, String> {
    cached_branch_merged_kind_in(global_merge_cache(), root, snapshot, branch, ctx)
}

#[cfg(test)]
mod tests {
    use super::{run_clean_surfaces_at, unix_secs_from_system_time};
    use std::time::{Duration, UNIX_EPOCH};

    #[test]
    fn unix_secs_from_system_time_rejects_pre_epoch_time() {
        let pre_epoch = UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("pre-epoch SystemTime");
        let err = unix_secs_from_system_time(pre_epoch)
            .expect_err("expected error for time before UNIX_EPOCH");
        assert!(
            err.contains("UNIX_EPOCH"),
            "error should name UNIX_EPOCH: {err}"
        );
    }

    #[test]
    fn unix_secs_from_system_time_accepts_post_epoch_time() {
        let ts = UNIX_EPOCH + Duration::from_secs(1_800_000_000);
        assert_eq!(unix_secs_from_system_time(ts), Ok(1_800_000_000));
    }

    #[test]
    fn run_clean_surfaces_at_reports_error_on_pre_epoch_time() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pre_epoch = UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("pre-epoch SystemTime");
        let had_errors = run_clean_surfaces_at(tmp.path(), 14, false, true, pre_epoch);
        assert!(had_errors, "pre-epoch system clock must set had_errors");
    }

    #[test]
    fn combine_worktree_request_id_errors_on_missing_root_or_worktree() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let existing_wt = tmp.path().join(".wt").join("combine-req1");
        std::fs::create_dir_all(&existing_wt).expect("create combine dir");

        let missing_root = tmp.path().join("no-such-root");
        let root_err = super::combine_worktree_request_id(&missing_root, &existing_wt)
            .expect_err("missing root must fail");
        assert!(
            root_err.contains(&missing_root.display().to_string()),
            "error should name missing root: {root_err}"
        );

        let missing_wt = tmp.path().join(".wt").join("combine-missing");
        let wt_err = super::combine_worktree_request_id(tmp.path(), &missing_wt)
            .expect_err("missing worktree path must fail");
        assert!(
            wt_err.contains(&missing_wt.display().to_string()),
            "error should name missing worktree path: {wt_err}"
        );

        assert_eq!(
            super::combine_worktree_request_id(tmp.path(), &existing_wt),
            Ok(Some("req1".to_string()))
        );

        let root_no_wt = tempfile::tempdir().expect("tempdir");
        let outside = root_no_wt.path().join("other");
        std::fs::create_dir_all(&outside).expect("create other dir");
        assert_eq!(
            super::combine_worktree_request_id(root_no_wt.path(), &outside),
            Ok(None)
        );
    }

    #[cfg(unix)]
    #[test]
    fn combine_worktree_request_id_errors_on_dangling_wt_symlink() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target = tmp.path().join("nonexistent-wt-target");
        let wt_link = tmp.path().join(".wt");
        std::os::unix::fs::symlink(&target, &wt_link).expect("create dangling .wt symlink");
        let existing_wt = tmp.path().join("other-wt");
        std::fs::create_dir_all(&existing_wt).expect("create other dir");

        let err = super::combine_worktree_request_id(tmp.path(), &existing_wt)
            .expect_err("dangling .wt symlink must fail canonicalize");
        assert!(
            err.contains(".wt"),
            "error should name .wt directory: {err}"
        );
    }

    #[test]
    fn is_blyte_cli_executable_accepts_only_blyte_binary() {
        use super::is_blyte_cli_executable;
        use std::path::Path;

        assert!(is_blyte_cli_executable(Path::new("/usr/local/bin/blyte")));
        assert!(is_blyte_cli_executable(Path::new("blyte")));
        assert!(is_blyte_cli_executable(Path::new("/opt/bin/blyte.exe")));
        assert!(is_blyte_cli_executable(Path::new("BLYTE.EXE")));
        assert!(is_blyte_cli_executable(Path::new("Blyte")));

        assert!(!is_blyte_cli_executable(Path::new(
            "/target/debug/deps/blyte-1234567890abcdef"
        )));
        assert!(!is_blyte_cli_executable(Path::new(
            "/target/debug/deps/test_clean-1234567890abcdef"
        )));
        assert!(!is_blyte_cli_executable(Path::new(
            "/usr/local/bin/blyte-agent"
        )));
        assert!(!is_blyte_cli_executable(Path::new("blyte.sh")));
        assert!(!is_blyte_cli_executable(Path::new("")));
        assert!(!is_blyte_cli_executable(Path::new("/")));
    }

    #[test]
    fn spawn_background_clean_skips_when_running_under_test_binary() {
        let exe = std::env::current_exe().expect("current_exe");
        assert!(
            !super::is_blyte_cli_executable(&exe),
            "test binary {} must not be treated as blyte CLI",
            exe.display()
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let wt_dir = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt_dir).expect("create .wt");

        super::spawn_background_clean(tmp.path(), Some("LOCKED1"));

        assert!(
            !wt_dir.join("clean.last").exists(),
            "test binary must not claim debounce slot"
        );
        assert!(
            !wt_dir.join("clean.log").exists(),
            "test binary must not create .wt/clean.log"
        );
    }

    #[cfg(unix)]
    #[test]
    fn available_disk_bytes_probes_existing_dir_and_errors_on_missing_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let avail = super::available_disk_bytes(tmp.path())
            .expect("available_disk_bytes should succeed on existing tempdir");
        assert!(avail > 0, "expected positive available disk bytes");

        let missing = tmp.path().join("does-not-exist-for-statvfs");
        let err = super::available_disk_bytes(&missing)
            .expect_err("available_disk_bytes should fail for missing path");
        assert!(
            err.contains("statvfs failed"),
            "unexpected statvfs error: {err}"
        );
    }

    #[test]
    fn resolve_min_free_bytes_with_handles_env_overrides_and_errors() {
        use super::{
            resolve_min_free_bytes_with, DEFAULT_MIN_FREE_BYTES, GIB_BYTES, MIN_FREE_BYTES_ENV,
            MIN_FREE_GIB_ENV,
        };

        let none = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |_| None).unwrap();
        assert_eq!(none, DEFAULT_MIN_FREE_BYTES);

        let zero_bytes = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_BYTES_ENV).then(|| "0".to_string())
        })
        .unwrap();
        assert_eq!(zero_bytes, 0);

        let custom_bytes = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| match k {
            MIN_FREE_BYTES_ENV => Some("123456".to_string()),
            MIN_FREE_GIB_ENV => Some("10".to_string()),
            _ => None,
        })
        .unwrap();
        assert_eq!(custom_bytes, 123_456);

        let zero_gib = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_GIB_ENV).then(|| "0".to_string())
        })
        .unwrap();
        assert_eq!(zero_gib, 0);

        let int_gib = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_GIB_ENV).then(|| "3".to_string())
        })
        .unwrap();
        assert_eq!(int_gib, 3 * GIB_BYTES);

        let frac_gib = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_GIB_ENV).then(|| "1.5".to_string())
        })
        .unwrap();
        assert_eq!(frac_gib, GIB_BYTES + GIB_BYTES / 2);

        let bad_bytes = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_BYTES_ENV).then(|| "nope".to_string())
        })
        .unwrap_err();
        assert!(bad_bytes.contains(MIN_FREE_BYTES_ENV), "{bad_bytes}");

        let bad_gib = resolve_min_free_bytes_with(DEFAULT_MIN_FREE_BYTES, |k| {
            (k == MIN_FREE_GIB_ENV).then(|| "-2".to_string())
        })
        .unwrap_err();
        assert!(bad_gib.contains(MIN_FREE_GIB_ENV), "{bad_gib}");
    }

    fn create_sample_caches(
        root: &std::path::Path,
    ) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
        let wt = root.join(".wt");
        let land_target = wt.join("land-target");
        let base_target = wt.join("base-check").join("target");
        let sccache = wt.join("sccache");
        std::fs::create_dir_all(&land_target).unwrap();
        std::fs::create_dir_all(&base_target).unwrap();
        std::fs::create_dir_all(&sccache).unwrap();
        std::fs::write(land_target.join("artifact.bin"), vec![1u8; 4096]).unwrap();
        std::fs::write(base_target.join("artifact.bin"), vec![2u8; 4096]).unwrap();
        std::fs::write(sccache.join("entry.bin"), vec![3u8; 4096]).unwrap();
        (land_target, base_target, sccache)
    }

    #[test]
    fn ensure_disk_space_healthy_disk_does_not_touch_caches() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (land_target, base_target, sccache) = create_sample_caches(tmp.path());
        let mut notice = Vec::new();
        let mut calls = 0usize;

        let res = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| {
                calls += 1;
                Ok(10 * super::GIB_BYTES)
            },
            &mut notice,
        );

        assert!(res.is_ok(), "{res:?}");
        assert_eq!(calls, 1, "healthy disk should probe only once");
        assert!(notice.is_empty(), "healthy disk should emit no notice");
        assert!(land_target.exists(), ".wt/land-target must be untouched");
        assert!(
            base_target.exists(),
            ".wt/base-check/target must be untouched"
        );
        assert!(sccache.exists(), ".wt/sccache must be untouched");
    }

    #[test]
    fn ensure_disk_space_low_disk_prunes_unlocked_caches_and_recovers() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (land_target, base_target, sccache) = create_sample_caches(tmp.path());
        let mut notice = Vec::new();
        let mut calls = 0usize;

        let res = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| {
                calls += 1;
                if calls == 1 {
                    Ok(super::GIB_BYTES)
                } else {
                    Ok(3 * super::GIB_BYTES)
                }
            },
            &mut notice,
        );

        assert!(res.is_ok(), "{res:?}");
        assert_eq!(calls, 2, "low disk should re-probe after pruning");
        assert!(!land_target.exists(), ".wt/land-target should be pruned");
        assert!(
            !base_target.exists(),
            ".wt/base-check/target should be pruned"
        );
        assert!(!sccache.exists(), ".wt/sccache should be pruned");

        let notice_str = String::from_utf8(notice).unwrap();
        assert!(
            notice_str
                .contains("blyte: low disk space (1 GiB free); pruned 12 KiB of build caches"),
            "unexpected notice: {notice_str:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn ensure_disk_space_low_disk_preserves_locked_caches_while_pruning_unlocked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (land_target, base_target, sccache) = create_sample_caches(tmp.path());
        let land_lock = tmp.path().join(".wt").join("land-check.lock");
        let base_lock = tmp.path().join(".wt").join("base-check.lock");
        let _land_guard = super::try_acquire_worktree_lock(&land_lock)
            .unwrap()
            .expect("acquire land-check.lock");
        let _base_guard = super::try_acquire_worktree_lock(&base_lock)
            .unwrap()
            .expect("acquire base-check.lock");

        let mut notice = Vec::new();
        let mut calls = 0usize;
        let res = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| {
                calls += 1;
                if calls == 1 {
                    Ok(super::GIB_BYTES)
                } else {
                    Ok(3 * super::GIB_BYTES)
                }
            },
            &mut notice,
        );

        assert!(res.is_ok(), "{res:?}");
        assert!(
            land_target.exists(),
            "locked .wt/land-target must never be removed"
        );
        assert!(
            base_target.exists(),
            "locked .wt/base-check/target must never be removed"
        );
        assert!(!sccache.exists(), "unlocked .wt/sccache should be pruned");

        let notice_str = String::from_utf8(notice).unwrap();
        assert!(
            notice_str.contains("pruned 4 KiB of build caches"),
            "unexpected notice: {notice_str:?}"
        );
    }

    #[test]
    fn ensure_disk_space_still_below_hard_floor_after_pruning_fails_fast() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (land_target, base_target, sccache) = create_sample_caches(tmp.path());
        let mut notice = Vec::new();

        let err = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| Ok(super::GIB_BYTES + super::GIB_BYTES / 2),
            &mut notice,
        )
        .expect_err("disk remaining below 2 GiB hard floor must fail fast");

        assert!(
            !land_target.exists(),
            "caches should have been pruned before failing"
        );
        assert!(
            !base_target.exists(),
            "caches should have been pruned before failing"
        );
        assert!(
            !sccache.exists(),
            "caches should have been pruned before failing"
        );
        assert!(
            err.contains("insufficient disk space (1.5 GiB free after pruning caches)"),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("blyte clean --all --caches"),
            "error must include actionable recovery hint: {err}"
        );
    }

    #[test]
    fn ensure_disk_space_custom_threshold_below_default_hard_floor_uses_custom_floor() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let one_gib = super::GIB_BYTES;
        let mut notice = Vec::new();

        let ok = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            one_gib,
            |_p| Ok(one_gib + one_gib / 5),
            &mut notice,
        );
        assert!(
            ok.is_ok(),
            "above custom 1 GiB threshold should pass: {ok:?}"
        );

        let mut calls = 0usize;
        let recovered = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            one_gib,
            |_p| {
                calls += 1;
                if calls == 1 {
                    Ok(one_gib / 2)
                } else {
                    Ok(one_gib)
                }
            },
            &mut notice,
        );
        assert!(
            recovered.is_ok(),
            "recovering to custom 1 GiB threshold (below 2 GiB default floor) should pass: {recovered:?}"
        );

        let err = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            one_gib,
            |_p| Ok(one_gib / 2),
            &mut notice,
        )
        .expect_err("remaining below custom 1 GiB floor must fail");
        assert!(
            err.contains("insufficient disk space (512 MiB free after pruning caches)"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn ensure_disk_space_zero_threshold_disables_check_cleanly() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let (land_target, base_target, sccache) = create_sample_caches(tmp.path());
        let mut notice = Vec::new();
        let mut probe_called = false;

        let res = super::ensure_disk_space_or_prune_caches_with(
            tmp.path(),
            0,
            |_p| {
                probe_called = true;
                Ok(0)
            },
            &mut notice,
        );

        assert!(res.is_ok(), "{res:?}");
        assert!(!probe_called, "disabled guard must not invoke disk probe");
        assert!(notice.is_empty(), "disabled guard must emit no notice");
        assert!(land_target.exists());
        assert!(base_target.exists());
        assert!(sccache.exists());
    }

    #[test]
    fn ensure_disk_space_prunes_other_registered_repos_when_main_still_low() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let main_repo = tmp.path().join("main-repo");
        let idle_repo_b = tmp.path().join("idle-repo-b");
        let idle_repo_c = tmp.path().join("idle-repo-c");
        std::fs::create_dir_all(&main_repo).unwrap();
        std::fs::create_dir_all(&idle_repo_b).unwrap();
        std::fs::create_dir_all(&idle_repo_c).unwrap();

        let (main_land, _, _) = create_sample_caches(&main_repo);
        let (b_land, b_base, b_sccache) = create_sample_caches(&idle_repo_b);
        let (c_land, _, _) = create_sample_caches(&idle_repo_c);

        let mut notice = Vec::new();
        let mut calls = 0usize;
        let res = super::ensure_disk_space_or_prune_caches_with_repos(
            &main_repo,
            &[idle_repo_b.clone(), idle_repo_c.clone()],
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| {
                calls += 1;
                match calls {
                    1 => Ok(super::GIB_BYTES),
                    2 => Ok(super::GIB_BYTES + super::GIB_BYTES / 2),
                    _ => Ok(6 * super::GIB_BYTES),
                }
            },
            &mut notice,
        );

        assert!(res.is_ok(), "{res:?}");
        assert!(!main_land.exists(), "main repo caches must be pruned first");
        assert!(
            !b_land.exists() && !b_base.exists() && !b_sccache.exists(),
            "first idle registered repo caches must be pruned when still below threshold"
        );
        assert!(
            c_land.exists(),
            "subsequent registered repos must not be pruned once disk recovers above threshold"
        );
    }

    #[test]
    fn try_claim_background_clean_all_slot_enforces_daily_debounce_and_lock() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let state_dir = tmp.path().join("state");

        assert!(super::try_claim_background_clean_all_slot(&state_dir, 100_000).unwrap());
        assert!(!super::try_claim_background_clean_all_slot(&state_dir, 100_000 + 3600).unwrap());
        assert!(!super::try_claim_background_clean_all_slot(
            &state_dir,
            100_000 + super::BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS - 1
        )
        .unwrap());

        let lock_guard = super::try_acquire_worktree_lock(&state_dir.join("clean-all.lock"))
            .unwrap()
            .expect("acquire clean-all.lock");
        assert!(!super::try_claim_background_clean_all_slot(
            &state_dir,
            100_000 + super::BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS
        )
        .unwrap());
        drop(lock_guard);

        assert!(super::try_claim_background_clean_all_slot(
            &state_dir,
            100_000 + super::BACKGROUND_CLEAN_ALL_DEBOUNCE_SECS
        )
        .unwrap());
    }

    #[test]
    fn cached_merge_kind_in_hits_cache_and_invalidates_on_tip_change() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        run_git(&["init", "-b", "main"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        run_git(&["add", "base.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "initial"]);

        run_git(&["checkout", "-b", "wip/R1"]);
        std::fs::write(root.join("feat.txt"), "feat\n").unwrap();
        run_git(&["add", "feat.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "feat"]);
        let tip = run_git(&["rev-parse", "HEAD"]);
        run_git(&["checkout", "main"]);

        let cache = std::sync::Mutex::new(super::RefTipMergeCache::new());
        let snap1 = super::RefTipsSnapshot::load(root).expect("load snap1");

        let mut ctx1 = None;
        let unmerged =
            super::cached_branch_merged_kind_in(&cache, root, &snap1, "wip/R1", &mut ctx1)
                .expect("first lookup");
        assert_eq!(unmerged, None);
        assert!(ctx1.is_some());
        assert_eq!(cache.lock().unwrap().len(), 1);

        let mut ctx_hit = None;
        let hit = super::cached_commit_merged_kind_in(&cache, root, &snap1, &tip, &mut ctx_hit)
            .expect("cached lookup");
        assert_eq!(hit, None);
        assert!(ctx_hit.is_none());

        run_git(&[
            "merge",
            "--no-ff",
            "--no-gpg-sign",
            "wip/R1",
            "-m",
            "merge wip/R1",
        ]);
        let snap2 = super::RefTipsSnapshot::load(root).expect("load snap2");

        let mut ctx2 = None;
        let merged = super::cached_branch_merged_kind_in(&cache, root, &snap2, "wip/R1", &mut ctx2)
            .expect("post-merge lookup");
        assert_eq!(merged.as_deref(), Some("ancestor"));
        assert!(ctx2.is_some());
        assert_eq!(cache.lock().unwrap().len(), 1);
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 1);

        let mut ctx2_hit = None;
        let merged_hit =
            super::cached_branch_merged_kind_in(&cache, root, &snap2, "wip/R1", &mut ctx2_hit)
                .expect("post-merge cache hit");
        assert_eq!(merged_hit.as_deref(), Some("ancestor"));
        assert!(ctx2_hit.is_none());
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 1);
    }

    #[test]
    fn merge_cache_preserves_merged_entries_on_fast_forward_and_resets_on_force_push() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };

        run_git(&["init", "-b", "main"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        run_git(&["add", "base.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "initial"]);
        let initial_sha = run_git(&["rev-parse", "HEAD"]);

        run_git(&["checkout", "-b", "wip/MERGED"]);
        std::fs::write(root.join("merged.txt"), "merged\n").unwrap();
        run_git(&["add", "merged.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "merged feat"]);
        let merged_tip = run_git(&["rev-parse", "HEAD"]);

        run_git(&["checkout", "main"]);
        run_git(&[
            "merge",
            "--no-ff",
            "--no-gpg-sign",
            "wip/MERGED",
            "-m",
            "merge wip/MERGED",
        ]);
        let main_after_first = run_git(&["rev-parse", "HEAD"]);

        run_git(&["checkout", "-b", "wip/LANDING"]);
        std::fs::write(root.join("landing.txt"), "landing\n").unwrap();
        run_git(&["add", "landing.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "landing feat"]);

        run_git(&["checkout", "main"]);
        run_git(&["checkout", "-b", "wip/OPEN"]);
        std::fs::write(root.join("open.txt"), "open\n").unwrap();
        run_git(&["add", "open.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "open feat"]);
        run_git(&["checkout", "main"]);

        let cache = std::sync::Mutex::new(super::RefTipMergeCache::new());
        let snap1 = super::RefTipsSnapshot::load(root).expect("load snap1");

        let mut ctx = None;
        assert_eq!(
            super::cached_branch_merged_kind_in(&cache, root, &snap1, "wip/MERGED", &mut ctx)
                .unwrap()
                .as_deref(),
            Some("ancestor")
        );
        assert_eq!(
            super::cached_branch_merged_kind_in(&cache, root, &snap1, "wip/LANDING", &mut ctx)
                .unwrap(),
            None
        );
        assert_eq!(
            super::cached_branch_merged_kind_in(&cache, root, &snap1, "wip/OPEN", &mut ctx)
                .unwrap(),
            None
        );
        assert_eq!(cache.lock().unwrap().len(), 3);
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 0);

        run_git(&[
            "merge",
            "--no-ff",
            "--no-gpg-sign",
            "wip/LANDING",
            "-m",
            "merge wip/LANDING",
        ]);
        let snap2 = super::RefTipsSnapshot::load(root).expect("load snap2");

        let mut ctx_preserved = None;
        let still_merged = super::cached_commit_merged_kind_in(
            &cache,
            root,
            &snap2,
            &merged_tip,
            &mut ctx_preserved,
        )
        .expect("already-merged commit should hit cache after fast-forward");
        assert_eq!(still_merged.as_deref(), Some("ancestor"));
        assert!(
            ctx_preserved.is_none(),
            "already-merged commit must not create CleanContext or run extra merge git calls"
        );
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 1);
        assert_eq!(cache.lock().unwrap().len(), 1);

        let mut ctx_landing = None;
        let now_merged = super::cached_branch_merged_kind_in(
            &cache,
            root,
            &snap2,
            "wip/LANDING",
            &mut ctx_landing,
        )
        .expect("previously unmerged commit should be re-checked");
        assert_eq!(now_merged.as_deref(), Some("ancestor"));
        assert!(ctx_landing.is_some());
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 1);

        let mut ctx_open = None;
        let still_open =
            super::cached_branch_merged_kind_in(&cache, root, &snap2, "wip/OPEN", &mut ctx_open)
                .expect("still unmerged commit should be re-checked");
        assert_eq!(still_open, None);
        assert!(ctx_open.is_some());
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 1);
        assert_eq!(cache.lock().unwrap().len(), 3);

        run_git(&["reset", "--hard", &main_after_first]);
        let snap_rewind = super::RefTipsSnapshot::load(root).expect("load snap_rewind");

        let mut ctx_rewound_landing = None;
        let rewound_landing = super::cached_branch_merged_kind_in(
            &cache,
            root,
            &snap_rewind,
            "wip/LANDING",
            &mut ctx_rewound_landing,
        )
        .expect("force-push/reset must invalidate previously merged commit");
        assert_eq!(rewound_landing, None);
        assert!(ctx_rewound_landing.is_some());
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 2);

        let mut ctx_rewound_merged = None;
        let rewound_merged = super::cached_commit_merged_kind_in(
            &cache,
            root,
            &snap_rewind,
            &merged_tip,
            &mut ctx_rewound_merged,
        )
        .expect("non-fast-forward reset must flush all cached merged entries");
        assert_eq!(rewound_merged.as_deref(), Some("ancestor"));
        assert!(
            ctx_rewound_merged.is_some(),
            "previously merged commit must be recomputed after non-fast-forward reset"
        );

        run_git(&["reset", "--hard", &initial_sha]);
        std::fs::write(root.join("force.txt"), "diverged\n").unwrap();
        run_git(&["add", "force.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "diverged main"]);
        let snap_force = super::RefTipsSnapshot::load(root).expect("load snap_force");

        let mut ctx_force = None;
        let after_force = super::cached_commit_merged_kind_in(
            &cache,
            root,
            &snap_force,
            &merged_tip,
            &mut ctx_force,
        )
        .expect("diverged force-push must invalidate cached merged commit");
        assert_eq!(after_force, None);
        assert!(ctx_force.is_some());
        assert_eq!(cache.lock().unwrap().merge_base_checks(), 3);
    }

    #[test]
    fn file_mtime_older_than_rejects_future_mtime() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let file = tmp.path().join("record.json");
        std::fs::write(&file, "{}").unwrap();
        let mtime = std::fs::metadata(&file).unwrap().modified().unwrap();
        let earlier_now = mtime - std::time::Duration::from_secs(60);

        let err = super::file_mtime_older_than(&file, 7, earlier_now)
            .expect_err("future mtime must return an error");
        assert!(
            err.contains(&file.display().to_string()),
            "error must name file path: {err}"
        );
        assert!(
            err.contains("in the future"),
            "error must explain future mtime: {err}"
        );
    }

    #[test]
    fn canonicalize_worktree_path_fails_on_missing_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let missing = tmp.path().join(".wt").join("MISSING_WT");

        let err = super::canonicalize_worktree_path(&missing)
            .expect_err("missing worktree path must return an error");
        assert!(
            err.contains(&missing.display().to_string()),
            "error must name missing worktree path: {err}"
        );
    }

    #[test]
    fn should_delete_session_branch_propagates_merge_check_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&["init", "-b", "main"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        run_git(&["add", "base.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "initial"]);

        let wt_dir = root.join(".wt");
        std::fs::create_dir_all(&wt_dir).unwrap();
        let edit_wt = wt_dir.join("EDIT1");
        run_git(&[
            "worktree",
            "add",
            "-b",
            "wip/EDIT1",
            edit_wt.to_str().unwrap(),
        ]);
        std::fs::write(edit_wt.join("change.txt"), "edit\n").unwrap();
        let out = std::process::Command::new("git")
            .args(["add", "change.txt"])
            .current_dir(&edit_wt)
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = std::process::Command::new("git")
            .args(["commit", "--no-gpg-sign", "-m", "unmerged edit"])
            .current_dir(&edit_wt)
            .env("GIT_AUTHOR_NAME", "test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .output()
            .unwrap();
        assert!(out.status.success());

        std::fs::write(wt_dir.join("EDIT1.edit.json"), "{}").unwrap();
        std::fs::write(
            wt_dir.join("CHILD1.start.json"),
            r#"{"base":"wip/EDIT1","started_at":1}"#,
        )
        .unwrap();
        std::fs::write(wt_dir.join("CHILD1.verdict.json"), "not valid json").unwrap();

        let mut ctx = super::CleanContext::new(root);
        let err = super::should_delete_session_branch(&mut ctx, true, "wip/EDIT1")
            .expect_err("corrupt child verdict must fail branch merge check");
        assert!(
            err.contains("wip/EDIT1"),
            "error must name branch wip/EDIT1: {err}"
        );
        assert!(
            err.contains("CHILD1.verdict.json"),
            "error must name unreadable verdict file: {err}"
        );

        let dry_stats =
            super::clean_repo_with_options(root, 0, true, None, true, 0, Some(Ok(Vec::new())));
        assert!(
            dry_stats.had_errors,
            "dry-run clean must report merge check error"
        );

        let stats =
            super::clean_repo_with_options(root, 0, false, None, true, 0, Some(Ok(Vec::new())));
        assert!(stats.had_errors, "clean must report merge check error");
        let branch_check = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "refs/heads/wip/EDIT1"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            branch_check.status.success(),
            "branch wip/EDIT1 must not be deleted when merge check errors"
        );
    }

    #[cfg(unix)]
    #[test]
    fn sweep_orphaned_wip_branches_fails_loudly_on_unresolvable_worktree_path() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let run_git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .args(args)
                .current_dir(root)
                .env("GIT_AUTHOR_NAME", "test")
                .env("GIT_AUTHOR_EMAIL", "test@example.com")
                .env("GIT_COMMITTER_NAME", "test")
                .env("GIT_COMMITTER_EMAIL", "test@example.com")
                .output()
                .expect("spawn git");
            assert!(
                out.status.success(),
                "git {:?} failed: {}",
                args,
                String::from_utf8_lossy(&out.stderr)
            );
        };

        run_git(&["init", "-b", "main"]);
        std::fs::write(root.join("base.txt"), "base\n").unwrap();
        run_git(&["add", "base.txt"]);
        run_git(&["commit", "--no-gpg-sign", "-m", "initial"]);
        run_git(&["branch", "wip/ORPHAN"]);

        let broken_link = root.join("broken-wt");
        std::os::unix::fs::symlink(root.join("missing-target"), &broken_link).unwrap();

        let err = super::canonicalize_worktree_if_present(&broken_link)
            .expect_err("broken symlink worktree path must return an error");
        assert!(
            err.contains(&broken_link.display().to_string()),
            "error must name unresolvable worktree path: {err}"
        );

        let all_worktrees = vec![super::GitWorktreeInfo {
            path: broken_link,
            head_sha: None,
            branch: Some("wip/ORPHAN".to_string()),
            is_bare: false,
        }];
        let mut ctx = super::CleanContext::new(root);
        let had_errors = super::sweep_orphaned_wip_branches(
            root,
            &mut ctx,
            &all_worktrees,
            &std::collections::HashSet::new(),
            &std::collections::HashSet::new(),
            None,
            false,
            true,
        );
        assert!(
            had_errors,
            "sweep must report an error when a worktree path cannot be resolved"
        );
        let branch_check = std::process::Command::new("git")
            .args(["rev-parse", "--verify", "refs/heads/wip/ORPHAN"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(
            branch_check.status.success(),
            "wip/ORPHAN must not be deleted when its worktree path cannot be resolved"
        );
    }

    #[test]
    fn sweep_expired_passed_trees_fails_loudly_when_now_before_unix_epoch() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let passed_dir = tmp.path().join(".wt").join("passed");
        std::fs::create_dir_all(&passed_dir).unwrap();
        let entry = passed_dir.join("entry.json");
        std::fs::write(&entry, r#"{"ts":1}"#).unwrap();

        let pre_epoch = std::time::UNIX_EPOCH - std::time::Duration::from_secs(60);
        let err = super::sweep_expired_passed_trees_inner(tmp.path(), pre_epoch, false, true)
            .expect_err("pre-epoch clock must return an error");
        assert!(
            err.contains(&passed_dir.display().to_string()),
            "error must name passed directory: {err}"
        );
        assert!(
            err.contains("UNIX_EPOCH"),
            "error must explain UNIX_EPOCH failure: {err}"
        );

        let (freed, had_errors) =
            super::sweep_expired_passed_trees(tmp.path(), pre_epoch, false, true);
        assert_eq!(freed, 0);
        assert!(had_errors);
        assert!(
            entry.exists(),
            "passed tree entry must not be deleted on clock error"
        );
    }

    #[test]
    fn filter_cross_repo_candidates_fails_on_unresolvable_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let existing_main = tmp.path().join("main");
        let existing_other = tmp.path().join("other");
        std::fs::create_dir_all(&existing_main).unwrap();
        std::fs::create_dir_all(&existing_other).unwrap();

        let missing_main = tmp.path().join("missing-main");
        let err_main = super::filter_cross_repo_candidates(
            &missing_main,
            std::slice::from_ref(&existing_other),
        )
        .expect_err("missing main_root must fail");
        assert!(
            err_main.contains(&missing_main.display().to_string()),
            "error must name missing main_root: {err_main}"
        );

        let missing_repo = tmp.path().join("missing-repo");
        let err_repo = super::filter_cross_repo_candidates(
            &existing_main,
            std::slice::from_ref(&missing_repo),
        )
        .expect_err("missing registered repo must fail");
        assert!(
            err_repo.contains(&missing_repo.display().to_string()),
            "error must name missing registered repo: {err_repo}"
        );
    }

    #[test]
    fn ensure_disk_space_with_repos_fails_on_unresolvable_paths() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let existing_main = tmp.path().join("main");
        let existing_extra = tmp.path().join("extra");
        std::fs::create_dir_all(&existing_main).unwrap();
        std::fs::create_dir_all(&existing_extra).unwrap();

        let missing_main = tmp.path().join("missing-main");
        let mut notice = Vec::new();
        let err_main = super::ensure_disk_space_or_prune_caches_with_repos(
            &missing_main,
            std::slice::from_ref(&existing_extra),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| Ok(super::GIB_BYTES),
            &mut notice,
        )
        .expect_err("missing main_root must fail when pruning extra repos");
        assert!(
            err_main.contains(&missing_main.display().to_string()),
            "error must name missing main_root: {err_main}"
        );

        let missing_extra = tmp.path().join("missing-extra");
        let err_extra = super::ensure_disk_space_or_prune_caches_with_repos(
            &existing_main,
            std::slice::from_ref(&missing_extra),
            super::DEFAULT_MIN_FREE_BYTES,
            |_p| Ok(super::GIB_BYTES),
            &mut notice,
        )
        .expect_err("missing extra repo must fail");
        assert!(
            err_extra.contains(&missing_extra.display().to_string()),
            "error must name missing extra repo: {err_extra}"
        );
    }

    #[test]
    fn format_utc_year_month_secs_handles_epoch_leap_year_and_month_boundaries() {
        assert_eq!(super::format_utc_year_month_secs(0), "1970-01");
        assert_eq!(super::format_utc_year_month_secs(1_700_000_000), "2023-11");
        assert_eq!(super::format_utc_year_month_secs(1_709_164_800), "2024-02");
        assert_eq!(super::format_utc_year_month_secs(1_709_251_200), "2024-03");
        assert_eq!(super::format_utc_year_month_secs(1_735_689_599), "2024-12");
        assert_eq!(super::format_utc_year_month_secs(1_735_689_600), "2025-01");
    }

    #[test]
    fn archive_single_run_moves_all_artifacts_and_renames_start_json_last() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wt_dir = tmp.path().join(".wt");
        let tasks_dir = wt_dir.join("tasks");
        std::fs::create_dir_all(&tasks_dir).unwrap();

        for &ext in super::RUN_ARTIFACT_EXTENSIONS {
            std::fs::write(wt_dir.join(format!("R1.{ext}")), format!("content-{ext}")).unwrap();
        }
        std::fs::write(tasks_dir.join("R1.md"), "task prompt").unwrap();

        let dest_dir = wt_dir.join("archive").join("2026-03").join("R1");
        let mut order: Vec<String> = Vec::new();
        let (moved, bytes) =
            super::archive_single_run_with_rename(&wt_dir, "R1", &dest_dir, |src, dst| {
                order.push(
                    src.strip_prefix(&wt_dir)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
                std::fs::rename(src, dst)
            })
            .expect("archive run");

        assert_eq!(moved, super::RUN_ARTIFACT_EXTENSIONS.len() + 1);
        assert!(bytes > 0);
        assert_eq!(
            order.last().map(String::as_str),
            Some("R1.start.json"),
            "start.json must be renamed strictly last, got order: {order:?}"
        );
        assert!(
            order.iter().any(|p| p == "tasks/R1.md"),
            "tasks/R1.md must be moved before start.json: {order:?}"
        );

        for &ext in super::RUN_ARTIFACT_EXTENSIONS {
            assert!(!wt_dir.join(format!("R1.{ext}")).exists());
            assert_eq!(
                std::fs::read_to_string(dest_dir.join(format!("R1.{ext}"))).unwrap(),
                format!("content-{ext}")
            );
        }
        assert!(!tasks_dir.join("R1.md").exists());
        assert_eq!(
            std::fs::read_to_string(dest_dir.join("tasks").join("R1.md")).unwrap(),
            "task prompt"
        );
    }

    #[test]
    fn archive_single_run_leaves_start_json_in_place_when_sidecar_rename_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wt_dir = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(wt_dir.join("R2.json"), "{}").unwrap();
        std::fs::write(wt_dir.join("R2.log"), "log").unwrap();
        std::fs::write(wt_dir.join("R2.start.json"), r#"{"id":"R2"}"#).unwrap();

        let dest_dir = wt_dir.join("archive").join("2026-03").join("R2");
        let err = super::archive_single_run_with_rename(&wt_dir, "R2", &dest_dir, |src, dst| {
            if src.file_name().and_then(|n| n.to_str()) == Some("R2.log") {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "simulated failure",
                ));
            }
            std::fs::rename(src, dst)
        })
        .expect_err("simulated sidecar rename failure must return error");
        assert!(
            err.contains("R2.log"),
            "error should name failed file: {err}"
        );
        assert!(
            wt_dir.join("R2.start.json").is_file(),
            "R2.start.json must remain in flat .wt when an earlier sidecar rename fails"
        );
        assert!(
            !dest_dir.join("R2.start.json").exists(),
            "R2.start.json must not be moved into archive on failure"
        );
    }

    #[test]
    fn find_archived_run_dir_prefers_newest_month_and_collision_suffix() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wt_dir = tmp.path().join(".wt");
        let jan = wt_dir.join("archive").join("2026-01").join("R1");
        let mar = wt_dir.join("archive").join("2026-03").join("R1");
        let mar2 = wt_dir.join("archive").join("2026-03").join("R1-2");
        std::fs::create_dir_all(&jan).unwrap();
        std::fs::create_dir_all(&mar).unwrap();
        std::fs::write(jan.join("R1.start.json"), "{}").unwrap();
        std::fs::write(mar.join("R1.start.json"), "{}").unwrap();

        assert_eq!(
            super::find_archived_run_dir(&wt_dir, "R1"),
            Some(mar.clone())
        );

        std::fs::create_dir_all(&mar2).unwrap();
        std::fs::write(mar2.join("R1.start.json"), "{}").unwrap();
        assert_eq!(super::find_archived_run_dir(&wt_dir, "R1"), Some(mar2));

        assert_eq!(super::find_archived_run_dir(&wt_dir, "../R1"), None);
        assert_eq!(super::find_archived_run_dir(&wt_dir, "a/b"), None);
        assert_eq!(super::find_archived_run_dir(&wt_dir, ""), None);
        assert_eq!(super::find_archived_run_dir(&wt_dir, "MISSING"), None);
    }

    #[test]
    fn is_year_month_dir_name_distinguishes_month_buckets_from_id_reuse_dirs() {
        assert!(super::is_year_month_dir_name("2026-01"));
        assert!(super::is_year_month_dir_name("2026-12"));
        assert!(super::is_year_month_dir_name("1970-01"));
        assert!(!super::is_year_month_dir_name("2026-00"));
        assert!(!super::is_year_month_dir_name("2026-13"));
        assert!(!super::is_year_month_dir_name("2026-1"));
        assert!(!super::is_year_month_dir_name("R1-1700000000"));
        assert!(!super::is_year_month_dir_name("R1-1700000000-2"));
        assert!(!super::is_year_month_dir_name("combined"));
        assert!(!super::is_year_month_dir_name(""));
    }

    #[test]
    fn is_archive_entry_expired_enforces_three_day_boundary() {
        assert_eq!(super::ARCHIVE_RETENTION_DAYS, 3);
        let now = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
        let three_days = std::time::Duration::from_secs(3 * 86_400);

        assert!(!super::is_archive_entry_expired(
            now - (three_days - std::time::Duration::from_secs(1)),
            now
        ));
        assert!(super::is_archive_entry_expired(now - three_days, now));
        assert!(super::is_archive_entry_expired(
            now - (three_days + std::time::Duration::from_secs(1)),
            now
        ));
        assert!(!super::is_archive_entry_expired(
            now + std::time::Duration::from_secs(60),
            now
        ));
    }

    #[test]
    fn sweep_expired_archive_entries_deletes_expired_and_cleans_empty_parents() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        let archive_root = root.join(".wt").join("archive");
        let now = std::time::SystemTime::now();
        let day = |d: u64| now - std::time::Duration::from_secs(d * 86_400 + 60);

        let old_month = archive_root.join("2026-01");
        let old_run = old_month.join("OLD_RUN");
        std::fs::create_dir_all(&old_run).unwrap();
        let old_run_file = old_run.join("OLD_RUN.log");
        std::fs::write(&old_run_file, "expired run log").unwrap();
        super::set_path_mtime(&old_run_file, day(20)).unwrap();
        super::set_path_mtime(&old_run, day(4)).unwrap();

        let old_combined = old_month.join("combined");
        std::fs::create_dir_all(&old_combined).unwrap();
        let old_req_json = old_combined.join("req-old.json");
        let old_req_pub = old_combined.join("req-old.published.json");
        std::fs::write(&old_req_json, r#"{"request":"req-old"}"#).unwrap();
        std::fs::write(&old_req_pub, r#"{"landed_head":"abc"}"#).unwrap();
        super::set_path_mtime(&old_req_json, day(4)).unwrap();
        super::set_path_mtime(&old_req_pub, day(4)).unwrap();

        let mixed_month = archive_root.join("2026-02");
        let fresh_run = mixed_month.join("FRESH_RUN");
        std::fs::create_dir_all(&fresh_run).unwrap();
        let fresh_run_file = fresh_run.join("FRESH_RUN.log");
        std::fs::write(&fresh_run_file, "fresh run log").unwrap();
        super::set_path_mtime(&fresh_run_file, day(20)).unwrap();
        super::set_path_mtime(&fresh_run, day(1)).unwrap();

        let expired_run2 = mixed_month.join("EXPIRED_RUN2");
        std::fs::create_dir_all(&expired_run2).unwrap();
        let expired_run2_file = expired_run2.join("EXPIRED_RUN2.log");
        std::fs::write(&expired_run2_file, "expired run 2 log").unwrap();
        super::set_path_mtime(&expired_run2, day(3)).unwrap();

        let mixed_combined = mixed_month.join("combined");
        std::fs::create_dir_all(&mixed_combined).unwrap();
        let mixed_exp = mixed_combined.join("req-exp.json");
        let mixed_fresh = mixed_combined.join("req-fresh.json");
        std::fs::write(&mixed_exp, r#"{"request":"req-exp"}"#).unwrap();
        std::fs::write(&mixed_fresh, r#"{"request":"req-fresh"}"#).unwrap();
        super::set_path_mtime(&mixed_exp, day(3)).unwrap();
        super::set_path_mtime(&mixed_fresh, day(1)).unwrap();

        let old_reuse = archive_root.join("REUSED-1700000000");
        std::fs::create_dir_all(&old_reuse).unwrap();
        std::fs::write(old_reuse.join("REUSED.log"), "old reuse payload").unwrap();
        super::set_path_mtime(&old_reuse, day(4)).unwrap();

        let fresh_reuse = archive_root.join("REUSED-1700000001");
        std::fs::create_dir_all(&fresh_reuse).unwrap();
        std::fs::write(fresh_reuse.join("REUSED.log"), "fresh reuse payload").unwrap();
        super::set_path_mtime(&fresh_reuse, day(1)).unwrap();

        let expected_freed = super::dir_size(&old_run)
            + std::fs::metadata(&old_req_json).unwrap().len()
            + std::fs::metadata(&old_req_pub).unwrap().len()
            + super::dir_size(&expired_run2)
            + std::fs::metadata(&mixed_exp).unwrap().len()
            + super::dir_size(&old_reuse);

        let (dry_count, dry_freed, dry_err) =
            super::sweep_expired_archive_entries(root, now, true, true);
        assert!(!dry_err);
        assert_eq!(dry_count, 6);
        assert_eq!(dry_freed, expected_freed);
        assert!(old_run.exists());
        assert!(old_req_json.exists());
        assert!(old_reuse.exists());

        let (count, freed, err) = super::sweep_expired_archive_entries(root, now, false, true);
        assert!(!err);
        assert_eq!(count, 6);
        assert_eq!(freed, expected_freed);
        assert!(!old_month.exists());
        assert!(!expired_run2.exists());
        assert!(!mixed_exp.exists());
        assert!(!old_reuse.exists());
        assert!(fresh_run.is_dir());
        assert!(mixed_fresh.is_file());
        assert!(fresh_reuse.is_dir());

        let later = now + std::time::Duration::from_secs(3 * 86_400);
        let (count2, freed2, err2) = super::sweep_expired_archive_entries(root, later, false, true);
        assert!(!err2);
        assert_eq!(count2, 3);
        assert!(freed2 > 0);
        assert!(!archive_root.exists());
    }
}
