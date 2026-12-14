use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::serve::Surface;

const MAX_FINAL_MESSAGE_CHARS: usize = 8000;
const MAX_GATE_FAILURE_LINES: usize = 60;
const MAX_BLOCKED_FINAL_MESSAGE_LINES: usize = 20;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

struct ParsedReviewFinding {
    file: String,
    line: Option<u64>,
    text: String,
}

struct ParsedSummary {
    outcome: String,
    turns: u32,
    cost_usd: Option<f64>,
    seconds: u64,
    final_message: Option<String>,
    error: Option<String>,
    gate_failures: Vec<String>,
    review_findings: Vec<ParsedReviewFinding>,
}

#[derive(Serialize)]
struct ReportedMarker<'a> {
    outcome: &'a str,
    ts: u64,
}

fn parse_summary_file(run_id: &str, path: &Path, raw: &str) -> Result<ParsedSummary, String> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| format!("run {run_id}: failed to parse {}: {e}", path.display()))?;
    let obj = val.as_object().ok_or_else(|| {
        format!(
            "run {run_id}: summary file {} is not a JSON object",
            path.display()
        )
    })?;

    let outcome = match obj.get("outcome").and_then(|v| v.as_str()) {
        Some(s) if !s.trim().is_empty() => s.to_string(),
        _ => {
            return Err(format!(
                "run {run_id}: summary file {} is missing outcome",
                path.display()
            ));
        }
    };

    let turns_u64 = obj.get("turns").and_then(|v| v.as_u64()).ok_or_else(|| {
        format!(
            "run {run_id}: summary file {} is missing numeric turns",
            path.display()
        )
    })?;
    let turns = u32::try_from(turns_u64).map_err(|_| {
        format!(
            "run {run_id}: summary file {} has out-of-range turns",
            path.display()
        )
    })?;

    let cost_usd = match obj.get("cost_usd") {
        None | Some(serde_json::Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(c) if c.is_finite() => Some(c),
            _ => {
                return Err(format!(
                    "run {run_id}: summary file {} has invalid cost_usd",
                    path.display()
                ));
            }
        },
    };

    let seconds = obj.get("seconds").and_then(|v| v.as_u64()).ok_or_else(|| {
        format!(
            "run {run_id}: summary file {} is missing numeric seconds",
            path.display()
        )
    })?;

    let final_message = match obj.get("final_message") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "run {run_id}: summary file {} has non-string final_message",
                path.display()
            ));
        }
    };

    let error = match obj.get("error") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "run {run_id}: summary file {} has non-string error",
                path.display()
            ));
        }
    };

    let gate_failures = match obj.get("gate_failures") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let s = item.as_str().ok_or_else(|| {
                    format!(
                        "run {run_id}: summary file {} has non-string entry in gate_failures",
                        path.display()
                    )
                })?;
                out.push(s.to_string());
            }
            out
        }
        Some(_) => {
            return Err(format!(
                "run {run_id}: summary file {} has non-array gate_failures",
                path.display()
            ));
        }
    };

    let review_findings = match obj.get("review_findings") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                let fobj = item.as_object().ok_or_else(|| {
                    format!(
                        "run {run_id}: summary file {} has non-object entry in review_findings",
                        path.display()
                    )
                })?;
                let file = fobj
                    .get("file")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        format!(
                            "run {run_id}: summary file {} has review_findings entry missing string file",
                            path.display()
                        )
                    })?
                    .to_string();
                let line = match fobj.get("line") {
                    None | Some(serde_json::Value::Null) => None,
                    Some(v) => Some(v.as_u64().ok_or_else(|| {
                        format!(
                            "run {run_id}: summary file {} has review_findings entry with non-numeric line",
                            path.display()
                        )
                    })?),
                };
                let text = fobj
                    .get("text")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        format!(
                            "run {run_id}: summary file {} has review_findings entry missing string text",
                            path.display()
                        )
                    })?
                    .to_string();
                out.push(ParsedReviewFinding { file, line, text });
            }
            out
        }
        Some(_) => {
            return Err(format!(
                "run {run_id}: summary file {} has non-array review_findings",
                path.display()
            ));
        }
    };

    Ok(ParsedSummary {
        outcome,
        turns,
        cost_usd,
        seconds,
        final_message,
        error,
        gate_failures,
        review_findings,
    })
}

