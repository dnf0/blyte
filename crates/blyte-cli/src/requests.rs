use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{BufWriter, ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::cli::ReviewVerdict;
use crate::combine::{CombineCheck, CombineRecord, CombineState, CombinedRun};
use crate::serve::Surface;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readiness {
    Ready,
    Waiting { reasons: Vec<String> },
    Redone,
}

pub trait Publisher: Send + Sync {
    fn push_branch(
        &self,
        root: &Path,
        branch: &str,
        expected_remote_sha: Option<&str>,
    ) -> Result<(), String>;
    fn open_pull_request(
        &self,
        root: &Path,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String>;
    fn edit_pull_request(
        &self,
        root: &Path,
        pr_url: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        let _ = (root, pr_url, title, body);
        Err("updating an open pull request is not supported by this publisher".to_string())
    }
}

pub struct RealPublisher;

impl Publisher for RealPublisher {
    fn push_branch(
        &self,
        root: &Path,
        branch: &str,
        expected_remote_sha: Option<&str>,
    ) -> Result<(), String> {
        crate::publish::push_branch(root, branch, expected_remote_sha)
    }

    fn open_pull_request(
        &self,
        root: &Path,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        crate::publish::open_pull_request(root, branch, title, body)
    }

    fn edit_pull_request(
        &self,
        root: &Path,
        pr_url: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        crate::publish::edit_pull_request(root, pr_url, title, body)
    }
}

#[derive(Default)]
struct RequestsInner {
    running: HashSet<String>,
    publishing: HashSet<String>,
    landing: HashSet<String>,
}

pub struct PublishGuard {
    state: Arc<RequestsState>,
    request: String,
}

impl Drop for PublishGuard {
    fn drop(&mut self) {
        let mut inner = self.state.lock_inner();
        inner.publishing.remove(&self.request);
    }
}

/// Guard keeping a request marked as landing until the background land finishes.
pub struct LandGuard {
    state: Arc<RequestsState>,
    request: String,
}

impl Drop for LandGuard {
    fn drop(&mut self) {
        let mut inner = self.state.lock_inner();
        inner.landing.remove(&self.request);
        self.state.cv.notify_all();
    }
}

pub struct RequestsState {
    inner: Mutex<RequestsInner>,
    cv: Condvar,
}

impl Default for RequestsState {
    fn default() -> Self {
        Self::new()
    }
}

impl RequestsState {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(RequestsInner::default()),
            cv: Condvar::new(),
        }
    }

    fn lock_inner(&self) -> MutexGuard<'_, RequestsInner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn is_combining(&self, request: &str) -> bool {
        self.lock_inner().running.contains(request)
    }

    /// Returns whether a background land is currently in flight for `request`.
    pub fn is_landing(&self, request: &str) -> bool {
        self.lock_inner().landing.contains(request)
    }

    pub fn try_begin_publish(self: &Arc<Self>, request: &str) -> Option<PublishGuard> {
        let mut inner = self.lock_inner();
        if inner.landing.contains(request) || !inner.publishing.insert(request.to_string()) {
            return None;
        }
        Some(PublishGuard {
            state: Arc::clone(self),
            request: request.to_string(),
        })
    }

    /// Acquires an exclusive in-flight landing guard for `request`, refusing if a publish or land is already running.
    pub fn try_begin_land(self: &Arc<Self>, request: &str) -> Option<LandGuard> {
        let mut inner = self.lock_inner();
        if inner.publishing.contains(request) || !inner.landing.insert(request.to_string()) {
            return None;
        }
        Some(LandGuard {
            state: Arc::clone(self),
            request: request.to_string(),
        })
    }

    pub fn wait_for_idle(&self, request: &str) {
        let mut inner = self.lock_inner();
        while inner.running.contains(request) {
            inner = self.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }

    /// Blocks until any in-flight background land for `request` finishes, returning an error if the requests state lock is poisoned.
    pub fn wait_for_land_idle(&self, request: &str) -> Result<(), String> {
        let mut inner = self.inner.lock().map_err(|e| {
            format!("requests state lock poisoned while waiting for land of `{request}`: {e}")
        })?;
        while inner.landing.contains(request) {
            inner = self.cv.wait(inner).map_err(|e| {
                format!("requests state lock poisoned while waiting for land of `{request}`: {e}")
            })?;
        }
        Ok(())
    }

    pub fn wait_all_idle(&self) {
        let mut inner = self.lock_inner();
        while !inner.running.is_empty() {
            inner = self.cv.wait(inner).unwrap_or_else(|e| e.into_inner());
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CommitSummary {
    pub sha: String,
    pub subject: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublishedRecord {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pushed_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pull_request_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_head: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<u64>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AttemptResult {
    Combined,
    Conflict,
    CheckFailed,
    Error,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AttemptRecord {
    pub runs: Vec<CombinedRun>,
    pub result: AttemptResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    pub reported: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RequestStatus {
    pub request: String,
    pub runs: Vec<String>,
    pub left_out: Vec<String>,
    pub state: String,
    pub waiting_reasons: Vec<String>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub commits: Vec<CommitSummary>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub check: Option<CombineCheck>,
    pub conflicting_run: Option<String>,
    pub conflicting_files: Vec<String>,
    pub failing_step: Option<String>,
    pub output_tail: Option<String>,
    pub error: Option<String>,
    pub suggested_title: Option<String>,
    pub suggested_body: Option<String>,
    pub pushed: bool,
    pub landed: bool,
    pub landing: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub landed_reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_at: Option<u64>,
    pub pull_request_url: Option<String>,
    pub started_by: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RequestActionError {
    BadRequest(String),
    NotOwned(String),
    Conflict(String),
    Internal(String),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PollMetrics {
    pub(crate) start_dir_scans: usize,
    pub(crate) start_file_parses: usize,
    pub(crate) git_branch_batch_calls: usize,
    pub(crate) git_subject_batch_calls: usize,
    pub(crate) git_subject_cache_hits: usize,
    pub(crate) ref_tips_snapshot_loads: usize,
}

#[derive(Clone)]
struct RawStartRunInfo {
    id: String,
    file_id: String,
    exact_id_match: bool,
    request: Option<String>,
    surface: Option<String>,
    started_by: Option<String>,
    base: Option<String>,
    base_sha: Option<String>,
    started_at: u64,
    is_research_field: bool,
    is_edit: bool,
}

#[derive(Clone)]
struct CachedStartFile {
    mtime: SystemTime,
    len: u64,
    info: RawStartRunInfo,
}

const START_INDEX_MTIME_SAFETY_WINDOW: Duration = Duration::from_secs(2);
const START_INDEX_CACHE_MAX_ENTRIES: usize = 256;

#[derive(Clone)]
struct CachedStartIndex {
    dir_mtime: SystemTime,
    index: Arc<StartIndex>,
}

type StartIndexCacheMap = HashMap<(PathBuf, bool), CachedStartIndex>;

static START_FILE_CACHE: OnceLock<Mutex<HashMap<PathBuf, CachedStartFile>>> = OnceLock::new();
static START_INDEX_CACHE: OnceLock<Mutex<StartIndexCacheMap>> = OnceLock::new();
static COMMIT_SUBJECT_CACHE: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();

fn start_file_cache() -> &'static Mutex<HashMap<PathBuf, CachedStartFile>> {
    START_FILE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn start_index_cache() -> &'static Mutex<StartIndexCacheMap> {
    START_INDEX_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn commit_subject_cache() -> &'static Mutex<HashMap<String, String>> {
    COMMIT_SUBJECT_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
fn clear_start_index_cache() {
    if let Ok(mut cache) = start_index_cache().lock() {
        cache.clear();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct StartRunInfo {
    pub(crate) id: String,
    pub(crate) request: Option<String>,
    pub(crate) surface: Option<String>,
    pub(crate) started_by: Option<String>,
    pub(crate) base: Option<String>,
    pub(crate) base_sha: Option<String>,
    pub(crate) started_at: u64,
    pub(crate) is_research: bool,
    pub(crate) is_edit: bool,
}

fn is_research_field(val: &serde_json::Value) -> bool {
    val.get("research")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
        || val
            .get("tags")
            .and_then(|v| v.as_array())
            .is_some_and(|arr| arr.iter().any(|t| t.as_str() == Some("research")))
}

fn parse_start_file_raw(path: &Path) -> Result<RawStartRunInfo, String> {
    let content = std::fs::read_to_string(path)
        .map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&content)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    let file_id = path
        .file_name()
        .and_then(|n| n.to_str())
        .and_then(|n| n.strip_suffix(".start.json"))
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("invalid start file name: {}", path.display()))?;
    let canonical_id = if let Some(id_val) = val.get("id") {
        let field_id = id_val.as_str().ok_or_else(|| {
            format!(
                "start file {} has non-string id {id_val}, expected {file_id}",
                path.display()
            )
        })?;
        if field_id != file_id && !field_id.eq_ignore_ascii_case(file_id) {
            return Err(format!(
                "start file {} has id {field_id} which differs from file name id {file_id}",
                path.display()
            ));
        }
        field_id
    } else {
        file_id
    };
    let exact_id_match = canonical_id == file_id;
    let request = match val.get("request") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "start file {} has non-string request field",
                path.display()
            ));
        }
    };
    let surface = match val.get("surface") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "start file {} has non-string surface field",
                path.display()
            ));
        }
    };
    let started_by = match val.get("started_by") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) if !s.is_empty() => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "{}: started_by must be a surface name",
                path.display()
            ));
        }
    };
    let base = match val.get("base") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => {
            return Err(format!(
                "start file {} has non-string base field",
                path.display()
            ));
        }
    };
    let base_sha = val
        .get("base_sha")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let is_research_field = is_research_field(&val);
    let is_edit = val.get("kind").and_then(|v| v.as_str()) == Some("edit");
    let started_at = match val.get("started_at") {
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("start file {} has non-numeric started_at", path.display()))?,
        None => 0,
    };
    Ok(RawStartRunInfo {
        id: canonical_id.to_string(),
        file_id: file_id.to_string(),
        exact_id_match,
        request,
        surface,
        started_by,
        base,
        base_sha,
        started_at,
        is_research_field,
        is_edit,
    })
}

fn start_file_request_if_parseable(path: &Path) -> Option<Option<String>> {
    let content = std::fs::read_to_string(path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&content).ok()?;
    val.as_object()?;
    match val.get("request") {
        None | Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(s)) => Some(Some(s.clone())),
        Some(_) => None,
    }
}

fn lock_start_file_cache(
    cache: &Mutex<HashMap<PathBuf, CachedStartFile>>,
) -> Result<MutexGuard<'_, HashMap<PathBuf, CachedStartFile>>, String> {
    cache
        .lock()
        .map_err(|_| "start file cache lock is poisoned".to_string())
}

fn lock_start_index_cache(
    cache: &Mutex<StartIndexCacheMap>,
) -> Result<MutexGuard<'_, StartIndexCacheMap>, String> {
    cache
        .lock()
        .map_err(|_| "start index cache lock is poisoned".to_string())
}

fn is_dir_mtime_stable(dir_mtime: SystemTime, now: SystemTime) -> bool {
    now.duration_since(dir_mtime)
        .is_ok_and(|age| age >= START_INDEX_MTIME_SAFETY_WINDOW)
}

fn lock_commit_subject_cache(
    cache: &Mutex<HashMap<String, String>>,
) -> Result<MutexGuard<'_, HashMap<String, String>>, String> {
    cache
        .lock()
        .map_err(|_| "commit subject cache lock is poisoned".to_string())
}

fn parse_start_file_cached_in(
    cache_lock: &Mutex<HashMap<PathBuf, CachedStartFile>>,
    path: &Path,
    metrics: &mut PollMetrics,
) -> Result<RawStartRunInfo, String> {
    let stamp = std::fs::metadata(path)
        .ok()
        .and_then(|meta| meta.modified().ok().map(|mtime| (mtime, meta.len())));
    if let Some((mtime, len)) = stamp {
        let cache = lock_start_file_cache(cache_lock)?;
        if let Some(entry) = cache.get(path) {
            if entry.mtime == mtime && entry.len == len {
                return Ok(entry.info.clone());
            }
        }
    }
    metrics.start_file_parses += 1;
    let info = parse_start_file_raw(path)?;
    if let Some((mtime, len)) = stamp {
        let mut cache = lock_start_file_cache(cache_lock)?;
        if cache.len() >= 4096 && !cache.contains_key(path) {
            cache.clear();
        }
        cache.insert(
            path.to_path_buf(),
            CachedStartFile {
                mtime,
                len,
                info: info.clone(),
            },
        );
    }
    Ok(info)
}

fn parse_start_file_cached(
    path: &Path,
    metrics: &mut PollMetrics,
) -> Result<RawStartRunInfo, String> {
    parse_start_file_cached_in(start_file_cache(), path, metrics)
}

fn parse_start_file(wt_dir: &Path, path: &Path) -> Result<StartRunInfo, String> {
    let mut metrics = PollMetrics::default();
    let raw = parse_start_file_cached(path, &mut metrics)?;
    let has_report = wt_dir.join(format!("{}.report.md", raw.id)).exists()
        || (!raw.exact_id_match && wt_dir.join(format!("{}.report.md", raw.file_id)).exists());
    Ok(StartRunInfo {
        id: raw.id,
        request: raw.request,
        surface: raw.surface,
        started_by: raw.started_by,
        base: raw.base,
        base_sha: raw.base_sha,
        started_at: raw.started_at,
        is_research: raw.is_research_field || has_report,
        is_edit: raw.is_edit,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct StartIndex {
    pub(crate) runs: Vec<StartRunInfo>,
    by_request: BTreeMap<String, Vec<usize>>,
    by_id: HashMap<String, usize>,
    hold_ids: HashSet<String>,
}

impl StartIndex {
    fn load(wt_dir: &Path, metrics: &mut PollMetrics) -> Result<Arc<Self>, String> {
        Self::load_inner(wt_dir, None, false, metrics)
    }

    fn load_lenient(wt_dir: &Path, metrics: &mut PollMetrics) -> Result<Arc<Self>, String> {
        Self::load_inner(wt_dir, None, true, metrics)
    }

    fn load_for_request(
        wt_dir: &Path,
        target_request: &str,
        metrics: &mut PollMetrics,
    ) -> Result<Arc<Self>, String> {
        Self::load_inner(wt_dir, Some(target_request), false, metrics)
    }

    fn load_inner(
        wt_dir: &Path,
        target_request: Option<&str>,
        lenient: bool,
        metrics: &mut PollMetrics,
    ) -> Result<Arc<Self>, String> {
        Self::load_inner_with_cache(
            start_index_cache(),
            wt_dir,
            target_request,
            lenient,
            SystemTime::now(),
            metrics,
        )
    }

    fn load_inner_with_cache(
        cache_lock: &Mutex<StartIndexCacheMap>,
        wt_dir: &Path,
        target_request: Option<&str>,
        lenient: bool,
        now: SystemTime,
        metrics: &mut PollMetrics,
    ) -> Result<Arc<Self>, String> {
        let dir_mtime = std::fs::metadata(wt_dir)
            .ok()
            .and_then(|meta| meta.modified().ok());
        let stable_mtime = dir_mtime.filter(|&mtime| is_dir_mtime_stable(mtime, now));

        if let Some(mtime) = stable_mtime {
            let cache = lock_start_index_cache(cache_lock)?;
            if let Some(entry) = cache.get(&(wt_dir.to_path_buf(), lenient)) {
                if entry.dir_mtime == mtime {
                    return Ok(Arc::clone(&entry.index));
                }
            }
            if lenient {
                if let Some(entry) = cache.get(&(wt_dir.to_path_buf(), false)) {
                    if entry.dir_mtime == mtime {
                        return Ok(Arc::clone(&entry.index));
                    }
                }
            }
        }

        metrics.start_dir_scans += 1;
        let read_dir = match std::fs::read_dir(wt_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok(Arc::new(Self {
                    runs: Vec::new(),
                    by_request: BTreeMap::new(),
                    by_id: HashMap::new(),
                    hold_ids: HashSet::new(),
                }));
            }
            Err(e) => return Err(format!("failed to read {}: {e}", wt_dir.display())),
        };
        let mut start_paths = Vec::new();
        let mut report_ids: HashSet<String> = HashSet::new();
        let mut hold_ids: HashSet<String> = HashSet::new();
        for entry in read_dir {
            let entry =
                entry.map_err(|e| format!("failed to read entry in {}: {e}", wt_dir.display()))?;
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(".start.json") {
                    start_paths.push(path);
                } else if let Some(id) = name.strip_suffix(".report.md") {
                    if !id.is_empty() {
                        report_ids.insert(id.to_ascii_lowercase());
                    }
                } else if let Some(id) = name.strip_suffix(".hold.json") {
                    if !id.is_empty() {
                        hold_ids.insert(id.to_ascii_lowercase());
                    }
                }
            }
        }
        start_paths.sort();

        let mut deduped: Vec<RawStartRunInfo> = Vec::with_capacity(start_paths.len());
        let mut seen_lower: HashMap<String, usize> = HashMap::new();
        let mut skipped_broken = false;
        for path in start_paths {
            let raw = match parse_start_file_cached(&path, metrics) {
                Ok(raw) => raw,
                Err(err) => {
                    if lenient {
                        skipped_broken = true;
                        continue;
                    }
                    if let Some(target_req) = target_request {
                        if let Some(file_req) = start_file_request_if_parseable(&path) {
                            if file_req.as_deref() != Some(target_req) {
                                eprintln!(
                                    "blyte: warning: skipping broken start file {} (unrelated to request {target_req}): {err}",
                                    path.display()
                                );
                                skipped_broken = true;
                                continue;
                            }
                        }
                    }
                    return Err(err);
                }
            };
            let key = raw.id.to_ascii_lowercase();
            if let Some(&existing_idx) = seen_lower.get(&key) {
                let existing = &deduped[existing_idx];
                if (raw.exact_id_match, raw.started_at)
                    > (existing.exact_id_match, existing.started_at)
                {
                    deduped[existing_idx] = raw;
                }
            } else {
                seen_lower.insert(key, deduped.len());
                deduped.push(raw);
            }
        }

        let mut runs = Vec::with_capacity(deduped.len());
        let mut by_request: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut by_id: HashMap<String, usize> = HashMap::with_capacity(deduped.len());
        for raw in deduped {
            let is_research =
                raw.is_research_field || report_ids.contains(&raw.id.to_ascii_lowercase());
            let idx = runs.len();
            if let Some(ref req) = raw.request {
                by_request.entry(req.clone()).or_default().push(idx);
            }
            by_id.insert(raw.id.clone(), idx);
            if !raw.exact_id_match {
                by_id.entry(raw.file_id).or_insert(idx);
            }
            runs.push(StartRunInfo {
                id: raw.id,
                request: raw.request,
                surface: raw.surface,
                started_by: raw.started_by,
                base: raw.base,
                base_sha: raw.base_sha,
                started_at: raw.started_at,
                is_research,
                is_edit: raw.is_edit,
            });
        }
        let index = Arc::new(Self {
            runs,
            by_request,
            by_id,
            hold_ids,
        });
        if let Some(mtime) = stable_mtime {
            let can_cache = target_request.is_none() || (!lenient && !skipped_broken);
            if can_cache {
                let mut cache = lock_start_index_cache(cache_lock)?;
                let cache_key = (wt_dir.to_path_buf(), lenient);
                if cache.len() >= START_INDEX_CACHE_MAX_ENTRIES && !cache.contains_key(&cache_key) {
                    cache.clear();
                }
                cache.insert(
                    cache_key,
                    CachedStartIndex {
                        dir_mtime: mtime,
                        index: Arc::clone(&index),
                    },
                );
            }
        }
        Ok(index)
    }

    fn load_collecting_errors(
        wt_dir: &Path,
        metrics: &mut PollMetrics,
    ) -> Result<(Arc<Self>, Vec<String>), String> {
        metrics.start_dir_scans += 1;
        let read_dir = match std::fs::read_dir(wt_dir) {
            Ok(rd) => rd,
            Err(e) if e.kind() == ErrorKind::NotFound => {
                return Ok((
                    Arc::new(Self {
                        runs: Vec::new(),
                        by_request: BTreeMap::new(),
                        by_id: HashMap::new(),
                        hold_ids: HashSet::new(),
                    }),
                    Vec::new(),
                ));
            }
            Err(e) => return Err(format!("failed to read {}: {e}", wt_dir.display())),
        };
        let mut start_paths = Vec::new();
        let mut report_ids: HashSet<String> = HashSet::new();
        let mut hold_ids: HashSet<String> = HashSet::new();
        for entry in read_dir {
            let entry =
                entry.map_err(|e| format!("failed to read entry in {}: {e}", wt_dir.display()))?;
            let path = entry.path();
            if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                if name.ends_with(".start.json") {
                    start_paths.push(path);
                } else if let Some(id) = name.strip_suffix(".report.md") {
                    if !id.is_empty() {
                        report_ids.insert(id.to_ascii_lowercase());
                    }
                } else if let Some(id) = name.strip_suffix(".hold.json") {
                    if !id.is_empty() {
                        hold_ids.insert(id.to_ascii_lowercase());
                    }
                }
            }
        }
        start_paths.sort();

        let mut deduped: Vec<RawStartRunInfo> = Vec::with_capacity(start_paths.len());
        let mut seen_lower: HashMap<String, usize> = HashMap::new();
        let mut errors = Vec::new();
        for path in start_paths {
            let raw = match parse_start_file_cached(&path, metrics) {
                Ok(raw) => raw,
                Err(err) => {
                    errors.push(err);
                    continue;
                }
            };
            let key = raw.id.to_ascii_lowercase();
            if let Some(&existing_idx) = seen_lower.get(&key) {
                let existing = &deduped[existing_idx];
                if (raw.exact_id_match, raw.started_at)
                    > (existing.exact_id_match, existing.started_at)
                {
                    deduped[existing_idx] = raw;
                }
            } else {
                seen_lower.insert(key, deduped.len());
                deduped.push(raw);
            }
        }

        let mut runs = Vec::with_capacity(deduped.len());
        let mut by_request: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        let mut by_id: HashMap<String, usize> = HashMap::with_capacity(deduped.len());
        for raw in deduped {
            let is_research =
                raw.is_research_field || report_ids.contains(&raw.id.to_ascii_lowercase());
            let idx = runs.len();
            if let Some(ref req) = raw.request {
                by_request.entry(req.clone()).or_default().push(idx);
            }
            by_id.insert(raw.id.clone(), idx);
            if !raw.exact_id_match {
                by_id.entry(raw.file_id).or_insert(idx);
            }
            runs.push(StartRunInfo {
                id: raw.id,
                request: raw.request,
                surface: raw.surface,
                started_by: raw.started_by,
                base: raw.base,
                base_sha: raw.base_sha,
                started_at: raw.started_at,
                is_research,
                is_edit: raw.is_edit,
            });
        }
        Ok((
            Arc::new(Self {
                runs,
                by_request,
                by_id,
                hold_ids,
            }),
            errors,
        ))
    }

    fn request_runs(&self, request: &str) -> Vec<&StartRunInfo> {
        self.by_request
            .get(request)
            .map(|indices| indices.iter().map(|&i| &self.runs[i]).collect())
            .unwrap_or_default()
    }

    /// Returns the cached `base_sha` recorded in `.start.json` for `run_id`, if present.
    pub(crate) fn base_sha(&self, run_id: &str) -> Option<&str> {
        self.by_id
            .get(run_id)
            .and_then(|&idx| self.runs[idx].base_sha.as_deref())
    }

    /// Returns whether a `.hold.json` file was observed for `run_id` in this directory index.
    pub(crate) fn has_hold(&self, run_id: &str) -> bool {
        self.hold_ids.contains(&run_id.to_ascii_lowercase())
    }
}

