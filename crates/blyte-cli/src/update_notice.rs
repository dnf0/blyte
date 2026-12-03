use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::{registry, update};

const DAY_SECS: u64 = 86_400;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cache {
    pub checked_at: u64,
    pub tag: Option<String>,
    pub summary: Option<String>,
    pub error: Option<String>,
}

pub fn summarize(body: &str) -> String {
    let bullets: Vec<String> = body
        .lines()
        .filter_map(|l| l.trim().strip_prefix("- "))
        .map(|b| b.replace("**", ""))
        .collect();
    if bullets.is_empty() {
        return String::new();
    }
    let joined = bullets.join("; ");
    if joined.len() > 200 {
        let mut end = 200;
        while !joined.is_char_boundary(end) {
            end -= 1;
        }
        format!("{}…", &joined[..end])
    } else {
        joined
    }
}

pub fn notice_line(current: &str, tag: &str, summary: &str) -> Option<String> {
    let current_ver = update::parse_version(current)?;
    let tag_ver = update::parse_version(tag)?;
    if tag_ver <= current_ver {
        return None;
    }
    let ver = tag.trim().strip_prefix('v').unwrap_or(tag.trim());
    if summary.is_empty() {
        Some(format!(
            "blyte: {ver} is out (you have {current}). Run `blyte update`."
        ))
    } else {
        Some(format!(
            "blyte: {ver} is out (you have {current}): {summary}. Run `blyte update`."
        ))
    }
}

pub fn check(
    state_dir: &Path,
    current: &str,
    now: u64,
    fetch: impl FnOnce() -> Result<(String, String), String>,
) -> Vec<String> {
    let path = state_dir.join("latest-release.json");
    let cached: Option<Cache> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    if let Some(c) = &cached {
        if now.saturating_sub(c.checked_at) < DAY_SECS {
            let mut lines = Vec::new();
            if let Some(tag) = c.tag.as_deref() {
                let summary = c.summary.as_deref().unwrap_or("");
                if let Some(line) = notice_line(current, tag, summary) {
                    lines.push(line);
                }
            }
            return lines;
        }
    }

    let prev_tag = cached.as_ref().and_then(|c| c.tag.clone());
    let prev_summary = cached.as_ref().and_then(|c| c.summary.clone());

    let fetched = fetch().and_then(|(tag, body)| {
        if update::parse_version(&tag).is_none() {
            Err(format!("unexpected tag {tag}"))
        } else {
            Ok((tag, body))
        }
    });

    let mut lines = Vec::new();
    let new_cache = match fetched {
        Ok((tag, body)) => {
            let summary = summarize(&body);
            if let Some(line) = notice_line(current, &tag, &summary) {
                lines.push(line);
            }
            Cache {
                checked_at: now,
                tag: Some(tag),
                summary: Some(summary),
                error: None,
            }
        }
        Err(e) => {
            lines.push(format!("blyte: could not check for a newer release: {e}"));
            if let Some(tag) = prev_tag.as_deref() {
                let summary = prev_summary.as_deref().unwrap_or("");
                if let Some(line) = notice_line(current, tag, summary) {
                    lines.push(line);
                }
            }
            Cache {
                checked_at: now,
                tag: prev_tag,
                summary: prev_summary,
                error: Some(e),
            }
        }
    };

    if let Err(e) = write_cache(state_dir, &path, &new_cache) {
        lines.push(format!(
            "blyte: could not save the release check to {}: {e}",
            path.display()
        ));
    }

    lines
}

static CACHE_TMP_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

pub const REFRESH_ENV: &str = "BLYTE_REFRESH_UPDATE_CACHE";

fn write_cache(state_dir: &Path, path: &Path, cache: &Cache) -> std::io::Result<()> {
    std::fs::create_dir_all(state_dir)?;
    let json = serde_json::to_string(cache).map_err(std::io::Error::other)?;
    let pid = std::process::id();
    let seq = CACHE_TMP_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp_path = state_dir.join(format!("latest-release.json.tmp.{pid}.{seq}"));
    std::fs::write(&tmp_path, json)?;
    if let Err(e) = std::fs::rename(&tmp_path, path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(e);
    }
    Ok(())
}

