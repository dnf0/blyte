use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt::Write as _;
use std::io::{BufRead, ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::serve::TOKEN_HEADER;
use crate::session::{Entry, EntryBody};
use crate::surface_dir::{list_records_for_root, pid_exists, Liveness};
use crate::surface_registry::{
    first_line, read_entries, remove_entry, report_unreadable, RegistryEntries, RegistryEntry,
    SurfaceState, UnreadableRecord,
};

const OPEN_CODE_TIMEOUT: Duration = Duration::from_secs(5);
const PEER_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_HEALTH_RESPONSE_BYTES: usize = 16 * 1024;
const ENTRIES_SUMMARY_CACHE_MAX: usize = 2048;
const RELOAD_WAIT_TIMEOUT: Duration = Duration::from_secs(20);
const RELOAD_POLL_INTERVAL: Duration = Duration::from_millis(100);
const STOP_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
const STOP_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_OPEN_CODE_RESPONSE_BYTES: usize = 64 * 1024;
const RUNS_WINDOW_DAYS: u64 = 14;
const PICKER_MAX_STOPPED: usize = 5;

type EntriesSummary = (Option<u64>, Option<String>);
type EntriesSummaryResult = Result<EntriesSummary, String>;

#[derive(Clone)]
struct CachedEntriesSummary {
    mtime: SystemTime,
    len: u64,
    summary: EntriesSummary,
}

fn entries_summary_cache() -> &'static Mutex<HashMap<PathBuf, CachedEntriesSummary>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedEntriesSummary>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn entries_summary_read_counts() -> &'static Mutex<HashMap<PathBuf, usize>> {
    static COUNTS: OnceLock<Mutex<HashMap<PathBuf, usize>>> = OnceLock::new();
    COUNTS.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn normalized_summary_path(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

#[cfg(test)]
fn record_entries_summary_read(path: &Path) {
    let key = normalized_summary_path(path);
    let mut counts = entries_summary_read_counts()
        .lock()
        .expect("entries summary read counts lock poisoned");
    *counts.entry(key).or_insert(0) += 1;
}

#[cfg(test)]
fn entries_summary_read_count_for(path: &Path) -> usize {
    let key = normalized_summary_path(path);
    entries_summary_read_counts()
        .lock()
        .expect("entries summary read counts lock poisoned")
        .get(&key)
        .copied()
        .unwrap_or(0)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct PeerEndpoint {
    pid: u32,
    port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum PeerHealth {
    Alive(String),
    NotRunning,
    Unknown,
}

fn probe_peer_health(port: u16, timeout: Duration) -> PeerHealth {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = match TcpStream::connect_timeout(&addr, timeout) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::ConnectionRefused => return PeerHealth::NotRunning,
        Err(_) => return PeerHealth::Unknown,
    };
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() || stream.set_write_timeout(Some(remaining)).is_err() {
        return PeerHealth::Unknown;
    }
    let req =
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return PeerHealth::Unknown;
    }
    let mut raw = Vec::new();
    let mut chunk = [0u8; 2048];
    loop {
        if raw.len() >= MAX_HEALTH_RESPONSE_BYTES {
            return PeerHealth::NotRunning;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return PeerHealth::Unknown;
        }
        let max_read = (MAX_HEALTH_RESPONSE_BYTES - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(_) => return PeerHealth::Unknown,
        }
    }
    let Ok(text) = std::str::from_utf8(&raw) else {
        return PeerHealth::NotRunning;
    };
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return PeerHealth::NotRunning;
    };
    let status_line = head.lines().next().unwrap_or("");
    if !(status_line.starts_with("HTTP/1.1 200") || status_line.starts_with("HTTP/1.0 200")) {
        return PeerHealth::NotRunning;
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(body) else {
        return PeerHealth::NotRunning;
    };
    match val.get("surface_id").and_then(|v| v.as_str()) {
        Some(surface_id) => PeerHealth::Alive(surface_id.to_string()),
        None => PeerHealth::NotRunning,
    }
}

fn peer_liveness(health: &PeerHealth, expected_id: &str) -> Liveness {
    match health {
        PeerHealth::Alive(actual_id) if actual_id == expected_id => Liveness::Running,
        PeerHealth::Alive(_) | PeerHealth::NotRunning => Liveness::NotRunning,
        PeerHealth::Unknown => Liveness::Unknown,
    }
}

fn probe_peers_concurrently_with<F>(
    peers: &[(u32, u16, &str)],
    self_id: Option<&str>,
    timeout: Duration,
    probe_fn: F,
) -> HashMap<PeerEndpoint, PeerHealth>
where
    F: Fn(u16, Duration) -> PeerHealth + Sync,
{
    let my_pid = std::process::id();
    let mut results: HashMap<PeerEndpoint, PeerHealth> = HashMap::with_capacity(peers.len());
    let mut seen: HashSet<PeerEndpoint> = HashSet::with_capacity(peers.len());
    let mut to_probe: Vec<PeerEndpoint> = Vec::new();

    if let Some(current_id) = self_id {
        for &(pid, port, id) in peers {
            if id == current_id && pid == my_pid && port != 0 {
                let endpoint = PeerEndpoint { pid, port };
                seen.insert(endpoint);
                results.insert(endpoint, PeerHealth::Alive(current_id.to_string()));
            }
        }
    }

    for &(pid, port, _id) in peers {
        let endpoint = PeerEndpoint { pid, port };
        if !seen.insert(endpoint) {
            continue;
        }
        if port == 0 || !pid_exists(pid) {
            results.insert(endpoint, PeerHealth::NotRunning);
            continue;
        }
        to_probe.push(endpoint);
    }

    if to_probe.len() == 1 {
        let endpoint = to_probe[0];
        results.insert(endpoint, probe_fn(endpoint.port, timeout));
        return results;
    }

    if !to_probe.is_empty() {
        let probe_ref = &probe_fn;
        let probed: Vec<(PeerEndpoint, PeerHealth)> = std::thread::scope(|scope| {
            let handles: Vec<_> = to_probe
                .into_iter()
                .map(|endpoint| {
                    let handle = scope.spawn(move || probe_ref(endpoint.port, timeout));
                    (endpoint, handle)
                })
                .collect();
            handles
                .into_iter()
                .map(|(endpoint, handle)| {
                    let health = handle.join().unwrap_or(PeerHealth::Unknown);
                    (endpoint, health)
                })
                .collect()
        });
        for (endpoint, health) in probed {
            results.insert(endpoint, health);
        }
    }

    results
}

fn probe_peers_concurrently(
    peers: &[(u32, u16, &str)],
    self_id: Option<&str>,
    timeout: Duration,
) -> HashMap<PeerEndpoint, PeerHealth> {
    probe_peers_concurrently_with(peers, self_id, timeout, probe_peer_health)
}

fn live_entries_parallel_with<F>(
    dir: &Path,
    self_id: Option<&str>,
    probe_fn: F,
) -> Result<RegistryEntries, String>
where
    F: Fn(u16, Duration) -> PeerHealth + Sync,
{
    let read = read_entries(dir)?;
    let peers: Vec<(u32, u16, &str)> = read
        .entries
        .iter()
        .map(|entry| (entry.pid, entry.port, entry.id.as_str()))
        .collect();
    let probed = probe_peers_concurrently_with(&peers, self_id, PEER_PROBE_TIMEOUT, probe_fn);

    let mut live = Vec::with_capacity(read.entries.len());
    for entry in read.entries {
        let endpoint = PeerEndpoint {
            pid: entry.pid,
            port: entry.port,
        };
        let liveness = probed
            .get(&endpoint)
            .map(|health| peer_liveness(health, &entry.id))
            .unwrap_or(Liveness::Unknown);
        match liveness {
            Liveness::Running | Liveness::Unknown => live.push(entry),
            Liveness::NotRunning => remove_entry(dir, &entry.id)?,
        }
    }
    Ok(RegistryEntries {
        entries: live,
        unreadable: read.unreadable,
    })
}

fn live_entries_parallel(dir: &Path, self_id: Option<&str>) -> Result<RegistryEntries, String> {
    live_entries_parallel_with(dir, self_id, probe_peer_health)
}

/// A stopped surface belonging to a folder.
///
/// `last_used` is in Unix seconds: the `ts` of the last complete entry in
/// `entries.jsonl`, or the record's `started_at` when that file is absent or
/// has no entries (a surface that was started and never used was last used
/// when it started).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StoppedSurface {
    pub id: String,
    pub name: String,
    pub last_used: u64,
    pub last_message: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct StoppedListing {
    pub surfaces: Vec<StoppedSurface>,
    pub unreadable: Vec<UnreadableRecord>,
}

fn scan_entries_summary_uncached(path: &Path) -> EntriesSummaryResult {
    #[cfg(test)]
    record_entries_summary_read(path);
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok((None, None)),
        Err(e) => return Err(e.to_string()),
    };

    let mut last_ts: Option<u64> = None;
    let mut last_user_text: Option<String> = None;
    let mut pos = 0usize;
    let mut line_no = 0usize;
    while pos < bytes.len() {
        line_no += 1;
        let start = pos;
        let end = match bytes[pos..].iter().position(|&b| b == b'\n') {
            Some(rel) => pos + rel + 1,
            None => bytes.len(),
        };
        let is_last_without_newline = end == bytes.len() && !bytes[start..end].ends_with(b"\n");
        let line_slice = &bytes[start..end];
        let parsed = std::str::from_utf8(line_slice)
            .map_err(|e| e.to_string())
            .and_then(|s| serde_json::from_str::<Entry>(s).map_err(|e| e.to_string()));
        match parsed {
            Ok(entry) => {
                last_ts = Some(entry.ts);
                if let EntryBody::UserMessage { text, source, .. } = entry.body {
                    if source.is_none() || source == Some(crate::session::MessageSource::Human) {
                        last_user_text = Some(text);
                    }
                }
            }
            Err(reason) => {
                if !is_last_without_newline {
                    return Err(format!("invalid entry at line {line_no}: {reason}"));
                }
            }
        }
        pos = end;
    }

    let last_message = last_user_text.and_then(|text| {
        let line = first_line(&text);
        if line.is_empty() {
            None
        } else {
            Some(line)
        }
    });

    Ok((last_ts, last_message))
}

fn scan_entries_summary(path: &Path) -> EntriesSummaryResult {
    let meta = match std::fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            if let Ok(mut cache) = entries_summary_cache().lock() {
                cache.remove(path);
            }
            return Ok((None, None));
        }
        Err(e) => {
            if let Ok(mut cache) = entries_summary_cache().lock() {
                cache.remove(path);
            }
            return Err(e.to_string());
        }
    };

    let stamp = meta.modified().ok().map(|mtime| (mtime, meta.len()));
    if let Some((mtime, len)) = stamp {
        if let Ok(cache) = entries_summary_cache().lock() {
            if let Some(cached) = cache.get(path) {
                if cached.mtime == mtime && cached.len == len {
                    return Ok(cached.summary.clone());
                }
            }
        }
    }

    let result = scan_entries_summary_uncached(path);
    match &result {
        Ok(summary) => {
            if let Some((mtime, len)) = stamp {
                if let Ok(mut cache) = entries_summary_cache().lock() {
                    if cache.len() >= ENTRIES_SUMMARY_CACHE_MAX && !cache.contains_key(path) {
                        cache.clear();
                    }
                    cache.insert(
                        path.to_path_buf(),
                        CachedEntriesSummary {
                            mtime,
                            len,
                            summary: summary.clone(),
                        },
                    );
                }
            }
        }
        Err(_) => {
            if let Ok(mut cache) = entries_summary_cache().lock() {
                cache.remove(path);
            }
        }
    }
    result
}

