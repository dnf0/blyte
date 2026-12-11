//! Read-only workspace-wide status snapshot for `blyte status` when `<id>` is omitted.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::dashboard::repo_name;
use crate::direct_edit::EditRecord;
use crate::live_runs::{self, RunningRun};
use crate::queue_actions::Hold;
use crate::replay::Run;
use crate::requests::RequestStatus;

/// Default lookback window in days for finished runs when neither `--days` nor `--all` is given.
pub const DEFAULT_STATUS_DAYS: u64 = 7;

/// Maximum finished runs returned by default so busy repositories stay compact in model context.
pub const DEFAULT_MAX_RUNS: usize = 50;

/// Compact workspace-wide snapshot emitted by `blyte status --json`.
#[derive(Debug, Clone, Serialize)]
pub struct WorkspaceStatus {
    pub repo: String,
    pub in_git_repo: bool,
    pub running: Vec<CompactRunningRun>,
    pub open_edits: Vec<OpenEdit>,
    pub requests: Vec<CompactRequestStatus>,
    pub runs: Vec<CompactFinishedRun>,
}

/// Compact summary of a currently running dispatch.
#[derive(Debug, Clone, Serialize)]
pub struct CompactRunningRun {
    pub id: String,
    pub request: Option<String>,
    pub research: bool,
    pub started_at: Option<u64>,
    pub elapsed_s: Option<u64>,
    pub turns: u64,
    pub model: Option<String>,
    pub gate_attempts: Option<u32>,
    pub gate_running: bool,
    pub last_tool: Option<String>,
    pub activity: String,
}

/// Open direct edit started with `blyte edit-start` and not yet finished.
#[derive(Debug, Clone, Serialize)]
pub struct OpenEdit {
    pub id: String,
    pub base: String,
    pub base_sha: String,
    pub started_at: u64,
    pub path: String,
}

/// Compact summary of a request's combine/publish state.
#[derive(Debug, Clone, Serialize)]
pub struct CompactRequestStatus {
    pub request: String,
    pub state: String,
    pub runs: Vec<String>,
    pub left_out: Vec<String>,
    pub waiting_reasons: Vec<String>,
    pub branch: Option<String>,
    pub commit_count: usize,
    pub conflicting_run: Option<String>,
    pub conflicting_files: Vec<String>,
    pub failing_step: Option<String>,
    pub error: Option<String>,
    pub pushed: bool,
    pub landed: bool,
    pub pull_request_url: Option<String>,
    pub archived_at: Option<u64>,
}

/// Compact summary of a recent finished run.
#[derive(Debug, Clone, Serialize)]
pub struct CompactFinishedRun {
    pub id: String,
    pub request: Option<String>,
    pub research: bool,
    pub outcome: String,
    pub verdict: Option<String>,
    pub flags: Vec<String>,
    pub hold: Option<Hold>,
    pub commit_count: usize,
    pub changed_files_count: usize,
    pub turns: u64,
    pub cost_usd: Option<f64>,
    pub started_at: u64,
    pub finished_at: u64,
}

/// CLI entrypoint for `blyte status` when `<id>` is omitted.
pub fn run_workspace_status(json: bool, all: bool, days: Option<u64>) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    match collect_workspace_status(&cwd, now, all, days) {
        Ok(status) => {
            if json {
                match serde_json::to_string_pretty(&status) {
                    Ok(serialized) => println!("{serialized}"),
                    Err(e) => {
                        eprintln!("error: failed to serialize workspace status: {e}");
                        return 2;
                    }
                }
            } else {
                print!("{}", format_workspace_status(&status));
            }
            0
        }
        Err(e) => {
            eprintln!("error: {e}");
            2
        }
    }
}

/// Collects a read-only workspace snapshot for `cwd` without mutating state or triggering combines.
pub fn collect_workspace_status(
    cwd: &Path,
    now: u64,
    all: bool,
    days: Option<u64>,
) -> Result<WorkspaceStatus, String> {
    let (root, in_git_repo) = resolve_workspace_root(cwd)?;
    let effective_days = match (days, all) {
        (Some(0), _) | (None, true) => u64::MAX,
        (Some(d), _) => d,
        (None, false) => DEFAULT_STATUS_DAYS,
    };

    if in_git_repo {
        let live = live_runs::collect(&root, now, effective_days)?;
        let running = live
            .running
            .into_iter()
            .map(|r| compact_running_run(r, now))
            .collect();
        let open_edits = collect_open_edits(&root);
        let raw_requests = crate::requests::list_workspace_requests(&root)?;
        let requests = raw_requests
            .into_iter()
            .filter(|req| all || !is_archived_or_landed(req))
            .map(compact_request_status)
            .collect();

        let run_limit = if all { usize::MAX } else { DEFAULT_MAX_RUNS };
        let runs = live
            .runs
            .into_iter()
            .take(run_limit)
            .map(|run| {
                let hold = crate::queue_actions::read_hold(&root, &run.id)
                    .ok()
                    .flatten();
                compact_finished_run(run, hold)
            })
            .collect();

        Ok(WorkspaceStatus {
            repo: live.repo,
            in_git_repo: true,
            running,
            open_edits,
            requests,
            runs,
        })
    } else {
        let state_dir = crate::surface_registry::state_dir()?;
        let existing_store = crate::surface_dir::existing_folder_store(&state_dir, &root)?;
        let (repo, running, runs) = match existing_store {
            Some(store_dir) => {
                let records_dir = store_dir.join("runs");
                let live = live_runs::collect_in_place(&root, &records_dir, now, effective_days)?;
                let running = live
                    .running
                    .into_iter()
                    .map(|r| compact_running_run(r, now))
                    .collect();
                let run_limit = if all { usize::MAX } else { DEFAULT_MAX_RUNS };
                let runs = live
                    .runs
                    .into_iter()
                    .take(run_limit)
                    .map(|run| {
                        let hold = crate::queue_actions::read_hold_in(&records_dir, &run.id)
                            .ok()
                            .flatten();
                        compact_finished_run(run, hold)
                    })
                    .collect();
                (live.repo, running, runs)
            }
            None => (repo_name(&root), Vec::new(), Vec::new()),
        };

        Ok(WorkspaceStatus {
            repo,
            in_git_repo: false,
            running,
            open_edits: Vec::new(),
            requests: Vec::new(),
            runs,
        })
    }
}