pub fn check_cached(state_dir: &Path, current: &str, now: u64) -> (Vec<String>, bool) {
    let path = state_dir.join("latest-release.json");
    let cached: Option<Cache> = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());

    let mut lines = Vec::new();
    let mut needs_refresh = true;
    if let Some(c) = &cached {
        if let Some(tag) = c.tag.as_deref() {
            let summary = c.summary.as_deref().unwrap_or("");
            if let Some(line) = notice_line(current, tag, summary) {
                lines.push(line);
            }
        }
        if now.saturating_sub(c.checked_at) < DAY_SECS {
            needs_refresh = false;
        }
    }
    (lines, needs_refresh)
}

pub fn check_nonblocking(
    state_dir: &Path,
    current: &str,
    now: u64,
    spawn_refresh: impl FnOnce(),
) -> Vec<String> {
    let (lines, needs_refresh) = check_cached(state_dir, current, now);
    if needs_refresh {
        spawn_refresh();
    }
    lines
}

pub fn spawn_background_refresh(state_dir: &Path) {
    let Ok(exe) = std::env::current_exe() else {
        return;
    };
    let mut cmd = std::process::Command::new(exe);
    cmd.env(REFRESH_ENV, "1")
        .env("BLYTE_STATE_DIR", state_dir)
        .env_remove(blyte_agent::shell::MODEL_SHELL_ENV)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let _ = cmd.spawn();
}

pub fn run_background_refresh() -> i32 {
    if std::env::var_os("BLYTE_NO_UPDATE_CHECK").is_some_and(|v| !v.is_empty()) {
        return 0;
    }
    let Some(state_dir) = registry::state_dir() else {
        return 0;
    };
    let Ok(Some(_lock)) =
        crate::clean::try_acquire_worktree_lock(&state_dir.join("latest-release.lock"))
    else {
        return 0;
    };
    let Ok(now) = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
    else {
        return 0;
    };
    let version = env!("CARGO_PKG_VERSION");
    let _ = check(&state_dir, version, now, || fetch_latest_release(version));
    0
}

pub fn print_notice() {
    if std::env::var_os("BLYTE_NO_UPDATE_CHECK").is_some_and(|v| !v.is_empty()) {
        return;
    }
    let Some(state_dir) = registry::state_dir() else {
        eprintln!(
            "blyte: could not check for a newer release: no state directory (set HOME or BLYTE_STATE_DIR)"
        );
        return;
    };
    let version = env!("CARGO_PKG_VERSION");
    let now = match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs(),
        Err(e) => {
            eprintln!("blyte: could not check for a newer release: system clock: {e}");
            return;
        }
    };
    let lines = check_nonblocking(&state_dir, version, now, || {
        spawn_background_refresh(&state_dir);
    });
    for line in lines {
        eprintln!("{line}");
    }
}

fn api_base() -> String {
    match std::env::var("BLYTE_UPDATE_API") {
        Ok(v) if !v.is_empty() => v.trim_end_matches('/').to_string(),
        _ => "https://api.github.com".to_string(),
    }
}

fn fetch_latest_release(version: &str) -> Result<(String, String), String> {
    let url = format!("{}/repos/{}/releases/latest", api_base(), update::REPO);
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(3))
        .build();
    let resp = match agent
        .get(&url)
        .set("User-Agent", &format!("blyte/{version}"))
        .set("Accept", "application/vnd.github+json")
        .call()
    {
        Ok(r) => r,
        Err(ureq::Error::Status(code, _)) => return Err(format!("HTTP {code}")),
        Err(ureq::Error::Transport(t)) => return Err(t.to_string()),
    };
    if resp.status() != 200 {
        return Err(format!("HTTP {}", resp.status()));
    }
    let json: serde_json::Value = resp.into_json().map_err(|e| e.to_string())?;
    let tag_name = json
        .get("tag_name")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing tag_name".to_string())?
        .to_string();
    let body = json
        .get("body")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    Ok((tag_name, body))
}
