//! Read-only, stateless context assembly and completion execution for `POST /api/runs/<id>/ask`.

use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::Path;
use std::time::Duration;

use crate::session::{Entry, EntryBody, MessageSource, Session, SessionInfo, SurfaceSummary};

/// Maximum byte budget for the run diff included in the prompt (~56 KB).
pub const MAX_DIFF_BYTES: usize = 56 * 1024;
/// Maximum byte budget for the run task specification included in the prompt.
pub const MAX_TASK_BYTES: usize = 16 * 1024;
/// Maximum byte budget for the run's final message included in the prompt.
pub const MAX_FINAL_MESSAGE_BYTES: usize = 6 * 1024;
/// Maximum byte budget for a research run's markdown report included in the prompt.
pub const MAX_REPORT_MD_BYTES: usize = 12 * 1024;
/// Maximum number of recent main-surface conversation turns included as background context.
pub const MAX_SURFACE_TURNS: usize = 6;
/// Maximum byte budget per recent main-surface conversation turn.
pub const MAX_SURFACE_TURN_BYTES: usize = 1_500;
/// Number of trailing session entries scanned when extracting recent main-surface turns.
pub const SURFACE_ENTRIES_SCAN_LIMIT: usize = 200;
/// Maximum number of prior Q&A history turns retained from a request.
pub const MAX_HISTORY_TURNS: usize = 20;
/// Maximum byte budget per Q&A history turn.
pub const MAX_HISTORY_TURN_BYTES: usize = 4_000;
/// Maximum output tokens requested for a single Q&A answer.
pub const MAX_OUTPUT_TOKENS: u32 = 4_096;
/// Per-request timeout for stateless review Q&A completions.
pub const REQUEST_TIMEOUT_SECS: u64 = 90;

/// Base system instructions constraining review Q&A to concise, grounded, read-only answers.
pub const SYSTEM_PROMPT_INSTRUCTIONS: &str = "\
You are answering a reviewer's clarifying question about a completed blyte run.
Use only the read-only context provided below (the run's task, summary, commits, review checks, model-review findings, diff, and recent surface context).
Be concise, direct, and grounded in concrete files, symbols, commits, and checks.
You have no tools and cannot inspect files outside the provided context. If a detail is not shown in the diff or context (for example because a file was untouched or the diff was truncated), state that clearly instead of guessing.";

/// Role of a turn in conversation history.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryRole {
    User,
    Assistant,
}

impl HistoryRole {
    fn parse(raw: &str) -> Result<Self, String> {
        match raw {
            "user" => Ok(Self::User),
            "assistant" => Ok(Self::Assistant),
            other => Err(format!(
                "invalid history role {other:?}; must be \"user\" or \"assistant\""
            )),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::User => "User",
            Self::Assistant => "Assistant",
        }
    }
}

/// One validated prior turn from the inline Q&A history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HistoryTurn {
    pub role: HistoryRole,
    pub content: String,
}

/// Validated request payload for `POST /api/runs/<id>/ask`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AskRequest {
    pub question: String,
    pub history: Vec<HistoryTurn>,
}

/// JSON response payload for `POST /api/runs/<id>/ask`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct AskResponse {
    pub answer: String,
    pub model: String,
}

/// One recent human or assistant turn extracted from the surface's main chat.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceTurn {
    pub role: HistoryRole,
    pub text: String,
}

/// Bounded read-only surface context accompanying a review Q&A prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SurfaceContext {
    pub summary: Option<SurfaceSummary>,
    pub recent_turns: Vec<SurfaceTurn>,
}

/// Bounded read-only run context gathered for a review Q&A prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunContext {
    pub run_id: String,
    pub is_research: bool,
    pub wt_exists: bool,
    pub task_text: Option<String>,
    pub outcome: Option<String>,
    pub turns: Option<u64>,
    pub seconds: Option<u64>,
    pub error: Option<String>,
    pub final_message: Option<String>,
    pub gate_failures: Vec<String>,
    pub commits: String,
    pub files_stat: String,
    pub changed_files: Vec<String>,
    pub check_flags: Vec<String>,
    pub model_review_status: Option<String>,
    pub model_review_error: Option<String>,
    pub model_review_concerns: Vec<String>,
    pub confirmed_fallbacks: Vec<String>,
    pub fallback_candidates: Vec<String>,
    pub report_md: Option<String>,
    pub diff: String,
    pub diff_truncated: bool,
}

fn floor_utf8_boundary(s: &str, max_bytes: usize) -> usize {
    let mut idx = max_bytes.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

/// Truncates `text` to at most `max_bytes` on a UTF-8 boundary, appending a clear note if cut.
pub fn truncate_text(text: &str, max_bytes: usize, label: &str) -> (String, bool) {
    if text.len() <= max_bytes {
        return (text.to_string(), false);
    }
    let mut cut = floor_utf8_boundary(text, max_bytes);
    if let Some(nl_rel) = text[..cut].rfind('\n') {
        if nl_rel > 0 && cut.saturating_sub(nl_rel) <= 512 {
            cut = nl_rel;
        }
    }
    let mut out = text[..cut].to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(
        "[{label} truncated: showing {cut} of {} bytes]",
        text.len()
    ));
    (out, true)
}

/// Truncates a run diff to at most `max_bytes` on a UTF-8 boundary with a clear truncation note.
pub fn truncate_diff(diff: &str, max_bytes: usize) -> (String, bool) {
    if diff.len() <= max_bytes {
        return (diff.to_string(), false);
    }
    let mut cut = floor_utf8_boundary(diff, max_bytes);
    if let Some(nl_rel) = diff[..cut].rfind('\n') {
        if nl_rel > 0 && cut.saturating_sub(nl_rel) <= 512 {
            cut = nl_rel;
        }
    }
    let mut out = diff[..cut].to_string();
    if !out.is_empty() && !out.ends_with('\n') {
        out.push('\n');
    }
    out.push_str(&format!(
        "[diff truncated: showing {cut} of {} bytes; ask about specific files if needed]",
        diff.len()
    ));
    (out, true)
}

