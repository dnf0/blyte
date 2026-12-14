use std::collections::{BTreeMap, HashMap};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use serde::Serialize;

use crate::dashboard::{collect_jobs, CommitRecord, Job, Sources};

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Replay {
    pub exported_at: u64,
    pub window_days: u64,
    pub skipped: Vec<Skipped>,
    pub runs: Vec<Run>,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Skipped {
    pub key: String,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Run {
    pub key: String,
    pub id: String,
    pub repo: String,
    pub research: bool,
    pub title: String,
    pub task: String,
    pub plan_file: Option<String>,
    pub plan_task: Option<String>,
    pub request: Option<String>,
    pub started_at: u64,
    pub finished_at: u64,
    pub outcome: String,
    pub final_message: Option<String>,
    pub turns: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate_attempts: Option<u32>,
    pub cost_usd: Option<f64>,
    pub commits: Vec<CommitRecord>,
    pub changed_files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub insertions: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deletions: Option<u64>,
    pub group: Option<String>,
    pub checks_recorded: bool,
    pub flags: Vec<String>,
    pub card: String,
    pub verdict: Option<String>,
    pub verdict_notes: Option<String>,
    pub verdict_ts: Option<u64>,
    pub report: Option<String>,
}

fn file_group(file: &str) -> String {
    let parts: Vec<&str> = file.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 3 && parts[0] == "crates" {
        format!("crates/{}", parts[1])
    } else if parts.len() >= 2 {
        parts[0].to_string()
    } else {
        ".".to_string()
    }
}

pub fn group_of(changed_files: &[String]) -> Option<String> {
    if changed_files.is_empty() {
        return None;
    }
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for file in changed_files {
        *counts.entry(file_group(file)).or_insert(0) += 1;
    }
    let mut best: Option<(String, usize)> = None;
    for (group, count) in counts {
        let replace = match &best {
            None => true,
            Some((_, best_count)) => count > *best_count,
        };
        if replace {
            best = Some((group, count));
        }
    }
    best.map(|(group, _)| group)
}

pub fn card_of(outcome: &str, checks_recorded: bool, flags: &[String]) -> &'static str {
    if outcome == "verified" && checks_recorded && flags.is_empty() {
        "clean"
    } else {
        "exception"
    }
}

pub fn card_for_run(
    research: bool,
    outcome: &str,
    checks_recorded: bool,
    flags: &[String],
) -> &'static str {
    if research {
        "research"
    } else {
        card_of(outcome, checks_recorded, flags)
    }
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

const REPLAY_FILE_CACHE_MAX_ENTRIES: usize = 4096;
const REPLAY_REPORT_CACHE_MAX_ENTRIES: usize = 1024;

#[derive(Clone)]
struct CachedSummary {
    stamp: FileStamp,
    fields: DispatchSummaryFields,
}

#[derive(Clone)]
struct CachedChecks {
    stamp: FileStamp,
    data: ChecksData,
}

#[derive(Clone)]
struct CachedReport {
    stamp: FileStamp,
    content: String,
}

static SUMMARY_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedSummary>>> = OnceLock::new();
static CHECKS_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedChecks>>> = OnceLock::new();
static REPORT_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedReport>>> = OnceLock::new();

fn summary_cache() -> &'static Mutex<HashMap<PathBuf, CachedSummary>> {
    SUMMARY_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn checks_cache() -> &'static Mutex<HashMap<PathBuf, CachedChecks>> {
    CHECKS_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn report_cache() -> &'static Mutex<HashMap<PathBuf, CachedReport>> {
    REPORT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[derive(Clone)]
struct DispatchSummaryFields {
    outcome: String,
    seconds: u64,
    final_message: Option<String>,
    model: Option<String>,
    gate_attempts: Option<u32>,
    insertions: Option<u64>,
    deletions: Option<u64>,
}

enum SummaryReadError {
    Missing,
    Unreadable(String),
}

fn parse_seconds(val: &serde_json::Value) -> Result<u64, String> {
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

fn read_summary_with_cache(
    cache: &Mutex<HashMap<PathBuf, CachedSummary>>,
    path: &Path,
    mut on_parse: impl FnMut(),
) -> Result<DispatchSummaryFields, SummaryReadError> {
    let stamp = file_stamp(path);
    if let Some(stamp) = stamp {
        if let Ok(guard) = cache.lock() {
            if let Some(entry) = guard.get(path) {
                if entry.stamp == stamp {
                    return Ok(entry.fields.clone());
                }
            }
        }
    }
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Err(SummaryReadError::Missing),
        Err(e) => return Err(SummaryReadError::Unreadable(e.to_string())),
    };
    on_parse();
    let val: serde_json::Value =
        serde_json::from_str(&raw).map_err(|e| SummaryReadError::Unreadable(e.to_string()))?;
    let outcome = match val.get("outcome").and_then(|v| v.as_str()) {
        Some(s) if !s.is_empty() => s.to_string(),
        Some(_) => return Err(SummaryReadError::Unreadable("empty outcome".to_string())),
        None => return Err(SummaryReadError::Unreadable("missing outcome".to_string())),
    };
    let seconds = parse_seconds(&val).map_err(SummaryReadError::Unreadable)?;
    let final_message = match val.get("final_message") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(SummaryReadError::Unreadable(
                "final_message is not a string".to_string(),
            ));
        }
    };
    let model = val
        .get("model")
        .or_else(|| val.get("model_id"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from);
    let gate_attempts = val
        .get("gate_attempts")
        .and_then(|v| v.as_u64())
        .and_then(|n| u32::try_from(n).ok());
    let insertions = val.get("insertions").and_then(|v| v.as_u64());
    let deletions = val.get("deletions").and_then(|v| v.as_u64());
    let fields = DispatchSummaryFields {
        outcome,
        seconds,
        final_message,
        model,
        gate_attempts,
        insertions,
        deletions,
    };
    if let Some(stamp) = stamp {
        if let Ok(mut guard) = cache.lock() {
            if guard.len() >= REPLAY_FILE_CACHE_MAX_ENTRIES && !guard.contains_key(path) {
                guard.clear();
            }
            guard.insert(
                path.to_path_buf(),
                CachedSummary {
                    stamp,
                    fields: fields.clone(),
                },
            );
        }
    }
    Ok(fields)
}