fn stopped_surfaces_for_root(root: &Path, state_dir: &Path) -> Result<StoppedListing, String> {
    let listing = list_records_for_root(root, Some(state_dir))?;
    let peers: Vec<(u32, u16, &str)> = listing
        .records
        .iter()
        .map(|located| {
            (
                located.record.pid,
                located.record.port,
                located.record.id.as_str(),
            )
        })
        .collect();
    let probed = probe_peers_concurrently(&peers, None, PEER_PROBE_TIMEOUT);

    let mut surfaces = Vec::new();
    let mut unreadable = listing.unreadable;
    for located in listing.records {
        let endpoint = PeerEndpoint {
            pid: located.record.pid,
            port: located.record.port,
        };
        let liveness = probed
            .get(&endpoint)
            .map(|health| peer_liveness(health, &located.record.id))
            .unwrap_or(Liveness::Unknown);
        if matches!(liveness, Liveness::Running | Liveness::Unknown) {
            continue;
        }
        let entries_path = located.dir.join("entries.jsonl");
        let (last_ts, last_message) = match scan_entries_summary(&entries_path) {
            Ok(summary) => summary,
            Err(reason) => {
                unreadable.push(UnreadableRecord {
                    path: entries_path,
                    reason,
                });
                continue;
            }
        };
        let last_used = last_ts.unwrap_or(located.record.started_at);
        surfaces.push(StoppedSurface {
            id: located.record.id,
            name: located.record.name,
            last_used,
            last_message,
        });
    }
    surfaces.sort_by(|a, b| b.last_used.cmp(&a.last_used).then_with(|| a.id.cmp(&b.id)));
    unreadable.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(StoppedListing {
        surfaces,
        unreadable,
    })
}

/// Collect stopped surfaces belonging to `folder`, newest first by `last_used`, then by `id`.
pub fn stopped_surfaces(folder: &Path, state_dir: &Path) -> Result<StoppedListing, String> {
    let root = crate::serve::resolve_folder(folder)?;
    stopped_surfaces_for_root(&root, state_dir)
}

fn format_utc_minute(ts: u64) -> String {
    let days = (ts / 86_400) as i64;
    let secs_of_day = ts % 86_400;
    let hour = secs_of_day / 3_600;
    let min = (secs_of_day % 3_600) / 60;

    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02} {hour:02}:{min:02}")
}

pub fn format_stopped_surfaces_table(entries: &[StoppedSurface], folder: &Path) -> String {
    if entries.is_empty() {
        return format!("no stopped surfaces in {}\n", folder.display());
    }

    let rows: Vec<(&str, &str, String, String)> = entries
        .iter()
        .map(|entry| {
            let last_used = format_utc_minute(entry.last_used);
            let message = match &entry.last_message {
                Some(msg) => msg.chars().take(60).collect(),
                None => "-".to_string(),
            };
            (entry.name.as_str(), entry.id.as_str(), last_used, message)
        })
        .collect();

    let name_w = rows
        .iter()
        .map(|row| row.0.chars().count())
        .max()
        .unwrap_or(0)
        .max("NAME".len());
    let id_w = rows
        .iter()
        .map(|row| row.1.chars().count())
        .max()
        .unwrap_or(0)
        .max("ID".len());
    let used_w = rows
        .iter()
        .map(|row| row.2.chars().count())
        .max()
        .unwrap_or(0)
        .max("LAST USED".len());

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<name_w$}  {:<id_w$}  {:<used_w$}  LAST MESSAGE",
        "NAME", "ID", "LAST USED"
    );
    for (name, id, last_used, message) in rows {
        let _ = writeln!(
            out,
            "{name:<name_w$}  {id:<id_w$}  {last_used:<used_w$}  {message}"
        );
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "resume with: blyte --resume <name or id>");
    out
}

pub fn run_stopped_surfaces(
    folder: &Path,
    state_dir: &Path,
    json: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let root = match crate::serve::resolve_folder(folder) {
        Ok(root) => root,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let listing = match stopped_surfaces_for_root(&root, state_dir) {
        Ok(listing) => listing,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    report_unreadable(&listing.unreadable, err);

    if json {
        match serde_json::to_string_pretty(&listing.surfaces) {
            Ok(text) => {
                let _ = writeln!(out, "{text}");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "blyte: failed to serialize surfaces: {e}");
                return 1;
            }
        }
    }

    let _ = write!(
        out,
        "{}",
        format_stopped_surfaces_table(&listing.surfaces, &root)
    );
    0
}

fn repository_name(root: &Path) -> String {
    root.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.display().to_string())
}

fn count_running_runs_at(root: &Path, now: SystemTime) -> Result<usize, String> {
    let now = now
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))?
        .as_secs();
    crate::live_runs::collect(root, now, RUNS_WINDOW_DAYS).map(|live| live.running.len())
}

pub fn count_running_runs(root: &Path) -> Result<usize, String> {
    count_running_runs_at(root, SystemTime::now())
}

fn format_surface_state(entry: &RegistryEntry) -> String {
    if entry.state != SurfaceState::Idle {
        return entry.state.display_label().to_string();
    }
    match count_running_runs(&entry.root) {
        Ok(0) => entry.state.display_label().to_string(),
        Ok(1) => "idle (1 run working)".to_string(),
        Ok(n) => format!("idle ({n} runs working)"),
        Err(err) => format!("idle (runs unknown: {err})"),
    }
}

fn format_surface_version(entry: &RegistryEntry) -> String {
    match entry.runtime.is_stale() {
        Ok(false) => entry.runtime.version.clone(),
        Ok(true) => format!("{} (stale)", entry.runtime.version),
        Err(err) => format!("{} (stale unknown: {err})", entry.runtime.version),
    }
}

#[derive(serde::Serialize)]
struct SurfaceJsonEntry<'a> {
    #[serde(flatten)]
    entry: &'a RegistryEntry,
    stale: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stale_error: Option<String>,
    runs_working: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    runs_error: Option<String>,
}

pub fn format_surfaces_table(entries: &[RegistryEntry], current_id: Option<&str>) -> String {
    if entries.is_empty() {
        return "no surfaces are running\n".to_string();
    }

    let rows: Vec<(String, String, &str, String, String, &str)> = entries
        .iter()
        .map(|entry| {
            let name = if current_id == Some(entry.id.as_str()) {
                format!("{} (this surface)", entry.name)
            } else {
                entry.name.clone()
            };
            (
                name,
                repository_name(&entry.root),
                entry.branch.as_deref().unwrap_or("-"),
                format_surface_version(entry),
                format_surface_state(entry),
                entry.doing.as_str(),
            )
        })
        .collect();

    let name_w = rows
        .iter()
        .map(|row| row.0.chars().count())
        .max()
        .unwrap_or(0)
        .max("NAME".len());
    let repo_w = rows
        .iter()
        .map(|row| row.1.chars().count())
        .max()
        .unwrap_or(0)
        .max("REPOSITORY".len());
    let branch_w = rows
        .iter()
        .map(|row| row.2.chars().count())
        .max()
        .unwrap_or(0)
        .max("BRANCH".len());
    let version_w = rows
        .iter()
        .map(|row| row.3.chars().count())
        .max()
        .unwrap_or(0)
        .max("VERSION".len());
    let state_w = rows
        .iter()
        .map(|row| row.4.chars().count())
        .max()
        .unwrap_or(0)
        .max("STATE".len());

    let mut out = String::new();
    let _ = writeln!(
        out,
        "{:<name_w$}  {:<repo_w$}  {:<branch_w$}  {:<version_w$}  {:<state_w$}  DOING",
        "NAME", "REPOSITORY", "BRANCH", "VERSION", "STATE"
    );
    for (name, repo, branch, version, state, doing) in rows {
        let _ = writeln!(
            out,
            "{name:<name_w$}  {repo:<repo_w$}  {branch:<branch_w$}  {version:<version_w$}  {state:<state_w$}  {doing}"
        );
    }
    out
}