/// Parses and validates the JSON body for `POST /api/runs/<id>/ask`.
pub fn parse_ask_request(body: &[u8]) -> Result<AskRequest, String> {
    let val: serde_json::Value =
        serde_json::from_slice(body).map_err(|e| format!("invalid JSON body: {e}"))?;
    let obj = val
        .as_object()
        .ok_or_else(|| "request body must be a JSON object".to_string())?;

    let question = match obj.get("question") {
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return Err("field question must not be empty".to_string());
            }
            trimmed.to_string()
        }
        Some(_) => return Err("field question must be a string".to_string()),
        None => return Err("missing required field: question".to_string()),
    };

    let mut history = Vec::new();
    match obj.get("history") {
        None | Some(serde_json::Value::Null) => {}
        Some(serde_json::Value::Array(items)) => {
            for (idx, item) in items.iter().enumerate() {
                let item_obj = item
                    .as_object()
                    .ok_or_else(|| format!("history[{idx}] must be a JSON object"))?;
                let role_raw = match item_obj.get("role") {
                    Some(serde_json::Value::String(s)) => s.as_str(),
                    Some(_) => return Err(format!("history[{idx}].role must be a string")),
                    None => return Err(format!("history[{idx}] is missing required field: role")),
                };
                let role =
                    HistoryRole::parse(role_raw).map_err(|e| format!("history[{idx}]: {e}"))?;
                let content_raw = match item_obj.get("content") {
                    Some(serde_json::Value::String(s)) => s.as_str(),
                    Some(_) => return Err(format!("history[{idx}].content must be a string")),
                    None => {
                        return Err(format!("history[{idx}] is missing required field: content"))
                    }
                };
                let trimmed = content_raw.trim();
                if !trimmed.is_empty() {
                    let (bounded, _) =
                        truncate_text(trimmed, MAX_HISTORY_TURN_BYTES, "history turn");
                    history.push(HistoryTurn {
                        role,
                        content: bounded,
                    });
                }
            }
        }
        Some(_) => return Err("field history must be an array".to_string()),
    }

    if history.len() > MAX_HISTORY_TURNS {
        let keep_from = history.len() - MAX_HISTORY_TURNS;
        history.drain(..keep_from);
    }

    Ok(AskRequest { question, history })
}

/// Resolves the effective model spec (including effort suffix if supported) from session info.
pub fn effective_model_spec(info: &SessionInfo) -> Option<String> {
    let base = info.model.trim();
    if base.is_empty() {
        return None;
    }
    if info.effort_supported {
        if let Some(effort) = info
            .effort
            .as_deref()
            .map(str::trim)
            .filter(|e| !e.is_empty())
        {
            return Some(format!("{base}-{effort}"));
        }
    }
    Some(base.to_string())
}

/// Extracts up to `max_turns` recent human/assistant turns from active session entries.
pub fn extract_recent_surface_turns(entries: &[Entry], max_turns: usize) -> Vec<SurfaceTurn> {
    if max_turns == 0 {
        return Vec::new();
    }
    let active = crate::session::entries_after_last_context_reset(entries);
    let cancelled_seqs: HashSet<u64> = active
        .iter()
        .filter_map(|e| match e.body {
            EntryBody::QueuedCancelled { seq } => Some(seq),
            _ => None,
        })
        .collect();

    let mut turns: Vec<SurfaceTurn> = Vec::new();
    for entry in active {
        if cancelled_seqs.contains(&entry.seq) {
            continue;
        }
        let next_turn = match &entry.body {
            EntryBody::UserMessage { text, source, .. }
                if *source != Some(MessageSource::Harness) =>
            {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some((HistoryRole::User, trimmed.to_string()))
                }
            }
            EntryBody::Turn { text, .. } => {
                let trimmed = text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some((HistoryRole::Assistant, trimmed.to_string()))
                }
            }
            _ => None,
        };
        if let Some((role, text)) = next_turn {
            if let Some(last) = turns.last_mut() {
                if last.role == role && role == HistoryRole::Assistant {
                    last.text.push_str("\n\n");
                    last.text.push_str(&text);
                    continue;
                }
            }
            turns.push(SurfaceTurn { role, text });
        }
    }

    if turns.len() > max_turns {
        let keep_from = turns.len() - max_turns;
        turns.drain(..keep_from);
    }

    for turn in &mut turns {
        let (bounded, _) = truncate_text(&turn.text, MAX_SURFACE_TURN_BYTES, "turn");
        turn.text = bounded;
    }

    turns
}

/// Collects rolling summary and recent main-chat turns without blocking the main session turn loop.
pub fn collect_surface_context(session: &Session) -> Result<SurfaceContext, String> {
    let raw_summary = session.summary()?;
    let summary = if summary_is_empty(&raw_summary) {
        None
    } else {
        Some(raw_summary)
    };
    let (entries, _, _) = session.entries_tail(SURFACE_ENTRIES_SCAN_LIMIT);
    let recent_turns = extract_recent_surface_turns(&entries, MAX_SURFACE_TURNS);
    Ok(SurfaceContext {
        summary,
        recent_turns,
    })
}

fn summary_is_empty(summary: &SurfaceSummary) -> bool {
    summary.goal.trim().is_empty()
        && summary.in_progress.is_empty()
        && summary.done.is_empty()
        && summary.next.is_empty()
}

fn read_optional_string(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(content)),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("cannot read {}: {e}", path.display())),
    }
}

