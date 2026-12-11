use std::collections::{HashMap, HashSet};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use blyte_agent::sandbox::validate_surface_id;
use serde::{Deserialize, Serialize};

use crate::surface_dir::{pid_exists, probe, validate_surface_name, Liveness};
use crate::surface_version::SurfaceRuntimeInfo;

const PEER_PROBE_TIMEOUT: Duration = Duration::from_millis(250);
const MAX_HEALTH_RESPONSE_BYTES: usize = 16 * 1024;
const LIVE_ENTRY_CACHE_TTL: Duration = Duration::from_secs(5);
const LIVE_ENTRY_CACHE_MAX: usize = 256;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(0);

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

#[derive(Clone, Copy)]
struct CachedLiveEntry {
    pid: u32,
    port: u16,
    verified_at: Instant,
}

fn live_entry_cache() -> &'static Mutex<HashMap<(PathBuf, String), CachedLiveEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<(PathBuf, String), CachedLiveEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_live_entry(dir: &Path, entry: &RegistryEntry, now: Instant) {
    if let Ok(mut cache) = live_entry_cache().lock() {
        let key = (dir.to_path_buf(), entry.id.clone());
        if cache.len() >= LIVE_ENTRY_CACHE_MAX && !cache.contains_key(&key) {
            cache.retain(|_, cached| {
                now.saturating_duration_since(cached.verified_at) < LIVE_ENTRY_CACHE_TTL
            });
            if cache.len() >= LIVE_ENTRY_CACHE_MAX {
                cache.clear();
            }
        }
        cache.insert(
            key,
            CachedLiveEntry {
                pid: entry.pid,
                port: entry.port,
                verified_at: now,
            },
        );
    }
}

fn is_cached_live(dir: &Path, entry: &RegistryEntry, now: Instant) -> bool {
    let Ok(cache) = live_entry_cache().lock() else {
        return false;
    };
    let key = (dir.to_path_buf(), entry.id.clone());
    cache.get(&key).is_some_and(|cached| {
        cached.pid == entry.pid
            && cached.port == entry.port
            && now.saturating_duration_since(cached.verified_at) < LIVE_ENTRY_CACHE_TTL
    })
}

fn evict_live_entry(dir: &Path, id: &str) {
    if let Ok(mut cache) = live_entry_cache().lock() {
        cache.remove(&(dir.to_path_buf(), id.to_string()));
    }
}

/// Drops any cached liveness verification for `id` so the next lookup probes fresh.
pub fn invalidate_live_entry_cache(id: &str) {
    if let Ok(mut cache) = live_entry_cache().lock() {
        cache.retain(|(_, cached_id), _| cached_id != id);
    }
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
    let Some(status_line) = head.lines().next() else {
        return PeerHealth::NotRunning;
    };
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
) -> Result<HashMap<PeerEndpoint, PeerHealth>, String>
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
        return Ok(results);
    }

    if !to_probe.is_empty() {
        let probe_ref = &probe_fn;
        let probed: Vec<(PeerEndpoint, Result<PeerHealth, String>)> = std::thread::scope(|scope| {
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
                    let health = handle.join().map_err(|payload| {
                        let detail = payload
                            .downcast_ref::<&str>()
                            .copied()
                            .or_else(|| payload.downcast_ref::<String>().map(String::as_str));
                        match detail {
                            Some(msg) => format!(
                                "peer health probe thread panicked for pid {} port {}: {msg}",
                                endpoint.pid, endpoint.port
                            ),
                            None => format!(
                                "peer health probe thread panicked for pid {} port {}",
                                endpoint.pid, endpoint.port
                            ),
                        }
                    });
                    (endpoint, health)
                })
                .collect()
        });
        for (endpoint, health) in probed {
            results.insert(endpoint, health?);
        }
    }

    Ok(results)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SurfaceState {
    Idle,
    Working,
    Approval,
    Replied,
}