fn resolve_workspace_root(cwd: &Path) -> Result<(PathBuf, bool), String> {
    let canonical = cwd
        .canonicalize()
        .map_err(|e| format!("cannot resolve {}: {e}", cwd.display()))?;
    let out = match Command::new("git")
        .current_dir(&canonical)
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .output()
    {
        Ok(o) => o,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((canonical, false)),
        Err(e) => return Err(format!("failed to run git: {e}")),
    };
    if !out.status.success() {
        return Ok((canonical, false));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let Some(toplevel) = lines.next().map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok((canonical, false));
    };
    let root = PathBuf::from(toplevel);
    let git_dir = lines.next().map(|s| PathBuf::from(s.trim()));
    let common_dir = lines.next().map(|s| PathBuf::from(s.trim()));
    let main_root = match (git_dir, common_dir) {
        (Some(g), Some(c)) if g != c => {
            let main = (|| {
                if c.file_name().and_then(|n| n.to_str()) != Some(".git") {
                    return None;
                }
                let parent = c.parent()?;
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
            })?
        }
        _ => root,
    };
    Ok((main_root, true))
}

fn collect_open_edits(root: &Path) -> Vec<OpenEdit> {
    let wt_dir = root.join(".wt");
    let Ok(entries) = std::fs::read_dir(&wt_dir) else {
        return Vec::new();
    };
    let mut edits = Vec::new();
    for entry in entries.flatten() {
        let fname = entry.file_name().to_string_lossy().to_string();
        let Some(file_id) = fname.strip_suffix(".edit.json") else {
            continue;
        };
        if file_id.is_empty() {
            continue;
        }
        if wt_dir.join(format!("{file_id}.json")).exists() {
            continue;
        }
        let Ok(raw) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let Ok(rec) = serde_json::from_str::<EditRecord>(&raw) else {
            continue;
        };
        if wt_dir.join(format!("{}.json", rec.id)).exists() {
            continue;
        }
        let worktree_dir = wt_dir.join(&rec.id);
        let resolved_path = std::fs::canonicalize(&worktree_dir).unwrap_or(worktree_dir);
        edits.push(OpenEdit {
            id: rec.id,
            base: rec.base,
            base_sha: rec.base_sha,
            started_at: rec.started_at,
            path: resolved_path.display().to_string(),
        });
    }
    edits.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    edits
}

fn is_archived_or_landed(req: &RequestStatus) -> bool {
    req.archived_at.is_some() || req.landed || matches!(req.state.as_str(), "archived" | "landed")
}

fn compact_running_run(run: RunningRun, now: u64) -> CompactRunningRun {
    let elapsed_s = run.started_at.map(|s| now.saturating_sub(s));
    CompactRunningRun {
        id: run.id,
        request: run.request,
        research: run.research,
        started_at: run.started_at,
        elapsed_s,
        turns: run.turns,
        model: run.model,
        gate_attempts: run.gate_attempts,
        gate_running: run.gate_running,
        last_tool: run.last_tool,
        activity: run.activity,
    }
}

fn compact_request_status(req: RequestStatus) -> CompactRequestStatus {
    CompactRequestStatus {
        request: req.request,
        state: req.state,
        runs: req.runs,
        left_out: req.left_out,
        waiting_reasons: req.waiting_reasons,
        branch: req.branch,
        commit_count: req.commits.len(),
        conflicting_run: req.conflicting_run,
        conflicting_files: req.conflicting_files,
        failing_step: req.failing_step,
        error: req.error,
        pushed: req.pushed,
        landed: req.landed,
        pull_request_url: req.pull_request_url,
        archived_at: req.archived_at,
    }
}