fn format_first_line(run_id: &str, summary: &ParsedSummary) -> String {
    let minutes = summary.seconds as f64 / 60.0;
    let mut parts = Vec::with_capacity(4);
    parts.push(format!("Run {run_id}: {}", summary.outcome));
    parts.push(format!("{} turns", summary.turns));
    if let Some(cost) = summary.cost_usd {
        parts.push(format!("USD {cost:.2}"));
    }
    parts.push(format!("{minutes:.1} min"));
    parts.join(", ")
}

fn truncate_final_message(run_id: &str, message: &str) -> String {
    if let Some((byte_idx, _)) = message.char_indices().nth(MAX_FINAL_MESSAGE_CHARS) {
        format!(
            "{}\n… (the rest: blyte review {run_id})",
            &message[..byte_idx]
        )
    } else {
        message.to_string()
    }
}

fn format_notice_text(run_id: &str, summary: &ParsedSummary) -> String {
    let first_line = format_first_line(run_id, summary);
    match summary.final_message.as_deref() {
        Some(msg) if !msg.is_empty() => {
            format!("{first_line}\n{}", truncate_final_message(run_id, msg))
        }
        _ => first_line,
    }
}

fn last_gate_failure_lines(gate_failures: &[String]) -> Option<String> {
    let lines: Vec<&str> = gate_failures.iter().flat_map(|s| s.lines()).collect();
    if lines.is_empty() {
        return None;
    }
    let start = lines.len().saturating_sub(MAX_GATE_FAILURE_LINES);
    Some(lines[start..].join("\n"))
}

fn format_flagged_queue_message(run_id: &str, flags: &[String]) -> String {
    format!(
        "Run {run_id} passed its check but review flagged it: {}.\nCombining waits for a verdict. Read blyte review {run_id}, then record blyte review {run_id} --verdict accepted, fixed or redone.",
        flags.join("; ")
    )
}

fn blocked_cause_lines(run_id: &str, final_message: Option<&str>) -> String {
    match final_message {
        Some(msg) if !msg.trim().is_empty() => {
            let lines: Vec<&str> = msg.lines().collect();
            let start = lines.len().saturating_sub(MAX_BLOCKED_FINAL_MESSAGE_LINES);
            lines[start..].join("\n")
        }
        _ => format!("(the run's summary has no final_message: read blyte review {run_id})"),
    }
}

fn format_failure_queue_message(run_id: &str, summary: &ParsedSummary, is_edit: bool) -> String {
    if summary.outcome == "blocked" {
        let cause = blocked_cause_lines(run_id, summary.final_message.as_deref());
        return [
            format!("Run {run_id} did not pass: blocked."),
            "It stopped before any change was made: setup or the check fails on the untouched commit."
                .to_string(),
            cause,
            "If this is the environment, follow \"A blocked run\" in your process; otherwise tell the user."
                .to_string(),
        ]
        .join("\n");
    }
    if summary.outcome == "review_findings" {
        let header = format!("Run {run_id} did not pass: review_findings.");
        let details = if !summary.review_findings.is_empty() {
            let lines: Vec<String> = summary
                .review_findings
                .iter()
                .map(|f| match f.line {
                    Some(line) => format!("- {}:{line}: {}", f.file, f.text),
                    None => format!("- {}: {}", f.file, f.text),
                })
                .collect();
            Some(lines.join("\n"))
        } else {
            summary
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        };
        let footer = format!(
            "Fix the findings in .wt/{run_id} and run blyte edit-finish {run_id} with background: true once more."
        );
        return match details {
            Some(body) => format!("{header}\n{body}\n{footer}"),
            None => format!("{header}\n{footer}"),
        };
    }
    if summary.outcome == "out_of_scope" {
        let header = format!("Run {run_id} did not pass: out_of_scope.");
        let footer = "Hand this work to blyte dispatch instead, or reduce the direct edit to at most three files.";
        return match summary
            .error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(err) => format!("{header}\n{err}\n{footer}"),
            None => format!("{header}\n{footer}"),
        };
    }
    let header = format!("Run {run_id} did not pass: {}.", summary.outcome);
    let footer = if is_edit {
        format!(
            "Fix the issue in .wt/{run_id} and run blyte edit-finish {run_id} with background: true again, or tell the user."
        )
    } else {
        format!("Read blyte review {run_id} and tell the user, or dispatch it again.")
    };
    let details = last_gate_failure_lines(&summary.gate_failures).or_else(|| {
        if is_edit {
            summary
                .error
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
        } else {
            None
        }
    });
    match details {
        Some(tail) => format!("{header}\n{tail}\n{footer}"),
        None => format!("{header}\n{footer}"),
    }
}