/// Loads the cached `StartIndex` for `records_dir` using the process-wide `StartIndex` cache.
pub(crate) fn load_start_index_cached(records_dir: &Path) -> Result<Arc<StartIndex>, String> {
    let mut metrics = PollMetrics::default();
    StartIndex::load(records_dir, &mut metrics)
}

/// Loads cached start run metadata for `records_dir`, falling back to collecting per-file parse
/// errors when a broken start file is present so valid runs can still be processed.
pub(crate) fn load_start_runs_cached_with_metrics(
    records_dir: &Path,
    metrics: &mut PollMetrics,
) -> Result<(Arc<StartIndex>, Vec<String>), String> {
    match StartIndex::load(records_dir, metrics) {
        Ok(index) => Ok((index, Vec::new())),
        Err(_) => StartIndex::load_collecting_errors(records_dir, metrics),
    }
}

/// Loads cached start run metadata for `records_dir` using the process-wide `StartIndex` cache.
pub(crate) fn load_start_runs_cached(
    records_dir: &Path,
) -> Result<(Arc<StartIndex>, Vec<String>), String> {
    let mut metrics = PollMetrics::default();
    load_start_runs_cached_with_metrics(records_dir, &mut metrics)
}

#[derive(Default)]
struct RunDiskCache {
    verdicts: HashMap<String, Option<ReviewVerdict>>,
    summaries: HashMap<String, Option<serde_json::Value>>,
    is_auto_mode: Option<bool>,
    auto_accept_flags: Option<crate::config::EffectiveAutoAcceptFlags>,
}

impl RunDiskCache {
    fn new(is_auto_mode: Option<bool>) -> Self {
        Self {
            is_auto_mode,
            ..Self::default()
        }
    }

    fn for_surface(surface: &Surface) -> Self {
        Self::new(Some(
            surface.session.permission_mode() == crate::config::PermissionMode::Auto,
        ))
    }

    fn verdict(&mut self, root: &Path, run_id: &str) -> Result<Option<ReviewVerdict>, String> {
        if let Some(&v) = self.verdicts.get(run_id) {
            return Ok(v);
        }
        let v = crate::queue_actions::read_verdict(root, run_id)?;
        self.verdicts.insert(run_id.to_string(), v);
        Ok(v)
    }

    fn auto_accept_flags(
        &mut self,
        root: &Path,
    ) -> Result<&crate::config::EffectiveAutoAcceptFlags, String> {
        if self.auto_accept_flags.is_none() {
            let loaded = crate::config::load_effective_auto_accept_flags_with_origin(
                root,
                self.is_auto_mode,
            )?;
            self.auto_accept_flags = Some(loaded);
        }
        Ok(self.auto_accept_flags.as_ref().unwrap())
    }

    fn is_left_out(&mut self, root: &Path, run_id: &str) -> Result<bool, String> {
        Ok(crate::combine::is_left_out_verdict(
            self.verdict(root, run_id)?,
        ))
    }

    fn summary(
        &mut self,
        wt_dir: &Path,
        run_id: &str,
    ) -> Result<Option<&serde_json::Value>, String> {
        if !self.summaries.contains_key(run_id) {
            let summary_path = wt_dir.join(format!("{run_id}.json"));
            let parsed = match std::fs::read_to_string(&summary_path) {
                Ok(raw) => {
                    let val: serde_json::Value = serde_json::from_str(&raw)
                        .map_err(|e| format!("failed to parse {}: {e}", summary_path.display()))?;
                    Some(val)
                }
                Err(e) if e.kind() == ErrorKind::NotFound => None,
                Err(e) => {
                    return Err(format!("failed to read {}: {e}", summary_path.display()));
                }
            };
            self.summaries.insert(run_id.to_string(), parsed);
        }
        Ok(self.summaries.get(run_id).and_then(Option::as_ref))
    }

    fn run_branch(&mut self, wt_dir: &Path, run_id: &str) -> Result<String, String> {
        let summary_path = wt_dir.join(format!("{run_id}.json"));
        let Some(val) = self.summary(wt_dir, run_id)? else {
            return Err(format!(
                "failed to read {}: {}",
                summary_path.display(),
                std::io::Error::from(ErrorKind::NotFound)
            ));
        };
        let branch_hint = match val.get("branch") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) => Some(s.clone()),
            Some(_) => {
                return Err(format!(
                    "summary file {} has non-string branch",
                    summary_path.display()
                ));
            }
        };
        Ok(branch_hint.unwrap_or_else(|| format!("wip/{run_id}")))
    }
}

struct BranchRefInfo {
    object_type: String,
    sha: String,
}

#[derive(Default)]
struct LazyGitBranches {
    loaded: Option<Result<HashMap<String, BranchRefInfo>, String>>,
}

impl LazyGitBranches {
    fn load<'a>(
        &'a mut self,
        root: &Path,
        metrics: &mut PollMetrics,
    ) -> Result<&'a HashMap<String, BranchRefInfo>, String> {
        if self.loaded.is_none() {
            metrics.git_branch_batch_calls += 1;
            self.loaded = Some(load_git_branches(root));
        }
        match self.loaded.as_ref().unwrap() {
            Ok(map) => Ok(map),
            Err(e) => Err(e.clone()),
        }
    }

    fn resolve_branch_commit(
        &mut self,
        root: &Path,
        run_id: &str,
        branch: &str,
        metrics: &mut PollMetrics,
    ) -> Result<String, String> {
        let map = self.load(root, metrics)?;
        if let Some(info) = map.get(branch) {
            if info.object_type == "commit" {
                return Ok(info.sha.clone());
            }
        }
        let rev = format!("refs/heads/{branch}^{{commit}}");
        git_rev_parse(root, &rev)
            .map_err(|e| format!("run {run_id}: branch {branch} does not resolve to a commit: {e}"))
    }

    fn check_recorded_run_branch(
        &mut self,
        root: &Path,
        wt_dir: &Path,
        run: &CombinedRun,
        disk: &mut RunDiskCache,
        metrics: &mut PollMetrics,
    ) -> Result<CombinedRunBranchState, String> {
        let branch = disk.run_branch(wt_dir, &run.id)?;
        let map = self.load(root, metrics)?;
        let Some(info) = map.get(&branch) else {
            return Ok(CombinedRunBranchState::Gone);
        };
        let sha = if info.object_type == "commit" {
            info.sha.clone()
        } else {
            let rev = format!("refs/heads/{branch}^{{commit}}");
            git_rev_parse(root, &rev).map_err(|e| {
                format!(
                    "run {}: branch {branch} does not resolve to a commit: {e}",
                    run.id
                )
            })?
        };
        if sha == run.tip {
            Ok(CombinedRunBranchState::AtRecordedTip)
        } else {
            Ok(CombinedRunBranchState::Changed)
        }
    }

    fn branch_matches_record(
        &mut self,
        root: &Path,
        record: &CombineRecord,
        metrics: &mut PollMetrics,
    ) -> bool {
        let expected = combine_record_tip(record);
        let Ok(map) = self.load(root, metrics) else {
            return false;
        };
        let Some(info) = map.get(&record.branch) else {
            return false;
        };
        if info.object_type == "commit" {
            info.sha == expected
        } else {
            let rev = format!("refs/heads/{}^{{commit}}", record.branch);
            git_rev_parse(root, &rev).is_ok_and(|actual| actual == expected)
        }
    }
}

fn load_git_branches(root: &Path) -> Result<HashMap<String, BranchRefInfo>, String> {
    let out = Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname:strip=2)%00%(objecttype)%00%(objectname)",
            "refs/heads",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run git for-each-ref: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git for-each-ref failed: {stderr}"));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut map = HashMap::new();
    for line in stdout.lines() {
        if line.is_empty() {
            continue;
        }
        let mut parts = line.split('\0');
        let (Some(name), Some(object_type), Some(sha)) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        map.insert(
            name.to_string(),
            BranchRefInfo {
                object_type: object_type.to_string(),
                sha: sha.to_string(),
            },
        );
    }
    Ok(map)
}

fn is_canonical_git_sha(s: &str) -> bool {
    (s.len() == 40 || s.len() == 64)
        && s.bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
}

fn run_git_with_stdin_lines(
    root: &Path,
    args: &[&str],
    lines: &[&str],
    label: &str,
) -> Result<std::process::Output, String> {
    let mut child = Command::new("git")
        .args(args)
        .current_dir(root)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("failed to run {label}: {e}"))?;
    let stdin = child
        .stdin
        .take()
        .ok_or_else(|| format!("failed to open stdin for {label}"))?;
    let out = std::thread::scope(|scope| {
        let writer = scope.spawn(move || {
            let mut writer = BufWriter::new(stdin);
            for line in lines {
                if writeln!(writer, "{line}").is_err() {
                    break;
                }
            }
            let _ = writer.flush();
        });
        let out = child
            .wait_with_output()
            .map_err(|e| format!("failed to wait for {label}: {e}"));
        let join_res = writer
            .join()
            .map_err(|_| format!("stdin writer thread for {label} panicked"));
        out.and_then(|o| join_res.map(|()| o))
    })?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("{label} failed: {stderr}"));
    }
    Ok(out)
}

fn run_git_log_subjects(root: &Path, shas: &[String]) -> Result<HashMap<String, String>, String> {
    if shas.is_empty() {
        return Ok(HashMap::new());
    }
    let inputs: Vec<&str> = shas.iter().map(String::as_str).collect();
    let out = run_git_with_stdin_lines(
        root,
        &[
            "log",
            "-z",
            "--no-walk=unsorted",
            "--format=%H%x00%s",
            "--stdin",
        ],
        &inputs,
        "git log",
    )?;
    let bytes = out.stdout.strip_suffix(b"\0").unwrap_or(&out.stdout);
    let mut result = HashMap::new();
    if bytes.is_empty() {
        return Ok(result);
    }
    let mut parts = bytes.split(|&b| b == 0);
    while let (Some(sha_bytes), Some(subj_bytes)) = (parts.next(), parts.next()) {
        let sha = String::from_utf8_lossy(sha_bytes).into_owned();
        let subj = String::from_utf8_lossy(subj_bytes).into_owned();
        result.insert(sha, subj);
    }
    Ok(result)
}

fn run_git_cat_file_commits(
    root: &Path,
    shas: &[String],
) -> Result<HashMap<String, String>, String> {
    let valid_inputs: Vec<&str> = shas
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty() && !s.chars().any(char::is_whitespace))
        .collect();
    if valid_inputs.is_empty() {
        return Ok(HashMap::new());
    }
    let out = run_git_with_stdin_lines(
        root,
        &["cat-file", "--batch-check=%(objectname) %(objecttype)"],
        &valid_inputs,
        "git cat-file",
    )?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut resolved = HashMap::new();
    for (&input, line) in valid_inputs.iter().zip(stdout.lines()) {
        let mut parts = line.split_whitespace();
        let (Some(obj_name), Some(obj_type), None) = (parts.next(), parts.next(), parts.next())
        else {
            continue;
        };
        if obj_type == "commit" && is_canonical_git_sha(obj_name) {
            resolved.insert(input.to_string(), obj_name.to_string());
        }
    }
    Ok(resolved)
}

#[derive(Default)]
struct CommitSubjectBatch {
    subjects: HashMap<String, String>,
    missing: HashSet<String>,
}

impl CommitSubjectBatch {
    fn prefetch_with_cache(
        &mut self,
        root: &Path,
        shas: &[String],
        cache_lock: &Mutex<HashMap<String, String>>,
        metrics: &mut PollMetrics,
    ) -> Result<(), String> {
        let mut uncached: Vec<String> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        {
            let cache = lock_commit_subject_cache(cache_lock)?;
            for sha in shas {
                if !seen.insert(sha.as_str())
                    || self.subjects.contains_key(sha)
                    || self.missing.contains(sha)
                {
                    continue;
                }
                if sha.is_empty() || sha.chars().any(char::is_whitespace) {
                    self.missing.insert(sha.clone());
                    continue;
                }
                if is_canonical_git_sha(sha) {
                    if let Some(subj) = cache.get(sha) {
                        metrics.git_subject_cache_hits += 1;
                        self.subjects.insert(sha.clone(), subj.clone());
                        continue;
                    }
                }
                uncached.push(sha.clone());
            }
        }
        if uncached.is_empty() {
            return Ok(());
        }
        let all_canonical = uncached.iter().all(|s| is_canonical_git_sha(s));
        let fetched = if all_canonical {
            metrics.git_subject_batch_calls += 1;
            match run_git_log_subjects(root, &uncached) {
                Ok(map) => Some((
                    uncached
                        .iter()
                        .filter(|s| map.contains_key(*s))
                        .map(|s| (s.clone(), s.clone()))
                        .collect::<HashMap<_, _>>(),
                    map,
                )),
                Err(_) => None,
            }
        } else {
            None
        };

        let (input_to_full, by_full) = match fetched {
            Some(pair) => pair,
            None => {
                let Ok(valid_map) = run_git_cat_file_commits(root, &uncached) else {
                    for sha in uncached {
                        self.missing.insert(sha);
                    }
                    return Ok(());
                };
                if valid_map.is_empty() {
                    for sha in uncached {
                        self.missing.insert(sha);
                    }
                    return Ok(());
                }
                let mut full_to_fetch: Vec<String> = Vec::new();
                let mut cached_by_full: HashMap<String, String> = HashMap::new();
                {
                    let cache = lock_commit_subject_cache(cache_lock)?;
                    let mut seen_full: HashSet<&str> = HashSet::new();
                    for full_sha in valid_map.values() {
                        if !seen_full.insert(full_sha.as_str()) {
                            continue;
                        }
                        if let Some(subj) = cache.get(full_sha) {
                            metrics.git_subject_cache_hits += 1;
                            cached_by_full.insert(full_sha.clone(), subj.clone());
                        } else {
                            full_to_fetch.push(full_sha.clone());
                        }
                    }
                }
                if !full_to_fetch.is_empty() {
                    metrics.git_subject_batch_calls += 1;
                    if let Ok(fetched_map) = run_git_log_subjects(root, &full_to_fetch) {
                        cached_by_full.extend(fetched_map);
                    }
                }
                (valid_map, cached_by_full)
            }
        };

        {
            let mut cache = lock_commit_subject_cache(cache_lock)?;
            if cache.len() >= 4096 {
                cache.clear();
            }
            for (full_sha, subj) in &by_full {
                if is_canonical_git_sha(full_sha) {
                    cache.insert(full_sha.clone(), subj.clone());
                }
            }
        }
        for sha in uncached {
            if let Some(full_sha) = input_to_full.get(&sha) {
                if let Some(subj) = by_full.get(full_sha) {
                    self.subjects.insert(sha, subj.clone());
                    continue;
                }
            }
            self.missing.insert(sha);
        }
        Ok(())
    }

    fn prefetch(
        &mut self,
        root: &Path,
        shas: &[String],
        metrics: &mut PollMetrics,
    ) -> Result<(), String> {
        self.prefetch_with_cache(root, shas, commit_subject_cache(), metrics)
    }

    fn resolve_with_cache(
        &mut self,
        root: &Path,
        shas: &[String],
        cache_lock: &Mutex<HashMap<String, String>>,
        metrics: &mut PollMetrics,
    ) -> Result<Vec<CommitSummary>, String> {
        let needs_fetch = shas
            .iter()
            .any(|s| !self.subjects.contains_key(s) && !self.missing.contains(s));
        if needs_fetch {
            self.prefetch_with_cache(root, shas, cache_lock, metrics)?;
        }
        let mut commits = Vec::with_capacity(shas.len());
        for sha in shas {
            let subject = self.subjects.get(sha).cloned().ok_or_else(|| {
                format!("failed to read subject for commit {sha}: commit not found")
            })?;
            commits.push(CommitSummary {
                sha: sha.clone(),
                subject,
            });
        }
        Ok(commits)
    }

    fn resolve(
        &mut self,
        root: &Path,
        shas: &[String],
        metrics: &mut PollMetrics,
    ) -> Result<Vec<CommitSummary>, String> {
        self.resolve_with_cache(root, shas, commit_subject_cache(), metrics)
    }
}

pub(crate) enum RequestOwnership {
    Owned,
    OtherSurface,
    Unowned,
    NotFound,
}

pub(crate) enum RequestOwnershipError {
    Mixed(String),
    IoOrParse(String),
}

fn resolve_request_started_by(
    request: &str,
    peer_started_bys: &BTreeSet<String>,
) -> Result<Option<String>, String> {
    if peer_started_bys.len() > 1 {
        return Err(format!(
            "request {request} has runs started by different surfaces"
        ));
    }
    Ok(peer_started_bys.iter().next().cloned())
}

fn check_request_ownership_in_index(
    surface_id: &str,
    index: &StartIndex,
    request: &str,
) -> Result<RequestOwnership, RequestOwnershipError> {
    let mut owners: HashSet<Option<String>> = HashSet::new();
    let mut peer_started_bys: BTreeSet<String> = BTreeSet::new();
    for info in index.request_runs(request) {
        owners.insert(info.surface.clone());
        if let Some(ref peer) = info.started_by {
            peer_started_bys.insert(peer.clone());
        }
    }
    if owners.is_empty() {
        return Ok(RequestOwnership::NotFound);
    }
    if owners.len() > 1 {
        return Err(RequestOwnershipError::Mixed(format!(
            "request {request} has runs from more than one surface"
        )));
    }
    resolve_request_started_by(request, &peer_started_bys).map_err(RequestOwnershipError::Mixed)?;
    match owners.into_iter().next().flatten() {
        Some(owner) if owner == surface_id => Ok(RequestOwnership::Owned),
        Some(_) => Ok(RequestOwnership::OtherSurface),
        None => Ok(RequestOwnership::Unowned),
    }
}

pub(crate) fn check_request_ownership(
    surface: &Surface,
    request: &str,
) -> Result<RequestOwnership, RequestOwnershipError> {
    let wt_dir = surface.root.join(".wt");
    let mut metrics = PollMetrics::default();
    let index = StartIndex::load_for_request(&wt_dir, request, &mut metrics)
        .map_err(RequestOwnershipError::IoOrParse)?;
    check_request_ownership_in_index(&surface.surface_id, &index, request)
}

pub fn owned_run_ids_in(records_dir: &Path, surface_id: &str) -> Result<HashSet<String>, String> {
    let mut metrics = PollMetrics::default();
    let index = StartIndex::load(records_dir, &mut metrics)?;
    let mut ids = HashSet::new();
    for info in &index.runs {
        if info.surface.as_deref() == Some(surface_id) {
            ids.insert(info.id.clone());
        }
    }
    Ok(ids)
}

pub fn owned_run_ids(surface: &Surface) -> Result<HashSet<String>, String> {
    let wt_dir = surface.root.join(".wt");
    owned_run_ids_in(&wt_dir, &surface.surface_id)
}

pub fn request_owner_check(surface: &Surface, request: &str) -> Result<(), RequestActionError> {
    crate::dispatch::validate_request_id(request).map_err(RequestActionError::BadRequest)?;
    match check_request_ownership(surface, request) {
        Ok(RequestOwnership::Owned) => Ok(()),
        Ok(RequestOwnership::OtherSurface) => Err(RequestActionError::NotOwned(format!(
            "request {request} belongs to another surface"
        ))),
        Ok(RequestOwnership::Unowned) => Err(RequestActionError::NotOwned(format!(
            "request {request} was not started by a surface"
        ))),
        Ok(RequestOwnership::NotFound) => Err(RequestActionError::Conflict(format!(
            "request {request} has not been combined"
        ))),
        Err(RequestOwnershipError::Mixed(msg)) => Err(RequestActionError::BadRequest(msg)),
        Err(RequestOwnershipError::IoOrParse(msg)) => Err(RequestActionError::Internal(msg)),
    }
}

pub(crate) fn run_owner_check_in(
    records_dir: &Path,
    surface_id: &str,
    run_id: &str,
) -> Result<(), RequestActionError> {
    let path = records_dir.join(format!("{run_id}.start.json"));
    if !path.exists() {
        return Err(RequestActionError::NotOwned(format!(
            "run {run_id} was not started by a surface"
        )));
    }
    let info = parse_start_file(records_dir, &path).map_err(RequestActionError::Internal)?;
    match info.surface.as_deref() {
        Some(owner) if owner == surface_id => Ok(()),
        Some(_) => Err(RequestActionError::NotOwned(format!(
            "run {run_id} belongs to another surface"
        ))),
        None => Err(RequestActionError::NotOwned(format!(
            "run {run_id} was not started by a surface"
        ))),
    }
}

pub(crate) fn run_owner_check(surface: &Surface, run_id: &str) -> Result<(), RequestActionError> {
    let wt_dir = surface.root.join(".wt");
    run_owner_check_in(&wt_dir, &surface.surface_id, run_id)
}

pub fn run_request_id(root: &Path, run_id: &str) -> Result<Option<String>, String> {
    let wt_dir = root.join(".wt");
    let path = wt_dir.join(format!("{run_id}.start.json"));
    if !path.exists() {
        return Ok(None);
    }
    let info = parse_start_file(&wt_dir, &path)?;
    if info.is_research {
        return Ok(None);
    }
    Ok(info.request)
}