fn compact_finished_run(run: Run, hold: Option<Hold>) -> CompactFinishedRun {
    CompactFinishedRun {
        id: run.id,
        request: run.request,
        research: run.research,
        outcome: run.outcome,
        verdict: run.verdict,
        flags: run.flags,
        hold,
        commit_count: run.commits.len(),
        changed_files_count: run.changed_files.len(),
        turns: run.turns,
        cost_usd: run.cost_usd,
        started_at: run.started_at,
        finished_at: run.finished_at,
    }
}

/// Formats a workspace snapshot into concise, scannable plain text.
pub fn format_workspace_status(status: &WorkspaceStatus) -> String {
    if status.running.is_empty()
        && status.open_edits.is_empty()
        && status.requests.is_empty()
        && status.runs.is_empty()
    {
        return "no active runs, edits, or requests\n".to_string();
    }

    let mut sections: Vec<String> = Vec::new();

    if !status.running.is_empty() {
        let mut s = format!("Running ({}):\n", status.running.len());
        for run in &status.running {
            let mut parts = vec![run.id.clone()];
            if run.research {
                parts.push("[research]".to_string());
            }
            if let Some(ref req) = run.request {
                parts.push(format!("[req={req}]"));
            }
            if let Some(elapsed) = run.elapsed_s {
                parts.push(format!("{elapsed}s"));
            }
            parts.push(format!("turn {}", run.turns));
            if run.gate_running {
                parts.push("gate:running".to_string());
            } else if let Some(attempts) = run.gate_attempts {
                if attempts > 0 {
                    parts.push(format!("gates:{attempts}"));
                }
            }
            if !run.activity.is_empty() {
                let act: String = run.activity.chars().take(120).collect();
                parts.push(format!("-- {act}"));
            }
            let _ = writeln!(s, "  {}", parts.join(" "));
        }
        sections.push(s);
    }

    if !status.open_edits.is_empty() {
        let mut s = format!("Open edits ({}):\n", status.open_edits.len());
        for edit in &status.open_edits {
            let short_sha: String = edit.base_sha.chars().take(8).collect();
            let _ = writeln!(
                s,
                "  {} base={} ({short_sha}) {}",
                edit.id, edit.base, edit.path
            );
        }
        sections.push(s);
    }

    if !status.requests.is_empty() {
        let mut s = format!("Requests ({}):\n", status.requests.len());
        for req in &status.requests {
            let mut parts = vec![format!("{} [{}]", req.request, req.state)];
            if let Some(ref branch) = req.branch {
                parts.push(format!("branch={branch}"));
            }
            if req.commit_count > 0 {
                parts.push(format!("commits={}", req.commit_count));
            }
            if !req.runs.is_empty() {
                parts.push(format!("runs={}", req.runs.join(",")));
            }
            if !req.left_out.is_empty() {
                parts.push(format!("left_out={}", req.left_out.join(",")));
            }
            if req.pushed {
                parts.push("pushed".to_string());
            }
            if req.landed {
                parts.push("landed".to_string());
            }
            if let Some(ref url) = req.pull_request_url {
                parts.push(format!("pr={url}"));
            }
            if let Some(ref cr) = req.conflicting_run {
                if req.conflicting_files.is_empty() {
                    parts.push(format!("conflict={cr}"));
                } else {
                    parts.push(format!(
                        "conflict={cr} ({})",
                        req.conflicting_files.join(", ")
                    ));
                }
            }
            if let Some(ref step) = req.failing_step {
                parts.push(format!("failed_step={step}"));
            }
            if let Some(ref err) = req.error {
                let first: String = err.lines().next().unwrap_or("").chars().take(120).collect();
                parts.push(format!("error={first}"));
            }
            if !req.waiting_reasons.is_empty() {
                parts.push(format!("waiting={}", req.waiting_reasons.join("; ")));
            }
            let _ = writeln!(s, "  {}", parts.join(" "));
        }
        sections.push(s);
    }

    if !status.runs.is_empty() {
        let mut s = format!("Recent runs ({}):\n", status.runs.len());
        for run in &status.runs {
            let mut parts = vec![run.id.clone()];
            if run.research {
                parts.push("[research]".to_string());
            }
            if let Some(ref req) = run.request {
                parts.push(format!("[req={req}]"));
            }
            parts.push(run.outcome.clone());
            if let Some(ref v) = run.verdict {
                parts.push(format!("verdict={v}"));
            }
            if !run.flags.is_empty() {
                parts.push(format!("flags={}", run.flags.len()));
            }
            if let Some(ref hold) = run.hold {
                let note: String = hold.note.chars().take(60).collect();
                parts.push(format!("hold={note:?}"));
            }
            if run.commit_count > 0 {
                parts.push(format!("commits={}", run.commit_count));
            }
            if run.changed_files_count > 0 {
                parts.push(format!("files={}", run.changed_files_count));
            }
            parts.push(format!("turns={}", run.turns));
            if let Some(cost) = run.cost_usd {
                parts.push(format!("${cost:.2}"));
            }
            let _ = writeln!(s, "  {}", parts.join(" "));
        }
        sections.push(s);
    }

    sections.join("\n")
}