fn format_research_queue_message(
    run_id: &str,
    summary: &ParsedSummary,
    records_dir: &Path,
    in_place: bool,
) -> String {
    if in_place {
        if matches!(summary.outcome.as_str(), "verified" | "finished") {
            format!(
                "Research run {run_id} finished: {}. Report: {}",
                summary.outcome,
                records_dir.join(format!("{run_id}.report.md")).display()
            )
        } else {
            format!(
                "Research run {run_id} finished: {}. Log: {}",
                summary.outcome,
                records_dir.join(format!("{run_id}.log")).display()
            )
        }
    } else if summary.outcome == "verified" {
        format!("Research run {run_id} finished: verified. Report: .wt/{run_id}.report.md")
    } else {
        format!(
            "Research run {run_id} finished: {}. Log: .wt/{run_id}.log",
            summary.outcome
        )
    }
}

fn now_unix_secs() -> Result<u64, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| format!("system clock before unix epoch: {e}"))
}

fn write_marker_atomic(
    run_id: &str,
    path: &Path,
    marker: &ReportedMarker<'_>,
) -> Result<(), String> {
    let mut json = serde_json::to_string_pretty(marker).map_err(|e| {
        format!(
            "run {run_id}: failed to serialize marker {}: {e}",
            path.display()
        )
    })?;
    json.push('\n');
    let mut tmp_name = path.as_os_str().to_os_string();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);
    std::fs::write(&tmp_path, json).map_err(|e| {
        format!(
            "run {run_id}: failed to write marker {} via {}: {e}",
            path.display(),
            tmp_path.display()
        )
    })?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!(
            "run {run_id}: failed to write marker {}: {e}",
            path.display()
        )
    })
}

