use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use crate::dashboard::{collect_jobs, repo_name, resolve_run_title, strip_ansi, Sources};
use crate::replay::{classify_jobs, group_of, Run, Skipped};

const LOG_WINDOW_PAD_BYTES: usize = 4096;

#[derive(Clone, Debug, serde::Serialize)]
pub struct LiveRuns {
    pub generated_at: u64,
    pub repo: String,
    pub running: Vec<RunningRun>,
    pub runs: Vec<Run>,
    pub skipped: Vec<Skipped>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RunningRun {
    pub key: String,
    pub id: String,
    pub research: bool,
    pub title: String,
    pub task: String,
    pub plan_file: Option<String>,
    pub plan_task: Option<String>,
    pub request: Option<String>,
    pub started_at: Option<u64>,
    pub turns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_attempts: Option<u32>,
    pub gate_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    pub activity: String,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct RunLogSnapshot {
    pub running: bool,
    pub started_at: Option<u64>,
    pub elapsed_secs: Option<u64>,
    pub turns: u64,
    pub gate_running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_tool: Option<String>,
    pub activity: String,
    pub log_bytes: u64,
    pub truncated: bool,
    pub tail: String,
}

pub fn collect(root: &Path, now: u64, days: u64) -> Result<LiveRuns, String> {
    if !root.is_dir() {
        return Err(format!("not a directory: {}", root.display()));
    }

    let repo = repo_name(root);
    let wt_dir = root.join(".wt");
    if !wt_dir.is_dir() {
        return Ok(LiveRuns {
            generated_at: now,
            repo,
            running: Vec::new(),
            runs: Vec::new(),
            skipped: Vec::new(),
        });
    }

    let expected_root = wt_dir.parent();
    let src = Sources {
        roots: vec![root.to_path_buf()],
        runs_dirs: Vec::new(),
        hours: days.saturating_mul(24),
    };
    let jobs = collect_jobs(&src, now)
        .into_iter()
        .filter(|job| job.root.as_deref() == expected_root)
        .collect();

    let (running_jobs, mut runs, mut skipped) = classify_jobs(jobs, now, days);

    let mut running: Vec<RunningRun> = running_jobs
        .into_iter()
        .map(|job| RunningRun {
            key: job.key,
            id: job.id,
            research: job.research,
            title: job.title,
            task: job.task,
            plan_file: job.plan_file,
            plan_task: job.plan_task,
            request: job.request,
            started_at: job.started_at,
            turns: job.turns,
            model: job.model,
            gate_attempts: (job.gate_attempts > 0)
                .then(|| u32::try_from(job.gate_attempts).ok())
                .flatten(),
            gate_running: job.gate_running,
            last_tool: job.last_tool,
            activity: job.now,
        })
        .collect();

    running.sort_by(|a, b| {
        a.started_at
            .unwrap_or(u64::MAX)
            .cmp(&b.started_at.unwrap_or(u64::MAX))
            .then_with(|| a.key.cmp(&b.key))
    });
    runs.sort_by(|a, b| {
        b.finished_at
            .cmp(&a.finished_at)
            .then_with(|| a.key.cmp(&b.key))
    });
    skipped.sort_by(|a, b| a.key.cmp(&b.key));

    Ok(LiveRuns {
        generated_at: now,
        repo,
        running,
        runs,
        skipped,
    })
}

fn file_mtime(path: &Path) -> Option<u64> {
    std::fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

fn non_empty_str(val: Option<&serde_json::Value>) -> Option<String> {
    val.and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
}

fn in_place_title(
    id: &str,
    research: bool,
    report_md: Option<&str>,
    plan_task: Option<&str>,
    task: &str,
) -> String {
    let resolved = resolve_run_title(id, research, &[], report_md, plan_task, task);
    if resolved.is_empty() {
        id.to_string()
    } else {
        resolved
    }
}

struct LogProgress {
    turns: u64,
    gate_running: bool,
    last_tool: Option<String>,
    activity: String,
}

fn parse_log_progress(stripped: &str) -> LogProgress {
    let mut max_turn: u64 = 0;
    let mut legacy_turns: u64 = 0;
    let mut last_tool: Option<String> = None;
    let mut last_event_line: Option<String> = None;
    let mut legacy_gate: Option<bool> = None;
    let mut last_non_empty = String::new();

    for line in stripped.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        last_non_empty = trimmed.chars().take(120).collect();

        if let Some(pos) = trimmed.find("[Turn ") {
            let rest = &trimmed[pos + "[Turn ".len()..];
            if let Some(end) = rest.find(']') {
                if let Ok(n) = rest[..end].trim().parse::<u64>() {
                    if n > max_turn {
                        max_turn = n;
                    }
                }
            }
        } else if trimmed.starts_with("== turn ") || trimmed.starts_with("turn ") {
            legacy_turns = legacy_turns.saturating_add(1);
        }

        if let Some(pos) = trimmed.find("● ") {
            let tool = trimmed[pos + "● ".len()..].trim();
            if !tool.is_empty() {
                last_tool = Some(tool.chars().take(200).collect());
            }
        }

        if trimmed.contains("[Turn ")
            || trimmed.contains("● ")
            || trimmed.starts_with("⏳ Gate running")
            || trimmed.starts_with("✓ Gate passed")
            || trimmed.starts_with("✗ Gate failed")
        {
            last_event_line = Some(trimmed.to_string());
            legacy_gate = None;
        } else if trimmed.starts_with("== gate") {
            legacy_gate = Some(true);
        } else if trimmed.starts_with("== ") {
            legacy_gate = Some(false);
        }
    }

    let turns = if max_turn > 0 { max_turn } else { legacy_turns };
    let gate_running = match legacy_gate {
        Some(v) => v,
        None => last_event_line
            .as_deref()
            .map(|l| l.starts_with("⏳ Gate running"))
            .unwrap_or(false),
    };
    let activity = if gate_running {
        last_event_line
            .filter(|l| l.starts_with("⏳ Gate running"))
            .unwrap_or_else(|| "Gate running".to_string())
    } else if let Some(ref tool) = last_tool {
        tool.clone()
    } else {
        last_non_empty
    };

    LogProgress {
        turns,
        gate_running,
        last_tool,
        activity,
    }
}

fn slice_tail_lines(text: &str, max_lines: usize) -> (&str, bool) {
    if max_lines == 0 {
        return ("", !text.is_empty());
    }
    let trimmed_end = text.strip_suffix('\n').unwrap_or(text);
    let mut seen = 0usize;
    for (idx, b) in trimmed_end.bytes().enumerate().rev() {
        if b == b'\n' {
            seen += 1;
            if seen == max_lines {
                return (&text[idx + 1..], true);
            }
        }
    }
    (text, false)
}

fn slice_tail_bytes(text: &str, max_bytes: usize) -> (&str, bool) {
    if text.len() <= max_bytes {
        return (text, false);
    }
    let mut start = text.len() - max_bytes;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    if let Some(rel_nl) = text[start..].find('\n') {
        if start + rel_nl + 1 < text.len() {
            start = start + rel_nl + 1;
        }
    }
    (&text[start..], true)
}

fn read_log_tail_window(
    path: &Path,
    tail_bytes: usize,
) -> Result<Option<(u64, bool, String)>, String> {
    let mut file = match std::fs::File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("log unreadable ({}): {e}", path.display())),
    };
    let log_bytes = file
        .metadata()
        .map_err(|e| format!("log metadata unreadable ({}): {e}", path.display()))?
        .len();
    let window = tail_bytes.saturating_add(LOG_WINDOW_PAD_BYTES) as u64;
    let seek_pos = log_bytes.saturating_sub(window);
    let truncated_by_seek = seek_pos > 0;
    if seek_pos > 0 {
        file.seek(SeekFrom::Start(seek_pos))
            .map_err(|e| format!("log seek failed ({}): {e}", path.display()))?;
    }
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)
        .map_err(|e| format!("log unreadable ({}): {e}", path.display()))?;

    let slice = if seek_pos > 0 {
        if let Some(nl) = buf.iter().position(|&b| b == b'\n') {
            &buf[nl + 1..]
        } else {
            let mut idx = 0;
            while idx < buf.len() && (buf[idx] & 0xC0) == 0x80 {
                idx += 1;
            }
            &buf[idx..]
        }
    } else {
        &buf[..]
    };

    let decoded = String::from_utf8_lossy(slice).into_owned();
    Ok(Some((log_bytes, truncated_by_seek, decoded)))
}