fn request_readiness_with_index(
    root: &Path,
    request: &str,
    index: &StartIndex,
    disk: &mut RunDiskCache,
    record_auto_accept: bool,
) -> Result<Readiness, String> {
    crate::dispatch::validate_request_id(request)?;
    let wt_dir = root.join(".wt");
    let mut matched_runs: Vec<&StartRunInfo> = index
        .request_runs(request)
        .into_iter()
        .filter(|info| !info.is_research)
        .collect();
    if matched_runs.is_empty() {
        return Ok(Readiness::Waiting {
            reasons: vec!["no runs for request".to_string()],
        });
    }
    matched_runs.sort_by(|a, b| {
        a.started_at
            .cmp(&b.started_at)
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut active_runs = Vec::new();
    let mut left_out_ids: BTreeSet<String> = BTreeSet::new();
    for run in matched_runs {
        let verdict = disk.verdict(root, &run.id)?;
        if crate::combine::is_left_out_verdict(verdict) {
            left_out_ids.insert(run.id.clone());
        } else {
            active_runs.push((run, verdict));
        }
    }

    if active_runs.is_empty() {
        return Ok(Readiness::Redone);
    }

    let left_out_refs: BTreeSet<&str> = left_out_ids.iter().map(String::as_str).collect();
    for (run, _) in &active_runs {
        crate::combine::check_not_based_on_left_out(
            root,
            &run.id,
            run.base.as_deref(),
            &left_out_refs,
        )?;
    }

    let mut reasons = Vec::new();
    for (run, verdict) in active_runs {
        let id = &run.id;
        let summary_path = wt_dir.join(format!("{id}.json"));
        let outcome = match disk.summary(&wt_dir, id)? {
            Some(val) => {
                let outcome = val
                    .get("outcome")
                    .and_then(|v| v.as_str())
                    .ok_or_else(|| {
                        format!(
                            "summary file {} is missing string outcome",
                            summary_path.display()
                        )
                    })?
                    .to_string();
                if outcome != "verified" {
                    reasons.push(format!("{id}: {outcome}"));
                }
                Some(outcome)
            }
            None => {
                reasons.push(format!("{id}: unfinished"));
                None
            }
        };

        let checks_path = wt_dir.join(format!("{id}.checks.json"));
        let checks = crate::replay::read_checks_detailed(&checks_path)
            .map_err(|e| format!("{}: {e}", checks_path.display()))?;

        let on_hold = crate::queue_actions::read_hold(root, id)?.is_some();
        if on_hold {
            reasons.push(format!("{id}: on hold"));
        }

        if let Some(ref outcome_str) = outcome {
            if outcome_str == "verified" {
                if !checks.recorded {
                    reasons.push(format!("{id}: no checks file"));
                } else {
                    let card = crate::replay::card_for_run(
                        false,
                        outcome_str,
                        checks.recorded,
                        &checks.flags,
                    );
                    let cleared_by_verdict = matches!(
                        verdict,
                        Some(ReviewVerdict::Accepted | ReviewVerdict::Fixed)
                    );
                    if card != "clean" && !cleared_by_verdict {
                        let auto_matched = if !on_hold && verdict.is_none() {
                            let effective = disk.auto_accept_flags(root)?;
                            let origin = effective.origin;
                            crate::review_checks::match_auto_accept_flags(
                                &checks.flags,
                                checks.model_review.as_ref(),
                                &effective.flags,
                            )
                            .map(|matched| (matched, origin))
                        } else {
                            None
                        };
                        if let Some((matched, origin)) = auto_matched {
                            if record_auto_accept {
                                let now = SystemTime::now()
                                    .duration_since(std::time::UNIX_EPOCH)
                                    .map(|d| d.as_secs())
                                    .map_err(|e| format!("system clock before unix epoch: {e}"))?;
                                let note = matched.verdict_note_for_origin(&checks.flags, origin);
                                crate::queue_actions::record_auto_accept_verdict(
                                    root, id, &note, now,
                                )?;
                                disk.verdicts
                                    .insert(id.clone(), Some(ReviewVerdict::Accepted));
                            }
                        } else {
                            reasons.push(format!("{id}: flagged ({})", checks.flags.join("; ")));
                        }
                    }
                }
            }
        }
    }

    if reasons.is_empty() {
        Ok(Readiness::Ready)
    } else {
        Ok(Readiness::Waiting { reasons })
    }
}

pub fn request_readiness(root: &Path, request: &str) -> Result<Readiness, String> {
    crate::dispatch::validate_request_id(request)?;
    let wt_dir = root.join(".wt");
    let mut metrics = PollMetrics::default();
    let index = StartIndex::load_for_request(&wt_dir, request, &mut metrics)?;
    let mut disk = RunDiskCache::default();
    request_readiness_with_index(root, request, &index, &mut disk, true)
}

fn combine_record_path(root: &Path, request: &str) -> PathBuf {
    root.join(".wt")
        .join("combined")
        .join(format!("{request}.json"))
}

fn attempt_record_path(root: &Path, request: &str) -> PathBuf {
    root.join(".wt")
        .join("combined")
        .join(format!("{request}.attempt.json"))
}

fn published_record_path(root: &Path, request: &str) -> PathBuf {
    root.join(".wt")
        .join("combined")
        .join(format!("{request}.published.json"))
}

fn write_json_atomic<T: Serialize>(path: &Path, value: &T, label: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("failed to create {}: {e}", parent.display()))?;
    }
    let mut json = serde_json::to_string_pretty(value)
        .map_err(|e| format!("failed to serialize {label}: {e}"))?;
    json.push('\n');
    let mut tmp_name = path.as_os_str().to_os_string();
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    tmp_name.push(format!(".tmp.{}.{seq}", std::process::id()));
    let tmp_path = PathBuf::from(tmp_name);
    std::fs::write(&tmp_path, json)
        .map_err(|e| format!("failed to write {}: {e}", tmp_path.display()))?;
    std::fs::rename(&tmp_path, path).map_err(|e| {
        let _ = std::fs::remove_file(&tmp_path);
        format!(
            "failed to rename {} to {}: {e}",
            tmp_path.display(),
            path.display()
        )
    })
}

pub fn load_combine_record(root: &Path, request: &str) -> Result<Option<CombineRecord>, String> {
    let path = combine_record_path(root, request);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let record: CombineRecord = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    Ok(Some(record))
}

pub fn load_attempt_record(root: &Path, request: &str) -> Result<Option<AttemptRecord>, String> {
    let path = attempt_record_path(root, request);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let record: AttemptRecord = serde_json::from_str(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    if record.result == AttemptResult::Error
        && record.error.as_deref().is_none_or(|s| s.trim().is_empty())
    {
        return Err(format!(
            "invalid attempt file {}: result error is missing error text",
            path.display()
        ));
    }
    Ok(Some(record))
}

pub fn write_attempt_record(
    root: &Path,
    request: &str,
    record: &AttemptRecord,
) -> Result<(), String> {
    let path = attempt_record_path(root, request);
    write_json_atomic(&path, record, "attempt record")
}

pub fn load_published_record(root: &Path, request: &str) -> Result<PublishedRecord, String> {
    let path = published_record_path(root, request);
    let raw = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(PublishedRecord::default()),
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    serde_json::from_str(&raw).map_err(|e| format!("failed to parse {}: {e}", path.display()))
}

pub fn write_published_record(
    root: &Path,
    request: &str,
    record: &PublishedRecord,
) -> Result<(), String> {
    let path = published_record_path(root, request);
    write_json_atomic(&path, record, "published record")
}

fn git_stdout(root: &Path, args: &[&str]) -> Result<String, String> {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run git {}: {e}", args.join(" ")))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git {} failed: {stderr}", args.join(" ")));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_rev_parse(root: &Path, rev: &str) -> Result<String, String> {
    git_stdout(root, &["rev-parse", "--verify", rev])
}

fn resolve_current_run_tips_with_index(
    root: &Path,
    request: &str,
    index: &StartIndex,
    disk: &mut RunDiskCache,
    branches: &mut LazyGitBranches,
    metrics: &mut PollMetrics,
) -> Result<Vec<CombinedRun>, String> {
    let wt_dir = root.join(".wt");
    let mut tips = BTreeMap::new();
    for info in index.request_runs(request) {
        if info.is_research {
            continue;
        }
        if disk.is_left_out(root, &info.id)? {
            continue;
        }
        let branch = disk.run_branch(&wt_dir, &info.id)?;
        let sha = branches.resolve_branch_commit(root, &info.id, &branch, metrics)?;
        tips.insert(info.id.clone(), sha);
    }
    Ok(tips
        .into_iter()
        .map(|(id, tip)| CombinedRun { id, tip })
        .collect())
}

fn sorted_runs(mut runs: Vec<CombinedRun>) -> Vec<CombinedRun> {
    runs.sort_by(|a, b| a.id.cmp(&b.id));
    runs
}

fn record_runs_match_tips(record: &CombineRecord, current_runs: &[CombinedRun]) -> bool {
    if record.runs.len() != current_runs.len() {
        return false;
    }
    sorted_runs(record.runs.clone()) == current_runs
}

enum CombinedRunBranchState {
    Gone,
    AtRecordedTip,
    Changed,
}

fn active_request_run_ids_with_index(
    root: &Path,
    request: &str,
    index: &StartIndex,
    disk: &mut RunDiskCache,
) -> Result<Vec<String>, String> {
    let mut run_ids = Vec::new();
    for info in index.request_runs(request) {
        if info.is_research {
            continue;
        }
        if disk.is_left_out(root, &info.id)? {
            continue;
        }
        run_ids.push(info.id.clone());
    }
    Ok(run_ids)
}

fn request_is_done_with_index(
    root: &Path,
    request: &str,
    rec: &CombineRecord,
    index: &StartIndex,
    disk: &mut RunDiskCache,
    branches: &mut LazyGitBranches,
    metrics: &mut PollMetrics,
) -> Result<bool, String> {
    if rec.state != CombineState::Combined {
        return Ok(false);
    }
    let active_runs = active_request_run_ids_with_index(root, request, index, disk)?;
    if active_runs.is_empty() {
        return Ok(false);
    }
    let recorded_by_id: HashMap<&str, &CombinedRun> =
        rec.runs.iter().map(|run| (run.id.as_str(), run)).collect();
    let wt_dir = root.join(".wt");
    let mut any_branch_gone = false;
    for run_id in &active_runs {
        let Some(&recorded_run) = recorded_by_id.get(run_id.as_str()) else {
            return Ok(false);
        };
        match branches.check_recorded_run_branch(root, &wt_dir, recorded_run, disk, metrics)? {
            CombinedRunBranchState::Gone => any_branch_gone = true,
            CombinedRunBranchState::AtRecordedTip => {}
            CombinedRunBranchState::Changed => return Ok(false),
        }
    }
    Ok(any_branch_gone)
}

fn request_is_done(root: &Path, request: &str, rec: &CombineRecord) -> Result<bool, String> {
    let wt_dir = root.join(".wt");
    let mut metrics = PollMetrics::default();
    let index = StartIndex::load_for_request(&wt_dir, request, &mut metrics)?;
    let mut disk = RunDiskCache::default();
    let mut branches = LazyGitBranches::default();
    request_is_done_with_index(
        root,
        request,
        rec,
        &index,
        &mut disk,
        &mut branches,
        &mut metrics,
    )
}

fn check_record_combined_for_request(
    root: &Path,
    request: &str,
    run_ids: &[&str],
    disk: &mut RunDiskCache,
    branches: &mut LazyGitBranches,
    metrics: &mut PollMetrics,
) -> Result<BTreeSet<String>, String> {
    let Some(rec) = load_combine_record(root, request)? else {
        return Ok(BTreeSet::new());
    };
    if rec.state != CombineState::Combined {
        return Ok(BTreeSet::new());
    }
    let wt_dir = root.join(".wt");
    let mut combined = BTreeSet::new();
    for run in &rec.runs {
        if !run_ids.contains(&run.id.as_str()) {
            continue;
        }
        match branches.check_recorded_run_branch(root, &wt_dir, run, disk, metrics)? {
            CombinedRunBranchState::Gone | CombinedRunBranchState::AtRecordedTip => {
                combined.insert(run.id.clone());
            }
            CombinedRunBranchState::Changed => {}
        }
    }
    Ok(combined)
}

pub fn combined_run_ids(
    root: &Path,
    runs: &[(&str, Option<&str>)],
) -> Result<BTreeSet<String>, String> {
    let mut by_request: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(run_id, request) in runs {
        if let Some(req) = request {
            by_request.entry(req).or_default().push(run_id);
        }
    }
    let mut combined = BTreeSet::new();
    let mut disk = RunDiskCache::default();
    let mut branches = LazyGitBranches::default();
    let mut metrics = PollMetrics::default();
    for (request, run_ids) in by_request {
        combined.extend(check_record_combined_for_request(
            root,
            request,
            &run_ids,
            &mut disk,
            &mut branches,
            &mut metrics,
        )?);
    }
    Ok(combined)
}

fn combine_record_tip(record: &CombineRecord) -> &str {
    record.commits.last().unwrap_or(&record.base).as_str()
}

fn is_record_pushed(published: &PublishedRecord, record: &CombineRecord) -> bool {
    published.pushed_commit.as_deref() == Some(combine_record_tip(record))
}

fn is_request_already_published(published: &PublishedRecord) -> bool {
    published
        .pull_request_url
        .as_deref()
        .is_some_and(|u| !u.trim().is_empty())
        || published.landed_head.is_some()
        || published.archived_at.is_some()
}

fn format_record_failure(record: &CombineRecord, record_path: &Path) -> Result<String, String> {
    match record.state {
        CombineState::Conflict => {
            let run = record
                .conflicting_run
                .as_deref()
                .filter(|r| !r.is_empty())
                .ok_or_else(|| {
                    format!(
                        "combine record {} has state conflict with missing conflicting_run",
                        record_path.display()
                    )
                })?;
            if record.conflicting_files.is_empty() {
                return Err(format!(
                    "combine record {} has state conflict with empty conflicting_files",
                    record_path.display()
                ));
            }
            let files = record.conflicting_files.join(", ");
            Ok(format!(
                "Combine failed for request {} (state: conflict).\nConflicting run: {run}\nConflicting files: {files}",
                record.request
            ))
        }
        CombineState::CheckFailed => {
            let step = record
                .failing_step
                .as_deref()
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    format!(
                        "combine record {} has state check_failed with missing failing_step",
                        record_path.display()
                    )
                })?;
            let tail = record
                .output_tail
                .as_deref()
                .filter(|t| !t.is_empty())
                .ok_or_else(|| {
                    format!(
                        "combine record {} has state check_failed with missing or empty output_tail",
                        record_path.display()
                    )
                })?;
            Ok(format!(
                "Combine failed for request {} (state: check_failed).\nFailing step: {step}\nOutput tail:\n{tail}",
                record.request
            ))
        }
        CombineState::Combined => Err(format!(
            "combine record {} has state combined: not a failure record",
            record_path.display()
        )),
    }
}

pub fn format_combined_message(rec: &CombineRecord) -> String {
    let short_hashes = rec
        .commits
        .iter()
        .map(|c| c.chars().take(8).collect::<String>())
        .collect::<Vec<_>>()
        .join(", ");
    format!(
        "Request {} is combined on branch {} ({} commit(s): {}).\nIts check passed. Tell the user what changed, and ask to publish it if they want a pull request.",
        rec.request,
        rec.branch,
        rec.commits.len(),
        short_hashes
    )
}

fn format_error_failure(request: &str, err_text: &str) -> String {
    format!("Combine failed for request {request} (state: error).\nError: {err_text}")
}

struct RunningGuard {
    state: Arc<RequestsState>,
    request: String,
}

impl Drop for RunningGuard {
    fn drop(&mut self) {
        let mut inner = self.state.lock_inner();
        inner.running.remove(&self.request);
        self.state.cv.notify_all();
    }
}

fn retry_attempt_message(
    root: &Path,
    request: &str,
    attempt: &AttemptRecord,
) -> Result<String, String> {
    let path = attempt_record_path(root, request);
    match attempt.result {
        AttemptResult::Conflict | AttemptResult::CheckFailed => {
            let expected_state = match attempt.result {
                AttemptResult::Conflict => CombineState::Conflict,
                AttemptResult::CheckFailed => CombineState::CheckFailed,
                AttemptResult::Combined | AttemptResult::Error => unreachable!(),
            };
            match load_combine_record(root, request)? {
                Some(rec) if rec.state == expected_state => {
                    format_record_failure(&rec, &combine_record_path(root, request))
                }
                _ => Err(format!(
                    "attempt file {} has result {:?} without a matching combine record",
                    path.display(),
                    attempt.result
                )),
            }
        }
        AttemptResult::Error => {
            let err_text = attempt.error.as_deref().ok_or_else(|| {
                format!(
                    "attempt file {} has result error without error text",
                    path.display()
                )
            })?;
            Ok(format_error_failure(request, err_text))
        }
        AttemptResult::Combined => match load_combine_record(root, request)? {
            Some(rec) if rec.state == CombineState::Combined => Ok(format_combined_message(&rec)),
            _ => Err(format!(
                "attempt file {} has result {:?} without a matching combine record",
                path.display(),
                attempt.result
            )),
        },
    }
}

fn record_and_report_failure(
    root: &Path,
    session: &crate::session::Session,
    request: &str,
    runs: Vec<CombinedRun>,
    result: AttemptResult,
    error: Option<String>,
    msg: &str,
) {
    let mut attempt = AttemptRecord {
        runs,
        result,
        error,
        reported: false,
    };
    if let Err(e) = write_attempt_record(root, request, &attempt) {
        session.record_error(&format!(
            "failed to write attempt record for {request}: {e}"
        ));
    }
    match session.queue_harness_event(request, msg, Some("combine_failed")) {
        Ok(_) => {
            attempt.reported = true;
            if let Err(e) = write_attempt_record(root, request, &attempt) {
                session.record_error(&format!(
                    "failed to write attempt record for {request}: {e}"
                ));
            }
        }
        Err(e) => {
            session.record_error(&format!(
                "failed to queue combine failure for {request}: {e}"
            ));
        }
    }
}

fn conversation_busy(surface: &Surface) -> bool {
    let info = surface.session.info();
    info.busy || info.queued > 0
}

fn ready_waiting_reason(conversation_busy: bool) -> String {
    if conversation_busy {
        "the conversation model is still working".to_string()
    } else {
        "waiting to combine".to_string()
    }
}

enum ExecutedCombine {
    Combined {
        runs: Vec<CombinedRun>,
        record: Option<CombineRecord>,
        load_error: Option<String>,
    },
    Conflict {
        runs: Vec<CombinedRun>,
        message: String,
    },
    CheckFailed {
        runs: Vec<CombinedRun>,
        message: String,
    },
    Error {
        runs: Vec<CombinedRun>,
        error: String,
        message: String,
    },
}

fn execute_combine(root: &Path, request: &str, current_runs: Vec<CombinedRun>) -> ExecutedCombine {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = crate::combine::combine_in(root, request, &mut out, &mut err);

    match code {
        0 => {
            let rec_path = combine_record_path(root, request);
            match load_combine_record(root, request) {
                Ok(Some(rec)) => ExecutedCombine::Combined {
                    runs: sorted_runs(rec.runs.clone()),
                    record: Some(rec),
                    load_error: None,
                },
                Ok(None) => ExecutedCombine::Combined {
                    runs: current_runs,
                    record: None,
                    load_error: Some(format!(
                        "combine record {} is missing after combine for {request}",
                        rec_path.display()
                    )),
                },
                Err(e) => ExecutedCombine::Combined {
                    runs: current_runs,
                    record: None,
                    load_error: Some(format!(
                        "failed to read combine record after combine for {request}: {e}"
                    )),
                },
            }
        }
        1 => match load_combine_record(root, request) {
            Ok(Some(rec))
                if matches!(
                    rec.state,
                    CombineState::Conflict | CombineState::CheckFailed
                ) =>
            {
                let runs = sorted_runs(rec.runs.clone());
                let rec_path = combine_record_path(root, request);
                match format_record_failure(&rec, &rec_path) {
                    Ok(message) => match rec.state {
                        CombineState::Conflict => ExecutedCombine::Conflict { runs, message },
                        CombineState::CheckFailed => ExecutedCombine::CheckFailed { runs, message },
                        CombineState::Combined => unreachable!(),
                    },
                    Err(error) => {
                        let message = format_error_failure(request, &error);
                        ExecutedCombine::Error {
                            runs,
                            error,
                            message,
                        }
                    }
                }
            }
            Ok(_) => {
                let err_text = String::from_utf8_lossy(&err).trim().to_string();
                let error = if err_text.is_empty() {
                    format!(
                        "combine exited with code 1 without a conflict/check_failed record for {request}"
                    )
                } else {
                    err_text
                };
                let message = format_error_failure(request, &error);
                ExecutedCombine::Error {
                    runs: current_runs,
                    error,
                    message,
                }
            }
            Err(error) => {
                let message = format_error_failure(request, &error);
                ExecutedCombine::Error {
                    runs: current_runs,
                    error,
                    message,
                }
            }
        },
        other => {
            let err_text = String::from_utf8_lossy(&err).trim().to_string();
            let error = if err_text.is_empty() {
                format!("combine exited with status {other}")
            } else {
                err_text
            };
            let message = format_error_failure(request, &error);
            ExecutedCombine::Error {
                runs: current_runs,
                error,
                message,
            }
        }
    }
}

enum OnDemandCombineOutcome {
    NotReady,
    AlreadyCombining,
    Combined,
    Failed(String),
}