fn report_single_run(
    surface: &Surface,
    wt_dir: &Path,
    run_id: &str,
    request: &str,
    is_research: bool,
    is_edit: bool,
    in_place: bool,
) -> Result<(), String> {
    let marker_path = wt_dir.join(format!("{run_id}.reported.json"));
    if marker_path.exists() {
        return Ok(());
    }

    let summary_path = wt_dir.join(format!("{run_id}.json"));
    let raw = match std::fs::read_to_string(&summary_path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => {
            return Err(format!(
                "run {run_id}: failed to read {}: {e}",
                summary_path.display()
            ));
        }
    };

    let summary = parse_summary_file(run_id, &summary_path, &raw)?;
    let notice = format_notice_text(run_id, &summary);

    let passed = if in_place {
        matches!(summary.outcome.as_str(), "verified" | "finished")
    } else {
        summary.outcome == "verified"
    };

    let mut auto_accepted_note: Option<String> = None;
    let queued_message = if is_research {
        Some((
            format_research_queue_message(run_id, &summary, wt_dir, in_place),
            "research_done",
        ))
    } else if !passed {
        Some((
            format_failure_queue_message(run_id, &summary, is_edit),
            "run_failed",
        ))
    } else if summary.outcome == "verified" {
        let checks_path = wt_dir.join(format!("{run_id}.checks.json"));
        let checks = crate::replay::read_checks_detailed(&checks_path)
            .map_err(|e| format!("run {run_id}: {}: {e}", checks_path.display()))?;
        if checks.recorded
            && crate::replay::card_for_run(false, "verified", checks.recorded, &checks.flags)
                != "clean"
        {
            let cleared = if !in_place {
                let existing_verdict = crate::queue_actions::read_verdict(&surface.root, run_id)?;
                if matches!(
                    existing_verdict,
                    Some(crate::cli::ReviewVerdict::Accepted | crate::cli::ReviewVerdict::Fixed)
                ) {
                    true
                } else if existing_verdict.is_none()
                    && crate::queue_actions::read_hold(&surface.root, run_id)?.is_none()
                {
                    let is_auto_mode =
                        surface.session.permission_mode() == crate::config::PermissionMode::Auto;
                    let allowed = crate::config::load_effective_auto_accept_flags_with_origin(
                        &surface.root,
                        Some(is_auto_mode),
                    )?;
                    if let Some(matched) = crate::review_checks::match_auto_accept_flags(
                        &checks.flags,
                        checks.model_review.as_ref(),
                        &allowed.flags,
                    ) {
                        let note = matched.verdict_note_for_origin(&checks.flags, allowed.origin);
                        let now = now_unix_secs()?;
                        crate::queue_actions::record_auto_accept_verdict(
                            &surface.root,
                            run_id,
                            &note,
                            now,
                        )?;
                        auto_accepted_note = Some(note);
                        true
                    } else {
                        false
                    }
                } else {
                    false
                }
            } else {
                false
            };
            if cleared {
                None
            } else {
                Some((
                    format_flagged_queue_message(run_id, &checks.flags),
                    "review_flagged",
                ))
            }
        } else {
            None
        }
    } else {
        None
    };

    surface
        .session
        .record_decision(run_id, "finished", Some(&notice), None)
        .map_err(|e| {
            format!(
                "run {run_id}: failed to record session entry for {}: {e}",
                summary_path.display()
            )
        })?;

    if let Some(ref note) = auto_accepted_note {
        surface
            .session
            .record_decision(run_id, "auto_accept", Some(note), None)
            .map_err(|e| {
                format!(
                    "run {run_id}: failed to record auto-accept session entry for {}: {e}",
                    summary_path.display()
                )
            })?;
    }

    if let Some((msg, event_kind)) = queued_message {
        surface
            .session
            .queue_harness_event(request, &msg, Some(event_kind))
            .map_err(|e| {
                format!(
                    "run {run_id}: failed to queue agent message for {}: {e}",
                    summary_path.display()
                )
            })?;
    }

    let ts = now_unix_secs().map_err(|e| {
        format!(
            "run {run_id}: failed to write {}: {e}",
            marker_path.display()
        )
    })?;
    let marker = ReportedMarker {
        outcome: &summary.outcome,
        ts,
    };
    write_marker_atomic(run_id, &marker_path, &marker)
}

pub fn report_finished_runs(surface: &Surface) -> Result<(), String> {
    let wt_dir = surface.root.join(".wt");
    report_finished_runs_impl(surface, &wt_dir, false)
}

pub fn report_finished_runs_in(surface: &Surface, records_dir: &Path) -> Result<(), String> {
    report_finished_runs_impl(surface, records_dir, true)
}

fn report_finished_runs_impl(
    surface: &Surface,
    records_dir: &Path,
    in_place: bool,
) -> Result<(), String> {
    let (index, errors) = crate::requests::load_start_runs_cached(records_dir)?;
    report_finished_runs_from_index(surface, records_dir, in_place, &index, errors)
}

#[cfg(test)]
fn report_finished_runs_with_metrics(
    surface: &Surface,
    records_dir: &Path,
    in_place: bool,
    metrics: &mut crate::requests::PollMetrics,
) -> Result<(), String> {
    let (index, errors) =
        crate::requests::load_start_runs_cached_with_metrics(records_dir, metrics)?;
    report_finished_runs_from_index(surface, records_dir, in_place, &index, errors)
}