pub fn read_run_log_snapshot(
    log_path: &Path,
    start_path: &Path,
    summary_path: &Path,
    now: u64,
    tail_bytes: usize,
    tail_lines: usize,
) -> Result<Option<RunLogSnapshot>, String> {
    read_run_log_snapshot_with_redactor(
        log_path,
        start_path,
        summary_path,
        now,
        tail_bytes,
        tail_lines,
        |s| s.to_string(),
    )
}

pub fn read_run_log_snapshot_with_redactor(
    log_path: &Path,
    start_path: &Path,
    summary_path: &Path,
    now: u64,
    tail_bytes: usize,
    tail_lines: usize,
    redact: impl Fn(&str) -> String,
) -> Result<Option<RunLogSnapshot>, String> {
    let has_start = start_path.exists();
    let has_summary = summary_path.exists();
    let has_log = log_path.exists();
    if !has_start && !has_summary && !has_log {
        return Ok(None);
    }

    let start_res = if has_start {
        Some(
            std::fs::read_to_string(start_path)
                .map_err(|e| format!("start file unreadable ({}): {e}", start_path.display()))
                .and_then(|raw| {
                    serde_json::from_str::<serde_json::Value>(&raw).map_err(|e| {
                        format!("start file unreadable ({}): {e}", start_path.display())
                    })
                }),
        )
    } else {
        None
    };
    let start_val = start_res.as_ref().and_then(|r| r.as_ref().ok());
    let summary_val = if has_summary {
        std::fs::read_to_string(summary_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<serde_json::Value>(&raw).ok())
    } else {
        None
    };

    let started_at = start_val
        .and_then(|v| {
            v.get("started_at")
                .or_else(|| v.get("ts"))
                .and_then(|t| t.as_u64())
        })
        .or_else(|| has_start.then(|| file_mtime(start_path)).flatten())
        .or_else(|| has_log.then(|| file_mtime(log_path)).flatten());

    let running = if has_summary {
        false
    } else {
        match start_res {
            Some(Ok(ref sv)) => crate::clean::run_process_alive(sv)
                .map_err(|e| format!("start file unreadable ({}): {e}", start_path.display()))?,
            Some(Err(ref e)) => return Err(e.clone()),
            None => false,
        }
    };

    let elapsed_secs = if let Some(ref sv) = summary_val {
        parse_summary_seconds(sv)
            .ok()
            .or_else(|| started_at.map(|s| now.saturating_sub(s)))
    } else {
        started_at.map(|s| now.saturating_sub(s))
    };

    let Some((log_bytes, truncated_by_seek, raw_window)) =
        read_log_tail_window(log_path, tail_bytes)?
    else {
        let turns = summary_val
            .as_ref()
            .and_then(|v| v.get("turns").and_then(|t| t.as_u64()))
            .unwrap_or(0);
        return Ok(Some(RunLogSnapshot {
            running,
            started_at,
            elapsed_secs,
            turns,
            gate_running: false,
            last_tool: None,
            activity: String::new(),
            log_bytes: 0,
            truncated: false,
            tail: String::new(),
        }));
    };

    let stripped = strip_ansi(&raw_window);
    let redacted = redact(stripped.as_ref());
    let progress = parse_log_progress(&redacted);
    let (line_sliced, cut_lines) = slice_tail_lines(&redacted, tail_lines);
    let (byte_sliced, cut_bytes) = slice_tail_bytes(line_sliced, tail_bytes);
    let turns = if progress.turns > 0 {
        progress.turns
    } else {
        summary_val
            .as_ref()
            .and_then(|v| v.get("turns").and_then(|t| t.as_u64()))
            .unwrap_or(0)
    };

    Ok(Some(RunLogSnapshot {
        running,
        started_at,
        elapsed_secs,
        turns,
        gate_running: running && progress.gate_running,
        last_tool: progress.last_tool,
        activity: progress.activity,
        log_bytes,
        truncated: truncated_by_seek || cut_lines || cut_bytes,
        tail: byte_sliced.to_string(),
    }))
}