fn combine_ready_request_on_demand(
    surface: &Surface,
    request: &str,
) -> Result<OnDemandCombineOutcome, String> {
    let (running_guard, current_runs) = {
        let _reconcile_guard = surface
            .reconcile_lock
            .lock()
            .map_err(|_| format!("reconcile lock is poisoned while combining request {request}"))?;
        let wt_dir = surface.root.join(".wt");
        let mut metrics = PollMetrics::default();
        let index = StartIndex::load_for_request(&wt_dir, request, &mut metrics)?;
        let mut disk = RunDiskCache::for_surface(surface);
        match request_readiness_with_index(&surface.root, request, &index, &mut disk, true)? {
            Readiness::Waiting { .. } | Readiness::Redone => {
                return Ok(OnDemandCombineOutcome::NotReady);
            }
            Readiness::Ready => {}
        }

        let active_ids =
            active_request_run_ids_with_index(&surface.root, request, &index, &mut disk)?;
        if active_ids.is_empty() {
            return Ok(OnDemandCombineOutcome::NotReady);
        }
        for id in &active_ids {
            if crate::clean::is_run_currently_running(&surface.root, id).map_err(|e| {
                format!(
                    "cannot check whether run {id} for request {request} is currently running: {e}"
                )
            })? {
                return Ok(OnDemandCombineOutcome::NotReady);
            }
        }

        let published = load_published_record(&surface.root, request)?;
        if published.landed_head.is_some() || published.archived_at.is_some() {
            return Ok(OnDemandCombineOutcome::NotReady);
        }

        let mut branches = LazyGitBranches::default();
        let existing_record = load_combine_record(&surface.root, request)?;
        if let Some(ref rec) = existing_record {
            if request_is_done_with_index(
                &surface.root,
                request,
                rec,
                &index,
                &mut disk,
                &mut branches,
                &mut metrics,
            )? {
                return Ok(OnDemandCombineOutcome::NotReady);
            }
        }

        let current_runs = resolve_current_run_tips_with_index(
            &surface.root,
            request,
            &index,
            &mut disk,
            &mut branches,
            &mut metrics,
        )?;

        let mut ref_tips = LazyRefTipsSnapshot::default();
        let mut clean_ctx = None;
        if let Some(ref rec) = existing_record {
            if rec.runs == current_runs
                && is_combined_record_merged_lazy(
                    &surface.root,
                    &mut ref_tips,
                    &mut clean_ctx,
                    &mut metrics,
                    rec,
                )?
            {
                return Ok(OnDemandCombineOutcome::NotReady);
            }
        }
        if are_active_runs_merged_lazy(
            &surface.root,
            &mut ref_tips,
            &mut clean_ctx,
            &mut metrics,
            &current_runs,
        )? {
            return Ok(OnDemandCombineOutcome::NotReady);
        }

        if let Some(ref rec) = existing_record {
            if rec.state == CombineState::Combined && record_runs_match_tips(rec, &current_runs) {
                if branches.branch_matches_record(&surface.root, rec, &mut metrics) {
                    return Ok(OnDemandCombineOutcome::Combined);
                }
                return Ok(OnDemandCombineOutcome::NotReady);
            }
        }

        let mut inner = surface.requests.lock_inner();
        if inner.running.contains(request) {
            return Ok(OnDemandCombineOutcome::AlreadyCombining);
        }
        if let Some(attempt) = load_attempt_record(&surface.root, request)? {
            if attempt.runs == current_runs {
                return Ok(OnDemandCombineOutcome::NotReady);
            }
        }
        inner.running.insert(request.to_string());
        (
            RunningGuard {
                state: Arc::clone(&surface.requests),
                request: request.to_string(),
            },
            current_runs,
        )
    };

    let _running_guard = running_guard;
    match execute_combine(&surface.root, request, current_runs) {
        ExecutedCombine::Combined {
            runs,
            record: Some(rec),
            ..
        } if rec.state == CombineState::Combined => {
            let attempt = AttemptRecord {
                runs,
                result: AttemptResult::Combined,
                error: None,
                reported: true,
            };
            write_attempt_record(&surface.root, request, &attempt)?;
            Ok(OnDemandCombineOutcome::Combined)
        }
        ExecutedCombine::Combined {
            runs,
            record,
            load_error,
        } => {
            let error = load_error.unwrap_or_else(|| match record {
                Some(rec) => format!(
                    "combine exited 0 for {request} with unexpected state {:?}",
                    rec.state
                ),
                None => format!("combine record is missing after combine for {request}"),
            });
            let attempt = AttemptRecord {
                runs,
                result: AttemptResult::Error,
                error: Some(error.clone()),
                reported: true,
            };
            write_attempt_record(&surface.root, request, &attempt)?;
            Ok(OnDemandCombineOutcome::Failed(format_error_failure(
                request, &error,
            )))
        }
        ExecutedCombine::Conflict { runs, message } => {
            let attempt = AttemptRecord {
                runs,
                result: AttemptResult::Conflict,
                error: None,
                reported: true,
            };
            write_attempt_record(&surface.root, request, &attempt)?;
            Ok(OnDemandCombineOutcome::Failed(message))
        }
        ExecutedCombine::CheckFailed { runs, message } => {
            let attempt = AttemptRecord {
                runs,
                result: AttemptResult::CheckFailed,
                error: None,
                reported: true,
            };
            write_attempt_record(&surface.root, request, &attempt)?;
            Ok(OnDemandCombineOutcome::Failed(message))
        }
        ExecutedCombine::Error {
            runs,
            error,
            message,
        } => {
            let attempt = AttemptRecord {
                runs,
                result: AttemptResult::Error,
                error: Some(error),
                reported: true,
            };
            write_attempt_record(&surface.root, request, &attempt)?;
            Ok(OnDemandCombineOutcome::Failed(message))
        }
    }
}

pub fn maybe_combine(surface: &Surface, request: &str) -> Result<bool, String> {
    crate::dispatch::validate_request_id(request)?;
    let wt_dir = surface.root.join(".wt");
    let mut metrics = PollMetrics::default();
    let index = StartIndex::load_for_request(&wt_dir, request, &mut metrics)?;
    match check_request_ownership_in_index(&surface.surface_id, &index, request) {
        Ok(RequestOwnership::Owned) => {}
        Ok(
            RequestOwnership::OtherSurface | RequestOwnership::Unowned | RequestOwnership::NotFound,
        ) => return Ok(false),
        Err(RequestOwnershipError::Mixed(msg) | RequestOwnershipError::IoOrParse(msg)) => {
            return Err(msg);
        }
    }
    if conversation_busy(surface) {
        return Ok(false);
    }
    let mut disk = RunDiskCache::for_surface(surface);
    match request_readiness_with_index(&surface.root, request, &index, &mut disk, true)? {
        Readiness::Waiting { .. } | Readiness::Redone => return Ok(false),
        Readiness::Ready => {}
    }

    let published = load_published_record(&surface.root, request)?;
    if published.landed_head.is_some() || published.archived_at.is_some() {
        return Ok(false);
    }

    let mut branches = LazyGitBranches::default();
    let existing_record = load_combine_record(&surface.root, request)?;
    if let Some(ref rec) = existing_record {
        if request_is_done_with_index(
            &surface.root,
            request,
            rec,
            &index,
            &mut disk,
            &mut branches,
            &mut metrics,
        )? {
            return Ok(false);
        }
    }

    let current_runs = resolve_current_run_tips_with_index(
        &surface.root,
        request,
        &index,
        &mut disk,
        &mut branches,
        &mut metrics,
    )?;

    let mut ref_tips = LazyRefTipsSnapshot::default();
    let mut clean_ctx = None;
    if let Some(ref rec) = existing_record {
        if rec.runs == current_runs
            && is_combined_record_merged_lazy(
                &surface.root,
                &mut ref_tips,
                &mut clean_ctx,
                &mut metrics,
                rec,
            )?
        {
            return Ok(false);
        }
    }
    if are_active_runs_merged_lazy(
        &surface.root,
        &mut ref_tips,
        &mut clean_ctx,
        &mut metrics,
        &current_runs,
    )? {
        return Ok(false);
    }

    {
        let mut inner = surface.requests.lock_inner();
        if inner.running.contains(request) {
            return Ok(false);
        }
        if let Some(mut attempt) = load_attempt_record(&surface.root, request)? {
            if attempt.runs == current_runs {
                if !attempt.reported {
                    if attempt.result == AttemptResult::Combined {
                        let published_now = load_published_record(&surface.root, request)?;
                        if is_request_already_published(&published_now) {
                            attempt.reported = true;
                            write_attempt_record(&surface.root, request, &attempt)?;
                            return Ok(false);
                        }
                    }
                    let event_kind = match attempt.result {
                        AttemptResult::Combined => "combine_ok",
                        AttemptResult::Conflict
                        | AttemptResult::CheckFailed
                        | AttemptResult::Error => "combine_failed",
                    };
                    match retry_attempt_message(&surface.root, request, &attempt) {
                        Ok(msg) => match surface.session.queue_harness_event(
                            request,
                            &msg,
                            Some(event_kind),
                        ) {
                            Ok(_) => {
                                attempt.reported = true;
                                write_attempt_record(&surface.root, request, &attempt)?;
                            }
                            Err(e) => {
                                surface.session.record_error(&format!(
                                    "failed to queue combine result for {request}: {e}"
                                ));
                            }
                        },
                        Err(e) => {
                            let msg = format_error_failure(request, &e);
                            record_and_report_failure(
                                &surface.root,
                                &surface.session,
                                request,
                                attempt.runs,
                                AttemptResult::Error,
                                Some(e),
                                &msg,
                            );
                        }
                    }
                }
                return Ok(false);
            }
        }
        inner.running.insert(request.to_string());
    }

    let root = surface.root.clone();
    let session = surface.session.clone();
    let requests_state = Arc::clone(&surface.requests);
    let request_owned = request.to_string();

    std::thread::spawn(move || {
        let _guard = RunningGuard {
            state: Arc::clone(&requests_state),
            request: request_owned.clone(),
        };
        match execute_combine(&root, &request_owned, current_runs) {
            ExecutedCombine::Combined {
                runs,
                record,
                load_error,
            } => {
                if let Some(err_msg) = load_error {
                    session.record_error(&err_msg);
                }
                let already_published = if record.is_some() {
                    match load_published_record(&root, &request_owned) {
                        Ok(published) => is_request_already_published(&published),
                        Err(e) => {
                            session.record_error(&format!(
                                "failed to read published record for {request_owned}: {e}"
                            ));
                            false
                        }
                    }
                } else {
                    false
                };
                let mut attempt = AttemptRecord {
                    runs,
                    result: AttemptResult::Combined,
                    error: None,
                    reported: already_published,
                };
                if let Err(e) = write_attempt_record(&root, &request_owned, &attempt) {
                    session.record_error(&format!(
                        "failed to write attempt record for {request_owned}: {e}"
                    ));
                }
                if !already_published {
                    if let Some(rec) = record {
                        let msg = format_combined_message(&rec);
                        match session.queue_harness_event(&request_owned, &msg, Some("combine_ok"))
                        {
                            Ok(_) => {
                                attempt.reported = true;
                                if let Err(e) =
                                    write_attempt_record(&root, &request_owned, &attempt)
                                {
                                    session.record_error(&format!(
                                        "failed to write attempt record for {request_owned}: {e}"
                                    ));
                                }
                            }
                            Err(e) => {
                                session.record_error(&format!(
                                    "failed to queue combine result for {request_owned}: {e}"
                                ));
                            }
                        }
                    }
                }
            }
            ExecutedCombine::Conflict { runs, message } => {
                record_and_report_failure(
                    &root,
                    &session,
                    &request_owned,
                    runs,
                    AttemptResult::Conflict,
                    None,
                    &message,
                );
            }
            ExecutedCombine::CheckFailed { runs, message } => {
                record_and_report_failure(
                    &root,
                    &session,
                    &request_owned,
                    runs,
                    AttemptResult::CheckFailed,
                    None,
                    &message,
                );
            }
            ExecutedCombine::Error {
                runs,
                error,
                message,
            } => {
                record_and_report_failure(
                    &root,
                    &session,
                    &request_owned,
                    runs,
                    AttemptResult::Error,
                    Some(error),
                    &message,
                );
            }
        }
    });

    Ok(true)
}

fn suggested_pr_fields(commits: &[CommitSummary]) -> (Option<String>, Option<String>) {
    if commits.is_empty() {
        return (None, None);
    }
    let title = commits[0].subject.clone();
    let body = commits
        .iter()
        .map(|c| c.subject.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    (Some(title), Some(body))
}

struct RequestGroup {
    request: String,
    max_started_at: u64,
    runs: Vec<(u64, String)>,
    owners: HashSet<Option<String>>,
    peer_started_bys: BTreeSet<String>,
}

#[derive(Default)]
struct LazyRefTipsSnapshot {
    loaded: Option<Result<crate::clean::RefTipsSnapshot, String>>,
}

impl LazyRefTipsSnapshot {
    fn load<'a>(
        &'a mut self,
        root: &Path,
        metrics: &mut PollMetrics,
    ) -> Result<&'a crate::clean::RefTipsSnapshot, String> {
        if self.loaded.is_none() {
            metrics.ref_tips_snapshot_loads += 1;
            self.loaded = Some(crate::clean::RefTipsSnapshot::load(root));
        }
        match self.loaded.as_ref().unwrap() {
            Ok(snapshot) => Ok(snapshot),
            Err(e) => Err(e.clone()),
        }
    }
}

struct RequestBuildContext<'a, 'r> {
    index: &'a StartIndex,
    disk: &'a mut RunDiskCache,
    branches: &'a mut LazyGitBranches,
    subjects: &'a mut CommitSubjectBatch,
    ref_tips: &'a mut LazyRefTipsSnapshot,
    clean_ctx: &'a mut Option<crate::clean::CleanContext<'r>>,
    metrics: &'a mut PollMetrics,
}

fn list_requests_for_with_metrics(
    surface: &Surface,
    target_request: Option<&str>,
    metrics: &mut PollMetrics,
) -> Result<Vec<RequestStatus>, String> {
    let wt_dir = surface.root.join(".wt");
    let index = StartIndex::load_inner(&wt_dir, target_request, false, metrics)?;
    let mut groups: BTreeMap<String, RequestGroup> = BTreeMap::new();
    for info in &index.runs {
        let Some(ref req_id) = info.request else {
            continue;
        };
        if let Some(target) = target_request {
            if req_id != target {
                continue;
            }
        }
        let entry = groups
            .entry(req_id.clone())
            .or_insert_with(|| RequestGroup {
                request: req_id.clone(),
                max_started_at: 0,
                runs: Vec::new(),
                owners: HashSet::new(),
                peer_started_bys: BTreeSet::new(),
            });
        entry.owners.insert(info.surface.clone());
        if let Some(ref peer) = info.started_by {
            entry.peer_started_bys.insert(peer.clone());
        }
        if info.is_research {
            continue;
        }
        if info.started_at > entry.max_started_at {
            entry.max_started_at = info.started_at;
        }
        entry.runs.push((info.started_at, info.id.clone()));
    }

    let mut ordered: Vec<RequestGroup> = Vec::new();
    for group in groups.into_values() {
        if group.owners.len() > 1 {
            return Err(format!(
                "request {} has runs from more than one surface",
                group.request
            ));
        }
        resolve_request_started_by(&group.request, &group.peer_started_bys)?;
        if group.runs.is_empty() {
            continue;
        }
        let owner = group.owners.iter().next().and_then(|o| o.as_deref());
        if owner != Some(surface.surface_id.as_str()) {
            continue;
        }
        ordered.push(group);
    }
    ordered.sort_by(|a, b| {
        b.max_started_at
            .cmp(&a.max_started_at)
            .then_with(|| b.request.cmp(&a.request))
    });

    let mut records: Vec<Result<Option<CombineRecord>, String>> = Vec::with_capacity(ordered.len());
    let mut all_commit_shas: Vec<String> = Vec::new();
    for group in &ordered {
        let rec_res = load_combine_record(&surface.root, &group.request);
        if let Ok(Some(ref rec)) = rec_res {
            all_commit_shas.extend(rec.commits.iter().cloned());
        }
        records.push(rec_res);
    }

    let mut disk = RunDiskCache::for_surface(surface);
    let mut branches = LazyGitBranches::default();
    let mut subjects = CommitSubjectBatch::default();
    let mut ref_tips = LazyRefTipsSnapshot::default();
    let mut clean_ctx = None;
    if !all_commit_shas.is_empty() {
        subjects.prefetch(&surface.root, &all_commit_shas, metrics)?;
    }

    let busy = conversation_busy(surface);
    let mut ctx = RequestBuildContext {
        index: &index,
        disk: &mut disk,
        branches: &mut branches,
        subjects: &mut subjects,
        ref_tips: &mut ref_tips,
        clean_ctx: &mut clean_ctx,
        metrics,
    };
    let mut result = Vec::with_capacity(ordered.len());
    for (mut group, record_res) in ordered.into_iter().zip(records) {
        group
            .runs
            .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let run_ids: Vec<String> = group.runs.into_iter().map(|(_, id)| id).collect();
        let started_by = resolve_request_started_by(&group.request, &group.peer_started_bys)?;
        let is_combining = surface.requests.is_combining(&group.request);
        let is_landing = surface.requests.is_landing(&group.request);
        result.push(build_request_status(
            &surface.root,
            is_combining,
            is_landing,
            true,
            group.request,
            run_ids,
            started_by,
            busy,
            record_res,
            &mut ctx,
        ));
    }
    Ok(result)
}

fn list_requests_with_metrics(
    surface: &Surface,
    metrics: &mut PollMetrics,
) -> Result<Vec<RequestStatus>, String> {
    list_requests_for_with_metrics(surface, None, metrics)
}

fn status_for_request(surface: &Surface, request: &str) -> Result<RequestStatus, String> {
    let mut metrics = PollMetrics::default();
    list_requests_for_with_metrics(surface, Some(request), &mut metrics)?
        .into_iter()
        .next()
        .ok_or_else(|| format!("unknown request {request}"))
}

pub fn list_requests(surface: &Surface) -> Result<Vec<RequestStatus>, String> {
    let mut metrics = PollMetrics::default();
    list_requests_with_metrics(surface, &mut metrics)
}

/// Lists all requests in a repository without requiring an active `Surface` or mutating state.
pub fn list_workspace_requests(root: &Path) -> Result<Vec<RequestStatus>, String> {
    let wt_dir = root.join(".wt");
    if !wt_dir.is_dir() {
        return Ok(Vec::new());
    }

    let mut metrics = PollMetrics::default();
    let index = StartIndex::load_lenient(&wt_dir, &mut metrics)?;
    let mut groups: BTreeMap<String, RequestGroup> = BTreeMap::new();
    for info in &index.runs {
        let Some(ref req_id) = info.request else {
            continue;
        };
        let entry = groups
            .entry(req_id.clone())
            .or_insert_with(|| RequestGroup {
                request: req_id.clone(),
                max_started_at: 0,
                runs: Vec::new(),
                owners: HashSet::new(),
                peer_started_bys: BTreeSet::new(),
            });
        entry.owners.insert(info.surface.clone());
        if let Some(ref peer) = info.started_by {
            entry.peer_started_bys.insert(peer.clone());
        }
        if info.is_research {
            continue;
        }
        if info.started_at > entry.max_started_at {
            entry.max_started_at = info.started_at;
        }
        entry.runs.push((info.started_at, info.id.clone()));
    }

    let mut seen_requests: HashSet<String> = HashSet::new();
    let mut ordered: Vec<RequestGroup> = Vec::new();
    for group in groups.into_values() {
        resolve_request_started_by(&group.request, &group.peer_started_bys)?;
        if group.runs.is_empty() {
            continue;
        }
        seen_requests.insert(group.request.clone());
        ordered.push(group);
    }
    ordered.sort_by(|a, b| {
        b.max_started_at
            .cmp(&a.max_started_at)
            .then_with(|| b.request.cmp(&a.request))
    });

    let mut records: Vec<Result<Option<CombineRecord>, String>> = Vec::with_capacity(ordered.len());
    for group in &ordered {
        records.push(load_combine_record(root, &group.request));
    }

    let mut disk = RunDiskCache::default();
    let mut branches = LazyGitBranches::default();
    let mut subjects = CommitSubjectBatch::default();
    let mut ref_tips = LazyRefTipsSnapshot::default();
    let mut clean_ctx = None;
    let mut ctx = RequestBuildContext {
        index: &index,
        disk: &mut disk,
        branches: &mut branches,
        subjects: &mut subjects,
        ref_tips: &mut ref_tips,
        clean_ctx: &mut clean_ctx,
        metrics: &mut metrics,
    };

    let mut result = Vec::with_capacity(ordered.len());
    for (mut group, record_res) in ordered.into_iter().zip(records) {
        group
            .runs
            .sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
        let run_ids: Vec<String> = group.runs.into_iter().map(|(_, id)| id).collect();
        let started_by = resolve_request_started_by(&group.request, &group.peer_started_bys)?;
        result.push(build_request_status(
            root,
            false,
            false,
            false,
            group.request,
            run_ids,
            started_by,
            false,
            record_res,
            &mut ctx,
        ));
    }

    let combined_dir = wt_dir.join("combined");
    if let Ok(entries) = std::fs::read_dir(&combined_dir) {
        let mut standalone_reqs: Vec<String> = Vec::new();
        for entry in entries.flatten() {
            let fname = entry.file_name().to_string_lossy().to_string();
            if fname.ends_with(".attempt.json") || fname.ends_with(".published.json") {
                continue;
            }
            let Some(req_id) = fname.strip_suffix(".json") else {
                continue;
            };
            if req_id.is_empty()
                || seen_requests.contains(req_id)
                || crate::dispatch::validate_request_id(req_id).is_err()
            {
                continue;
            }
            standalone_reqs.push(req_id.to_string());
        }
        standalone_reqs.sort();
        for req_id in standalone_reqs {
            result.push(build_standalone_combine_status(
                root,
                req_id,
                ctx.ref_tips,
                ctx.clean_ctx,
                ctx.metrics,
            ));
        }
    }

    Ok(result)
}

fn build_standalone_combine_status<'r>(
    root: &'r Path,
    request: String,
    ref_tips: &mut LazyRefTipsSnapshot,
    clean_ctx: &mut Option<crate::clean::CleanContext<'r>>,
    metrics: &mut PollMetrics,
) -> RequestStatus {
    let record_res = load_combine_record(root, &request);
    let published_res = load_published_record(root, &request);

    let mut status = RequestStatus {
        request,
        runs: Vec::new(),
        left_out: Vec::new(),
        state: String::new(),
        waiting_reasons: Vec::new(),
        branch: None,
        base: None,
        commits: Vec::new(),
        check: None,
        conflicting_run: None,
        conflicting_files: Vec::new(),
        failing_step: None,
        output_tail: None,
        error: None,
        suggested_title: None,
        suggested_body: None,
        pushed: false,
        landed: false,
        landing: false,
        landed_reason: None,
        archived_at: None,
        pull_request_url: None,
        started_by: None,
    };

    let published = match published_res {
        Ok(p) => p,
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            return status;
        }
    };
    let record = match record_res {
        Ok(Some(rec)) => rec,
        Ok(None) => {
            status.state = "waiting".to_string();
            return status;
        }
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            return status;
        }
    };

    status.runs = record.runs.iter().map(|r| r.id.clone()).collect();
    status.branch = Some(record.branch.clone());
    status.base = Some(record.base.clone());
    status.commits = record
        .commits
        .iter()
        .map(|sha| CommitSummary {
            sha: sha.clone(),
            subject: String::new(),
        })
        .collect();
    status.check = Some(record.check);
    status.conflicting_run = record.conflicting_run.clone();
    status.conflicting_files = record.conflicting_files.clone();
    status.failing_step = record.failing_step.clone();
    status.pushed = record.state == CombineState::Combined && is_record_pushed(&published, &record);
    status.landed = published.landed_head.is_some();
    status.pull_request_url = published.pull_request_url.clone();
    status.archived_at = published.archived_at;

    if published.archived_at.is_some() {
        status.state = "archived".to_string();
    } else if published.landed_head.is_some() {
        status.state = "landed".to_string();
    } else {
        match record.state {
            CombineState::Combined => {
                match is_combined_record_merged_lazy(root, ref_tips, clean_ctx, metrics, &record) {
                    Ok(true) => {
                        status.state = "landed".to_string();
                        status.landed = true;
                        status.landed_reason = Some("merged_in_main".to_string());
                    }
                    Ok(false) => {
                        status.state = "combined".to_string();
                    }
                    Err(e) => {
                        status.state = "error".to_string();
                        status.error = Some(e);
                    }
                }
            }
            CombineState::Conflict => {
                status.state = "conflict".to_string();
            }
            CombineState::CheckFailed => {
                status.state = "check_failed".to_string();
            }
        }
    }

    status
}