impl SurfaceState {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Approval => "approval",
            Self::Replied => "replied",
        }
    }

    pub fn display_label(&self) -> &'static str {
        match self {
            Self::Idle => "idle",
            Self::Working => "working",
            Self::Approval => "waiting on you (approval)",
            Self::Replied => "waiting on you (replied)",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryEntry {
    pub id: String,
    pub name: String,
    pub root: PathBuf,
    pub branch: Option<String>,
    pub pid: u32,
    pub port: u16,
    pub started_at: u64,
    pub doing: String,
    pub state: SurfaceState,
    #[serde(flatten)]
    pub runtime: SurfaceRuntimeInfo,
}

pub fn state_dir() -> Result<PathBuf, String> {
    crate::registry::state_dir().ok_or_else(|| {
        "cannot find the blyte state directory: set BLYTE_STATE_DIR, XDG_STATE_HOME or HOME"
            .to_string()
    })
}

pub fn registry_dir() -> Result<PathBuf, String> {
    state_dir().map(|dir| dir.join("surfaces"))
}

pub fn entry_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.json"))
}

pub fn write_entry(dir: &Path, entry: &RegistryEntry) -> Result<(), String> {
    validate_surface_id(&entry.id)?;
    validate_surface_name(&entry.name)?;
    entry.runtime.validate()?;
    std::fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    let dest = entry_path(dir, &entry.id);
    let mut json = serde_json::to_string_pretty(entry)
        .map_err(|e| format!("failed to serialize {}: {e}", dest.display()))?;
    json.push('\n');
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{}.tmp.{}.{seq}", entry.id, std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp)
        .map_err(|e| format!("failed to create {}: {e}", tmp.display()))?;
    if let Err(e) = file.write_all(json.as_bytes()) {
        drop(file);
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("failed to write {}: {e}", tmp.display()));
    }
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Err(e) = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!(
                "failed to set permissions on {}: {e}",
                tmp.display()
            ));
        }
    }
    if let Err(e) = std::fs::rename(&tmp, &dest) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "failed to rename {} to {}: {e}",
            tmp.display(),
            dest.display()
        ));
    }
    Ok(())
}

pub fn remove_entry(dir: &Path, id: &str) -> Result<(), String> {
    evict_live_entry(dir, id);
    let path = entry_path(dir, id);
    match std::fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("failed to remove {}: {e}", path.display())),
    }
}

/// Reads and validates a single surface registry entry by `id` without scanning `dir`.
pub fn read_entry(dir: &Path, id: &str) -> Result<Option<RegistryEntry>, String> {
    if validate_surface_id(id).is_err() {
        return Ok(None);
    }
    let path = entry_path(dir, id);
    let bytes = match std::fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let Ok(entry) = serde_json::from_slice::<RegistryEntry>(&bytes) else {
        return Ok(None);
    };
    if entry.id != id || entry.runtime.validate().is_err() {
        return Ok(None);
    }
    Ok(Some(entry))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreadableRecord {
    pub path: PathBuf,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RegistryEntries {
    pub entries: Vec<RegistryEntry>,
    pub unreadable: Vec<UnreadableRecord>,
}

pub fn report_unreadable(unreadable: &[UnreadableRecord], err: &mut dyn Write) {
    for record in unreadable {
        let _ = writeln!(
            err,
            "blyte: skipped surface record {}: {}",
            record.path.display(),
            record.reason
        );
    }
    if !unreadable.is_empty() {
        let _ = err.flush();
    }
}

pub fn read_entries(dir: &Path) -> Result<RegistryEntries, String> {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(RegistryEntries::default()),
        Err(e) => return Err(format!("failed to read {}: {e}", dir.display())),
    };
    let mut entries = Vec::new();
    let mut unreadable = Vec::new();
    for item in read_dir {
        let item = item.map_err(|e| format!("failed to read {}: {e}", dir.display()))?;
        let path = item.path();
        let file_name = item.file_name();
        let lossy = file_name.to_string_lossy();
        if !lossy.ends_with(".json") {
            continue;
        }
        let Some(name_str) = file_name.to_str() else {
            return Err(format!("invalid registry entry path: {}", path.display()));
        };
        let Some(stem) = name_str.strip_suffix(".json") else {
            continue;
        };
        // A surface removes its entry when it exits, which can happen between the listing above
        // and this read: that surface is no longer running, so it is not in the result.
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
        };
        let entry: RegistryEntry = match serde_json::from_slice(&bytes) {
            Ok(entry) => entry,
            Err(e) => {
                unreadable.push(UnreadableRecord {
                    path,
                    reason: e.to_string(),
                });
                continue;
            }
        };
        if entry.id != stem {
            unreadable.push(UnreadableRecord {
                path,
                reason: format!("has id {}, expected {stem}", entry.id),
            });
            continue;
        }
        if let Err(reason) = entry.runtime.validate() {
            unreadable.push(UnreadableRecord { path, reason });
            continue;
        }
        entries.push(entry);
    }
    entries.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.id.cmp(&b.id))
    });
    unreadable.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(RegistryEntries {
        entries,
        unreadable,
    })
}