fn read_summary(path: &Path) -> Result<DispatchSummaryFields, SummaryReadError> {
    read_summary_with_cache(summary_cache(), path, || {})
}

#[derive(Debug, Clone, Default)]
pub(crate) struct ChecksData {
    pub(crate) recorded: bool,
    pub(crate) flags: Vec<String>,
    pub(crate) model_review: Option<crate::model_review::ModelReviewResult>,
}

pub(crate) fn read_checks_detailed(path: &Path) -> Result<ChecksData, String> {
    let stamp = file_stamp(path);
    if let Some(stamp) = stamp {
        if let Ok(guard) = checks_cache().lock() {
            if let Some(entry) = guard.get(path) {
                if entry.stamp == stamp {
                    return Ok(entry.data.clone());
                }
            }
        }
    }
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(ChecksData::default()),
        Err(e) => return Err(e.to_string()),
    };
    let val: serde_json::Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let Some(arr) = val.get("flags").and_then(|v| v.as_array()) else {
        return Err("missing flags array".to_string());
    };
    let mut flags = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err("flags entry is not a string".to_string());
        };
        flags.push(s.to_string());
    }
    let model_review = match crate::queue_actions::parse_stored_model_review(path, &val) {
        Ok(Some(mr)) => {
            if let Some(flag) = mr.flag() {
                if !flags.iter().any(|f| f.starts_with("model review")) {
                    flags.push(flag);
                }
            }
            Some(mr)
        }
        Ok(None) => None,
        Err(e) => {
            flags.push(format!("model review unreadable: {e}"));
            None
        }
    };
    let data = ChecksData {
        recorded: true,
        flags,
        model_review,
    };
    if let Some(stamp) = stamp {
        if let Ok(mut guard) = checks_cache().lock() {
            if guard.len() >= REPLAY_FILE_CACHE_MAX_ENTRIES && !guard.contains_key(path) {
                guard.clear();
            }
            guard.insert(
                path.to_path_buf(),
                CachedChecks {
                    stamp,
                    data: data.clone(),
                },
            );
        }
    }
    Ok(data)
}

pub(crate) fn read_checks(path: &Path) -> Result<(bool, Vec<String>), String> {
    let checks = read_checks_detailed(path)?;
    Ok((checks.recorded, checks.flags))
}