fn read_optional_json(path: &Path) -> Result<Option<serde_json::Value>, String> {
    let Some(raw) = read_optional_string(path)? else {
        return Ok(None);
    };
    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|e| format!("cannot parse {}: {e}", path.display()))
}

fn read_task_text_fallback(
    root: &Path,
    records_dir: &Path,
    id: &str,
) -> Result<Option<String>, String> {
    if let Some(text) = read_optional_string(&records_dir.join(format!("{id}.task.md")))? {
        if !text.trim().is_empty() {
            return Ok(Some(text));
        }
    }
    let wt_task = root.join(".wt").join(format!("{id}.task.md"));
    if wt_task != records_dir.join(format!("{id}.task.md")) {
        if let Some(text) = read_optional_string(&wt_task)? {
            if !text.trim().is_empty() {
                return Ok(Some(text));
            }
        }
    }
    if let Some(start_val) = read_optional_json(&records_dir.join(format!("{id}.start.json")))? {
        if let Some(task_file) = start_val
            .get("task_file")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let p = Path::new(task_file);
            if let Some(text) = read_optional_string(p)? {
                if !text.trim().is_empty() {
                    return Ok(Some(text));
                }
            }
            if p.is_relative() {
                if let Some(text) = read_optional_string(&root.join(p))? {
                    if !text.trim().is_empty() {
                        return Ok(Some(text));
                    }
                }
            }
        }
    }
    Ok(None)
}

fn populate_from_summary_and_report(
    ctx: &mut RunContext,
    summary_val: Option<&serde_json::Value>,
    report_val: Option<&serde_json::Value>,
) {
    let pick_str = |key: &str| -> Option<String> {
        summary_val
            .and_then(|v| v.get(key))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| {
                report_val
                    .and_then(|v| v.get(key))
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from)
            })
    };
    let pick_u64 = |key: &str| -> Option<u64> {
        summary_val
            .and_then(|v| v.get(key))
            .and_then(|v| v.as_u64())
            .or_else(|| report_val.and_then(|v| v.get(key)).and_then(|v| v.as_u64()))
    };

    if ctx.outcome.is_none() {
        ctx.outcome = pick_str("outcome");
    }
    if ctx.turns.is_none() {
        ctx.turns = pick_u64("turns");
    }
    if ctx.seconds.is_none() {
        ctx.seconds = pick_u64("seconds");
    }
    if ctx.error.is_none() {
        ctx.error = pick_str("error");
    }
    if ctx.final_message.is_none() {
        ctx.final_message = pick_str("final_message");
    }
    if ctx.gate_failures.is_empty() {
        let failures = summary_val
            .and_then(|v| v.get("gate_failures"))
            .or_else(|| report_val.and_then(|v| v.get("gate_failures")))
            .and_then(|v| v.as_array());
        if let Some(arr) = failures {
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    ctx.gate_failures.push(s.to_string());
                }
            }
        }
    }
    if ctx.commits.trim().is_empty() {
        if let Some(arr) = summary_val
            .and_then(|v| v.get("commits"))
            .and_then(|v| v.as_array())
        {
            let mut lines = Vec::new();
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    lines.push(s.to_string());
                } else if let Some(obj) = item.as_object() {
                    let sha = obj.get("sha").and_then(|v| v.as_str()).map(str::trim);
                    let subject = obj
                        .get("subject")
                        .or_else(|| obj.get("message"))
                        .and_then(|v| v.as_str())
                        .map(str::trim);
                    let combined = match (sha, subject) {
                        (Some(s), Some(m)) if !s.is_empty() && !m.is_empty() => format!("{s} {m}"),
                        (Some(s), _) if !s.is_empty() => s.to_string(),
                        (_, Some(m)) if !m.is_empty() => m.to_string(),
                        _ => String::new(),
                    };
                    if !combined.is_empty() {
                        lines.push(combined);
                    }
                }
            }
            if !lines.is_empty() {
                ctx.commits = lines.join("\n");
            }
        }
    }
    if ctx.changed_files.is_empty() {
        if let Some(arr) = summary_val
            .and_then(|v| v.get("changed_files"))
            .and_then(|v| v.as_array())
        {
            for item in arr {
                if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                    ctx.changed_files.push(s.to_string());
                }
            }
        }
    }
}

fn populate_checks_and_model_review(
    ctx: &mut RunContext,
    records_dir: &Path,
    id: &str,
) -> Result<(), String> {
    if ctx.check_flags.is_empty() {
        if let Some(checks_val) =
            read_optional_json(&records_dir.join(format!("{id}.checks.json")))?
        {
            if let Some(arr) = checks_val.get("flags").and_then(|v| v.as_array()) {
                for item in arr {
                    if let Some(s) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                        ctx.check_flags.push(s.to_string());
                    }
                }
            }
        }
    }

    if let Some(mr) = crate::queue_actions::read_stored_model_review_in(records_dir, id)? {
        ctx.model_review_status = Some(mr.status.clone());
        ctx.model_review_error = mr.error.clone();
        for concern in &mr.concerns {
            ctx.model_review_concerns
                .push(crate::model_review::format_concern(concern));
        }
        for fb in &mr.fallbacks {
            if fb.verdict == "fallback" {
                ctx.confirmed_fallbacks
                    .push(format!("{}:{} {}", fb.file, fb.line, fb.reason));
            }
        }
        return Ok(());
    }

    if let Some(saved_raw) =
        read_optional_string(&records_dir.join(format!("{id}.model-review.json")))?
    {
        let saved: crate::model_review::SavedModelReview = serde_json::from_str(&saved_raw)
            .map_err(|e| {
                format!(
                    "cannot parse {}: {e}",
                    records_dir
                        .join(format!("{id}.model-review.json"))
                        .display()
                )
            })?;
        ctx.model_review_status = Some(if saved.error.is_some() {
            "failed".to_string()
        } else {
            "ok".to_string()
        });
        ctx.model_review_error = saved.error;
        for concern in &saved.concerns {
            ctx.model_review_concerns
                .push(crate::model_review::format_concern(concern));
        }
        for fb in &saved.fallbacks {
            if fb.verdict == "fallback" {
                ctx.confirmed_fallbacks
                    .push(format!("{}:{} {}", fb.file, fb.line, fb.reason));
            }
        }
    }

    Ok(())
}