pub fn live_entries(dir: &Path) -> Result<RegistryEntries, String> {
    let read = read_entries(dir)?;
    let mut live = Vec::with_capacity(read.entries.len());
    for entry in read.entries {
        match probe(entry.pid, entry.port, &entry.id) {
            Liveness::Running | Liveness::Unknown => live.push(entry),
            Liveness::NotRunning => remove_entry(dir, &entry.id)?,
        }
    }
    Ok(RegistryEntries {
        entries: live,
        unreadable: read.unreadable,
    })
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
    let probed = probe_peers_concurrently_with(&peers, self_id, PEER_PROBE_TIMEOUT, probe_fn)?;

    let now = Instant::now();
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
            Liveness::Running => {
                cache_live_entry(dir, &entry, now);
                live.push(entry);
            }
            Liveness::Unknown => live.push(entry),
            Liveness::NotRunning => remove_entry(dir, &entry.id)?,
        }
    }
    Ok(RegistryEntries {
        entries: live,
        unreadable: read.unreadable,
    })
}

/// Lists live surface registry entries by probing distinct endpoints in parallel.
pub fn live_entries_parallel(dir: &Path, self_id: Option<&str>) -> Result<RegistryEntries, String> {
    live_entries_parallel_with(dir, self_id, probe_peer_health)
}

fn live_entry_with<F>(
    dir: &Path,
    id: &str,
    self_id: Option<&str>,
    probe_fn: F,
) -> Result<Option<RegistryEntry>, String>
where
    F: Fn(u16, Duration) -> PeerHealth,
{
    let Some(entry) = read_entry(dir, id)? else {
        evict_live_entry(dir, id);
        return Ok(None);
    };
    if entry.port == 0 || !pid_exists(entry.pid) {
        remove_entry(dir, &entry.id)?;
        return Ok(None);
    }
    if self_id == Some(entry.id.as_str()) && entry.pid == std::process::id() {
        return Ok(Some(entry));
    }
    let now = Instant::now();
    if is_cached_live(dir, &entry, now) {
        return Ok(Some(entry));
    }
    let health = probe_fn(entry.port, PEER_PROBE_TIMEOUT);
    match peer_liveness(&health, &entry.id) {
        Liveness::Running => {
            cache_live_entry(dir, &entry, Instant::now());
            Ok(Some(entry))
        }
        Liveness::Unknown => Ok(Some(entry)),
        Liveness::NotRunning => {
            remove_entry(dir, &entry.id)?;
            Ok(None)
        }
    }
}

/// Looks up a single live surface registry entry by `id`, skipping self-probing when `self_id` matches.
pub fn live_entry_for_self(
    dir: &Path,
    id: &str,
    self_id: Option<&str>,
) -> Result<Option<RegistryEntry>, String> {
    live_entry_with(dir, id, self_id, probe_peer_health)
}

/// Looks up a single live surface registry entry by `id` without scanning or probing peers.
pub fn live_entry(dir: &Path, id: &str) -> Result<Option<RegistryEntry>, String> {
    live_entry_for_self(dir, id, None)
}