fn read_report(path: &Path) -> Result<Option<String>, String> {
    let stamp = file_stamp(path);
    if let Some(stamp) = stamp {
        if let Ok(guard) = report_cache().lock() {
            if let Some(entry) = guard.get(path) {
                if entry.stamp == stamp {
                    return Ok(Some(entry.content.clone()));
                }
            }
        }
    }
    match std::fs::read_to_string(path) {
        Ok(content) => {
            if let Some(stamp) = stamp {
                if let Ok(mut guard) = report_cache().lock() {
                    if guard.len() >= REPLAY_REPORT_CACHE_MAX_ENTRIES && !guard.contains_key(path) {
                        guard.clear();
                    }
                    guard.insert(
                        path.to_path_buf(),
                        CachedReport {
                            stamp,
                            content: content.clone(),
                        },
                    );
                }
            }
            Ok(Some(content))
        }
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn classify_jobs(
    jobs: Vec<Job>,
    now: u64,
    days: u64,
) -> (Vec<Job>, Vec<Run>, Vec<Skipped>) {
    let cutoff = now.saturating_sub(days.saturating_mul(86_400));

    let mut running = Vec::new();
    let mut runs = Vec::new();
    let mut skipped = Vec::new();

    for job in jobs {
        if job.started_at.is_some_and(|s| s < cutoff) {
            continue;
        }

        if job.status == "running" {
            running.push(job);
            continue;
        }

        let Some(root) = job.root else {
            skipped.push(Skipped {
                key: job.key,
                reason: "no root".to_string(),
            });
            continue;
        };

        let Some(started_at) = job.started_at else {
            skipped.push(Skipped {
                key: job.key,
                reason: "no start time".to_string(),
            });
            continue;
        };

        let summary_path = root.join(".wt").join(format!("{}.json", job.id));
        let summary = match read_summary(&summary_path) {
            Ok(s) => s,
            Err(SummaryReadError::Missing) => {
                skipped.push(Skipped {
                    key: job.key,
                    reason: "no summary file".to_string(),
                });
                continue;
            }
            Err(SummaryReadError::Unreadable(err)) => {
                skipped.push(Skipped {
                    key: job.key,
                    reason: format!("summary unreadable: {err}"),
                });
                continue;
            }
        };

        let Some(finished_at) = started_at.checked_add(summary.seconds) else {
            skipped.push(Skipped {
                key: job.key,
                reason: "summary unreadable: finished_at overflow".to_string(),
            });
            continue;
        };

        let checks_path = root.join(".wt").join(format!("{}.checks.json", job.id));
        let (checks_recorded, flags) = match read_checks(&checks_path) {
            Ok(c) => c,
            Err(err) => {
                skipped.push(Skipped {
                    key: job.key,
                    reason: format!("checks unreadable: {err}"),
                });
                continue;
            }
        };

        let report = if job.research {
            let report_path = root.join(".wt").join(format!("{}.report.md", job.id));
            match read_report(&report_path) {
                Ok(r) => r,
                Err(err) => {
                    skipped.push(Skipped {
                        key: job.key,
                        reason: format!("report unreadable: {err}"),
                    });
                    continue;
                }
            }
        } else {
            None
        };

        let group = group_of(&job.changed_files);
        let card =
            card_for_run(job.research, &summary.outcome, checks_recorded, &flags).to_string();
        let model = job.model.or(summary.model);
        let gate_attempts = summary.gate_attempts.or_else(|| {
            (job.gate_attempts > 0)
                .then(|| u32::try_from(job.gate_attempts).ok())
                .flatten()
        });
        let insertions = summary.insertions.or(job.insertions);
        let deletions = summary.deletions.or(job.deletions);

        runs.push(Run {
            key: job.key,
            id: job.id,
            repo: job.repo,
            research: job.research,
            title: job.title,
            task: job.task,
            plan_file: job.plan_file,
            plan_task: job.plan_task,
            request: job.request,
            started_at,
            finished_at,
            outcome: summary.outcome,
            final_message: summary.final_message,
            turns: job.turns,
            model,
            gate_attempts,
            cost_usd: job.cost_usd,
            commits: job.commits,
            changed_files: job.changed_files,
            insertions,
            deletions,
            group,
            checks_recorded,
            flags,
            card,
            verdict: job.verdict,
            verdict_notes: job.verdict_notes,
            verdict_ts: job.verdict_ts,
            report,
        });
    }

    (running, runs, skipped)
}

pub fn collect(src: &Sources, now: u64, days: u64) -> Replay {
    let mut windowed = src.clone();
    windowed.hours = days.saturating_mul(24);
    let jobs = collect_jobs(&windowed, now);

    let (running, mut runs, mut skipped) = classify_jobs(jobs, now, days);
    for job in running {
        skipped.push(Skipped {
            key: job.key,
            reason: "still running".to_string(),
        });
    }

    runs.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.key.cmp(&b.key))
    });
    skipped.sort_by(|a, b| a.key.cmp(&b.key));

    Replay {
        exported_at: now,
        window_days: days,
        skipped,
        runs,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn read_summary_caches_by_stamp_and_invalidates_on_change() {
        let tmp = tempfile::tempdir().unwrap();
        let summary_path = tmp.path().join("R1.json");
        std::fs::write(
            &summary_path,
            r#"{"outcome":"verified","seconds":12,"final_message":"first"}"#,
        )
        .unwrap();

        let cache = Mutex::new(HashMap::new());
        let mut parses = 0usize;

        let first = read_summary_with_cache(&cache, &summary_path, || parses += 1)
            .ok()
            .expect("first summary read");
        assert_eq!(parses, 1);
        assert_eq!(first.outcome, "verified");
        assert_eq!(first.seconds, 12);
        assert_eq!(first.final_message.as_deref(), Some("first"));

        let second = read_summary_with_cache(&cache, &summary_path, || parses += 1)
            .ok()
            .expect("cached summary read");
        assert_eq!(parses, 1);
        assert_eq!(second.final_message.as_deref(), Some("first"));

        std::fs::write(
            &summary_path,
            r#"{"outcome":"failed","seconds":45,"final_message":"updated message"}"#,
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&summary_path)
            .unwrap()
            .set_modified(SystemTime::now() + Duration::from_secs(5))
            .unwrap();

        let third = read_summary_with_cache(&cache, &summary_path, || parses += 1)
            .ok()
            .expect("invalidated summary read");
        assert_eq!(parses, 2);
        assert_eq!(third.outcome, "failed");
        assert_eq!(third.seconds, 45);
        assert_eq!(third.final_message.as_deref(), Some("updated message"));
    }
}