fn is_combined_record_merged<'r>(
    root: &'r Path,
    snapshot: &crate::clean::RefTipsSnapshot,
    clean_ctx: &mut Option<crate::clean::CleanContext<'r>>,
    rec: &CombineRecord,
) -> Result<bool, String> {
    if rec.state != CombineState::Combined || (rec.commits.is_empty() && rec.runs.is_empty()) {
        return Ok(false);
    }
    if let Some(tip) = snapshot.branch_tip(&rec.branch) {
        if tip != rec.base
            && crate::clean::cached_branch_merged_kind(root, snapshot, &rec.branch, clean_ctx)?
                .is_some()
        {
            return Ok(true);
        }
    }
    if let Some(head) = rec.commits.last() {
        if head != &rec.base
            && crate::clean::cached_commit_merged_kind(root, snapshot, head, clean_ctx)?.is_some()
        {
            return Ok(true);
        }
    }
    if rec.runs.is_empty() {
        return Ok(false);
    }
    for r in &rec.runs {
        if crate::clean::run_start_base_sha(root, &r.id)?.as_deref() == Some(r.tip.as_str()) {
            return Ok(false);
        }
        if crate::clean::cached_commit_merged_kind(root, snapshot, &r.tip, clean_ctx)?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn is_combined_record_merged_lazy<'r>(
    root: &'r Path,
    ref_tips: &mut LazyRefTipsSnapshot,
    clean_ctx: &mut Option<crate::clean::CleanContext<'r>>,
    metrics: &mut PollMetrics,
    rec: &CombineRecord,
) -> Result<bool, String> {
    if rec.state != CombineState::Combined || (rec.commits.is_empty() && rec.runs.is_empty()) {
        return Ok(false);
    }
    let snapshot = ref_tips.load(root, metrics)?;
    is_combined_record_merged(root, snapshot, clean_ctx, rec)
}

fn are_active_runs_merged<'r>(
    root: &'r Path,
    snapshot: &crate::clean::RefTipsSnapshot,
    clean_ctx: &mut Option<crate::clean::CleanContext<'r>>,
    current_runs: &[CombinedRun],
) -> Result<bool, String> {
    if current_runs.is_empty() {
        return Ok(false);
    }
    for r in current_runs {
        if crate::clean::run_start_base_sha(root, &r.id)?.as_deref() == Some(r.tip.as_str()) {
            return Ok(false);
        }
        if crate::clean::cached_commit_merged_kind(root, snapshot, &r.tip, clean_ctx)?.is_none() {
            return Ok(false);
        }
    }
    Ok(true)
}

fn are_active_runs_merged_lazy<'r>(
    root: &'r Path,
    ref_tips: &mut LazyRefTipsSnapshot,
    clean_ctx: &mut Option<crate::clean::CleanContext<'r>>,
    metrics: &mut PollMetrics,
    current_runs: &[CombinedRun],
) -> Result<bool, String> {
    if current_runs.is_empty() {
        return Ok(false);
    }
    let snapshot = ref_tips.load(root, metrics)?;
    are_active_runs_merged(root, snapshot, clean_ctx, current_runs)
}

/// Records `archived_at` in `.wt/combined/<request>.published.json` and returns the updated record.
pub fn archive_published_record(
    root: &Path,
    request: &str,
    now_secs: u64,
) -> Result<PublishedRecord, String> {
    crate::dispatch::validate_request_id(request)?;
    let mut record = load_published_record(root, request)?;
    record.archived_at = Some(now_secs);
    write_published_record(root, request, &record)?;
    Ok(record)
}

/// Archives a request by recording `archived_at` in `.wt/combined/<request>.published.json`.
pub fn archive_request(
    surface: &Surface,
    request: &str,
    now_secs: u64,
) -> Result<PublishedRecord, RequestActionError> {
    crate::dispatch::validate_request_id(request).map_err(RequestActionError::BadRequest)?;
    match check_request_ownership(surface, request) {
        Ok(RequestOwnership::Owned) => {}
        Ok(RequestOwnership::NotFound) => {
            return Err(RequestActionError::BadRequest(format!(
                "unknown request {request}"
            )));
        }
        Ok(RequestOwnership::OtherSurface | RequestOwnership::Unowned) => {
            return Err(RequestActionError::NotOwned(format!(
                "request {request} is not owned by this surface"
            )));
        }
        Err(RequestOwnershipError::Mixed(msg) | RequestOwnershipError::IoOrParse(msg)) => {
            return Err(RequestActionError::Internal(msg));
        }
    }
    archive_published_record(&surface.root, request, now_secs).map_err(RequestActionError::Internal)
}

/// Unarchives a request by clearing `archived_at` in `.wt/combined/<request>.published.json`.
pub fn unarchive_request(
    surface: &Surface,
    request: &str,
) -> Result<PublishedRecord, RequestActionError> {
    crate::dispatch::validate_request_id(request).map_err(RequestActionError::BadRequest)?;
    match check_request_ownership(surface, request) {
        Ok(RequestOwnership::Owned) => {}
        Ok(RequestOwnership::NotFound) => {
            return Err(RequestActionError::BadRequest(format!(
                "unknown request {request}"
            )));
        }
        Ok(RequestOwnership::OtherSurface | RequestOwnership::Unowned) => {
            return Err(RequestActionError::NotOwned(format!(
                "request {request} is not owned by this surface"
            )));
        }
        Err(RequestOwnershipError::Mixed(msg) | RequestOwnershipError::IoOrParse(msg)) => {
            return Err(RequestActionError::Internal(msg));
        }
    }
    let mut record =
        load_published_record(&surface.root, request).map_err(RequestActionError::Internal)?;
    record.archived_at = None;
    write_published_record(&surface.root, request, &record)
        .map_err(RequestActionError::Internal)?;
    Ok(record)
}

#[allow(clippy::too_many_arguments)]
fn build_request_status<'r>(
    root: &'r Path,
    is_combining: bool,
    is_landing: bool,
    resolve_subjects: bool,
    request: String,
    runs: Vec<String>,
    started_by: Option<String>,
    conversation_busy: bool,
    record_res: Result<Option<CombineRecord>, String>,
    ctx: &mut RequestBuildContext<'_, 'r>,
) -> RequestStatus {
    let published_res = load_published_record(root, &request);
    let attempt_res = load_attempt_record(root, &request);
    let left_out_res: Result<Vec<String>, String> = runs
        .iter()
        .filter_map(|id| match ctx.disk.is_left_out(root, id) {
            Ok(true) => Some(Ok(id.clone())),
            Ok(false) => None,
            Err(e) => Some(Err(e)),
        })
        .collect();
    let left_out = left_out_res.as_ref().ok().cloned().unwrap_or_default();

    let (pushed, landed, pull_request_url, archived_at) = match (&published_res, &record_res) {
        (Ok(p), Ok(Some(rec))) => (
            rec.state == CombineState::Combined && is_record_pushed(p, rec),
            p.landed_head.is_some(),
            p.pull_request_url.clone(),
            p.archived_at,
        ),
        (Ok(p), _) => (
            false,
            p.landed_head.is_some(),
            p.pull_request_url.clone(),
            p.archived_at,
        ),
        (Err(_), _) => (false, false, None, None),
    };

    let mut status = RequestStatus {
        request: request.clone(),
        runs,
        left_out,
        state: String::new(),
        waiting_reasons: Vec::new(),
        branch: None,
        base: None,
        commits: Vec::new(),
        check: None,
        conflicting_run: None,
        conflicting_files: Vec::new(),
        failing_step: None,
        output_tail: None,
        error: None,
        suggested_title: None,
        suggested_body: None,
        pushed,
        landed,
        landing: is_landing && !landed && archived_at.is_none(),
        landed_reason: None,
        archived_at,
        pull_request_url,
        started_by,
    };

    if is_combining {
        status.state = "combining".to_string();
        if let Ok(Some(rec)) = record_res {
            populate_record_metadata(root, &rec, &mut status, resolve_subjects, ctx);
        }
        return status;
    }

    if let Err(e) = left_out_res {
        status.state = "error".to_string();
        status.error = Some(e);
        return status;
    }

    let published = match published_res {
        Ok(p) => p,
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            return status;
        }
    };

    let attempt = match attempt_res {
        Ok(a) => a,
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            return status;
        }
    };

    let record = match record_res {
        Ok(r) => r,
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            return status;
        }
    };

    if published.archived_at.is_some() {
        status.state = "archived".to_string();
        if let Some(ref rec) = record {
            populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
        }
        return status;
    }

    if published.landed_head.is_some() {
        status.state = "landed".to_string();
        if let Some(ref rec) = record {
            populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
        }
        return status;
    }

    match request_readiness_with_index(root, &request, ctx.index, ctx.disk, false) {
        Err(e) => {
            status.state = "error".to_string();
            status.error = Some(e);
            status
        }
        Ok(Readiness::Redone) => {
            status.state = "redone".to_string();
            if let Some(ref rec) = record {
                populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
            }
            status
        }
        Ok(Readiness::Waiting { reasons }) => {
            if let Some(ref rec) = record {
                let wt_dir = root.join(".wt");
                let rec_map: HashMap<&str, &CombinedRun> =
                    rec.runs.iter().map(|r| (r.id.as_str(), r)).collect();
                let active_ids: Vec<&String> = status
                    .runs
                    .iter()
                    .filter(|id| !status.left_out.contains(id))
                    .collect();
                let mut all_active_match_rec = !active_ids.is_empty();
                for id in active_ids {
                    let Some(recorded_run) = rec_map.get(id.as_str()) else {
                        all_active_match_rec = false;
                        break;
                    };
                    match ctx.disk.summary(&wt_dir, id) {
                        Ok(Some(val)) => {
                            let is_verified =
                                val.get("outcome").and_then(|v| v.as_str()) == Some("verified");
                            if !is_verified {
                                all_active_match_rec = false;
                                break;
                            }
                        }
                        Ok(None) => {
                            all_active_match_rec = false;
                            break;
                        }
                        Err(e) => {
                            status.state = "error".to_string();
                            status.error = Some(e);
                            return status;
                        }
                    }
                    match crate::clean::is_run_currently_running(root, id) {
                        Ok(true) => {
                            all_active_match_rec = false;
                            break;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            status.state = "error".to_string();
                            status.error = Some(e);
                            return status;
                        }
                    }
                    match ctx.branches.check_recorded_run_branch(
                        root,
                        &wt_dir,
                        recorded_run,
                        ctx.disk,
                        ctx.metrics,
                    ) {
                        Ok(
                            CombinedRunBranchState::AtRecordedTip | CombinedRunBranchState::Gone,
                        ) => {}
                        Ok(CombinedRunBranchState::Changed) => {
                            all_active_match_rec = false;
                            break;
                        }
                        Err(e) => {
                            status.state = "error".to_string();
                            status.error = Some(e);
                            return status;
                        }
                    }
                }
                if all_active_match_rec {
                    match is_combined_record_merged_lazy(
                        root,
                        ctx.ref_tips,
                        ctx.clean_ctx,
                        ctx.metrics,
                        rec,
                    ) {
                        Ok(true) => {
                            status.state = "landed".to_string();
                            status.landed = true;
                            status.landed_reason = Some("merged_in_main".to_string());
                            populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
                            return status;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            status.state = "error".to_string();
                            status.error = Some(e);
                            return status;
                        }
                    }
                }
            }
            status.state = "waiting".to_string();
            status.waiting_reasons = reasons;
            if let Some(ref rec) = record {
                populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
            }
            status
        }
        Ok(Readiness::Ready) => {
            if let Some(ref rec) = record {
                match request_is_done_with_index(
                    root,
                    &request,
                    rec,
                    ctx.index,
                    ctx.disk,
                    ctx.branches,
                    ctx.metrics,
                ) {
                    Ok(true) => {
                        match is_combined_record_merged_lazy(
                            root,
                            ctx.ref_tips,
                            ctx.clean_ctx,
                            ctx.metrics,
                            rec,
                        ) {
                            Ok(true) => {
                                status.state = "landed".to_string();
                                status.landed = true;
                                status.landed_reason = Some("merged_in_main".to_string());
                            }
                            Ok(false) => {
                                status.state = "done".to_string();
                            }
                            Err(e) => {
                                status.state = "error".to_string();
                                status.error = Some(e);
                                return status;
                            }
                        }
                        populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
                        return status;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        status.state = "error".to_string();
                        status.error = Some(e);
                        return status;
                    }
                }
            }
            let current_runs = match resolve_current_run_tips_with_index(
                root,
                &request,
                ctx.index,
                ctx.disk,
                ctx.branches,
                ctx.metrics,
            ) {
                Ok(t) => t,
                Err(e) => {
                    status.state = "error".to_string();
                    status.error = Some(e);
                    return status;
                }
            };
            if let Some(ref rec) = record {
                if rec.runs == current_runs {
                    match is_combined_record_merged_lazy(
                        root,
                        ctx.ref_tips,
                        ctx.clean_ctx,
                        ctx.metrics,
                        rec,
                    ) {
                        Ok(true) => {
                            status.state = "landed".to_string();
                            status.landed = true;
                            status.landed_reason = Some("merged_in_main".to_string());
                            populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
                            return status;
                        }
                        Ok(false) => {}
                        Err(e) => {
                            status.state = "error".to_string();
                            status.error = Some(e);
                            return status;
                        }
                    }
                }
            }
            match are_active_runs_merged_lazy(
                root,
                ctx.ref_tips,
                ctx.clean_ctx,
                ctx.metrics,
                &current_runs,
            ) {
                Ok(true) => {
                    status.state = "landed".to_string();
                    status.landed = true;
                    status.landed_reason = Some("merged_in_main".to_string());
                    if let Some(ref rec) = record {
                        populate_record_metadata(root, rec, &mut status, resolve_subjects, ctx);
                    }
                    return status;
                }
                Ok(false) => {}
                Err(e) => {
                    status.state = "error".to_string();
                    status.error = Some(e);
                    return status;
                }
            }
            if let Some(ref att) = attempt {
                if att.runs == current_runs && att.result == AttemptResult::Error {
                    status.state = "error".to_string();
                    status.error = att.error.clone();
                    return status;
                }
            }
            let Some(rec) = record else {
                status.state = "waiting".to_string();
                status.waiting_reasons = vec![ready_waiting_reason(conversation_busy)];
                return status;
            };
            if !record_runs_match_tips(&rec, &current_runs) {
                status.state = "waiting".to_string();
                status.waiting_reasons = vec![ready_waiting_reason(conversation_busy)];
                populate_record_metadata(root, &rec, &mut status, resolve_subjects, ctx);
                return status;
            }

            let commits = if resolve_subjects {
                match ctx.subjects.resolve(root, &rec.commits, ctx.metrics) {
                    Ok(c) => c,
                    Err(e) => {
                        status.state = "error".to_string();
                        status.error = Some(e);
                        return status;
                    }
                }
            } else {
                rec.commits
                    .iter()
                    .map(|sha| CommitSummary {
                        sha: sha.clone(),
                        subject: String::new(),
                    })
                    .collect()
            };

            status.branch = Some(rec.branch.clone());
            status.base = Some(rec.base.clone());
            status.commits = commits;
            status.check = Some(rec.check);
            status.conflicting_run = rec.conflicting_run.clone();
            status.conflicting_files = rec.conflicting_files.clone();
            status.failing_step = rec.failing_step.clone();
            status.output_tail = rec.output_tail.clone();

            match rec.state {
                CombineState::Combined => {
                    if ctx.branches.branch_matches_record(root, &rec, ctx.metrics) {
                        status.state = "combined".to_string();
                        if resolve_subjects {
                            let (title, body) = suggested_pr_fields(&status.commits);
                            status.suggested_title = title;
                            status.suggested_body = body;
                        }
                    } else {
                        status.state = "waiting".to_string();
                        status.waiting_reasons = vec![ready_waiting_reason(conversation_busy)];
                    }
                }
                CombineState::Conflict => {
                    status.state = "conflict".to_string();
                }
                CombineState::CheckFailed => {
                    status.state = "check_failed".to_string();
                }
            }
            status
        }
    }
}

fn populate_record_metadata(
    root: &Path,
    rec: &CombineRecord,
    status: &mut RequestStatus,
    resolve_subjects: bool,
    ctx: &mut RequestBuildContext<'_, '_>,
) {
    status.branch = Some(rec.branch.clone());
    status.base = Some(rec.base.clone());
    if resolve_subjects {
        if let Ok(commits) = ctx.subjects.resolve(root, &rec.commits, ctx.metrics) {
            status.commits = commits;
        }
    } else {
        status.commits = rec
            .commits
            .iter()
            .map(|sha| CommitSummary {
                sha: sha.clone(),
                subject: String::new(),
            })
            .collect();
    }
    status.check = Some(rec.check);
    status.conflicting_run = rec.conflicting_run.clone();
    status.conflicting_files = rec.conflicting_files.clone();
    status.failing_step = rec.failing_step.clone();
    status.output_tail = rec.output_tail.clone();
}

pub fn push_request(surface: &Surface, request: &str) -> Result<(), RequestActionError> {
    request_owner_check(surface, request)?;
    if surface.requests.is_combining(request) {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is currently combining"
        )));
    }
    let record = load_combine_record(&surface.root, request)
        .map_err(RequestActionError::Internal)?
        .ok_or_else(|| {
            RequestActionError::Conflict(format!("request {request} has not been combined"))
        })?;
    if record.state != CombineState::Combined {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is not combined (state: {:?})",
            record.state
        )));
    }
    if request_is_done(&surface.root, request, &record).map_err(RequestActionError::Internal)? {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is done: its branches were already merged and removed"
        )));
    }

    let mut published =
        load_published_record(&surface.root, request).map_err(RequestActionError::Internal)?;
    if published.landed_head.is_some() {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is already landed"
        )));
    }

    let expected_remote_sha = published
        .pushed_commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    match surface
        .publisher
        .push_branch(&surface.root, &record.branch, expected_remote_sha)
    {
        Ok(()) => {
            let rev = format!("refs/heads/{}^{{commit}}", record.branch);
            let branch_commit =
                git_rev_parse(&surface.root, &rev).map_err(RequestActionError::Internal)?;
            published.pushed_commit = Some(branch_commit);
            write_published_record(&surface.root, request, &published)
                .map_err(RequestActionError::Internal)?;
            if let Err(e) = surface.session.record_decision(
                request,
                "push",
                Some(&format!("pushed {}", record.branch)),
                None,
            ) {
                surface.session.record_error(&format!(
                    "failed to record push decision for {request}: {e}"
                ));
            }
            Ok(())
        }
        Err(e) => {
            surface.session.record_error(&format!(
                "push failed for {request} ({}): {e}",
                record.branch
            ));
            Err(RequestActionError::Internal(e))
        }
    }
}

pub fn open_request_pull_request(
    surface: &Surface,
    request: &str,
    title: &str,
    body: &str,
) -> Result<String, RequestActionError> {
    request_owner_check(surface, request)?;
    let trimmed_title = title.trim();
    if trimmed_title.is_empty() {
        return Err(RequestActionError::BadRequest(
            "field title must not be empty".to_string(),
        ));
    }
    crate::publish::validate_pr_title(trimmed_title).map_err(RequestActionError::BadRequest)?;
    if surface.requests.is_combining(request) {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is currently combining"
        )));
    }
    let record = load_combine_record(&surface.root, request)
        .map_err(RequestActionError::Internal)?
        .ok_or_else(|| {
            RequestActionError::Conflict(format!("request {request} has not been combined"))
        })?;
    if record.state != CombineState::Combined {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is not combined (state: {:?})",
            record.state
        )));
    }
    if request_is_done(&surface.root, request, &record).map_err(RequestActionError::Internal)? {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is done: its branches were already merged and removed"
        )));
    }

    let mut published =
        load_published_record(&surface.root, request).map_err(RequestActionError::Internal)?;
    if published.archived_at.is_some() {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is archived"
        )));
    }
    if published.landed_head.is_some() {
        return Err(RequestActionError::Conflict(format!(
            "request {request} is already landed"
        )));
    }
    if !is_record_pushed(&published, &record) {
        return Err(RequestActionError::Conflict(format!(
            "branch {} must be pushed before opening a pull request",
            record.branch
        )));
    }

    let existing_pr_url = published
        .pull_request_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(String::from);

    let pr_result = match existing_pr_url.as_deref() {
        Some(existing_url) => {
            surface
                .publisher
                .edit_pull_request(&surface.root, existing_url, trimmed_title, body)
        }
        None => {
            surface
                .publisher
                .open_pull_request(&surface.root, &record.branch, trimmed_title, body)
        }
    };

    match pr_result {
        Ok(url) => {
            published.pull_request_url = Some(url.clone());
            write_published_record(&surface.root, request, &published)
                .map_err(RequestActionError::Internal)?;
            if let Err(e) =
                surface
                    .session
                    .record_decision(request, "pull_request", Some(&url), None)
            {
                surface.session.record_error(&format!(
                    "failed to record pull_request decision for {request}: {e}"
                ));
            }
            Ok(url)
        }
        Err(e) => {
            surface.session.record_error(&format!(
                "pull request failed for {request} ({}): {e}",
                record.branch
            ));
            Err(RequestActionError::Internal(e))
        }
    }
}

fn request_action_error_message(err: RequestActionError) -> String {
    match err {
        RequestActionError::BadRequest(msg)
        | RequestActionError::NotOwned(msg)
        | RequestActionError::Conflict(msg)
        | RequestActionError::Internal(msg) => msg,
    }
}

pub fn verify_auto_publish_branch(
    root: &Path,
    request: &str,
    branch: &str,
) -> Result<String, String> {
    let record = load_combine_record(root, request)?
        .ok_or_else(|| format!("combine record for request {request} is missing"))?;
    let expected = combine_record_tip(&record).to_string();
    crate::publish::verify_branch_commit(root, branch, &expected)?;
    Ok(expected)
}