fn parse_running_log(path: &Path) -> Result<LogProgress, String> {
    let raw = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Ok(LogProgress {
                turns: 0,
                gate_running: false,
                last_tool: None,
                activity: String::new(),
            });
        }
        Err(e) => return Err(format!("log unreadable ({}): {e}", path.display())),
    };
    let stripped = strip_ansi(&raw);
    Ok(parse_log_progress(stripped.as_ref()))
}

fn parse_summary_seconds(val: &serde_json::Value) -> Result<u64, String> {
    let Some(sec_val) = val.get("seconds") else {
        return Err("missing seconds".to_string());
    };
    if let Some(n) = sec_val.as_u64() {
        return Ok(n);
    }
    if let Some(f) = sec_val.as_f64() {
        if f.is_finite() && f >= 0.0 && f < (u64::MAX as f64) {
            return Ok(f.floor() as u64);
        }
        return Err("seconds must be a non-negative finite number".to_string());
    }
    Err("seconds is not a number".to_string())
}

pub fn collect_in_place(
    root: &Path,
    records_dir: &Path,
    now: u64,
    days: u64,
) -> Result<LiveRuns, String> {
    if !root.is_dir() {
        return Err(format!("not a directory: {}", root.display()));
    }

    let repo = repo_name(root);
    if !records_dir.is_dir() {
        return Ok(LiveRuns {
            generated_at: now,
            repo,
            running: Vec::new(),
            runs: Vec::new(),
            skipped: Vec::new(),
        });
    }

    let cutoff = now.saturating_sub(days.saturating_mul(86_400));
    let mut start_entries: Vec<(String, std::path::PathBuf)> = Vec::new();
    let rd = std::fs::read_dir(records_dir)
        .map_err(|e| format!("cannot read {}: {e}", records_dir.display()))?;
    for entry in rd {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", records_dir.display()))?;
        let fname = entry.file_name().to_string_lossy().to_string();
        if let Some(id) = fname.strip_suffix(".start.json") {
            if !id.is_empty() {
                start_entries.push((id.to_string(), entry.path()));
            }
        }
    }
    start_entries.sort_by(|a, b| a.0.cmp(&b.0));

    let mut running = Vec::new();
    let mut runs = Vec::new();
    let mut skipped = Vec::new();

    for (id, start_path) in start_entries {
        let key = format!("{repo}/{id}");
        let start_raw = match std::fs::read_to_string(&start_path) {
            Ok(s) => s,
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("start file unreadable: {e}"),
                });
                continue;
            }
        };
        let start_val: serde_json::Value = match serde_json::from_str(&start_raw) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("start file unreadable: {e}"),
                });
                continue;
            }
        };

        let started_at = start_val
            .get("started_at")
            .and_then(|v| v.as_u64())
            .or_else(|| file_mtime(&start_path));
        if started_at.is_some_and(|s| s < cutoff) {
            continue;
        }

        let research = match crate::in_place_review::parse_research_flag(&start_val, &start_path) {
            Ok(b) => b,
            Err(err) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("start file unreadable: {err}"),
                });
                continue;
            }
        };
        let plan_file = non_empty_str(start_val.get("plan"));
        let plan_task = non_empty_str(start_val.get("plan_task"));
        let request = non_empty_str(start_val.get("request"));

        let task_path = match start_val.get("task_file") {
            None | Some(serde_json::Value::Null) => records_dir.join(format!("{id}.task.md")),
            Some(serde_json::Value::String(s)) if s.is_empty() => {
                records_dir.join(format!("{id}.task.md"))
            }
            Some(serde_json::Value::String(s)) => std::path::PathBuf::from(s),
            Some(_) => {
                skipped.push(Skipped {
                    key,
                    reason: "start file unreadable: task_file is not a string".to_string(),
                });
                continue;
            }
        };
        let task = match std::fs::read_to_string(&task_path) {
            Ok(t) => t,
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("task file unreadable ({}): {e}", task_path.display()),
                });
                continue;
            }
        };
        let summary_path = records_dir.join(format!("{id}.json"));
        if !summary_path.exists() {
            let title = in_place_title(&id, research, None, plan_task.as_deref(), &task);
            let is_alive = match crate::clean::run_process_alive(&start_val) {
                Ok(alive) => alive,
                Err(err) => {
                    skipped.push(Skipped {
                        key,
                        reason: format!("start file unreadable: {err}"),
                    });
                    continue;
                }
            };
            if is_alive {
                let progress = match parse_running_log(&records_dir.join(format!("{id}.log"))) {
                    Ok(parsed) => parsed,
                    Err(reason) => {
                        skipped.push(Skipped { key, reason });
                        continue;
                    }
                };
                running.push(RunningRun {
                    key,
                    id,
                    research,
                    title,
                    task,
                    plan_file,
                    plan_task,
                    request,
                    started_at,
                    turns: progress.turns,
                    model: None,
                    gate_attempts: None,
                    gate_running: progress.gate_running,
                    last_tool: progress.last_tool,
                    activity: progress.activity,
                });
            } else {
                skipped.push(Skipped {
                    key,
                    reason: "no summary file".to_string(),
                });
            }
            continue;
        }

        let Some(started_at) = started_at else {
            skipped.push(Skipped {
                key,
                reason: "no start time".to_string(),
            });
            continue;
        };

        let summary_raw = match std::fs::read_to_string(&summary_path) {
            Ok(s) => s,
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("summary unreadable: {e}"),
                });
                continue;
            }
        };
        let summary_val: serde_json::Value = match serde_json::from_str(&summary_raw) {
            Ok(v) => v,
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("summary unreadable: {e}"),
                });
                continue;
            }
        };
        let outcome = match summary_val.get("outcome").and_then(|v| v.as_str()) {
            Some(s) if !s.is_empty() => s.to_string(),
            Some(_) => {
                skipped.push(Skipped {
                    key,
                    reason: "summary unreadable: empty outcome".to_string(),
                });
                continue;
            }
            None => {
                skipped.push(Skipped {
                    key,
                    reason: "summary unreadable: missing outcome".to_string(),
                });
                continue;
            }
        };
        let seconds = match parse_summary_seconds(&summary_val) {
            Ok(s) => s,
            Err(err) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("summary unreadable: {err}"),
                });
                continue;
            }
        };
        let Some(finished_at) = started_at.checked_add(seconds) else {
            skipped.push(Skipped {
                key,
                reason: "summary unreadable: finished_at overflow".to_string(),
            });
            continue;
        };
        let final_message = match summary_val.get("final_message") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(_) => {
                skipped.push(Skipped {
                    key,
                    reason: "summary unreadable: final_message is not a string".to_string(),
                });
                continue;
            }
        };
        let turns = match summary_val.get("turns") {
            Some(v) => match v.as_u64() {
                Some(n) => n,
                None => {
                    skipped.push(Skipped {
                        key,
                        reason: "summary unreadable: turns is not a non-negative integer"
                            .to_string(),
                    });
                    continue;
                }
            },
            None => {
                skipped.push(Skipped {
                    key,
                    reason: "summary unreadable: missing turns".to_string(),
                });
                continue;
            }
        };
        let cost_usd = summary_val.get("cost_usd").and_then(|v| v.as_f64());
        let model = summary_val
            .get("model")
            .or_else(|| summary_val.get("model_id"))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(String::from);
        let gate_attempts = summary_val
            .get("gate_attempts")
            .and_then(|v| v.as_u64())
            .and_then(|n| u32::try_from(n).ok());
        let insertions = summary_val.get("insertions").and_then(|v| v.as_u64());
        let deletions = summary_val.get("deletions").and_then(|v| v.as_u64());
        let mut changed_files = Vec::new();
        if let Some(arr) = summary_val.get("changed_files").and_then(|v| v.as_array()) {
            for item in arr {
                if let Some(s) = item.as_str() {
                    changed_files.push(s.to_string());
                }
            }
        }

        let (checks_recorded, flags) = match crate::in_place_review::checks_for_run(
            root,
            records_dir,
            &id,
            &summary_val,
            &summary_path,
        ) {
            Ok(c) => (true, c.flags),
            Err(err) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("checks unreadable: {err}"),
                });
                continue;
            }
        };

        let verdict_path = records_dir.join(format!("{id}.verdict.json"));
        let (verdict, verdict_notes, verdict_ts) = match std::fs::read_to_string(&verdict_path) {
            Ok(raw) => match serde_json::from_str::<serde_json::Value>(&raw) {
                Ok(val) => {
                    let v = match val.get("verdict").and_then(|x| x.as_str()) {
                        Some(s) if !s.is_empty() => Some(s.to_string()),
                        _ => {
                            skipped.push(Skipped {
                                key,
                                reason: format!(
                                    "verdict unreadable ({}): missing or invalid verdict",
                                    verdict_path.display()
                                ),
                            });
                            continue;
                        }
                    };
                    let notes = match val.get("notes") {
                        None | Some(serde_json::Value::Null) => None,
                        Some(serde_json::Value::String(s)) => Some(s.clone()),
                        Some(_) => {
                            skipped.push(Skipped {
                                key,
                                reason: format!(
                                    "verdict unreadable ({}): notes is not a string",
                                    verdict_path.display()
                                ),
                            });
                            continue;
                        }
                    };
                    let ts = match val.get("ts") {
                        Some(x) => match x.as_u64() {
                            Some(n) => Some(n),
                            None => {
                                skipped.push(Skipped {
                                    key,
                                    reason: format!(
                                        "verdict unreadable ({}): ts is not a non-negative integer",
                                        verdict_path.display()
                                    ),
                                });
                                continue;
                            }
                        },
                        None => {
                            skipped.push(Skipped {
                                key,
                                reason: format!(
                                    "verdict unreadable ({}): missing ts",
                                    verdict_path.display()
                                ),
                            });
                            continue;
                        }
                    };
                    (v, notes, ts)
                }
                Err(e) => {
                    skipped.push(Skipped {
                        key,
                        reason: format!("verdict unreadable ({}): {e}", verdict_path.display()),
                    });
                    continue;
                }
            },
            Err(e) if e.kind() == ErrorKind::NotFound => (None, None, None),
            Err(e) => {
                skipped.push(Skipped {
                    key,
                    reason: format!("verdict unreadable ({}): {e}", verdict_path.display()),
                });
                continue;
            }
        };

        let report = if research {
            let report_path = records_dir.join(format!("{id}.report.md"));
            match std::fs::read_to_string(&report_path) {
                Ok(content) => Some(content),
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => {
                    skipped.push(Skipped {
                        key,
                        reason: format!("report unreadable: {e}"),
                    });
                    continue;
                }
            }
        } else {
            None
        };

        let title = in_place_title(
            &id,
            research,
            report.as_deref(),
            plan_task.as_deref(),
            &task,
        );
        let group = group_of(&changed_files);
        let card = if research {
            "research".to_string()
        } else if matches!(outcome.as_str(), "verified" | "finished")
            && checks_recorded
            && flags.is_empty()
        {
            "clean".to_string()
        } else {
            "exception".to_string()
        };

        runs.push(Run {
            key,
            id,
            repo: repo.clone(),
            research,
            title,
            task,
            plan_file,
            plan_task,
            request,
            started_at,
            finished_at,
            outcome,
            final_message,
            turns,
            model,
            gate_attempts,
            cost_usd,
            commits: Vec::new(),
            changed_files,
            insertions,
            deletions,
            group,
            checks_recorded,
            flags,
            card,
            verdict,
            verdict_notes,
            verdict_ts,
            report,
        });
    }

    running.sort_by(|a, b| {
        a.started_at
            .unwrap_or(u64::MAX)
            .cmp(&b.started_at.unwrap_or(u64::MAX))
            .then_with(|| a.key.cmp(&b.key))
    });
    runs.sort_by(|a, b| {
        b.finished_at
            .cmp(&a.finished_at)
            .then_with(|| a.key.cmp(&b.key))
    });
    skipped.sort_by(|a, b| a.key.cmp(&b.key));

    Ok(LiveRuns {
        generated_at: now,
        repo,
        running,
        runs,
        skipped,
    })
}