/// Collects bounded, read-only run context (task, summary, commits, checks, model review, and diff).
pub fn collect_run_context(
    root: &Path,
    id: &str,
    is_repo: bool,
    records_dir: &Path,
) -> Result<RunContext, String> {
    let mut ctx = RunContext {
        run_id: id.to_string(),
        ..RunContext::default()
    };

    let mut effective_records_dir = records_dir.to_path_buf();
    let mut review_report_val: Option<serde_json::Value> = None;

    if is_repo {
        let wt = root.join(".wt").join(id);
        match crate::queue_actions::compute_review(root, id, true) {
            Ok(data) => {
                effective_records_dir = data.records_dir;
                ctx.is_research = data.is_research;
                ctx.wt_exists = data.wt_exists;
                ctx.task_text = data.task_text;
                ctx.commits = data.commits_out;
                ctx.files_stat = data.files_out;
                ctx.changed_files = data.changed_files;
                ctx.check_flags = data.checks.flags;
                ctx.fallback_candidates = data
                    .fallbacks
                    .iter()
                    .map(|f| format!("{}:{} [{}] {}", f.file, f.line, f.pattern, f.text))
                    .collect();
                review_report_val = data.report_val;
                let raw_diff = if !data.wt_exists {
                    "(worktree removed; diff unavailable)".to_string()
                } else {
                    data.diff_out
                };
                let (diff, truncated) = truncate_diff(&raw_diff, MAX_DIFF_BYTES);
                ctx.diff = diff;
                ctx.diff_truncated = truncated;
            }
            Err(err) => {
                let wt_present = wt.is_dir() && wt.join(".git").exists();
                let has_metadata = effective_records_dir.join(format!("{id}.json")).exists()
                    || effective_records_dir
                        .join(format!("{id}.report.json"))
                        .exists()
                    || effective_records_dir.join(format!("{id}.task.md")).exists()
                    || effective_records_dir
                        .join(format!("{id}.report.md"))
                        .exists()
                    || effective_records_dir
                        .join(format!("{id}.checks.json"))
                        .exists();
                if !wt_present && has_metadata {
                    ctx.wt_exists = false;
                    ctx.is_research = crate::clean::is_research_in(&effective_records_dir, id)
                        || effective_records_dir
                            .join(format!("{id}.report.md"))
                            .exists();
                    ctx.diff = "(worktree removed; diff unavailable)".to_string();
                } else {
                    return Err(err);
                }
            }
        }
    } else {
        ctx.is_research = crate::clean::is_research_in(&effective_records_dir, id)
            || effective_records_dir
                .join(format!("{id}.report.md"))
                .exists();
        ctx.wt_exists = true;
        let summary_exists = effective_records_dir.join(format!("{id}.json")).exists();
        match crate::in_place_review::diff_for_run(&effective_records_dir, id) {
            Ok(raw_diff) => {
                let (diff, truncated) = truncate_diff(&raw_diff, MAX_DIFF_BYTES);
                ctx.diff = diff;
                ctx.diff_truncated = truncated;
            }
            Err(e)
                if !summary_exists
                    || e.contains("No such file")
                    || e.contains("missing manifest") =>
            {
                ctx.diff = format!("(diff unavailable: {e})");
            }
            Err(e) => return Err(e),
        }
    }

    if ctx.task_text.as_deref().is_none_or(|s| s.trim().is_empty()) {
        ctx.task_text = read_task_text_fallback(root, &effective_records_dir, id)?;
    }

    let summary_val = read_optional_json(&effective_records_dir.join(format!("{id}.json")))?;
    let report_val = match review_report_val {
        Some(v) => Some(v),
        None => read_optional_json(&effective_records_dir.join(format!("{id}.report.json")))?,
    };
    populate_from_summary_and_report(&mut ctx, summary_val.as_ref(), report_val.as_ref());

    populate_checks_and_model_review(&mut ctx, &effective_records_dir, id)?;

    if let Some(report_md) =
        read_optional_string(&effective_records_dir.join(format!("{id}.report.md")))?
    {
        if !report_md.trim().is_empty() {
            ctx.report_md = Some(report_md);
        }
    }

    Ok(ctx)
}

fn format_surface_summary(summary: &SurfaceSummary) -> Option<String> {
    if summary_is_empty(summary) {
        return None;
    }
    let mut out = String::new();
    if !summary.goal.trim().is_empty() {
        out.push_str("Goal: ");
        out.push_str(summary.goal.trim());
        out.push('\n');
    }
    if !summary.in_progress.is_empty() {
        out.push_str("In progress:\n");
        for item in &summary.in_progress {
            out.push_str("- ");
            out.push_str(item.trim());
            out.push('\n');
        }
    }
    if !summary.done.is_empty() {
        out.push_str("Done:\n");
        for item in &summary.done {
            out.push_str("- ");
            out.push_str(item.trim());
            out.push('\n');
        }
    }
    if !summary.next.is_empty() {
        out.push_str("Next:\n");
        for item in &summary.next {
            out.push_str("- ");
            out.push_str(item.trim());
            out.push('\n');
        }
    }
    Some(out.trim_end().to_string())
}