pub fn run_surfaces(dir: &Path, json: bool, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let listing = match live_entries_parallel(dir, None) {
        Ok(listing) => listing,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    report_unreadable(&listing.unreadable, err);

    if json {
        let payload: Vec<SurfaceJsonEntry<'_>> = listing
            .entries
            .iter()
            .map(|entry| {
                let (stale, stale_error) = match entry.runtime.is_stale() {
                    Ok(stale) => (Some(stale), None),
                    Err(stale_err) => (None, Some(stale_err)),
                };
                let (runs_working, runs_error) = match count_running_runs(&entry.root) {
                    Ok(count) => (Some(count), None),
                    Err(runs_err) => (None, Some(runs_err)),
                };
                SurfaceJsonEntry {
                    entry,
                    stale,
                    stale_error,
                    runs_working,
                    runs_error,
                }
            })
            .collect();
        match serde_json::to_string_pretty(&payload) {
            Ok(text) => {
                let _ = writeln!(out, "{text}");
                return 0;
            }
            Err(e) => {
                let _ = writeln!(err, "blyte: failed to serialize surfaces: {e}");
                return 1;
            }
        }
    }

    let _ = write!(out, "{}", format_surfaces_table(&listing.entries, None));
    0
}

fn read_surface_token(entry: &RegistryEntry) -> Result<String, String> {
    let token_path = blyte_agent::sandbox::surface_token_path_for_id(&entry.id)?;
    let raw_token = std::fs::read_to_string(&token_path).map_err(|_| {
        format!(
            "surface {} has no usable token at {}",
            entry.name,
            token_path.display()
        )
    })?;
    let token = raw_token.trim();
    if token.is_empty() || token.contains(['\n', '\r']) {
        return Err(format!(
            "surface {} has no usable token at {}",
            entry.name,
            token_path.display()
        ));
    }
    Ok(token.to_string())
}

pub fn surface_url(entry: &RegistryEntry) -> Result<String, String> {
    let token = read_surface_token(entry)?;
    Ok(format!("http://127.0.0.1:{}/#token={token}", entry.port))
}

fn parse_http_status(head: &str) -> Result<u16, String> {
    let status_line = head.lines().next().unwrap_or("").trim_end_matches('\r');
    let mut parts = status_line.split_whitespace();
    let version = parts
        .next()
        .ok_or_else(|| "empty HTTP response".to_string())?;
    if !version.starts_with("HTTP/") {
        return Err("invalid HTTP response".to_string());
    }
    let code_str = parts
        .next()
        .ok_or_else(|| "missing HTTP status code".to_string())?;
    code_str
        .parse::<u16>()
        .map_err(|_| "invalid HTTP status code".to_string())
}

pub fn request_open_code(entry: &RegistryEntry, token: &str) -> Result<String, String> {
    request_open_code_at(&entry.name, entry.port, token)
}

pub fn request_open_code_at(name: &str, port: u16, token: &str) -> Result<String, String> {
    let deadline = Instant::now() + OPEN_CODE_TIMEOUT;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, OPEN_CODE_TIMEOUT).map_err(|e| {
        if e.kind() == ErrorKind::ConnectionRefused {
            format!("surface {name} refused the connection on port {port}")
        } else {
            format!("cannot connect to surface {name} on port {port}: {e}")
        }
    })?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!("surface {name} timed out on port {port}"));
    }
    let _ = stream.set_write_timeout(Some(remaining));

    let req = format!(
        "POST /api/session/open-codes HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed to request an open code from surface {name}: {e}"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if raw.len() >= MAX_OPEN_CODE_RESPONSE_BYTES {
            return Err(format!(
                "surface {name} gave an answer blyte does not understand"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("surface {name} timed out on port {port}"));
        }
        let _ = stream.set_read_timeout(Some(remaining));
        let max_read = (MAX_OPEN_CODE_RESPONSE_BYTES - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {
                return Err(format!("surface {name} timed out on port {port}"));
            }
            Err(e) => {
                return Err(format!("failed to read answer from surface {name}: {e}"));
            }
        }
    }

    let text = std::str::from_utf8(&raw)
        .map_err(|_| format!("surface {name} gave an answer blyte does not understand"))?;
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("surface {name} gave an answer blyte does not understand"))?;
    let status = parse_http_status(head)
        .map_err(|_| format!("surface {name} gave an answer blyte does not understand"))?;
    if status != 200 {
        return Err(format!(
            "surface {name} could not create an open code (HTTP {status})"
        ));
    }
    let parsed: serde_json::Value = serde_json::from_str(resp_body)
        .map_err(|_| format!("surface {name} gave an answer blyte does not understand"))?;
    let code = parsed
        .get("code")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("surface {name} gave an answer blyte does not understand"))?;
    Ok(code.to_string())
}

fn known_folders(state_dir: &Path, entries: &[RegistryEntry]) -> Result<Vec<String>, String> {
    let mut folders = BTreeSet::new();
    let repos_path = state_dir.join("repos");
    match std::fs::read_to_string(&repos_path) {
        Ok(content) => {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let path = PathBuf::from(trimmed);
                if path.is_dir() {
                    folders.insert(trimmed.to_string());
                }
            }
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => {
            return Err(format!("failed to read {}: {e}", repos_path.display()));
        }
    }
    for entry in entries {
        folders.insert(entry.root.to_string_lossy().into_owned());
    }
    Ok(folders.into_iter().collect())
}

pub fn surfaces_payload(
    registry_dir: &Path,
    state_dir: &Path,
    current_id: &str,
    stopped: &[StoppedSurface],
) -> Result<serde_json::Value, String> {
    let listing = live_entries_parallel(registry_dir, Some(current_id))?;
    let mut entries = listing.entries;
    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.started_at.cmp(&b.started_at))
    });
    if !entries.iter().any(|entry| entry.id == current_id) {
        return Err(format!(
            "current surface {current_id} is not in the surface registry"
        ));
    }
    let folders = known_folders(state_dir, &entries)?;
    let surfaces: Vec<serde_json::Value> = entries
        .iter()
        .map(|entry| {
            let (url, error) = match surface_url(entry) {
                Ok(url) => (Some(url), None),
                Err(err) => (None, Some(err)),
            };
            let (stale, stale_error) = match entry.runtime.is_stale() {
                Ok(stale) => (Some(stale), None),
                Err(err) => (None, Some(err)),
            };
            serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "root": entry.root.to_string_lossy(),
                "branch": entry.branch,
                "doing": entry.doing,
                "state": entry.state,
                "version": entry.runtime.version,
                "boot_id": entry.runtime.boot_id,
                "stale": stale,
                "stale_error": stale_error,
                "current": entry.id == current_id,
                "url": url,
                "error": error,
            })
        })
        .collect();
    let unreadable: Vec<serde_json::Value> = listing
        .unreadable
        .iter()
        .map(|record| {
            serde_json::json!({
                "path": record.path.to_string_lossy(),
                "reason": record.reason,
            })
        })
        .collect();
    Ok(serde_json::json!({
        "surfaces": surfaces,
        "stopped": stopped,
        "folders": folders,
        "unreadable": unreadable,
    }))
}

pub fn run_open(
    dir: &Path,
    cwd: &Path,
    name: Option<&str>,
    opener: &dyn Fn(&str),
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut targets = match select_surface_targets(dir, cwd, name, false, err) {
        Ok(targets) => targets,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let Some(entry) = targets.pop() else {
        let _ = writeln!(err, "blyte: no running surface matched");
        return 1;
    };

    let token = match read_surface_token(&entry) {
        Ok(token) => token,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let code = match request_open_code(&entry, &token) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let url = format!("http://127.0.0.1:{}/#open={code}", entry.port);
    opener(&url);
    let _ = writeln!(out, "blyte: opened surface {}", entry.name);
    0
}

fn http_json_request(
    name: &str,
    port: u16,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<(u16, String), String> {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout).map_err(|e| {
        if e.kind() == ErrorKind::ConnectionRefused {
            format!("surface {name} refused the connection on port {port}")
        } else {
            format!("cannot connect to surface {name} on port {port}: {e}")
        }
    })?;

    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return Err(format!("surface {name} timed out on port {port}"));
    }
    let _ = stream.set_write_timeout(Some(remaining));

    let req = match body {
        Some(payload) => format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
            payload.len()
        ),
        None => format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n{TOKEN_HEADER}: {token}\r\nConnection: close\r\n\r\n"
        ),
    };
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed to contact surface {name}: {e}"))?;

    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        if raw.len() >= MAX_OPEN_CODE_RESPONSE_BYTES {
            return Err(format!(
                "surface {name} gave an answer blyte does not understand"
            ));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!("surface {name} timed out on port {port}"));
        }
        let _ = stream.set_read_timeout(Some(remaining));
        let max_read = (MAX_OPEN_CODE_RESPONSE_BYTES - raw.len()).min(chunk.len());
        match stream.read(&mut chunk[..max_read]) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == ErrorKind::TimedOut || e.kind() == ErrorKind::WouldBlock => {
                return Err(format!("surface {name} timed out on port {port}"));
            }
            Err(e) => {
                return Err(format!("failed to read answer from surface {name}: {e}"));
            }
        }
    }

    let text = std::str::from_utf8(&raw)
        .map_err(|_| format!("surface {name} gave an answer blyte does not understand"))?;
    let (head, resp_body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("surface {name} gave an answer blyte does not understand"))?;
    let status = parse_http_status(head)
        .map_err(|_| format!("surface {name} gave an answer blyte does not understand"))?;
    Ok((status, resp_body.to_string()))
}

pub fn request_reload(entry: &RegistryEntry, token: &str) -> Result<(), String> {
    let (status, resp_body) = http_json_request(
        &entry.name,
        entry.port,
        "POST",
        "/api/reload",
        token,
        Some("{}"),
        OPEN_CODE_TIMEOUT,
    )?;
    if status != 200 {
        let detail = serde_json::from_str::<serde_json::Value>(&resp_body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
        return match detail {
            Some(msg) if !msg.trim().is_empty() => Err(format!(
                "surface {} failed to reload (HTTP {status}): {msg}",
                entry.name
            )),
            _ => Err(format!(
                "surface {} failed to reload (HTTP {status})",
                entry.name
            )),
        };
    }
    let parsed: serde_json::Value = serde_json::from_str(&resp_body).map_err(|_| {
        format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        )
    })?;
    if parsed.get("reloading").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        ));
    }
    Ok(())
}