pub fn find_by_name(dir: &Path, name: &str) -> Result<RegistryEntry, String> {
    let listing = live_entries(dir)?;
    let mut matches: Vec<RegistryEntry> = listing
        .entries
        .into_iter()
        .filter(|entry| entry.name == name || entry.id == name)
        .collect();
    match matches.len() {
        0 => {
            if listing.unreadable.is_empty() {
                Err(format!("no running surface named {name}"))
            } else {
                let paths: Vec<String> = listing
                    .unreadable
                    .iter()
                    .map(|record| record.path.display().to_string())
                    .collect();
                let label = if paths.len() == 1 {
                    "skipped unreadable surface record"
                } else {
                    "skipped unreadable surface records"
                };
                Err(format!(
                    "no running surface named {name} ({label}: {})",
                    paths.join(", ")
                ))
            }
        }
        1 => Ok(matches.remove(0)),
        _ => {
            let ids: Vec<&str> = matches.iter().map(|e| e.id.as_str()).collect();
            Err(format!(
                "more than one running surface is named {name}; use an id: {}",
                ids.join(", ")
            ))
        }
    }
}

pub fn first_line(text: &str) -> String {
    for line in text.lines() {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            return trimmed.chars().take(120).collect();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::sync::Arc;
    use std::thread;

    struct CountingHealthServer {
        port: u16,
        accepted: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl CountingHealthServer {
        fn start(surface_id: &str) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(AtomicUsize::new(0));
            let accepted_bg = Arc::clone(&accepted);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let body = format!(r#"{{"surface_id":"{surface_id}"}}"#);
            let handle = thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = stream else {
                        break;
                    };
                    accepted_bg.fetch_add(1, Ordering::Relaxed);
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut req = Vec::new();
                    let mut buf = [0u8; 512];
                    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                        }
                    }
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                    let _ = stream.flush();
                }
            });
            Self {
                port,
                accepted,
                stop,
                handle: Some(handle),
            }
        }

        fn accepted_count(&self) -> usize {
            self.accepted.load(Ordering::Relaxed)
        }
    }

    impl Drop for CountingHealthServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    struct SilentPeer {
        port: u16,
        accepted: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<thread::JoinHandle<()>>,
    }

    impl SilentPeer {
        fn start() -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(AtomicUsize::new(0));
            let accepted_bg = Arc::clone(&accepted);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let handle = thread::spawn(move || {
                let mut held = Vec::new();
                for stream in listener.incoming() {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(stream) = stream else {
                        break;
                    };
                    accepted_bg.fetch_add(1, Ordering::Relaxed);
                    held.push(stream);
                }
                drop(held);
            });
            Self {
                port,
                accepted,
                stop,
                handle: Some(handle),
            }
        }

        fn accepted_count(&self) -> usize {
            self.accepted.load(Ordering::Relaxed)
        }
    }

    impl Drop for SilentPeer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn closed_port() -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    }

    fn dead_pid() -> u32 {
        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn true");
        let pid = child.id();
        let _ = child.wait();
        pid
    }

    fn sample_entry(dir: &Path, id: &str, name: &str, pid: u32, port: u16) -> RegistryEntry {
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
            runtime: SurfaceRuntimeInfo::current().unwrap(),
        }
    }

    #[test]
    fn read_entry_returns_none_for_missing_invalid_corrupt_or_mismatched_id() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();

        assert_eq!(read_entry(dir, "s00000000000000aa").unwrap(), None);
        assert_eq!(read_entry(dir, "../escape").unwrap(), None);
        assert_eq!(read_entry(dir, "not-a-valid-id").unwrap(), None);

        let corrupt_id = "s00000000000000bb";
        std::fs::write(entry_path(dir, corrupt_id), "{").unwrap();
        assert_eq!(read_entry(dir, corrupt_id).unwrap(), None);
        assert!(entry_path(dir, corrupt_id).exists());

        let mismatched_id = "s00000000000000cc";
        let wrong = sample_entry(
            dir,
            "s00000000000000dd",
            "wrong",
            std::process::id(),
            closed_port(),
        );
        std::fs::write(
            entry_path(dir, mismatched_id),
            serde_json::to_string_pretty(&wrong).unwrap(),
        )
        .unwrap();
        assert_eq!(read_entry(dir, mismatched_id).unwrap(), None);
        assert!(entry_path(dir, mismatched_id).exists());

        let valid_id = "s00000000000000ee";
        let valid = sample_entry(dir, valid_id, "valid", std::process::id(), 18080);
        write_entry(dir, &valid).unwrap();
        assert_eq!(read_entry(dir, valid_id).unwrap(), Some(valid));
    }

    #[test]
    fn live_entry_resolves_target_without_probing_peers_and_caches_within_ttl() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = std::process::id();

        let target_id = "s00000000000001a1";
        let target_server = CountingHealthServer::start(target_id);
        let target_entry = sample_entry(dir, target_id, "target", pid, target_server.port);
        write_entry(dir, &target_entry).unwrap();

        let silent_peers: Vec<SilentPeer> = (0..4).map(|_| SilentPeer::start()).collect();
        for (idx, peer) in silent_peers.iter().enumerate() {
            let id = format!("s00000000000001b{idx}");
            let entry = sample_entry(dir, &id, &format!("silent-{idx}"), pid, peer.port);
            write_entry(dir, &entry).unwrap();
        }
        let dead_peer_id = "s00000000000001c0";
        write_entry(
            dir,
            &sample_entry(dir, dead_peer_id, "dead-peer", dead_pid(), closed_port()),
        )
        .unwrap();

        let started = Instant::now();
        let first = live_entry(dir, target_id).unwrap();
        let elapsed = started.elapsed();
        assert_eq!(first, Some(target_entry.clone()));
        assert_eq!(target_server.accepted_count(), 1);
        assert!(
            elapsed < Duration::from_millis(500),
            "direct lookup should not wait for silent peers, took {elapsed:?}"
        );
        for peer in &silent_peers {
            assert_eq!(peer.accepted_count(), 0);
        }
        assert!(entry_path(dir, dead_peer_id).exists());

        let second = live_entry(dir, target_id).unwrap();
        assert_eq!(second, Some(target_entry.clone()));
        assert_eq!(
            target_server.accepted_count(),
            1,
            "second lookup within TTL should reuse cached liveness without probing"
        );

        invalidate_live_entry_cache(target_id);
        let third = live_entry(dir, target_id).unwrap();
        assert_eq!(third, Some(target_entry));
        assert_eq!(
            target_server.accepted_count(),
            2,
            "cache invalidation must force a fresh health probe"
        );
    }

    #[test]
    fn live_entry_cleans_up_dead_pid_closed_port_and_mismatched_surface_id() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();

        assert_eq!(live_entry(dir, "s00000000000002a0").unwrap(), None);

        let dead_id = "s00000000000002a1";
        let silent = SilentPeer::start();
        write_entry(
            dir,
            &sample_entry(dir, dead_id, "dead", dead_pid(), silent.port),
        )
        .unwrap();
        assert_eq!(live_entry(dir, dead_id).unwrap(), None);
        assert!(!entry_path(dir, dead_id).exists());
        assert_eq!(silent.accepted_count(), 0);

        let closed_id = "s00000000000002a2";
        write_entry(
            dir,
            &sample_entry(dir, closed_id, "closed", std::process::id(), closed_port()),
        )
        .unwrap();
        assert_eq!(live_entry(dir, closed_id).unwrap(), None);
        assert!(!entry_path(dir, closed_id).exists());

        let wrong_id = "s00000000000002a3";
        let wrong_server = CountingHealthServer::start("s00000000000002ff");
        write_entry(
            dir,
            &sample_entry(
                dir,
                wrong_id,
                "wrong",
                std::process::id(),
                wrong_server.port,
            ),
        )
        .unwrap();
        assert_eq!(live_entry(dir, wrong_id).unwrap(), None);
        assert!(!entry_path(dir, wrong_id).exists());
    }

    #[test]
    fn live_entry_for_self_skips_tcp_probe() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let self_id = "s00000000000003a1";
        let self_peer = SilentPeer::start();
        let entry = sample_entry(dir, self_id, "self", std::process::id(), self_peer.port);
        write_entry(dir, &entry).unwrap();

        let got = live_entry_for_self(dir, self_id, Some(self_id)).unwrap();
        assert_eq!(got, Some(entry));
        assert_eq!(self_peer.accepted_count(), 0);
    }

    #[test]
    fn live_entries_parallel_probes_stalled_peers_concurrently_and_skips_self() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let pid = std::process::id();

        let self_id = "s00000000000004a0";
        let self_peer = SilentPeer::start();
        write_entry(
            dir,
            &sample_entry(dir, self_id, "self", pid, self_peer.port),
        )
        .unwrap();

        let stalled: Vec<SilentPeer> = (0..6).map(|_| SilentPeer::start()).collect();
        for (idx, peer) in stalled.iter().enumerate() {
            let id = format!("s00000000000004b{idx}");
            write_entry(
                dir,
                &sample_entry(dir, &id, &format!("s{idx}"), pid, peer.port),
            )
            .unwrap();
        }

        let started = Instant::now();
        let listing = live_entries_parallel(dir, Some(self_id)).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(listing.entries.len(), 7);
        assert_eq!(self_peer.accepted_count(), 0);
        for peer in &stalled {
            assert_eq!(peer.accepted_count(), 1);
        }
        assert!(
            elapsed < Duration::from_millis(1200),
            "expected concurrent probes (~250ms) instead of serial (~1500ms+), took {elapsed:?}"
        );
    }

    #[test]
    fn probe_peer_health_rejects_response_missing_status_line() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let target_id = "s00000000000005a1";
        let raw_response = format!("\r\n\r\n{{\"surface_id\":\"{target_id}\"}}");
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let mut req = Vec::new();
                let mut buf = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                stream.write_all(raw_response.as_bytes()).unwrap();
                stream.flush().unwrap();
            }
        });

        assert_eq!(
            probe_peer_health(port, PEER_PROBE_TIMEOUT),
            PeerHealth::NotRunning
        );

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_entry(
            dir,
            &sample_entry(dir, target_id, "missing-status", std::process::id(), port),
        )
        .unwrap();
        assert_eq!(live_entry(dir, target_id).unwrap(), None);
        assert!(!entry_path(dir, target_id).exists());

        server.join().unwrap();
    }

    #[test]
    fn probe_peers_concurrently_and_live_entries_parallel_fail_when_probe_thread_panics() {
        let pid = std::process::id();
        let l1 = TcpListener::bind("127.0.0.1:0").unwrap();
        let l2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let panic_port = l1.local_addr().unwrap().port();
        let ok_port = l2.local_addr().unwrap().port();
        drop((l1, l2));
        let panic_id = "s00000000000006a1";
        let ok_id = "s00000000000006a2";

        let peers = [(pid, panic_port, panic_id), (pid, ok_port, ok_id)];
        let err =
            probe_peers_concurrently_with(&peers, None, Duration::from_millis(50), |port, _| {
                if port == panic_port {
                    panic!("simulated probe panic");
                }
                PeerHealth::Alive(ok_id.to_string())
            })
            .expect_err("panicking probe thread must return an error");
        assert!(err.contains("panicked"), "unexpected error: {err}");
        assert!(err.contains(&pid.to_string()), "unexpected error: {err}");
        assert!(
            err.contains(&panic_port.to_string()),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("simulated probe panic"),
            "unexpected error: {err}"
        );

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write_entry(
            dir,
            &sample_entry(dir, panic_id, "panicking-peer", pid, panic_port),
        )
        .unwrap();
        write_entry(dir, &sample_entry(dir, ok_id, "healthy-peer", pid, ok_port)).unwrap();

        let err = live_entries_parallel_with(dir, None, |port, _| {
            if port == panic_port {
                panic!("simulated probe panic");
            }
            PeerHealth::Alive(ok_id.to_string())
        })
        .expect_err("live_entries_parallel_with must fail when a probe thread panics");
        assert!(err.contains("panicked"), "unexpected error: {err}");
        assert!(err.contains(&pid.to_string()), "unexpected error: {err}");
        assert!(
            err.contains(&panic_port.to_string()),
            "unexpected error: {err}"
        );
        assert!(
            err.contains("simulated probe panic"),
            "unexpected error: {err}"
        );
        assert!(entry_path(dir, panic_id).exists());
        assert!(entry_path(dir, ok_id).exists());
    }
}