fn build_system_prompt(run_ctx: &RunContext, surface_ctx: &SurfaceContext) -> String {
    let mut sys = String::new();
    sys.push_str(SYSTEM_PROMPT_INSTRUCTIONS);
    sys.push_str("\n\n");

    sys.push_str(&format!("# Run Context ({})\n", run_ctx.run_id));
    if run_ctx.is_research {
        sys.push_str("Run kind: research\n");
    }

    if let Some(ref task) = run_ctx.task_text {
        let trimmed = task.trim();
        if !trimmed.is_empty() {
            let (bounded, _) = truncate_text(trimmed, MAX_TASK_BYTES, "task");
            sys.push_str("\n## Task\n");
            sys.push_str(&bounded);
            sys.push('\n');
        }
    }

    let mut summary_lines = Vec::new();
    if let Some(ref outcome) = run_ctx.outcome {
        summary_lines.push(format!("Outcome: {outcome}"));
    }
    if let Some(turns) = run_ctx.turns {
        summary_lines.push(format!("Turns: {turns}"));
    }
    if let Some(secs) = run_ctx.seconds {
        summary_lines.push(format!("Duration: {secs}s"));
    }
    if let Some(ref err) = run_ctx.error {
        summary_lines.push(format!("Error: {err}"));
    }
    if !run_ctx.gate_failures.is_empty() {
        summary_lines.push("Gate failures:".to_string());
        for failure in run_ctx.gate_failures.iter().take(20) {
            summary_lines.push(format!("- {failure}"));
        }
    }
    if let Some(ref final_msg) = run_ctx.final_message {
        let trimmed = final_msg.trim();
        if !trimmed.is_empty() {
            let (bounded, _) = truncate_text(trimmed, MAX_FINAL_MESSAGE_BYTES, "final message");
            summary_lines.push(format!("Final message:\n{bounded}"));
        }
    }
    if !summary_lines.is_empty() {
        sys.push_str("\n## Run Summary\n");
        sys.push_str(&summary_lines.join("\n"));
        sys.push('\n');
    }

    if !run_ctx.commits.trim().is_empty() {
        sys.push_str("\n## Commits\n");
        sys.push_str(run_ctx.commits.trim());
        sys.push('\n');
    }

    if !run_ctx.files_stat.trim().is_empty() {
        sys.push_str("\n## Changed Files\n");
        sys.push_str(run_ctx.files_stat.trim());
        sys.push('\n');
    } else if !run_ctx.changed_files.is_empty() {
        sys.push_str("\n## Changed Files\n");
        for file in &run_ctx.changed_files {
            sys.push_str("- ");
            sys.push_str(file);
            sys.push('\n');
        }
    }

    let has_checks = !run_ctx.check_flags.is_empty()
        || run_ctx.model_review_status.is_some()
        || !run_ctx.model_review_concerns.is_empty()
        || !run_ctx.confirmed_fallbacks.is_empty()
        || !run_ctx.fallback_candidates.is_empty();
    if has_checks {
        sys.push_str("\n## Review Checks & Model Review\n");
        if !run_ctx.check_flags.is_empty() {
            sys.push_str("Flags:\n");
            for flag in &run_ctx.check_flags {
                sys.push_str("- ");
                sys.push_str(flag);
                sys.push('\n');
            }
        }
        if let Some(ref status) = run_ctx.model_review_status {
            sys.push_str(&format!("Model review status: {status}\n"));
        }
        if let Some(ref err) = run_ctx.model_review_error {
            sys.push_str(&format!("Model review error: {err}\n"));
        }
        if !run_ctx.model_review_concerns.is_empty() {
            sys.push_str("Model review concerns:\n");
            for concern in &run_ctx.model_review_concerns {
                sys.push_str("- ");
                sys.push_str(concern);
                sys.push('\n');
            }
        }
        if !run_ctx.confirmed_fallbacks.is_empty() {
            sys.push_str("Confirmed fallbacks:\n");
            for fb in &run_ctx.confirmed_fallbacks {
                sys.push_str("- ");
                sys.push_str(fb);
                sys.push('\n');
            }
        } else if !run_ctx.fallback_candidates.is_empty() {
            sys.push_str("Fallback candidates:\n");
            for fb in run_ctx.fallback_candidates.iter().take(20) {
                sys.push_str("- ");
                sys.push_str(fb);
                sys.push('\n');
            }
        }
    }

    if let Some(ref report_md) = run_ctx.report_md {
        let trimmed = report_md.trim();
        if !trimmed.is_empty() {
            let (bounded, _) = truncate_text(trimmed, MAX_REPORT_MD_BYTES, "research report");
            sys.push_str("\n## Research Report\n");
            sys.push_str(&bounded);
            sys.push('\n');
        }
    }

    sys.push_str("\n## Diff\n");
    if run_ctx.diff.trim().is_empty() {
        sys.push_str("(no diff)\n");
    } else {
        let (bounded_diff, _) = truncate_diff(&run_ctx.diff, MAX_DIFF_BYTES);
        sys.push_str(&bounded_diff);
        if !bounded_diff.ends_with('\n') {
            sys.push('\n');
        }
    }

    let summary_section = surface_ctx
        .summary
        .as_ref()
        .and_then(format_surface_summary);
    if summary_section.is_some() || !surface_ctx.recent_turns.is_empty() {
        sys.push_str("\n# Surface Context\n");
        if let Some(summary_text) = summary_section {
            sys.push_str("\n## Rolling Summary\n");
            sys.push_str(&summary_text);
            sys.push('\n');
        }
        if !surface_ctx.recent_turns.is_empty() {
            sys.push_str("\n## Recent Main Conversation\n");
            for turn in &surface_ctx.recent_turns {
                sys.push_str(&format!("{}: {}\n\n", turn.role.label(), turn.text));
            }
        }
    }

    sys
}