fn format_publish_waiting_reason(
    root: &Path,
    status: &RequestStatus,
    is_auto_mode: bool,
) -> Result<String, String> {
    let wt_dir = root.join(".wt");
    let left_out: BTreeSet<&str> = status.left_out.iter().map(String::as_str).collect();
    let active_runs: Vec<&str> = status
        .runs
        .iter()
        .map(String::as_str)
        .filter(|id| !left_out.contains(*id))
        .collect();

    if active_runs.is_empty() {
        return Ok("no active runs for request".to_string());
    }

    let mut disk = RunDiskCache::new(Some(is_auto_mode));
    let mut still_running: Vec<&str> = Vec::new();
    let mut awaiting_review: Vec<&str> = Vec::new();
    let mut on_hold: Vec<&str> = Vec::new();
    let mut not_verified: Vec<String> = Vec::new();

    for id in active_runs {
        if crate::clean::is_run_currently_running(root, id).map_err(|e| {
            format!(
                "cannot check whether run {id} for request {} is currently running: {e}",
                status.request
            )
        })? {
            still_running.push(id);
            continue;
        }
        let outcome = match disk.summary(&wt_dir, id) {
            Ok(Some(val)) => val
                .get("outcome")
                .and_then(|v| v.as_str())
                .map(ToString::to_string),
            Ok(None) => {
                still_running.push(id);
                None
            }
            Err(_) => {
                not_verified.push(format!("{id} (unreadable summary)"));
                None
            }
        };

        let is_on_hold = matches!(crate::queue_actions::read_hold(root, id), Ok(Some(_)));
        if is_on_hold {
            on_hold.push(id);
        }

        if let Some(outcome_str) = outcome {
            if outcome_str != "verified" {
                not_verified.push(format!("{id} ({outcome_str})"));
            } else {
                let checks_path = wt_dir.join(format!("{id}.checks.json"));
                match crate::replay::read_checks_detailed(&checks_path) {
                    Ok(checks) if !checks.recorded => {
                        not_verified.push(format!("{id} (no checks file)"))
                    }
                    Ok(checks) => {
                        let card =
                            crate::replay::card_for_run(false, &outcome_str, true, &checks.flags);
                        let verdict = disk.verdict(root, id);
                        let cleared_by_verdict = matches!(
                            verdict,
                            Ok(Some(ReviewVerdict::Accepted | ReviewVerdict::Fixed))
                        );
                        let cleared_by_auto_accept = !cleared_by_verdict
                            && !is_on_hold
                            && matches!(verdict, Ok(None))
                            && matches!(
                                disk.auto_accept_flags(root),
                                Ok(allowed)
                                    if crate::review_checks::match_auto_accept_flags(
                                        &checks.flags,
                                        checks.model_review.as_ref(),
                                        &allowed.flags,
                                    )
                                    .is_some()
                            );
                        if card != "clean" && !cleared_by_verdict && !cleared_by_auto_accept {
                            awaiting_review.push(id);
                        }
                    }
                    Err(_) => not_verified.push(format!("{id} (unreadable checks file)")),
                }
            }
        }
    }

    let mut parts: Vec<String> = Vec::new();
    if !still_running.is_empty() {
        parts.push(format!("still running: {}", still_running.join(", ")));
    }
    if !awaiting_review.is_empty() {
        parts.push(format!(
            "awaiting review verdict: {}",
            awaiting_review.join(", ")
        ));
    }
    if !on_hold.is_empty() {
        parts.push(format!("on hold: {}", on_hold.join(", ")));
    }
    if !not_verified.is_empty() {
        parts.push(format!("not verified: {}", not_verified.join(", ")));
    }

    if !parts.is_empty() {
        let next_step = match (!still_running.is_empty(), !awaiting_review.is_empty()) {
            (true, true) => {
                "wait for running tasks to finish and resolve flagged runs with review verdicts before calling publish"
            }
            (true, false) => "wait for running tasks to finish before calling publish",
            (false, true) => "review and accept or fix flagged runs before calling publish",
            (false, false) if !on_hold.is_empty() => "release held runs before calling publish",
            (false, false) => "resolve or redo unverified runs before calling publish",
        };
        return Ok(format!("{} — {next_step}", parts.join("; ")));
    }

    let is_combine_pending = status.waiting_reasons.is_empty()
        || status
            .waiting_reasons
            .iter()
            .all(|r| r == "the conversation model is still working" || r == "waiting to combine");
    if is_combine_pending {
        Ok("all runs passed; combine runs automatically once this turn finishes — wait for the combined notification before calling publish".to_string())
    } else {
        Ok(status.waiting_reasons.join("; "))
    }
}

fn format_publish_not_ready(
    root: &Path,
    status: &RequestStatus,
    is_auto_mode: bool,
) -> Result<String, String> {
    let prefix = format!(
        "request {} is not ready to publish (state: {})",
        status.request, status.state
    );
    let detail = match status.state.as_str() {
        "waiting" => format_publish_waiting_reason(root, status, is_auto_mode)?,
        "combining" | "checking" => {
            "combine is currently running — wait for the combined notification before calling publish".to_string()
        }
        "conflict" => {
            let reason = match (&status.conflicting_run, status.conflicting_files.is_empty()) {
                (Some(run), false) => format!(
                    "run {run} conflicted on {}",
                    status.conflicting_files.join(", ")
                ),
                (Some(run), true) => format!("run {run} conflicted during combine"),
                (None, _) => "runs conflicted during combine".to_string(),
            };
            format!("{reason} — resolve the conflict and wait for re-combine before calling publish")
        }
        "check_failed" => {
            let reason = match &status.failing_step {
                Some(step) => format!("combined gate failed at `{step}`"),
                None => "combined gate failed".to_string(),
            };
            format!("{reason} — fix the failing check so the request can re-combine before calling publish")
        }
        "error" => {
            let reason = status
                .error
                .as_deref()
                .unwrap_or("combine encountered an error");
            format!("{reason} — fix the error and re-combine before calling publish")
        }
        "done" => match &status.pull_request_url {
            Some(url) => format!("already published at {url}"),
            None => "already published".to_string(),
        },
        "landed" => "already merged into the default branch".to_string(),
        "archived" => "request has been archived".to_string(),
        "redone" => "all runs in this request were left out or redone".to_string(),
        _ => return Ok(prefix),
    };
    Ok(format!("{prefix}: {detail}"))
}

pub fn publish_request_with_approval(
    surface: &Surface,
    approver: &dyn blyte_agent::approval::Approver,
    request: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    if let Some(started_by) = blyte_agent::tools::blyte_started_by() {
        return Err(format!(
            "cannot publish during a turn started by another surface ({started_by})"
        ));
    }
    let trimmed_title = title.trim();
    if trimmed_title.is_empty() {
        return Err("publish title must not be blank".to_string());
    }
    if title.chars().count() > blyte_agent::tools::PUBLISH_TITLE_MAX_CHARS {
        return Err(format!(
            "publish title must be at most {} characters",
            blyte_agent::tools::PUBLISH_TITLE_MAX_CHARS
        ));
    }
    crate::publish::validate_pr_title(trimmed_title)?;
    if body.len() > blyte_agent::tools::PUBLISH_BODY_MAX_BYTES {
        return Err(format!(
            "publish body must be at most {} bytes",
            blyte_agent::tools::PUBLISH_BODY_MAX_BYTES
        ));
    }
    crate::dispatch::validate_request_id(request)?;
    match check_request_ownership(surface, request) {
        Ok(RequestOwnership::Owned) => {}
        Ok(RequestOwnership::OtherSurface) => {
            return Err(format!("request {request} belongs to another surface"));
        }
        Ok(RequestOwnership::Unowned) => {
            return Err(format!("request {request} was not started by this surface"));
        }
        Ok(RequestOwnership::NotFound) => {
            return Err(format!("unknown request {request}"));
        }
        Err(RequestOwnershipError::Mixed(msg)) | Err(RequestOwnershipError::IoOrParse(msg)) => {
            return Err(msg);
        }
    }
    if surface.requests.is_combining(request) {
        return Err(format!(
            "request {request} is still combining — wait for the combined notification before calling publish"
        ));
    }
    if surface.requests.is_landing(request) {
        return Err(format!("request {request} is already being landed"));
    }
    let find_status = || status_for_request(surface, request);
    let mut status = find_status()?;
    if status.state == "waiting" {
        match combine_ready_request_on_demand(surface, request)? {
            OnDemandCombineOutcome::Combined => {
                status = find_status()?;
            }
            OnDemandCombineOutcome::AlreadyCombining => {
                return Err(format!(
                    "request {request} is still combining — wait for the combined notification before calling publish"
                ));
            }
            OnDemandCombineOutcome::Failed(msg) => {
                return Err(msg);
            }
            OnDemandCombineOutcome::NotReady => {
                status = find_status()?;
            }
        }
    }
    if status.state != "combined" {
        let is_auto_mode = surface.session.permission_mode() == crate::config::PermissionMode::Auto;
        return Err(format_publish_not_ready(
            &surface.root,
            &status,
            is_auto_mode,
        )?);
    }
    let publish_approval = crate::config::load_with_fallback(&surface.root)?
        .map(|(cfg, _)| cfg.surface.publish)
        .unwrap_or_default();
    let permission_mode = surface.session.permission_mode();
    let auto_publish = matches!(
        permission_mode,
        crate::config::PermissionMode::Trusted | crate::config::PermissionMode::Auto
    ) && blyte_agent::tools::blyte_started_by().is_none();

    let branch = status
        .branch
        .ok_or_else(|| format!("request {request} has no combined branch"))?;

    let (_publish_guard, commit) = match (publish_approval, auto_publish) {
        (crate::config::PublishApproval::Ask, false) => {
            if surface.session.has_pending_publish(request) {
                return Err(format!(
                    "a publish approval for request {request} is already waiting"
                ));
            }
            let publish_guard = surface.requests.try_begin_publish(request).ok_or_else(|| {
                format!("a publish approval for request {request} is already waiting")
            })?;
            if surface.session.has_pending_publish(request) {
                return Err(format!(
                    "a publish approval for request {request} is already waiting"
                ));
            }

            let remote_url = crate::publish::origin_remote_url(&surface.root)?;
            let base = crate::publish::default_branch(&surface.root)?;
            let commit = crate::publish::branch_commit(&surface.root, &branch)?;
            let commits = crate::publish::branch_commit_subjects(&surface.root, &branch, &base)?;

            let details = blyte_agent::approval::PublishDetails {
                request: request.to_string(),
                remote_url,
                branch: branch.clone(),
                base,
                commit: commit.clone(),
                commits,
                title: trimmed_title.to_string(),
                body: body.to_string(),
            };

            match approver.ask_publish(&details) {
                blyte_agent::approval::Approval::Approved => {}
                blyte_agent::approval::Approval::Denied => {
                    return Err("the user declined".to_string());
                }
                blyte_agent::approval::Approval::Unavailable => {
                    return Err("publish approval is not available here".to_string());
                }
            }

            crate::publish::verify_branch_commit(&surface.root, &branch, &commit)?;
            (Some(publish_guard), commit)
        }
        (crate::config::PublishApproval::Auto, _) | (crate::config::PublishApproval::Ask, true) => {
            let publish_guard = surface
                .requests
                .try_begin_publish(request)
                .ok_or_else(|| format!("request {request} is already being published"))?;
            let commit = verify_auto_publish_branch(&surface.root, request, &branch)?;
            (Some(publish_guard), commit)
        }
    };

    let published = load_published_record(&surface.root, request)?;
    let existing_pr_url = published
        .pull_request_url
        .as_deref()
        .map(str::trim)
        .filter(|u| !u.is_empty())
        .map(String::from);
    let already_pushed = published.pushed_commit.as_deref() == Some(commit.as_str());
    if !already_pushed {
        push_request(surface, request).map_err(request_action_error_message)?;
    }

    match open_request_pull_request(surface, request, trimmed_title, body) {
        Ok(url) => {
            let mut notice = if existing_pr_url.is_some() {
                format!("Updated pull request for {request}: branch {branch}, {url}")
            } else {
                format!("Published {request}: branch {branch}, {url}")
            };
            if publish_approval == crate::config::PublishApproval::Auto {
                notice.push_str(" (not asked: [surface] publish = \"auto\")");
            } else if auto_publish {
                let mode_label = match permission_mode {
                    crate::config::PermissionMode::Auto => "Auto mode",
                    crate::config::PermissionMode::Trusted => "Trusted mode",
                    crate::config::PermissionMode::Ask => "Ask mode",
                };
                notice.push_str(&format!(" (not asked: {mode_label})"));
            }
            if let Err(e) = surface
                .session
                .record_decision(request, "publish", Some(&notice), None)
            {
                surface.session.record_error(&format!(
                    "failed to record publish notice for {request}: {e}"
                ));
            }
            Ok(url)
        }
        Err(err) => {
            let detail = request_action_error_message(err);
            let action = if existing_pr_url.is_some() {
                "updating the pull request"
            } else {
                "opening the pull request"
            };
            if already_pushed {
                Err(format!(
                    "branch {branch} was already pushed at {commit}, but {action} failed: {detail}"
                ))
            } else {
                Err(format!(
                    "push succeeded for {branch} ({commit}), but {action} failed: {detail}"
                ))
            }
        }
    }
}

pub struct SurfacePublishTool {
    surface: Arc<Surface>,
    approver: Arc<dyn blyte_agent::approval::Approver>,
}

impl SurfacePublishTool {
    pub fn new(surface: Arc<Surface>) -> Self {
        let approver: Arc<dyn blyte_agent::approval::Approver> = surface.session.approver();
        Self { surface, approver }
    }
}

impl blyte_agent::tools::PublishTool for SurfacePublishTool {
    fn publish(&self, request: &str, title: &str, body: &str) -> Result<String, String> {
        publish_request_with_approval(&self.surface, self.approver.as_ref(), request, title, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::serve::OpenCodes;
    use crate::session::{EntryBody, PromptRunner, Session};
    use std::sync::atomic::AtomicBool;
    use std::sync::Mutex;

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

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .output()
            .expect("run git");
        assert!(
            out.status.success(),
            "git {} failed: {}",
            args.join(" "),
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().expect("tempdir");
        git(dir.path(), &["init", "-b", "main"]);
        git(dir.path(), &["config", "user.email", "test@example.com"]);
        git(dir.path(), &["config", "user.name", "Test"]);
        std::fs::write(dir.path().join("README.md"), "base\n").expect("write readme");
        git(dir.path(), &["add", "README.md"]);
        git(dir.path(), &["commit", "-m", "initial commit"]);
        dir
    }

    fn create_branch_with_commit(
        repo: &Path,
        branch: &str,
        file: &str,
        content: &str,
        message: &str,
    ) -> String {
        git(repo, &["checkout", "-b", branch, "main"]);
        std::fs::write(repo.join(file), content).expect("write file");
        git(repo, &["add", file]);
        git(repo, &["commit", "-m", message]);
        let sha = git(repo, &["rev-parse", "HEAD"]);
        git(repo, &["checkout", "main"]);
        sha
    }

    fn make_surface(root: PathBuf, surface_id: &str) -> Surface {
        let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
        let mcp = Arc::new(crate::mcp::McpManager::empty_in(&root));
        Surface {
            surface_id: surface_id.to_string(),
            surface_name: "test-surface".to_string(),
            root,
            repo: "test-repo".to_string(),
            session,
            session_id: "sess-test".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().expect("runtime"),
            days: 14,
            token: "test-token".to_string(),
            message_credential: "test-cred".to_string(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp,
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        }
    }

    fn write_start_record(
        repo: &Path,
        run_id: &str,
        request: &str,
        surface_id: &str,
        started_at: u64,
    ) {
        let wt = repo.join(".wt");
        std::fs::create_dir_all(&wt).expect("mkdir .wt");
        let payload = serde_json::json!({
            "id": run_id,
            "request": request,
            "surface": surface_id,
            "base": "main",
            "started_at": started_at,
        });
        std::fs::write(
            wt.join(format!("{run_id}.start.json")),
            serde_json::to_vec(&payload).expect("serialize start"),
        )
        .expect("write start");
    }

    fn write_run_summary_and_accept(repo: &Path, run_id: &str) {
        let wt = repo.join(".wt");
        std::fs::create_dir_all(&wt).expect("mkdir .wt");
        let summary = serde_json::json!({
            "id": run_id,
            "outcome": "verified",
            "branch": format!("wip/{run_id}"),
        });
        std::fs::write(
            wt.join(format!("{run_id}.json")),
            serde_json::to_vec(&summary).expect("serialize summary"),
        )
        .expect("write summary");
        std::fs::write(
            wt.join(format!("{run_id}.checks.json")),
            serde_json::to_vec(&serde_json::json!({"flags": []})).expect("serialize checks"),
        )
        .expect("write checks");
        crate::queue_actions::record_verdict(repo, run_id, ReviewVerdict::Accepted, "ok", 200)
            .expect("record verdict");
    }

    fn write_combine_record(repo: &Path, record: &CombineRecord) {
        let path = combine_record_path(repo, &record.request);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).expect("mkdir combine");
        }
        std::fs::write(path, serde_json::to_vec(record).expect("serialize combine"))
            .expect("write combine");
    }

    #[test]
    fn multi_request_listing_scans_start_files_once_and_batches_git_lookups() {
        let repo = init_repo();
        let surface_id = "s0000000000000001";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        let r1_tip = create_branch_with_commit(
            repo.path(),
            "wip/R1",
            "r1.txt",
            "r1\n",
            "feat: implement first run",
        );
        let r2_tip = create_branch_with_commit(
            repo.path(),
            "wip/R2",
            "r2.txt",
            "r2\n",
            "feat: implement second run",
        );
        git(repo.path(), &["checkout", "-b", "combine/req-1", "main"]);
        std::fs::write(repo.path().join("c1.txt"), "c1\n").expect("c1");
        git(repo.path(), &["add", "c1.txt"]);
        git(repo.path(), &["commit", "-m", "feat: req1 commit one"]);
        let c1 = git(repo.path(), &["rev-parse", "HEAD"]);
        std::fs::write(repo.path().join("c2.txt"), "c2\n").expect("c2");
        git(repo.path(), &["add", "c2.txt"]);
        git(repo.path(), &["commit", "-m", "feat: req1 commit two"]);
        let c2 = git(repo.path(), &["rev-parse", "HEAD"]);
        git(repo.path(), &["checkout", "main"]);

        write_start_record(repo.path(), "R1", "req-1", surface_id, 100);
        write_start_record(repo.path(), "R2", "req-1", surface_id, 101);
        write_run_summary_and_accept(repo.path(), "R1");
        write_run_summary_and_accept(repo.path(), "R2");
        write_combine_record(
            repo.path(),
            &CombineRecord {
                request: "req-1".to_string(),
                base: "main".to_string(),
                branch: "combine/req-1".to_string(),
                runs: vec![
                    CombinedRun {
                        id: "R1".to_string(),
                        tip: r1_tip,
                    },
                    CombinedRun {
                        id: "R2".to_string(),
                        tip: r2_tip,
                    },
                ],
                commits: vec![c1.clone(), c2.clone()],
                check: CombineCheck::Ran,
                state: CombineState::Combined,
                conflicting_run: None,
                conflicting_files: Vec::new(),
                failing_step: None,
                output_tail: None,
            },
        );

        let r3_tip =
            create_branch_with_commit(repo.path(), "wip/R3", "r3.txt", "r3\n", "fix: third run");
        let r4_tip =
            create_branch_with_commit(repo.path(), "wip/R4", "r4.txt", "r4\n", "fix: fourth run");
        git(repo.path(), &["branch", "-D", "wip/R4"]);
        let c3 = create_branch_with_commit(
            repo.path(),
            "combine/req-2",
            "c3.txt",
            "c3\n",
            "fix: req2 combined commit",
        );
        write_start_record(repo.path(), "R3", "req-2", surface_id, 200);
        write_start_record(repo.path(), "R4", "req-2", surface_id, 201);
        write_run_summary_and_accept(repo.path(), "R3");
        write_run_summary_and_accept(repo.path(), "R4");
        write_combine_record(
            repo.path(),
            &CombineRecord {
                request: "req-2".to_string(),
                base: "main".to_string(),
                branch: "combine/req-2".to_string(),
                runs: vec![
                    CombinedRun {
                        id: "R3".to_string(),
                        tip: r3_tip,
                    },
                    CombinedRun {
                        id: "R4".to_string(),
                        tip: r4_tip,
                    },
                ],
                commits: vec![c3.clone()],
                check: CombineCheck::Ran,
                state: CombineState::Combined,
                conflicting_run: None,
                conflicting_files: Vec::new(),
                failing_step: None,
                output_tail: None,
            },
        );

        let r5_tip =
            create_branch_with_commit(repo.path(), "wip/R5", "r5.txt", "r5\n", "chore: fifth run");
        let missing_sha = "1111111111111111111111111111111111111111".to_string();
        write_start_record(repo.path(), "R5", "req-3", surface_id, 300);
        write_run_summary_and_accept(repo.path(), "R5");
        write_combine_record(
            repo.path(),
            &CombineRecord {
                request: "req-3".to_string(),
                base: "main".to_string(),
                branch: "combine/req-3".to_string(),
                runs: vec![CombinedRun {
                    id: "R5".to_string(),
                    tip: r5_tip,
                }],
                commits: vec![missing_sha.clone()],
                check: CombineCheck::Ran,
                state: CombineState::Combined,
                conflicting_run: None,
                conflicting_files: Vec::new(),
                failing_step: None,
                output_tail: None,
            },
        );

        write_start_record(repo.path(), "R6", "req-4", surface_id, 400);
        write_run_summary_and_accept(repo.path(), "R6");

        write_start_record(repo.path(), "R7", "req-5", surface_id, 500);

        write_start_record(repo.path(), "R8", "req-other", "s0000000000000099", 600);

        let mut metrics1 = PollMetrics::default();
        let first = list_requests_with_metrics(&surface, &mut metrics1).expect("first list");

        assert_eq!(first.len(), 5);
        assert_eq!(first[0].request, "req-5");
        assert_eq!(first[0].state, "waiting");

        assert_eq!(first[1].request, "req-4");
        assert_eq!(first[1].state, "error");
        assert!(
            first[1].error.as_deref().is_some_and(|e| e.contains("R6")),
            "expected missing branch error for R6: {:?}",
            first[1].error
        );

        assert_eq!(first[2].request, "req-3");
        assert_eq!(first[2].state, "error");
        assert!(
            first[2]
                .error
                .as_deref()
                .is_some_and(|e| e.contains(&missing_sha)),
            "expected missing commit error for req-3: {:?}",
            first[2].error
        );

        assert_eq!(first[3].request, "req-2");
        assert_eq!(first[3].state, "done");
        assert_eq!(first[3].commits.len(), 1);
        assert_eq!(first[3].commits[0].sha, c3);
        assert_eq!(first[3].commits[0].subject, "fix: req2 combined commit");

        assert_eq!(first[4].request, "req-1");
        assert_eq!(first[4].state, "combined");
        assert_eq!(first[4].commits.len(), 2);
        assert_eq!(first[4].commits[0].sha, c1);
        assert_eq!(first[4].commits[0].subject, "feat: req1 commit one");
        assert_eq!(first[4].commits[1].sha, c2);
        assert_eq!(first[4].commits[1].subject, "feat: req1 commit two");
        assert_eq!(
            first[4].suggested_title.as_deref(),
            Some("feat: req1 commit one")
        );
        assert_eq!(
            first[4].suggested_body.as_deref(),
            Some("feat: req1 commit one\nfeat: req1 commit two")
        );

        assert_eq!(metrics1.start_dir_scans, 1);
        assert_eq!(metrics1.start_file_parses, 8);
        assert_eq!(metrics1.git_branch_batch_calls, 1);
        assert!(metrics1.git_subject_batch_calls <= 2);

        let mut metrics2 = PollMetrics::default();
        let second = list_requests_with_metrics(&surface, &mut metrics2).expect("second list");

        assert_eq!(
            serde_json::to_value(&second).expect("json 2"),
            serde_json::to_value(&first).expect("json 1")
        );
        assert_eq!(metrics2.start_dir_scans, 1);
        assert_eq!(metrics2.start_file_parses, 0);
        assert_eq!(metrics2.git_branch_batch_calls, 1);
        assert!(metrics2.git_subject_cache_hits >= 3);
    }

    #[test]
    fn commit_subject_cache_avoids_git_log_on_steady_state_polls() {
        let repo = init_repo();
        let surface_id = "s0000000000000002";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        for idx in 1..=3 {
            let run_id = format!("C{idx}");
            let req_id = format!("req-clean-{idx}");
            let branch = format!("combine/{req_id}");
            let tip = create_branch_with_commit(
                repo.path(),
                &format!("wip/{run_id}"),
                &format!("run-{idx}.txt"),
                &format!("run {idx}\n"),
                &format!("feat: run {idx}"),
            );
            let file_a = format!("a-{idx}.txt");
            let file_b = format!("b-{idx}.txt");
            git(repo.path(), &["checkout", "-b", &branch, "main"]);
            std::fs::write(repo.path().join(&file_a), "a\n").expect("a");
            git(repo.path(), &["add", &file_a]);
            git(
                repo.path(),
                &["commit", "-m", &format!("feat: req {idx} part a")],
            );
            let sha_a = git(repo.path(), &["rev-parse", "HEAD"]);
            std::fs::write(repo.path().join(&file_b), "b\n").expect("b");
            git(repo.path(), &["add", &file_b]);
            git(
                repo.path(),
                &["commit", "-m", &format!("feat: req {idx} part b")],
            );
            let sha_b = git(repo.path(), &["rev-parse", "HEAD"]);
            git(repo.path(), &["checkout", "main"]);

            write_start_record(repo.path(), &run_id, &req_id, surface_id, 100 + idx as u64);
            write_run_summary_and_accept(repo.path(), &run_id);
            write_combine_record(
                repo.path(),
                &CombineRecord {
                    request: req_id,
                    base: "main".to_string(),
                    branch,
                    runs: vec![CombinedRun { id: run_id, tip }],
                    commits: vec![sha_a, sha_b],
                    check: CombineCheck::Ran,
                    state: CombineState::Combined,
                    conflicting_run: None,
                    conflicting_files: Vec::new(),
                    failing_step: None,
                    output_tail: None,
                },
            );
        }

        let mut first_metrics = PollMetrics::default();
        let first = list_requests_with_metrics(&surface, &mut first_metrics).expect("first");
        assert_eq!(first.len(), 3);
        assert!(first
            .iter()
            .all(|r| r.state == "combined" && r.commits.len() == 2));
        assert_eq!(first_metrics.start_dir_scans, 1);
        assert_eq!(first_metrics.start_file_parses, 3);
        assert_eq!(first_metrics.git_branch_batch_calls, 1);
        assert_eq!(first_metrics.git_subject_batch_calls, 1);
        assert_eq!(first_metrics.ref_tips_snapshot_loads, 1);

        let mut second_metrics = PollMetrics::default();
        let second = list_requests_with_metrics(&surface, &mut second_metrics).expect("second");
        assert_eq!(
            serde_json::to_value(&second).expect("json 2"),
            serde_json::to_value(&first).expect("json 1")
        );
        assert_eq!(second_metrics.start_dir_scans, 1);
        assert_eq!(second_metrics.start_file_parses, 0);
        assert_eq!(second_metrics.git_branch_batch_calls, 1);
        assert_eq!(second_metrics.git_subject_batch_calls, 0);
        assert_eq!(second_metrics.git_subject_cache_hits, 6);
        assert_eq!(second_metrics.ref_tips_snapshot_loads, 1);
    }

    #[test]
    fn poisoned_start_file_cache_returns_error() {
        let repo = init_repo();
        write_start_record(repo.path(), "P1", "req-poison", "s0000000000000003", 10);
        let start_path = repo.path().join(".wt/P1.start.json");
        let poisoned = std::sync::Arc::new(Mutex::new(HashMap::<PathBuf, CachedStartFile>::new()));
        let poisoned_t = std::sync::Arc::clone(&poisoned);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned_t.lock().expect("lock before panic");
            panic!("poison start file cache");
        })
        .join();