fn report_finished_runs_from_index(
    surface: &Surface,
    records_dir: &Path,
    in_place: bool,
    index: &crate::requests::StartIndex,
    mut errors: Vec<String>,
) -> Result<(), String> {
    let mut candidates: Vec<(u64, &str, &str, bool, bool)> = Vec::new();

    for info in &index.runs {
        if info.surface.as_deref() == Some(surface.surface_id.as_str()) {
            if let Some(request) = info.request.as_deref().filter(|s| !s.trim().is_empty()) {
                candidates.push((
                    info.started_at,
                    info.id.as_str(),
                    request,
                    info.is_research,
                    info.is_edit,
                ));
            }
        }
    }

    candidates.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(b.1)));

    for (_, run_id, request, is_research, is_edit) in candidates {
        if let Err(e) = report_single_run(
            surface,
            records_dir,
            run_id,
            request,
            is_research,
            is_edit,
            in_place,
        ) {
            errors.push(e);
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

#[cfg(test)]
mod tests {
    use super::report_finished_runs_with_metrics;
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, SystemTime};

    use crate::requests::{PollMetrics, RealPublisher, RequestsState};
    use crate::serve::{OpenCodes, Surface};
    use crate::session::{EntryBody, PromptRunner, Session};

    struct NoopRunner;

    impl PromptRunner for NoopRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            Ok(())
        }
    }

    #[test]
    fn report_finished_runs_reuses_cached_start_index() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let wt_dir = tmp.path().join(".wt");
        std::fs::create_dir_all(&wt_dir).expect("mkdir .wt");
        let start = serde_json::json!({
            "id": "CACHED1",
            "request": "req-cached",
            "surface": "s00000000000000cc",
            "base": "main",
            "started_at": 100
        });
        std::fs::write(
            wt_dir.join("CACHED1.start.json"),
            serde_json::to_string_pretty(&start).unwrap() + "\n",
        )
        .unwrap();
        let aged = SystemTime::now() - Duration::from_secs(10);
        std::fs::File::open(&wt_dir)
            .expect("open .wt")
            .set_modified(aged)
            .expect("age .wt mtime");

        let surface = Surface {
            surface_id: "s00000000000000cc".to_string(),
            surface_name: "test".to_string(),
            root: tmp.path().to_path_buf(),
            repo: "test".to_string(),
            session: Session::start(Box::new(NoopRunner), "test-model".to_string()),
            session_id: "sess-cached-test".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().expect("runtime"),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(tmp.path())),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: std::sync::atomic::AtomicBool::new(false),
        };

        let mut m1 = PollMetrics::default();
        report_finished_runs_with_metrics(&surface, &wt_dir, false, &mut m1).expect("first call");
        assert_eq!(m1.start_dir_scans, 1);

        let mut m2 = PollMetrics::default();
        report_finished_runs_with_metrics(&surface, &wt_dir, false, &mut m2).expect("second call");
        assert_eq!(m2.start_dir_scans, 0);
        assert_eq!(m2.start_file_parses, 0);
    }

    #[test]
    fn report_finished_runs_auto_accepts_advisory_flags_without_queuing_review_flagged() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path();
        std::fs::write(
            root.join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = [\"advisory\"]\n",
        )
        .unwrap();
        let wt_dir = root.join(".wt");
        std::fs::create_dir_all(&wt_dir).expect("mkdir .wt");

        let write_run = |id: &str, req: &str, flags: Vec<&str>| {
            std::fs::write(
                wt_dir.join(format!("{id}.start.json")),
                serde_json::to_string_pretty(&serde_json::json!({
                    "id": id,
                    "request": req,
                    "surface": "s00000000000000cd",
                    "base": "main",
                    "started_at": 100
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
            std::fs::write(
                wt_dir.join(format!("{id}.json")),
                serde_json::to_string_pretty(&serde_json::json!({
                    "id": id,
                    "outcome": "verified",
                    "turns": 3,
                    "cost_usd": 0.1,
                    "seconds": 30,
                    "final_message": "done"
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
            std::fs::write(
                wt_dir.join(format!("{id}.checks.json")),
                serde_json::to_string_pretty(&serde_json::json!({
                    "flags": flags,
                    "fallbacks": []
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
        };

        write_run(
            "ADVRUN",
            "req-adv",
            vec!["refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"],
        );
        write_run(
            "HARDRUN",
            "req-hard",
            vec!["1 read(s) outside the repository: see == reads outside the repository"],
        );

        let surface = Surface {
            surface_id: "s00000000000000cd".to_string(),
            surface_name: "test".to_string(),
            root: root.to_path_buf(),
            repo: "test".to_string(),
            session: Session::start(Box::new(NoopRunner), "test-model".to_string()),
            session_id: "sess-auto-accept-test".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().expect("runtime"),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(root)),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: std::sync::atomic::AtomicBool::new(false),
        };

        super::report_finished_runs(&surface).expect("report_finished_runs");

        assert_eq!(
            crate::queue_actions::read_verdict(root, "ADVRUN").expect("read adv verdict"),
            Some(crate::cli::ReviewVerdict::Accepted)
        );
        assert_eq!(
            crate::queue_actions::read_verdict(root, "HARDRUN").expect("read hard verdict"),
            None
        );

        let entries = surface.session.entries_after(0, Duration::ZERO);
        let has_auto_accept = entries.iter().any(|e| {
            matches!(
                &e.body,
                EntryBody::Decision { run, action, note: Some(n) }
                    if run == "ADVRUN"
                        && action == "auto_accept"
                        && n.starts_with("auto-accepted via [surface] auto_accept_flags:")
            )
        });
        assert!(has_auto_accept, "expected auto_accept decision entry");
    }

    #[test]
    fn report_finished_runs_auto_mode_defaults_advisory_holds_hard_flags_and_respects_opt_out() {
        let make_surface = |root: &std::path::Path,
                            surface_id: &str,
                            mode: crate::config::PermissionMode| {
            let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
            session.set_permission_mode(mode);
            Surface {
                surface_id: surface_id.to_string(),
                surface_name: "test".to_string(),
                root: root.to_path_buf(),
                repo: "test".to_string(),
                session,
                session_id: format!("sess-{surface_id}"),
                started_at: 1_700_000_000,
                runtime: crate::surface_version::SurfaceRuntimeInfo::current().expect("runtime"),
                days: 14,
                token: "tok".to_string(),
                message_credential: "cred".to_string(),
                open_codes: OpenCodes::new(),
                requests: Arc::new(RequestsState::new()),
                publisher: Arc::new(RealPublisher),
                mcp: Arc::new(crate::mcp::McpManager::empty_in(root)),
                reconcile_lock: Mutex::new(()),
                reconcile_requested: std::sync::atomic::AtomicBool::new(false),
            }
        };

        let write_run = |wt_dir: &std::path::Path,
                         surface_id: &str,
                         id: &str,
                         req: &str,
                         checks_payload: serde_json::Value| {
            std::fs::write(
                wt_dir.join(format!("{id}.start.json")),
                serde_json::to_string_pretty(&serde_json::json!({
                    "id": id,
                    "request": req,
                    "surface": surface_id,
                    "base": "main",
                    "started_at": 100
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
            std::fs::write(
                wt_dir.join(format!("{id}.json")),
                serde_json::to_string_pretty(&serde_json::json!({
                    "id": id,
                    "outcome": "verified",
                    "turns": 3,
                    "cost_usd": 0.1,
                    "seconds": 30,
                    "final_message": "done"
                }))
                .unwrap()
                    + "\n",
            )
            .unwrap();
            std::fs::write(
                wt_dir.join(format!("{id}.checks.json")),
                serde_json::to_string_pretty(&checks_payload).unwrap() + "\n",
            )
            .unwrap();
        };

        let auto_tmp = tempfile::tempdir().expect("tempdir");
        let auto_root = auto_tmp.path();
        std::fs::write(
            auto_root.join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .unwrap();
        let auto_wt = auto_root.join(".wt");
        std::fs::create_dir_all(&auto_wt).unwrap();
        let auto_sid = "s00000000000000d1";
        write_run(
            &auto_wt,
            auto_sid,
            "AUTOADV1",
            "req-auto-adv1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts",
                    "fallbacks added: 1 (src/lib.rs:10)"
                ],
                "fallbacks": []
            }),
        );
        write_run(
            &auto_wt,
            auto_sid,
            "AUTOADV2",
            "req-auto-adv2",
            serde_json::json!({
                "flags": [
                    "model review (1 concern): [medium] src/lib.rs:5 edge case"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "src/lib.rs",
                            "line": 5,
                            "severity": "medium",
                            "text": "edge case"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );
        write_run(
            &auto_wt,
            auto_sid,
            "AUTOHIGH",
            "req-auto-high",
            serde_json::json!({
                "flags": [
                    "model review (1 concern): [high] src/lib.rs:9 critical bug"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "src/lib.rs",
                            "line": 9,
                            "severity": "high",
                            "text": "critical bug"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );
        write_run(
            &auto_wt,
            auto_sid,
            "AUTOHARD",
            "req-auto-hard",
            serde_json::json!({
                "flags": [
                    "1 read(s) outside the repository: see == reads outside the repository"
                ],
                "fallbacks": []
            }),
        );

        let auto_surface = make_surface(auto_root, auto_sid, crate::config::PermissionMode::Auto);
        super::report_finished_runs(&auto_surface).expect("report_finished_runs auto");

        for run_id in ["AUTOADV1", "AUTOADV2"] {
            assert_eq!(
                crate::queue_actions::read_verdict(auto_root, run_id).expect("read verdict"),
                Some(crate::cli::ReviewVerdict::Accepted)
            );
            let raw = std::fs::read_to_string(auto_wt.join(format!("{run_id}.verdict.json")))
                .expect("read verdict file");
            let val: serde_json::Value = serde_json::from_str(&raw).expect("parse verdict");
            let notes = val["notes"].as_str().expect("string notes");
            assert!(
                notes.starts_with("auto-accepted in Auto mode (advisory):"),
                "unexpected audit note for {run_id}: {notes}"
            );
        }
        assert_eq!(
            crate::queue_actions::read_verdict(auto_root, "AUTOHIGH").expect("read high verdict"),
            None
        );
        assert_eq!(
            crate::queue_actions::read_verdict(auto_root, "AUTOHARD").expect("read hard verdict"),
            None
        );
        let auto_entries = auto_surface.session.entries_after(0, Duration::ZERO);
        assert!(auto_entries.iter().any(|e| {
            matches!(
                &e.body,
                EntryBody::Decision { run, action, note: Some(n) }
                    if run == "AUTOADV1"
                        && action == "auto_accept"
                        && n.starts_with("auto-accepted in Auto mode (advisory):")
            )
        }));

        let opt_out_tmp = tempfile::tempdir().expect("tempdir");
        let opt_out_root = opt_out_tmp.path();
        std::fs::write(
            opt_out_root.join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = []\n",
        )
        .unwrap();
        let opt_out_wt = opt_out_root.join(".wt");
        std::fs::create_dir_all(&opt_out_wt).unwrap();
        let opt_out_sid = "s00000000000000d2";
        write_run(
            &opt_out_wt,
            opt_out_sid,
            "OPTOUT1",
            "req-opt-out",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );
        let opt_out_surface = make_surface(
            opt_out_root,
            opt_out_sid,
            crate::config::PermissionMode::Auto,
        );
        super::report_finished_runs(&opt_out_surface).expect("report_finished_runs opt out");
        assert_eq!(
            crate::queue_actions::read_verdict(opt_out_root, "OPTOUT1").expect("opt out verdict"),
            None
        );

        let ask_tmp = tempfile::tempdir().expect("tempdir");
        let ask_root = ask_tmp.path();
        std::fs::write(ask_root.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();
        let ask_wt = ask_root.join(".wt");
        std::fs::create_dir_all(&ask_wt).unwrap();
        let ask_sid = "s00000000000000d3";
        write_run(
            &ask_wt,
            ask_sid,
            "ASKADV1",
            "req-ask-adv",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );
        let ask_surface = make_surface(ask_root, ask_sid, crate::config::PermissionMode::Ask);
        super::report_finished_runs(&ask_surface).expect("report_finished_runs ask");
        assert_eq!(
            crate::queue_actions::read_verdict(ask_root, "ASKADV1").expect("ask verdict"),
            None
        );
    }
}