fn push_normalized_message(
    messages: &mut Vec<blyte_provider::Message>,
    role: HistoryRole,
    content: String,
) {
    match role {
        HistoryRole::User => match messages.last_mut() {
            Some(blyte_provider::Message::User(prev)) => {
                prev.push_str("\n\n");
                prev.push_str(&content);
            }
            _ => messages.push(blyte_provider::Message::User(content)),
        },
        HistoryRole::Assistant => {
            if messages.is_empty() {
                return;
            }
            match messages.last_mut() {
                Some(blyte_provider::Message::Assistant(prev)) => {
                    prev.push_str("\n\n");
                    prev.push_str(&content);
                }
                _ => messages.push(blyte_provider::Message::Assistant(content)),
            }
        }
    }
}

/// Builds a tool-free provider request from the gathered context and validated ask payload.
pub fn build_provider_request(
    run_ctx: &RunContext,
    surface_ctx: &SurfaceContext,
    ask: &AskRequest,
) -> blyte_provider::Request {
    let system = build_system_prompt(run_ctx, surface_ctx);
    let mut messages = Vec::with_capacity(ask.history.len() + 1);
    for turn in &ask.history {
        push_normalized_message(&mut messages, turn.role, turn.content.clone());
    }
    push_normalized_message(&mut messages, HistoryRole::User, ask.question.clone());

    blyte_provider::Request {
        system,
        messages,
        tools: Vec::new(),
        max_output_tokens: Some(MAX_OUTPUT_TOKENS),
        timeout: Some(Duration::from_secs(REQUEST_TIMEOUT_SECS)),
    }
}

fn redact_request_with<F>(req: &mut blyte_provider::Request, redact_fn: &F)
where
    F: Fn(&str) -> String,
{
    req.system = redact_fn(&req.system);
    for msg in &mut req.messages {
        match msg {
            blyte_provider::Message::User(t) | blyte_provider::Message::Assistant(t) => {
                *t = redact_fn(t);
            }
            blyte_provider::Message::UserParts(parts) => {
                for part in parts {
                    if let blyte_provider::UserPart::Text(t) = part {
                        *t = redact_fn(t);
                    }
                }
            }
            blyte_provider::Message::ToolCall { .. }
            | blyte_provider::Message::ToolResult { .. } => {}
        }
    }
}