fn wait_for_reloaded_surface(
    entry: &RegistryEntry,
    token: &str,
    timeout: Duration,
) -> Result<(String, String), String> {
    let deadline = Instant::now() + timeout;
    let mut last_error: Option<String> = None;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let step_timeout = remaining.min(Duration::from_secs(2));
        match http_json_request(
            &entry.name,
            entry.port,
            "GET",
            "/api/session",
            token,
            None,
            step_timeout,
        ) {
            Ok((200, body)) => {
                if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&body) {
                    if let (Some(boot_id), Some(version)) = (
                        parsed
                            .get("boot_id")
                            .and_then(|v| v.as_str())
                            .map(str::trim),
                        parsed
                            .get("version")
                            .and_then(|v| v.as_str())
                            .map(str::trim),
                    ) {
                        if !boot_id.is_empty() && boot_id != entry.runtime.boot_id {
                            return Ok((version.to_string(), boot_id.to_string()));
                        }
                    }
                }
            }
            Ok((status, _)) => {
                last_error = Some(format!("HTTP {status} while waiting for reload"));
            }
            Err(e) => {
                last_error = Some(e);
            }
        }
        std::thread::sleep(RELOAD_POLL_INTERVAL);
    }
    match last_error {
        Some(e) => Err(format!(
            "surface {} did not come back after reload within {}s ({e})",
            entry.name,
            timeout.as_secs()
        )),
        None => Err(format!(
            "surface {} did not report a new boot_id after reload within {}s",
            entry.name,
            timeout.as_secs()
        )),
    }
}

fn select_surface_targets(
    dir: &Path,
    cwd: &Path,
    target: Option<&str>,
    all: bool,
    err: &mut dyn Write,
) -> Result<Vec<RegistryEntry>, String> {
    let listing = live_entries_parallel(dir, None)?;
    report_unreadable(&listing.unreadable, err);
    let mut entries = listing.entries;
    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.started_at.cmp(&b.started_at))
    });

    if all {
        return Ok(entries);
    }

    if let Some(name_or_id) = target {
        let matches: Vec<RegistryEntry> = entries
            .iter()
            .filter(|e| e.id == name_or_id || e.name == name_or_id)
            .cloned()
            .collect();
        return match matches.len() {
            0 => {
                if entries.is_empty() {
                    Err(format!(
                        "no running surface named {name_or_id} (no surfaces are running)"
                    ))
                } else {
                    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
                    Err(format!(
                        "no running surface named {name_or_id}; running surfaces: {}",
                        names.join(", ")
                    ))
                }
            }
            1 => Ok(matches),
            _ => {
                let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
                Err(format!(
                    "more than one running surface is named {name_or_id}; specify by id: {}",
                    ids.join(", ")
                ))
            }
        };
    }

    let root = crate::serve::resolve_folder(cwd)?;
    let matches: Vec<RegistryEntry> = entries.into_iter().filter(|e| e.root == root).collect();
    match matches.len() {
        0 => Err(format!("no running surface for {}", root.display())),
        1 => Ok(matches),
        _ => {
            let names: Vec<String> = matches
                .iter()
                .map(|e| format!("{} ({})", e.name, e.id))
                .collect();
            Err(format!(
                "multiple surfaces are running for {}; specify one by name or id: {}",
                root.display(),
                names.join(", ")
            ))
        }
    }
}

pub fn run_reload(
    dir: &Path,
    cwd: &Path,
    target: Option<&str>,
    all: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let targets = match select_surface_targets(dir, cwd, target, all, err) {
        Ok(targets) => targets,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    if targets.is_empty() {
        let _ = writeln!(out, "blyte: no surfaces are running");
        return 0;
    }

    reload_entries(targets, out, err)
}

/// Triggers reload on every entry in `targets` concurrently, then polls for all to come back.
pub fn reload_entries(
    targets: Vec<RegistryEntry>,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    reload_entries_with(
        targets,
        out,
        err,
        |entry| {
            let token = read_surface_token(entry)?;
            request_reload(entry, &token)?;
            Ok(token)
        },
        |entry, token| wait_for_reloaded_surface(entry, token, RELOAD_WAIT_TIMEOUT),
    )
}

fn reload_entries_with<FTrigger, FWait>(
    targets: Vec<RegistryEntry>,
    out: &mut dyn Write,
    err: &mut dyn Write,
    trigger_fn: FTrigger,
    wait_fn: FWait,
) -> i32
where
    FTrigger: Fn(&RegistryEntry) -> Result<String, String> + Sync,
    FWait: Fn(&RegistryEntry, &str) -> Result<(String, String), String> + Sync,
{
    if targets.is_empty() {
        return 0;
    }

    let mut had_error = false;
    let trigger_ref = &trigger_fn;
    let trigger_results: Vec<Result<(RegistryEntry, String), String>> = if targets.len() == 1 {
        targets
            .into_iter()
            .map(|entry| {
                let token = trigger_ref(&entry)?;
                Ok((entry, token))
            })
            .collect()
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = targets
                .into_iter()
                .map(|entry| {
                    scope.spawn(move || {
                        let token = trigger_ref(&entry)?;
                        Ok((entry, token))
                    })
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle
                        .join()
                        .unwrap_or_else(|_| Err("reload trigger thread panicked".to_string()))
                })
                .collect()
        })
    };

    let mut pending: Vec<(RegistryEntry, String)> = Vec::new();
    for res in trigger_results {
        match res {
            Ok(pair) => pending.push(pair),
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                had_error = true;
            }
        }
    }

    let wait_ref = &wait_fn;
    let wait_results = if pending.len() <= 1 {
        pending
            .into_iter()
            .map(|(entry, token)| {
                let res = wait_ref(&entry, &token);
                res.map(|info| (entry, info))
            })
            .collect::<Vec<_>>()
    } else {
        std::thread::scope(|scope| {
            let handles: Vec<_> = pending
                .into_iter()
                .map(|(entry, token)| {
                    let name = entry.name.clone();
                    let handle = scope.spawn(move || {
                        let res = wait_ref(&entry, &token);
                        res.map(|info| (entry, info))
                    });
                    (name, handle)
                })
                .collect();
            handles
                .into_iter()
                .map(|(name, handle)| {
                    handle.join().unwrap_or_else(|_| {
                        Err(format!("reload wait thread for surface {name} panicked"))
                    })
                })
                .collect::<Vec<_>>()
        })
    };

    for result in wait_results {
        match result {
            Ok((entry, (new_version, _new_boot_id))) => {
                if !new_version.is_empty() && new_version != entry.runtime.version {
                    let _ = writeln!(
                        out,
                        "blyte: reloaded surface {} ({} -> {})",
                        entry.name, entry.runtime.version, new_version
                    );
                } else {
                    let version_label = if new_version.is_empty() {
                        entry.runtime.version.as_str()
                    } else {
                        new_version.as_str()
                    };
                    let _ = writeln!(
                        out,
                        "blyte: reloaded surface {} ({version_label})",
                        entry.name
                    );
                }
            }
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                had_error = true;
            }
        }
    }

    if had_error {
        1
    } else {
        0
    }
}

pub fn request_stop(entry: &RegistryEntry, token: &str, force: bool) -> Result<(), String> {
    let payload = if force { "{\"force\":true}" } else { "{}" };
    let (status, resp_body) = http_json_request(
        &entry.name,
        entry.port,
        "POST",
        "/api/stop",
        token,
        Some(payload),
        OPEN_CODE_TIMEOUT,
    )?;
    if status != 200 && status != 202 {
        let detail = serde_json::from_str::<serde_json::Value>(&resp_body)
            .ok()
            .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
        return match detail {
            Some(msg) if !msg.trim().is_empty() => Err(format!(
                "surface {} failed to stop (HTTP {status}): {msg}",
                entry.name
            )),
            _ => Err(format!(
                "surface {} failed to stop (HTTP {status})",
                entry.name
            )),
        };
    }
    let parsed: serde_json::Value = serde_json::from_str(&resp_body).map_err(|_| {
        format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        )
    })?;
    if parsed.get("stopping").and_then(|v| v.as_bool()) != Some(true) {
        return Err(format!(
            "surface {} gave an answer blyte does not understand",
            entry.name
        ));
    }
    Ok(())
}

fn wait_for_surface_stopped(
    dir: &Path,
    entry: &RegistryEntry,
    timeout: Duration,
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let addr = SocketAddr::from(([127, 0, 0, 1], entry.port));
    let reg_path = crate::surface_registry::entry_path(dir, &entry.id);
    while Instant::now() < deadline {
        let port_closed = TcpStream::connect_timeout(&addr, Duration::from_millis(150)).is_err();
        if port_closed {
            if !reg_path.exists() {
                return Ok(());
            }
            if !crate::surface_dir::pid_exists(entry.pid) {
                crate::surface_registry::remove_entry(dir, &entry.id)?;
                return Ok(());
            }
        }
        std::thread::sleep(STOP_POLL_INTERVAL);
    }
    Err(format!(
        "surface {} did not stop within {}s",
        entry.name,
        timeout.as_secs()
    ))
}

pub fn stop_surface_entry(
    dir: &Path,
    entry: &RegistryEntry,
    force: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let token = match read_surface_token(entry) {
        Ok(token) => token,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    if let Err(e) = request_stop(entry, &token, force) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    if let Err(e) = wait_for_surface_stopped(dir, entry, STOP_WAIT_TIMEOUT) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    let _ = writeln!(
        out,
        "blyte: stopped surface {} ({}); resume with: blyte --resume {}",
        entry.name, entry.id, entry.name
    );
    0
}

pub fn run_stop(
    dir: &Path,
    cwd: &Path,
    target: Option<&str>,
    all: bool,
    force: bool,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let targets = match select_surface_targets(dir, cwd, target, all, err) {
        Ok(targets) => targets,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    if targets.is_empty() {
        if all {
            let _ = writeln!(out, "blyte: no surfaces are running");
            return 0;
        }
        let _ = writeln!(err, "blyte: no running surface matched");
        return 1;
    }

    let mut had_error = false;
    let mut pending: Vec<RegistryEntry> = Vec::new();
    for entry in targets {
        let token = match read_surface_token(&entry) {
            Ok(token) => token,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                had_error = true;
                continue;
            }
        };
        if let Err(e) = request_stop(&entry, &token, force) {
            let _ = writeln!(err, "blyte: {e}");
            had_error = true;
            continue;
        }
        pending.push(entry);
    }

    for entry in pending {
        match wait_for_surface_stopped(dir, &entry, STOP_WAIT_TIMEOUT) {
            Ok(()) => {
                let _ = writeln!(
                    out,
                    "blyte: stopped surface {} ({}); resume with: blyte --resume {}",
                    entry.name, entry.id, entry.name
                );
            }
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                had_error = true;
            }
        }
    }

    if had_error {
        1
    } else {
        0
    }
}