        let mut metrics = PollMetrics::default();
        let err = match parse_start_file_cached_in(&poisoned, &start_path, &mut metrics) {
            Err(e) => e,
            Ok(_) => panic!("poisoned start file cache must fail"),
        };
        assert!(
            err.contains("start file cache") && err.contains("poisoned"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn poisoned_commit_subject_cache_returns_error() {
        let repo = init_repo();
        let sha = create_branch_with_commit(
            repo.path(),
            "wip/POISON1",
            "poison.txt",
            "poison\n",
            "feat: poison test",
        );
        let poisoned = std::sync::Arc::new(Mutex::new(HashMap::<String, String>::new()));
        let poisoned_t = std::sync::Arc::clone(&poisoned);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned_t.lock().expect("lock before panic");
            panic!("poison commit subject cache");
        })
        .join();

        let mut metrics = PollMetrics::default();
        let mut batch = CommitSubjectBatch::default();
        let prefetch_err = batch
            .prefetch_with_cache(
                repo.path(),
                std::slice::from_ref(&sha),
                &poisoned,
                &mut metrics,
            )
            .expect_err("poisoned commit subject cache must fail prefetch");
        assert!(
            prefetch_err.contains("commit subject cache") && prefetch_err.contains("poisoned"),
            "unexpected prefetch error: {prefetch_err}"
        );

        let resolve_err = batch
            .resolve_with_cache(repo.path(), &[sha], &poisoned, &mut metrics)
            .expect_err("poisoned commit subject cache must fail resolve");
        assert!(
            resolve_err.contains("commit subject cache") && resolve_err.contains("poisoned"),
            "unexpected resolve error: {resolve_err}"
        );
    }

    #[test]
    fn git_batch_stdin_writer_does_not_deadlock_on_large_batches() {
        let repo = init_repo();
        let sha = create_branch_with_commit(
            repo.path(),
            "wip/LARGE1",
            "large.txt",
            "large\n",
            "feat: large batch commit",
        );
        let missing_sha = "ffffffffffffffffffffffffffffffffffffffff".to_string();

        let mut cat_batch = Vec::with_capacity(4000);
        for idx in 0..4000 {
            if idx % 2 == 0 {
                cat_batch.push(sha.clone());
            } else {
                cat_batch.push(missing_sha.clone());
            }
        }
        let resolved =
            run_git_cat_file_commits(repo.path(), &cat_batch).expect("large cat-file batch");
        assert_eq!(resolved.get(&sha).map(String::as_str), Some(sha.as_str()));
        assert!(!resolved.contains_key(&missing_sha));

        let log_batch = vec![sha.clone(); 4000];
        let subjects = run_git_log_subjects(repo.path(), &log_batch).expect("large git log batch");
        assert_eq!(
            subjects.get(&sha).map(String::as_str),
            Some("feat: large batch commit")
        );
    }

    #[test]
    fn git_cat_file_rejects_whitespace_inputs_and_extra_tokens() {
        let repo = init_repo();
        let sha = create_branch_with_commit(
            repo.path(),
            "wip/WS1",
            "ws.txt",
            "ws\n",
            "feat: valid commit",
        );
        let bogus_short = "foo commit".to_string();
        let bogus_with_sha = format!("{sha} commit");
        let resolved = run_git_cat_file_commits(
            repo.path(),
            &[bogus_short.clone(), bogus_with_sha.clone(), sha.clone()],
        )
        .expect("cat-file should succeed");

        assert_eq!(resolved.len(), 1);
        assert_eq!(resolved.get(&sha).map(String::as_str), Some(sha.as_str()));
        assert!(!resolved.contains_key(&bogus_short));
        assert!(!resolved.contains_key(&bogus_with_sha));

        let mut batch = CommitSubjectBatch::default();
        let mut metrics = PollMetrics::default();
        let err = batch
            .resolve(repo.path(), &[bogus_short], &mut metrics)
            .expect_err("whitespace commit input must fail");
        assert!(err.contains("foo commit"), "unexpected error: {err}");
    }