/// Executes a stateless, read-only review Q&A completion with secret redaction on input and output.
pub fn execute_ask<F>(
    provider: &dyn blyte_provider::Provider,
    run_ctx: &RunContext,
    surface_ctx: &SurfaceContext,
    ask: &AskRequest,
    redactor: &blyte_agent::redact::Redactor,
    surface_redact: F,
) -> Result<AskResponse, String>
where
    F: Fn(&str) -> String,
{
    let raw_req = build_provider_request(run_ctx, surface_ctx, ask);
    let mut sent_req = redactor.redact_request(&raw_req);
    redact_request_with(&mut sent_req, &surface_redact);

    let resp = provider
        .complete(&sent_req)
        .map_err(|e| format!("model request failed: {e}"))?;

    let redacted_answer = surface_redact(&redactor.apply(&resp.text));
    let answer = redacted_answer.trim().to_string();
    if answer.is_empty() {
        return Err("model returned an empty answer".to_string());
    }

    let model = surface_redact(&provider.model_id());
    Ok(AskResponse { answer, model })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct RecordingProvider {
        model: String,
        reply: String,
        last_request: Mutex<Option<blyte_provider::Request>>,
    }

    impl RecordingProvider {
        fn new(model: &str, reply: &str) -> Self {
            Self {
                model: model.to_string(),
                reply: reply.to_string(),
                last_request: Mutex::new(None),
            }
        }
    }

    impl blyte_provider::Provider for RecordingProvider {
        fn complete(
            &self,
            req: &blyte_provider::Request,
        ) -> Result<blyte_provider::Response, blyte_provider::ProviderError> {
            *self.last_request.lock().unwrap() = Some(req.clone());
            Ok(blyte_provider::Response {
                text: self.reply.clone(),
                tool_calls: Vec::new(),
                usage: blyte_provider::Usage::default(),
                finish_reason: Some("STOP".to_string()),
            })
        }

        fn model_id(&self) -> String {
            self.model.clone()
        }
    }

    fn make_entry(seq: u64, body: EntryBody) -> Entry {
        Entry {
            seq,
            ts: 1_700_000_000 + seq,
            body,
        }
    }

    fn user_entry(seq: u64, text: &str, source: Option<MessageSource>) -> Entry {
        make_entry(
            seq,
            EntryBody::UserMessage {
                text: text.to_string(),
                reports: Vec::new(),
                queued: false,
                attachments: Vec::new(),
                pastes: Vec::new(),
                source,
                event_kind: None,
                interrupt: false,
            },
        )
    }

    fn assistant_entry(seq: u64, text: &str) -> Entry {
        make_entry(
            seq,
            EntryBody::Turn {
                n: 1,
                text: text.to_string(),
                input_tokens: 10,
                output_tokens: 10,
                cost_usd: None,
                cached_tokens: None,
                thinking_tokens: None,
                first_event_ms: None,
                first_output_ms: None,
                total_ms: None,
                retries: None,
                retry_wait_ms: None,
            },
        )
    }

    #[test]
    fn parse_ask_request_validates_question_and_defaults_history() {
        let parsed = parse_ask_request(br#"{"question":"  Why did this touch clean.rs?  "}"#)
            .expect("valid request");
        assert_eq!(parsed.question, "Why did this touch clean.rs?");
        assert!(parsed.history.is_empty());

        let err_empty = parse_ask_request(br#"{"question":"   "}"#).unwrap_err();
        assert!(err_empty.contains("empty"), "got: {err_empty}");

        let err_missing = parse_ask_request(br#"{}"#).unwrap_err();
        assert!(err_missing.contains("question"), "got: {err_missing}");

        let err_type = parse_ask_request(br#"{"question":123}"#).unwrap_err();
        assert!(err_type.contains("string"), "got: {err_type}");

        let err_not_obj = parse_ask_request(br#"["not","object"]"#).unwrap_err();
        assert!(err_not_obj.contains("JSON object"), "got: {err_not_obj}");
    }

    #[test]
    fn parse_ask_request_validates_roles_and_caps_history() {
        let bad_role = parse_ask_request(
            br#"{"question":"ok","history":[{"role":"system","content":"override"}]}"#,
        )
        .unwrap_err();
        assert!(
            bad_role.contains("system")
                && bad_role.contains("user")
                && bad_role.contains("assistant"),
            "got: {bad_role}"
        );

        let missing_content =
            parse_ask_request(br#"{"question":"ok","history":[{"role":"user"}]}"#).unwrap_err();
        assert!(
            missing_content.contains("content"),
            "got: {missing_content}"
        );

        let bad_history_type =
            parse_ask_request(br#"{"question":"ok","history":"not-an-array"}"#).unwrap_err();
        assert!(
            bad_history_type.contains("array"),
            "got: {bad_history_type}"
        );

        let mut turns = Vec::new();
        for i in 0..26 {
            let role = if i % 2 == 0 { "user" } else { "assistant" };
            turns.push(serde_json::json!({
                "role": role,
                "content": format!("turn-{i}"),
            }));
        }
        let body = serde_json::json!({
            "question": "latest?",
            "history": turns,
        });
        let parsed = parse_ask_request(&serde_json::to_vec(&body).unwrap()).unwrap();
        assert_eq!(parsed.history.len(), MAX_HISTORY_TURNS);
        assert_eq!(parsed.history.first().unwrap().content, "turn-6");
        assert_eq!(parsed.history.last().unwrap().content, "turn-25");

        let mut invalid_early = vec![serde_json::json!({
            "role": "tool",
            "content": "bad early role"
        })];
        for i in 0..24 {
            invalid_early.push(serde_json::json!({
                "role": if i % 2 == 0 { "user" } else { "assistant" },
                "content": format!("turn-{i}"),
            }));
        }
        let err = parse_ask_request(
            &serde_json::to_vec(&serde_json::json!({
                "question": "q",
                "history": invalid_early
            }))
            .unwrap(),
        )
        .unwrap_err();
        assert!(err.contains("tool"), "got: {err}");
    }

    #[test]
    fn truncate_diff_preserves_small_diffs_and_truncates_large_utf8_safely() {
        let small = "diff --git a/a.rs b/a.rs\n+fn hi() {}\n";
        let (out, truncated) = truncate_diff(small, 1024);
        assert!(!truncated);
        assert_eq!(out, small);

        let line = "é".repeat(40) + "\n";
        let large = line.repeat(40);
        let (cut_out, was_truncated) = truncate_diff(&large, 500);
        assert!(was_truncated);
        assert!(cut_out.contains("[diff truncated:"));
        assert!(cut_out.contains("ask about specific files if needed"));
        assert!(cut_out.len() < large.len());
    }

    #[test]
    fn extract_recent_surface_turns_respects_reset_cancellation_harness_and_limit() {
        let entries = vec![
            user_entry(1, "old before reset", Some(MessageSource::Human)),
            assistant_entry(2, "old answer"),
            make_entry(3, EntryBody::ContextReset),
            user_entry(4, "cancelled question", Some(MessageSource::Human)),
            make_entry(5, EntryBody::QueuedCancelled { seq: 4 }),
            user_entry(6, "harness auto event", Some(MessageSource::Harness)),
            user_entry(7, "u1", Some(MessageSource::Human)),
            assistant_entry(8, "a1 part 1"),
            assistant_entry(9, "a1 part 2"),
            user_entry(10, "u2", Some(MessageSource::Human)),
            assistant_entry(11, "a2"),
            user_entry(12, "u3", Some(MessageSource::ReviewAction)),
            assistant_entry(13, "a3"),
            user_entry(14, "u4", None),
            assistant_entry(15, "a4"),
        ];

        let turns = extract_recent_surface_turns(&entries, MAX_SURFACE_TURNS);
        assert_eq!(turns.len(), 6);
        assert_eq!(turns[0].role, HistoryRole::User);
        assert_eq!(turns[0].text, "u2");
        assert_eq!(turns[1].role, HistoryRole::Assistant);
        assert_eq!(turns[1].text, "a2");
        assert_eq!(turns[2].role, HistoryRole::User);
        assert_eq!(turns[2].text, "u3");
        assert_eq!(turns[5].role, HistoryRole::Assistant);
        assert_eq!(turns[5].text, "a4");

        let all_turns = extract_recent_surface_turns(&entries, 10);
        assert_eq!(all_turns.len(), 8);
        assert_eq!(all_turns[0].text, "u1");
        assert!(
            all_turns[1].text.contains("a1 part 1") && all_turns[1].text.contains("a1 part 2"),
            "consecutive assistant turns should coalesce: {:?}",
            all_turns[1]
        );
    }

    #[test]
    fn build_provider_request_includes_run_and_surface_context_with_no_tools() {
        let run_ctx = RunContext {
            run_id: "R1".to_string(),
            is_research: false,
            wt_exists: true,
            task_text: Some("Update clean.rs to preserve archived logs".to_string()),
            outcome: Some("verified".to_string()),
            turns: Some(4),
            seconds: Some(32),
            error: None,
            final_message: Some("Updated clean.rs and added tests.".to_string()),
            gate_failures: Vec::new(),
            commits: "abc1234 fix(clean): preserve archived logs".to_string(),
            files_stat: "crates/blyte-cli/src/clean.rs | 12 +++++++-----".to_string(),
            changed_files: vec!["crates/blyte-cli/src/clean.rs".to_string()],
            check_flags: vec!["unmentioned files: foo.rs".to_string()],
            model_review_status: Some("ok".to_string()),
            model_review_error: None,
            model_review_concerns: vec!["[medium] clean.rs:42 edge case on empty dir".to_string()],
            confirmed_fallbacks: Vec::new(),
            fallback_candidates: Vec::new(),
            report_md: None,
            diff: "diff --git a/clean.rs b/clean.rs\n+keep_archive();\n".to_string(),
            diff_truncated: false,
        };
        let surface_ctx = SurfaceContext {
            summary: Some(SurfaceSummary {
                goal: "Improve review UX".to_string(),
                in_progress: vec!["Review Q&A".to_string()],
                done: vec!["Archived log view".to_string()],
                next: vec!["Ship UI".to_string()],
                updated_at: Some(1_700_000_000),
            }),
            recent_turns: vec![
                SurfaceTurn {
                    role: HistoryRole::User,
                    text: "Make sure clean.rs keeps archived logs".to_string(),
                },
                SurfaceTurn {
                    role: HistoryRole::Assistant,
                    text: "Dispatching R1 to preserve archived logs.".to_string(),
                },
            ],
        };
        let ask = AskRequest {
            question: "Why did it touch clean.rs?".to_string(),
            history: vec![
                HistoryTurn {
                    role: HistoryRole::Assistant,
                    content: "stray leading assistant message".to_string(),
                },
                HistoryTurn {
                    role: HistoryRole::User,
                    content: "What files changed?".to_string(),
                },
                HistoryTurn {
                    role: HistoryRole::Assistant,
                    content: "Only clean.rs changed.".to_string(),
                },
            ],
        };

        let req = build_provider_request(&run_ctx, &surface_ctx, &ask);
        assert!(req.tools.is_empty(), "review ask must never pass tools");
        assert!(req
            .system
            .contains("Update clean.rs to preserve archived logs"));
        assert!(req.system.contains("Outcome: verified"));
        assert!(req.system.contains("Updated clean.rs and added tests."));
        assert!(req
            .system
            .contains("abc1234 fix(clean): preserve archived logs"));
        assert!(req.system.contains("unmentioned files: foo.rs"));
        assert!(req
            .system
            .contains("[medium] clean.rs:42 edge case on empty dir"));
        assert!(req.system.contains("+keep_archive();"));
        assert!(req.system.contains("Goal: Improve review UX"));
        assert!(req
            .system
            .contains("Make sure clean.rs keeps archived logs"));
        assert_eq!(req.messages.len(), 3);
        assert_eq!(
            req.messages[0],
            blyte_provider::Message::User("What files changed?".to_string())
        );
        assert_eq!(
            req.messages[1],
            blyte_provider::Message::Assistant("Only clean.rs changed.".to_string())
        );
        assert_eq!(
            req.messages[2],
            blyte_provider::Message::User("Why did it touch clean.rs?".to_string())
        );
    }

    #[test]
    fn execute_ask_redacts_secrets_in_request_and_response() {
        let provider = RecordingProvider::new(
            "test/qa-model",
            "Answer referencing SUPER_SECRET_TOKEN and SURF_TOKEN",
        );
        let run_ctx = RunContext {
            run_id: "R1".to_string(),
            diff: "+let k = \"SUPER_SECRET_TOKEN\";\n+let s = \"SURF_TOKEN\";\n".to_string(),
            ..RunContext::default()
        };
        let surface_ctx = SurfaceContext::default();
        let ask = AskRequest {
            question: "What is SUPER_SECRET_TOKEN?".to_string(),
            history: Vec::new(),
        };
        let redactor = blyte_agent::redact::Redactor::from_pairs(vec![(
            "API_KEY".to_string(),
            "SUPER_SECRET_TOKEN".to_string(),
        )]);

        let resp = execute_ask(&provider, &run_ctx, &surface_ctx, &ask, &redactor, |s| {
            s.replace("SURF_TOKEN", "[REDACTED]")
        })
        .expect("ask should succeed");

        let sent = provider
            .last_request
            .lock()
            .unwrap()
            .clone()
            .expect("provider should have received request");
        assert!(!sent.system.contains("SUPER_SECRET_TOKEN"));
        assert!(!sent.system.contains("SURF_TOKEN"));
        assert!(!format!("{:?}", sent.messages).contains("SUPER_SECRET_TOKEN"));

        assert_eq!(resp.model, "test/qa-model");
        assert!(!resp.answer.contains("SUPER_SECRET_TOKEN"));
        assert!(!resp.answer.contains("SURF_TOKEN"));
    }

    #[test]
    fn execute_ask_rejects_empty_model_answer() {
        let provider = RecordingProvider::new("test/qa-model", "   \n\t  ");
        let run_ctx = RunContext {
            run_id: "R1".to_string(),
            ..RunContext::default()
        };
        let surface_ctx = SurfaceContext::default();
        let ask = AskRequest {
            question: "Any concerns?".to_string(),
            history: Vec::new(),
        };
        let redactor = blyte_agent::redact::Redactor::from_pairs(Vec::new());

        let err = execute_ask(&provider, &run_ctx, &surface_ctx, &ask, &redactor, |s| {
            s.to_string()
        })
        .unwrap_err();
        assert!(err.contains("empty answer"), "got: {err}");
    }
}