pub fn open_running_entry(
    entry: &RegistryEntry,
    no_open: bool,
    opener: &dyn Fn(&str),
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let token = match read_surface_token(entry) {
        Ok(token) => token,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    if no_open {
        let _ = writeln!(
            out,
            "blyte: surface {} at http://127.0.0.1:{}/#token={token}",
            entry.name, entry.port
        );
        return 0;
    }

    let code = match request_open_code(entry, &token) {
        Ok(code) => code,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let url = format!("http://127.0.0.1:{}/#open={code}", entry.port);
    opener(&url);
    let _ = writeln!(out, "blyte: opened surface {}", entry.name);
    0
}

fn running_surfaces_listing_for_folder(
    dir: &Path,
    folder: &Path,
) -> Result<(Vec<RegistryEntry>, Vec<UnreadableRecord>), String> {
    let root = crate::serve::resolve_folder(folder)?;
    let listing = live_entries_parallel(dir, None)?;
    let mut matches: Vec<RegistryEntry> = listing
        .entries
        .into_iter()
        .filter(|e| e.root == root)
        .collect();
    matches.sort_by(|a, b| {
        b.started_at
            .cmp(&a.started_at)
            .then_with(|| a.name.cmp(&b.name))
    });
    Ok((matches, listing.unreadable))
}

pub type PickerCandidates = (
    Vec<RegistryEntry>,
    Vec<StoppedSurface>,
    Vec<UnreadableRecord>,
);

pub fn load_picker_candidates(
    reg_dir: &Path,
    state_dir: &Path,
    folder: &Path,
) -> Result<PickerCandidates, String> {
    let (running, mut unreadable) =
        running_surfaces_listing_for_folder(reg_dir, folder).map_err(|e| {
            format!(
                "failed to load running surfaces from {}: {e}",
                reg_dir.display()
            )
        })?;
    let stopped = if running.is_empty() {
        let listing = stopped_surfaces(folder, state_dir).map_err(|e| {
            format!(
                "failed to load stopped surfaces for {} (state dir {}): {e}",
                folder.display(),
                state_dir.display()
            )
        })?;
        unreadable.extend(listing.unreadable);
        listing.surfaces
    } else {
        Vec::new()
    };
    Ok((running, stopped, unreadable))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchAction {
    OpenRunning(RegistryEntry),
    Resume(String),
    StartNew,
    StopRunning(RegistryEntry),
    Cancel,
}

pub fn should_run_picker(is_tty: bool, resume: Option<&str>, foreground: bool, new: bool) -> bool {
    is_tty && resume.is_none() && !new && !foreground
}

pub fn pick_launch_action(
    running: &[RegistryEntry],
    stopped: &[StoppedSurface],
    input: &mut dyn BufRead,
    out: &mut dyn Write,
) -> Result<LaunchAction, String> {
    if !running.is_empty() {
        if running.len() == 1 {
            let entry = &running[0];
            writeln!(
                out,
                "Surface `{}` is already running for this folder (port {}).",
                entry.name, entry.port
            )
            .map_err(|e| e.to_string())?;
            writeln!(out, "  [1] Open running surface `{}` (default)", entry.name)
                .map_err(|e| e.to_string())?;
            writeln!(out, "  [n] Start a new surface").map_err(|e| e.to_string())?;
            writeln!(out, "  [s] Stop running surface `{}`", entry.name)
                .map_err(|e| e.to_string())?;
            writeln!(out, "  [q] Cancel").map_err(|e| e.to_string())?;
        } else {
            writeln!(
                out,
                "Multiple surfaces are already running for this folder:"
            )
            .map_err(|e| e.to_string())?;
            for (idx, entry) in running.iter().enumerate() {
                let suffix = if idx == 0 { " (default)" } else { "" };
                writeln!(
                    out,
                    "  [{}] Open `{}` ({}, port {}){}",
                    idx + 1,
                    entry.name,
                    entry.id,
                    entry.port,
                    suffix
                )
                .map_err(|e| e.to_string())?;
            }
            writeln!(out, "  [n] Start a new surface").map_err(|e| e.to_string())?;
            writeln!(
                out,
                "  [s] Stop `{}` (or `s <num>` to stop another)",
                running[0].name
            )
            .map_err(|e| e.to_string())?;
            writeln!(out, "  [q] Cancel").map_err(|e| e.to_string())?;
        }

        loop {
            write!(out, "Choice [1]: ").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            let mut line = String::new();
            let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(LaunchAction::Cancel);
            }
            let choice = line.trim().to_ascii_lowercase();
            if choice.is_empty() || choice == "o" || choice == "open" {
                return Ok(LaunchAction::OpenRunning(running[0].clone()));
            }
            if choice == "n" || choice == "new" {
                return Ok(LaunchAction::StartNew);
            }
            if choice == "q" || choice == "quit" {
                return Ok(LaunchAction::Cancel);
            }
            if choice == "s" || choice == "stop" {
                return Ok(LaunchAction::StopRunning(running[0].clone()));
            }
            if let Some(rest) = choice
                .strip_prefix("s ")
                .or_else(|| choice.strip_prefix("stop "))
            {
                if let Ok(idx) = rest.trim().parse::<usize>() {
                    if idx >= 1 && idx <= running.len() {
                        return Ok(LaunchAction::StopRunning(running[idx - 1].clone()));
                    }
                }
            }
            if let Ok(idx) = choice.parse::<usize>() {
                if idx >= 1 && idx <= running.len() {
                    return Ok(LaunchAction::OpenRunning(running[idx - 1].clone()));
                }
            }
            writeln!(
                out,
                "Invalid choice. Enter 1..{}, n, s, or q.",
                running.len()
            )
            .map_err(|e| e.to_string())?;
        }
    }

    if !stopped.is_empty() {
        let shown = &stopped[..stopped.len().min(PICKER_MAX_STOPPED)];
        writeln!(out, "Recent stopped surfaces for this folder:").map_err(|e| e.to_string())?;
        for (idx, entry) in shown.iter().enumerate() {
            let suffix = if idx == 0 { " (default)" } else { "" };
            let preview = match &entry.last_message {
                Some(msg) => {
                    let snippet: String = msg.chars().take(40).collect();
                    format!(" - {snippet}")
                }
                None => String::new(),
            };
            writeln!(
                out,
                "  [{}] Resume `{}` ({}){}{}",
                idx + 1,
                entry.name,
                entry.id,
                preview,
                suffix
            )
            .map_err(|e| e.to_string())?;
        }
        writeln!(out, "  [n] Start a fresh surface").map_err(|e| e.to_string())?;
        writeln!(out, "  [q] Cancel").map_err(|e| e.to_string())?;

        loop {
            write!(out, "Choice [1]: ").map_err(|e| e.to_string())?;
            out.flush().map_err(|e| e.to_string())?;
            let mut line = String::new();
            let n = input.read_line(&mut line).map_err(|e| e.to_string())?;
            if n == 0 {
                return Ok(LaunchAction::Cancel);
            }
            let choice = line.trim().to_ascii_lowercase();
            if choice.is_empty() || choice == "r" || choice == "resume" {
                return Ok(LaunchAction::Resume(shown[0].id.clone()));
            }
            if choice == "n" || choice == "new" {
                return Ok(LaunchAction::StartNew);
            }
            if choice == "q" || choice == "quit" {
                return Ok(LaunchAction::Cancel);
            }
            if let Ok(idx) = choice.parse::<usize>() {
                if idx >= 1 && idx <= shown.len() {
                    return Ok(LaunchAction::Resume(shown[idx - 1].id.clone()));
                }
            }
            writeln!(out, "Invalid choice. Enter 1..{}, n, or q.", shown.len())
                .map_err(|e| e.to_string())?;
        }
    }

    Ok(LaunchAction::StartNew)
}

const AUTO_START_TIMEOUT: Duration = Duration::from_secs(30);
const REGISTER_WAIT_TIMEOUT: Duration = Duration::from_secs(5);
const REGISTER_POLL_INTERVAL: Duration = Duration::from_millis(25);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderSurfaceLookup {
    Found(Box<RegistryEntry>),
    NotRunning,
}

/// Expands `~` / `~/`, verifies the directory exists, and resolves its canonical surface root.
pub fn resolve_tell_folder(raw: &str, base_dir: Option<&Path>) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME");
    resolve_tell_folder_with_home(raw, base_dir, home.as_deref())
}

/// Variant of [`resolve_tell_folder`] with an explicit `HOME` value for testing.
pub fn resolve_tell_folder_with_home(
    raw: &str,
    base_dir: Option<&Path>,
    home: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("folder must not be empty".to_string());
    }
    let expanded = if trimmed == "~" {
        let home_dir = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            format!("cannot expand folder {trimmed}: HOME is not set or is empty")
        })?;
        PathBuf::from(home_dir)
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        let home_dir = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            format!("cannot expand folder {trimmed}: HOME is not set or is empty")
        })?;
        PathBuf::from(home_dir).join(rest.trim_start_matches('/'))
    } else {
        let path = PathBuf::from(trimmed);
        if path.is_absolute() {
            path
        } else if let Some(base) = base_dir {
            base.join(path)
        } else {
            std::env::current_dir()
                .map_err(|e| format!("cannot read current directory: {e}"))?
                .join(path)
        }
    };

    let meta = match std::fs::metadata(&expanded) {
        Ok(m) => m,
        Err(e) if e.kind() == ErrorKind::NotFound => {
            return Err(format!("folder {} does not exist", expanded.display()));
        }
        Err(e) => {
            return Err(format!("cannot inspect folder {}: {e}", expanded.display()));
        }
    };
    if !meta.is_dir() {
        return Err(format!("folder {} is not a directory", expanded.display()));
    }

    crate::serve::resolve_folder(&expanded)
}