    #[test]
    fn poisoned_reconcile_lock_returns_error_on_demand_combine() {
        let repo = init_repo();
        let surface = make_surface(repo.path().to_path_buf(), "s0000000000000004");
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = surface.reconcile_lock.lock().expect("lock before panic");
            panic!("poison reconcile lock");
        }));

        let err = match combine_ready_request_on_demand(&surface, "req-poison") {
            Err(e) => e,
            Ok(_) => panic!("poisoned reconcile lock must fail"),
        };
        assert!(
            err.contains("reconcile lock")
                && err.contains("poisoned")
                && err.contains("req-poison"),
            "unexpected error: {err}"
        );
    }

    fn set_dir_mtime(dir: &Path, mtime: SystemTime) {
        std::fs::File::open(dir)
            .expect("open dir")
            .set_modified(mtime)
            .expect("set dir mtime");
    }

    #[test]
    fn start_index_cache_hits_past_safety_window_and_skips_within_window() {
        let repo = init_repo();
        let surface_id = "s0000000000000010";
        write_start_record(repo.path(), "SI1", "req-cache-1", surface_id, 100);
        write_start_record(repo.path(), "SI2", "req-cache-2", surface_id, 200);
        let wt_dir = repo.path().join(".wt");
        let dir_mtime = std::fs::metadata(&wt_dir)
            .expect("wt metadata")
            .modified()
            .expect("wt mtime");
        let cache = Mutex::new(StartIndexCacheMap::new());

        let within_window = dir_mtime + Duration::from_secs(1);
        let mut metrics_in_window_1 = PollMetrics::default();
        let idx_in_window_1 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            within_window,
            &mut metrics_in_window_1,
        )
        .expect("first within-window load");
        assert_eq!(metrics_in_window_1.start_dir_scans, 1);
        assert_eq!(metrics_in_window_1.start_file_parses, 2);

        let mut metrics_in_window_2 = PollMetrics::default();
        let idx_in_window_2 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            within_window,
            &mut metrics_in_window_2,
        )
        .expect("second within-window load");
        assert_eq!(metrics_in_window_2.start_dir_scans, 1);
        assert_eq!(metrics_in_window_2.start_file_parses, 0);
        assert_eq!(idx_in_window_1.as_ref(), idx_in_window_2.as_ref());

        let past_window = dir_mtime + START_INDEX_MTIME_SAFETY_WINDOW + Duration::from_secs(1);
        let mut metrics_cold = PollMetrics::default();
        let idx_cold = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            past_window,
            &mut metrics_cold,
        )
        .expect("cold stable load");
        assert_eq!(metrics_cold.start_dir_scans, 1);
        assert_eq!(metrics_cold.start_file_parses, 0);

        let mut metrics_hit = PollMetrics::default();
        let idx_hit = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            past_window,
            &mut metrics_hit,
        )
        .expect("cached stable load");
        assert_eq!(metrics_hit.start_dir_scans, 0);
        assert_eq!(metrics_hit.start_file_parses, 0);
        assert_eq!(idx_cold.as_ref(), idx_hit.as_ref());
        assert!(Arc::ptr_eq(&idx_cold, &idx_hit));

        let aged_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, aged_mtime);
        clear_start_index_cache();

        let mut global_m1 = PollMetrics::default();
        let global_1 = StartIndex::load(&wt_dir, &mut global_m1).expect("global load 1");
        assert_eq!(global_m1.start_dir_scans, 1);

        let mut global_m2 = PollMetrics::default();
        let global_2 = StartIndex::load(&wt_dir, &mut global_m2).expect("global load 2");
        assert_eq!(global_m2.start_dir_scans, 0);
        assert_eq!(global_m2.start_file_parses, 0);
        assert_eq!(global_1.as_ref(), global_2.as_ref());

        clear_start_index_cache();
        let mut global_m3 = PollMetrics::default();
        let _ = StartIndex::load(&wt_dir, &mut global_m3).expect("global load after clear");
        assert_eq!(global_m3.start_dir_scans, 1);
    }

    #[test]
    fn start_index_cache_invalidates_on_new_start_or_report_file() {
        let repo = init_repo();
        let surface_id = "s0000000000000011";
        write_start_record(repo.path(), "INV1", "req-inv-1", surface_id, 100);
        let wt_dir = repo.path().join(".wt");
        let cache = Mutex::new(StartIndexCacheMap::new());

        let old_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, old_mtime);

        let mut m1 = PollMetrics::default();
        let idx1 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m1,
        )
        .expect("initial load");
        assert_eq!(m1.start_dir_scans, 1);
        assert_eq!(idx1.runs.len(), 1);
        assert!(!idx1.runs[0].is_research);

        let mut m2 = PollMetrics::default();
        let idx2 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m2,
        )
        .expect("cached load");
        assert_eq!(m2.start_dir_scans, 0);
        assert_eq!(m2.start_file_parses, 0);
        assert_eq!(idx1.as_ref(), idx2.as_ref());

        write_start_record(repo.path(), "INV2", "req-inv-2", surface_id, 200);
        let new_mtime = std::fs::metadata(&wt_dir)
            .expect("wt metadata after INV2")
            .modified()
            .expect("wt mtime after INV2");
        assert_ne!(new_mtime, old_mtime);

        let mut m3 = PollMetrics::default();
        let idx3 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m3,
        )
        .expect("load after new start file");
        assert_eq!(m3.start_dir_scans, 1);
        assert_eq!(idx3.runs.len(), 2);
        assert!(idx3.runs.iter().any(|r| r.id == "INV2"));

        let aged_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, aged_mtime);

        let mut m4 = PollMetrics::default();
        let _ = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m4,
        )
        .expect("populate cache before report");
        assert_eq!(m4.start_dir_scans, 1);

        let mut m5 = PollMetrics::default();
        let idx5 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m5,
        )
        .expect("cache hit before report");
        assert_eq!(m5.start_dir_scans, 0);
        assert_eq!(m5.start_file_parses, 0);
        assert!(idx5
            .runs
            .iter()
            .find(|r| r.id == "INV1")
            .is_some_and(|r| !r.is_research));

        std::fs::write(wt_dir.join("INV1.report.md"), "# Research Report\n")
            .expect("write report.md");
        let after_report_mtime = std::fs::metadata(&wt_dir)
            .expect("wt metadata after report")
            .modified()
            .expect("wt mtime after report");
        assert_ne!(after_report_mtime, aged_mtime);

        let mut m6 = PollMetrics::default();
        let idx6 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m6,
        )
        .expect("load after report.md");
        assert_eq!(m6.start_dir_scans, 1);
        assert!(idx6
            .runs
            .iter()
            .find(|r| r.id == "INV1")
            .is_some_and(|r| r.is_research));
    }

    #[test]
    fn start_index_load_for_request_reuses_cached_index_and_skips_unrelated_broken_on_miss() {
        let repo = init_repo();
        let surface_id = "s0000000000000012";
        write_start_record(repo.path(), "FR1", "req-target", surface_id, 100);
        write_start_record(repo.path(), "FR2", "req-other", surface_id, 200);
        let wt_dir = repo.path().join(".wt");
        let cache = Mutex::new(StartIndexCacheMap::new());

        let old_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, old_mtime);

        let mut m_full = PollMetrics::default();
        let full = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m_full,
        )
        .expect("full load");
        assert_eq!(m_full.start_dir_scans, 1);
        assert_eq!(m_full.start_file_parses, 2);

        let mut m_req_hit = PollMetrics::default();
        let req_hit = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            Some("req-target"),
            false,
            SystemTime::now(),
            &mut m_req_hit,
        )
        .expect("load_for_request cache hit");
        assert_eq!(m_req_hit.start_dir_scans, 0);
        assert_eq!(m_req_hit.start_file_parses, 0);
        assert_eq!(full.as_ref(), req_hit.as_ref());
        assert!(Arc::ptr_eq(&full, &req_hit));

        std::fs::write(
            wt_dir.join("BROKEN.start.json"),
            r#"{"id":"BROKEN","request":"req-other","started_at":"invalid"}"#,
        )
        .expect("write broken start");
        let aged_after_broken = SystemTime::now() - Duration::from_secs(5);
        set_dir_mtime(&wt_dir, aged_after_broken);

        let mut m_req_miss = PollMetrics::default();
        let req_miss = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            Some("req-target"),
            false,
            SystemTime::now(),
            &mut m_req_miss,
        )
        .expect("load_for_request should skip unrelated broken file");
        assert_eq!(m_req_miss.start_dir_scans, 1);
        let target_ids: Vec<&str> = req_miss
            .request_runs("req-target")
            .into_iter()
            .map(|r| r.id.as_str())
            .collect();
        assert_eq!(target_ids, vec!["FR1"]);

        let mut m_full_err = PollMetrics::default();
        let full_err = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m_full_err,
        )
        .expect_err("full load must still fail on broken start file");
        assert_eq!(m_full_err.start_dir_scans, 1);
        assert!(
            full_err.contains("BROKEN.start.json"),
            "unexpected error: {full_err}"
        );

        let mut m_other_err = PollMetrics::default();
        let other_err = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            Some("req-other"),
            false,
            SystemTime::now(),
            &mut m_other_err,
        )
        .expect_err("load_for_request for broken file's request must fail");
        assert_eq!(m_other_err.start_dir_scans, 1);
        assert!(
            other_err.contains("BROKEN.start.json"),
            "unexpected error: {other_err}"
        );
    }

    #[test]
    fn start_index_exposes_cached_base_sha_and_hold_presence() {
        let repo = init_repo();
        let wt_dir = repo.path().join(".wt");
        std::fs::create_dir_all(&wt_dir).expect("create .wt");
        std::fs::write(
            wt_dir.join("BS1.start.json"),
            r#"{"id":"BS1","surface":"s0000000000000099","base":"main","base_sha":" deadbeef1234 ","started_at":100}"#,
        )
        .expect("write BS1 start");
        std::fs::write(
            wt_dir.join("BS2.start.json"),
            r#"{"id":"BS2","surface":"s0000000000000099","base":"main","started_at":200}"#,
        )
        .expect("write BS2 start");
        std::fs::write(
            wt_dir.join("BS1.hold.json"),
            r#"{"by":"user","reason":"wait","ts":101}"#,
        )
        .expect("write BS1 hold");

        let old_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, old_mtime);
        let cache = Mutex::new(StartIndexCacheMap::new());

        let mut m1 = PollMetrics::default();
        let idx1 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m1,
        )
        .expect("first load");
        assert_eq!(m1.start_dir_scans, 1);
        assert_eq!(m1.start_file_parses, 2);
        assert_eq!(idx1.base_sha("BS1"), Some("deadbeef1234"));
        assert_eq!(idx1.base_sha("BS2"), None);
        assert_eq!(idx1.base_sha("MISSING"), None);
        assert!(idx1.has_hold("BS1"));
        assert!(!idx1.has_hold("BS2"));

        let mut m2 = PollMetrics::default();
        let idx2 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m2,
        )
        .expect("cached load");
        assert_eq!(m2.start_dir_scans, 0);
        assert_eq!(m2.start_file_parses, 0);
        assert_eq!(idx2.base_sha("BS1"), Some("deadbeef1234"));
        assert!(idx2.has_hold("BS1"));
        assert!(!idx2.has_hold("BS2"));

        std::fs::write(
            wt_dir.join("BS2.hold.json"),
            r#"{"by":"user","reason":"hold 2","ts":202}"#,
        )
        .expect("write BS2 hold");

        let mut m3 = PollMetrics::default();
        let idx3 = StartIndex::load_inner_with_cache(
            &cache,
            &wt_dir,
            None,
            false,
            SystemTime::now(),
            &mut m3,
        )
        .expect("load after new hold");
        assert_eq!(m3.start_dir_scans, 1);
        assert_eq!(m3.start_file_parses, 0);
        assert!(idx3.has_hold("BS1"));
        assert!(idx3.has_hold("BS2"));
        assert_eq!(idx3.base_sha("BS1"), Some("deadbeef1234"));
    }

    #[test]
    fn poisoned_start_index_cache_returns_error() {
        let repo = init_repo();
        write_start_record(
            repo.path(),
            "PI1",
            "req-poison-idx",
            "s0000000000000013",
            10,
        );
        let wt_dir = repo.path().join(".wt");
        let dir_mtime = std::fs::metadata(&wt_dir)
            .expect("wt metadata")
            .modified()
            .expect("wt mtime");
        let poisoned = Arc::new(Mutex::new(StartIndexCacheMap::new()));
        let poisoned_t = Arc::clone(&poisoned);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned_t.lock().expect("lock before panic");
            panic!("poison start index cache");
        })
        .join();

        let mut metrics = PollMetrics::default();
        let err = StartIndex::load_inner_with_cache(
            &poisoned,
            &wt_dir,
            None,
            false,
            dir_mtime + START_INDEX_MTIME_SAFETY_WINDOW + Duration::from_secs(1),
            &mut metrics,
        )
        .expect_err("poisoned start index cache must fail");
        assert!(
            err.contains("start index cache") && err.contains("poisoned"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn load_start_runs_cached_reuses_start_index_and_collects_errors_on_broken_file() {
        let repo = init_repo();
        let surface_id = "s0000000000000014";
        write_start_record(repo.path(), "RR1", "req-rr-1", surface_id, 100);
        write_start_record(repo.path(), "RR2", "req-rr-2", surface_id, 200);
        let wt_dir = repo.path().join(".wt");
        let aged_mtime = SystemTime::now() - Duration::from_secs(10);
        set_dir_mtime(&wt_dir, aged_mtime);
        clear_start_index_cache();

        let mut m1 = PollMetrics::default();
        let (idx1, errs1) =
            load_start_runs_cached_with_metrics(&wt_dir, &mut m1).expect("first load");
        assert!(errs1.is_empty());
        assert_eq!(idx1.runs.len(), 2);
        assert_eq!(m1.start_dir_scans, 1);

        let mut m2 = PollMetrics::default();
        let (idx2, errs2) =
            load_start_runs_cached_with_metrics(&wt_dir, &mut m2).expect("second cached load");
        assert!(errs2.is_empty());
        assert_eq!(m2.start_dir_scans, 0);
        assert_eq!(m2.start_file_parses, 0);
        assert!(Arc::ptr_eq(&idx1, &idx2));

        std::fs::write(wt_dir.join("BROKEN.start.json"), "{not valid json").expect("write broken");
        let mut m3 = PollMetrics::default();
        let (idx3, errs3) =
            load_start_runs_cached_with_metrics(&wt_dir, &mut m3).expect("broken fallback load");
        assert_eq!(idx3.runs.len(), 2);
        assert_eq!(errs3.len(), 1);
        assert!(errs3[0].contains("BROKEN.start.json"), "{}", errs3[0]);
    }

    #[test]
    fn wait_for_land_idle_fails_when_lock_is_already_poisoned() {
        let state = Arc::new(RequestsState::new());
        let poison_state = Arc::clone(&state);
        let _ = std::thread::spawn(move || {
            let _guard = poison_state.inner.lock().expect("lock before panic");
            panic!("poison requests state lock");
        })
        .join();

        let err = state
            .wait_for_land_idle("req-poison-land")
            .expect_err("wait_for_land_idle must fail on poisoned lock");
        assert!(
            err.contains("requests state lock")
                && err.contains("poisoned")
                && err.contains("req-poison-land"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn wait_for_land_idle_fails_when_lock_is_poisoned_while_waiting() {
        let state = Arc::new(RequestsState::new());
        let _land_guard = state.try_begin_land("req-poison-wait").expect("begin land");

        let waiter_state = Arc::clone(&state);
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let waiter = std::thread::spawn(move || {
            ready_tx.send(()).expect("signal waiter ready");
            waiter_state.wait_for_land_idle("req-poison-wait")
        });
        ready_rx.recv().expect("waiter started");
        std::thread::sleep(Duration::from_millis(20));

        let poison_state = Arc::clone(&state);
        let _ = std::thread::spawn(move || {
            let _guard = poison_state.inner.lock().expect("lock before panic");
            poison_state.cv.notify_all();
            panic!("poison requests state lock while waiting");
        })
        .join();

        let err = waiter
            .join()
            .expect("waiter thread should not panic")
            .expect_err("wait_for_land_idle must fail when lock is poisoned during wait");
        assert!(
            err.contains("requests state lock")
                && err.contains("poisoned")
                && err.contains("req-poison-wait"),
            "unexpected error: {err}"
        );
    }

    fn write_verified_summary_with_checks(
        repo: &Path,
        run_id: &str,
        checks_payload: serde_json::Value,
    ) {
        let wt = repo.join(".wt");
        std::fs::create_dir_all(&wt).expect("mkdir .wt");
        let summary = serde_json::json!({
            "id": run_id,
            "outcome": "verified",
            "branch": format!("wip/{run_id}"),
        });
        std::fs::write(
            wt.join(format!("{run_id}.json")),
            serde_json::to_vec(&summary).expect("serialize summary"),
        )
        .expect("write summary");
        std::fs::write(
            wt.join(format!("{run_id}.checks.json")),
            serde_json::to_vec(&checks_payload).expect("serialize checks"),
        )
        .expect("write checks");
    }

    #[test]
    fn default_config_holds_verified_run_with_advisory_flags() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .expect("write blyte.toml");
        let surface_id = "s00000000000000aa";
        create_branch_with_commit(
            repo.path(),
            "wip/AA1",
            "aa1.txt",
            "aa1\n",
            "feat: advisory default hold",
        );
        write_start_record(repo.path(), "AA1", "req-aa-default", surface_id, 100);
        write_verified_summary_with_checks(
            repo.path(),
            "AA1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );

        let readiness = request_readiness(repo.path(), "req-aa-default").expect("readiness");
        match readiness {
            Readiness::Waiting { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("AA1: flagged")),
                    "expected flagged waiting reason: {reasons:?}"
                );
            }
            other => panic!("expected Waiting when auto_accept_flags is unset, got {other:?}"),
        }
        assert!(
            !repo.path().join(".wt/AA1.verdict.json").exists(),
            "verdict must not be written when auto_accept_flags is unset"
        );
    }

    #[test]
    fn auto_accept_advisory_flags_accepts_and_combines_refused_reads_and_medium_review() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = [\"advisory\"]\n",
        )
        .expect("write blyte.toml");
        git(repo.path(), &["add", "-f", "blyte.toml"]);
        git(
            repo.path(),
            &["commit", "-m", "chore: configure blyte.toml"],
        );

        let surface_id = "s00000000000000ab";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        create_branch_with_commit(
            repo.path(),
            "wip/ADV1",
            "adv1.txt",
            "adv1\n",
            "feat: refused reads run",
        );
        create_branch_with_commit(
            repo.path(),
            "wip/ADV2",
            "adv2.txt",
            "adv2\n",
            "feat: medium review run",
        );
        let base_sha = git(repo.path(), &["rev-parse", "main"]);
        let write_start_with_base = |run_id: &str, started_at: u64| {
            let wt = repo.path().join(".wt");
            std::fs::create_dir_all(&wt).expect("mkdir .wt");
            let payload = serde_json::json!({
                "id": run_id,
                "request": "req-adv-ok",
                "surface": surface_id,
                "base": "main",
                "base_sha": base_sha,
                "started_at": started_at,
            });
            std::fs::write(
                wt.join(format!("{run_id}.start.json")),
                serde_json::to_vec(&payload).expect("serialize start"),
            )
            .expect("write start");
        };
        write_start_with_base("ADV1", 100);
        write_start_with_base("ADV2", 200);
        write_verified_summary_with_checks(
            repo.path(),
            "ADV1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts",
                    "fallbacks added: 1 (src/lib.rs:10)"
                ],
                "fallbacks": []
            }),
        );
        write_verified_summary_with_checks(
            repo.path(),
            "ADV2",
            serde_json::json!({
                "flags": [
                    "model review (1 concern): [medium] adv2.txt:1 consider edge case"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "adv2.txt",
                            "line": 1,
                            "severity": "medium",
                            "text": "consider edge case"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );

        let started = maybe_combine(&surface, "req-adv-ok").expect("maybe_combine");
        assert!(started, "request with only advisory flags must combine");
        surface.requests.wait_all_idle();

        let rec = load_combine_record(repo.path(), "req-adv-ok")
            .expect("load combine record")
            .expect("combine record written");
        assert_eq!(rec.state, CombineState::Combined);
        assert_eq!(rec.runs.len(), 2);

        for run_id in ["ADV1", "ADV2"] {
            assert_eq!(
                crate::queue_actions::read_verdict(repo.path(), run_id).expect("read verdict"),
                Some(ReviewVerdict::Accepted)
            );
            let raw =
                std::fs::read_to_string(repo.path().join(format!(".wt/{run_id}.verdict.json")))
                    .expect("read verdict file");
            let val: serde_json::Value = serde_json::from_str(&raw).expect("parse verdict");
            assert_eq!(val["verdict"], "accepted");
            let notes = val["notes"].as_str().expect("string notes");
            assert!(
                notes.starts_with("auto-accepted via [surface] auto_accept_flags:"),
                "unexpected audit note for {run_id}: {notes}"
            );
        }
    }

    #[test]
    fn auto_accept_specific_category_only_accepts_configured_category() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = [\"refused_reads\"]\n",
        )
        .expect("write blyte.toml");
        let surface_id = "s00000000000000ac";

        write_start_record(repo.path(), "SPEC1", "req-spec-ok", surface_id, 100);
        write_verified_summary_with_checks(
            repo.path(),
            "SPEC1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );
        assert_eq!(
            request_readiness(repo.path(), "req-spec-ok").expect("readiness ok"),
            Readiness::Ready
        );

        write_start_record(repo.path(), "SPEC2", "req-spec-hold", surface_id, 200);
        write_verified_summary_with_checks(
            repo.path(),
            "SPEC2",
            serde_json::json!({
                "flags": [
                    "comments added (1): src/lib.rs:3: remove them, and check what each one was covering for"
                ],
                "fallbacks": []
            }),
        );
        match request_readiness(repo.path(), "req-spec-hold").expect("readiness hold") {
            Readiness::Waiting { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("SPEC2: flagged")),
                    "expected comments flag to hold when only refused_reads is configured: {reasons:?}"
                );
            }
            other => panic!("expected Waiting for unconfigured advisory category, got {other:?}"),
        }
        assert!(!repo.path().join(".wt/SPEC2.verdict.json").exists());
    }

    #[test]
    fn auto_accept_advisory_still_holds_high_model_review_outside_reads_and_held_runs() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = [\"advisory\"]\n",
        )
        .expect("write blyte.toml");
        let surface_id = "s00000000000000ad";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        create_branch_with_commit(
            repo.path(),
            "wip/HIGH1",
            "high1.txt",
            "high1\n",
            "feat: high concern",
        );
        write_start_record(repo.path(), "HIGH1", "req-high", surface_id, 100);
        write_verified_summary_with_checks(
            repo.path(),
            "HIGH1",
            serde_json::json!({
                "flags": [
                    "model review (2 concerns): [low] high1.txt:1 minor (and 1 more)"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "high1.txt",
                            "line": 1,
                            "severity": "low",
                            "text": "minor"
                        },
                        {
                            "file": "high1.txt",
                            "line": 2,
                            "severity": "high",
                            "text": "critical security bug"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );
        match request_readiness(repo.path(), "req-high").expect("high readiness") {
            Readiness::Waiting { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("HIGH1: flagged")),
                    "{reasons:?}"
                );
            }
            other => panic!("expected high model-review concern to hold, got {other:?}"),
        }
        assert!(!maybe_combine(&surface, "req-high").expect("maybe_combine high"));
        assert!(!repo.path().join(".wt/HIGH1.verdict.json").exists());

        create_branch_with_commit(
            repo.path(),
            "wip/OUT1",
            "out1.txt",
            "out1\n",
            "feat: outside read",
        );
        write_start_record(repo.path(), "OUT1", "req-outside", surface_id, 200);
        write_verified_summary_with_checks(
            repo.path(),
            "OUT1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts",
                    "1 read(s) outside the repository: see == reads outside the repository"
                ],
                "fallbacks": []
            }),
        );
        match request_readiness(repo.path(), "req-outside").expect("outside readiness") {
            Readiness::Waiting { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("OUT1: flagged")),
                    "{reasons:?}"
                );
            }
            other => panic!("expected outside-repo read to hold, got {other:?}"),
        }
        assert!(!maybe_combine(&surface, "req-outside").expect("maybe_combine outside"));
        assert!(!repo.path().join(".wt/OUT1.verdict.json").exists());

        write_start_record(repo.path(), "HLD1", "req-held", surface_id, 300);
        write_verified_summary_with_checks(
            repo.path(),
            "HLD1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );
        crate::queue_actions::set_hold(repo.path(), "HLD1", "wait for manual check", 100)
            .expect("set hold");
        match request_readiness(repo.path(), "req-held").expect("held readiness") {
            Readiness::Waiting { reasons } => {
                assert!(
                    reasons.iter().any(|r| r.contains("HLD1: on hold")),
                    "{reasons:?}"
                );
            }
            other => panic!("expected held run to wait, got {other:?}"),
        }
        assert!(!repo.path().join(".wt/HLD1.verdict.json").exists());
    }

    #[test]
    fn auto_mode_defaults_auto_accept_flags_to_advisory_and_respects_opt_out_and_ask_mode() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .expect("write blyte.toml");
        git(repo.path(), &["add", "-f", "blyte.toml"]);
        git(
            repo.path(),
            &["commit", "-m", "chore: configure blyte.toml"],
        );

        let surface_id = "s00000000000000ae";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);
        surface
            .session
            .set_permission_mode(crate::config::PermissionMode::Auto);

        create_branch_with_commit(
            repo.path(),
            "wip/AM1",
            "am1.txt",
            "am1\n",
            "feat: auto mode refused reads and fallbacks",
        );
        create_branch_with_commit(
            repo.path(),
            "wip/AM2",
            "am2.txt",
            "am2\n",
            "feat: auto mode medium model review",
        );
        let base_sha = git(repo.path(), &["rev-parse", "main"]);
        let write_start_with_base = |run_id: &str, req: &str, started_at: u64| {
            let wt = repo.path().join(".wt");
            std::fs::create_dir_all(&wt).expect("mkdir .wt");
            let payload = serde_json::json!({
                "id": run_id,
                "request": req,
                "surface": surface_id,
                "base": "main",
                "base_sha": base_sha,
                "started_at": started_at,
            });
            std::fs::write(
                wt.join(format!("{run_id}.start.json")),
                serde_json::to_vec(&payload).expect("serialize start"),
            )
            .expect("write start");
        };
        write_start_with_base("AM1", "req-am-ok", 100);
        write_start_with_base("AM2", "req-am-ok", 200);
        write_verified_summary_with_checks(
            repo.path(),
            "AM1",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts",
                    "fallbacks added: 1 (src/lib.rs:10)"
                ],
                "fallbacks": []
            }),
        );
        write_verified_summary_with_checks(
            repo.path(),
            "AM2",
            serde_json::json!({
                "flags": [
                    "model review (1 concern): [medium] am2.txt:1 consider edge case"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "am2.txt",
                            "line": 1,
                            "severity": "medium",
                            "text": "consider edge case"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );

        let statuses = list_requests(&surface).expect("list_requests in Auto mode");
        let am_status = statuses
            .iter()
            .find(|s| s.request == "req-am-ok")
            .expect("req-am-ok status");
        assert!(
            !am_status
                .waiting_reasons
                .iter()
                .any(|r| r.contains("flagged")),
            "Auto mode must not report advisory flags as waiting reasons: {:?}",
            am_status.waiting_reasons
        );

        let started = maybe_combine(&surface, "req-am-ok").expect("maybe_combine in Auto mode");
        assert!(started, "Auto mode must combine advisory-only runs");
        surface.requests.wait_all_idle();

        let rec = load_combine_record(repo.path(), "req-am-ok")
            .expect("load combine record")
            .expect("combine record written");
        assert_eq!(rec.state, CombineState::Combined);
        assert_eq!(rec.runs.len(), 2);

        for run_id in ["AM1", "AM2"] {
            assert_eq!(
                crate::queue_actions::read_verdict(repo.path(), run_id).expect("read verdict"),
                Some(ReviewVerdict::Accepted)
            );
            let raw =
                std::fs::read_to_string(repo.path().join(format!(".wt/{run_id}.verdict.json")))
                    .expect("read verdict file");
            let val: serde_json::Value = serde_json::from_str(&raw).expect("parse verdict");
            assert_eq!(val["verdict"], "accepted");
            let notes = val["notes"].as_str().expect("string notes");
            assert!(
                notes.starts_with("auto-accepted in Auto mode (advisory):"),
                "unexpected audit note for {run_id}: {notes}"
            );
        }

        create_branch_with_commit(
            repo.path(),
            "wip/AMHIGH",
            "amhigh.txt",
            "amhigh\n",
            "feat: auto mode high concern",
        );
        write_start_with_base("AMHIGH", "req-am-high", 300);
        write_verified_summary_with_checks(
            repo.path(),
            "AMHIGH",
            serde_json::json!({
                "flags": [
                    "model review (1 concern): [high] amhigh.txt:1 security flaw"
                ],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test-reviewer",
                    "concerns": [
                        {
                            "file": "amhigh.txt",
                            "line": 1,
                            "severity": "high",
                            "text": "security flaw"
                        }
                    ],
                    "fallbacks": []
                }
            }),
        );
        assert!(
            !maybe_combine(&surface, "req-am-high").expect("maybe_combine high in Auto mode"),
            "[high] model review must still hold in Auto mode"
        );
        assert!(!repo.path().join(".wt/AMHIGH.verdict.json").exists());

        create_branch_with_commit(
            repo.path(),
            "wip/AMHARD",
            "amhard.txt",
            "amhard\n",
            "feat: auto mode outside read",
        );
        write_start_with_base("AMHARD", "req-am-hard", 400);
        write_verified_summary_with_checks(
            repo.path(),
            "AMHARD",
            serde_json::json!({
                "flags": [
                    "1 read(s) outside the repository: see == reads outside the repository"
                ],
                "fallbacks": []
            }),
        );
        assert!(
            !maybe_combine(&surface, "req-am-hard").expect("maybe_combine hard in Auto mode"),
            "hard security flag must still hold in Auto mode"
        );
        assert!(!repo.path().join(".wt/AMHARD.verdict.json").exists());

        create_branch_with_commit(
            repo.path(),
            "wip/AMASK",
            "amask.txt",
            "amask\n",
            "feat: ask mode advisory",
        );
        write_start_with_base("AMASK", "req-am-ask", 500);
        write_verified_summary_with_checks(
            repo.path(),
            "AMASK",
            serde_json::json!({
                "flags": [
                    "refused reads: 1 (outside the workspace and --allow-read): /etc/hosts"
                ],
                "fallbacks": []
            }),
        );
        surface
            .session
            .set_permission_mode(crate::config::PermissionMode::Ask);
        assert!(
            !maybe_combine(&surface, "req-am-ask").expect("maybe_combine ask mode"),
            "Ask mode with unset auto_accept_flags must still hold advisory flags"
        );
        assert!(!repo.path().join(".wt/AMASK.verdict.json").exists());

        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\nauto_accept_flags = []\n",
        )
        .expect("write opt-out blyte.toml");
        surface
            .session
            .set_permission_mode(crate::config::PermissionMode::Auto);
        assert!(
            !maybe_combine(&surface, "req-am-ask").expect("maybe_combine opt-out Auto mode"),
            "Auto mode with explicit auto_accept_flags = [] must hold advisory flags"
        );
        assert!(!repo.path().join(".wt/AMASK.verdict.json").exists());

        let opt_out_statuses = list_requests(&surface).expect("list_requests opt-out");
        let opt_out_status = opt_out_statuses
            .iter()
            .find(|s| s.request == "req-am-ask")
            .expect("req-am-ask status");
        assert!(
            opt_out_status
                .waiting_reasons
                .iter()
                .any(|r| r.contains("AMASK: flagged")),
            "explicit empty opt-out must surface flagged reason: {:?}",
            opt_out_status.waiting_reasons
        );

        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n\n[surface]\npermission_mode = \"auto\"\n",
        )
        .expect("write headless auto blyte.toml");
        assert_eq!(
            request_readiness(repo.path(), "req-am-ask").expect("headless auto readiness"),
            Readiness::Ready
        );
        let headless_raw = std::fs::read_to_string(repo.path().join(".wt/AMASK.verdict.json"))
            .expect("read headless verdict");
        let headless_val: serde_json::Value =
            serde_json::from_str(&headless_raw).expect("parse headless verdict");
        assert!(headless_val["notes"]
            .as_str()
            .expect("string notes")
            .starts_with("auto-accepted in Auto mode (advisory):"));
    }

    #[test]
    fn same_surface_follow_up_run_in_peer_request_preserves_started_by_and_combines() {
        let repo = init_repo();
        std::fs::write(
            repo.path().join("blyte.toml"),
            "[dispatch]\ngate = \"true\"\n",
        )
        .expect("write blyte.toml");
        git(repo.path(), &["add", "-f", "blyte.toml"]);
        git(
            repo.path(),
            &["commit", "-m", "chore: configure blyte.toml"],
        );
        let base_sha = git(repo.path(), &["rev-parse", "main"]);

        let surface_id = "s00000000000000aa";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        create_branch_with_commit(repo.path(), "wip/P1", "p1.txt", "p1\n", "feat: p1");
        create_branch_with_commit(repo.path(), "wip/P2", "p2.txt", "p2\n", "feat: p2");
        create_branch_with_commit(repo.path(), "wip/L1", "l1.txt", "l1\n", "feat: l1");

        let write_start = |run_id: &str, req: &str, started_at: u64, started_by: Option<&str>| {
            let wt = repo.path().join(".wt");
            std::fs::create_dir_all(&wt).expect("mkdir .wt");
            let mut payload = serde_json::json!({
                "id": run_id,
                "request": req,
                "surface": surface_id,
                "base": "main",
                "base_sha": base_sha,
                "started_at": started_at,
            });
            if let Some(peer) = started_by {
                payload["started_by"] = serde_json::json!(peer);
            }
            std::fs::write(
                wt.join(format!("{run_id}.start.json")),
                serde_json::to_vec(&payload).expect("serialize start"),
            )
            .expect("write start");
        };

        write_start("P1", "req-peer-followup", 100, Some("peer-a"));
        write_start("P2", "req-peer-followup", 200, None);
        write_start("L1", "req-local-only", 50, None);
        for run_id in ["P1", "P2", "L1"] {
            write_run_summary_and_accept(repo.path(), run_id);
        }

        assert!(matches!(
            check_request_ownership(&surface, "req-peer-followup"),
            Ok(RequestOwnership::Owned)
        ));
        assert_eq!(
            request_readiness(repo.path(), "req-peer-followup").expect("readiness"),
            Readiness::Ready
        );

        let listed = list_requests(&surface).expect("list_requests");
        let peer_req = listed
            .iter()
            .find(|r| r.request == "req-peer-followup")
            .expect("req-peer-followup in list_requests");
        assert_eq!(peer_req.started_by.as_deref(), Some("peer-a"));
        let local_req = listed
            .iter()
            .find(|r| r.request == "req-local-only")
            .expect("req-local-only in list_requests");
        assert_eq!(local_req.started_by, None);

        let workspace_listed =
            list_workspace_requests(repo.path()).expect("list_workspace_requests");
        let ws_peer_req = workspace_listed
            .iter()
            .find(|r| r.request == "req-peer-followup")
            .expect("req-peer-followup in list_workspace_requests");
        assert_eq!(ws_peer_req.started_by.as_deref(), Some("peer-a"));
        let ws_local_req = workspace_listed
            .iter()
            .find(|r| r.request == "req-local-only")
            .expect("req-local-only in list_workspace_requests");
        assert_eq!(ws_local_req.started_by, None);

        let started =
            maybe_combine(&surface, "req-peer-followup").expect("maybe_combine peer followup");
        assert!(started, "expected peer-followup request to combine");
        surface.requests.wait_all_idle();

        let rec = load_combine_record(repo.path(), "req-peer-followup")
            .expect("load combine record")
            .expect("combine record present");
        assert_eq!(rec.state, CombineState::Combined);
        assert_eq!(rec.runs.len(), 2);

        let listed_after = list_requests(&surface).expect("list_requests after combine");
        let peer_req_after = listed_after
            .iter()
            .find(|r| r.request == "req-peer-followup")
            .expect("req-peer-followup after combine");
        assert_eq!(peer_req_after.state, "combined");
        assert_eq!(peer_req_after.started_by.as_deref(), Some("peer-a"));
    }

    #[test]
    fn request_with_runs_started_by_distinct_peers_fails() {
        let repo = init_repo();
        let surface_id = "s00000000000000bb";
        let surface = make_surface(repo.path().to_path_buf(), surface_id);

        create_branch_with_commit(repo.path(), "wip/DP1", "dp1.txt", "1\n", "feat: dp1");
        create_branch_with_commit(repo.path(), "wip/DP2", "dp2.txt", "2\n", "feat: dp2");
        create_branch_with_commit(repo.path(), "wip/DP3", "dp3.txt", "3\n", "feat: dp3");

        let write_start = |run_id: &str, started_at: u64, started_by: Option<&str>| {
            let wt = repo.path().join(".wt");
            std::fs::create_dir_all(&wt).expect("mkdir .wt");
            let mut payload = serde_json::json!({
                "id": run_id,
                "request": "req-two-peers",
                "surface": surface_id,
                "base": "main",
                "started_at": started_at,
            });
            if let Some(peer) = started_by {
                payload["started_by"] = serde_json::json!(peer);
            }
            std::fs::write(
                wt.join(format!("{run_id}.start.json")),
                serde_json::to_vec(&payload).expect("serialize start"),
            )
            .expect("write start");
        };

        write_start("DP1", 100, Some("peer-a"));
        write_start("DP2", 200, None);
        write_start("DP3", 300, Some("peer-b"));

        let expected = "request req-two-peers has runs started by different surfaces";
        match check_request_ownership(&surface, "req-two-peers") {
            Err(RequestOwnershipError::Mixed(msg)) => assert_eq!(msg, expected),
            Ok(_) => panic!("expected Mixed error from check_request_ownership"),
            Err(RequestOwnershipError::IoOrParse(msg)) => {
                panic!("expected Mixed error, got IoOrParse: {msg}")
            }
        }
        assert_eq!(
            maybe_combine(&surface, "req-two-peers").unwrap_err(),
            expected
        );
        assert_eq!(list_requests(&surface).unwrap_err(), expected);
        assert_eq!(list_workspace_requests(repo.path()).unwrap_err(), expected);
    }
}