fn entry_matches_folder(entry: &RegistryEntry, canonical_folder: &Path) -> Result<bool, String> {
    if entry.root == canonical_folder {
        return Ok(true);
    }
    let canon = std::fs::canonicalize(&entry.root).map_err(|e| {
        format!(
            "cannot canonicalize root {} for running surface {} ({}): {e}",
            entry.root.display(),
            entry.name,
            entry.id
        )
    })?;
    Ok(canon == canonical_folder)
}

/// Finds a live surface matching `canonical_folder` (and optional `name`), ensuring consistency.
pub fn find_live_surface_for_tell(
    registry_dir: &Path,
    name: Option<&str>,
    canonical_folder: &Path,
    self_id: Option<&str>,
) -> Result<FolderSurfaceLookup, String> {
    let listing = live_entries_parallel(registry_dir, self_id)?;
    let entries = listing.entries;

    if let Some(target_name) = name {
        let name_matches: Vec<RegistryEntry> = entries
            .iter()
            .filter(|e| e.name == target_name || e.id == target_name)
            .cloned()
            .collect();
        if !name_matches.is_empty() {
            let mut both_matches = Vec::new();
            for entry in &name_matches {
                if entry_matches_folder(entry, canonical_folder)? {
                    both_matches.push(entry.clone());
                }
            }
            return match both_matches.len() {
                1 => {
                    let entry = both_matches.remove(0);
                    if self_id == Some(entry.id.as_str()) {
                        Err("a surface cannot tell itself".to_string())
                    } else {
                        Ok(FolderSurfaceLookup::Found(Box::new(entry)))
                    }
                }
                n if n > 1 => {
                    let ids: Vec<&str> = both_matches.iter().map(|e| e.id.as_str()).collect();
                    Err(format!(
                        "more than one running surface is named {target_name} in {}; use an id: {}",
                        canonical_folder.display(),
                        ids.join(", ")
                    ))
                }
                _ => {
                    if name_matches.len() == 1 {
                        Err(format!(
                            "running surface {} is in {}, not {}",
                            name_matches[0].name,
                            name_matches[0].root.display(),
                            canonical_folder.display()
                        ))
                    } else {
                        Err(format!(
                            "running surfaces named {target_name} are not in {}",
                            canonical_folder.display()
                        ))
                    }
                }
            };
        }
    }

    let mut folder_matches = Vec::new();
    for entry in entries {
        if entry_matches_folder(&entry, canonical_folder)? {
            folder_matches.push(entry);
        }
    }
    if folder_matches.is_empty() {
        return Ok(FolderSurfaceLookup::NotRunning);
    }

    let mut peer_matches: Vec<RegistryEntry> = folder_matches
        .into_iter()
        .filter(|e| self_id != Some(e.id.as_str()))
        .collect();
    match peer_matches.len() {
        0 => Err("a surface cannot tell itself".to_string()),
        1 => Ok(FolderSurfaceLookup::Found(Box::new(peer_matches.remove(0)))),
        _ => {
            let names: Vec<String> = peer_matches
                .iter()
                .map(|e| format!("{} ({})", e.name, e.id))
                .collect();
            Err(format!(
                "multiple surfaces are running for {}; specify one by name or id: {}",
                canonical_folder.display(),
                names.join(", ")
            ))
        }
    }
}

fn build_auto_start_args(
    canonical_folder: &Path,
    state_dir: &Path,
    preferred_name: Option<&str>,
) -> Result<Vec<std::ffi::OsString>, String> {
    use std::ffi::OsString;

    let mut args = vec![OsString::from("--foreground"), OsString::from("--no-open")];
    let stopped = stopped_surfaces_for_root(canonical_folder, state_dir)?.surfaces;
    match (preferred_name, stopped.as_slice()) {
        (Some(name), list) => {
            if let Some(matched) = list.iter().find(|s| s.name == name || s.id == name) {
                args.push(OsString::from("--resume"));
                args.push(OsString::from(&matched.id));
            } else {
                crate::surface_dir::validate_surface_name(name)?;
                args.push(OsString::from("--name"));
                args.push(OsString::from(name));
            }
        }
        (None, [latest, ..]) => {
            args.push(OsString::from("--resume"));
            args.push(OsString::from(&latest.id));
        }
        (None, []) => {}
    }
    Ok(args)
}

fn wait_for_registered_surface(
    registry_dir: &Path,
    surface_id: &str,
    timeout: Duration,
) -> Result<RegistryEntry, String> {
    let deadline = Instant::now() + timeout;
    loop {
        let err = match crate::surface_registry::find_by_name(registry_dir, surface_id) {
            Ok(entry) => return Ok(entry),
            Err(e) => e,
        };
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(format!(
                "started surface {surface_id} did not register within {}s: {err}",
                timeout.as_secs()
            ));
        }
        std::thread::sleep(REGISTER_POLL_INTERVAL.min(remaining));
    }
}

/// Starts a detached `--no-open` surface in `canonical_folder` (resuming the latest stopped
/// surface if present) and waits for it to register in `registry_dir`.
pub fn start_detached_surface_for_folder(
    registry_dir: &Path,
    state_dir: &Path,
    canonical_folder: &Path,
    preferred_name: Option<&str>,
) -> Result<RegistryEntry, String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("failed to locate blyte executable: {e}"))?;
    start_detached_surface_for_folder_with_exe(
        registry_dir,
        state_dir,
        canonical_folder,
        preferred_name,
        &exe,
    )
}

/// Variant of [`start_detached_surface_for_folder`] with an explicit executable path for tests.
pub fn start_detached_surface_for_folder_with_exe(
    registry_dir: &Path,
    state_dir: &Path,
    canonical_folder: &Path,
    preferred_name: Option<&str>,
    exe: &Path,
) -> Result<RegistryEntry, String> {
    let args = build_auto_start_args(canonical_folder, state_dir, preferred_name)?;
    let launched = crate::surface_start::launch_detached_surface_with_exe(
        canonical_folder,
        state_dir,
        exe,
        &args,
        AUTO_START_TIMEOUT,
    )?;
    wait_for_registered_surface(registry_dir, &launched.id, REGISTER_WAIT_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::{
        count_running_runs_at, entries_summary_cache, entries_summary_read_count_for,
        live_entries_parallel_with, probe_peers_concurrently, probe_peers_concurrently_with,
        scan_entries_summary, stopped_surfaces, surfaces_payload, wait_for_surface_stopped,
        PeerEndpoint, PeerHealth,
    };
    use crate::surface_dir::{write_record_in, SurfaceRecord};
    use crate::surface_registry::{entry_path, write_entry, RegistryEntry, SurfaceState};
    use crate::surface_version::SurfaceRuntimeInfo;
    use std::io::Write;
    use std::net::TcpListener;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant, UNIX_EPOCH};

    fn unused_port() -> u16 {
        TcpListener::bind("127.0.0.1:0")
            .expect("bind ephemeral port")
            .local_addr()
            .expect("local addr")
            .port()
    }

    fn test_entry(dir: &Path, id: &str, name: &str, pid: u32, port: u16) -> RegistryEntry {
        let fake_bin = dir.join("blyte-bin");
        if !fake_bin.exists() {
            std::fs::write(&fake_bin, b"#!/bin/sh\n").expect("write fake bin");
        }
        let runtime =
            SurfaceRuntimeInfo::from_binary("0.83.1", &fake_bin, "boot-wait").expect("runtime");
        RegistryEntry {
            id: id.to_string(),
            name: name.to_string(),
            root: dir.to_path_buf(),
            branch: Some("main".to_string()),
            pid,
            port,
            started_at: 1_700_000_000,
            doing: "idle".to_string(),
            state: SurfaceState::Idle,
            runtime,
        }
    }

    #[test]
    fn count_running_runs_at_rejects_pre_epoch_time() {
        let tmp = tempfile::tempdir().expect("tempdir");
        std::fs::create_dir_all(tmp.path().join(".git")).expect("create .git");
        let pre_epoch = UNIX_EPOCH
            .checked_sub(Duration::from_secs(1))
            .expect("pre-epoch SystemTime");

        let err = count_running_runs_at(tmp.path(), pre_epoch)
            .expect_err("expected error for system clock before UNIX_EPOCH");
        assert!(
            err.contains("UNIX_EPOCH"),
            "error should name UNIX_EPOCH: {err}"
        );
    }

    #[test]
    fn wait_for_surface_stopped_polls_until_registry_removed_while_pid_alive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("surfaces");
        let entry = test_entry(
            tmp.path(),
            "s00000000000000a1",
            "slow-cleanup",
            std::process::id(),
            unused_port(),
        );
        write_entry(&reg_dir, &entry).expect("write entry");
        let reg_path = entry_path(&reg_dir, &entry.id);
        assert!(reg_path.exists());

        let remover_path = reg_path.clone();
        let handle = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(160));
            std::fs::remove_file(&remover_path).expect("remove registry entry");
        });

        let started = Instant::now();
        wait_for_surface_stopped(&reg_dir, &entry, Duration::from_secs(2))
            .expect("wait should succeed once registry entry is removed");
        let elapsed = started.elapsed();
        handle.join().expect("join remover thread");
        assert!(
            elapsed >= Duration::from_millis(120),
            "returned too early before cleanup finished: {elapsed:?}"
        );
        assert!(!reg_path.exists());
    }

    #[test]
    fn wait_for_surface_stopped_times_out_and_keeps_registry_when_pid_still_alive() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("surfaces");
        let entry = test_entry(
            tmp.path(),
            "s00000000000000a2",
            "stuck-cleanup",
            std::process::id(),
            unused_port(),
        );
        write_entry(&reg_dir, &entry).expect("write entry");
        let reg_path = entry_path(&reg_dir, &entry.id);

        let err = wait_for_surface_stopped(&reg_dir, &entry, Duration::from_millis(180))
            .expect_err("expected timeout while pid is alive and registry exists");
        assert!(err.contains("stuck-cleanup"), "got: {err}");
        assert!(err.contains("did not stop"), "got: {err}");
        assert!(
            reg_path.exists(),
            "wait_for_surface_stopped must not delete registry while pid is still alive"
        );
    }

    #[cfg(unix)]
    #[test]
    fn wait_for_surface_stopped_cleans_up_stale_registry_after_pid_exits() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("surfaces");
        let mut child = std::process::Command::new("/bin/sh")
            .args(["-c", "exit 0"])
            .spawn()
            .expect("spawn short-lived process");
        let dead_pid = child.id();
        let status = child.wait().expect("reap short-lived process");
        assert!(status.success());

        let entry = test_entry(
            tmp.path(),
            "s00000000000000a3",
            "crashed-surface",
            dead_pid,
            unused_port(),
        );
        write_entry(&reg_dir, &entry).expect("write entry");
        let reg_path = entry_path(&reg_dir, &entry.id);
        assert!(reg_path.exists());

        wait_for_surface_stopped(&reg_dir, &entry, Duration::from_secs(2))
            .expect("dead pid with closed port should clean up stale registry entry");
        assert!(!reg_path.exists());
    }

    struct SilentPeer {
        port: u16,
        accepted: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        join: Option<std::thread::JoinHandle<()>>,
    }

    impl SilentPeer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind silent peer");
            let port = listener.local_addr().expect("addr").port();
            listener.set_nonblocking(true).expect("nonblocking");
            let accepted = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let accepted_t = Arc::clone(&accepted);
            let stop_t = Arc::clone(&stop);
            let join = std::thread::spawn(move || {
                let mut held = Vec::new();
                while !stop_t.load(Ordering::Relaxed) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            accepted_t.fetch_add(1, Ordering::Relaxed);
                            held.push(stream);
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                            std::thread::sleep(Duration::from_millis(5));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                port,
                accepted,
                stop,
                join: Some(join),
            }
        }

        fn accepted_count(&self) -> usize {
            self.accepted.load(Ordering::Relaxed)
        }
    }

    impl Drop for SilentPeer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Relaxed);
            if let Some(join) = self.join.take() {
                let _ = join.join();
            }
        }
    }

    #[test]
    fn stopped_surface_summary_cache_hits_unchanged_and_invalidates_on_change() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let root = tmp.path().join("project");
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&root).expect("mkdir root");
        std::fs::create_dir_all(&state_dir).expect("mkdir state");
        let init = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(&root)
            .output()
            .expect("git init");
        assert!(init.status.success());

        let surface_id = "s00000000000000c1";
        let surface_dir = crate::surface_dir::surface_dir(&root, surface_id);
        std::fs::create_dir_all(&surface_dir).expect("mkdir surface dir");

        let record = SurfaceRecord {
            id: surface_id.to_string(),
            name: "cached-surface".to_string(),
            pid: 999_999_999,
            port: unused_port(),
            session_id: "sess-1".to_string(),
            started_at: 1_700_000_000,
        };
        write_record_in(&surface_dir, &record).expect("write record");

        let entries_path = surface_dir.join("entries.jsonl");
        let entry1 = crate::session::Entry {
            seq: 1,
            ts: 1_700_000_010,
            body: crate::session::EntryBody::UserMessage {
                text: "first prompt".to_string(),
                reports: Vec::new(),
                queued: false,
                attachments: Vec::new(),
                pastes: Vec::new(),
                source: None,
                event_kind: None,
                interrupt: false,
            },
        };
        let line1 = serde_json::to_string(&entry1).expect("serialize entry1");
        std::fs::write(&entries_path, format!("{line1}\n")).expect("write entries");

        let before_first = entries_summary_read_count_for(&entries_path);
        assert_eq!(before_first, 0);
        let first = stopped_surfaces(&root, &state_dir).expect("first stopped");
        let after_first = entries_summary_read_count_for(&entries_path);
        assert_eq!(first.surfaces.len(), 1);
        assert_eq!(first.surfaces[0].last_used, 1_700_000_010);
        assert_eq!(
            first.surfaces[0].last_message.as_deref(),
            Some("first prompt")
        );
        assert_eq!(after_first, 1);

        let second = stopped_surfaces(&root, &state_dir).expect("second stopped");
        let after_second = entries_summary_read_count_for(&entries_path);
        assert_eq!(second.surfaces.len(), 1);
        assert_eq!(second.surfaces[0].last_used, 1_700_000_010);
        assert_eq!(
            second.surfaces[0].last_message.as_deref(),
            Some("first prompt")
        );
        assert_eq!(after_second, 1);

        let entry2 = crate::session::Entry {
            seq: 2,
            ts: 1_700_000_099,
            body: crate::session::EntryBody::UserMessage {
                text: "second prompt after growth".to_string(),
                reports: Vec::new(),
                queued: false,
                attachments: Vec::new(),
                pastes: Vec::new(),
                source: Some(crate::session::MessageSource::Human),
                event_kind: None,
                interrupt: false,
            },
        };
        let line2 = serde_json::to_string(&entry2).expect("serialize entry2");
        let mut f = std::fs::OpenOptions::new()
            .append(true)
            .open(&entries_path)
            .expect("open append");
        writeln!(f, "{line2}").expect("append line2");
        f.flush().expect("flush");
        drop(f);

        let third = stopped_surfaces(&root, &state_dir).expect("third stopped");
        let after_third = entries_summary_read_count_for(&entries_path);
        assert_eq!(third.surfaces.len(), 1);
        assert_eq!(third.surfaces[0].last_used, 1_700_000_099);
        assert_eq!(
            third.surfaces[0].last_message.as_deref(),
            Some("second prompt after growth")
        );
        assert_eq!(after_third, 2);

        let fourth = stopped_surfaces(&root, &state_dir).expect("fourth stopped");
        let after_fourth = entries_summary_read_count_for(&entries_path);
        assert_eq!(fourth.surfaces.len(), 1);
        assert_eq!(fourth.surfaces[0].last_used, 1_700_000_099);
        assert_eq!(after_fourth, 2);
    }

    #[test]
    fn scan_entries_summary_does_not_cache_errors_and_evicts_on_error() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let entries_path = tmp.path().join("entries.jsonl");
        let entry = crate::session::Entry {
            seq: 1,
            ts: 1_700_000_123,
            body: crate::session::EntryBody::UserMessage {
                text: "recovered prompt".to_string(),
                reports: Vec::new(),
                queued: false,
                attachments: Vec::new(),
                pastes: Vec::new(),
                source: None,
                event_kind: None,
                interrupt: false,
            },
        };
        let line = serde_json::to_string(&entry).expect("serialize entry");
        std::fs::write(&entries_path, format!("{line}\n")).expect("write entries");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let orig_meta = std::fs::metadata(&entries_path).expect("meta");
            std::fs::set_permissions(&entries_path, std::fs::Permissions::from_mode(0o000))
                .expect("chmod 000");
            if std::fs::read(&entries_path).is_err() {
                let err = scan_entries_summary(&entries_path)
                    .expect_err("unreadable entries.jsonl should return Err");
                assert!(!err.is_empty());
                assert!(!entries_summary_cache()
                    .lock()
                    .expect("cache lock")
                    .contains_key(&entries_path));
                std::fs::set_permissions(&entries_path, std::fs::Permissions::from_mode(0o644))
                    .expect("chmod 644");
                let restored_meta = std::fs::metadata(&entries_path).expect("restored meta");
                assert_eq!(restored_meta.len(), orig_meta.len());
                assert_eq!(
                    restored_meta.modified().expect("restored mtime"),
                    orig_meta.modified().expect("orig mtime")
                );
                let recovered = scan_entries_summary(&entries_path)
                    .expect("chmod back to 644 should succeed without rewriting file");
                assert_eq!(
                    recovered,
                    (Some(1_700_000_123), Some("recovered prompt".to_string()))
                );
            } else {
                std::fs::set_permissions(&entries_path, std::fs::Permissions::from_mode(0o644))
                    .expect("restore perms");
            }
        }

        let cached_ok = scan_entries_summary(&entries_path).expect("cached ok");
        assert_eq!(
            cached_ok,
            (Some(1_700_000_123), Some("recovered prompt".to_string()))
        );
        assert!(entries_summary_cache()
            .lock()
            .expect("cache lock")
            .contains_key(&entries_path));

        std::fs::remove_file(&entries_path).expect("remove file");
        std::fs::create_dir(&entries_path).expect("create dir at entries path");
        assert!(scan_entries_summary(&entries_path).is_err());
        assert!(!entries_summary_cache()
            .lock()
            .expect("cache lock")
            .contains_key(&entries_path));
    }

    #[test]
    fn panicking_peer_probe_preserves_endpoint_as_unknown_and_keeps_registry_entry() {
        let pid = std::process::id();
        let panic_port = unused_port();
        let ok_port = unused_port();
        let panic_ep = PeerEndpoint {
            pid,
            port: panic_port,
        };
        let ok_ep = PeerEndpoint { pid, port: ok_port };

        let peers = [
            (pid, panic_port, "s00000000000000e1"),
            (pid, ok_port, "s00000000000000e2"),
        ];
        let probed =
            probe_peers_concurrently_with(&peers, None, Duration::from_millis(50), |port, _| {
                if port == panic_port {
                    panic!("simulated peer probe panic");
                }
                PeerHealth::Alive("s00000000000000e2".to_string())
            });
        assert_eq!(probed.get(&panic_ep), Some(&PeerHealth::Unknown));
        assert_eq!(
            probed.get(&ok_ep),
            Some(&PeerHealth::Alive("s00000000000000e2".to_string()))
        );

        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("registry");
        std::fs::create_dir_all(&reg_dir).expect("mkdir reg");
        let panic_id = "s00000000000000e1";
        let ok_id = "s00000000000000e2";
        write_entry(
            &reg_dir,
            &test_entry(tmp.path(), panic_id, "panicking-peer", pid, panic_port),
        )
        .expect("write panic entry");
        write_entry(
            &reg_dir,
            &test_entry(tmp.path(), ok_id, "healthy-peer", pid, ok_port),
        )
        .expect("write ok entry");

        let live = live_entries_parallel_with(&reg_dir, None, |port, _| {
            if port == panic_port {
                panic!("simulated peer probe panic");
            }
            PeerHealth::Alive(ok_id.to_string())
        })
        .expect("live_entries_parallel_with");

        let live_ids: Vec<&str> = live.entries.iter().map(|e| e.id.as_str()).collect();
        assert!(live_ids.contains(&panic_id));
        assert!(live_ids.contains(&ok_id));
        assert!(entry_path(&reg_dir, panic_id).exists());
        assert!(entry_path(&reg_dir, ok_id).exists());
    }

    #[test]
    fn concurrent_peer_probes_deduplicate_skip_self_and_run_in_parallel() {
        let self_peer = SilentPeer::start();
        let unresponsive: Vec<SilentPeer> = (0..5).map(|_| SilentPeer::start()).collect();
        let pid = std::process::id();

        let mut peers: Vec<(u32, u16, &str)> = vec![
            (pid, self_peer.port, "self-surface"),
            (pid, self_peer.port, "self-surface"),
        ];
        let ids: Vec<String> = (0..unresponsive.len())
            .map(|i| format!("peer-{i}"))
            .collect();
        for (peer, id) in unresponsive.iter().zip(&ids) {
            peers.push((pid, peer.port, id.as_str()));
            peers.push((pid, peer.port, id.as_str()));
            peers.push((pid, peer.port, id.as_str()));
        }

        let timeout = Duration::from_millis(200);
        let started = Instant::now();
        let results = probe_peers_concurrently(&peers, Some("self-surface"), timeout);
        let elapsed = started.elapsed();

        assert_eq!(
            results.get(&PeerEndpoint {
                pid,
                port: self_peer.port,
            }),
            Some(&PeerHealth::Alive("self-surface".to_string()))
        );
        assert_eq!(self_peer.accepted_count(), 0);

        for peer in &unresponsive {
            assert_eq!(
                results.get(&PeerEndpoint {
                    pid,
                    port: peer.port,
                }),
                Some(&PeerHealth::Unknown)
            );
            assert_eq!(peer.accepted_count(), 1);
        }

        assert!(
            elapsed < Duration::from_millis(750),
            "expected parallel probes (~200ms) instead of serial (~1000ms+), took {elapsed:?}"
        );
    }

    #[test]
    fn surfaces_payload_probes_unresponsive_peers_concurrently_without_probing_self() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("registry");
        let state_dir = tmp.path().join("state");
        std::fs::create_dir_all(&reg_dir).expect("mkdir reg");
        std::fs::create_dir_all(&state_dir).expect("mkdir state");

        let self_id = "s00000000000000d0";
        let self_peer = SilentPeer::start();
        let unresponsive: Vec<SilentPeer> = (0..8).map(|_| SilentPeer::start()).collect();
        let pid = std::process::id();

        write_entry(
            &reg_dir,
            &test_entry(tmp.path(), self_id, "self-surface", pid, self_peer.port),
        )
        .expect("write self");
        for (idx, peer) in unresponsive.iter().enumerate() {
            let id = format!("s00000000000000d{}", idx + 1);
            let name = format!("silent-{idx}");
            write_entry(
                &reg_dir,
                &test_entry(tmp.path(), &id, &name, pid, peer.port),
            )
            .expect("write peer");
        }

        let started = Instant::now();
        let payload =
            surfaces_payload(&reg_dir, &state_dir, self_id, &[]).expect("surfaces_payload");
        let elapsed = started.elapsed();

        let surfaces = payload["surfaces"].as_array().expect("surfaces array");
        assert_eq!(surfaces.len(), 9);
        assert_eq!(self_peer.accepted_count(), 0);
        for peer in &unresponsive {
            assert_eq!(peer.accepted_count(), 1);
        }
        assert!(
            elapsed < Duration::from_millis(1600),
            "expected concurrent payload probes (~250ms) instead of serial (~2000ms+), took {elapsed:?}"
        );
    }

    #[test]
    fn scan_entries_summary_skips_harness_and_review_action_messages() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let entries_path = tmp.path().join("entries.jsonl");
        let entries = [
            crate::session::Entry {
                seq: 1,
                ts: 1_700_000_001,
                body: crate::session::EntryBody::UserMessage {
                    text: "legacy human prompt".to_string(),
                    reports: Vec::new(),
                    queued: false,
                    attachments: Vec::new(),
                    pastes: Vec::new(),
                    source: None,
                    event_kind: None,
                    interrupt: false,
                },
            },
            crate::session::Entry {
                seq: 2,
                ts: 1_700_000_002,
                body: crate::session::EntryBody::UserMessage {
                    text: "explicit human prompt".to_string(),
                    reports: Vec::new(),
                    queued: false,
                    attachments: Vec::new(),
                    pastes: Vec::new(),
                    source: Some(crate::session::MessageSource::Human),
                    event_kind: None,
                    interrupt: false,
                },
            },
            crate::session::Entry {
                seq: 3,
                ts: 1_700_000_003,
                body: crate::session::EntryBody::UserMessage {
                    text: "Request req-1 is combined on branch blyte/combined/req-1.".to_string(),
                    reports: Vec::new(),
                    queued: true,
                    attachments: Vec::new(),
                    pastes: Vec::new(),
                    source: Some(crate::session::MessageSource::Harness),
                    event_kind: Some("combine_ok".to_string()),
                    interrupt: false,
                },
            },
            crate::session::Entry {
                seq: 4,
                ts: 1_700_000_004,
                body: crate::session::EntryBody::UserMessage {
                    text: "redo run r1".to_string(),
                    reports: Vec::new(),
                    queued: false,
                    attachments: Vec::new(),
                    pastes: Vec::new(),
                    source: Some(crate::session::MessageSource::ReviewAction),
                    event_kind: Some("redo".to_string()),
                    interrupt: false,
                },
            },
        ];
        let body = entries
            .iter()
            .map(|e| serde_json::to_string(e).expect("serialize"))
            .collect::<Vec<_>>()
            .join("\n")
            + "\n";
        std::fs::write(&entries_path, body).expect("write entries");

        let (last_ts, last_user) = scan_entries_summary(&entries_path).expect("scan summary");
        assert_eq!(last_ts, Some(1_700_000_004));
        assert_eq!(last_user.as_deref(), Some("explicit human prompt"));
    }

    #[test]
    fn reload_entries_records_error_when_wait_thread_panics() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let pid = std::process::id();
        let entries = vec![
            test_entry(
                tmp.path(),
                "s00000000000000r1",
                "panicking-surface",
                pid,
                unused_port(),
            ),
            test_entry(
                tmp.path(),
                "s00000000000000r2",
                "healthy-surface",
                pid,
                unused_port(),
            ),
        ];

        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = super::reload_entries_with(
            entries,
            &mut out,
            &mut err,
            |_entry| Ok("tok".to_string()),
            |entry, _token| {
                if entry.name == "panicking-surface" {
                    panic!("simulated wait panic");
                }
                Ok(("0.99.0".to_string(), "boot-2".to_string()))
            },
        );

        let out_str = String::from_utf8(out).expect("utf8 out");
        let err_str = String::from_utf8(err).expect("utf8 err");
        assert_eq!(code, 1);
        assert!(
            err_str.contains("panicking-surface") && err_str.contains("panicked"),
            "expected panic error in stderr, got: {err_str}"
        );
        assert!(
            out_str.contains("reloaded surface healthy-surface"),
            "expected healthy surface reload output, got: {out_str}"
        );
    }

    #[test]
    fn entry_matches_folder_fails_loudly_when_entry_root_cannot_be_canonicalized() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let target_folder = tmp.path().join("target");
        std::fs::create_dir_all(&target_folder).expect("create target");
        let canonical_target = std::fs::canonicalize(&target_folder).expect("canonicalize target");

        let mut entry = test_entry(
            tmp.path(),
            "s00000000000000f1",
            "missing-root-surface",
            std::process::id(),
            unused_port(),
        );
        let missing_root = tmp.path().join("does-not-exist-root");
        entry.root = missing_root.clone();

        let err = super::entry_matches_folder(&entry, &canonical_target)
            .expect_err("missing entry root must fail canonicalization");
        assert!(
            err.contains("cannot canonicalize root"),
            "expected canonicalize error, got: {err}"
        );
        assert!(
            err.contains(&missing_root.display().to_string()),
            "error should name missing root path: {err}"
        );
        assert!(
            err.contains("missing-root-surface") && err.contains("s00000000000000f1"),
            "error should name surface name and id: {err}"
        );
    }

    #[test]
    fn find_live_surface_for_tell_fails_loudly_when_registered_root_is_missing() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let reg_dir = tmp.path().join("registry");
        let target_folder = tmp.path().join("target");
        std::fs::create_dir_all(&reg_dir).expect("mkdir reg");
        std::fs::create_dir_all(&target_folder).expect("mkdir target");
        let canonical_target = std::fs::canonicalize(&target_folder).expect("canonicalize target");

        let peer = SilentPeer::start();
        let mut entry = test_entry(
            tmp.path(),
            "s00000000000000f2",
            "vanished-root",
            std::process::id(),
            peer.port,
        );
        let missing_root = tmp.path().join("removed-workspace");
        entry.root = missing_root.clone();
        write_entry(&reg_dir, &entry).expect("write entry");

        let err_by_folder = super::find_live_surface_for_tell(
            &reg_dir,
            None,
            &canonical_target,
            Some("s00000000000000f2"),
        )
        .expect_err("lookup by folder must fail when registered root cannot be canonicalized");
        assert!(
            err_by_folder.contains(&missing_root.display().to_string())
                && err_by_folder.contains("vanished-root"),
            "expected missing root error, got: {err_by_folder}"
        );

        let err_by_name_and_folder = super::find_live_surface_for_tell(
            &reg_dir,
            Some("vanished-root"),
            &canonical_target,
            Some("s00000000000000f2"),
        )
        .expect_err("lookup by name+folder must fail when registered root cannot be canonicalized");
        assert!(
            err_by_name_and_folder.contains(&missing_root.display().to_string())
                && err_by_name_and_folder.contains("vanished-root"),
            "expected missing root error, got: {err_by_name_and_folder}"
        );
    }
}
