use serde::Serialize;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::RecvTimeoutError;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::cli::SurfaceArgs;
use crate::http::{HandledResponse, Request, Response};
use crate::open_window::OpenIn;
use crate::queue_actions::{Action, Hold};
use crate::repl::ReplConfig;
use crate::requests::{Publisher, RealPublisher, RequestActionError, RequestsState};
use crate::session::{
    AgentRunner, AnswerError, ApprovalAnswer, Attachment, EntryBody, PeerDelivery, PromptRunner,
    Session, StreamEvent, StreamSnapshot, StreamSubscription,
};
use crate::surface_dir::SurfaceRecord;

pub const TOKEN_HEADER: &str = "X-Blyte-Token";
pub const MESSAGE_HEADER: &str = "X-Blyte-Message-Credential";
pub const RECONCILE_SAFETY_NET_INTERVAL: Duration = Duration::from_secs(30);
pub const OPEN_CODE_TTL_SECS: u64 = 60;
pub const MAX_OPEN_CODES: usize = 16;
pub const PROVIDER_HEALTH_CACHE_TTL_SECS: u64 = 60;
pub const PROVIDER_REAUTH_TIMEOUT_SECS: u64 = 300;
pub const FILES_CACHE_TTL_SECS: u64 = 5;
pub const GIT_STATUS_CACHE_TTL_SECS: u64 = 3;
const FILES_DEFAULT_LIMIT: usize = 12;
const FILES_MIN_LIMIT: usize = 1;
const FILES_MAX_LIMIT: usize = 50;
const FILES_WALK_MAX_PATHS: usize = 10_000;
const FILES_WALK_EXCLUDED_DIRS: &[&str] = &[".git", ".wt", "target", "node_modules"];
const FOLDER_COMPLETE_MAX_MATCHES: usize = 30;
const GIT_CHANGES_MAX_FILES: usize = 200;
const GIT_DIFF_UNTRACKED_MAX_BYTES: usize = 64 * 1024;
const GIT_DIFF_MAX_BYTES: usize = 128 * 1024;
const GIT_DIFF_REDACT_LOOKAHEAD_BYTES: usize = 4 * 1024;
const PROTECTED_CREDENTIAL_DIR_NAMES: &[&str] =
    &[".ssh", ".aws", ".azure", ".gnupg", ".kube", ".codex"];

/// Hook allowing callers and tests to override provider health probing for a surface.
pub type ProviderHealthChecker =
    Arc<dyn Fn(&str) -> blyte_provider::health::ProviderHealthStatus + Send + Sync>;

/// Hook allowing callers and tests to override host provider re-authentication for a surface.
pub type ProviderReauthRunner = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

/// Hook allowing callers and tests to override custom CLI authentication checks for a surface.
pub type CustomAuthChecker = Arc<
    dyn Fn(
            &crate::config::CustomAuthCheckConfig,
            &Path,
        ) -> crate::auth_checks::CustomAuthCheckResult
        + Send
        + Sync,
>;

/// Hook allowing callers and tests to override custom CLI re-authentication login commands for a surface.
pub type CustomAuthLoginRunner = Arc<
    dyn Fn(&crate::config::CustomAuthCheckConfig, &Path, Duration) -> Result<(), String>
        + Send
        + Sync,
>;

/// Hook allowing callers and tests to override the completion provider used by `POST /api/runs/<id>/ask`.
pub type ReviewAskProviderFactory = Arc<
    dyn Fn(Option<&str>) -> Result<Box<dyn blyte_provider::Provider>, blyte_provider::ProviderError>
        + Send
        + Sync,
>;

/// Outcome of requesting another running surface to stop.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerStopOutcome {
    /// Target surface accepted the stop request (and exited or is exiting).
    Stopped,
    /// Target surface rejected the stop request with 409 because a turn is active.
    Busy(String),
    /// Target surface could not be stopped.
    Failed(String),
}

/// Outcome of requesting another running surface to reload.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PeerReloadOutcome {
    /// Target surface accepted the reload request.
    Reloaded,
    /// Target surface skipped reloading (for example, busy with a turn).
    Skipped(String),
    /// Target surface failed to reload.
    Failed(String),
}

/// Closure listing all currently live surface registry entries.
pub type ListLiveSurfacesFn =
    Arc<dyn Fn() -> Result<Vec<crate::surface_registry::RegistryEntry>, String> + Send + Sync>;
/// Closure reporting whether a live registry entry is running a stale binary.
pub type SurfaceStaleCheckFn =
    Arc<dyn Fn(&crate::surface_registry::RegistryEntry) -> Result<bool, String> + Send + Sync>;
/// Closure requesting a peer surface to stop with the given `force` flag.
pub type StopPeerSurfaceFn =
    Arc<dyn Fn(&crate::surface_registry::RegistryEntry, bool) -> PeerStopOutcome + Send + Sync>;
/// Closure requesting a peer surface to reload.
pub type ReloadPeerSurfaceFn =
    Arc<dyn Fn(&crate::surface_registry::RegistryEntry) -> PeerReloadOutcome + Send + Sync>;

/// Injectable operations backing `POST /api/surfaces/stop` and `POST /api/surfaces/reload-all`.
#[derive(Clone)]
pub struct SurfaceControlOps {
    /// Lists all currently live surface registry entries.
    pub list_live: ListLiveSurfacesFn,
    /// Reports whether the given live registry entry is running a stale binary.
    pub is_stale: SurfaceStaleCheckFn,
    /// Requests a peer surface to stop with the given `force` flag.
    pub stop_peer: StopPeerSurfaceFn,
    /// Requests a peer surface to reload.
    pub reload_peer: ReloadPeerSurfaceFn,
}

/// Per-provider health entry included in `GET /api/health/provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderHealthEntry {
    pub scope: String,
    pub provider: String,
    pub status: String,
    pub message: String,
    pub remediation: String,
    pub can_reauth: bool,
}

/// JSON response payload returned by `GET /api/health/provider`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ProviderHealthPayload {
    pub status: String,
    pub provider: String,
    pub scope: String,
    pub message: String,
    pub remediation: String,
    pub can_reauth: bool,
    pub reauth_in_progress: bool,
    pub reauth_error: Option<String>,
    pub reauth_output: Option<String>,
    pub providers: Vec<ProviderHealthEntry>,
}

impl ProviderHealthPayload {
    fn to_json(&self) -> serde_json::Value {
        serde_json::json!({
            "status": self.status,
            "provider": self.provider,
            "scope": self.scope,
            "message": self.message,
            "remediation": self.remediation,
            "can_reauth": self.can_reauth,
            "reauth_in_progress": self.reauth_in_progress,
            "reauth_error": self.reauth_error,
            "reauth_output": self.reauth_output,
            "providers": self.providers,
        })
    }
}

#[derive(Clone, Debug)]
struct CachedProviderHealth {
    surface_model: String,
    dispatch_model: Option<String>,
    custom_auth_checks: Result<Vec<crate::config::CustomAuthCheckConfig>, String>,
    checked_at: u64,
    payload: ProviderHealthPayload,
}

const MAX_REAUTH_OUTPUT_LINES: usize = 20;
const MAX_REAUTH_OUTPUT_BYTES: usize = 2048;

#[derive(Clone, Debug, Default)]
struct ProviderReauthState {
    in_progress: bool,
    last_error: Option<String>,
    output_lines: VecDeque<String>,
}

const SURFACE_INDEX_SHELL: &str = include_str!("../assets/surface/index.html");
const SURFACE_STYLES_CSS: &str = include_str!("../assets/surface/styles.css");
const SURFACE_STATE_JS: &str = include_str!("../assets/surface/state.js");
const SURFACE_CHAT_JS: &str = include_str!("../assets/surface/chat.js");
const SURFACE_REVIEW_JS: &str = include_str!("../assets/surface/review.js");
const SURFACE_MAP_JS: &str = include_str!("../assets/surface/map.js");
const SURFACE_MCP_JS: &str = include_str!("../assets/surface/mcp.js");
const SURFACE_TOUR_JS: &str = include_str!("../assets/surface/tour.js");
const SURFACE_PALETTE_JS: &str = include_str!("../assets/surface/palette.js");
const SURFACE_BOOT_JS: &str = include_str!("../assets/surface/boot.js");
const SURFACE_CSS_PLACEHOLDER: &str = "/*__BLYTE_SURFACE_CSS__*/";
const SURFACE_JS_PLACEHOLDER: &str = "/*__BLYTE_SURFACE_JS__*/";
const SURFACE_INLINE_CSS_BLOCK: &str = "  <style>\n/*__BLYTE_SURFACE_CSS__*/\n  </style>";
const SURFACE_INLINE_JS_BLOCK: &str = "  <script>\n/*__BLYTE_SURFACE_JS__*/\n  </script>";
const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";
const EVENTS_PAGE_DEFAULT_LIMIT: usize = 120;
const EVENTS_PAGE_MIN_LIMIT: usize = 1;
const EVENTS_PAGE_MAX_LIMIT: usize = 2000;
const USAGE_HTML: &str = include_str!("../assets/usage/index.html");

fn combined_surface_js() -> String {
    [
        SURFACE_STATE_JS,
        SURFACE_CHAT_JS,
        SURFACE_REVIEW_JS,
        SURFACE_MAP_JS,
        SURFACE_MCP_JS,
        SURFACE_TOUR_JS,
        SURFACE_PALETTE_JS,
        SURFACE_BOOT_JS,
    ]
    .join("\n")
}

fn short_sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(bytes);
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(12);
    for &byte in &digest[..6] {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

struct PrecompressedAsset {
    path: String,
    etag: String,
    content_type: &'static str,
    raw: Vec<u8>,
    gzip: Vec<u8>,
}

struct SurfaceAssets {
    css: PrecompressedAsset,
    js: PrecompressedAsset,
    shell_html_raw: Vec<u8>,
    shell_html_gzip: Vec<u8>,
}

fn surface_assets() -> &'static SurfaceAssets {
    static ASSETS: OnceLock<SurfaceAssets> = OnceLock::new();
    ASSETS.get_or_init(|| {
        let css_raw = SURFACE_STYLES_CSS.as_bytes().to_vec();
        let css_hash = short_sha256_hex(&css_raw);
        let css_path = format!("/assets/surface.{css_hash}.css");
        let css_gzip = crate::http::gzip_bytes(&css_raw);

        let js_raw = combined_surface_js().into_bytes();
        let js_hash = short_sha256_hex(&js_raw);
        let js_path = format!("/assets/surface.{js_hash}.js");
        let js_gzip = crate::http::gzip_bytes(&js_raw);

        let css_link = format!("  <link rel=\"stylesheet\" href=\"{css_path}\">");
        let js_tag = format!("  <script src=\"{js_path}\"></script>");
        let shell_html = SURFACE_INDEX_SHELL
            .replacen(SURFACE_INLINE_CSS_BLOCK, &css_link, 1)
            .replacen(SURFACE_INLINE_JS_BLOCK, &js_tag, 1);
        let shell_html_raw = shell_html.into_bytes();
        let shell_html_gzip = crate::http::gzip_bytes(&shell_html_raw);

        SurfaceAssets {
            css: PrecompressedAsset {
                path: css_path,
                etag: format!("\"{css_hash}\""),
                content_type: "text/css; charset=utf-8",
                raw: css_raw,
                gzip: css_gzip,
            },
            js: PrecompressedAsset {
                path: js_path,
                etag: format!("\"{js_hash}\""),
                content_type: "application/javascript; charset=utf-8",
                raw: js_raw,
                gzip: js_gzip,
            },
            shell_html_raw,
            shell_html_gzip,
        }
    })
}

fn if_none_match_matches(req: &Request, etag: &str) -> bool {
    for raw in req.header_values("If-None-Match") {
        for candidate in raw.split(',') {
            let trimmed = candidate.trim();
            if trimmed == "*" || trimmed == etag || trimmed.strip_prefix("W/") == Some(etag) {
                return true;
            }
        }
    }
    false
}

fn surface_asset_response(asset: &PrecompressedAsset, req: &Request) -> Response {
    if if_none_match_matches(req, &asset.etag) {
        return Response::bytes(304, asset.content_type, Vec::new())
            .with_header("Cache-Control", IMMUTABLE_CACHE_CONTROL)
            .with_header("ETag", asset.etag.clone())
            .with_header("Vary", "Accept-Encoding");
    }
    let accepts_gzip = req.accepts_gzip();
    let body = if accepts_gzip {
        asset.gzip.clone()
    } else {
        asset.raw.clone()
    };
    let mut resp = Response::bytes(200, asset.content_type, body)
        .with_header("Cache-Control", IMMUTABLE_CACHE_CONTROL)
        .with_header("ETag", asset.etag.clone())
        .with_header("Vary", "Accept-Encoding");
    if accepts_gzip {
        resp = resp.with_header("Content-Encoding", "gzip");
    }
    resp
}

fn surface_shell_response(req: &Request) -> Response {
    let assets = surface_assets();
    if req.accepts_gzip() {
        Response::html(assets.shell_html_gzip.clone())
            .with_header("Content-Encoding", "gzip")
            .with_header("Vary", "Accept-Encoding")
    } else {
        Response::html(assets.shell_html_raw.clone()).with_header("Vary", "Accept-Encoding")
    }
}

/// Returns the assembled surface UI HTML document with inline assets, cached on first call.
pub fn surface_page_html() -> &'static str {
    static HTML: OnceLock<String> = OnceLock::new();
    HTML.get_or_init(|| {
        let js = combined_surface_js();
        let with_css = SURFACE_INDEX_SHELL.replacen(
            SURFACE_CSS_PLACEHOLDER,
            SURFACE_STYLES_CSS.trim_end_matches('\n'),
            1,
        );
        with_css.replacen(SURFACE_JS_PLACEHOLDER, js.trim_end_matches('\n'), 1)
    })
    .as_str()
}
const MAX_WAIT_MS: u64 = 25_000;
const RECONCILE_POLL_WAIT: Duration = Duration::from_millis(50);
const MCP_DISK_SYNC_INTERVAL: Duration = Duration::from_secs(5);
const TOKEN_BYTES: usize = 32;
const MAX_PEER_TEXT_BYTES: usize = 16_384;
const MAX_PEER_REPO_CHARS: usize = 200;
const SSE_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(15);
const SSE_POLL_SLICE: Duration = Duration::from_millis(100);
const STREAM_TOKEN_COOKIE: &str = "blyte_token";

static SESSION_COUNTER: AtomicU64 = AtomicU64::new(1);

struct OpenCodeEntry {
    code: String,
    created_at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct GitMarkerFingerprint {
    path: PathBuf,
    is_dir: bool,
    len: u64,
    modified: Option<SystemTime>,
}

fn git_marker_fingerprint(root: &Path) -> Option<GitMarkerFingerprint> {
    let mut dir = Some(root);
    while let Some(current) = dir {
        let candidate = current.join(".git");
        if let Ok(meta) = std::fs::symlink_metadata(&candidate) {
            let is_dir = meta.is_dir();
            return Some(GitMarkerFingerprint {
                path: candidate,
                is_dir,
                len: if is_dir { 0 } else { meta.len() },
                modified: if is_dir { None } else { meta.modified().ok() },
            });
        }
        dir = current.parent();
    }
    None
}

type CachedRepoState = Option<(Option<GitMarkerFingerprint>, bool)>;

#[derive(Clone, Debug)]
struct CachedWorkspaceFiles {
    checked_at: u64,
    files: Arc<Vec<String>>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct GitRepoStatus {
    branch: Option<String>,
    dirty: bool,
}

#[derive(Clone, Debug)]
struct CachedGitStatus {
    repository: bool,
    checked_at: u64,
    status: GitRepoStatus,
}

#[derive(Default)]
struct ReconcileErrorTracker {
    active: HashSet<String>,
    cleared: HashSet<String>,
}

#[derive(Default)]
pub struct OpenCodes {
    entries: Mutex<VecDeque<OpenCodeEntry>>,
    cached_is_repo: Mutex<CachedRepoState>,
    repo_probes: AtomicUsize,
    combine_triggers: Mutex<Vec<std::thread::JoinHandle<()>>>,
    reconcile_errors: Mutex<ReconcileErrorTracker>,
    provider_health_cache: Arc<Mutex<Option<CachedProviderHealth>>>,
    provider_health_checker: Mutex<Option<ProviderHealthChecker>>,
    provider_reauth_state: Arc<Mutex<ProviderReauthState>>,
    provider_reauth_runner: Mutex<Option<ProviderReauthRunner>>,
    custom_auth_checker: Mutex<Option<CustomAuthChecker>>,
    custom_auth_login_runner: Mutex<Option<CustomAuthLoginRunner>>,
    custom_auth_user_path: Mutex<Option<Option<PathBuf>>>,
    review_ask_provider_factory: Mutex<Option<ReviewAskProviderFactory>>,
    surface_control_ops: Mutex<Option<SurfaceControlOps>>,
    files_cache: Mutex<Option<CachedWorkspaceFiles>>,
    git_status_cache: Mutex<Option<CachedGitStatus>>,
    #[cfg(test)]
    registry_dir_override: Mutex<Option<PathBuf>>,
    #[cfg(test)]
    token_dir_override: Mutex<Option<PathBuf>>,
}

impl OpenCodes {
    pub fn new() -> Self {
        Self {
            entries: Mutex::new(VecDeque::new()),
            cached_is_repo: Mutex::new(None),
            repo_probes: AtomicUsize::new(0),
            combine_triggers: Mutex::new(Vec::new()),
            reconcile_errors: Mutex::new(ReconcileErrorTracker::default()),
            provider_health_cache: Arc::new(Mutex::new(None)),
            provider_health_checker: Mutex::new(None),
            provider_reauth_state: Arc::new(Mutex::new(ProviderReauthState::default())),
            provider_reauth_runner: Mutex::new(None),
            custom_auth_checker: Mutex::new(None),
            custom_auth_login_runner: Mutex::new(None),
            custom_auth_user_path: Mutex::new(None),
            review_ask_provider_factory: Mutex::new(None),
            surface_control_ops: Mutex::new(None),
            files_cache: Mutex::new(None),
            git_status_cache: Mutex::new(None),
            #[cfg(test)]
            registry_dir_override: Mutex::new(None),
            #[cfg(test)]
            token_dir_override: Mutex::new(None),
        }
    }

    fn lock_cached_is_repo(&self) -> Result<std::sync::MutexGuard<'_, CachedRepoState>, String> {
        self.cached_is_repo
            .lock()
            .map_err(|e| format!("cached_is_repo lock poisoned: {e}"))
    }

    fn lock_reconcile_errors(
        &self,
    ) -> Result<std::sync::MutexGuard<'_, ReconcileErrorTracker>, String> {
        self.reconcile_errors
            .lock()
            .map_err(|e| format!("reconcile_errors lock poisoned: {e}"))
    }

    pub(crate) fn set_cached_is_repo(&self, root: &Path, is_repo: bool) -> Result<(), String> {
        let fingerprint = git_marker_fingerprint(root);
        let mut guard = self.lock_cached_is_repo()?;
        *guard = Some((fingerprint, is_repo));
        Ok(())
    }

    pub(crate) fn track_combine_trigger(
        &self,
        handle: std::thread::JoinHandle<()>,
    ) -> Result<(), String> {
        let mut handles = self
            .combine_triggers
            .lock()
            .map_err(|e| format!("combine triggers lock poisoned: {e}"))?;
        handles.retain(|h| !h.is_finished());
        handles.push(handle);
        Ok(())
    }

    pub fn join_combine_triggers(&self) -> Result<(), String> {
        let handles = {
            let mut guard = self
                .combine_triggers
                .lock()
                .map_err(|e| format!("combine triggers lock poisoned: {e}"))?;
            std::mem::take(&mut *guard)
        };
        let mut panicked = 0usize;
        for handle in handles {
            if handle.join().is_err() {
                panicked += 1;
            }
        }
        if panicked > 0 {
            return Err(format!("{panicked} combine trigger thread(s) panicked"));
        }
        Ok(())
    }

    pub fn issue(&self, now: u64) -> Result<String, String> {
        let code = generate_token()?;
        let mut entries = self
            .entries
            .lock()
            .map_err(|e| format!("open codes lock poisoned: {e}"))?;
        while entries.len() >= MAX_OPEN_CODES {
            entries.pop_front();
        }
        entries.push_back(OpenCodeEntry {
            code: code.clone(),
            created_at: now,
        });
        Ok(code)
    }

    pub fn redeem(&self, provided: &str, now: u64) -> Result<bool, String> {
        if provided.is_empty() {
            return Ok(false);
        }
        let mut entries = self
            .entries
            .lock()
            .map_err(|e| format!("open codes lock poisoned: {e}"))?;
        let mut matched_idx = None;
        for (idx, entry) in entries.iter().enumerate() {
            if constant_time_eq(provided.as_bytes(), entry.code.as_bytes()) {
                matched_idx = Some(idx);
            }
        }
        let Some(idx) = matched_idx else {
            entries.retain(|e| now.saturating_sub(e.created_at) <= OPEN_CODE_TTL_SECS);
            return Ok(false);
        };
        let entry = entries.remove(idx).unwrap();
        entries.retain(|e| now.saturating_sub(e.created_at) <= OPEN_CODE_TTL_SECS);
        Ok(now.saturating_sub(entry.created_at) <= OPEN_CODE_TTL_SECS)
    }
}

pub struct Surface {
    pub surface_id: String,
    pub surface_name: String,
    pub root: PathBuf,
    pub repo: String,
    pub session: Session,
    pub session_id: String,
    pub started_at: u64,
    pub runtime: crate::surface_version::SurfaceRuntimeInfo,
    pub days: u64,
    pub token: String,
    pub message_credential: String,
    pub open_codes: OpenCodes,
    pub requests: Arc<RequestsState>,
    pub publisher: Arc<dyn Publisher>,
    pub mcp: Arc<crate::mcp::McpManager>,
    pub reconcile_lock: Mutex<()>,
    pub reconcile_requested: AtomicBool,
}

impl Surface {
    pub fn is_repository_cached(&self) -> Result<bool, String> {
        if std::env::var_os("GIT_DIR").is_some() {
            self.open_codes.repo_probes.fetch_add(1, Ordering::Relaxed);
            return is_repository(&self.root);
        }
        let fingerprint = git_marker_fingerprint(&self.root);
        {
            let guard = self.open_codes.lock_cached_is_repo()?;
            if let Some((ref cached_fp, cached_val)) = *guard {
                if *cached_fp == fingerprint {
                    return Ok(cached_val);
                }
            }
        }
        self.open_codes.repo_probes.fetch_add(1, Ordering::Relaxed);
        let value = is_repository(&self.root)?;
        let mut guard = self.open_codes.lock_cached_is_repo()?;
        *guard = Some((fingerprint, value));
        Ok(value)
    }

    pub fn repo_probe_count(&self) -> usize {
        self.open_codes.repo_probes.load(Ordering::Relaxed)
    }

    /// Records reconcile errors for a poll without repeating errors that remain active.
    ///
    /// Clears any previously active error missing from `errors` so a later recurrence
    /// surfaces once again, and returns the messages newly written to the session log.
    pub fn record_reconcile_errors(&self, errors: &[String]) -> Result<Vec<String>, String> {
        let current: HashSet<&str> = errors.iter().map(String::as_str).collect();
        let mut to_record: Vec<(String, bool)> = Vec::new();
        {
            let mut tracker = self.open_codes.lock_reconcile_errors()?;
            let mut disappeared = Vec::new();
            tracker.active.retain(|existing| {
                if current.contains(existing.as_str()) {
                    true
                } else {
                    disappeared.push(existing.clone());
                    false
                }
            });
            for msg in disappeared {
                tracker.cleared.insert(msg);
            }
            for msg in errors {
                if tracker.active.insert(msg.clone()) {
                    let was_cleared = tracker.cleared.remove(msg.as_str());
                    to_record.push((msg.clone(), was_cleared));
                }
            }
        }
        let mut recorded = Vec::new();
        for (msg, was_cleared) in to_record {
            let did_record = if was_cleared {
                self.session.record_error(&msg);
                true
            } else {
                self.session.record_error_if_new(&msg).is_some()
            };
            if did_record {
                recorded.push(msg);
            }
        }
        Ok(recorded)
    }

    /// Records a single reconcile/combine error unless it is already active for this surface.
    pub fn record_reconcile_error(&self, message: &str) -> Result<Option<u64>, String> {
        let was_cleared = {
            let mut tracker = self.open_codes.lock_reconcile_errors()?;
            if !tracker.active.insert(message.to_string()) {
                return Ok(None);
            }
            tracker.cleared.remove(message)
        };
        if was_cleared {
            Ok(Some(self.session.record_error(message)))
        } else {
            Ok(self.session.record_error_if_new(message))
        }
    }

    /// Installs a custom provider health checker for this surface and clears any cached status.
    pub fn set_provider_health_checker(&self, checker: ProviderHealthChecker) {
        if let Ok(mut guard) = self.open_codes.provider_health_checker.lock() {
            *guard = Some(checker);
        }
        self.invalidate_provider_health_cache();
    }

    /// Installs a custom host provider re-authentication runner for this surface.
    pub fn set_provider_reauth_runner(&self, runner: ProviderReauthRunner) {
        if let Ok(mut guard) = self.open_codes.provider_reauth_runner.lock() {
            *guard = Some(runner);
        }
    }

    /// Installs a custom provider factory for stateless `POST /api/runs/<id>/ask` requests.
    pub fn set_review_ask_provider_factory(&self, factory: ReviewAskProviderFactory) {
        if let Ok(mut guard) = self.open_codes.review_ask_provider_factory.lock() {
            *guard = Some(factory);
        }
    }

    fn resolve_review_ask_provider(
        &self,
        model: Option<&str>,
    ) -> Result<Box<dyn blyte_provider::Provider>, String> {
        let custom = self
            .open_codes
            .review_ask_provider_factory
            .lock()
            .map_err(|e| format!("review ask provider factory lock poisoned: {e}"))?
            .clone();
        if let Some(factory) = custom {
            return factory(model).map_err(|e| e.to_string());
        }
        blyte_provider::resolve_provider(model).map_err(|e| e.to_string())
    }

    /// Installs custom multi-surface stop and reload-all operations for this surface.
    pub fn set_surface_control_ops(&self, ops: SurfaceControlOps) {
        if let Ok(mut guard) = self.open_codes.surface_control_ops.lock() {
            *guard = Some(ops);
        }
    }

    #[cfg(test)]
    fn set_registry_dir_for_test(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.open_codes.registry_dir_override.lock() {
            *guard = Some(dir);
        }
    }

    #[cfg(test)]
    fn set_token_dir_for_test(&self, dir: PathBuf) {
        if let Ok(mut guard) = self.open_codes.token_dir_override.lock() {
            *guard = Some(dir);
        }
    }

    fn resolve_registry_dir(&self) -> Result<PathBuf, String> {
        #[cfg(test)]
        if let Ok(guard) = self.open_codes.registry_dir_override.lock() {
            if let Some(dir) = guard.as_ref() {
                return Ok(dir.clone());
            }
        }
        crate::surface_registry::registry_dir()
    }

    fn peer_token_path(&self, surface_id: &str) -> Result<PathBuf, String> {
        #[cfg(test)]
        if let Ok(guard) = self.open_codes.token_dir_override.lock() {
            if let Some(dir) = guard.as_ref() {
                blyte_agent::sandbox::validate_surface_id(surface_id)?;
                return Ok(dir.join(format!("{surface_id}.token")));
            }
        }
        blyte_agent::sandbox::surface_token_path_for_id(surface_id)
    }

    fn custom_surface_control_ops(&self) -> Option<SurfaceControlOps> {
        self.open_codes
            .surface_control_ops
            .lock()
            .ok()
            .and_then(|guard| guard.clone())
    }

    fn surface_control_ops(&self) -> SurfaceControlOps {
        if let Some(ops) = self.custom_surface_control_ops() {
            return ops;
        }
        #[cfg(test)]
        let registry_dir_override = self
            .open_codes
            .registry_dir_override
            .lock()
            .ok()
            .and_then(|guard| guard.clone());
        default_surface_control_ops(
            Some(self.surface_id.clone()),
            #[cfg(test)]
            registry_dir_override,
        )
    }

    fn lookup_live_surface(
        &self,
        id: &str,
    ) -> Result<Option<crate::surface_registry::RegistryEntry>, String> {
        if let Some(ops) = self.custom_surface_control_ops() {
            let entries = (ops.list_live)()?;
            return Ok(entries.into_iter().find(|entry| entry.id == id));
        }
        let dir = self.resolve_registry_dir()?;
        crate::surface_registry::live_entry_for_self(&dir, id, Some(self.surface_id.as_str()))
    }

    /// Installs a custom CLI authentication checker for this surface and clears any cached status.
    pub fn set_custom_auth_checker(&self, checker: CustomAuthChecker) {
        if let Ok(mut guard) = self.open_codes.custom_auth_checker.lock() {
            *guard = Some(checker);
        }
        self.invalidate_provider_health_cache();
    }

    /// Installs a custom CLI re-authentication login runner for this surface.
    pub fn set_custom_auth_login_runner(&self, runner: CustomAuthLoginRunner) {
        if let Ok(mut guard) = self.open_codes.custom_auth_login_runner.lock() {
            *guard = Some(runner);
        }
    }

    /// Overrides the user-level `auth-checks.toml` path for this surface and clears any cached status.
    pub fn set_custom_auth_checks_user_path(&self, path: Option<PathBuf>) {
        if let Ok(mut guard) = self.open_codes.custom_auth_user_path.lock() {
            *guard = Some(path);
        }
        self.invalidate_provider_health_cache();
    }

    /// Clears any cached `/api/health/provider` result for this surface.
    pub fn invalidate_provider_health_cache(&self) {
        if let Ok(mut guard) = self.open_codes.provider_health_cache.lock() {
            *guard = None;
        }
    }

    pub fn join_combine_triggers(&self) -> Result<(), String> {
        self.open_codes.join_combine_triggers()
    }
}

struct ActivitySyncState<T> {
    latest: Option<T>,
    shutdown: bool,
}

pub struct ActivitySyncHandle<T> {
    shared: Arc<(Mutex<ActivitySyncState<T>>, Condvar)>,
}

impl<T> Clone for ActivitySyncHandle<T> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<T> ActivitySyncHandle<T> {
    pub fn push(&self, item: T) -> Result<(), String> {
        let (lock, cv) = &*self.shared;
        let mut state = lock
            .lock()
            .map_err(|e| format!("activity sync lock poisoned: {e}"))?;
        if state.shutdown {
            return Ok(());
        }
        state.latest = Some(item);
        cv.notify_one();
        Ok(())
    }
}

pub struct ActivitySyncWorker<T> {
    shared: Arc<(Mutex<ActivitySyncState<T>>, Condvar)>,
    handle: Option<std::thread::JoinHandle<Result<(), String>>>,
    finished: bool,
}

impl<T: Send + 'static> ActivitySyncWorker<T> {
    pub fn start<F>(mut sync_fn: F) -> Result<(Self, ActivitySyncHandle<T>), String>
    where
        F: FnMut(T) + Send + 'static,
    {
        let shared = Arc::new((
            Mutex::new(ActivitySyncState {
                latest: None,
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let worker_shared = Arc::clone(&shared);
        let join_handle = std::thread::Builder::new()
            .name("blyte-activity-sync".to_string())
            .spawn(move || -> Result<(), String> {
                let (lock, cv) = &*worker_shared;
                loop {
                    let next = {
                        let mut state = lock
                            .lock()
                            .map_err(|e| format!("activity sync lock poisoned: {e}"))?;
                        while state.latest.is_none() && !state.shutdown {
                            state = cv.wait(state).map_err(|e| {
                                format!("activity sync condvar wait lock poisoned: {e}")
                            })?;
                        }
                        if let Some(item) = state.latest.take() {
                            item
                        } else {
                            return Ok(());
                        }
                    };
                    sync_fn(next);
                }
            })
            .map_err(|e| format!("failed to spawn activity sync worker thread: {e}"))?;
        let sender = ActivitySyncHandle {
            shared: Arc::clone(&shared),
        };
        Ok((
            Self {
                shared,
                handle: Some(join_handle),
                finished: false,
            },
            sender,
        ))
    }

    pub fn finish(mut self) -> Result<(), String> {
        self.shutdown_and_join()
    }
}

impl<T> ActivitySyncWorker<T> {
    fn shutdown_and_join(&mut self) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let (lock, cv) = &*self.shared;
        let lock_err = match lock.lock() {
            Ok(mut state) => {
                state.shutdown = true;
                cv.notify_one();
                None
            }
            Err(e) => {
                cv.notify_all();
                Some(format!("activity sync lock poisoned: {e}"))
            }
        };
        let join_err = if let Some(handle) = self.handle.take() {
            match handle.join() {
                Ok(Ok(())) => None,
                Ok(Err(e)) => Some(e),
                Err(_) => Some("activity sync worker thread panicked".to_string()),
            }
        } else {
            None
        };
        if let Some(err) = lock_err.or(join_err) {
            return Err(err);
        }
        Ok(())
    }
}

impl<T> Drop for ActivitySyncWorker<T> {
    fn drop(&mut self) {
        if let Err(e) = self.shutdown_and_join() {
            eprintln!("blyte: {e}");
        }
    }
}

pub fn generate_token() -> Result<String, String> {
    let mut bytes = [0u8; TOKEN_BYTES];
    let mut file = std::fs::File::open("/dev/urandom")
        .map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
    file.read_exact(&mut bytes)
        .map_err(|e| format!("failed to read /dev/urandom: {e}"))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(out)
}

pub fn constant_time_eq(provided: &[u8], expected: &[u8]) -> bool {
    let mut diff = provided.len() ^ expected.len();
    for (i, &exp) in expected.iter().enumerate() {
        let prov = provided.get(i).copied().unwrap_or(0);
        diff |= usize::from(prov ^ exp);
    }
    std::hint::black_box(diff) == 0
}

fn has_valid_token(surface: &Surface, req: &Request) -> bool {
    if surface.token.is_empty() {
        return false;
    }
    let mut values = req.header_values(TOKEN_HEADER);
    let Some(provided) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    constant_time_eq(provided.as_bytes(), surface.token.as_bytes())
}

fn has_valid_bearer_token(surface: &Surface, req: &Request) -> bool {
    if surface.token.is_empty() {
        return false;
    }
    let mut values = req.header_values("Authorization");
    let Some(raw) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    let trimmed = raw.trim();
    if trimmed.len() < 7 || !trimmed[..7].eq_ignore_ascii_case("bearer ") {
        return false;
    }
    let provided = trimmed[7..].trim();
    constant_time_eq(provided.as_bytes(), surface.token.as_bytes())
}

fn has_valid_proxy_token(surface: &Surface, req: &Request) -> bool {
    if surface.token.is_empty() {
        return false;
    }
    has_valid_token(surface, req) || has_valid_bearer_token(surface, req)
}

fn has_valid_cookie_token(surface: &Surface, req: &Request) -> bool {
    let mut matched: Option<&str> = None;
    for header in req.header_values("Cookie") {
        for pair in header.split(';') {
            let Some((name, value)) = pair.split_once('=') else {
                continue;
            };
            if name.trim() == STREAM_TOKEN_COOKIE {
                if matched.is_some() {
                    return false;
                }
                matched = Some(value.trim());
            }
        }
    }
    matched.is_some_and(|provided| constant_time_eq(provided.as_bytes(), surface.token.as_bytes()))
}

fn has_valid_query_token(surface: &Surface, req: &Request) -> bool {
    let mut values = req
        .query
        .iter()
        .filter(|(k, _)| k == "token")
        .map(|(_, v)| v.as_str());
    let Some(provided) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    constant_time_eq(provided.as_bytes(), surface.token.as_bytes())
}

fn has_valid_stream_token(surface: &Surface, req: &Request) -> bool {
    if surface.token.is_empty() {
        return false;
    }
    has_valid_token(surface, req)
        || has_valid_bearer_token(surface, req)
        || has_valid_cookie_token(surface, req)
        || has_valid_query_token(surface, req)
}

fn has_valid_message_credential(surface: &Surface, req: &Request) -> bool {
    if surface.message_credential.is_empty() {
        return false;
    }
    let mut values = req.header_values(MESSAGE_HEADER);
    let Some(provided) = values.next() else {
        return false;
    };
    if values.next().is_some() {
        return false;
    }
    constant_time_eq(provided.as_bytes(), surface.message_credential.as_bytes())
}

#[derive(Serialize)]
struct RunWithHold<'a> {
    #[serde(flatten)]
    run: &'a crate::replay::Run,
    hold: Option<Hold>,
    combined: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    in_place: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    undone: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    already_merged: Option<String>,
}

#[derive(Serialize)]
struct LiveRunsResponse<'a> {
    generated_at: u64,
    repo: &'a str,
    running: &'a [crate::live_runs::RunningRun],
    runs: Vec<RunWithHold<'a>>,
    skipped: &'a [crate::replay::Skipped],
}

fn json_error(status: u16, msg: impl Into<String>) -> Response {
    Response::json(status, &serde_json::json!({ "error": msg.into() }))
}

fn method_not_allowed(req: &Request) -> Response {
    json_error(
        405,
        format!("method {} not allowed for {}", req.method, req.path),
    )
}

fn is_valid_run_id(id: &str) -> bool {
    !id.is_empty()
        && id != "."
        && id != ".."
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn parse_json_object(body: &[u8]) -> Result<serde_json::Map<String, serde_json::Value>, Response> {
    let val: serde_json::Value = serde_json::from_slice(body)
        .map_err(|e| json_error(400, format!("invalid JSON body: {e}")))?;
    val.as_object()
        .cloned()
        .ok_or_else(|| json_error(400, "request body must be a JSON object"))
}

fn handle_surfaces(surface: &Surface) -> Response {
    let state_dir = match crate::surface_registry::state_dir() {
        Ok(dir) => dir,
        Err(e) => return json_error(500, e),
    };
    let registry_dir = state_dir.join("surfaces");
    let stopped = match crate::surfaces_cmd::stopped_surfaces(&surface.root, &state_dir) {
        Ok(stopped) => stopped,
        Err(e) => return json_error(500, e),
    };
    match crate::surfaces_cmd::surfaces_payload(
        &registry_dir,
        &state_dir,
        &surface.surface_id,
        &stopped.surfaces,
    ) {
        Ok(mut payload) => {
            if !stopped.unreadable.is_empty() {
                let Some(arr) = payload.get_mut("unreadable").and_then(|v| v.as_array_mut()) else {
                    return json_error(500, "surfaces payload has no unreadable array".to_string());
                };
                for record in &stopped.unreadable {
                    arr.push(serde_json::json!({
                        "path": record.path.to_string_lossy(),
                        "reason": record.reason,
                    }));
                }
            }
            Response::json(200, &payload)
        }
        Err(e) => json_error(500, e),
    }
}

fn read_peer_surface_token_from_path(
    entry: &crate::surface_registry::RegistryEntry,
    token_path: &Path,
) -> Result<String, String> {
    let raw_token = std::fs::read_to_string(token_path).map_err(|_| {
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

fn read_peer_surface_token(
    entry: &crate::surface_registry::RegistryEntry,
) -> Result<String, String> {
    let token_path = blyte_agent::sandbox::surface_token_path_for_id(&entry.id)?;
    read_peer_surface_token_from_path(entry, &token_path)
}

fn read_peer_surface_token_for(
    surface: &Surface,
    entry: &crate::surface_registry::RegistryEntry,
) -> Result<String, String> {
    let token_path = surface.peer_token_path(&entry.id)?;
    read_peer_surface_token_from_path(entry, &token_path)
}

fn wait_for_peer_stopped_briefly(entry: &crate::surface_registry::RegistryEntry) {
    let Ok(registry_dir) = crate::surface_registry::registry_dir() else {
        return;
    };
    let reg_path = crate::surface_registry::entry_path(&registry_dir, &entry.id);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], entry.port));
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        let port_closed = TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_err();
        if port_closed {
            if !reg_path.exists() {
                return;
            }
            if !crate::surface_dir::pid_exists(entry.pid) {
                let _ = crate::surface_registry::remove_entry(&registry_dir, &entry.id);
                return;
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn default_surface_control_ops(
    self_id: Option<String>,
    #[cfg(test)] registry_dir_override: Option<PathBuf>,
) -> SurfaceControlOps {
    SurfaceControlOps {
        list_live: Arc::new(move || {
            #[cfg(test)]
            let dir = match registry_dir_override.clone() {
                Some(dir) => dir,
                None => crate::surface_registry::registry_dir()?,
            };
            #[cfg(not(test))]
            let dir = crate::surface_registry::registry_dir()?;
            let listing = crate::surface_registry::live_entries_parallel(&dir, self_id.as_deref())?;
            Ok(listing.entries)
        }),
        is_stale: Arc::new(|entry| entry.runtime.is_stale()),
        stop_peer: Arc::new(|entry, force| {
            let token = match read_peer_surface_token(entry) {
                Ok(t) => t,
                Err(e) => return PeerStopOutcome::Failed(e),
            };
            match crate::surfaces_cmd::request_stop(entry, &token, force) {
                Ok(()) => {
                    wait_for_peer_stopped_briefly(entry);
                    PeerStopOutcome::Stopped
                }
                Err(e) if e.contains("(HTTP 409)") => PeerStopOutcome::Busy(e),
                Err(e) => PeerStopOutcome::Failed(e),
            }
        }),
        reload_peer: Arc::new(|entry| {
            let token = match read_peer_surface_token(entry) {
                Ok(t) => t,
                Err(e) => return PeerReloadOutcome::Failed(e),
            };
            match crate::surfaces_cmd::request_reload(entry, &token) {
                Ok(()) => PeerReloadOutcome::Reloaded,
                Err(e) if e.contains("(HTTP 409)") => PeerReloadOutcome::Skipped(e),
                Err(e) => PeerReloadOutcome::Failed(e),
            }
        }),
    }
}

fn extract_json_error_message(resp: &Response) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_slice(&resp.body).map_err(|err| {
        format!(
            "failed to parse HTTP {} error response body as JSON: {err}",
            resp.status
        )
    })?;
    let Some(error_field) = value.get("error") else {
        return Err(format!(
            "HTTP {} error response is missing required field `error`",
            resp.status
        ));
    };
    let Some(msg) = error_field.as_str() else {
        return Err(format!(
            "HTTP {} error response field `error` must be a string",
            resp.status
        ));
    };
    if msg.trim().is_empty() {
        return Err(format!(
            "HTTP {} error response field `error` is empty",
            resp.status
        ));
    }
    Ok(msg.to_string())
}

fn handle_post_surfaces_stop(
    surface: &Surface,
    req: &Request,
    stop_trigger: Option<&StopTrigger>,
) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let Some(raw_id) = obj.get("id").and_then(|v| v.as_str()) else {
        return json_error(400, "missing or invalid field `id`");
    };
    let id = raw_id.trim();
    if id.is_empty() {
        return json_error(400, "field `id` must not be empty");
    }
    let force = match obj.get("force") {
        None => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return json_error(400, "field `force` must be a boolean"),
    };
    if id == surface.surface_id {
        return handle_post_api_stop(surface, req, stop_trigger);
    }
    let target = match surface.lookup_live_surface(id) {
        Ok(Some(entry)) => entry,
        Ok(None) => return json_error(404, format!("no running surface with id {id}")),
        Err(e) => return json_error(500, e),
    };
    let ops = surface.surface_control_ops();
    match (ops.stop_peer)(&target, force) {
        PeerStopOutcome::Stopped => Response::json(
            200,
            &serde_json::json!({
                "stopped": true,
                "id": target.id,
            }),
        ),
        PeerStopOutcome::Busy(msg) => json_error(409, msg),
        PeerStopOutcome::Failed(msg) => json_error(502, msg),
    }
}

fn handle_post_surfaces_reload_all(
    surface: &Surface,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    let ops = surface.surface_control_ops();
    let mut entries = match (ops.list_live)() {
        Ok(entries) => entries,
        Err(e) => return json_error(500, e),
    };
    entries.sort_by(|a, b| {
        a.name
            .cmp(&b.name)
            .then_with(|| a.started_at.cmp(&b.started_at))
            .then_with(|| a.id.cmp(&b.id))
    });

    let mut reloaded: Vec<serde_json::Value> = Vec::new();
    let mut skipped: Vec<serde_json::Value> = Vec::new();
    let mut failed: Vec<serde_json::Value> = Vec::new();
    let mut other_stale: Vec<crate::surface_registry::RegistryEntry> = Vec::new();
    let mut self_stale: Option<crate::surface_registry::RegistryEntry> = None;

    for entry in entries {
        match (ops.is_stale)(&entry) {
            Ok(false) => {}
            Ok(true) => {
                if entry.id == surface.surface_id {
                    self_stale = Some(entry);
                } else {
                    other_stale.push(entry);
                }
            }
            Err(err) => {
                failed.push(serde_json::json!({
                    "id": entry.id,
                    "name": entry.name,
                    "error": err,
                }));
            }
        }
    }

    for entry in other_stale {
        match (ops.reload_peer)(&entry) {
            PeerReloadOutcome::Reloaded => {
                reloaded.push(serde_json::json!({
                    "id": entry.id,
                    "name": entry.name,
                }));
            }
            PeerReloadOutcome::Skipped(reason) => {
                skipped.push(serde_json::json!({
                    "id": entry.id,
                    "name": entry.name,
                    "reason": reason,
                }));
            }
            PeerReloadOutcome::Failed(error) => {
                failed.push(serde_json::json!({
                    "id": entry.id,
                    "name": entry.name,
                    "error": error,
                }));
            }
        }
    }

    let mut self_reloading = false;
    if let Some(entry) = self_stale {
        let resp = handle_post_reload(surface, reload_trigger);
        if resp.status == 200 {
            self_reloading = true;
            reloaded.push(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
            }));
        } else if resp.status == 409 {
            let reason = match extract_json_error_message(&resp) {
                Ok(reason) => reason,
                Err(err) => return json_error(500, err),
            };
            skipped.push(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "reason": reason,
            }));
        } else {
            let error = match extract_json_error_message(&resp) {
                Ok(error) => error,
                Err(err) => return json_error(500, err),
            };
            failed.push(serde_json::json!({
                "id": entry.id,
                "name": entry.name,
                "error": error,
            }));
        }
    }

    Response::json(
        200,
        &serde_json::json!({
            "reloaded": reloaded,
            "self_reloading": self_reloading,
            "skipped": skipped,
            "failed": failed,
        }),
    )
}

fn handle_post_start_surface(req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let Some(folder) = obj.get("folder").and_then(|v| v.as_str()) else {
        return json_error(400, "missing or invalid field folder");
    };
    let create_if_missing = match obj.get("create_if_missing") {
        None | Some(serde_json::Value::Null) => false,
        Some(v) => match v.as_bool() {
            Some(b) => b,
            None => return json_error(400, "invalid field create_if_missing"),
        },
    };
    let state_dir = match crate::surface_registry::state_dir() {
        Ok(dir) => dir,
        Err(e) => return json_error(500, e),
    };
    match crate::surface_start::start_surface_in_with_options(folder, &state_dir, create_if_missing)
    {
        Ok(started) => Response::json(
            200,
            &serde_json::json!({
                "name": started.name,
                "url": started.url,
            }),
        ),
        Err(crate::surface_start::StartError::BadRequest(msg)) => json_error(400, msg),
        Err(crate::surface_start::StartError::FolderNotFound(path)) => {
            let expanded = path.display().to_string();
            Response::json(
                404,
                &serde_json::json!({
                    "error": format!("folder does not exist: {expanded}"),
                    "code": "folder_not_found",
                    "path": expanded,
                }),
            )
        }
        Err(crate::surface_start::StartError::Internal(msg)) => json_error(500, msg),
    }
}

pub const RELOAD_REUSE_TOKEN_ENV: &str = "BLYTE_RELOAD_REUSE_TOKEN";

type StopTrigger = Arc<dyn Fn() + Send + Sync>;

struct ReloadTrigger {
    requested: Arc<AtomicBool>,
    stop: StopTrigger,
}

fn handle_post_session_cancel(surface: &Surface) -> Response {
    match surface.session.cancel_active() {
        Ok(result) => Response::json(
            200,
            &serde_json::json!({
                "cancelled": result.cancelled,
                "kind": result.kind,
            }),
        ),
        Err(err) => json_error(500, err),
    }
}

fn handle_cancel_queued(surface: &Surface, raw_seq: &str) -> Response {
    let Ok(seq) = raw_seq.parse::<u64>() else {
        return json_error(400, format!("invalid queue seq `{raw_seq}`"));
    };
    match surface.session.cancel_queued(seq) {
        Ok(true) => {
            let queued = surface.session.info().queued;
            Response::json(
                200,
                &serde_json::json!({
                    "cancelled": true,
                    "seq": seq,
                    "queued": queued,
                }),
            )
        }
        Ok(false) => Response::json(
            409,
            &serde_json::json!({
                "error": "queued item already started or not found",
                "cancelled": false,
            }),
        ),
        Err(err) => json_error(500, err),
    }
}

fn handle_post_stop(surface: &Surface, stop_trigger: Option<&StopTrigger>) -> Response {
    if let Err(err) = surface.session.cancel_active_turn() {
        return json_error(500, err);
    }
    if let Err(err) = surface.session.close_browser() {
        return json_error(500, err);
    }
    if let Err(err) = surface.session.close_streams() {
        return json_error(500, err);
    }
    if let Some(trigger) = stop_trigger {
        let trigger = Arc::clone(trigger);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            trigger();
        });
    }
    Response::json(202, &serde_json::json!({ "stopping": true }))
}

fn handle_post_api_stop(
    surface: &Surface,
    req: &Request,
    stop_trigger: Option<&StopTrigger>,
) -> Response {
    let body_text = match std::str::from_utf8(&req.body) {
        Ok(text) => text,
        Err(_) => return json_error(400, "request body must be valid UTF-8"),
    };
    let trimmed = body_text.trim();
    let force = if trimmed.is_empty() {
        false
    } else {
        let parsed: serde_json::Value = match serde_json::from_str(trimmed) {
            Ok(v) => v,
            Err(_) => return json_error(400, "invalid JSON body"),
        };
        match parsed.as_object() {
            Some(obj) => match obj.get("force") {
                None => false,
                Some(serde_json::Value::Bool(b)) => *b,
                Some(_) => return json_error(400, "field `force` must be a boolean"),
            },
            None => return json_error(400, "request body must be a JSON object"),
        }
    };
    if !force && surface.session.info().busy {
        return json_error(
            409,
            "cannot stop while a turn is in progress; pass force to stop anyway",
        );
    }
    handle_post_stop(surface, stop_trigger)
}

fn handle_post_reload(surface: &Surface, reload_trigger: Option<&ReloadTrigger>) -> Response {
    if surface.session.info().busy {
        return json_error(409, "cannot reload while a turn is in progress");
    }
    if let Err(e) = surface.runtime.verify_executable() {
        return json_error(500, e);
    }
    if let Err(reason) = surface.session.try_begin_reload() {
        return json_error(409, reason);
    }
    if let Err(err) = surface.session.close_browser() {
        return json_error(500, err);
    }
    if let Err(err) = surface.session.close_streams() {
        return json_error(500, err);
    }
    if let Some(trigger) = reload_trigger {
        if trigger.requested.swap(true, Ordering::SeqCst) {
            return json_error(409, "reload is already in progress");
        }
        let stop = Arc::clone(&trigger.stop);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            stop();
        });
    }
    Response::json(200, &serde_json::json!({ "reloading": true }))
}

fn handle_post_shell(
    surface: &Surface,
    req: &Request,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    let body_text = match std::str::from_utf8(&req.body) {
        Ok(text) => text,
        Err(_) => return json_error(400, "request body must be valid UTF-8"),
    };
    let parsed: serde_json::Value = match serde_json::from_str(body_text) {
        Ok(v) => v,
        Err(_) => return json_error(400, "invalid JSON body"),
    };
    let Some(command) = parsed.get("command").and_then(|v| v.as_str()) else {
        return json_error(400, "missing string field `command`");
    };
    if command.trim().is_empty() {
        return json_error(400, "command cannot be blank");
    }
    let wake_model_opt = match parsed.get("wake_model") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Bool(b)) => Some(*b),
        Some(_) => return json_error(400, "field `wake_model` must be a boolean"),
    };
    let quiet_opt = match parsed.get("quiet") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Bool(b)) => Some(*b),
        Some(_) => return json_error(400, "field `quiet` must be a boolean"),
    };
    let interrupt = match parsed.get("interrupt") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return json_error(400, "field `interrupt` must be a boolean"),
    };
    let wake_model = match (quiet_opt, wake_model_opt) {
        (Some(true), _) => false,
        (Some(false), Some(w)) => w,
        (Some(false), None) => true,
        (None, Some(w)) => w,
        (None, None) => true,
    };
    if reload_trigger.is_some_and(|t| t.requested.load(Ordering::SeqCst))
        || surface.session.is_reloading()
    {
        return json_error(
            409,
            "cannot run a shell command while reload is in progress",
        );
    }
    match surface.session.submit_shell_with_background(
        surface.root.clone(),
        command,
        Some(Arc::clone(&surface.mcp)),
        wake_model,
        interrupt,
    ) {
        Ok(crate::session::ShellSubmitOutcome::Completed(result)) => {
            match serde_json::to_value(&result) {
                Ok(value) => Response::json(200, &value),
                Err(err) => json_error(500, format!("failed to serialize shell result: {err}")),
            }
        }
        Ok(crate::session::ShellSubmitOutcome::Queued(queued)) => {
            match serde_json::to_value(&queued) {
                Ok(value) => Response::json(202, &value),
                Err(err) => json_error(500, format!("failed to serialize queued shell: {err}")),
            }
        }
        Ok(crate::session::ShellSubmitOutcome::Backgrounded(bg)) => {
            match serde_json::to_value(&bg) {
                Ok(value) => Response::json(202, &value),
                Err(err) => json_error(
                    500,
                    format!("failed to serialize backgrounded shell: {err}"),
                ),
            }
        }
        Err(crate::session::ShellRunError::EmptyCommand) => {
            json_error(400, "command cannot be blank")
        }
        Err(crate::session::ShellRunError::Conflict(reason)) => json_error(409, reason),
        Err(crate::session::ShellRunError::Failed(reason)) => json_error(500, reason),
    }
}

fn handle_post_shell_background(surface: &Surface) -> Response {
    match surface.session.background_active_shell() {
        Ok(job_id) => Response::json(
            200,
            &serde_json::json!({
                "ok": true,
                "job_id": job_id,
            }),
        ),
        Err(reason) => json_error(409, reason),
    }
}

fn handle_post_shell_kill(surface: &Surface, job_id: &str) -> Response {
    match surface.session.kill_background_shell(job_id) {
        Ok(()) => Response::json(200, &serde_json::json!({ "ok": true })),
        Err(reason) => json_error(404, reason),
    }
}

fn context_json(surface: &Surface) -> serde_json::Value {
    let ctx = surface.session.context_snapshot();
    let mcp_tool_count = surface.mcp.tool_specs().len();
    serde_json::json!({
        "input_tokens": ctx.input_tokens,
        "context_window": ctx.context_window,
        "fold_budget": ctx.fold_budget,
        "message_count": ctx.message_count,
        "folded_count": ctx.folded_count,
        "mcp_tool_count": mcp_tool_count,
        "model": ctx.model,
        "effort": ctx.effort,
        "cached_tokens": ctx.cached_tokens,
        "cache_hit_pct": ctx.cache_hit_pct,
        "session_cache_hit_pct": ctx.session_cache_hit_pct,
        "session_input_tokens": ctx.session_input_tokens,
        "session_cached_tokens": ctx.session_cached_tokens,
        "last_ttft_ms": ctx.last_ttft_ms,
        "avg_ttft_ms": ctx.avg_ttft_ms,
        "ttft_samples": ctx.ttft_samples,
    })
}

fn handle_post_clear(surface: &Surface, reload_trigger: Option<&ReloadTrigger>) -> Response {
    if reload_trigger.is_some_and(|t| t.requested.load(Ordering::SeqCst))
        || surface.session.is_reloading()
    {
        return json_error(409, "cannot clear context while reload is in progress");
    }
    match surface.session.clear_context() {
        Ok(seq) => Response::json(
            200,
            &serde_json::json!({
                "cleared": true,
                "seq": seq,
                "context": context_json(surface),
            }),
        ),
        Err(crate::session::ClearContextError::Conflict(reason)) => json_error(409, reason),
        Err(crate::session::ClearContextError::Failed(reason)) => json_error(500, reason),
    }
}

fn health_response(surface: &Surface) -> Response {
    Response::json(
        200,
        &serde_json::json!({
            "surface_id": surface.surface_id,
            "surface_name": surface.surface_name,
            "session_id": surface.session_id,
        }),
    )
}

fn probe_git_branch(root: &Path) -> Option<String> {
    if let Ok(out) = Command::new("git")
        .args(["symbolic-ref", "--short", "-q", "HEAD"])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
    {
        if out.status.success() {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !branch.is_empty() {
                return Some(branch);
            }
        }
    }
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
    {
        if out.status.success() {
            let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !sha.is_empty() {
                return Some(sha);
            }
        }
    }
    None
}

fn probe_git_dirty(root: &Path) -> bool {
    match Command::new("git")
        .args(["status", "--porcelain"])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
    {
        Ok(out) if out.status.success() => !out.stdout.iter().all(|b| b.is_ascii_whitespace()),
        _ => false,
    }
}

fn git_status_cached(surface: &Surface, repository: bool, now: u64) -> GitRepoStatus {
    if !repository {
        if let Ok(mut guard) = surface.open_codes.git_status_cache.lock() {
            *guard = Some(CachedGitStatus {
                repository: false,
                checked_at: now,
                status: GitRepoStatus::default(),
            });
        }
        return GitRepoStatus::default();
    }
    if let Ok(guard) = surface.open_codes.git_status_cache.lock() {
        if let Some(cached) = guard.as_ref() {
            if cached.repository
                && now >= cached.checked_at
                && now - cached.checked_at < GIT_STATUS_CACHE_TTL_SECS
            {
                return cached.status.clone();
            }
        }
    }
    let status = GitRepoStatus {
        branch: probe_git_branch(&surface.root),
        dirty: probe_git_dirty(&surface.root),
    };
    if let Ok(mut guard) = surface.open_codes.git_status_cache.lock() {
        *guard = Some(CachedGitStatus {
            repository: true,
            checked_at: now,
            status: status.clone(),
        });
    }
    status
}

fn is_excluded_workspace_path(path: &str) -> bool {
    path.is_empty()
        || path
            .split('/')
            .any(|segment| segment == ".git" || segment == ".wt")
}

fn git_list_workspace_files(root: &Path) -> Result<Vec<String>, String> {
    let out = Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "ls-files",
            "--cached",
            "--others",
            "--exclude-standard",
            "-z",
        ])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run git ls-files in {}: {e}", root.display()))?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if detail.is_empty() {
            return Err(format!(
                "git ls-files failed in {} with status {}",
                root.display(),
                out.status
            ));
        }
        return Err(format!(
            "git ls-files failed in {}: {detail}",
            root.display()
        ));
    }
    let mut files = Vec::new();
    for entry in out.stdout.split(|&b| b == 0) {
        if entry.is_empty() {
            continue;
        }
        let path = String::from_utf8_lossy(entry).replace('\\', "/");
        if is_excluded_workspace_path(&path) {
            continue;
        }
        files.push(path);
    }
    files.sort();
    files.dedup();
    Ok(files)
}

fn walk_workspace_files(root: &Path) -> Vec<String> {
    let mut walk = ignore::WalkBuilder::new(root);
    walk.require_git(false);
    walk.parents(false);
    walk.hidden(false);
    walk.sort_by_file_path(|a, b| a.cmp(b));
    walk.filter_entry(|entry| {
        if entry.depth() == 0 {
            return true;
        }
        if let Some(name) = entry.file_name().to_str() {
            if name == ".git" {
                return false;
            }
            if entry.file_type().is_some_and(|t| t.is_dir())
                && FILES_WALK_EXCLUDED_DIRS.contains(&name)
            {
                return false;
            }
        }
        true
    });

    let mut files = Vec::new();
    for entry in walk.build() {
        let Ok(entry) = entry else { continue };
        if !entry.file_type().is_some_and(|t| t.is_file()) {
            continue;
        }
        let Ok(rel) = entry.path().strip_prefix(root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if is_excluded_workspace_path(&rel_str) {
            continue;
        }
        files.push(rel_str);
        if files.len() >= FILES_WALK_MAX_PATHS {
            break;
        }
    }
    files.sort();
    files.dedup();
    files
}

fn workspace_files_cached(surface: &Surface, now: u64) -> Result<Arc<Vec<String>>, String> {
    if let Ok(guard) = surface.open_codes.files_cache.lock() {
        if let Some(cached) = guard.as_ref() {
            if now >= cached.checked_at && now - cached.checked_at < FILES_CACHE_TTL_SECS {
                return Ok(Arc::clone(&cached.files));
            }
        }
    }
    let files = if surface.is_repository_cached()? {
        git_list_workspace_files(&surface.root)?
    } else {
        walk_workspace_files(&surface.root)
    };
    let arc = Arc::new(files);
    if let Ok(mut guard) = surface.open_codes.files_cache.lock() {
        *guard = Some(CachedWorkspaceFiles {
            checked_at: now,
            files: Arc::clone(&arc),
        });
    }
    Ok(arc)
}

fn is_subsequence(needle: &str, haystack: &str) -> bool {
    let mut hay = haystack.chars();
    for nc in needle.chars() {
        if !hay.any(|hc| hc == nc) {
            return false;
        }
    }
    true
}

fn file_match_rank(path: &str, q_lower: &str) -> Option<u8> {
    let basename = path.rsplit('/').next().unwrap_or(path);
    let base_lower = basename.to_lowercase();
    if base_lower == q_lower {
        return Some(0);
    }
    if base_lower.starts_with(q_lower) {
        return Some(1);
    }
    if base_lower.contains(q_lower) {
        return Some(2);
    }
    let path_lower = path.to_lowercase();
    if path_lower.contains(q_lower) {
        return Some(3);
    }
    if is_subsequence(q_lower, &path_lower) {
        return Some(4);
    }
    None
}

fn filter_and_rank_files(all_files: &[String], query: &str, limit: usize) -> (Vec<String>, usize) {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        let total = all_files.len();
        let files = all_files.iter().take(limit).cloned().collect();
        return (files, total);
    }
    let q_lower = trimmed.to_lowercase();
    let mut ranked: Vec<(u8, usize, &str)> = all_files
        .iter()
        .filter_map(|path| {
            file_match_rank(path, &q_lower).map(|tier| (tier, path.len(), path.as_str()))
        })
        .collect();
    let total = ranked.len();
    ranked.sort_unstable_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    let files = ranked
        .into_iter()
        .take(limit)
        .map(|(_, _, path)| path.to_string())
        .collect();
    (files, total)
}

fn handle_files(surface: &Surface, req: &Request, now: u64) -> Response {
    let limit = match req.query_value("limit") {
        None | Some("") => FILES_DEFAULT_LIMIT,
        Some(raw) => match raw.parse::<usize>() {
            Ok(v) => v.clamp(FILES_MIN_LIMIT, FILES_MAX_LIMIT),
            Err(_) => {
                return json_error(
                    400,
                    format!("query parameter limit must be a non-negative integer, got '{raw}'"),
                );
            }
        },
    };
    let query = req.query_value("q").unwrap_or("");
    let all_files = match workspace_files_cached(surface, now) {
        Ok(files) => files,
        Err(err) => return json_error(500, err),
    };
    let (files, total) = filter_and_rank_files(&all_files, query, limit);
    Response::json(
        200,
        &serde_json::json!({
            "files": files,
            "total": total,
        }),
    )
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FolderCompleteResponse {
    matches: Vec<String>,
    common_prefix: Option<String>,
}

fn empty_folder_complete() -> FolderCompleteResponse {
    FolderCompleteResponse {
        matches: Vec::new(),
        common_prefix: None,
    }
}

fn is_protected_dir_name(name: &str) -> bool {
    PROTECTED_CREDENTIAL_DIR_NAMES
        .iter()
        .any(|denied| name.eq_ignore_ascii_case(denied))
}

fn path_has_protected_dir_name(path: &Path) -> bool {
    path.components().any(|comp| match comp {
        std::path::Component::Normal(part) => part.to_str().is_some_and(is_protected_dir_name),
        _ => false,
    })
}

fn collect_denied_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let Some(home_dir) = home.filter(|p| !p.as_os_str().is_empty()) else {
        return Vec::new();
    };
    let mut denied = Vec::new();
    for path in blyte_agent::sandbox::read_denied(home_dir) {
        if let Ok(canon) = std::fs::canonicalize(&path) {
            if canon != path {
                denied.push(canon);
            }
        }
        denied.push(path);
    }
    if let Ok(home_canon) = std::fs::canonicalize(home_dir) {
        if home_canon != home_dir {
            for path in blyte_agent::sandbox::read_denied(&home_canon) {
                if !denied.contains(&path) {
                    denied.push(path);
                }
            }
        }
    }
    denied
}

fn is_protected_completion_path(path: &Path, denied_paths: &[PathBuf]) -> bool {
    if path_has_protected_dir_name(path) {
        return true;
    }
    if denied_paths.iter().any(|denied| path.starts_with(denied)) {
        return true;
    }
    if let Ok(canon) = std::fs::canonicalize(path) {
        if path_has_protected_dir_name(&canon) {
            return true;
        }
        if denied_paths.iter().any(|denied| canon.starts_with(denied)) {
            return true;
        }
    }
    false
}

fn longest_common_prefix(paths: &[String]) -> Option<String> {
    let first = paths.first()?;
    let mut prefix_len = first.len();
    for path in &paths[1..] {
        prefix_len = first[..prefix_len]
            .char_indices()
            .zip(path.chars())
            .take_while(|((_, a), b)| a == b)
            .last()
            .map(|((idx, ch), _)| idx + ch.len_utf8())
            .unwrap_or(0);
        if prefix_len == 0 {
            break;
        }
    }
    Some(first[..prefix_len].to_string())
}

fn split_folder_completion_prefix<'a>(
    prefix: &'a str,
    home: Option<&Path>,
) -> Option<(PathBuf, &'a str, String)> {
    if prefix.is_empty() || prefix.contains('\0') {
        return None;
    }
    if let Some(rest) = prefix.strip_prefix("~/") {
        let home_dir = home.filter(|p| !p.as_os_str().is_empty())?;
        if rest.is_empty() {
            return Some((home_dir.to_path_buf(), "", "~/".to_string()));
        }
        if let Some(rel_parent) = rest.strip_suffix('/') {
            let trimmed = rel_parent.trim_start_matches('/');
            let parent_dir = if trimmed.is_empty() {
                home_dir.to_path_buf()
            } else {
                home_dir.join(trimmed)
            };
            return Some((parent_dir, "", prefix.to_string()));
        }
        return match rest.rfind('/') {
            Some(idx) => {
                let rel_parent = &rest[..idx];
                let name_prefix = &rest[idx + 1..];
                let trimmed = rel_parent.trim_start_matches('/');
                let parent_dir = if trimmed.is_empty() {
                    home_dir.to_path_buf()
                } else {
                    home_dir.join(trimmed)
                };
                Some((parent_dir, name_prefix, format!("~/{rel_parent}/")))
            }
            None => Some((home_dir.to_path_buf(), rest, "~/".to_string())),
        };
    }
    if !prefix.starts_with('/') {
        return None;
    }
    if prefix == "/" {
        return Some((PathBuf::from("/"), "", "/".to_string()));
    }
    if let Some(parent_str) = prefix.strip_suffix('/') {
        let parent_dir = if parent_str.is_empty() {
            PathBuf::from("/")
        } else {
            PathBuf::from(parent_str)
        };
        return Some((parent_dir, "", prefix.to_string()));
    }
    let idx = prefix.rfind('/')?;
    let name_prefix = &prefix[idx + 1..];
    if idx == 0 {
        Some((PathBuf::from("/"), name_prefix, "/".to_string()))
    } else {
        let parent_str = &prefix[..idx];
        Some((
            PathBuf::from(parent_str),
            name_prefix,
            format!("{parent_str}/"),
        ))
    }
}

fn complete_folders_with_home(prefix: &str, home: Option<&Path>) -> FolderCompleteResponse {
    if prefix == "~" {
        let Some(home_dir) = home.filter(|p| !p.as_os_str().is_empty()) else {
            return empty_folder_complete();
        };
        if std::fs::metadata(home_dir).is_ok_and(|meta| meta.is_dir()) {
            return FolderCompleteResponse {
                matches: vec!["~/".to_string()],
                common_prefix: Some("~/".to_string()),
            };
        }
        return empty_folder_complete();
    }
    let Some((parent_dir, name_prefix, display_parent)) =
        split_folder_completion_prefix(prefix, home)
    else {
        return empty_folder_complete();
    };
    let denied_paths = collect_denied_paths(home);
    if is_protected_completion_path(&parent_dir, &denied_paths) {
        return empty_folder_complete();
    }
    let Ok(entries) = std::fs::read_dir(&parent_dir) else {
        return empty_folder_complete();
    };
    let include_dotfiles = name_prefix.starts_with('.');
    let name_prefix_lower = name_prefix.to_lowercase();
    let mut candidates: Vec<String> = Vec::new();
    for entry_res in entries {
        let Ok(entry) = entry_res else {
            continue;
        };
        let file_name = entry.file_name();
        let Some(name) = file_name.to_str() else {
            continue;
        };
        if name.starts_with('.') && !include_dotfiles {
            continue;
        }
        if is_protected_dir_name(name) {
            continue;
        }
        if !name_prefix.is_empty() && !name.to_lowercase().starts_with(&name_prefix_lower) {
            continue;
        }
        let entry_path = entry.path();
        if !std::fs::metadata(&entry_path).is_ok_and(|meta| meta.is_dir()) {
            continue;
        }
        if is_protected_completion_path(&entry_path, &denied_paths) {
            continue;
        }
        candidates.push(name.to_string());
    }

    let mut matched: Vec<String> = if cfg!(target_os = "macos") || name_prefix.is_empty() {
        candidates
    } else {
        let exact: Vec<String> = candidates
            .iter()
            .filter(|name| name.starts_with(name_prefix))
            .cloned()
            .collect();
        if !exact.is_empty() {
            exact
        } else {
            candidates
        }
    };

    matched.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });

    let mut full_paths: Vec<String> = matched
        .into_iter()
        .map(|name| format!("{display_parent}{name}/"))
        .collect();
    let common_prefix = longest_common_prefix(&full_paths);
    full_paths.truncate(FOLDER_COMPLETE_MAX_MATCHES);

    FolderCompleteResponse {
        matches: full_paths,
        common_prefix,
    }
}

fn handle_folders_complete(req: &Request) -> Response {
    let prefix = req.query_value("prefix").unwrap_or("");
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let result = complete_folders_with_home(prefix, home.as_deref());
    Response::json(
        200,
        &serde_json::json!({
            "matches": result.matches,
            "common_prefix": result.common_prefix,
        }),
    )
}

#[derive(Serialize)]
struct GitChangeEntry {
    path: String,
    status: &'static str,
    staged: bool,
    insertions: u64,
    deletions: u64,
}

fn classify_porcelain_status(x: char, y: char) -> (&'static str, bool) {
    if x == '?' && y == '?' {
        return ("?", false);
    }
    let staged = x != ' ' && x != '?' && x != '!';
    let status = if y == 'D' || (x == 'D' && y == ' ') {
        "D"
    } else if x == 'R' || y == 'R' {
        "R"
    } else if x == 'A' || x == 'C' || y == 'A' {
        "A"
    } else {
        "M"
    };
    (status, staged)
}

fn parse_git_numstat_z(stdout: &[u8]) -> Result<HashMap<String, (u64, u64)>, String> {
    let mut stats = HashMap::new();
    let mut parts = stdout.split(|&b| b == 0);
    while let Some(raw) = parts.next() {
        if raw.is_empty() {
            continue;
        }
        let entry = String::from_utf8_lossy(raw);
        let mut fields = entry.splitn(3, '\t');
        let Some(ins_str) = fields.next() else {
            continue;
        };
        let Some(del_str) = fields.next() else {
            continue;
        };
        let Some(path_field) = fields.next() else {
            continue;
        };
        let path = if path_field.is_empty() {
            let _old_path = parts.next();
            let Some(new_raw) = parts.next() else {
                break;
            };
            String::from_utf8_lossy(new_raw).replace('\\', "/")
        } else {
            path_field.replace('\\', "/")
        };
        let path_label = if path.is_empty() {
            "<empty path>"
        } else {
            &path
        };
        let (ins, del) = match (ins_str, del_str) {
            ("-", "-") => (0, 0),
            _ => {
                let ins = ins_str.parse::<u64>().map_err(|e| {
                    format!(
                        "invalid git diff --numstat insertions count {ins_str:?} for {path_label}: {e}"
                    )
                })?;
                let del = del_str.parse::<u64>().map_err(|e| {
                    format!(
                        "invalid git diff --numstat deletions count {del_str:?} for {path_label}: {e}"
                    )
                })?;
                (ins, del)
            }
        };
        if !path.is_empty() {
            stats.insert(path, (ins, del));
        }
    }
    Ok(stats)
}

fn git_numstat_map(root: &Path) -> Result<HashMap<String, (u64, u64)>, String> {
    let out = Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--numstat",
            "-z",
            "HEAD",
        ])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
        .map_err(|e| {
            format!(
                "failed to run git diff --numstat in {}: {e}",
                root.display()
            )
        })?;
    if out.status.success() {
        return parse_git_numstat_z(&out.stdout);
    }
    let cached = Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--numstat",
            "-z",
            "--cached",
        ])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
        .map_err(|e| {
            format!(
                "failed to run git diff --numstat --cached in {}: {e}",
                root.display()
            )
        })?;
    if cached.status.success() {
        return parse_git_numstat_z(&cached.stdout);
    }
    Ok(HashMap::new())
}

fn trim_incomplete_utf8_tail(bytes: &[u8]) -> &[u8] {
    if bytes.is_empty() {
        return bytes;
    }
    let mut start = bytes.len() - 1;
    let floor = bytes.len().saturating_sub(4);
    while start > floor && (bytes[start] & 0xC0) == 0x80 {
        start -= 1;
    }
    match std::str::from_utf8(&bytes[start..]) {
        Err(err) if err.error_len().is_none() => &bytes[..start],
        _ => bytes,
    }
}

fn read_safe_untracked_bytes(
    root: &Path,
    rel_path: &str,
    max_bytes: usize,
) -> Result<Option<(Vec<u8>, bool)>, String> {
    let Ok(canon_root) = std::fs::canonicalize(root) else {
        return Ok(None);
    };
    let candidate = root.join(rel_path);
    let canon_file = match std::fs::canonicalize(&candidate) {
        Ok(p) => p,
        Err(_) => return Ok(None),
    };
    if !canon_file.starts_with(&canon_root) {
        return Err("path resolves outside repository root".to_string());
    }
    let Ok(meta) = std::fs::metadata(&canon_file) else {
        return Ok(None);
    };
    if !meta.is_file() {
        return Ok(None);
    }
    let Ok(file) = std::fs::File::open(&canon_file) else {
        return Ok(None);
    };
    let mut buf = Vec::new();
    if file
        .take((max_bytes + 1) as u64)
        .read_to_end(&mut buf)
        .is_err()
    {
        return Ok(None);
    }
    let truncated = buf.len() > max_bytes;
    if truncated {
        buf.truncate(max_bytes);
    }
    Ok(Some((buf, truncated)))
}

fn count_untracked_file_lines(root: &Path, rel_path: &str) -> u64 {
    let Ok(Some((buf, truncated))) =
        read_safe_untracked_bytes(root, rel_path, GIT_DIFF_UNTRACKED_MAX_BYTES)
    else {
        return 0;
    };
    if buf.is_empty() || buf.contains(&0) {
        return 0;
    }
    let slice = if truncated {
        trim_incomplete_utf8_tail(&buf)
    } else {
        buf.as_slice()
    };
    let text = String::from_utf8_lossy(slice);
    text.lines().count() as u64
}

fn handle_git_changes(surface: &Surface) -> Response {
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    if !is_repo {
        return Response::json(
            200,
            &serde_json::json!({
                "is_git": false,
                "branch": serde_json::Value::Null,
                "files": [],
                "truncated": false,
            }),
        );
    }
    let out = match Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-uall",
            "-z",
        ])
        .env("LC_ALL", "C")
        .current_dir(&surface.root)
        .output()
    {
        Ok(out) => out,
        Err(e) => {
            return json_error(
                500,
                format!(
                    "failed to run git status in {}: {e}",
                    surface.root.display()
                ),
            );
        }
    };
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let msg = if detail.is_empty() {
            format!(
                "git status failed in {} with status {}",
                surface.root.display(),
                out.status
            )
        } else {
            format!("git status failed in {}: {detail}", surface.root.display())
        };
        return json_error(500, msg);
    }

    let mut raw_entries: Vec<(String, &'static str, bool)> = Vec::new();
    let mut truncated = false;
    let mut parts = out.stdout.split(|&b| b == 0);
    while let Some(raw) = parts.next() {
        if raw.len() < 4 || raw[2] != b' ' {
            continue;
        }
        let x = raw[0] as char;
        let y = raw[1] as char;
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            let _orig_path = parts.next();
        }
        if x == '!' && y == '!' {
            continue;
        }
        let path = String::from_utf8_lossy(&raw[3..]).replace('\\', "/");
        if path.is_empty() {
            continue;
        }
        let is_untracked = x == '?' && y == '?';
        if is_untracked && is_excluded_workspace_path(&path) {
            continue;
        }
        if raw_entries.len() >= GIT_CHANGES_MAX_FILES {
            truncated = true;
            break;
        }
        let (status, staged) = classify_porcelain_status(x, y);
        raw_entries.push((path, status, staged));
    }

    let has_tracked = raw_entries.iter().any(|(_, status, _)| *status != "?");
    let numstat = if has_tracked {
        match git_numstat_map(&surface.root) {
            Ok(map) => map,
            Err(e) => return json_error(500, e),
        }
    } else {
        HashMap::new()
    };

    let files: Vec<GitChangeEntry> = raw_entries
        .into_iter()
        .map(|(path, status, staged)| {
            let (insertions, deletions) = if status == "?" {
                (count_untracked_file_lines(&surface.root, &path), 0)
            } else {
                numstat.get(&path).copied().unwrap_or((0, 0))
            };
            GitChangeEntry {
                path,
                status,
                staged,
                insertions,
                deletions,
            }
        })
        .collect();

    let branch = probe_git_branch(&surface.root);
    Response::json(
        200,
        &serde_json::json!({
            "is_git": true,
            "branch": branch,
            "files": files,
            "truncated": truncated,
        }),
    )
}

fn validate_git_diff_path(raw: Option<&str>) -> Result<&str, Response> {
    let Some(path) = raw else {
        return Err(json_error(400, "missing required query parameter: path"));
    };
    if path.is_empty() {
        return Err(json_error(400, "query parameter path must not be empty"));
    }
    if path.contains('\0') {
        return Err(json_error(
            400,
            "query parameter path must not contain NUL bytes",
        ));
    }
    if path.starts_with('/') || path.starts_with('\\') {
        return Err(json_error(400, "query parameter path must be relative"));
    }
    if path.split(['/', '\\']).any(|seg| seg == "..") {
        return Err(json_error(
            400,
            "query parameter path must not contain '..' components",
        ));
    }
    let parsed = Path::new(path);
    if parsed.is_absolute()
        || parsed.components().any(|comp| {
            matches!(
                comp,
                std::path::Component::ParentDir
                    | std::path::Component::RootDir
                    | std::path::Component::Prefix(_)
            )
        })
    {
        return Err(json_error(
            400,
            "query parameter path must be a safe relative path",
        ));
    }
    Ok(path)
}

fn is_untracked_git_path(root: &Path, rel_path: &str) -> bool {
    if is_excluded_workspace_path(rel_path) {
        return false;
    }
    let Ok(out) = Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "status",
            "--porcelain=v1",
            "-uall",
            "-z",
            "--",
            rel_path,
        ])
        .env("LC_ALL", "C")
        .current_dir(root)
        .output()
    else {
        return false;
    };
    if !out.status.success() {
        return false;
    }
    let mut parts = out.stdout.split(|&b| b == 0);
    while let Some(raw) = parts.next() {
        if raw.len() < 4 || raw[2] != b' ' {
            continue;
        }
        let x = raw[0] as char;
        let y = raw[1] as char;
        if x == 'R' || x == 'C' || y == 'R' || y == 'C' {
            let _orig = parts.next();
        }
        if x == '?' && y == '?' {
            let entry_path = String::from_utf8_lossy(&raw[3..]).replace('\\', "/");
            if entry_path == rel_path {
                return true;
            }
        }
    }
    false
}

fn format_untracked_file_diff(root: &Path, rel_path: &str) -> Result<(String, bool), Response> {
    let bytes_opt = read_safe_untracked_bytes(root, rel_path, GIT_DIFF_UNTRACKED_MAX_BYTES)
        .map_err(|msg| json_error(400, msg))?;
    let Some((buf, file_truncated)) = bytes_opt else {
        return Ok((String::new(), false));
    };
    if buf.contains(&0) {
        return Ok((
            format!("--- /dev/null\n+++ b/{rel_path}\nBinary file {rel_path} differs\n"),
            false,
        ));
    }
    let slice = if file_truncated {
        trim_incomplete_utf8_tail(&buf)
    } else {
        buf.as_slice()
    };
    let text = String::from_utf8_lossy(slice);
    let lines: Vec<&str> = text.lines().collect();
    let mut out = format!("--- /dev/null\n+++ b/{rel_path}\n");
    if !lines.is_empty() {
        out.push_str(&format!("@@ -0,0 +1,{} @@\n", lines.len()));
        for line in lines {
            out.push('+');
            out.push_str(line);
            out.push('\n');
        }
    }
    Ok((out, file_truncated))
}

fn floor_utf8_boundary(s: &str, max_bytes: usize) -> usize {
    if s.len() <= max_bytes {
        return s.len();
    }
    let mut idx = max_bytes;
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn redact_git_diff_text(surface: &Surface, raw: &str) -> String {
    let mut text = surface.mcp.redact_text(raw, &surface.root);
    if !surface.token.is_empty() {
        text = text.replace(&surface.token, "[redacted]");
    }
    if !surface.message_credential.is_empty() {
        text = text.replace(&surface.message_credential, "[redacted]");
    }
    text
}

fn redact_and_cap_git_diff(
    surface: &Surface,
    raw: &str,
    already_truncated: bool,
) -> (String, bool) {
    let mut truncated = already_truncated;
    let max_input = GIT_DIFF_MAX_BYTES + GIT_DIFF_REDACT_LOOKAHEAD_BYTES;
    let redact_input = if raw.len() > max_input {
        truncated = true;
        &raw[..floor_utf8_boundary(raw, max_input)]
    } else {
        raw
    };
    let mut redacted = redact_git_diff_text(surface, redact_input);
    if redacted.len() > GIT_DIFF_MAX_BYTES {
        truncated = true;
        let cut = floor_utf8_boundary(&redacted, GIT_DIFF_MAX_BYTES);
        redacted.truncate(cut);
    }
    (redacted, truncated)
}

fn handle_git_diff(surface: &Surface, req: &Request) -> Response {
    let rel_path = match validate_git_diff_path(req.query_value("path")) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    if !is_repo {
        return Response::json(
            200,
            &serde_json::json!({
                "path": rel_path,
                "diff": "",
                "truncated": false,
            }),
        );
    }

    let diff_out = match Command::new("git")
        .args([
            "-c",
            "core.quotePath=false",
            "diff",
            "--no-color",
            "HEAD",
            "--",
            rel_path,
        ])
        .env("LC_ALL", "C")
        .current_dir(&surface.root)
        .output()
    {
        Ok(out) if out.status.success() => out.stdout,
        Ok(_) => match Command::new("git")
            .args([
                "-c",
                "core.quotePath=false",
                "diff",
                "--no-color",
                "--cached",
                "--",
                rel_path,
            ])
            .env("LC_ALL", "C")
            .current_dir(&surface.root)
            .output()
        {
            Ok(cached) if cached.status.success() => cached.stdout,
            Ok(cached) => {
                let detail = String::from_utf8_lossy(&cached.stderr).trim().to_string();
                let msg = if detail.is_empty() {
                    format!(
                        "git diff failed in {} with status {}",
                        surface.root.display(),
                        cached.status
                    )
                } else {
                    format!("git diff failed in {}: {detail}", surface.root.display())
                };
                return json_error(500, msg);
            }
            Err(e) => {
                return json_error(
                    500,
                    format!("failed to run git diff in {}: {e}", surface.root.display()),
                );
            }
        },
        Err(e) => {
            return json_error(
                500,
                format!("failed to run git diff in {}: {e}", surface.root.display()),
            );
        }
    };

    let (raw_diff, pre_truncated) = if !diff_out.is_empty() {
        let max_raw = GIT_DIFF_MAX_BYTES + GIT_DIFF_REDACT_LOOKAHEAD_BYTES;
        if diff_out.len() > max_raw {
            let trimmed = trim_incomplete_utf8_tail(&diff_out[..max_raw]);
            (String::from_utf8_lossy(trimmed).into_owned(), true)
        } else {
            (String::from_utf8_lossy(&diff_out).into_owned(), false)
        }
    } else if is_untracked_git_path(&surface.root, rel_path) {
        match format_untracked_file_diff(&surface.root, rel_path) {
            Ok(pair) => pair,
            Err(resp) => return resp,
        }
    } else {
        (String::new(), false)
    };

    let (diff, truncated) = if raw_diff.is_empty() {
        (String::new(), pre_truncated)
    } else {
        redact_and_cap_git_diff(surface, &raw_diff, pre_truncated)
    };

    Response::json(
        200,
        &serde_json::json!({
            "path": rel_path,
            "diff": diff,
            "truncated": truncated,
        }),
    )
}

fn session_response(surface: &Surface, now: u64) -> Response {
    let info = surface.session.info();
    let repository = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let git_status = git_status_cached(surface, repository, now);
    let stale = match surface.runtime.is_stale() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let streaming_draft = match surface.session.streaming_draft() {
        Ok(draft) => draft.map(|draft| {
            serde_json::json!({
                "turn_id": draft.turn_id,
                "text": draft.text,
                "active_tool": draft.active_tool,
            })
        }),
        Err(err) => return json_error(500, err),
    };
    let streaming_shell = match surface.session.streaming_shell() {
        Ok(shell) => shell,
        Err(err) => return json_error(500, err),
    };
    let background_shells = match surface.session.background_shells() {
        Ok(shells) => shells,
        Err(err) => return json_error(500, err),
    };
    let web_enabled = match surface.session.web_enabled() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let browser_enabled = match surface.session.browser_enabled() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let summary_updated_at = match surface.session.summary_updated_at() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let peer_links = surface.session.peer_links(
        now,
        Some(surface.surface_id.as_str()),
        Some(surface.surface_name.as_str()),
    );
    let permission_mode = surface.session.permission_mode();
    Response::json(
        200,
        &serde_json::json!({
            "session_id": surface.session_id,
            "surface_id": surface.surface_id,
            "surface_name": surface.surface_name,
            "repo": surface.repo,
            "repository": repository,
            "git_branch": git_status.branch,
            "git_dirty": git_status.dirty,
            "started_at": surface.started_at,
            "version": surface.runtime.version,
            "boot_id": surface.runtime.boot_id,
            "stale": stale,
            "model": info.model,
            "effort": info.effort,
            "effort_supported": info.effort_supported,
            "busy": info.busy,
            "queued": info.queued,
            "last_seq": info.last_seq,
            "state": info.state,
            "web_enabled": web_enabled,
            "browser_enabled": browser_enabled,
            "permission_mode": permission_mode,
            "yolo": permission_mode == crate::config::PermissionMode::Auto,
            "summary_updated_at": summary_updated_at,
            "peer_links": peer_links,
            "context": context_json(surface),
            "streaming_draft": streaming_draft,
            "streaming_shell": streaming_shell,
            "background_shells": background_shells,
        }),
    )
}

fn handle_get_session_summary(surface: &Surface) -> Response {
    match surface.session.summary() {
        Ok(summary) => match serde_json::to_value(&summary) {
            Ok(value) => Response::json(200, &value),
            Err(err) => json_error(500, format!("failed to serialise surface summary: {err}")),
        },
        Err(err) => json_error(500, err),
    }
}

fn handle_post_session_summary_refresh(
    surface: &Surface,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    if reload_trigger.is_some_and(|t| t.requested.load(Ordering::SeqCst))
        || surface.session.is_reloading()
    {
        return json_error(409, crate::session::RELOAD_IN_PROGRESS_ERR);
    }
    match surface.session.request_summary_refresh() {
        Ok(_) => Response::json(202, &serde_json::json!({ "queued": true })),
        Err(crate::session::SummaryRefreshError::Conflict(reason)) => json_error(409, reason),
        Err(crate::session::SummaryRefreshError::Failed(reason)) => json_error(500, reason),
    }
}

fn format_sse_frame<T: serde::Serialize>(event_name: &str, data: &T) -> Result<String, String> {
    let payload = serde_json::to_string(data)
        .map_err(|err| format!("failed to serialize SSE '{event_name}' frame payload: {err}"))?;
    Ok(format!("event: {event_name}\ndata: {payload}\n\n"))
}

fn format_stream_event(event: &StreamEvent) -> Result<String, String> {
    match event {
        StreamEvent::TurnStart { turn_id } => {
            format_sse_frame("turn_start", &serde_json::json!({ "turn_id": turn_id }))
        }
        StreamEvent::TextDelta {
            turn_id,
            delta,
            text,
        } => format_sse_frame(
            "text_delta",
            &serde_json::json!({
                "turn_id": turn_id,
                "delta": delta,
                "text": text,
            }),
        ),
        StreamEvent::ToolStart { turn_id, tool } => format_sse_frame(
            "tool_start",
            &serde_json::json!({
                "turn_id": turn_id,
                "tool": tool,
            }),
        ),
        StreamEvent::TurnEnd { turn_id } => {
            format_sse_frame("turn_end", &serde_json::json!({ "turn_id": turn_id }))
        }
        StreamEvent::ShellStart {
            id,
            job_id,
            command,
            quiet,
        } => format_sse_frame(
            "shell_start",
            &serde_json::json!({
                "id": id,
                "job_id": job_id,
                "command": command,
                "quiet": quiet,
            }),
        ),
        StreamEvent::ShellDelta { id, job_id, chunk } => format_sse_frame(
            "shell_delta",
            &serde_json::json!({
                "id": id,
                "job_id": job_id,
                "chunk": chunk,
            }),
        ),
        StreamEvent::ShellBackgrounded {
            id,
            job_id,
            command,
            quiet,
        } => format_sse_frame(
            "shell_backgrounded",
            &serde_json::json!({
                "id": id,
                "job_id": job_id,
                "command": command,
                "quiet": quiet,
            }),
        ),
        StreamEvent::ShellEnd {
            id,
            job_id,
            exit_code,
        } => format_sse_frame(
            "shell_end",
            &serde_json::json!({
                "id": id,
                "job_id": job_id,
                "exit_code": exit_code,
            }),
        ),
        StreamEvent::SummaryUpdated { updated_at } => format_sse_frame(
            "summary_updated",
            &serde_json::json!({ "updated_at": updated_at }),
        ),
        StreamEvent::PeerLinksUpdated => {
            format_sse_frame("peer_links_updated", &serde_json::json!({}))
        }
    }
}

fn format_snapshot_frames(snapshot: &StreamSnapshot) -> Result<String, String> {
    let mut out = String::new();
    if let Some(draft) = snapshot.draft.as_ref() {
        out.push_str(&format_sse_frame(
            "turn_start",
            &serde_json::json!({ "turn_id": draft.turn_id }),
        )?);
        if !draft.text.is_empty() {
            out.push_str(&format_sse_frame(
                "text_delta",
                &serde_json::json!({
                    "turn_id": draft.turn_id,
                    "delta": draft.text,
                    "text": draft.text,
                }),
            )?);
        }
        if let Some(tool) = draft
            .active_tool
            .as_deref()
            .filter(|t| !t.trim().is_empty())
        {
            out.push_str(&format_sse_frame(
                "tool_start",
                &serde_json::json!({
                    "turn_id": draft.turn_id,
                    "tool": tool,
                }),
            )?);
        }
    }
    if let Some(shell) = snapshot.shell.as_ref() {
        out.push_str(&format_sse_frame(
            "shell_start",
            &serde_json::json!({
                "id": shell.id,
                "job_id": shell.job_id,
                "command": shell.command,
                "quiet": shell.quiet,
            }),
        )?);
        if !shell.output.is_empty() {
            out.push_str(&format_sse_frame(
                "shell_delta",
                &serde_json::json!({
                    "id": shell.id,
                    "job_id": shell.job_id,
                    "chunk": shell.output,
                }),
            )?);
        }
    }
    for shell in &snapshot.background_shells {
        out.push_str(&format_sse_frame(
            "shell_backgrounded",
            &serde_json::json!({
                "id": shell.id,
                "job_id": shell.job_id,
                "command": shell.command,
                "quiet": shell.quiet,
            }),
        )?);
        if !shell.output.is_empty() {
            out.push_str(&format_sse_frame(
                "shell_delta",
                &serde_json::json!({
                    "id": shell.id,
                    "job_id": shell.job_id,
                    "chunk": shell.output,
                }),
            )?);
        }
    }
    Ok(out)
}

fn write_sse_chunk(stream: &mut TcpStream, bytes: &[u8]) -> bool {
    stream.write_all(bytes).is_ok() && stream.flush().is_ok()
}

fn drive_session_sse(
    stream: &mut TcpStream,
    stopping: &AtomicBool,
    initial: String,
    sub: StreamSubscription,
) -> Result<(), String> {
    if !initial.is_empty() && !write_sse_chunk(stream, initial.as_bytes()) {
        return Ok(());
    }
    let mut last_write = Instant::now();
    loop {
        if stopping.load(Ordering::Acquire) || crate::http::is_peer_closed(stream) {
            return Ok(());
        }
        match sub.recv_timeout(SSE_POLL_SLICE) {
            Ok(event) => {
                let frame = format_stream_event(&event)?;
                if !write_sse_chunk(stream, frame.as_bytes()) {
                    return Ok(());
                }
                last_write = Instant::now();
            }
            Err(RecvTimeoutError::Timeout) => {
                if last_write.elapsed() >= SSE_KEEPALIVE_INTERVAL {
                    if !write_sse_chunk(stream, b": ping\n\n") {
                        return Ok(());
                    }
                    last_write = Instant::now();
                }
            }
            Err(RecvTimeoutError::Disconnected) => return Ok(()),
        }
    }
}

fn handle_session_stream_buffered(surface: &Surface) -> Response {
    let draft = match surface.session.streaming_draft() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let shell = match surface.session.streaming_shell() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let background_shells = match surface.session.background_shells() {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    let snapshot = StreamSnapshot {
        draft,
        shell,
        background_shells,
    };
    let body = match format_snapshot_frames(&snapshot) {
        Ok(v) => v,
        Err(err) => return json_error(500, err),
    };
    Response {
        status: 200,
        content_type: "text/event-stream",
        body: body.into_bytes(),
        headers: Vec::new(),
    }
}

fn handle_session_stream_sse(surface: &Surface) -> HandledResponse {
    let (snapshot, sub) = match surface.session.subscribe_stream_snapshot() {
        Ok(v) => v,
        Err(err) => return HandledResponse::Buffered(json_error(500, err)),
    };
    let initial = match format_snapshot_frames(&snapshot) {
        Ok(v) => v,
        Err(err) => return HandledResponse::Buffered(json_error(500, err)),
    };
    HandledResponse::Sse(Box::new(move |stream, stopping| {
        if let Err(err) = drive_session_sse(stream, stopping, initial, sub) {
            eprintln!("blyte: session SSE stream failed: {err}");
        }
    }))
}

fn handle_events(surface: &Surface, req: &Request) -> Response {
    let tail_param = req.query_value("tail");
    let before_param = req.query_value("before");
    if tail_param.is_some() && before_param.is_some() {
        return json_error(400, "query parameters tail and before cannot be combined");
    }
    if let Some(tail_raw) = tail_param {
        let parsed = match tail_raw.parse::<usize>() {
            Ok(v) => v,
            Err(_) => {
                return json_error(
                    400,
                    format!(
                        "query parameter tail must be a non-negative integer, got '{tail_raw}'"
                    ),
                );
            }
        };
        let limit = parsed.clamp(EVENTS_PAGE_MIN_LIMIT, EVENTS_PAGE_MAX_LIMIT);
        let (entries, has_more, last_seq) = surface.session.entries_tail(limit);
        let oldest_seq = entries.first().map(|e| e.seq);
        return Response::json(
            200,
            &serde_json::json!({
                "entries": entries,
                "last_seq": last_seq,
                "has_more": has_more,
                "oldest_seq": oldest_seq,
            }),
        );
    }
    if let Some(before_raw) = before_param {
        let before_seq = match before_raw.parse::<u64>() {
            Ok(v) => v,
            Err(_) => {
                return json_error(
                    400,
                    format!(
                        "query parameter before must be a non-negative integer, got '{before_raw}'"
                    ),
                );
            }
        };
        let limit = match req.query_value("limit") {
            None => EVENTS_PAGE_DEFAULT_LIMIT,
            Some(raw) => match raw.parse::<usize>() {
                Ok(v) => v.clamp(EVENTS_PAGE_MIN_LIMIT, EVENTS_PAGE_MAX_LIMIT),
                Err(_) => {
                    return json_error(
                        400,
                        format!(
                            "query parameter limit must be a non-negative integer, got '{raw}'"
                        ),
                    );
                }
            },
        };
        let (entries, has_more) = surface.session.entries_before(before_seq, limit);
        let oldest_seq = entries.first().map(|e| e.seq);
        return Response::json(
            200,
            &serde_json::json!({
                "entries": entries,
                "has_more": has_more,
                "oldest_seq": oldest_seq,
            }),
        );
    }
    let after_raw = match req.query_value("after") {
        Some(v) => v,
        None => return json_error(400, "missing required query parameter: after"),
    };
    let after = match after_raw.parse::<u64>() {
        Ok(v) => v,
        Err(_) => {
            return json_error(
                400,
                format!("query parameter after must be a non-negative integer, got '{after_raw}'"),
            );
        }
    };
    let wait_ms = match req.query_value("wait_ms") {
        None => 0,
        Some(raw) => match raw.parse::<u64>() {
            Ok(v) if v <= MAX_WAIT_MS => v,
            Ok(v) => {
                return json_error(
                    400,
                    format!("query parameter wait_ms must be at most {MAX_WAIT_MS}, got {v}"),
                );
            }
            Err(_) => {
                return json_error(
                    400,
                    format!("query parameter wait_ms must be a non-negative integer, got '{raw}'"),
                );
            }
        },
    };
    let entries = surface
        .session
        .entries_after(after, Duration::from_millis(wait_ms));
    let last_seq = surface.session.info().last_seq;
    Response::json(
        200,
        &serde_json::json!({
            "entries": entries,
            "last_seq": last_seq,
        }),
    )
}

fn handle_usage(req: &Request, now: u64) -> Response {
    let since = match req.query_value("since") {
        None => None,
        Some(raw) => {
            let parsed = if raw.bytes().all(|b| b.is_ascii_digit()) {
                raw.parse::<u64>().ok()
            } else {
                None
            };
            match parsed {
                Some(ts) => Some(ts),
                None => return json_error(400, format!("since must be unix seconds, got {raw}")),
            }
        }
    };
    let Some(log_path) = crate::usage_log::default_path() else {
        return json_error(404, "the usage log is switched off (BLYTE_USAGE_LOG=off)");
    };
    match crate::usage_report::build(&log_path, since, now) {
        Ok(report) => match serde_json::to_value(&report) {
            Ok(value) => Response::json(200, &value),
            Err(err) => json_error(500, format!("failed to serialise usage report: {err}")),
        },
        Err(err) => json_error(500, err),
    }
}

#[derive(serde::Deserialize, Default)]
struct PostMessageOptions {
    #[serde(default)]
    interrupt: bool,
}

fn handle_post_message(
    surface: &Surface,
    req: &Request,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let interrupt = match obj.get("interrupt") {
        None | Some(serde_json::Value::Null) => false,
        Some(_) => match serde_json::from_value::<PostMessageOptions>(serde_json::Value::Object(
            obj.clone(),
        )) {
            Ok(opts) => opts.interrupt,
            Err(_) => return json_error(400, "field interrupt must be a boolean"),
        },
    };
    let attachment_ids: Vec<String> = match obj.get("attachments") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                match item.as_str() {
                    Some(s) => ids.push(s.to_string()),
                    None => {
                        return json_error(400, "field attachments must be an array of strings");
                    }
                }
            }
            ids
        }
        Some(_) => return json_error(400, "field attachments must be an array of strings"),
    };
    let text = match obj.get("text") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Null) | None if !attachment_ids.is_empty() => String::new(),
        Some(_) => return json_error(400, "field text must be a string"),
        None => return json_error(400, "missing required field: text"),
    };
    let report_ids: Vec<String> = match obj.get("reports") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => {
            let mut ids = Vec::with_capacity(arr.len());
            for item in arr {
                match item.as_str() {
                    Some(s) => ids.push(s.to_string()),
                    None => return json_error(400, "field reports must be an array of strings"),
                }
            }
            ids
        }
        Some(_) => return json_error(400, "field reports must be an array of strings"),
    };
    let pastes: Vec<crate::session::Paste> = match obj.get("pastes") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(arr)) => {
            let mut out = Vec::with_capacity(arr.len());
            for item in arr {
                match serde_json::from_value::<crate::session::Paste>(item.clone()) {
                    Ok(p) => out.push(p),
                    Err(e) => return json_error(400, format!("invalid paste entry: {e}")),
                }
            }
            out
        }
        Some(_) => return json_error(400, "field pastes must be an array"),
    };

    let mut report_attachments = Vec::with_capacity(report_ids.len());
    for id in report_ids {
        let path = surface.root.join(".wt").join(format!("{id}.report.md"));
        if !is_valid_run_id(&id) {
            return json_error(
                400,
                format!("invalid report run id '{id}' (path: {})", path.display()),
            );
        }
        match std::fs::read_to_string(&path) {
            Ok(body) => report_attachments.push(Attachment {
                run: id,
                text: body,
            }),
            Err(e) => {
                return json_error(
                    400,
                    format!(
                        "cannot read report for run '{id}' at {}: {e}",
                        path.display()
                    ),
                );
            }
        }
    }

    let mut file_attachments = Vec::with_capacity(attachment_ids.len());
    if !attachment_ids.is_empty() {
        let Some(record_dir) = surface.session.attachments_root() else {
            return json_error(500, "attachments directory is not configured");
        };
        for id in attachment_ids {
            match crate::attachments::load_with_path(&record_dir, &id) {
                Ok((meta, path, _)) => {
                    file_attachments.push(crate::session::QueuedAttachment { meta, path })
                }
                Err(e) => return json_error(400, e),
            }
        }
    }

    if reload_trigger.is_some_and(|t| t.requested.load(Ordering::SeqCst))
        || surface.session.is_reloading()
    {
        return json_error(409, crate::session::RELOAD_IN_PROGRESS_ERR);
    }

    match surface.session.submit_with_attachments_and_interrupt(
        &text,
        report_attachments,
        file_attachments,
        pastes,
        interrupt,
    ) {
        Ok(seq) => Response::json(200, &serde_json::json!({ "seq": seq })),
        Err(e) if e == crate::session::RELOAD_IN_PROGRESS_ERR => json_error(409, e),
        Err(e) => json_error(400, e),
    }
}

fn handle_post_attachment(surface: &Surface, req: &Request) -> Response {
    let Some(raw_name) = req
        .query_value("name")
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_error(400, "missing required query parameter: name");
    };
    if req.body.len() > crate::attachments::MAX_ATTACHMENT_BYTES {
        return Response::text(
            413,
            &format!("{raw_name} is larger than the 10 MiB limit for one file"),
        );
    }
    if req.body.is_empty() {
        return json_error(400, format!("{raw_name} is empty"));
    }
    let Some(record_dir) = surface.session.attachments_root() else {
        return json_error(500, "attachments directory is not configured");
    };
    match crate::attachments::store(&record_dir, raw_name, &req.body) {
        Ok(meta) => match serde_json::to_value(&meta) {
            Ok(v) => Response::json(200, &v),
            Err(e) => json_error(500, format!("failed to serialise attachment metadata: {e}")),
        },
        Err(e) => json_error(400, e),
    }
}

fn handle_get_attachment(surface: &Surface, id: &str) -> Response {
    let Some(record_dir) = surface.session.attachments_root() else {
        return json_error(500, "attachments directory is not configured");
    };
    match crate::attachments::load(&record_dir, id) {
        Ok((_meta, bytes)) => {
            let content_type =
                crate::attachments::detect_image(&bytes).unwrap_or("application/octet-stream");
            Response::bytes(200, content_type, bytes)
        }
        Err(e) => json_error(404, e),
    }
}

fn handle_post_peer_message(
    surface: &Surface,
    req: &Request,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    for key in obj.keys() {
        if !matches!(key.as_str(), "from_name" | "from_repository" | "text") {
            return json_error(400, format!("unexpected field: {key}"));
        }
    }
    let from_name = match obj.get("from_name") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return json_error(400, "field from_name must be a string"),
        None => return json_error(400, "missing required field: from_name"),
    };
    if let Err(e) = crate::surface_dir::validate_surface_name(&from_name) {
        return json_error(400, format!("invalid from_name: {e}"));
    }
    let from_repository = match obj.get("from_repository") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return json_error(400, "field from_repository must be a string"),
        None => return json_error(400, "missing required field: from_repository"),
    };
    let repo_chars = from_repository.chars().count();
    if repo_chars == 0 || repo_chars > MAX_PEER_REPO_CHARS {
        return json_error(
            400,
            format!("field from_repository must be 1 to {MAX_PEER_REPO_CHARS} characters"),
        );
    }
    if from_repository.chars().any(char::is_control) {
        return json_error(
            400,
            "field from_repository must not contain control characters",
        );
    }
    let text = match obj.get("text") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return json_error(400, "field text must be a string"),
        None => return json_error(400, "missing required field: text"),
    };
    if text.trim().is_empty() {
        return json_error(400, "field text must not be blank");
    }
    if text.len() > MAX_PEER_TEXT_BYTES {
        return json_error(
            400,
            format!("field text must be at most {MAX_PEER_TEXT_BYTES} bytes"),
        );
    }

    if reload_trigger.is_some_and(|t| t.requested.load(Ordering::SeqCst))
        || surface.session.is_reloading()
    {
        return json_error(409, crate::session::RELOAD_IN_PROGRESS_ERR);
    }

    match surface
        .session
        .submit_peer(&from_name, &from_repository, &text)
    {
        Ok(PeerDelivery::Delivered) => {
            Response::json(200, &serde_json::json!({ "status": "delivered" }))
        }
        Ok(PeerDelivery::Held) => Response::json(200, &serde_json::json!({ "status": "held" })),
        Err(e) if e == crate::session::RELOAD_IN_PROGRESS_ERR => json_error(409, e),
        Err(e) => json_error(400, e),
    }
}

pub fn build_models_response(
    discovered: &[(String, Result<Vec<blyte_provider::ModelInfo>, String>)],
) -> Response {
    let mut models = Vec::new();
    let mut unavailable = Vec::new();
    let mut error_parts = Vec::new();

    for (provider, result) in discovered {
        match result {
            Ok(list) => {
                for m in list {
                    let effort_supported = crate::session::model_supports_effort(&m.id);
                    models.push(serde_json::json!({
                        "id": m.id,
                        "provider": m.provider,
                        "effort_supported": effort_supported,
                        "input_token_limit": m.input_token_limit,
                    }));
                }
            }
            Err(err_text) => {
                error_parts.push(format!("{provider}: {err_text}"));
                unavailable.push(serde_json::json!({
                    "provider": provider,
                    "error": err_text,
                }));
            }
        }
    }

    if models.is_empty() {
        let msg = if error_parts.is_empty() {
            "no models listed by any provider".to_string()
        } else {
            format!("no models available: {}", error_parts.join("; "))
        };
        return json_error(502, msg);
    }

    Response::json(
        200,
        &serde_json::json!({
            "models": models,
            "unavailable": unavailable,
        }),
    )
}

fn handle_models(surface: &Surface) -> Response {
    match surface
        .session
        .discovered_models_cached(blyte_provider::discover_all_models)
    {
        Ok(discovered) => build_models_response(&discovered),
        Err(e) => json_error(500, e),
    }
}

fn handle_post_model(surface: &Surface, req: &Request, now: u64) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let current_model = surface.session.info().model;
    let model = match obj.get("model") {
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return json_error(400, "field model must not be empty");
            }
            if trimmed != current_model {
                if let Err(e) = blyte_provider::resolve_provider(Some(trimmed)) {
                    return json_error(400, e.to_string());
                }
            }
            Some(trimmed.to_string())
        }
        Some(_) => return json_error(400, "field model must be a string"),
        None => None,
    };
    let effort = match obj.get("effort") {
        Some(serde_json::Value::Null) => Some(None),
        Some(serde_json::Value::String(s)) => Some(Some(s.clone())),
        Some(_) => return json_error(400, "field effort must be a string or null"),
        None => None,
    };
    if model.is_none() && effort.is_none() {
        return json_error(400, "missing required field: model");
    }
    let target_model = model.as_deref().unwrap_or(&current_model);
    if let Some(ref eff) = effort {
        if let Some(level) = eff.as_deref() {
            if !matches!(level, "low" | "medium" | "high") {
                return json_error(400, "effort must be low, medium or high");
            }
            if !crate::session::model_supports_effort(target_model) {
                return json_error(
                    400,
                    format!("{target_model} does not take an effort setting"),
                );
            }
        }
    }
    if let Some(ref model) = model {
        if model != &current_model {
            if let Err(e) = surface.session.set_model(model) {
                return json_error(400, e);
            }
            surface.invalidate_provider_health_cache();
        }
    }
    if let Some(effort) = effort {
        if let Err(e) = surface.session.set_effort(effort.as_deref()) {
            return json_error(400, e);
        }
    }
    session_response(surface, now)
}

fn handle_post_effort(surface: &Surface, req: &Request, now: u64) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let effort = match obj.get("effort") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => return json_error(400, "field effort must be a string or null"),
        None => return json_error(400, "missing required field: effort"),
    };
    if let Err(e) = surface.session.set_effort(effort.as_deref()) {
        return json_error(400, e);
    }
    session_response(surface, now)
}

fn handle_post_seen(surface: &Surface) -> Response {
    surface.session.mark_seen();
    Response::text(204, "")
}

fn handle_post_approval(surface: &Surface, id: &str, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    if obj.len() != 1 {
        return json_error(400, "request body must contain only field answer");
    }
    let answer = match obj.get("answer") {
        Some(serde_json::Value::String(s)) if s == "yes" => ApprovalAnswer::Yes,
        Some(serde_json::Value::String(s)) if s == "no" => ApprovalAnswer::No,
        Some(serde_json::Value::String(other)) => {
            return json_error(
                400,
                format!("field answer must be \"yes\" or \"no\", got '{other}'"),
            );
        }
        Some(_) => return json_error(400, "field answer must be \"yes\" or \"no\""),
        None => return json_error(400, "missing required field: answer"),
    };
    match surface.session.answer_approval(id, answer) {
        Ok(seq) => Response::json(
            200,
            &serde_json::json!({
                "id": id,
                "answer": answer.as_str(),
                "seq": seq,
            }),
        ),
        Err(AnswerError::NotFound) => json_error(404, format!("unknown approval id: {id}")),
        Err(AnswerError::AlreadyAnswered) => {
            json_error(409, format!("approval {id} has already been answered"))
        }
    }
}

pub fn reconcile_runs(
    surface: &Surface,
    now: u64,
) -> Result<(crate::live_runs::LiveRuns, Vec<String>), String> {
    let _guard = surface
        .reconcile_lock
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if !surface.is_repository_cached()? {
        let records_dir = crate::dispatch_in_place::records_dir_for(&surface.root)?;
        let owned = crate::requests::owned_run_ids_in(&records_dir, &surface.surface_id)?;
        let mut live =
            crate::live_runs::collect_in_place(&surface.root, &records_dir, now, surface.days)?;
        live.running.retain(|run| owned.contains(&run.id));
        live.runs.retain(|run| owned.contains(&run.id));

        let mut errors = Vec::new();
        if let Err(e) = crate::run_results::report_finished_runs_in(surface, &records_dir) {
            errors.push(format!("run report failed: {e}"));
        }
        return Ok((live, errors));
    }
    let owned = crate::requests::owned_run_ids(surface)?;
    let mut live = crate::live_runs::collect(&surface.root, now, surface.days)?;
    let mut any_written = false;
    for run in &live.runs {
        if !owned.contains(&run.id) || run.checks_recorded {
            continue;
        }
        if crate::queue_actions::ensure_checks(&surface.root, &run.id)? {
            any_written = true;
        }
    }
    if any_written {
        live = crate::live_runs::collect(&surface.root, now, surface.days)?;
    }
    live.running.retain(|run| owned.contains(&run.id));
    live.runs.retain(|run| owned.contains(&run.id));

    let mut errors = Vec::new();
    if let Err(e) = crate::run_results::report_finished_runs(surface) {
        errors.push(format!("run report failed: {e}"));
    }

    let mut triggered = BTreeSet::new();
    for run in &live.runs {
        if run.research {
            continue;
        }
        if let Some(ref req_id) = run.request {
            if triggered.insert(req_id.clone()) {
                if let Err(e) = crate::requests::maybe_combine(surface, req_id) {
                    errors.push(format!("combine trigger failed for {req_id}: {e}"));
                }
            }
        }
    }

    Ok((live, errors))
}

fn handle_runs(surface: &Surface, now: u64) -> Response {
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let (mut live, errors) = match reconcile_runs(surface, now) {
        Ok(res) => res,
        Err(e) => return json_error(500, e),
    };
    for run in &mut live.running {
        run.activity = redact_surface_text(surface, &run.activity);
        if let Some(tool) = run.last_tool.as_deref() {
            run.last_tool = Some(redact_surface_text(surface, tool));
        }
    }
    if let Err(e) = surface.record_reconcile_errors(&errors) {
        return json_error(500, e);
    }

    let mut runs_with_hold = Vec::with_capacity(live.runs.len());
    if is_repo {
        let run_refs: Vec<(&str, Option<&str>)> = live
            .runs
            .iter()
            .map(|run| (run.id.as_str(), run.request.as_deref()))
            .collect();
        let combined_ids = match crate::requests::combined_run_ids(&surface.root, &run_refs) {
            Ok(ids) => ids,
            Err(e) => return json_error(500, e),
        };
        let start_index = match crate::requests::load_start_index_cached(&surface.root.join(".wt"))
        {
            Ok(idx) => idx,
            Err(e) => return json_error(500, e),
        };

        let ref_snapshot = match crate::clean::RefTipsSnapshot::load(&surface.root) {
            Ok(s) => s,
            Err(e) => return json_error(500, e),
        };
        let mut clean_ctx = None;

        for run in &live.runs {
            let hold = if start_index.has_hold(&run.id) {
                match crate::queue_actions::read_hold(&surface.root, &run.id) {
                    Ok(h) => h,
                    Err(e) => return json_error(500, e),
                }
            } else {
                None
            };
            let combined = combined_ids.contains(&run.id);
            let already_merged = if !run.research && run.outcome != "no_changes" {
                let branch = format!("wip/{}", run.id);
                let start_base = start_index.base_sha(&run.id);
                if let Some(tip) = ref_snapshot.branch_tip(&branch) {
                    let has_new_commit = match start_base {
                        Some(base) => base != tip,
                        None => !run.commits.is_empty(),
                    };
                    if has_new_commit {
                        match crate::clean::cached_branch_merged_kind(
                            &surface.root,
                            &ref_snapshot,
                            &branch,
                            &mut clean_ctx,
                        ) {
                            Ok(kind) => kind,
                            Err(e) => return json_error(500, e),
                        }
                    } else {
                        None
                    }
                } else if let Some(last) = run.commits.last() {
                    if start_base != Some(last.sha.as_str()) {
                        match crate::clean::cached_commit_merged_kind(
                            &surface.root,
                            &ref_snapshot,
                            &last.sha,
                            &mut clean_ctx,
                        ) {
                            Ok(kind) => kind,
                            Err(e) => return json_error(500, e),
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };
            runs_with_hold.push(RunWithHold {
                run,
                hold,
                combined,
                in_place: false,
                undone: false,
                already_merged,
            });
        }
    } else {
        let records_dir = match crate::dispatch_in_place::records_dir_for(&surface.root) {
            Ok(dir) => dir,
            Err(e) => return json_error(500, e),
        };
        let start_index = match crate::requests::load_start_index_cached(&records_dir) {
            Ok(idx) => idx,
            Err(e) => return json_error(500, e),
        };
        for run in &live.runs {
            let hold = if start_index.has_hold(&run.id) {
                match crate::queue_actions::read_hold_in(&records_dir, &run.id) {
                    Ok(h) => h,
                    Err(e) => return json_error(500, e),
                }
            } else {
                None
            };
            let undone = crate::in_place_review::is_undone(&records_dir, &run.id);
            runs_with_hold.push(RunWithHold {
                run,
                hold,
                combined: false,
                in_place: true,
                undone,
                already_merged: None,
            });
        }
    }

    let payload = LiveRunsResponse {
        generated_at: live.generated_at,
        repo: &live.repo,
        running: &live.running,
        runs: runs_with_hold,
        skipped: &live.skipped,
    };
    match serde_json::to_value(&payload) {
        Ok(val) => Response::json(200, &val),
        Err(e) => json_error(500, format!("failed to serialize runs: {e}")),
    }
}

fn handle_runs_changed(surface: &Surface) -> Response {
    surface.reconcile_requested.store(true, Ordering::Release);
    Response::json(202, &serde_json::json!({}))
}

const NOT_A_GIT_REPO_ERROR: &str = "this folder is not a git repository";

fn require_repository(surface: &Surface) -> Result<(), Response> {
    match surface.is_repository_cached() {
        Ok(true) => Ok(()),
        Ok(false) => Err(json_error(409, NOT_A_GIT_REPO_ERROR)),
        Err(e) => Err(json_error(500, e)),
    }
}

fn handle_run_diff(surface: &Surface, id: &str) -> Response {
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    if !is_valid_run_id(id) {
        return json_error(404, format!("unknown run: {id}"));
    }
    if !is_repo {
        let records_dir = match crate::dispatch_in_place::records_dir_for(&surface.root) {
            Ok(dir) => dir,
            Err(e) => return json_error(500, e),
        };
        let start = records_dir.join(format!("{id}.start.json"));
        let summary = records_dir.join(format!("{id}.json"));
        let report_json = records_dir.join(format!("{id}.report.json"));
        let report_md = records_dir.join(format!("{id}.report.md"));
        if !start.exists() && !summary.exists() && !report_json.exists() && !report_md.exists() {
            return json_error(404, format!("unknown run: {id}"));
        }
        if let Err(err) = crate::requests::run_owner_check_in(&records_dir, &surface.surface_id, id)
        {
            return request_action_error_response(err);
        }
        return match crate::in_place_review::diff_for_run(&records_dir, id) {
            Ok(body) => Response::text(200, &body),
            Err(e) => {
                if !summary.exists() || e.contains("No such file") || e.contains("missing manifest")
                {
                    json_error(404, e)
                } else {
                    json_error(500, e)
                }
            }
        };
    }
    let wt_dir = surface.root.join(".wt");
    let wt = wt_dir.join(id);
    let start = wt_dir.join(format!("{id}.start.json"));
    let summary = wt_dir.join(format!("{id}.json"));
    let report_json = wt_dir.join(format!("{id}.report.json"));
    let report_md = wt_dir.join(format!("{id}.report.md"));
    if !wt.exists()
        && !start.exists()
        && !summary.exists()
        && !report_json.exists()
        && !report_md.exists()
    {
        return json_error(404, format!("unknown run: {id}"));
    }
    if let Err(err) = crate::requests::run_owner_check(surface, id) {
        return request_action_error_response(err);
    }
    match crate::queue_actions::compute_review(&surface.root, id, true) {
        Ok(data) => {
            let body = if !data.wt_exists {
                "(worktree removed)\n".to_string()
            } else if data.diff_out.is_empty() {
                String::new()
            } else {
                format!("{}\n", data.diff_out)
            };
            Response::text(200, &body)
        }
        Err(e) => {
            if !wt.is_dir() || !wt.join(".git").exists() {
                json_error(404, e)
            } else {
                json_error(500, e)
            }
        }
    }
}

fn handle_run_log(surface: &Surface, id: &str, req: &Request, now: u64) -> Response {
    if !is_valid_run_id(id) {
        return json_error(404, format!("unknown run: {id}"));
    }
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let tail_bytes = req
        .query_value("tail_bytes")
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(32_768)
        .clamp(1_024, 131_072);
    let tail_lines = req
        .query_value("tail_lines")
        .and_then(|raw| raw.parse::<usize>().ok())
        .unwrap_or(200)
        .clamp(1, 1_000);

    let base_dir = if !is_repo {
        match crate::dispatch_in_place::records_dir_for(&surface.root) {
            Ok(dir) => dir,
            Err(e) => return json_error(500, e),
        }
    } else {
        surface.root.join(".wt")
    };
    let flat_log = base_dir.join(format!("{id}.log"));
    let flat_start = base_dir.join(format!("{id}.start.json"));
    let flat_summary = base_dir.join(format!("{id}.json"));
    let run_dir = if flat_start.exists() || flat_summary.exists() || flat_log.exists() {
        base_dir
    } else if let Some(archived_dir) = crate::clean::find_archived_run_dir(&base_dir, id) {
        archived_dir
    } else {
        return json_error(404, format!("unknown run: {id}"));
    };
    if let Err(err) = crate::requests::run_owner_check_in(&run_dir, &surface.surface_id, id) {
        return request_action_error_response(err);
    }
    let log_path = run_dir.join(format!("{id}.log"));
    let start_path = run_dir.join(format!("{id}.start.json"));
    let summary_path = run_dir.join(format!("{id}.json"));

    match crate::live_runs::read_run_log_snapshot_with_redactor(
        &log_path,
        &start_path,
        &summary_path,
        now,
        tail_bytes,
        tail_lines,
        |s| redact_surface_text(surface, s),
    ) {
        Ok(Some(snapshot)) => Response::json(
            200,
            &serde_json::json!({
                "id": id,
                "running": snapshot.running,
                "started_at": snapshot.started_at,
                "elapsed_secs": snapshot.elapsed_secs,
                "turns": snapshot.turns,
                "gate_running": snapshot.gate_running,
                "last_tool": snapshot.last_tool,
                "activity": snapshot.activity,
                "log_bytes": snapshot.log_bytes,
                "truncated": snapshot.truncated,
                "tail": snapshot.tail,
            }),
        ),
        Ok(None) => json_error(404, format!("unknown run: {id}")),
        Err(e) => json_error(500, e),
    }
}

fn handle_run_undo(surface: &Surface, id: &str) -> Response {
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    if is_repo {
        return json_error(
            409,
            "undo is for runs in a folder that is not a git repository",
        );
    }
    if !is_valid_run_id(id) {
        return json_error(404, format!("unknown run: {id}"));
    }
    let records_dir = match crate::dispatch_in_place::records_dir_for(&surface.root) {
        Ok(dir) => dir,
        Err(e) => return json_error(500, e),
    };
    let run_exists = records_dir.join(format!("{id}.start.json")).exists()
        || records_dir.join(format!("{id}.json")).exists()
        || records_dir.join(format!("{id}.report.json")).exists()
        || records_dir.join(format!("{id}.report.md")).exists();
    if run_exists {
        if let Err(err) = crate::requests::run_owner_check_in(&records_dir, &surface.surface_id, id)
        {
            return request_action_error_response(err);
        }
    }
    match crate::in_place_review::undo_in(&surface.root, id) {
        Ok(lines) => Response::json(200, &serde_json::json!({ "lines": lines })),
        Err(msg) => json_error(409, msg),
    }
}

fn handle_run_ask(surface: &Surface, id: &str, req: &Request) -> Response {
    if !is_valid_run_id(id) || crate::dispatch::validate_run_id(id).is_err() {
        return json_error(404, format!("unknown run: {id}"));
    }
    let ask_req = match crate::review_ask::parse_ask_request(&req.body) {
        Ok(parsed) => parsed,
        Err(msg) => return json_error(400, msg),
    };
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, redact_surface_text(surface, &e)),
    };
    let base_dir = if !is_repo {
        match crate::dispatch_in_place::records_dir_for(&surface.root) {
            Ok(dir) => dir,
            Err(e) => return json_error(500, redact_surface_text(surface, &e)),
        }
    } else {
        surface.root.join(".wt")
    };
    let flat_exists = (is_repo && base_dir.join(id).exists())
        || base_dir.join(format!("{id}.start.json")).exists()
        || base_dir.join(format!("{id}.json")).exists()
        || base_dir.join(format!("{id}.report.json")).exists()
        || base_dir.join(format!("{id}.report.md")).exists();
    let run_dir = if flat_exists {
        base_dir
    } else if let Some(archived_dir) = crate::clean::find_archived_run_dir(&base_dir, id) {
        archived_dir
    } else {
        return json_error(404, format!("unknown run: {id}"));
    };
    if let Err(err) = crate::requests::run_owner_check_in(&run_dir, &surface.surface_id, id) {
        return request_action_error_response(err);
    }

    let run_ctx = match crate::review_ask::collect_run_context(&surface.root, id, is_repo, &run_dir)
    {
        Ok(ctx) => ctx,
        Err(e) => return json_error(500, redact_surface_text(surface, &e)),
    };
    let surface_ctx = match crate::review_ask::collect_surface_context(&surface.session) {
        Ok(ctx) => ctx,
        Err(e) => return json_error(500, redact_surface_text(surface, &e)),
    };
    let session_info = surface.session.info();
    let model_spec = crate::review_ask::effective_model_spec(&session_info);

    let provider = match surface.resolve_review_ask_provider(model_spec.as_deref()) {
        Ok(p) => p,
        Err(e) => return json_error(500, redact_surface_text(surface, &e)),
    };

    let redactor = match blyte_agent::redact::Redactor::for_root(&surface.root) {
        Ok(r) => r,
        Err(e) => return json_error(500, redact_surface_text(surface, &e)),
    };

    match crate::review_ask::execute_ask(
        provider.as_ref(),
        &run_ctx,
        &surface_ctx,
        &ask_req,
        &redactor,
        |s| redact_surface_text(surface, s),
    ) {
        Ok(resp) => Response::json(
            200,
            &serde_json::json!({
                "answer": resp.answer,
                "model": resp.model,
            }),
        ),
        Err(e) => json_error(500, redact_surface_text(surface, &e)),
    }
}

fn parse_action(raw: &str) -> Result<Action, String> {
    match raw {
        "accept" => Ok(Action::Accept),
        "send_back" => Ok(Action::SendBack),
        "redo" => Ok(Action::Redo),
        "hold" => Ok(Action::Hold),
        "unhold" => Ok(Action::Unhold),
        "dismiss" => Ok(Action::Dismiss),
        "mark_read" => Ok(Action::MarkRead),
        other => Err(format!(
            "unknown action '{other}'; must be one of accept, send_back, redo, hold, unhold, dismiss, mark_read"
        )),
    }
}

fn handle_run_decision(
    surface: &Surface,
    surface_arc: Option<&Arc<Surface>>,
    id: &str,
    req: &Request,
    now: u64,
) -> Response {
    let is_repo = match surface.is_repository_cached() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let action_str = match obj.get("action") {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return json_error(400, "field action must be a string"),
        None => return json_error(400, "missing required field: action"),
    };
    let action = match parse_action(&action_str) {
        Ok(a) => a,
        Err(e) => return json_error(400, e),
    };
    let note = match obj.get("note") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => Some(s.clone()),
        Some(_) => return json_error(400, "field note must be a string or null"),
    };

    let decision = if is_repo {
        let wt_dir = surface.root.join(".wt");
        let run_exists = is_valid_run_id(id)
            && (wt_dir.join(id).exists()
                || wt_dir.join(format!("{id}.start.json")).exists()
                || wt_dir.join(format!("{id}.json")).exists()
                || wt_dir.join(format!("{id}.report.json")).exists()
                || wt_dir.join(format!("{id}.report.md")).exists());
        if run_exists {
            if let Err(err) = crate::requests::run_owner_check(surface, id) {
                return request_action_error_response(err);
            }
        }
        match crate::queue_actions::decide(&surface.root, id, action, note.as_deref(), now) {
            Ok(d) => d,
            Err(e) => return json_error(400, e),
        }
    } else {
        let records_dir = match crate::dispatch_in_place::records_dir_for(&surface.root) {
            Ok(dir) => dir,
            Err(e) => return json_error(500, e),
        };
        let run_exists = is_valid_run_id(id)
            && (records_dir.join(format!("{id}.start.json")).exists()
                || records_dir.join(format!("{id}.json")).exists()
                || records_dir.join(format!("{id}.report.json")).exists()
                || records_dir.join(format!("{id}.report.md")).exists());
        if run_exists {
            if let Err(err) =
                crate::requests::run_owner_check_in(&records_dir, &surface.surface_id, id)
            {
                return request_action_error_response(err);
            }
        }
        match crate::queue_actions::decide_in_place(&records_dir, id, action, note.as_deref(), now)
        {
            Ok(d) => d,
            Err(e) => return json_error(400, e),
        }
    };
    let seq = match surface.session.record_decision(
        &decision.run,
        &action_str,
        decision.note.as_deref(),
        decision.conversation_message.as_deref(),
    ) {
        Ok(s) => s,
        Err(e) => return json_error(500, e),
    };
    if is_repo && action == Action::Accept {
        match crate::requests::run_request_id(&surface.root, &decision.run) {
            Ok(Some(req_id)) => {
                if let Some(arc) = surface_arc {
                    let bg = Arc::clone(arc);
                    let req_id_bg = req_id.clone();
                    match std::thread::Builder::new()
                        .name(format!("blyte-combine-{req_id_bg}"))
                        .spawn(move || {
                            if let Err(e) = crate::requests::maybe_combine(&bg, &req_id_bg) {
                                if let Err(record_err) = bg.record_reconcile_error(&format!(
                                    "combine trigger failed for {req_id_bg}: {e}"
                                )) {
                                    bg.session.record_error(&record_err);
                                    eprintln!("blyte: {record_err}");
                                }
                            }
                        }) {
                        Ok(handle) => {
                            if let Err(e) = surface.open_codes.track_combine_trigger(handle) {
                                surface.session.record_error(&format!(
                                    "combine trigger tracking failed for {req_id}: {e}"
                                ));
                            }
                        }
                        Err(spawn_err) => {
                            surface.session.record_error(&format!(
                                "combine trigger spawn failed for {req_id}: {spawn_err}"
                            ));
                        }
                    }
                } else if let Err(e) = crate::requests::maybe_combine(surface, &req_id) {
                    if let Err(record_err) = surface.record_reconcile_error(&format!(
                        "combine trigger failed for {req_id}: {e}"
                    )) {
                        return json_error(500, record_err);
                    }
                }
            }
            Ok(None) => {}
            Err(e) => return json_error(500, e),
        }
    }
    Response::json(
        200,
        &serde_json::json!({
            "decision": {
                "run": decision.run,
                "action": action_str,
                "note": decision.note,
                "conversation_message": decision.conversation_message,
            },
            "seq": seq,
        }),
    )
}

fn handle_map(surface: &Surface) -> Response {
    match crate::map::build(&surface.root, &surface.repo) {
        Ok(data) => match serde_json::to_value(&data) {
            Ok(val) => Response::json(200, &val),
            Err(e) => json_error(500, format!("failed to serialize map: {e}")),
        },
        Err(e) => json_error(422, e),
    }
}

fn handle_requests(surface: &Surface) -> Response {
    match surface.is_repository_cached() {
        Ok(true) => {}
        Ok(false) => return Response::json(200, &serde_json::json!([])),
        Err(e) => return json_error(500, e),
    }
    match crate::requests::list_requests(surface) {
        Ok(list) => match serde_json::to_value(&list) {
            Ok(val) => Response::json(200, &val),
            Err(e) => json_error(500, format!("failed to serialize requests: {e}")),
        },
        Err(e) => json_error(500, e),
    }
}

fn request_action_error_response(err: RequestActionError) -> Response {
    match err {
        RequestActionError::BadRequest(msg) => json_error(400, msg),
        RequestActionError::NotOwned(msg) => json_error(403, msg),
        RequestActionError::Conflict(msg) => json_error(409, msg),
        RequestActionError::Internal(msg) => json_error(500, msg),
    }
}

fn handle_request_push(surface: &Surface, id: &str) -> Response {
    if let Err(resp) = require_repository(surface) {
        return resp;
    }
    match crate::requests::push_request(surface, id) {
        Ok(()) => Response::json(200, &serde_json::json!({ "pushed": true })),
        Err(err) => request_action_error_response(err),
    }
}

fn handle_request_pull_request(surface: &Surface, id: &str, req: &Request) -> Response {
    if let Err(resp) = require_repository(surface) {
        return resp;
    }
    if let Err(e) = crate::dispatch::validate_request_id(id) {
        return json_error(400, e);
    }
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let title = match obj.get("title") {
        Some(serde_json::Value::String(s)) if !s.trim().is_empty() => s.clone(),
        Some(serde_json::Value::String(_)) => {
            return json_error(400, "field title must not be empty");
        }
        Some(_) => return json_error(400, "field title must be a string"),
        None => return json_error(400, "missing required field: title"),
    };
    let body = match obj.get("body") {
        None | Some(serde_json::Value::Null) => String::new(),
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(_) => return json_error(400, "field body must be a string"),
    };
    match crate::requests::open_request_pull_request(surface, id, &title, &body) {
        Ok(url) => Response::json(200, &serde_json::json!({ "url": url })),
        Err(err) => request_action_error_response(err),
    }
}

fn handle_request_archive(surface: &Surface, id: &str, now: u64) -> Response {
    if let Err(resp) = require_repository(surface) {
        return resp;
    }
    match crate::requests::archive_request(surface, id, now) {
        Ok(record) => Response::json(
            200,
            &serde_json::json!({
                "request": id,
                "state": "archived",
                "archived_at": record.archived_at,
            }),
        ),
        Err(err) => request_action_error_response(err),
    }
}

fn handle_request_unarchive(surface: &Surface, id: &str) -> Response {
    if let Err(resp) = require_repository(surface) {
        return resp;
    }
    match crate::requests::unarchive_request(surface, id) {
        Ok(_) => Response::json(
            200,
            &serde_json::json!({
                "request": id,
                "archived_at": serde_json::Value::Null,
            }),
        ),
        Err(err) => request_action_error_response(err),
    }
}

#[derive(Serialize)]
struct McpToolApi {
    name: String,
    exposed_name: String,
    description: Option<String>,
    read_only: bool,
}

#[derive(Serialize)]
struct McpOAuthApi {
    client_id: Option<String>,
    has_client_secret: bool,
    callback_port: Option<u16>,
    scopes: Option<Vec<String>>,
}

#[derive(Serialize)]
struct McpServerApi {
    name: String,
    transport: String,
    target: String,
    source: &'static str,
    trusted: bool,
    enabled: bool,
    approval: &'static str,
    tool_approvals: std::collections::BTreeMap<String, &'static str>,
    status: &'static str,
    last_error: Option<String>,
    has_oauth_tokens: bool,
    oauth: Option<McpOAuthApi>,
    tools: Vec<McpToolApi>,
}

fn has_stored_oauth_tokens(store: &crate::mcp::oauth::McpAuthStore, name: &str) -> bool {
    store.get(name).is_some_and(|auth| {
        auth.access_token.as_deref().is_some_and(|t| !t.is_empty())
            || auth.refresh_token.as_deref().is_some_and(|t| !t.is_empty())
    })
}

fn mcp_server_to_api(
    surface: &Surface,
    snapshot: crate::mcp::McpServerSnapshot,
    auth_store: &crate::mcp::oauth::McpAuthStore,
) -> McpServerApi {
    let (status, last_error) = if snapshot.auth_in_progress {
        ("auth_in_progress", None)
    } else {
        match &snapshot.status {
            crate::mcp::ServerStatus::Connected => ("connected", None),
            crate::mcp::ServerStatus::NeedsAuth => ("needs_auth", None),
            crate::mcp::ServerStatus::Disabled => ("disabled", None),
            crate::mcp::ServerStatus::UntrustedProject => ("untrusted_project", None),
            crate::mcp::ServerStatus::Error(msg) => {
                ("error", Some(surface.mcp.redact_text(msg, &surface.root)))
            }
        }
    };
    let has_oauth_tokens = has_stored_oauth_tokens(auth_store, &snapshot.name);
    let oauth = snapshot.oauth.map(|o| McpOAuthApi {
        client_id: o.client_id,
        has_client_secret: o.has_client_secret,
        callback_port: o.callback_port,
        scopes: o.scopes,
    });
    let tools = snapshot
        .tools
        .into_iter()
        .map(|tool| McpToolApi {
            name: tool.name,
            exposed_name: tool.exposed_name,
            description: tool.description,
            read_only: tool.read_only_hint == Some(true),
        })
        .collect();
    let tool_approvals = snapshot
        .tool_approvals
        .into_iter()
        .map(|(tool, mode)| (tool, mode.as_str()))
        .collect();
    McpServerApi {
        name: snapshot.name,
        transport: snapshot.transport,
        target: surface.mcp.redact_text(&snapshot.target, &surface.root),
        source: snapshot.source.as_str(),
        trusted: snapshot.trusted,
        enabled: snapshot.enabled,
        approval: snapshot.approval.as_str(),
        tool_approvals,
        status,
        last_error,
        has_oauth_tokens,
        oauth,
        tools,
    }
}

fn mcp_error_response(surface: &Surface, err: String) -> Response {
    let safe = surface.mcp.redact_text(&err, &surface.root);
    let status = if safe.contains("not found") {
        404
    } else if safe.contains("already exists") || safe.contains("already in progress") {
        409
    } else {
        400
    };
    json_error(status, safe)
}

fn parse_approval_policy(raw: &str) -> Result<crate::mcp::ApprovalPolicy, Response> {
    match raw {
        "read_only" => Ok(crate::mcp::ApprovalPolicy::ReadOnly),
        "auto" => Ok(crate::mcp::ApprovalPolicy::Auto),
        "ask" => Ok(crate::mcp::ApprovalPolicy::Ask),
        _ => Err(json_error(
            400,
            format!("invalid approval policy '{raw}'; expected read_only, auto, or ask"),
        )),
    }
}

fn parse_string_map(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<std::collections::BTreeMap<String, String>, Response> {
    let Some(val) = obj.get(field) else {
        return Ok(std::collections::BTreeMap::new());
    };
    if val.is_null() {
        return Ok(std::collections::BTreeMap::new());
    }
    let Some(map) = val.as_object() else {
        return Err(json_error(400, format!("field {field} must be an object")));
    };
    let mut out = std::collections::BTreeMap::new();
    for (k, v) in map {
        let Some(s) = v.as_str() else {
            return Err(json_error(
                400,
                format!("field {field}.{k} must be a string"),
            ));
        };
        if k.trim().is_empty() {
            return Err(json_error(
                400,
                format!("field {field} cannot contain empty keys"),
            ));
        }
        out.insert(k.clone(), s.to_string());
    }
    Ok(out)
}

fn load_mcp_auth_store(surface: &Surface) -> Result<crate::mcp::oauth::McpAuthStore, Response> {
    let path = surface.mcp.auth_store_path();
    crate::mcp::oauth::McpAuthStore::load(path).map_err(|err| {
        let safe = surface.mcp.redact_text(
            &format!("failed to load MCP auth store: {err}"),
            &surface.root,
        );
        json_error(500, safe)
    })
}

fn mcp_server_response(surface: &Surface, snapshot: crate::mcp::McpServerSnapshot) -> Response {
    let auth_store = match load_mcp_auth_store(surface) {
        Ok(store) => store,
        Err(resp) => return resp,
    };
    let server = mcp_server_to_api(surface, snapshot, &auth_store);
    match serde_json::to_value(&server) {
        Ok(val) => Response::json(200, &serde_json::json!({ "server": val })),
        Err(e) => json_error(500, format!("failed to serialize MCP server: {e}")),
    }
}

fn handle_mcp_list_servers(surface: &Surface) -> Response {
    let _ = surface.mcp.sync_from_disk_if_changed();
    let auth_store = match load_mcp_auth_store(surface) {
        Ok(store) => store,
        Err(resp) => return resp,
    };
    let servers: Vec<McpServerApi> = surface
        .mcp
        .list_servers()
        .into_iter()
        .map(|snap| mcp_server_to_api(surface, snap, &auth_store))
        .collect();
    let web_enabled = match surface.session.web_enabled() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    let browser_enabled = match surface.session.browser_enabled() {
        Ok(v) => v,
        Err(e) => return json_error(500, e),
    };
    match serde_json::to_value(&servers) {
        Ok(val) => Response::json(
            200,
            &serde_json::json!({
                "servers": val,
                "web_enabled": web_enabled,
                "browser_enabled": browser_enabled,
            }),
        ),
        Err(e) => json_error(500, format!("failed to serialize MCP servers: {e}")),
    }
}

fn handle_post_surface_web(surface: &Surface, req: &Request) -> Response {
    let body: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => return json_error(400, format!("invalid JSON body: {e}")),
    };
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else {
        return json_error(400, "field enabled must be a boolean");
    };
    if let Err(e) = surface.session.set_web_enabled(enabled) {
        return json_error(500, e);
    }
    Response::json(200, &serde_json::json!({ "web_enabled": enabled }))
}

fn handle_post_surface_browser(surface: &Surface, req: &Request) -> Response {
    let body: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => return json_error(400, format!("invalid JSON body: {e}")),
    };
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else {
        return json_error(400, "field enabled must be a boolean");
    };
    if let Err(e) = surface.session.set_browser_enabled(enabled) {
        return json_error(500, e);
    }
    Response::json(200, &serde_json::json!({ "browser_enabled": enabled }))
}

fn handle_post_surface_mode(surface: &Surface, req: &Request) -> Response {
    let body: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => return json_error(400, format!("invalid JSON body: {e}")),
    };
    let Some(mode_val) = body.get("mode") else {
        return json_error(
            400,
            "field mode must be one of \"ask\", \"trusted\", or \"auto\"",
        );
    };
    let mode: crate::config::PermissionMode = match serde_json::from_value(mode_val.clone()) {
        Ok(m) => m,
        Err(_) => {
            return json_error(
                400,
                "field mode must be one of \"ask\", \"trusted\", or \"auto\"",
            );
        }
    };
    surface.session.set_permission_mode(mode);
    Response::json(
        200,
        &serde_json::json!({
            "ok": true,
            "permission_mode": mode,
            "yolo": mode == crate::config::PermissionMode::Auto,
        }),
    )
}

fn handle_post_surface_yolo(surface: &Surface, req: &Request) -> Response {
    let body: serde_json::Value = match serde_json::from_slice(&req.body) {
        Ok(v) => v,
        Err(e) => return json_error(400, format!("invalid JSON body: {e}")),
    };
    let Some(enabled) = body.get("enabled").and_then(|v| v.as_bool()) else {
        return json_error(400, "field enabled must be a boolean");
    };
    surface.session.set_yolo(enabled);
    let mode = surface.session.permission_mode();
    Response::json(
        200,
        &serde_json::json!({
            "yolo": enabled,
            "permission_mode": mode,
        }),
    )
}

fn parse_oauth_patch_object(
    map: &serde_json::Map<String, serde_json::Value>,
) -> Result<crate::mcp::OAuthConfigPatch, Response> {
    let client_id = match map.get("client_id") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return Err(json_error(400, "field oauth.client_id must be a string")),
    };
    let client_secret = match map.get("client_secret") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => {
            return Err(json_error(
                400,
                "field oauth.client_secret must be a string",
            ));
        }
    };
    let clear_client_secret = match map.get("clear_client_secret") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => {
            return Err(json_error(
                400,
                "field oauth.clear_client_secret must be a boolean",
            ));
        }
    };
    let callback_port = match map.get("callback_port") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Number(n)) => {
            let Some(v) = n.as_u64() else {
                return Err(json_error(
                    400,
                    "field oauth.callback_port must be an integer between 1 and 65535",
                ));
            };
            if v == 0 || v > u16::MAX as u64 {
                return Err(json_error(
                    400,
                    "field oauth.callback_port must be an integer between 1 and 65535",
                ));
            }
            Some(v as u16)
        }
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                match trimmed.parse::<u16>() {
                    Ok(p) if p > 0 => Some(p),
                    _ => {
                        return Err(json_error(
                            400,
                            "field oauth.callback_port must be an integer between 1 and 65535",
                        ));
                    }
                }
            }
        }
        Some(_) => {
            return Err(json_error(
                400,
                "field oauth.callback_port must be an integer between 1 and 65535",
            ));
        }
    };
    let scopes = match map.get("scopes") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::Array(items)) => {
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return Err(json_error(
                        400,
                        "field oauth.scopes must be an array of strings",
                    ));
                };
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    out.push(trimmed.to_string());
                }
            }
            if out.is_empty() {
                None
            } else {
                Some(out)
            }
        }
        Some(serde_json::Value::String(s)) => {
            let parsed: Vec<String> = s
                .split(|c: char| c.is_whitespace() || c == ',')
                .map(str::trim)
                .filter(|item| !item.is_empty())
                .map(str::to_string)
                .collect();
            if parsed.is_empty() {
                None
            } else {
                Some(parsed)
            }
        }
        Some(_) => {
            return Err(json_error(
                400,
                "field oauth.scopes must be an array of strings",
            ));
        }
    };
    Ok(crate::mcp::OAuthConfigPatch {
        client_id,
        client_secret,
        clear_client_secret,
        callback_port,
        scopes,
    })
}

fn parse_optional_oauth_config(
    obj: &serde_json::Map<String, serde_json::Value>,
) -> Result<Option<crate::mcp::OAuthClientConfig>, Response> {
    let Some(val) = obj.get("oauth") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(map) = val.as_object() else {
        return Err(json_error(400, "field oauth must be an object"));
    };
    let patch = parse_oauth_patch_object(map)?;
    let cfg = crate::mcp::OAuthClientConfig {
        client_id: patch.client_id,
        client_secret: if patch.clear_client_secret {
            None
        } else {
            patch.client_secret
        },
        callback_port: patch.callback_port,
        scopes: patch.scopes,
    };
    if cfg.is_empty() {
        Ok(None)
    } else {
        Ok(Some(cfg))
    }
}

fn handle_mcp_add_server(surface: &Surface, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let Some(name) = obj.get("name").and_then(|v| v.as_str()).map(str::trim) else {
        return json_error(400, "missing or invalid field name");
    };
    if name.is_empty() {
        return json_error(400, "field name must not be empty");
    }
    let url = match obj.get("url") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return json_error(400, "field url must be a string"),
    };
    let command = match obj.get("command") {
        None | Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_string())
            }
        }
        Some(_) => return json_error(400, "field command must be a string"),
    };
    let args = match obj.get("args") {
        None | Some(serde_json::Value::Null) => Vec::new(),
        Some(serde_json::Value::Array(items)) => {
            let mut parsed = Vec::with_capacity(items.len());
            for item in items {
                let Some(s) = item.as_str() else {
                    return json_error(400, "field args must be an array of strings");
                };
                parsed.push(s.to_string());
            }
            parsed
        }
        Some(_) => return json_error(400, "field args must be an array of strings"),
    };
    let headers = match parse_string_map(&obj, "headers") {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let env = match parse_string_map(&obj, "env") {
        Ok(m) => m,
        Err(resp) => return resp,
    };
    let oauth = match parse_optional_oauth_config(&obj) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let approval = match obj.get("approval") {
        None | Some(serde_json::Value::Null) => crate::mcp::ApprovalPolicy::ReadOnly,
        Some(serde_json::Value::String(s)) => match parse_approval_policy(s) {
            Ok(p) => p,
            Err(resp) => return resp,
        },
        Some(_) => return json_error(400, "field approval must be a string"),
    };
    let replace = match obj.get("replace") {
        None | Some(serde_json::Value::Null) => false,
        Some(serde_json::Value::Bool(b)) => *b,
        Some(_) => return json_error(400, "field replace must be a boolean"),
    };
    let config = match (url, command) {
        (Some(url), None) => {
            let mut cfg = crate::mcp::ServerConfig::http(url, headers, approval);
            cfg.oauth = oauth;
            cfg
        }
        (None, Some(command)) => {
            if oauth.is_some() {
                return json_error(
                    400,
                    "oauth settings can only be configured for HTTP servers",
                );
            }
            crate::mcp::ServerConfig::stdio(command, args, env, approval)
        }
        (Some(_), Some(_)) => {
            return json_error(400, "specify either url or command, not both");
        }
        (None, None) => {
            return json_error(400, "must specify either url or command");
        }
    };
    match surface.mcp.add_server(name, config, replace) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_oauth_server(surface: &Surface, name: &str, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let patch_obj = match obj.get("oauth") {
        Some(serde_json::Value::Object(inner)) => inner,
        Some(serde_json::Value::Null) => {
            return match surface.mcp.update_server_oauth(
                name,
                crate::mcp::OAuthConfigPatch {
                    clear_client_secret: true,
                    ..crate::mcp::OAuthConfigPatch::default()
                },
            ) {
                Ok(snapshot) => mcp_server_response(surface, snapshot),
                Err(err) => mcp_error_response(surface, err),
            };
        }
        Some(_) => return json_error(400, "field oauth must be an object"),
        None => &obj,
    };
    let patch = match parse_oauth_patch_object(patch_obj) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match surface.mcp.update_server_oauth(name, patch) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_remove_server(surface: &Surface, name: &str) -> Response {
    if let Some(existing) = surface.mcp.get_server(name) {
        if existing.source == crate::mcp::ServerSource::Project {
            return json_error(
                400,
                format!(
                    "MCP server '{name}' is defined in project .mcp.json and cannot be removed here"
                ),
            );
        }
    }
    match surface.mcp.remove_server(name) {
        Ok(()) => Response::json(200, &serde_json::json!({ "removed": name })),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_toggle_server(surface: &Surface, name: &str, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let Some(enabled) = obj.get("enabled").and_then(|v| v.as_bool()) else {
        return json_error(400, "missing or invalid boolean field enabled");
    };
    match surface.mcp.set_enabled(name, enabled) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_approval_server(surface: &Surface, name: &str, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let Some(raw_approval) = obj.get("approval").and_then(|v| v.as_str()) else {
        return json_error(400, "missing or invalid string field approval");
    };
    let policy = match parse_approval_policy(raw_approval) {
        Ok(p) => p,
        Err(resp) => return resp,
    };
    match surface.mcp.set_approval_policy(name, policy) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn percent_decode_path_segment(raw: &str) -> Option<String> {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return None;
            }
            let hi = (bytes[i + 1] as char).to_digit(16)?;
            let lo = (bytes[i + 2] as char).to_digit(16)?;
            out.push(((hi << 4) | lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

fn handle_mcp_tool_approval(surface: &Surface, name: &str, tool: &str, req: &Request) -> Response {
    let obj = match parse_json_object(&req.body) {
        Ok(o) => o,
        Err(resp) => return resp,
    };
    let mode = match obj.get("approval") {
        Some(serde_json::Value::Null) => None,
        Some(serde_json::Value::String(s)) => match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(crate::mcp::ToolApprovalMode::Auto),
            "ask" => Some(crate::mcp::ToolApprovalMode::Ask),
            "deny" => Some(crate::mcp::ToolApprovalMode::Deny),
            "inherit" => None,
            other => {
                return json_error(
                    400,
                    format!(
                        "invalid tool approval '{other}': expected auto, ask, deny, inherit, or null"
                    ),
                );
            }
        },
        _ => {
            return json_error(
                400,
                "missing or invalid field approval: expected auto, ask, deny, inherit, or null",
            );
        }
    };
    match surface.mcp.set_tool_approval(name, tool, mode) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_trust_server(surface: &Surface, name: &str) -> Response {
    match surface.mcp.trust_project_server(name) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_reconnect_server(surface: &Surface, name: &str) -> Response {
    match surface.mcp.reconnect_server(name) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_auth_server(surface: &Surface, name: &str) -> Response {
    match surface.mcp.start_oauth(name) {
        Ok(authorize_url) => {
            let auth_store = match load_mcp_auth_store(surface) {
                Ok(store) => store,
                Err(resp) => return resp,
            };
            let server = surface
                .mcp
                .get_server(name)
                .map(|snap| mcp_server_to_api(surface, snap, &auth_store));
            let server_val = match server {
                Some(s) => match serde_json::to_value(&s) {
                    Ok(v) => v,
                    Err(e) => {
                        return json_error(500, format!("failed to serialize MCP server: {e}"))
                    }
                },
                None => serde_json::Value::Null,
            };
            Response::json(
                200,
                &serde_json::json!({
                    "authorize_url": authorize_url,
                    "server": server_val,
                }),
            )
        }
        Err(err) => mcp_error_response(surface, err),
    }
}

fn handle_mcp_logout_server(surface: &Surface, name: &str) -> Response {
    match surface.mcp.logout_server(name) {
        Ok(snapshot) => mcp_server_response(surface, snapshot),
        Err(err) => mcp_error_response(surface, err),
    }
}

fn provider_label_for_model(model: &str) -> &'static str {
    match blyte_provider::health::ProviderHealthConfig::from_model(Some(model)).target {
        blyte_provider::health::HealthTarget::Vertex => "vertex",
        blyte_provider::health::HealthTarget::GeminiApiKey => "gemini",
        blyte_provider::health::HealthTarget::Anthropic => "anthropic",
        blyte_provider::health::HealthTarget::OpenAi => "openai",
        blyte_provider::health::HealthTarget::OpenRouter => "openrouter",
        blyte_provider::health::HealthTarget::ChatGpt => "chatgpt",
        blyte_provider::health::HealthTarget::Ollama => "ollama",
    }
}

fn redact_token_word(word: &str) -> Option<String> {
    let prefixes = [
        "ya29.",
        "sk-",
        "AIza",
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xoxb-",
        "xoxp-",
        "eyJ",
    ];
    for prefix in prefixes {
        if let Some(idx) = word.find(prefix) {
            let tail = &word[idx..];
            let end = tail
                .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '_' | '-' | '/'))
                .unwrap_or(tail.len());
            if end >= prefix.len() + 4 {
                let mut out = String::with_capacity(word.len());
                out.push_str(&word[..idx]);
                out.push_str("[REDACTED]");
                out.push_str(&tail[end..]);
                return Some(out);
            }
        }
    }
    None
}

fn redact_key_value_secret(word: &str) -> Option<String> {
    let lower = word.to_ascii_lowercase();
    for key in [
        "access_token=",
        "refresh_token=",
        "api_key=",
        "apikey=",
        "token=",
        "secret=",
        "authorization=",
    ] {
        if let Some(idx) = lower.find(key) {
            let val_start = idx + key.len();
            if val_start < word.len() {
                let mut out = String::with_capacity(word.len());
                out.push_str(&word[..val_start]);
                out.push_str("[REDACTED]");
                return Some(out);
            }
        }
    }
    None
}

fn canonical_reauth_provider(provider: &str) -> Option<&'static str> {
    match provider.trim().to_ascii_lowercase().as_str() {
        "vertex" | "gemini-vertex" => Some("vertex"),
        "chatgpt" => Some("chatgpt"),
        _ => None,
    }
}

fn is_browser_authable_provider(provider: &str) -> bool {
    canonical_reauth_provider(provider).is_some()
}

fn resolve_dispatch_model(root: &Path) -> Option<String> {
    if let Ok(Some((cfg, _))) = crate::config::load_with_fallback(root) {
        if let Some(model) = cfg
            .dispatch
            .model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            return Some(model.to_string());
        }
    }
    if let Ok(model) = std::env::var("BLYTE_MODEL") {
        let trimmed = model.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    None
}

fn distinct_dispatch_model(surface: &Surface, surface_model: &str) -> Option<String> {
    let dispatch_model = resolve_dispatch_model(&surface.root)?;
    let surface_target =
        blyte_provider::health::ProviderHealthConfig::from_model(Some(surface_model)).target;
    let dispatch_target =
        blyte_provider::health::ProviderHealthConfig::from_model(Some(&dispatch_model)).target;
    if dispatch_target == surface_target {
        None
    } else {
        Some(dispatch_model)
    }
}

fn redact_surface_text_parts(
    mcp: &crate::mcp::McpManager,
    root: &Path,
    surface_token: &str,
    message_credential: &str,
    raw: &str,
) -> String {
    let mut text = mcp.redact_text(raw, root);
    if !surface_token.is_empty() {
        text = text.replace(surface_token, "[REDACTED]");
    }
    if !message_credential.is_empty() {
        text = text.replace(message_credential, "[REDACTED]");
    }
    let mut out = String::with_capacity(text.len());
    let mut redact_next_bearer = false;
    let mut chars = text.char_indices().peekable();
    while let Some((start, ch)) = chars.peek().copied() {
        if ch.is_whitespace() {
            out.push(ch);
            chars.next();
            continue;
        }
        let mut end = start;
        while let Some((i, c)) = chars.peek().copied() {
            if c.is_whitespace() {
                break;
            }
            end = i + c.len_utf8();
            chars.next();
        }
        let token = &text[start..end];
        if redact_next_bearer {
            out.push_str("[REDACTED]");
            redact_next_bearer = false;
            continue;
        }
        if token.eq_ignore_ascii_case("bearer") {
            out.push_str(token);
            redact_next_bearer = true;
            continue;
        }
        if let Some(replaced) = redact_key_value_secret(token) {
            out.push_str(&replaced);
        } else if let Some(replaced) = redact_token_word(token) {
            out.push_str(&replaced);
        } else {
            out.push_str(token);
        }
    }
    out
}

fn redact_surface_text(surface: &Surface, raw: &str) -> String {
    redact_surface_text_parts(
        &surface.mcp,
        &surface.root,
        &surface.token,
        &surface.message_credential,
        raw,
    )
}

fn redact_provider_health_text_parts(
    mcp: &crate::mcp::McpManager,
    root: &Path,
    surface_token: &str,
    message_credential: &str,
    raw: &str,
) -> String {
    redact_surface_text_parts(mcp, root, surface_token, message_credential, raw)
}

fn redact_provider_health_text(surface: &Surface, raw: &str) -> String {
    redact_surface_text(surface, raw)
}

fn provider_health_entry_from_status(
    surface: &Surface,
    scope: &str,
    model: &str,
    status: blyte_provider::health::ProviderHealthStatus,
) -> ProviderHealthEntry {
    match status {
        blyte_provider::health::ProviderHealthStatus::Healthy => {
            let provider = provider_label_for_model(model).to_string();
            let can_reauth = is_browser_authable_provider(&provider);
            ProviderHealthEntry {
                scope: scope.to_string(),
                provider,
                status: "healthy".to_string(),
                message: String::new(),
                remediation: String::new(),
                can_reauth,
            }
        }
        blyte_provider::health::ProviderHealthStatus::AuthExpired {
            provider,
            message,
            recovery_command,
        } => {
            let provider = redact_provider_health_text(surface, &provider);
            let can_reauth = is_browser_authable_provider(&provider);
            ProviderHealthEntry {
                scope: scope.to_string(),
                provider,
                status: "auth_expired".to_string(),
                message: redact_provider_health_text(surface, &message),
                remediation: redact_provider_health_text(
                    surface,
                    recovery_command.as_deref().unwrap_or(""),
                ),
                can_reauth,
            }
        }
        blyte_provider::health::ProviderHealthStatus::ConnectivityError { provider, message } => {
            let provider = redact_provider_health_text(surface, &provider);
            let can_reauth = is_browser_authable_provider(&provider);
            ProviderHealthEntry {
                scope: scope.to_string(),
                provider,
                status: "connectivity_error".to_string(),
                message: redact_provider_health_text(surface, &message),
                remediation: String::new(),
                can_reauth,
            }
        }
        blyte_provider::health::ProviderHealthStatus::Misconfigured { provider, message } => {
            let provider = redact_provider_health_text(surface, &provider);
            let can_reauth = is_browser_authable_provider(&provider);
            ProviderHealthEntry {
                scope: scope.to_string(),
                provider,
                status: "misconfigured".to_string(),
                message: redact_provider_health_text(surface, &message),
                remediation: String::new(),
                can_reauth,
            }
        }
    }
}

fn check_single_provider(
    custom_checker: Option<&ProviderHealthChecker>,
    model: &str,
) -> blyte_provider::health::ProviderHealthStatus {
    match custom_checker {
        Some(checker) => checker(model),
        None => blyte_provider::health::check_provider_health(
            blyte_provider::health::ProviderHealthConfig::from_model(Some(model)),
            blyte_provider::health::DEFAULT_HEALTH_TIMEOUT,
        ),
    }
}

fn load_custom_auth_checks_for_surface(
    surface: &Surface,
) -> Result<Vec<crate::config::CustomAuthCheckConfig>, String> {
    let override_user_path = surface
        .open_codes
        .custom_auth_user_path
        .lock()
        .ok()
        .and_then(|g| g.clone());
    match override_user_path {
        Some(path_opt) => {
            crate::config::load_auth_checks_with_user_path(&surface.root, path_opt.as_deref())
        }
        None => crate::config::load_auth_checks(&surface.root),
    }
}

fn check_single_custom_auth(
    custom_checker: Option<&CustomAuthChecker>,
    cfg: &crate::config::CustomAuthCheckConfig,
    cwd: &Path,
) -> crate::auth_checks::CustomAuthCheckResult {
    match custom_checker {
        Some(checker) => checker(cfg, cwd),
        None => crate::auth_checks::run_custom_auth_check(cfg, cwd),
    }
}

fn custom_auth_entry_from_result(
    surface: &Surface,
    cfg: &crate::config::CustomAuthCheckConfig,
    result: crate::auth_checks::CustomAuthCheckResult,
) -> ProviderHealthEntry {
    let status = if result.healthy {
        "healthy"
    } else {
        "auth_expired"
    };
    ProviderHealthEntry {
        scope: "custom".to_string(),
        provider: redact_provider_health_text(surface, &cfg.name),
        status: status.to_string(),
        message: redact_provider_health_text(surface, &result.message),
        remediation: redact_provider_health_text(surface, &result.login_command),
        can_reauth: result.can_reauth,
    }
}

fn push_reauth_output_line(lines: &mut VecDeque<String>, line: &str) {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return;
    }
    let bounded = if trimmed.len() > MAX_REAUTH_OUTPUT_BYTES {
        let mut end = MAX_REAUTH_OUTPUT_BYTES;
        while !trimmed.is_char_boundary(end) {
            end -= 1;
        }
        trimmed[..end].to_string()
    } else {
        trimmed.to_string()
    };
    lines.push_back(bounded);
    while lines.len() > MAX_REAUTH_OUTPUT_LINES {
        lines.pop_front();
    }
    let mut total_bytes: usize = lines.iter().map(|s| s.len() + 1).sum();
    while total_bytes > MAX_REAUTH_OUTPUT_BYTES && lines.len() > 1 {
        if let Some(removed) = lines.pop_front() {
            total_bytes = total_bytes.saturating_sub(removed.len() + 1);
        }
    }
}

fn current_reauth_snapshot(
    surface: &Surface,
) -> Result<(bool, Option<String>, Option<String>), String> {
    surface
        .open_codes
        .provider_reauth_state
        .lock()
        .map(|s| {
            let output = if s.in_progress && !s.output_lines.is_empty() {
                Some(
                    s.output_lines
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                        .join("\n"),
                )
            } else {
                None
            };
            (s.in_progress, s.last_error.clone(), output)
        })
        .map_err(|e| format!("provider_reauth_state lock poisoned: {e}"))
}

fn evaluate_provider_health(
    surface: &Surface,
    now: u64,
    force: bool,
) -> Result<ProviderHealthPayload, String> {
    let surface_model = surface.session.info().model;
    let dispatch_model = distinct_dispatch_model(surface, &surface_model);
    let custom_auth_checks = load_custom_auth_checks_for_surface(surface);
    if !force {
        if let Ok(guard) = surface.open_codes.provider_health_cache.lock() {
            if let Some(cached) = guard.as_ref() {
                if cached.surface_model == surface_model
                    && cached.dispatch_model == dispatch_model
                    && cached.custom_auth_checks == custom_auth_checks
                    && now >= cached.checked_at
                    && now - cached.checked_at < PROVIDER_HEALTH_CACHE_TTL_SECS
                {
                    let (reauth_in_progress, reauth_error, reauth_output) =
                        current_reauth_snapshot(surface)?;
                    let mut payload = cached.payload.clone();
                    payload.reauth_in_progress = reauth_in_progress;
                    payload.reauth_error = reauth_error;
                    payload.reauth_output = reauth_output;
                    return Ok(payload);
                }
            }
        }
    }
    let custom_checker = surface
        .open_codes
        .provider_health_checker
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let custom_auth_checker = surface
        .open_codes
        .custom_auth_checker
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let surface_status = check_single_provider(custom_checker.as_ref(), &surface_model);
    let mut entries = vec![provider_health_entry_from_status(
        surface,
        "surface",
        &surface_model,
        surface_status,
    )];
    if let Some(ref model) = dispatch_model {
        let dispatch_status = check_single_provider(custom_checker.as_ref(), model);
        entries.push(provider_health_entry_from_status(
            surface,
            "dispatch",
            model,
            dispatch_status,
        ));
    }
    match &custom_auth_checks {
        Ok(checks) => {
            for cfg in checks {
                let result =
                    check_single_custom_auth(custom_auth_checker.as_ref(), cfg, &surface.root);
                entries.push(custom_auth_entry_from_result(surface, cfg, result));
            }
        }
        Err(err) => {
            entries.push(ProviderHealthEntry {
                scope: "custom".to_string(),
                provider: "auth_checks".to_string(),
                status: "misconfigured".to_string(),
                message: redact_provider_health_text(surface, err),
                remediation: String::new(),
                can_reauth: false,
            });
        }
    }
    let primary = if entries[0].status != "healthy" {
        entries[0].clone()
    } else if let Some(unhealthy) = entries
        .iter()
        .skip(1)
        .find(|entry| entry.status != "healthy")
    {
        unhealthy.clone()
    } else {
        entries[0].clone()
    };
    if primary.status == "healthy" {
        if let Ok(mut state) = surface.open_codes.provider_reauth_state.lock() {
            if !state.in_progress {
                state.last_error = None;
            }
        }
    }
    let (reauth_in_progress, reauth_error, reauth_output) = current_reauth_snapshot(surface)?;
    let payload = ProviderHealthPayload {
        status: primary.status,
        provider: primary.provider,
        scope: primary.scope,
        message: primary.message,
        remediation: primary.remediation,
        can_reauth: primary.can_reauth,
        reauth_in_progress,
        reauth_error,
        reauth_output,
        providers: entries,
    };
    if let Ok(mut guard) = surface.open_codes.provider_health_cache.lock() {
        *guard = Some(CachedProviderHealth {
            surface_model,
            dispatch_model,
            custom_auth_checks,
            checked_at: now,
            payload: payload.clone(),
        });
    }
    Ok(payload)
}

fn handle_provider_health(surface: &Surface, req: &Request, now: u64) -> Response {
    let force = matches!(
        req.query_value("force"),
        Some("1") | Some("true") | Some("yes")
    );
    match evaluate_provider_health(surface, now, force) {
        Ok(payload) => Response::json(200, &payload.to_json()),
        Err(err) => json_error(500, err),
    }
}

fn truncate_reauth_output(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn run_host_reauth_command(program: &str, args: &[&str], display_cmd: &str) -> Result<(), String> {
    let mut cmd = std::process::Command::new(program);
    cmd.args(args);
    let timeout = Duration::from_secs(PROVIDER_REAUTH_TIMEOUT_SECS);
    match blyte_provider::gemini::output_with_timeout(&mut cmd, timeout) {
        Ok(output) if output.status.success() => Ok(()),
        Ok(output) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let stdout = String::from_utf8_lossy(&output.stdout);
            let detail = if !stderr.trim().is_empty() {
                truncate_reauth_output(&stderr, 400)
            } else if !stdout.trim().is_empty() {
                truncate_reauth_output(&stdout, 400)
            } else {
                String::new()
            };
            let code = output
                .status
                .code()
                .map(|c| format!("exit code {c}"))
                .unwrap_or_else(|| "terminated by signal".to_string());
            if detail.is_empty() {
                Err(format!("`{display_cmd}` failed ({code})"))
            } else {
                Err(format!("`{display_cmd}` failed ({code}): {detail}"))
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::TimedOut => Err(format!(
            "`{display_cmd}` timed out after {} seconds",
            PROVIDER_REAUTH_TIMEOUT_SECS
        )),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Err(format!(
            "`{program}` not found in PATH; run `{display_cmd}` manually"
        )),
        Err(err) => Err(format!("failed to start `{display_cmd}`: {err}")),
    }
}

fn run_host_provider_reauth(provider: &str) -> Result<(), String> {
    match canonical_reauth_provider(provider) {
        Some("vertex") => run_host_reauth_command(
            "gcloud",
            &["auth", "application-default", "login"],
            blyte_provider::health::GCLOUD_ADC_RECOVERY_COMMAND,
        ),
        Some("chatgpt") => run_host_reauth_command(
            "codex",
            &["login"],
            blyte_provider::health::CHATGPT_RECOVERY_COMMAND,
        ),
        _ => Err(format!(
            "provider `{provider}` does not support browser re-authentication"
        )),
    }
}

fn parse_reauth_provider_from_body(body: &[u8]) -> Result<Option<String>, String> {
    if body.iter().all(|b| b.is_ascii_whitespace()) {
        return Ok(None);
    }
    let val: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "invalid JSON body".to_string())?;
    let obj = val
        .as_object()
        .ok_or_else(|| "request body must be a JSON object".to_string())?;
    match obj.get("provider") {
        None | Some(serde_json::Value::Null) => Ok(None),
        Some(serde_json::Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                Err("provider must not be empty".to_string())
            } else {
                Ok(Some(trimmed.to_string()))
            }
        }
        Some(_) => Err("provider must be a string".to_string()),
    }
}

enum ReauthTarget {
    Builtin(&'static str),
    Custom(crate::config::CustomAuthCheckConfig),
}

impl ReauthTarget {
    fn provider_name(&self) -> &str {
        match self {
            Self::Builtin(name) => name,
            Self::Custom(cfg) => cfg.name.as_str(),
        }
    }
}

fn resolve_custom_reauth_target(
    name: &str,
    custom_checks: &[crate::config::CustomAuthCheckConfig],
) -> Option<ReauthTarget> {
    let trimmed = name.trim();
    custom_checks
        .iter()
        .find(|cfg| cfg.name.trim() == trimmed && !cfg.login.trim().is_empty())
        .cloned()
        .map(ReauthTarget::Custom)
}

fn resolve_entry_reauth_target(
    scope: &str,
    provider: &str,
    custom_checks: &[crate::config::CustomAuthCheckConfig],
) -> Option<ReauthTarget> {
    if scope == "custom" {
        resolve_custom_reauth_target(provider, custom_checks)
    } else {
        canonical_reauth_provider(provider).map(ReauthTarget::Builtin)
    }
}

fn handle_post_provider_reauth(surface: &Surface, req: &Request, now: u64) -> Response {
    let requested = match parse_reauth_provider_from_body(&req.body) {
        Ok(provider) => provider,
        Err(err) => return json_error(400, &err),
    };
    let (custom_checks, custom_checks_err) = match load_custom_auth_checks_for_surface(surface) {
        Ok(checks) => (checks, None),
        Err(err) => (Vec::new(), Some(err)),
    };
    let explicit_target = if let Some(ref raw) = requested {
        if let Some(canonical) = canonical_reauth_provider(raw) {
            Some(ReauthTarget::Builtin(canonical))
        } else if let Some(cfg) = custom_checks
            .iter()
            .find(|cfg| cfg.name.trim() == raw.trim())
        {
            if cfg.login.trim().is_empty() {
                let safe = redact_provider_health_text(surface, raw);
                return json_error(
                    400,
                    format!("auth check `{safe}` has no login command configured"),
                );
            }
            Some(ReauthTarget::Custom(cfg.clone()))
        } else if let Some(ref err) = custom_checks_err {
            return json_error(500, redact_provider_health_text(surface, err));
        } else {
            let safe = redact_provider_health_text(surface, raw);
            return json_error(
                400,
                format!("provider `{safe}` does not support browser re-authentication"),
            );
        }
    } else {
        None
    };

    if let Ok(state) = surface.open_codes.provider_reauth_state.lock() {
        if state.in_progress {
            return json_error(409, "provider re-authentication is already in progress");
        }
    }

    let target = match explicit_target {
        Some(t) => t,
        None => {
            let health = match evaluate_provider_health(surface, now, false) {
                Ok(payload) => payload,
                Err(err) => return json_error(500, err),
            };
            let inferred = if health.status != "healthy" {
                resolve_entry_reauth_target(&health.scope, &health.provider, &custom_checks)
                    .or_else(|| {
                        health
                            .providers
                            .iter()
                            .filter(|e| e.status != "healthy")
                            .find_map(|e| {
                                resolve_entry_reauth_target(&e.scope, &e.provider, &custom_checks)
                            })
                    })
            } else {
                resolve_entry_reauth_target(&health.scope, &health.provider, &custom_checks)
            };
            match inferred {
                Some(t) => t,
                None => {
                    return json_error(
                        400,
                        format!(
                            "provider `{}` does not support browser re-authentication",
                            redact_provider_health_text(surface, &health.provider)
                        ),
                    );
                }
            }
        }
    };

    {
        let mut state = match surface.open_codes.provider_reauth_state.lock() {
            Ok(guard) => guard,
            Err(_) => return json_error(500, "provider re-authentication state unavailable"),
        };
        if state.in_progress {
            return json_error(409, "provider re-authentication is already in progress");
        }
        state.in_progress = true;
        state.last_error = None;
        state.output_lines.clear();
    }

    let reauth_state = Arc::clone(&surface.open_codes.provider_reauth_state);
    let health_cache = Arc::clone(&surface.open_codes.provider_health_cache);
    let custom_runner = surface
        .open_codes
        .provider_reauth_runner
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let custom_login_runner = surface
        .open_codes
        .custom_auth_login_runner
        .lock()
        .ok()
        .and_then(|g| g.clone());
    let mcp = Arc::clone(&surface.mcp);
    let root = surface.root.clone();
    let token = surface.token.clone();
    let message_credential = surface.message_credential.clone();
    let response_provider = redact_provider_health_text(surface, target.provider_name());

    let spawn_result = std::thread::Builder::new()
        .name("blyte-provider-reauth".to_string())
        .spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match target {
                ReauthTarget::Builtin(provider_name) => match custom_runner {
                    Some(runner) => runner(provider_name),
                    None => run_host_provider_reauth(provider_name),
                },
                ReauthTarget::Custom(cfg) => match custom_login_runner {
                    Some(runner) => {
                        runner(&cfg, &root, crate::auth_checks::DEFAULT_AUTH_LOGIN_TIMEOUT)
                    }
                    None => {
                        let reauth_state_cb = Arc::clone(&reauth_state);
                        let mcp_cb = Arc::clone(&mcp);
                        let root_cb = root.clone();
                        let token_cb = token.clone();
                        let cred_cb = message_credential.clone();
                        crate::auth_checks::run_custom_auth_login_streaming(
                            &cfg,
                            &root,
                            crate::auth_checks::DEFAULT_AUTH_LOGIN_TIMEOUT,
                            move |line| {
                                let safe = redact_provider_health_text_parts(
                                    &mcp_cb, &root_cb, &token_cb, &cred_cb, line,
                                );
                                if let Ok(mut state) = reauth_state_cb.lock() {
                                    if state.in_progress {
                                        push_reauth_output_line(&mut state.output_lines, &safe);
                                    }
                                }
                            },
                        )
                    }
                },
            }));
            let outcome = match result {
                Ok(res) => res,
                Err(_) => Err("provider re-authentication panicked unexpectedly".to_string()),
            };
            let redacted_err = match outcome {
                Ok(()) => None,
                Err(raw_err) => Some(redact_provider_health_text_parts(
                    &mcp,
                    &root,
                    &token,
                    &message_credential,
                    &raw_err,
                )),
            };
            if let Ok(mut cache) = health_cache.lock() {
                *cache = None;
            }
            if let Ok(mut state) = reauth_state.lock() {
                state.in_progress = false;
                state.last_error = redacted_err;
                state.output_lines.clear();
            }
        });

    if let Err(err) = spawn_result {
        if let Ok(mut state) = surface.open_codes.provider_reauth_state.lock() {
            state.in_progress = false;
            state.last_error = Some(format!("failed to start re-authentication thread: {err}"));
            state.output_lines.clear();
        }
        return json_error(500, "failed to start provider re-authentication");
    }

    Response::json(
        202,
        &serde_json::json!({
            "started": true,
            "provider": response_provider,
        }),
    )
}

#[derive(Clone, Copy)]
enum ApiGetHandler {
    Session,
    Summary,
    Events,
    Stream,
    Models,
    Runs,
    Requests,
    Map,
    Files,
    FoldersComplete,
    GitChanges,
    GitDiff,
    RunDiff,
    RunLog,
    Usage,
    ProviderHealth,
}

const API_GET_ROUTES: &[(&str, ApiGetHandler)] = &[
    ("/api/session", ApiGetHandler::Session),
    ("/api/session/summary", ApiGetHandler::Summary),
    ("/api/session/events", ApiGetHandler::Events),
    ("/api/session/stream", ApiGetHandler::Stream),
    ("/api/models", ApiGetHandler::Models),
    ("/api/runs", ApiGetHandler::Runs),
    ("/api/requests", ApiGetHandler::Requests),
    ("/api/map", ApiGetHandler::Map),
    ("/api/files", ApiGetHandler::Files),
    ("/api/folders/complete", ApiGetHandler::FoldersComplete),
    ("/api/git/changes", ApiGetHandler::GitChanges),
    ("/api/git/diff", ApiGetHandler::GitDiff),
    ("/api/runs/{id}/diff", ApiGetHandler::RunDiff),
    ("/api/runs/{id}/log", ApiGetHandler::RunLog),
    ("/api/usage", ApiGetHandler::Usage),
    ("/api/health/provider", ApiGetHandler::ProviderHealth),
];

pub fn authenticated_api_get_routes() -> Vec<&'static str> {
    let mut routes: Vec<&'static str> =
        API_GET_ROUTES.iter().map(|(pattern, _)| *pattern).collect();
    routes.push("/api/mcp/servers");
    routes
}

fn match_api_get_route<'a>(pattern: &str, path: &'a str) -> Option<Option<&'a str>> {
    if let Some((prefix, suffix)) = pattern.split_once("{id}") {
        let rest = path.strip_prefix(prefix)?;
        let id = rest.strip_suffix(suffix)?;
        if !id.is_empty() && !id.contains('/') {
            return Some(Some(id));
        }
        None
    } else if pattern == path {
        Some(None)
    } else {
        None
    }
}

fn handle_post_open_code(surface: &Surface, now: u64) -> Response {
    match surface.open_codes.issue(now) {
        Ok(code) => Response::json(200, &serde_json::json!({ "code": code })),
        Err(e) => json_error(500, e),
    }
}

fn handle_post_open(surface: &Surface, req: &Request, now: u64) -> Response {
    let forbidden = Response {
        status: 403,
        content_type: "application/json",
        body: b"{}".to_vec(),
        headers: Vec::new(),
    };
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(&req.body) else {
        return forbidden;
    };
    let Some(code) = value.get("code").and_then(|v| v.as_str()) else {
        return forbidden;
    };
    match surface.open_codes.redeem(code, now) {
        Ok(true) => Response::json(200, &serde_json::json!({ "token": surface.token })),
        Ok(false) => forbidden,
        Err(e) => json_error(500, e),
    }
}

pub fn route(surface: &Surface, req: &Request, now: u64) -> Response {
    route_inner(surface, None, req, now, None, None)
}

pub fn route_arc(surface: &Arc<Surface>, req: &Request, now: u64) -> Response {
    route_inner(surface, Some(surface), req, now, None, None)
}

struct ProxyPath<'a> {
    surface_id: &'a str,
    rest: &'a str,
    is_session_stream: bool,
}

enum ParsedProxyPath<'a> {
    Valid(ProxyPath<'a>),
    NotFound,
    BadRequest(&'static str),
}

fn parse_proxy_path(path: &str) -> ParsedProxyPath<'_> {
    let Some(after_prefix) = path.strip_prefix("/api/proxy/") else {
        return ParsedProxyPath::NotFound;
    };
    let Some((surface_id, remainder)) = after_prefix.split_once('/') else {
        return ParsedProxyPath::NotFound;
    };
    if surface_id.is_empty() {
        return ParsedProxyPath::NotFound;
    }
    if surface_id.contains(['\r', '\n', '\0']) {
        return ParsedProxyPath::BadRequest("invalid surface id in proxy path");
    }
    let Some(rest) = remainder.strip_prefix("api/") else {
        return ParsedProxyPath::NotFound;
    };
    if rest.is_empty() {
        return ParsedProxyPath::NotFound;
    }
    if rest.contains(['\r', '\n', '\0']) {
        return ParsedProxyPath::BadRequest("invalid characters in proxy path");
    }
    for segment in rest.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            return ParsedProxyPath::BadRequest("invalid path segment in proxy path");
        }
    }
    if rest == "proxy" || rest.starts_with("proxy/") {
        return ParsedProxyPath::BadRequest("nested proxy requests are not allowed");
    }
    ParsedProxyPath::Valid(ProxyPath {
        surface_id,
        rest,
        is_session_stream: rest == "session/stream",
    })
}

fn percent_encode_proxy_component(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &byte in input.as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            out.push(byte as char);
        } else {
            out.push('%');
            out.push(HEX[(byte >> 4) as usize] as char);
            out.push(HEX[(byte & 0x0f) as usize] as char);
        }
    }
    out
}

fn build_proxy_upstream_target(rest: &str, query: &[(String, String)]) -> String {
    let mut out = String::from("/api/");
    for (idx, segment) in rest.split('/').enumerate() {
        if idx > 0 {
            out.push('/');
        }
        out.push_str(&percent_encode_proxy_component(segment));
    }
    let mut first_query = true;
    for (key, value) in query {
        if key == "token" {
            continue;
        }
        out.push(if first_query { '?' } else { '&' });
        first_query = false;
        out.push_str(&percent_encode_proxy_component(key));
        out.push('=');
        out.push_str(&percent_encode_proxy_component(value));
    }
    out
}

struct ResolvedProxyTarget {
    surface_id: String,
    port: u16,
    token: String,
    upstream_target: String,
    is_session_stream: bool,
}

fn resolve_proxy_target(surface: &Surface, req: &Request) -> Result<ResolvedProxyTarget, Response> {
    let parsed = parse_proxy_path(&req.path);
    let is_stream_get = matches!(
        parsed,
        ParsedProxyPath::Valid(ProxyPath {
            is_session_stream: true,
            ..
        })
    ) && req.method == "GET";

    let authorized = if is_stream_get {
        has_valid_stream_token(surface, req)
    } else {
        has_valid_proxy_token(surface, req)
    };
    if !authorized {
        return Err(json_error(
            403,
            "missing or invalid surface token; open the page from the URL blyte printed",
        ));
    }

    let target_path = match parsed {
        ParsedProxyPath::Valid(p) => p,
        ParsedProxyPath::NotFound => {
            return Err(json_error(404, format!("not found: {}", req.path)))
        }
        ParsedProxyPath::BadRequest(msg) => return Err(json_error(400, msg)),
    };

    if !matches!(req.method.as_str(), "GET" | "POST" | "DELETE")
        || (target_path.is_session_stream && req.method != "GET")
    {
        return Err(method_not_allowed(req));
    }

    let Some(entry) = surface
        .lookup_live_surface(target_path.surface_id)
        .map_err(|e| json_error(500, e))?
    else {
        return Err(json_error(
            404,
            format!("no running surface with id {}", target_path.surface_id),
        ));
    };

    if blyte_agent::sandbox::validate_surface_id(&entry.id).is_err() || entry.port == 0 {
        return Err(json_error(
            404,
            format!("no running surface with id {}", target_path.surface_id),
        ));
    }

    let token = if entry.id == surface.surface_id {
        surface.token.clone()
    } else {
        read_peer_surface_token_for(surface, &entry).map_err(|e| json_error(502, e))?
    };
    if token.is_empty() || token.contains(['\r', '\n']) {
        return Err(json_error(
            502,
            format!("surface {} has no usable token", entry.name),
        ));
    }

    let upstream_target = build_proxy_upstream_target(target_path.rest, &req.query);
    Ok(ResolvedProxyTarget {
        surface_id: entry.id,
        port: entry.port,
        token,
        upstream_target,
        is_session_stream: target_path.is_session_stream,
    })
}

fn forward_proxy_buffered(req: &Request, target: &ResolvedProxyTarget, bearer: &str) -> Response {
    let mut headers: Vec<(&str, &str)> = vec![
        ("Authorization", bearer),
        (TOKEN_HEADER, target.token.as_str()),
    ];
    if let Some(content_type) = req
        .header_values("Content-Type")
        .next()
        .map(str::trim)
        .filter(|ct| !ct.is_empty() && !ct.contains(['\r', '\n']))
    {
        headers.push(("Content-Type", content_type));
    }
    match crate::http::proxy_loopback_buffered(
        target.port,
        &req.method,
        &target.upstream_target,
        &headers,
        &req.body,
    ) {
        Ok(resp) => resp,
        Err(err) => {
            crate::surface_registry::invalidate_live_entry_cache(&target.surface_id);
            json_error(502, err)
        }
    }
}

fn handle_proxy_handled(surface: &Surface, req: &Request) -> HandledResponse {
    let target = match resolve_proxy_target(surface, req) {
        Ok(t) => t,
        Err(resp) => return HandledResponse::Buffered(resp),
    };
    let bearer = format!("Bearer {}", target.token);
    if target.is_session_stream {
        let headers = [
            ("Authorization", bearer.as_str()),
            (TOKEN_HEADER, target.token.as_str()),
            ("Accept", "text/event-stream"),
        ];
        match crate::http::proxy_loopback_sse(target.port, &target.upstream_target, &headers) {
            Ok(handled) => handled,
            Err(err) => {
                crate::surface_registry::invalidate_live_entry_cache(&target.surface_id);
                HandledResponse::Buffered(json_error(502, err))
            }
        }
    } else {
        HandledResponse::Buffered(forward_proxy_buffered(req, &target, &bearer))
    }
}

fn handle_proxy_buffered(surface: &Surface, req: &Request) -> Response {
    let target = match resolve_proxy_target(surface, req) {
        Ok(t) => t,
        Err(resp) => return resp,
    };
    let bearer = format!("Bearer {}", target.token);
    forward_proxy_buffered(req, &target, &bearer)
}

fn route_handled_inner(
    surface: &Surface,
    surface_arc: Option<&Arc<Surface>>,
    req: &Request,
    now: u64,
    stop_trigger: Option<&StopTrigger>,
    reload_trigger: Option<&ReloadTrigger>,
) -> HandledResponse {
    if req.path == "/api/session/stream" {
        if !has_valid_stream_token(surface, req) {
            return HandledResponse::Buffered(json_error(
                403,
                "missing or invalid surface token; open the page from the URL blyte printed",
            ));
        }
        if req.method != "GET" {
            return HandledResponse::Buffered(method_not_allowed(req));
        }
        return handle_session_stream_sse(surface);
    }
    if req.path.starts_with("/api/proxy/") {
        return handle_proxy_handled(surface, req);
    }
    HandledResponse::Buffered(route_inner(
        surface,
        surface_arc,
        req,
        now,
        stop_trigger,
        reload_trigger,
    ))
}

fn route_inner(
    surface: &Surface,
    surface_arc: Option<&Arc<Surface>>,
    req: &Request,
    now: u64,
    stop_trigger: Option<&StopTrigger>,
    reload_trigger: Option<&ReloadTrigger>,
) -> Response {
    if req.path == "/api/peer/messages" && req.method == "POST" {
        if !has_valid_message_credential(surface, req) {
            return json_error(403, "missing or invalid message credential");
        }
        return handle_post_peer_message(surface, req, reload_trigger);
    }

    if req.path.starts_with("/api/proxy/") {
        return handle_proxy_buffered(surface, req);
    }

    let is_health_get = req.path == "/api/health" && req.method == "GET";
    let is_open_post = req.path == "/api/open" && req.method == "POST";
    let is_stream_get = req.path == "/api/session/stream" && req.method == "GET";
    if (req.path.starts_with("/api/") || req.method == "POST" || req.method == "DELETE")
        && !is_health_get
        && !is_open_post
        && !(is_stream_get && has_valid_stream_token(surface, req))
        && !has_valid_token(surface, req)
    {
        return json_error(
            403,
            "missing or invalid surface token; open the page from the URL blyte printed",
        );
    }

    if let Some((status, content_type, body)) = crate::dashboard::shared_asset(&req.path) {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return Response {
            status,
            content_type,
            body,
            headers: Vec::new(),
        };
    }

    let assets = surface_assets();
    if req.path == assets.css.path {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return surface_asset_response(&assets.css, req);
    }
    if req.path == assets.js.path {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return surface_asset_response(&assets.js, req);
    }

    if req.path == "/" || req.path == "/index.html" {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return surface_shell_response(req);
    }

    if req.path == "/usage" {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return Response::html(USAGE_HTML.as_bytes().to_vec());
    }

    if req.path == "/api/health" {
        if req.method != "GET" {
            return method_not_allowed(req);
        }
        return health_response(surface);
    }

    for &(pattern, handler) in API_GET_ROUTES {
        if let Some(id) = match_api_get_route(pattern, &req.path) {
            if req.method != "GET" {
                return method_not_allowed(req);
            }
            return match handler {
                ApiGetHandler::Session => session_response(surface, now),
                ApiGetHandler::Summary => handle_get_session_summary(surface),
                ApiGetHandler::Events => handle_events(surface, req),
                ApiGetHandler::Stream => handle_session_stream_buffered(surface),
                ApiGetHandler::Models => handle_models(surface),
                ApiGetHandler::Runs => handle_runs(surface, now),
                ApiGetHandler::Requests => handle_requests(surface),
                ApiGetHandler::Map => handle_map(surface),
                ApiGetHandler::Files => handle_files(surface, req, now),
                ApiGetHandler::FoldersComplete => handle_folders_complete(req),
                ApiGetHandler::GitChanges => handle_git_changes(surface),
                ApiGetHandler::GitDiff => handle_git_diff(surface, req),
                ApiGetHandler::RunDiff => handle_run_diff(surface, id.unwrap_or("")),
                ApiGetHandler::RunLog => handle_run_log(surface, id.unwrap_or(""), req, now),
                ApiGetHandler::Usage => handle_usage(req, now),
                ApiGetHandler::ProviderHealth => handle_provider_health(surface, req, now),
            };
        }
    }

    match req.path.as_str() {
        "/api/health/provider/reauth" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_provider_reauth(surface, req, now)
        }
        "/api/open" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_open(surface, req, now)
        }
        "/api/surfaces" => {
            if req.method != "GET" {
                return method_not_allowed(req);
            }
            handle_surfaces(surface)
        }
        "/api/surfaces/start" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_start_surface(req)
        }
        "/api/surfaces/stop" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surfaces_stop(surface, req, stop_trigger)
        }
        "/api/surfaces/reload-all" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surfaces_reload_all(surface, reload_trigger)
        }
        "/api/session/cancel" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_session_cancel(surface)
        }
        "/api/session/stop" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_stop(surface, stop_trigger)
        }
        "/api/stop" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_api_stop(surface, req, stop_trigger)
        }
        "/api/reload" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_reload(surface, reload_trigger)
        }
        "/api/shell" | "/api/session/shell" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_shell(surface, req, reload_trigger)
        }
        "/api/session/shell/background" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_shell_background(surface)
        }
        "/api/session/clear" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_clear(surface, reload_trigger)
        }
        "/api/session/open-codes" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_open_code(surface, now)
        }
        "/api/session/messages" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_message(surface, req, reload_trigger)
        }
        "/api/session/attachments" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_attachment(surface, req)
        }
        "/api/session/model" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_model(surface, req, now)
        }
        "/api/session/effort" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_effort(surface, req, now)
        }
        "/api/session/seen" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_seen(surface)
        }
        "/api/session/summary/refresh" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_session_summary_refresh(surface, reload_trigger)
        }
        "/api/runs/changed" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_runs_changed(surface)
        }
        "/api/surface/web" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surface_web(surface, req)
        }
        "/api/surface/browser" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surface_browser(surface, req)
        }
        "/api/surface/mode" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surface_mode(surface, req)
        }
        "/api/surface/yolo" => {
            if req.method != "POST" {
                return method_not_allowed(req);
            }
            handle_post_surface_yolo(surface, req)
        }
        "/api/mcp/servers" => match req.method.as_str() {
            "GET" => handle_mcp_list_servers(surface),
            "POST" => handle_mcp_add_server(surface, req),
            _ => method_not_allowed(req),
        },
        path => {
            if let Some(rest) = path.strip_prefix("/api/mcp/servers/") {
                if !rest.is_empty() && !rest.contains('/') {
                    if req.method != "DELETE" {
                        return method_not_allowed(req);
                    }
                    return handle_mcp_remove_server(surface, rest);
                }
                if let Some((name, action)) = rest.split_once('/') {
                    if !name.is_empty() {
                        if let Some(tool_rest) = action.strip_prefix("tools/") {
                            if let Some(raw_tool) = tool_rest.strip_suffix("/approval") {
                                if !raw_tool.is_empty() && !raw_tool.contains('/') {
                                    let Some(decoded_name) = percent_decode_path_segment(name)
                                    else {
                                        return json_error(
                                            400,
                                            "invalid percent-encoded server name",
                                        );
                                    };
                                    let Some(decoded_tool) = percent_decode_path_segment(raw_tool)
                                    else {
                                        return json_error(
                                            400,
                                            "invalid percent-encoded tool name",
                                        );
                                    };
                                    if !decoded_name.is_empty() && !decoded_tool.is_empty() {
                                        if req.method != "POST" {
                                            return method_not_allowed(req);
                                        }
                                        return handle_mcp_tool_approval(
                                            surface,
                                            &decoded_name,
                                            &decoded_tool,
                                            req,
                                        );
                                    }
                                }
                            }
                        }
                        if !action.contains('/') {
                            if req.method != "POST" {
                                return method_not_allowed(req);
                            }
                            return match action {
                                "remove" => handle_mcp_remove_server(surface, name),
                                "toggle" => handle_mcp_toggle_server(surface, name, req),
                                "approval" => handle_mcp_approval_server(surface, name, req),
                                "oauth" => handle_mcp_oauth_server(surface, name, req),
                                "trust" => handle_mcp_trust_server(surface, name),
                                "reconnect" => handle_mcp_reconnect_server(surface, name),
                                "auth" => handle_mcp_auth_server(surface, name),
                                "logout" => handle_mcp_logout_server(surface, name),
                                _ => json_error(404, "not found"),
                            };
                        }
                    }
                }
            }
            if let Some(rest) = path.strip_prefix("/api/session/shell/") {
                if let Some(raw_job_id) = rest.strip_suffix("/kill") {
                    if !raw_job_id.is_empty() && !raw_job_id.contains('/') {
                        let Some(job_id) = percent_decode_path_segment(raw_job_id) else {
                            return json_error(400, "invalid percent-encoded job_id");
                        };
                        if !job_id.is_empty() {
                            if req.method != "POST" {
                                return method_not_allowed(req);
                            }
                            return handle_post_shell_kill(surface, &job_id);
                        }
                    }
                }
            }
            if let Some(id) = path.strip_prefix("/api/session/attachments/") {
                if !id.is_empty() && !id.contains('/') {
                    if req.method != "GET" {
                        return method_not_allowed(req);
                    }
                    return handle_get_attachment(surface, id);
                }
            }
            if let Some(id) = path.strip_prefix("/api/session/approvals/") {
                if !id.is_empty() && !id.contains('/') {
                    if req.method != "POST" {
                        return method_not_allowed(req);
                    }
                    return handle_post_approval(surface, id, req);
                }
            }
            if let Some(rest) = path.strip_prefix("/api/session/queue/") {
                if let Some(raw_seq) = rest.strip_suffix("/cancel") {
                    if !raw_seq.is_empty() && !raw_seq.contains('/') {
                        if req.method != "POST" {
                            return method_not_allowed(req);
                        }
                        return handle_cancel_queued(surface, raw_seq);
                    }
                } else if !rest.is_empty() && !rest.contains('/') {
                    if req.method != "DELETE" {
                        return method_not_allowed(req);
                    }
                    return handle_cancel_queued(surface, rest);
                }
            }
            if let Some(rest) = path.strip_prefix("/api/runs/") {
                if let Some(id) = rest.strip_suffix("/decision") {
                    if !id.is_empty() && !id.contains('/') {
                        if req.method != "POST" {
                            return method_not_allowed(req);
                        }
                        return handle_run_decision(surface, surface_arc, id, req, now);
                    }
                }
                if let Some(id) = rest.strip_suffix("/undo") {
                    if !id.is_empty() && !id.contains('/') {
                        if req.method != "POST" {
                            return method_not_allowed(req);
                        }
                        return handle_run_undo(surface, id);
                    }
                }
                if let Some(id) = rest.strip_suffix("/ask") {
                    if !id.is_empty() && !id.contains('/') {
                        if req.method != "POST" {
                            return method_not_allowed(req);
                        }
                        return handle_run_ask(surface, id, req);
                    }
                }
            }
            if let Some(rest) = path.strip_prefix("/api/requests/") {
                if let Some(id) = rest.strip_suffix("/push") {
                    if req.method != "POST" {
                        return method_not_allowed(req);
                    }
                    return handle_request_push(surface, id);
                }
                if let Some(id) = rest.strip_suffix("/pull-request") {
                    if req.method != "POST" {
                        return method_not_allowed(req);
                    }
                    return handle_request_pull_request(surface, id, req);
                }
                if let Some(id) = rest.strip_suffix("/archive") {
                    if req.method != "POST" {
                        return method_not_allowed(req);
                    }
                    return handle_request_archive(surface, id, now);
                }
                if let Some(id) = rest.strip_suffix("/unarchive") {
                    if req.method != "POST" {
                        return method_not_allowed(req);
                    }
                    return handle_request_unarchive(surface, id);
                }
            }
            json_error(404, format!("not found: {}", req.path))
        }
    }
}

enum GitToplevel {
    Repository(PathBuf),
    NotARepository,
}

fn find_git_toplevel(dir: &Path) -> Result<GitToplevel, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--show-toplevel"])
        .env("LC_ALL", "C")
        .current_dir(dir)
        .output()
        .map_err(|e| format!("failed to run git rev-parse --show-toplevel: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        if stderr.contains("not a git repository (or any") {
            return Ok(GitToplevel::NotARepository);
        }
        let detail = stderr.trim();
        if detail.is_empty() {
            return Err(format!("not inside a git repository ({})", dir.display()));
        }
        return Err(format!(
            "not inside a git repository ({}): {detail}",
            dir.display()
        ));
    }
    let path_str = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if path_str.is_empty() {
        return Err(format!("not inside a git repository ({})", dir.display()));
    }
    Ok(GitToplevel::Repository(PathBuf::from(path_str)))
}

pub(crate) fn is_repository(root: &Path) -> Result<bool, String> {
    match find_git_toplevel(root)? {
        GitToplevel::Repository(_) => Ok(true),
        GitToplevel::NotARepository => Ok(false),
    }
}

fn resolve_denied_path(denied: &Path) -> Result<PathBuf, String> {
    let mut probe = denied;
    let mut tail = Vec::new();
    loop {
        match probe.canonicalize() {
            Ok(mut resolved) => {
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                ) =>
            {
                let Some(name) = probe.file_name() else {
                    return Err(format!("cannot canonicalize {}: {e}", denied.display()));
                };
                let Some(parent) = probe.parent() else {
                    return Err(format!("cannot canonicalize {}: {e}", denied.display()));
                };
                tail.push(name.to_os_string());
                probe = parent;
            }
            Err(e) => {
                return Err(format!("cannot canonicalize {}: {e}", denied.display()));
            }
        }
    }
}

pub fn check_linux_non_repo_root(root: &Path, home: &Path) -> Result<(), String> {
    let root_canon = root
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize {}: {e}", root.display()))?;
    let home_canon = home
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize home directory {}: {e}", home.display()))?;
    for denied in blyte_agent::sandbox::read_denied(&home_canon) {
        let denied_canon = resolve_denied_path(&denied)?;
        if denied.starts_with(&root_canon) || denied_canon.starts_with(&root_canon) {
            return Err(format!(
                "on Linux a surface cannot start in {}: it contains {}, which the sandbox could not keep unreadable; start it in a subfolder",
                root_canon.display(),
                denied.display()
            ));
        }
    }
    if home_canon.starts_with(&root_canon) {
        return Err(format!(
            "on Linux a surface cannot start in {}: it contains {}, which the sandbox could not keep unreadable; start it in a subfolder",
            root_canon.display(),
            home_canon.display()
        ));
    }
    Ok(())
}

pub fn check_linux_non_repo_root_for_env(
    root: &Path,
    home: Option<&std::ffi::OsStr>,
) -> Result<(), String> {
    let home = home.filter(|h| !h.is_empty()).ok_or_else(|| {
        format!(
            "cannot check whether {} contains protected paths on Linux: HOME is not set",
            root.display()
        )
    })?;
    check_linux_non_repo_root(root, Path::new(home))
}

fn resolve_main_checkout(worktree_root: &Path) -> Result<PathBuf, String> {
    let out = Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ])
        .current_dir(worktree_root)
        .output()
        .map_err(|_| {
            format!(
                "cannot find the main checkout of {}",
                worktree_root.display()
            )
        })?;
    if !out.status.success() {
        return Err(format!(
            "cannot find the main checkout of {}",
            worktree_root.display()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let (Some(git_dir), Some(common_dir)) = (lines.next(), lines.next()) else {
        return Err(format!(
            "cannot find the main checkout of {}",
            worktree_root.display()
        ));
    };
    let git_dir_path = PathBuf::from(git_dir.trim());
    let common_dir_path = PathBuf::from(common_dir.trim());
    let git_dir_canon = git_dir_path
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize {}: {e}", git_dir_path.display()))?;
    let common_dir_canon = common_dir_path
        .canonicalize()
        .map_err(|e| format!("cannot canonicalize {}: {e}", common_dir_path.display()))?;
    if git_dir_canon == common_dir_canon {
        return worktree_root
            .canonicalize()
            .map_err(|e| format!("cannot canonicalize {}: {e}", worktree_root.display()));
    }
    let main = crate::config::main_checkout(worktree_root).ok_or_else(|| {
        format!(
            "cannot find the main checkout of {}",
            worktree_root.display()
        )
    })?;
    main.canonicalize()
        .map_err(|e| format!("cannot canonicalize {}: {e}", main.display()))
}

pub(crate) fn resolve_folder(folder: &Path) -> Result<PathBuf, String> {
    match find_git_toplevel(folder)? {
        GitToplevel::Repository(worktree_root) => resolve_main_checkout(&worktree_root),
        GitToplevel::NotARepository => folder
            .canonicalize()
            .map_err(|e| format!("cannot canonicalize {}: {e}", folder.display())),
    }
}

fn current_branch(main_checkout: &Path) -> Result<Option<String>, String> {
    match find_git_toplevel(main_checkout)? {
        GitToplevel::NotARepository => return Ok(None),
        GitToplevel::Repository(_) => {}
    }
    if let Ok(out) = Command::new("git")
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(main_checkout)
        .output()
    {
        if out.status.success() {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !branch.is_empty() {
                return Ok(Some(branch));
            }
        }
    }
    if let Ok(out) = Command::new("git")
        .args(["symbolic-ref", "--short", "HEAD"])
        .current_dir(main_checkout)
        .output()
    {
        if out.status.success() {
            let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
            if !branch.is_empty() {
                return Ok(Some(branch));
            }
        }
    }
    Err(format!(
        "cannot read the current branch of {}",
        main_checkout.display()
    ))
}

fn repo_name_for(root: &Path) -> Result<String, String> {
    root.file_name()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .ok_or_else(|| format!("cannot determine repository name for {}", root.display()))
}

fn now_duration() -> Result<Duration, String> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| format!("system clock is before Unix epoch: {e}"))
}

fn new_session_id(nanos: u128) -> String {
    let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("surface-{}-{nanos}-{seq}", std::process::id())
}

pub fn open_browser_in(open_in: OpenIn, url: &str) {
    crate::open_window::open_url(open_in, url);
}

fn resolve_initial_model(config: &ReplConfig) -> String {
    if let Some(m) = config.model.as_deref().filter(|s| !s.trim().is_empty()) {
        return m.to_string();
    }
    if let Ok(m) = std::env::var("BLYTE_MODEL") {
        if !m.trim().is_empty() {
            return m;
        }
    }
    if let Ok(p) = blyte_provider::resolve_provider(None) {
        return p.model_id();
    }
    "gemini-3.8-flash-high".to_string()
}

static SIGNAL_STOP: AtomicBool = AtomicBool::new(false);
static SIGNAL_INTERRUPT: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn handle_shutdown_signal(_: libc::c_int) {
    SIGNAL_STOP.store(true, Ordering::Relaxed);
}

#[cfg(unix)]
extern "C" fn handle_interrupt_signal(_: libc::c_int) {
    SIGNAL_INTERRUPT.store(true, Ordering::Relaxed);
}

fn ensure_token_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        if let Some(parent) = dir.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        match builder.create(dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                    .map_err(|e| format!("cannot set permissions on {}: {e}", dir.display()))?;
            }
            Err(e) => return Err(format!("cannot create {}: {e}", dir.display())),
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir_all(dir).map_err(|e| format!("cannot create {}: {e}", dir.display()))
    }
}

fn write_token_file(token_file_path: &Path, token: &str) -> Result<(), String> {
    let token_dir = token_file_path
        .parent()
        .ok_or_else(|| format!("invalid token path {}", token_file_path.display()))?;
    ensure_token_dir(token_dir)?;
    let seq = SESSION_COUNTER.fetch_add(1, Ordering::Relaxed);
    let tmp_path = token_dir.join(format!(".surface.token.{}.{seq}.tmp", std::process::id()));
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        opts.mode(0o600);
    }
    let mut file = opts
        .open(&tmp_path)
        .map_err(|e| format!("cannot create {}: {e}", token_file_path.display()))?;
    if let Err(e) = writeln!(file, "{token}") {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("cannot write {}: {e}", token_file_path.display()));
    }
    drop(file);
    if let Err(e) = std::fs::rename(&tmp_path, token_file_path) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(format!("cannot write {}: {e}", token_file_path.display()));
    }
    Ok(())
}

struct TokenFileGuard {
    path: Option<PathBuf>,
}

impl TokenFileGuard {
    fn new(path: PathBuf) -> Self {
        Self { path: Some(path) }
    }

    fn disarm(&mut self) {
        self.path = None;
    }
}

impl Drop for TokenFileGuard {
    fn drop(&mut self) {
        if let Some(ref path) = self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}

struct RegistryEntryGuard {
    dir: PathBuf,
    id: String,
}

impl Drop for RegistryEntryGuard {
    fn drop(&mut self) {
        let _ = crate::surface_registry::remove_entry(&self.dir, &self.id);
    }
}

struct PrivateTmpDirGuard {
    path: PathBuf,
}

impl Drop for PrivateTmpDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

struct PublishToolGuard;

impl PublishToolGuard {
    fn install(surface: Arc<Surface>) -> Self {
        blyte_agent::tools::set_publish_tool(Some(Arc::new(
            crate::requests::SurfacePublishTool::new(surface),
        )));
        Self
    }
}

impl Drop for PublishToolGuard {
    fn drop(&mut self) {
        blyte_agent::tools::set_publish_tool(None);
    }
}

struct LandToolGuard;

impl LandToolGuard {
    fn install(surface: Arc<Surface>) -> Self {
        blyte_agent::tools::set_land_tool(Some(Arc::new(crate::land::SurfaceLandTool::new(
            surface,
        ))));
        Self
    }
}

impl Drop for LandToolGuard {
    fn drop(&mut self) {
        blyte_agent::tools::set_land_tool(None);
    }
}

pub struct FrontEndContext {
    pub surface: Arc<Surface>,
    pub take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
}

pub type FrontEnd = Box<dyn FnOnce(FrontEndContext) -> i32 + Send>;

struct FrontEndSpec {
    front: FrontEnd,
    take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
}

#[derive(Clone, Copy)]
enum FrontEndOutcome {
    Exited(i32),
    Panicked,
}

struct StopControl<S> {
    should_stop: S,
    trigger: StopTrigger,
}

fn atomic_stop_control(stop: Arc<AtomicBool>) -> StopControl<impl Fn() -> bool> {
    let stop_trigger_flag = Arc::clone(&stop);
    StopControl {
        should_stop: move || stop.load(Ordering::Acquire),
        trigger: Arc::new(move || stop_trigger_flag.store(true, Ordering::Release)),
    }
}

pub fn run(args: &SurfaceArgs, config: ReplConfig) -> i32 {
    SIGNAL_STOP.store(false, Ordering::Relaxed);
    #[cfg(unix)]
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }
    let open_in = args.open_in;
    let mut opener = |url: &str| open_browser_in(open_in, url);
    let stop_control = StopControl {
        should_stop: || SIGNAL_STOP.load(Ordering::Acquire),
        trigger: Arc::new(|| SIGNAL_STOP.store(true, Ordering::Release)),
    };
    run_inner(
        args,
        config,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        &mut opener,
        stop_control,
        None,
        None,
    )
}

pub fn run_terminal(args: &SurfaceArgs, config: ReplConfig) -> i32 {
    run_with_front_end(
        args,
        config,
        Box::new(|ctx| {
            let stdin = std::io::stdin();
            let input_is_terminal = std::io::IsTerminal::is_terminal(&stdin);
            let mut stdout = std::io::stdout();
            let root = ctx.surface.root.clone();
            let options = crate::terminal_front::TerminalOptions {
                input_is_terminal,
                settle: Duration::from_secs(3),
                take_interrupt: ctx.take_interrupt,
                runs_working: Arc::new(move || crate::surfaces_cmd::count_running_runs(&root)),
            };
            crate::terminal_front::run_terminal_front(
                &ctx.surface.session,
                Box::new(std::io::BufReader::new(stdin)),
                &mut stdout,
                options,
            )
        }),
    )
}

pub fn run_with_front_end(args: &SurfaceArgs, config: ReplConfig, front: FrontEnd) -> i32 {
    SIGNAL_STOP.store(false, Ordering::Relaxed);
    SIGNAL_INTERRUPT.store(false, Ordering::Relaxed);
    #[cfg(unix)]
    unsafe {
        libc::signal(
            libc::SIGINT,
            handle_interrupt_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGTERM,
            handle_shutdown_signal as *const () as libc::sighandler_t,
        );
    }
    let mut opener = |_: &str| {};
    let stop_control = StopControl {
        should_stop: || SIGNAL_STOP.load(Ordering::Acquire),
        trigger: Arc::new(|| SIGNAL_STOP.store(true, Ordering::Release)),
    };
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(|| SIGNAL_INTERRUPT.swap(false, Ordering::AcqRel));
    run_inner(
        args,
        config,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
        &mut opener,
        stop_control,
        None,
        Some(FrontEndSpec {
            front,
            take_interrupt,
        }),
    )
}

pub fn run_with_hooks(
    args: &SurfaceArgs,
    config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    opener: &mut dyn FnMut(&str),
    stop: Arc<AtomicBool>,
) -> i32 {
    run_inner(
        args,
        config,
        out,
        err,
        opener,
        atomic_stop_control(stop),
        None,
        None,
    )
}

pub type RunnerFactory = Box<
    dyn FnOnce(
        &ReplConfig,
        Arc<dyn blyte_agent::approval::Approver>,
    ) -> Result<(Box<dyn PromptRunner>, Option<PathBuf>), String>,
>;

pub fn run_with_runner(
    args: &SurfaceArgs,
    config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    opener: &mut dyn FnMut(&str),
    stop: Arc<AtomicBool>,
    runner: Box<dyn PromptRunner>,
) -> i32 {
    run_inner(
        args,
        config,
        out,
        err,
        opener,
        atomic_stop_control(stop),
        Some(Box::new(|_, _| Ok((runner, None)))),
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn run_with_front_end_and_runner(
    args: &SurfaceArgs,
    config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stop: Arc<AtomicBool>,
    take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
    runner: Box<dyn PromptRunner>,
    front: FrontEnd,
) -> i32 {
    let mut opener = |_: &str| {};
    run_inner(
        args,
        config,
        out,
        err,
        &mut opener,
        atomic_stop_control(stop),
        Some(Box::new(|_, _| Ok((runner, None)))),
        Some(FrontEndSpec {
            front,
            take_interrupt,
        }),
    )
}

pub fn run_with_runner_factory(
    args: &SurfaceArgs,
    config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    opener: &mut dyn FnMut(&str),
    stop: Arc<AtomicBool>,
    factory: RunnerFactory,
) -> i32 {
    run_inner(
        args,
        config,
        out,
        err,
        opener,
        atomic_stop_control(stop),
        Some(factory),
        None,
    )
}

struct ReconcileTimerGuard {
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ReconcileTimerGuard {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn spawn_reconcile_timer(surface: Arc<Surface>) -> ReconcileTimerGuard {
    let stop = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop);
    let handle = std::thread::spawn(move || {
        let mut after = surface.session.info().last_seq;
        let mut next_tick = Instant::now();
        let mut next_mcp_sync = Instant::now() + MCP_DISK_SYNC_INTERVAL;
        let mut seen_errors: HashSet<String> = HashSet::new();
        while !thread_stop.load(Ordering::Acquire) {
            let now = Instant::now();
            let wait = if surface.reconcile_requested.load(Ordering::Acquire) {
                Duration::ZERO
            } else {
                next_tick
                    .saturating_duration_since(now)
                    .min(next_mcp_sync.saturating_duration_since(now))
                    .min(RECONCILE_POLL_WAIT)
            };
            let entries = surface.session.entries_after(after, wait);
            let mut went_idle = false;
            for entry in entries {
                after = entry.seq;
                if matches!(entry.body, EntryBody::Idle { .. }) {
                    went_idle = true;
                }
            }
            if thread_stop.load(Ordering::Acquire) {
                break;
            }
            let requested = surface.reconcile_requested.swap(false, Ordering::AcqRel);
            if went_idle || requested || Instant::now() >= next_tick {
                match now_duration().and_then(|d| reconcile_runs(&surface, d.as_secs())) {
                    Ok((_, errors)) => match surface.record_reconcile_errors(&errors) {
                        Ok(recorded) => {
                            for msg in recorded {
                                eprintln!("blyte: {msg}");
                            }
                        }
                        Err(e) => {
                            if seen_errors.insert(e.clone()) {
                                eprintln!("blyte: {e}");
                            }
                        }
                    },
                    Err(e) => {
                        if seen_errors.insert(e.clone()) {
                            eprintln!("blyte: {e}");
                        }
                    }
                }
                next_tick = Instant::now() + RECONCILE_SAFETY_NET_INTERVAL;
            }
            if Instant::now() >= next_mcp_sync {
                let _ = surface.mcp.sync_from_disk_if_changed();
                next_mcp_sync = Instant::now() + MCP_DISK_SYNC_INTERVAL;
            }
        }
    });
    ReconcileTimerGuard {
        stop,
        handle: Some(handle),
    }
}

/// Checks `entries_path` during `--resume` for an unconsumed `ContextReset` and clears any
/// persisted conversation if present, propagating read/parse errors instead of swallowing them.
pub fn apply_resume_context_reset(
    entries_path: &Path,
    loaded_conversation: &mut Option<crate::conversation_store::LoadedConversation>,
    conversation_store: &mut crate::conversation_store::ConversationStore,
    model: &str,
) -> Result<bool, String> {
    if !entries_path.exists() {
        return Ok(false);
    }
    if crate::session::has_unconsumed_context_reset_in_file(entries_path)? {
        *loaded_conversation = None;
        conversation_store.rewrite(Some(model), None, &[])?;
        return Ok(true);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
fn run_inner<S>(
    args: &SurfaceArgs,
    mut config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    opener: &mut dyn FnMut(&str),
    stop_control: StopControl<S>,
    custom_runner: Option<RunnerFactory>,
    front_end: Option<FrontEndSpec>,
) -> i32
where
    S: Fn() -> bool,
{
    let StopControl {
        should_stop,
        trigger: stop_trigger,
    } = stop_control;
    let (main_checkout, is_repo) = match find_git_toplevel(&config.repo_root) {
        Ok(GitToplevel::Repository(worktree_root)) => {
            let main = match resolve_main_checkout(&worktree_root) {
                Ok(m) => m,
                Err(e) => {
                    let _ = writeln!(err, "blyte: {e}");
                    return 1;
                }
            };
            let same_checkout = match (worktree_root.canonicalize(), main.canonicalize()) {
                (Ok(a), Ok(b)) => a == b,
                _ => worktree_root == main,
            };
            if !same_checkout {
                let _ = writeln!(
                    err,
                    "blyte: started in a linked worktree ({}); this surface works in the main checkout {}",
                    worktree_root.display(),
                    main.display()
                );
                let _ = err.flush();
            }
            (main, true)
        }
        Ok(GitToplevel::NotARepository) => {
            let canonical = match config.repo_root.canonicalize() {
                Ok(c) => c,
                Err(e) => {
                    let _ = writeln!(
                        err,
                        "blyte: cannot canonicalize {}: {e}",
                        config.repo_root.display()
                    );
                    return 1;
                }
            };
            (canonical, false)
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let repo = match repo_name_for(&main_checkout) {
        Ok(r) => r,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    #[cfg(target_os = "linux")]
    if !is_repo {
        if let Err(e) =
            check_linux_non_repo_root_for_env(&main_checkout, std::env::var_os("HOME").as_deref())
        {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    }

    let state_dir = match crate::surface_registry::state_dir() {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let registry_dir = state_dir.join("surfaces");

    let record_listing =
        match crate::surface_dir::list_records_for_root(&main_checkout, Some(&state_dir)) {
            Ok(listing) => listing,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                return 1;
            }
        };
    crate::surface_registry::report_unreadable(&record_listing.unreadable, err);
    let mut running = Vec::new();
    let mut stopped = Vec::new();
    for located in record_listing.records {
        if crate::surface_dir::is_running(&located.record) {
            running.push(located);
        } else {
            stopped.push(located);
        }
    }

    let live_registry = match crate::surface_registry::live_entries(&registry_dir) {
        Ok(listing) => {
            crate::surface_registry::report_unreadable(&listing.unreadable, err);
            listing.entries
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let mut running_names: Vec<String> = running.iter().map(|r| r.record.name.clone()).collect();
    for entry in &live_registry {
        if !running_names.iter().any(|n| n == &entry.name) {
            running_names.push(entry.name.clone());
        }
    }

    let (surface_id, surface_name, surface_record_dir) = if let Some(ref target) = args.resume {
        if let Some(located) = running
            .iter()
            .find(|r| r.record.id == *target || r.record.name == *target)
        {
            let _ = writeln!(
                err,
                "blyte: surface {target} is already running (port {})",
                located.record.port
            );
            return 1;
        }
        let stopped_matches: Vec<&crate::surface_dir::LocatedRecord> = stopped
            .iter()
            .filter(|r| r.record.id == *target || r.record.name == *target)
            .collect();
        if stopped_matches.is_empty() {
            let _ = writeln!(
                err,
                "blyte: no stopped surface named {target} in {}",
                main_checkout.display()
            );
            return 1;
        }
        if stopped_matches.len() > 1 {
            let ids: Vec<&str> = stopped_matches
                .iter()
                .map(|r| r.record.id.as_str())
                .collect();
            let _ = writeln!(
                err,
                "blyte: more than one stopped surface is named {target}; resume by id: {}",
                ids.join(", ")
            );
            return 1;
        }
        let located = stopped_matches[0];
        if running_names.iter().any(|n| n == &located.record.name) {
            let _ = writeln!(
                err,
                "blyte: a running surface is already named {}; stop it or resume by another name",
                located.record.name
            );
            return 1;
        }
        let record_dir = if is_repo {
            match crate::surface_dir::migrate_folder_surface_to_repo(
                &state_dir,
                &main_checkout,
                &located.record.id,
            ) {
                Ok(true) => crate::surface_dir::surface_dir(&main_checkout, &located.record.id),
                Ok(false) => located.dir.clone(),
                Err(e) => {
                    let _ = writeln!(err, "blyte: {e}");
                    return 1;
                }
            }
        } else {
            located.dir.clone()
        };
        (
            located.record.id.clone(),
            located.record.name.clone(),
            record_dir,
        )
    } else {
        let id = match crate::surface_dir::new_surface_id() {
            Ok(id) => id,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                return 1;
            }
        };
        let name = match crate::surface_dir::pick_name(&repo, args.name.as_deref(), &running_names)
        {
            Ok(name) => name,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                return 1;
            }
        };
        let record_dir = if is_repo {
            crate::surface_dir::surface_dir(&main_checkout, &id)
        } else {
            let store = match crate::surface_dir::folder_store(&state_dir, &main_checkout) {
                Ok(store) => store,
                Err(e) => {
                    let _ = writeln!(err, "blyte: {e}");
                    return 1;
                }
            };
            store.join("surfaces").join(&id)
        };
        (id, name, record_dir)
    };

    let branch = match current_branch(&main_checkout) {
        Ok(b) => b,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    config.converse = true;
    config.repo_root = main_checkout.clone();

    let is_resume = args.resume.is_some();
    let model = resolve_initial_model(&config);
    let conversation_path = match crate::conversation_store::conversation_path_for_id(&surface_id) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            let _ = err.flush();
            return 1;
        }
    };
    let (mut conversation_store, mut loaded_conversation) = if is_resume {
        match crate::conversation_store::ConversationStore::load(conversation_path) {
            Ok(pair) => pair,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                let _ = err.flush();
                return 1;
            }
        }
    } else {
        match crate::conversation_store::ConversationStore::new_for_fresh(conversation_path) {
            Ok(store) => (store, None),
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                let _ = err.flush();
                return 1;
            }
        }
    };
    if is_resume {
        let entries_path = surface_record_dir.join("entries.jsonl");
        if let Err(e) = apply_resume_context_reset(
            &entries_path,
            &mut loaded_conversation,
            &mut conversation_store,
            &model,
        ) {
            let _ = writeln!(err, "blyte: {e}");
            let _ = err.flush();
            return 1;
        }
    }
    let (resume_memory, needs_digest_rewrite) = match loaded_conversation.as_mut() {
        Some(loaded) if !loaded.messages.is_empty() => {
            if crate::conversation_store::digest_for_provider_in_memory(loaded, &model) {
                (crate::session::ResumeMemoryState::Summarized, true)
            } else {
                (crate::session::ResumeMemoryState::Loaded, false)
            }
        }
        _ => (crate::session::ResumeMemoryState::NotLoaded, false),
    };

    let started_dur = match now_duration() {
        Ok(d) => d,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let started_at = started_dur.as_secs();
    let session_id = new_session_id(started_dur.as_nanos());
    if std::env::var("BLYTE_SESSION")
        .map(|v| v.is_empty())
        .unwrap_or(true)
    {
        std::env::set_var("BLYTE_SESSION", &session_id);
    }
    std::env::set_var(crate::usage_log::SURFACE_ID_ENV, &surface_id);
    std::env::set_var(crate::usage_log::SURFACE_NAME_ENV, &surface_name);

    let token_file_path = match blyte_agent::sandbox::surface_token_path_for_id(&surface_id) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let reuse_token_requested = std::env::var_os(RELOAD_REUSE_TOKEN_ENV).is_some();
    if reuse_token_requested {
        std::env::remove_var(RELOAD_REUSE_TOKEN_ENV);
    }
    let token = if is_resume && reuse_token_requested {
        match read_reused_token_file(&token_file_path) {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                return 1;
            }
        }
    } else {
        match generate_token() {
            Ok(t) => t,
            Err(e) => {
                let _ = writeln!(err, "blyte: {e}");
                return 1;
            }
        }
    };
    let message_credential = match generate_token() {
        Ok(t) => t,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };

    let bind_addr = format!("127.0.0.1:{}", args.port);
    let listener = match TcpListener::bind(&bind_addr) {
        Ok(l) => l,
        Err(e) => {
            let _ = writeln!(err, "blyte: failed to bind {bind_addr}: {e}");
            return 1;
        }
    };
    let actual_port = match listener.local_addr() {
        Ok(a) => a.port(),
        Err(e) => {
            let _ = writeln!(err, "blyte: failed to read listener address: {e}");
            return 1;
        }
    };

    if let Err(e) = write_token_file(&token_file_path, &token) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    let mut token_guard = TokenFileGuard::new(token_file_path.clone());

    let message_file_path = match blyte_agent::sandbox::surface_message_path_for_id(&surface_id) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    if let Err(e) = write_token_file(&message_file_path, &message_credential) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    let _message_guard = TokenFileGuard::new(message_file_path);

    let mut starting_dir_guard = if is_resume {
        StartingDirGuard { dir: None }
    } else {
        if let Err(e) = crate::surface_dir::prepare_starting_dir(&surface_record_dir) {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
        StartingDirGuard {
            dir: Some(surface_record_dir.clone()),
        }
    };
    let attachments_dir = match prepare_attachments_dir(&surface_record_dir) {
        Ok(p) => p,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            return 1;
        }
    };
    let mut read_roots = blyte_agent::tools::read_roots();
    if !read_roots.iter().any(|p| p == &attachments_dir) {
        read_roots.push(attachments_dir.clone());
        blyte_agent::tools::set_read_roots(read_roots);
    }
    let original_allow_read = config.allow_read.clone();
    if !config.allow_read.iter().any(|p| p == &attachments_dir) {
        config.allow_read.push(attachments_dir);
    }
    let mcp = match crate::mcp::McpManager::from_default_paths(Some(&main_checkout)) {
        Ok(m) => Arc::new(m),
        Err(e) => {
            let _ = writeln!(err, "blyte: failed to load MCP configuration: {e}");
            let _ = err.flush();
            return 1;
        }
    };
    mcp.connect_all_in_background();
    let entries_log_path = surface_record_dir.join("entries.jsonl");
    blyte_agent::tools::set_blyte_surface(Some(surface_id.clone()));
    struct GlobalMcpToolsGuard {
        prev: Option<Arc<dyn blyte_agent::tools::McpToolAccess>>,
    }
    impl Drop for GlobalMcpToolsGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_global_mcp_tools(self.prev.take());
        }
    }
    struct GlobalWebToolsGuard {
        prev: Option<Arc<dyn blyte_agent::tools::WebToolAccess>>,
    }
    impl Drop for GlobalWebToolsGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_global_web_tools(self.prev.take());
        }
    }
    struct GlobalBrowserToolsGuard {
        prev: Option<Arc<dyn blyte_agent::tools::BrowserToolAccess>>,
    }
    impl Drop for GlobalBrowserToolsGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_global_browser_tools(self.prev.take());
        }
    }
    struct GlobalSummaryToolsGuard {
        prev: Option<Arc<dyn blyte_agent::tools::SummaryToolAccess>>,
    }
    impl Drop for GlobalSummaryToolsGuard {
        fn drop(&mut self) {
            blyte_agent::tools::set_global_summary_tools(self.prev.take());
        }
    }
    let (initial_web_enabled, initial_browser_enabled, initial_surface_cfg) =
        match crate::config::load_with_fallback(&main_checkout) {
            Ok(Some((cfg, _))) => (cfg.surface.web, cfg.surface.browser, cfg.surface),
            Ok(None) => (true, true, crate::config::SurfaceConfig::default()),
            Err(e) => {
                let _ = writeln!(err, "blyte: failed to load repository configuration: {e}");
                let _ = err.flush();
                return 1;
            }
        };
    let initial_mode = resolve_initial_permission_mode(args, &initial_surface_cfg);
    let web_enabled_flag = Arc::new(std::sync::atomic::AtomicBool::new(initial_web_enabled));
    let web_enabled_for_session = Arc::clone(&web_enabled_flag);
    let browser_enabled_flag =
        Arc::new(std::sync::atomic::AtomicBool::new(initial_browser_enabled));
    let browser_enabled_for_session = Arc::clone(&browser_enabled_flag);
    let browser_session = Arc::new(std::sync::Mutex::new(crate::browser::BrowserSession::new()));
    let browser_session_for_runner = Arc::clone(&browser_session);
    let mut _global_mcp_guard: Option<GlobalMcpToolsGuard> = None;
    let mut _global_web_guard: Option<GlobalWebToolsGuard> = None;
    let mut _global_browser_guard: Option<GlobalBrowserToolsGuard> = None;
    let mut _global_summary_guard: Option<GlobalSummaryToolsGuard> = None;
    let mut _private_tmp_guard: Option<PrivateTmpDirGuard> = None;
    let mcp_for_session = Arc::clone(&mcp);
    let session = match Session::try_start_with_log_and_resume_io(
        model,
        Some(entries_log_path),
        resume_memory,
        err,
        |approver| match custom_runner {
            Some(factory) => {
                let (runner, tmpdir) = factory(&config, approver)?;
                _private_tmp_guard = tmpdir.map(|path| PrivateTmpDirGuard { path });
                if needs_digest_rewrite {
                    if let Some(ref loaded) = loaded_conversation {
                        conversation_store.rewrite(
                            loaded.model.as_deref(),
                            loaded.goal.as_deref(),
                            &loaded.messages,
                        )?;
                    }
                }
                Ok(runner)
            }
            None => {
                let rewrite_payload = if needs_digest_rewrite {
                    loaded_conversation.clone()
                } else {
                    None
                };
                let approver_for_mcp = Arc::clone(&approver);
                let mut runner = AgentRunner::try_new_with_conversation(
                    &config,
                    approver,
                    None,
                    loaded_conversation,
                )?;
                _private_tmp_guard = runner.private_tmpdir().map(|path| PrivateTmpDirGuard {
                    path: path.to_path_buf(),
                });
                if let Some(ref loaded) = rewrite_payload {
                    conversation_store.rewrite(
                        loaded.model.as_deref(),
                        loaded.goal.as_deref(),
                        &loaded.messages,
                    )?;
                }
                let prev_global = blyte_agent::tools::global_mcp_tools()?;
                blyte_agent::tools::set_global_mcp_tools(Some(
                    mcp_for_session.tool_access(Some(approver_for_mcp)),
                ));
                _global_mcp_guard = Some(GlobalMcpToolsGuard { prev: prev_global });
                let prev_global_web = blyte_agent::tools::global_web_tools()?;
                blyte_agent::tools::set_global_web_tools(Some(Arc::new(
                    crate::web_tools::SurfaceWebTools::new(Arc::clone(&web_enabled_for_session)),
                )));
                _global_web_guard = Some(GlobalWebToolsGuard {
                    prev: prev_global_web,
                });
                let prev_global_browser = blyte_agent::tools::global_browser_tools()?;
                blyte_agent::tools::set_global_browser_tools(Some(Arc::new(
                    crate::session::SurfaceBrowserToolAccess::new(
                        Arc::clone(&browser_enabled_for_session),
                        Arc::clone(&browser_session_for_runner),
                    ),
                )));
                _global_browser_guard = Some(GlobalBrowserToolsGuard {
                    prev: prev_global_browser,
                });
                runner.set_conversation_store(conversation_store);
                runner.set_mcp_manager(Arc::clone(&mcp_for_session));
                runner.set_web_enabled_flag(Arc::clone(&web_enabled_for_session));
                runner.set_browser_enabled_flag(Arc::clone(&browser_enabled_for_session));
                runner.set_browser_session(Arc::clone(&browser_session_for_runner));
                Ok(Box::new(runner) as Box<dyn crate::session::PromptRunner>)
            }
        },
    ) {
        Ok(s) => {
            if let Err(e) = s.replace_web_enabled_flag(Arc::clone(&web_enabled_flag)) {
                let _ = writeln!(err, "blyte: {e}");
                let _ = err.flush();
                return 1;
            }
            if let Err(e) = s.replace_browser_enabled_flag(Arc::clone(&browser_enabled_flag)) {
                let _ = writeln!(err, "blyte: {e}");
                let _ = err.flush();
                return 1;
            }
            if let Err(e) = s.replace_browser_session(Arc::clone(&browser_session)) {
                let _ = writeln!(err, "blyte: {e}");
                let _ = err.flush();
                return 1;
            }
            match blyte_agent::tools::global_summary_tools() {
                Ok(prev_global_summary) => {
                    blyte_agent::tools::set_global_summary_tools(Some(Arc::new(
                        crate::session::SurfaceSummaryToolAccess::new(s.summary_store())
                            .with_mcp_manager(Some(Arc::clone(&mcp))),
                    )));
                    _global_summary_guard = Some(GlobalSummaryToolsGuard {
                        prev: prev_global_summary,
                    });
                }
                Err(e) => {
                    let _ = writeln!(err, "blyte: {e}");
                    let _ = err.flush();
                    return 1;
                }
            }
            s.set_mcp_manager(Arc::clone(&mcp));
            s.set_permission_mode(initial_mode);
            s
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            let _ = err.flush();
            return 1;
        }
    };
    let peer_tools_session = session.clone();
    blyte_agent::tools::set_peer_tools(Some(Arc::new(
        crate::tell::SurfacePeerTools {
            registry_dir: registry_dir.clone(),
            state_dir: Some(state_dir.clone()),
            surface_id: surface_id.clone(),
            surface_name: surface_name.clone(),
            repository: repo.clone(),
            root: Some(main_checkout.clone()),
            approver: Some(session.approver()),
            exe: None,
        }
        .into_tracked(move |delivery| {
            peer_tools_session.record_peer_identity(&delivery.surface_id, &delivery.surface_name);
        }),
    )));
    let runtime = match crate::surface_version::SurfaceRuntimeInfo::current() {
        Ok(info) => info,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            let _ = err.flush();
            return 1;
        }
    };
    let record = SurfaceRecord {
        id: surface_id.clone(),
        name: surface_name.clone(),
        pid: std::process::id(),
        port: actual_port,
        session_id: session_id.clone(),
        started_at,
    };
    if let Err(e) = crate::surface_dir::write_record_in(&surface_record_dir, &record) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    starting_dir_guard.disarm();
    let initial_state = session.info().state;
    let registry_entry = crate::surface_registry::RegistryEntry {
        id: surface_id.clone(),
        name: surface_name.clone(),
        root: main_checkout.clone(),
        branch,
        pid: std::process::id(),
        port: actual_port,
        started_at,
        doing: "idle".to_string(),
        state: initial_state,
        runtime: runtime.clone(),
    };
    if let Err(e) = crate::surface_registry::write_entry(&registry_dir, &registry_entry) {
        let _ = writeln!(err, "blyte: {e}");
        return 1;
    }
    let _registry_guard = RegistryEntryGuard {
        dir: registry_dir.clone(),
        id: surface_id.clone(),
    };
    let hook_dir = registry_dir.clone();
    let hook_entry = registry_entry.clone();
    let (activity_worker_guard, activity_tx) = match ActivitySyncWorker::start(
        move |(doing, state): (String, crate::surface_registry::SurfaceState)| {
            let branch = match current_branch(&hook_entry.root) {
                Ok(b) => b,
                Err(e) => {
                    eprintln!("blyte: {e}");
                    return;
                }
            };
            let entry = crate::surface_registry::RegistryEntry {
                branch,
                doing,
                state,
                ..hook_entry.clone()
            };
            if let Err(e) = crate::surface_registry::write_entry(&hook_dir, &entry) {
                eprintln!("blyte: {e}");
            }
        },
    ) {
        Ok(pair) => pair,
        Err(e) => {
            let _ = writeln!(err, "blyte: {e}");
            let _ = err.flush();
            return 1;
        }
    };
    session.set_activity_hook(Box::new(move |prompt, state| {
        let doing = match prompt {
            Some(text) => {
                let line = crate::surface_registry::first_line(text);
                if line.is_empty() {
                    "working".to_string()
                } else {
                    line
                }
            }
            None => "idle".to_string(),
        };
        if let Err(e) = activity_tx.push((doing, state)) {
            eprintln!("blyte: {e}");
        }
    }));

    if !is_repo {
        let _ = writeln!(
            err,
            "blyte: {} is not a git repository: runs edit this folder in place; combining and publishing are off",
            main_checkout.display()
        );
        let _ = err.flush();
    }

    let open_codes = OpenCodes::new();
    if let Err(e) = open_codes.set_cached_is_repo(&main_checkout, is_repo) {
        let _ = writeln!(err, "blyte: {e}");
        let _ = err.flush();
        return 1;
    }
    let url = format!("http://127.0.0.1:{actual_port}/#token={token}");
    let _ = writeln!(out, "blyte: surface {surface_name} at {url}");
    let _ = out.flush();
    if !args.no_open && front_end.is_none() {
        match issue_initial_open_code(&open_codes, now_duration()) {
            Ok(code) => {
                let open_url = format!("http://127.0.0.1:{actual_port}/#open={code}");
                opener(&open_url);
            }
            Err(e) => {
                let _ = writeln!(err, "blyte: failed to create open code: {e}");
                let _ = err.flush();
            }
        }
    }

    let stop_surface_name = surface_name.clone();
    let reload_surface_id = surface_id.clone();
    let reload_workdir = main_checkout.clone();
    let is_terminal = front_end.is_some();

    let surface = Arc::new(Surface {
        surface_id,
        surface_name,
        root: main_checkout,
        repo,
        session,
        session_id,
        started_at,
        runtime,
        days: args.days,
        token,
        message_credential,
        open_codes,
        requests: Arc::new(RequestsState::new()),
        publisher: Arc::new(RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    });

    let timer_guard = spawn_reconcile_timer(Arc::clone(&surface));
    let _publish_tool_guard = PublishToolGuard::install(Arc::clone(&surface));
    let _land_tool_guard = LandToolGuard::install(Arc::clone(&surface));

    let front_outcome = front_end.map(|spec| {
        let outcome = Arc::new(Mutex::new(None));
        let outcome_bg = Arc::clone(&outcome);
        let surface_bg = Arc::clone(&surface);
        let stop_trigger_bg = Arc::clone(&stop_trigger);
        std::thread::spawn(move || {
            let ctx = FrontEndContext {
                surface: surface_bg,
                take_interrupt: spec.take_interrupt,
            };
            let result =
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || (spec.front)(ctx)));
            let value = match result {
                Ok(code) => FrontEndOutcome::Exited(code),
                Err(_) => FrontEndOutcome::Panicked,
            };
            *outcome_bg.lock().unwrap_or_else(|e| e.into_inner()) = Some(value);
            stop_trigger_bg();
        });
        outcome
    });

    let reload_requested = Arc::new(AtomicBool::new(false));
    let reload_trigger = ReloadTrigger {
        requested: Arc::clone(&reload_requested),
        stop: Arc::clone(&stop_trigger),
    };
    let surface_for_reload = Arc::clone(&surface);

    let serve_result =
        crate::http::serve_until_handled(listener, should_stop, move |req| match now_duration() {
            Ok(d) => route_handled_inner(
                &surface,
                Some(&surface),
                req,
                d.as_secs(),
                Some(&stop_trigger),
                Some(&reload_trigger),
            ),
            Err(e) => HandledResponse::Buffered(json_error(500, e)),
        });

    if let Err(e) = surface_for_reload.session.close_browser() {
        let _ = writeln!(err, "blyte: {e}");
    }
    if let Err(e) = surface_for_reload.session.close_streams() {
        let _ = writeln!(err, "blyte: {e}");
    }
    drop(_land_tool_guard);
    drop(_publish_tool_guard);
    drop(timer_guard);
    if let Err(e) = surface_for_reload.join_combine_triggers() {
        let _ = writeln!(err, "blyte: {e}");
    }

    if serve_result.is_ok() && reload_requested.load(Ordering::SeqCst) {
        let current_model = surface_for_reload.session.info().model;
        let current_mode = surface_for_reload.session.permission_mode();
        let exec_path = surface_for_reload.runtime.binary_fingerprint.path.clone();
        drop(surface_for_reload);
        if let Err(e) = activity_worker_guard.finish() {
            let _ = writeln!(err, "blyte: {e}");
        }
        drop(_registry_guard);
        drop(_message_guard);
        drop(_private_tmp_guard);
        if let Err(e) = crate::surface_version::verify_executable(&exec_path) {
            let _ = writeln!(err, "blyte: reload failed: {e}");
            let _ = err.flush();
            return 1;
        }
        let reload_surface_args = surface_args_for_reload(args, current_mode);
        let reload_args = build_reload_args(
            &reload_surface_id,
            actual_port,
            &reload_surface_args,
            &config,
            &original_allow_read,
            &current_model,
            is_terminal,
        );
        let _ = writeln!(
            out,
            "blyte: reloading surface {stop_surface_name} with {}",
            exec_path.display()
        );
        let _ = out.flush();
        token_guard.disarm();
        return exec_reload(
            &exec_path,
            &reload_args,
            &reload_workdir,
            &token_file_path,
            err,
        );
    }

    drop(surface_for_reload);
    if let Err(e) = activity_worker_guard.finish() {
        let _ = writeln!(err, "blyte: {e}");
    }

    match serve_result {
        Ok(()) => {
            let _ = writeln!(
                out,
                "blyte: stopped surface {stop_surface_name}; resume with: blyte --resume {stop_surface_name}"
            );
            let _ = out.flush();
            match front_outcome
                .as_ref()
                .and_then(|o| *o.lock().unwrap_or_else(|e| e.into_inner()))
            {
                Some(FrontEndOutcome::Exited(code)) => code,
                Some(FrontEndOutcome::Panicked) => {
                    let _ = writeln!(err, "blyte: the front end stopped unexpectedly");
                    let _ = err.flush();
                    1
                }
                None => 0,
            }
        }
        Err(e) => {
            let _ = writeln!(err, "blyte: server error: {e}");
            1
        }
    }
}

fn issue_initial_open_code(
    open_codes: &OpenCodes,
    now: Result<Duration, String>,
) -> Result<String, String> {
    let now_secs = now?.as_secs();
    open_codes.issue(now_secs)
}

fn canonicalize_attachments_dir(attachments_dir: &Path) -> Result<PathBuf, String> {
    std::fs::canonicalize(attachments_dir).map_err(|e| {
        format!(
            "failed to canonicalize attachments directory {}: {e}",
            attachments_dir.display()
        )
    })
}

fn prepare_attachments_dir(surface_record_dir: &Path) -> Result<PathBuf, String> {
    let attachments_dir = crate::attachments::attachments_dir(surface_record_dir);
    std::fs::create_dir_all(&attachments_dir)
        .map_err(|e| format!("failed to create {}: {e}", attachments_dir.display()))?;
    canonicalize_attachments_dir(&attachments_dir)
}

struct StartingDirGuard {
    dir: Option<PathBuf>,
}

impl StartingDirGuard {
    fn disarm(&mut self) {
        self.dir = None;
    }
}

impl Drop for StartingDirGuard {
    fn drop(&mut self) {
        if let Some(ref dir) = self.dir {
            crate::surface_dir::cleanup_starting_dir(dir);
        }
    }
}

fn read_reused_token_file(path: &Path) -> Result<String, String> {
    let raw = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot reuse surface token from {}: {e}", path.display()))?;
    let token = raw.trim().to_string();
    if token.is_empty() {
        return Err(format!(
            "surface token file {} is empty; cannot reuse token on reload",
            path.display()
        ));
    }
    Ok(token)
}

/// Resolves the startup permission mode using precedence:
/// `--mode` > `--yolo` (`Auto`) > `cfg.effective_permission_mode()`.
pub fn resolve_initial_permission_mode(
    args: &SurfaceArgs,
    cfg: &crate::config::SurfaceConfig,
) -> crate::config::PermissionMode {
    if let Some(mode) = args.mode {
        mode
    } else if args.yolo {
        crate::config::PermissionMode::Auto
    } else {
        cfg.effective_permission_mode()
    }
}

pub fn surface_args_for_reload(
    args: &SurfaceArgs,
    current_mode: crate::config::PermissionMode,
) -> SurfaceArgs {
    let mut next = args.clone();
    next.mode = Some(current_mode);
    next.yolo = false;
    next
}

pub fn build_reload_args(
    surface_id: &str,
    port: u16,
    args: &SurfaceArgs,
    config: &ReplConfig,
    allow_read: &[PathBuf],
    current_model: &str,
    is_terminal: bool,
) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;

    let mut out: Vec<OsString> = vec![
        OsString::from("--resume"),
        OsString::from(surface_id),
        OsString::from("--port"),
        OsString::from(port.to_string()),
        OsString::from("--no-open"),
    ];
    if is_terminal {
        out.push(OsString::from("--terminal"));
    } else {
        out.push(OsString::from("--foreground"));
        let open_in = match args.open_in {
            OpenIn::App => "app",
            OpenIn::Browser => "browser",
        };
        out.push(OsString::from("--open-in"));
        out.push(OsString::from(open_in));
    }
    out.push(OsString::from("--days"));
    out.push(OsString::from(args.days.to_string()));
    if let Some(mode) = args.mode {
        out.push(OsString::from("--mode"));
        out.push(OsString::from(mode.as_str()));
    } else if args.yolo {
        out.push(OsString::from("--yolo"));
    }
    if !current_model.trim().is_empty() {
        out.push(OsString::from("--model"));
        out.push(OsString::from(current_model));
    }
    if let Some(ref dispatch_cmd) = config.dispatch_cmd {
        out.push(OsString::from("--converse"));
        out.push(OsString::from("--dispatch-cmd"));
        out.push(OsString::from(dispatch_cmd));
    } else if let Some(ref gate) = config.gate {
        out.push(OsString::from("--gate"));
        out.push(OsString::from(gate));
    }
    out.push(OsString::from("--context"));
    out.push(OsString::from(&config.context_strategy));
    if let Some(ref container) = config.container {
        out.push(OsString::from("--container"));
        out.push(OsString::from(container));
    }
    out.push(OsString::from("--max-turns"));
    out.push(OsString::from(config.max_turns.to_string()));
    out.push(OsString::from("--max-gates"));
    out.push(OsString::from(config.max_gates.to_string()));
    out.push(OsString::from(format!("--rollback={}", config.rollback)));
    if let Some(fold_budget) = config.fold_budget {
        out.push(OsString::from("--fold-budget"));
        out.push(OsString::from(fold_budget.to_string()));
    }
    out.push(OsString::from("--sandbox"));
    out.push(OsString::from(&config.sandbox));
    if let Some(ref network) = config.network {
        out.push(OsString::from("--network"));
        out.push(OsString::from(network));
    }
    for path in allow_read {
        out.push(OsString::from("--allow-read"));
        out.push(path.as_os_str().to_os_string());
    }
    for var in &config.pass_env {
        out.push(OsString::from("--pass-env"));
        out.push(OsString::from(var));
    }
    if let Some(cfg_path) = crate::config::explicit_config_path() {
        out.push(OsString::from("--config"));
        out.push(cfg_path.into_os_string());
    }
    out
}

pub fn build_detached_args(args: &SurfaceArgs, config: &ReplConfig) -> Vec<std::ffi::OsString> {
    use std::ffi::OsString;

    let mut out: Vec<OsString> = vec![
        OsString::from("--foreground"),
        OsString::from("--no-open"),
        OsString::from("--port"),
        OsString::from(args.port.to_string()),
    ];
    let open_in = match args.open_in {
        OpenIn::App => "app",
        OpenIn::Browser => "browser",
    };
    out.push(OsString::from("--open-in"));
    out.push(OsString::from(open_in));
    out.push(OsString::from("--days"));
    out.push(OsString::from(args.days.to_string()));
    if let Some(mode) = args.mode {
        out.push(OsString::from("--mode"));
        out.push(OsString::from(mode.as_str()));
    } else if args.yolo {
        out.push(OsString::from("--yolo"));
    }
    if let Some(ref resume) = args.resume {
        out.push(OsString::from("--resume"));
        out.push(OsString::from(resume));
    } else if let Some(ref name) = args.name {
        out.push(OsString::from("--name"));
        out.push(OsString::from(name));
    }
    if let Some(ref model) = config.model {
        if !model.trim().is_empty() {
            out.push(OsString::from("--model"));
            out.push(OsString::from(model));
        }
    }
    if let Some(ref dispatch_cmd) = config.dispatch_cmd {
        out.push(OsString::from("--converse"));
        out.push(OsString::from("--dispatch-cmd"));
        out.push(OsString::from(dispatch_cmd));
    } else if let Some(ref gate) = config.gate {
        out.push(OsString::from("--gate"));
        out.push(OsString::from(gate));
    }
    out.push(OsString::from("--context"));
    out.push(OsString::from(&config.context_strategy));
    if let Some(ref container) = config.container {
        out.push(OsString::from("--container"));
        out.push(OsString::from(container));
    }
    out.push(OsString::from("--max-turns"));
    out.push(OsString::from(config.max_turns.to_string()));
    out.push(OsString::from("--max-gates"));
    out.push(OsString::from(config.max_gates.to_string()));
    out.push(OsString::from(format!("--rollback={}", config.rollback)));
    if let Some(fold_budget) = config.fold_budget {
        out.push(OsString::from("--fold-budget"));
        out.push(OsString::from(fold_budget.to_string()));
    }
    out.push(OsString::from("--sandbox"));
    out.push(OsString::from(&config.sandbox));
    if let Some(ref network) = config.network {
        out.push(OsString::from("--network"));
        out.push(OsString::from(network));
    }
    for path in &config.allow_read {
        out.push(OsString::from("--allow-read"));
        out.push(path.as_os_str().to_os_string());
    }
    for var in &config.pass_env {
        out.push(OsString::from("--pass-env"));
        out.push(OsString::from(var));
    }
    if let Some(cfg_path) = crate::config::explicit_config_path() {
        out.push(OsString::from("--config"));
        out.push(cfg_path.into_os_string());
    }
    out
}

#[cfg(unix)]
fn exec_reload<W: Write + ?Sized>(
    exec_path: &Path,
    reload_args: &[std::ffi::OsString],
    workdir: &Path,
    token_file_path: &Path,
    err: &mut W,
) -> i32 {
    use std::os::unix::process::CommandExt;

    let exec_err = std::process::Command::new(exec_path)
        .args(reload_args)
        .current_dir(workdir)
        .env(RELOAD_REUSE_TOKEN_ENV, "1")
        .exec();
    let _ = std::fs::remove_file(token_file_path);
    let _ = writeln!(
        err,
        "blyte: failed to re-exec {}: {exec_err}",
        exec_path.display()
    );
    let _ = err.flush();
    1
}

#[cfg(not(unix))]
fn exec_reload<W: Write + ?Sized>(
    exec_path: &Path,
    reload_args: &[std::ffi::OsString],
    workdir: &Path,
    token_file_path: &Path,
    err: &mut W,
) -> i32 {
    match std::process::Command::new(exec_path)
        .args(reload_args)
        .current_dir(workdir)
        .env(RELOAD_REUSE_TOKEN_ENV, "1")
        .status()
    {
        Ok(status) => match status.code() {
            Some(code) => code,
            None => 1,
        },
        Err(e) => {
            let _ = std::fs::remove_file(token_file_path);
            let _ = writeln!(
                err,
                "blyte: failed to re-launch {}: {e}",
                exec_path.display()
            );
            let _ = err.flush();
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn canonicalize_attachments_dir_errors_when_missing() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist").join("attachments");
        let err = canonicalize_attachments_dir(&missing).unwrap_err();
        assert!(
            err.contains(&missing.display().to_string()),
            "expected error to name missing path, got: {err}"
        );
        assert!(err.contains("canonicalize"), "unexpected error: {err}");
    }

    #[cfg(unix)]
    #[test]
    fn canonicalize_attachments_dir_errors_on_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let dangling = dir.path().join("attachments");
        std::os::unix::fs::symlink(dir.path().join("missing-target"), &dangling).unwrap();
        let err = canonicalize_attachments_dir(&dangling).unwrap_err();
        assert!(
            err.contains(&dangling.display().to_string()),
            "expected error to name symlink path, got: {err}"
        );
        assert!(err.contains("canonicalize"), "unexpected error: {err}");
    }

    #[test]
    fn prepare_attachments_dir_errors_when_attachments_path_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        let blocker = crate::attachments::attachments_dir(dir.path());
        std::fs::write(&blocker, b"not a dir").unwrap();
        let err = prepare_attachments_dir(dir.path()).unwrap_err();
        assert!(
            err.contains(&blocker.display().to_string()),
            "expected error to name path, got: {err}"
        );
    }

    fn poisoned_open_codes() -> OpenCodes {
        let codes = OpenCodes::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = codes.entries.lock().unwrap();
            panic!("poison");
        }));
        codes
    }

    #[test]
    fn open_codes_issue_errors_when_lock_poisoned() {
        let codes = poisoned_open_codes();
        let err = codes.issue(100).unwrap_err();
        assert!(err.contains("open codes"), "unexpected error: {err}");
        assert!(err.contains("poison"), "unexpected error: {err}");
    }

    #[test]
    fn open_codes_redeem_errors_when_lock_poisoned() {
        let codes = poisoned_open_codes();
        let err = codes.redeem("some-code", 100).unwrap_err();
        assert!(err.contains("open codes"), "unexpected error: {err}");
        assert!(err.contains("poison"), "unexpected error: {err}");
    }

    #[test]
    fn issue_initial_open_code_errors_when_clock_fails() {
        let codes = OpenCodes::new();
        let err = issue_initial_open_code(
            &codes,
            Err("system clock is before Unix epoch: test".to_string()),
        )
        .unwrap_err();
        assert!(err.contains("system clock"), "unexpected error: {err}");
        assert!(codes.entries.lock().unwrap().is_empty());

        let code = issue_initial_open_code(&codes, Ok(Duration::from_secs(500))).unwrap();
        assert!(codes.redeem(&code, 500).unwrap());
    }

    fn poisoned_cached_repo_codes() -> OpenCodes {
        let codes = OpenCodes::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = codes.cached_is_repo.lock().unwrap();
            panic!("poison");
        }));
        codes
    }

    #[test]
    fn set_cached_is_repo_errors_when_lock_poisoned() {
        let codes = poisoned_cached_repo_codes();
        let dir = tempfile::tempdir().unwrap();
        let err = codes.set_cached_is_repo(dir.path(), true).unwrap_err();
        assert!(err.contains("cached_is_repo"), "unexpected error: {err}");
        assert!(err.contains("poison"), "unexpected error: {err}");
    }

    #[test]
    fn is_repository_cached_errors_when_lock_poisoned() {
        struct NoopRunner;
        impl crate::session::PromptRunner for NoopRunner {
            fn run(
                &mut self,
                _prompt: &str,
                _model: &str,
                _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let codes = poisoned_cached_repo_codes();
        let surface = Surface {
            surface_id: "s0000000000000001".to_string(),
            surface_name: "poison-test".to_string(),
            root: dir.path().to_path_buf(),
            repo: "poison-test".to_string(),
            session: Session::start(Box::new(NoopRunner), "test-model".to_string()),
            session_id: "sess-poison".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: codes,
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(dir.path())),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        };
        let err = surface.is_repository_cached().unwrap_err();
        assert!(err.contains("cached_is_repo"), "unexpected error: {err}");
        assert!(err.contains("poison"), "unexpected error: {err}");
    }

    fn poisoned_reconcile_errors_codes() -> OpenCodes {
        let codes = OpenCodes::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = codes.reconcile_errors.lock().unwrap();
            panic!("poison");
        }));
        codes
    }

    #[test]
    fn reconcile_errors_methods_and_handle_runs_fail_when_lock_poisoned() {
        struct NoopRunner;
        impl crate::session::PromptRunner for NoopRunner {
            fn run(
                &mut self,
                _prompt: &str,
                _model: &str,
                _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let init_status = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(dir.path())
            .status()
            .unwrap();
        assert!(init_status.success(), "git init failed");
        let codes = poisoned_reconcile_errors_codes();
        let surface = Surface {
            surface_id: "s0000000000000002".to_string(),
            surface_name: "reconcile-poison-test".to_string(),
            root: dir.path().to_path_buf(),
            repo: "reconcile-poison-test".to_string(),
            session: Session::start(Box::new(NoopRunner), "test-model".to_string()),
            session_id: "sess-reconcile-poison".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: codes,
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(dir.path())),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        };

        let batch_err = surface
            .record_reconcile_errors(&["combine trigger failed".to_string()])
            .unwrap_err();
        assert!(
            batch_err.contains("reconcile_errors"),
            "unexpected error: {batch_err}"
        );
        assert!(
            batch_err.contains("poison"),
            "unexpected error: {batch_err}"
        );

        let single_err = surface
            .record_reconcile_error("combine trigger failed")
            .unwrap_err();
        assert!(
            single_err.contains("reconcile_errors"),
            "unexpected error: {single_err}"
        );
        assert!(
            single_err.contains("poison"),
            "unexpected error: {single_err}"
        );

        let resp = handle_runs(&surface, 1_700_000_001);
        assert_eq!(resp.status, 500);
        let body = String::from_utf8_lossy(&resp.body);
        assert!(
            body.contains("reconcile_errors") && body.contains("poison"),
            "expected poisoned reconcile_errors 500 body, got: {body}"
        );
    }

    #[test]
    fn combine_triggers_errors_when_lock_poisoned() {
        let codes = OpenCodes::new();
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = codes.combine_triggers.lock().unwrap();
            panic!("poison");
        }));
        let dummy = std::thread::spawn(|| {});
        let track_err = codes.track_combine_trigger(dummy).unwrap_err();
        assert!(
            track_err.contains("combine triggers"),
            "unexpected error: {track_err}"
        );
        assert!(
            track_err.contains("poison"),
            "unexpected error: {track_err}"
        );

        let join_err = codes.join_combine_triggers().unwrap_err();
        assert!(
            join_err.contains("combine triggers"),
            "unexpected error: {join_err}"
        );
        assert!(join_err.contains("poison"), "unexpected error: {join_err}");
    }

    #[test]
    fn activity_sync_handle_push_and_worker_finish_error_when_lock_poisoned() {
        let (worker, handle) = ActivitySyncWorker::start(|_item: String| {}).unwrap();
        let shared = Arc::clone(&handle.shared);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = shared.0.lock().unwrap();
            panic!("poison");
        }));

        let push_err = handle.push("after-poison".to_string()).unwrap_err();
        assert!(
            push_err.contains("activity sync"),
            "unexpected error: {push_err}"
        );
        assert!(push_err.contains("poison"), "unexpected error: {push_err}");

        let finish_err = worker.finish().unwrap_err();
        assert!(
            finish_err.contains("activity sync"),
            "unexpected error: {finish_err}"
        );
        assert!(
            finish_err.contains("poison"),
            "unexpected error: {finish_err}"
        );
    }

    #[test]
    fn activity_sync_worker_errors_when_lock_poisoned_before_reacquire() {
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let release_rx = Mutex::new(release_rx);

        let (mut worker, handle) = ActivitySyncWorker::start(move |_item: String| {
            let _ = started_tx.send(());
            let _ = release_rx
                .lock()
                .unwrap()
                .recv_timeout(Duration::from_secs(5));
        })
        .unwrap();

        handle.push("trigger".to_string()).unwrap();
        started_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("worker started");

        let shared = Arc::clone(&handle.shared);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = shared.0.lock().unwrap();
            panic!("poison");
        }));
        release_tx.send(()).unwrap();

        let join_handle = worker.handle.take().expect("worker handle");
        worker.finished = true;
        let worker_err = join_handle.join().expect("no panic").unwrap_err();
        assert!(
            worker_err.contains("activity sync lock poisoned"),
            "unexpected worker error: {worker_err}"
        );
    }

    #[test]
    fn activity_sync_worker_errors_when_lock_poisoned_during_condvar_wait() {
        let (mut worker, handle) = ActivitySyncWorker::start(|_item: String| {}).unwrap();

        std::thread::sleep(Duration::from_millis(20));

        let shared = Arc::clone(&handle.shared);
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = shared.0.lock().unwrap();
            panic!("poison");
        }));
        shared.1.notify_all();

        let join_handle = worker.handle.take().expect("worker handle");
        worker.finished = true;
        let worker_err = join_handle.join().expect("no panic").unwrap_err();
        assert!(
            worker_err.contains("activity sync"),
            "unexpected worker error: {worker_err}"
        );
        assert!(
            worker_err.contains("poison"),
            "unexpected worker error: {worker_err}"
        );
    }

    #[test]
    fn format_sse_frame_errors_when_payload_serialization_fails() {
        struct FailingPayload;
        impl serde::Serialize for FailingPayload {
            fn serialize<S>(&self, _serializer: S) -> Result<S::Ok, S::Error>
            where
                S: serde::Serializer,
            {
                Err(serde::ser::Error::custom(
                    "simulated SSE serialization failure",
                ))
            }
        }

        let err = format_sse_frame("text_delta", &FailingPayload).unwrap_err();
        assert!(
            err.contains("text_delta") && err.contains("simulated SSE serialization failure"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn provider_reauth_snapshot_and_health_error_when_lock_poisoned() {
        struct NoopRunner;
        impl crate::session::PromptRunner for NoopRunner {
            fn run(
                &mut self,
                _prompt: &str,
                _model: &str,
                _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let surface = Surface {
            surface_id: "s0000000000000002".to_string(),
            surface_name: "reauth-poison-test".to_string(),
            root: dir.path().to_path_buf(),
            repo: "reauth-poison-test".to_string(),
            session: Session::start(Box::new(NoopRunner), "gemini-vertex/test".to_string()),
            session_id: "sess-reauth-poison".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(dir.path())),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        };
        surface.set_custom_auth_checks_user_path(None);
        surface.set_provider_health_checker(Arc::new(|_| {
            blyte_provider::health::ProviderHealthStatus::Healthy
        }));

        assert!(evaluate_provider_health(&surface, 1_700_000_001, false).is_ok());

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = surface.open_codes.provider_reauth_state.lock().unwrap();
            panic!("poison");
        }));

        let snapshot_err = current_reauth_snapshot(&surface).unwrap_err();
        assert!(
            snapshot_err.contains("provider_reauth_state"),
            "unexpected error: {snapshot_err}"
        );
        assert!(
            snapshot_err.contains("poison"),
            "unexpected error: {snapshot_err}"
        );

        let cached_err = evaluate_provider_health(&surface, 1_700_000_002, false).unwrap_err();
        assert!(
            cached_err.contains("provider_reauth_state") && cached_err.contains("poison"),
            "unexpected cached error: {cached_err}"
        );

        let uncached_err = evaluate_provider_health(&surface, 1_700_000_002, true).unwrap_err();
        assert!(
            uncached_err.contains("provider_reauth_state") && uncached_err.contains("poison"),
            "unexpected uncached error: {uncached_err}"
        );

        let req = Request {
            method: "GET".to_string(),
            path: "/api/health/provider".to_string(),
            query: vec![],
            headers: vec![],
            body: vec![],
        };
        let resp = handle_provider_health(&surface, &req, 1_700_000_002);
        assert_eq!(resp.status, 500);
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        let err_msg = body["error"].as_str().unwrap_or("");
        assert!(
            err_msg.contains("provider_reauth_state") && err_msg.contains("poison"),
            "unexpected HTTP error body: {body}"
        );
    }

    #[test]
    fn surface_page_html_assembles_all_split_assets_without_placeholders() {
        let html = surface_page_html();
        let html_again = surface_page_html();
        assert!(std::ptr::eq(html, html_again));
        assert!(!html.contains(SURFACE_CSS_PLACEHOLDER));
        assert!(!html.contains(SURFACE_JS_PLACEHOLDER));
        assert!(html.contains("<style>"));
        assert!(html.contains("</style>"));
        assert!(html.contains("<script>"));
        assert!(html.contains("</script>"));
        assert!(html.contains("    .activity-summary {"));
        assert!(html.contains("const NO_FILES_GROUP = \"no files changed\";"));
        assert!(html.contains("function renderTurn("));
        assert!(html.contains("function renderQueue("));
        assert!(html.contains("function renderRunLogDrawer("));
        assert!(html.contains("function buildMcpServerCard("));
        assert!(html.contains("function buildCommandPaletteItems("));
        assert!(html.contains("async function init("));
    }

    #[test]
    fn extract_json_error_message_errors_on_invalid_json_or_missing_error_field() {
        let ok_resp = json_error(409, "cannot reload while a turn is in progress");
        assert_eq!(
            extract_json_error_message(&ok_resp).unwrap(),
            "cannot reload while a turn is in progress"
        );

        let invalid_json = Response::text(500, "not-json");
        let err = extract_json_error_message(&invalid_json).unwrap_err();
        assert!(
            err.contains("500") && err.contains("JSON"),
            "unexpected error: {err}"
        );

        let missing_field = Response::json(409, &serde_json::json!({ "message": "busy" }));
        let err = extract_json_error_message(&missing_field).unwrap_err();
        assert!(
            err.contains("409") && err.contains("missing") && err.contains("error"),
            "unexpected error: {err}"
        );

        let non_string_field = Response::json(500, &serde_json::json!({ "error": 42 }));
        let err = extract_json_error_message(&non_string_field).unwrap_err();
        assert!(
            err.contains("500") && err.contains("error") && err.contains("string"),
            "unexpected error: {err}"
        );

        let empty_field = Response::json(409, &serde_json::json!({ "error": "   " }));
        let err = extract_json_error_message(&empty_field).unwrap_err();
        assert!(
            err.contains("409") && err.contains("error") && err.contains("empty"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn workspace_files_and_handle_files_error_when_is_repository_cached_fails() {
        struct NoopRunner;
        impl crate::session::PromptRunner for NoopRunner {
            fn run(
                &mut self,
                _prompt: &str,
                _model: &str,
                _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("notes.md"), "hello\n").unwrap();
        let surface = Surface {
            surface_id: "s0000000000000003".to_string(),
            surface_name: "files-repo-poison-test".to_string(),
            root: dir.path().to_path_buf(),
            repo: "files-repo-poison-test".to_string(),
            session: Session::start(Box::new(NoopRunner), "test-model".to_string()),
            session_id: "sess-files-poison".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: "tok".to_string(),
            message_credential: "cred".to_string(),
            open_codes: poisoned_cached_repo_codes(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(RealPublisher),
            mcp: Arc::new(crate::mcp::McpManager::empty_in(dir.path())),
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        };

        let err = workspace_files_cached(&surface, 1_700_000_000).unwrap_err();
        assert!(
            err.contains("cached_is_repo") && err.contains("poison"),
            "unexpected error: {err}"
        );

        let req = Request {
            method: "GET".to_string(),
            path: "/api/files".to_string(),
            query: vec![],
            headers: vec![],
            body: vec![],
        };
        let resp = handle_files(&surface, &req, 1_700_000_000);
        assert_eq!(resp.status, 500);
        let body: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        let err_msg = body["error"].as_str().unwrap_or("");
        assert!(
            err_msg.contains("cached_is_repo") && err_msg.contains("poison"),
            "unexpected HTTP error body: {body}"
        );
    }

    #[test]
    fn git_list_workspace_files_errors_when_git_fails_to_run_or_exits_nonzero() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("does-not-exist");
        let spawn_err = git_list_workspace_files(&missing).unwrap_err();
        assert!(
            spawn_err.contains("git ls-files")
                && spawn_err.contains(&missing.display().to_string()),
            "unexpected spawn error: {spawn_err}"
        );

        let nonzero_err = git_list_workspace_files(dir.path()).unwrap_err();
        assert!(
            nonzero_err.contains("git ls-files")
                && nonzero_err.contains(&dir.path().display().to_string()),
            "unexpected nonzero error: {nonzero_err}"
        );
    }

    #[test]
    fn complete_folders_with_home_expands_tilde_skips_protected_handles_symlinks_and_caps() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join("repos/blyte")).unwrap();
        std::fs::create_dir_all(home.join("repos/blue-app")).unwrap();
        std::fs::create_dir_all(home.join("repos/zeta-app")).unwrap();
        std::fs::create_dir_all(home.join(".ssh")).unwrap();
        std::fs::create_dir_all(home.join(".aws")).unwrap();
        std::fs::create_dir_all(home.join(".gnupg")).unwrap();
        std::fs::create_dir_all(home.join(".config/gcloud")).unwrap();
        std::fs::create_dir_all(home.join(".config/git")).unwrap();
        std::fs::create_dir_all(home.join(".hidden")).unwrap();
        std::fs::write(home.join("repos/blue-file.txt"), "not a dir\n").unwrap();

        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(home.join("repos/zeta-app"), home.join("repos/link-to-dir"))
                .unwrap();
            std::os::unix::fs::symlink(
                home.join("repos/blue-file.txt"),
                home.join("repos/link-to-file"),
            )
            .unwrap();
            std::os::unix::fs::symlink(
                home.join("repos/does-not-exist"),
                home.join("repos/broken-link"),
            )
            .unwrap();
            std::os::unix::fs::symlink(home.join(".ssh"), home.join("repos/link-to-ssh")).unwrap();
        }

        let tilde_only = complete_folders_with_home("~", Some(&home));
        assert_eq!(tilde_only.matches, vec!["~/"]);
        assert_eq!(tilde_only.common_prefix.as_deref(), Some("~/"));

        let tilde_slash = complete_folders_with_home("~/", Some(&home));
        assert_eq!(tilde_slash.matches, vec!["~/repos/"]);
        assert_eq!(tilde_slash.common_prefix.as_deref(), Some("~/repos/"));

        let tilde_dot = complete_folders_with_home("~/.", Some(&home));
        assert_eq!(tilde_dot.matches, vec!["~/.config/", "~/.hidden/"]);
        assert_eq!(tilde_dot.common_prefix.as_deref(), Some("~/."));

        let tilde_config = complete_folders_with_home("~/.config/", Some(&home));
        assert_eq!(tilde_config.matches, vec!["~/.config/git/"]);
        assert_eq!(
            tilde_config.common_prefix.as_deref(),
            Some("~/.config/git/")
        );

        let tilde_ssh = complete_folders_with_home("~/.ssh/", Some(&home));
        assert!(tilde_ssh.matches.is_empty());
        assert_eq!(tilde_ssh.common_prefix, None);

        let tilde_repos_bl = complete_folders_with_home("~/repos/bl", Some(&home));
        assert_eq!(
            tilde_repos_bl.matches,
            vec!["~/repos/blue-app/", "~/repos/blyte/"]
        );
        assert_eq!(tilde_repos_bl.common_prefix.as_deref(), Some("~/repos/bl"));

        #[cfg(unix)]
        {
            let tilde_repos_link = complete_folders_with_home("~/repos/link", Some(&home));
            assert_eq!(tilde_repos_link.matches, vec!["~/repos/link-to-dir/"]);
            assert_eq!(
                tilde_repos_link.common_prefix.as_deref(),
                Some("~/repos/link-to-dir/")
            );
            let tilde_repos_broken = complete_folders_with_home("~/repos/broken", Some(&home));
            assert!(tilde_repos_broken.matches.is_empty());
            assert_eq!(tilde_repos_broken.common_prefix, None);
        }

        let many = dir.path().join("many");
        for i in 0..35 {
            std::fs::create_dir_all(many.join(format!("proj-{i:02}"))).unwrap();
        }
        let many_prefix = format!("{}/", many.display());
        let capped = complete_folders_with_home(&many_prefix, Some(&home));
        assert_eq!(capped.matches.len(), FOLDER_COMPLETE_MAX_MATCHES);
        assert_eq!(
            capped.common_prefix.as_deref(),
            Some(format!("{many_prefix}proj-").as_str())
        );

        let no_home = complete_folders_with_home("~/repos/", None);
        assert!(no_home.matches.is_empty());
        assert_eq!(no_home.common_prefix, None);
    }

    #[test]
    fn parse_git_numstat_z_handles_binary_explicitly_and_errors_on_malformed_counts() {
        let valid = b"12\t3\tsrc/lib.rs\x00-\t-\tassets/logo.png\x004\t1\t\x00old.rs\x00new.rs\x00";
        let parsed = parse_git_numstat_z(valid).unwrap();
        assert_eq!(parsed.get("src/lib.rs"), Some(&(12, 3)));
        assert_eq!(parsed.get("assets/logo.png"), Some(&(0, 0)));
        assert_eq!(parsed.get("new.rs"), Some(&(4, 1)));

        let bad_ins = parse_git_numstat_z(b"abc\t2\tsrc/main.rs\0").unwrap_err();
        assert!(
            bad_ins.contains("insertions")
                && bad_ins.contains("abc")
                && bad_ins.contains("src/main.rs"),
            "unexpected insertions error: {bad_ins}"
        );

        let mismatched_ins = parse_git_numstat_z(b"-\t2\tsrc/main.rs\0").unwrap_err();
        assert!(
            mismatched_ins.contains("insertions")
                && mismatched_ins.contains("\"-\"")
                && mismatched_ins.contains("src/main.rs"),
            "unexpected mismatched insertions error: {mismatched_ins}"
        );

        let bad_del = parse_git_numstat_z(b"5\txyz\tsrc/serve.rs\0").unwrap_err();
        assert!(
            bad_del.contains("deletions")
                && bad_del.contains("xyz")
                && bad_del.contains("src/serve.rs"),
            "unexpected deletions error: {bad_del}"
        );

        let mismatched_del = parse_git_numstat_z(b"5\t-\tsrc/serve.rs\0").unwrap_err();
        assert!(
            mismatched_del.contains("deletions")
                && mismatched_del.contains("\"-\"")
                && mismatched_del.contains("src/serve.rs"),
            "unexpected mismatched deletions error: {mismatched_del}"
        );

        let bad_rename = parse_git_numstat_z(b"bad\t0\t\0old.rs\0renamed.rs\0").unwrap_err();
        assert!(
            bad_rename.contains("insertions")
                && bad_rename.contains("bad")
                && bad_rename.contains("renamed.rs"),
            "unexpected rename error: {bad_rename}"
        );
    }

    #[test]
    fn format_snapshot_frames_emits_only_shell_backgrounded_for_background_shells() {
        let snapshot = StreamSnapshot {
            draft: None,
            shell: Some(crate::session::StreamingShell {
                id: 2,
                job_id: "sh-2".to_string(),
                command: "echo fg".to_string(),
                output: "fg-out\n".to_string(),
                quiet: false,
            }),
            background_shells: vec![
                crate::session::StreamingShell {
                    id: 1,
                    job_id: "sh-1".to_string(),
                    command: "sleep 30".to_string(),
                    output: "bg-out\n".to_string(),
                    quiet: true,
                },
                crate::session::StreamingShell {
                    id: 3,
                    job_id: "sh-3".to_string(),
                    command: "sleep 60".to_string(),
                    output: String::new(),
                    quiet: false,
                },
            ],
        };

        let frames = format_snapshot_frames(&snapshot).unwrap();
        let events: Vec<(&str, serde_json::Value)> = frames
            .split("\n\n")
            .filter(|chunk| !chunk.trim().is_empty())
            .map(|chunk| {
                let mut lines = chunk.lines();
                let ev = lines
                    .next()
                    .unwrap()
                    .strip_prefix("event: ")
                    .expect("expected event line");
                let data = lines
                    .next()
                    .unwrap()
                    .strip_prefix("data: ")
                    .expect("expected data line");
                (ev, serde_json::from_str(data).unwrap())
            })
            .collect();

        assert_eq!(events.len(), 5, "unexpected SSE frames: {events:?}");
        assert_eq!(events[0].0, "shell_start");
        assert_eq!(events[0].1["job_id"], "sh-2");
        assert_eq!(events[1].0, "shell_delta");
        assert_eq!(events[1].1["job_id"], "sh-2");
        assert_eq!(events[1].1["chunk"], "fg-out\n");
        assert_eq!(events[2].0, "shell_backgrounded");
        assert_eq!(events[2].1["job_id"], "sh-1");
        assert_eq!(events[2].1["command"], "sleep 30");
        assert_eq!(events[2].1["quiet"], true);
        assert_eq!(events[3].0, "shell_delta");
        assert_eq!(events[3].1["job_id"], "sh-1");
        assert_eq!(events[3].1["chunk"], "bg-out\n");
        assert_eq!(events[4].0, "shell_backgrounded");
        assert_eq!(events[4].1["job_id"], "sh-3");
        assert_eq!(events[4].1["command"], "sleep 60");
        assert_eq!(events[4].1["quiet"], false);
    }

    #[test]
    fn format_stream_event_emits_summary_updated_frame() {
        let frame = format_stream_event(&StreamEvent::SummaryUpdated {
            updated_at: Some(1_796_907_000),
        })
        .unwrap();
        assert_eq!(
            frame,
            "event: summary_updated\ndata: {\"updated_at\":1796907000}\n\n"
        );
    }

    #[test]
    fn format_stream_event_emits_peer_links_updated_frame() {
        let frame = format_stream_event(&StreamEvent::PeerLinksUpdated).unwrap();
        assert_eq!(frame, "event: peer_links_updated\ndata: {}\n\n");
    }

    struct NoopPromptRunner;

    impl crate::session::PromptRunner for NoopPromptRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
        ) -> Result<(), String> {
            Ok(())
        }
    }

    struct TestSilentPeer {
        port: u16,
        accepted: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestSilentPeer {
        fn start() -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let accepted = Arc::new(AtomicUsize::new(0));
            let accepted_bg = Arc::clone(&accepted);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let handle = std::thread::spawn(move || {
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

    impl Drop for TestSilentPeer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    struct TestTargetServer {
        port: u16,
        health_probes: Arc<AtomicUsize>,
        proxy_requests: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
        handle: Option<std::thread::JoinHandle<()>>,
    }

    impl TestTargetServer {
        fn start(surface_id: &str) -> Self {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let health_probes = Arc::new(AtomicUsize::new(0));
            let health_bg = Arc::clone(&health_probes);
            let proxy_requests = Arc::new(AtomicUsize::new(0));
            let proxy_bg = Arc::clone(&proxy_requests);
            let stop = Arc::new(AtomicBool::new(false));
            let stop_bg = Arc::clone(&stop);
            let id = surface_id.to_string();
            let handle = std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let Ok(mut stream) = stream else {
                        break;
                    };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                    let mut req = Vec::new();
                    let mut buf = [0u8; 1024];
                    while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                        match stream.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => req.extend_from_slice(&buf[..n]),
                        }
                    }
                    let first_line = std::str::from_utf8(&req)
                        .unwrap_or("")
                        .lines()
                        .next()
                        .unwrap_or("");
                    let body = if first_line.starts_with("GET /api/health ") {
                        health_bg.fetch_add(1, Ordering::Relaxed);
                        format!(r#"{{"surface_id":"{id}"}}"#)
                    } else {
                        proxy_bg.fetch_add(1, Ordering::Relaxed);
                        r#"{"ok":true}"#.to_string()
                    };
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
                health_probes,
                proxy_requests,
                stop,
                handle: Some(handle),
            }
        }

        fn shutdown(&mut self) {
            self.stop.store(true, Ordering::Release);
            let _ = TcpStream::connect(("127.0.0.1", self.port));
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for TestTargetServer {
        fn drop(&mut self) {
            self.shutdown();
        }
    }

    fn test_surface_for_proxy(root: &Path, surface_id: &str) -> Surface {
        let session = Session::start(Box::new(NoopPromptRunner), "gemini-4-neon".to_string());
        let mcp = Arc::new(crate::mcp::McpManager::empty_in(root));
        Surface {
            surface_id: surface_id.to_string(),
            surface_name: "host".to_string(),
            root: root.to_path_buf(),
            repo: "host".to_string(),
            session,
            session_id: "sess-proxy-test".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: generate_token().unwrap(),
            message_credential: generate_token().unwrap(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(crate::requests::RealPublisher),
            mcp,
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        }
    }

    fn test_registry_entry(
        root: &Path,
        id: &str,
        name: &str,
        pid: u32,
        port: u16,
    ) -> crate::surface_registry::RegistryEntry {
        crate::surface_registry::RegistryEntry {
            id: id.to_string(),
            name: name.to_string(),
            root: root.to_path_buf(),
            branch: Some("main".to_string()),
            pid,
            port,
            started_at: 1_700_000_000,
            doing: "idle".to_string(),
            state: crate::surface_registry::SurfaceState::Idle,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        }
    }

    fn proxy_get_request(surface: &Surface, target_id: &str, rest: &str) -> Request {
        Request {
            method: "GET".to_string(),
            path: format!("/api/proxy/{target_id}/api/{rest}"),
            query: Vec::new(),
            headers: vec![(
                "Authorization".to_string(),
                format!("Bearer {}", surface.token),
            )],
            body: Vec::new(),
        }
    }

    fn spawn_dead_pid() -> u32 {
        let mut child = std::process::Command::new("true")
            .spawn()
            .expect("spawn true");
        let pid = child.id();
        let _ = child.wait();
        pid
    }

    #[test]
    fn resolve_proxy_target_looks_up_target_directly_without_probing_peers() {
        let tmp = tempfile::tempdir().unwrap();
        let reg_dir = tmp.path().join("registry");
        let token_dir = tmp.path().join("tokens");
        std::fs::create_dir_all(&reg_dir).unwrap();
        std::fs::create_dir_all(&token_dir).unwrap();

        let host_id = "s00000000000009a0";
        let target_id = "s00000000000009a1";
        let surface = test_surface_for_proxy(tmp.path(), host_id);
        surface.set_registry_dir_for_test(reg_dir.clone());
        surface.set_token_dir_for_test(token_dir.clone());

        let target_token = generate_token().unwrap();
        std::fs::write(token_dir.join(format!("{target_id}.token")), &target_token).unwrap();

        let mut target_server = TestTargetServer::start(target_id);
        let pid = std::process::id();
        crate::surface_registry::write_entry(
            &reg_dir,
            &test_registry_entry(tmp.path(), target_id, "target", pid, target_server.port),
        )
        .unwrap();

        let silent_peers: Vec<TestSilentPeer> = (0..4).map(|_| TestSilentPeer::start()).collect();
        for (idx, peer) in silent_peers.iter().enumerate() {
            let id = format!("s00000000000009b{idx}");
            crate::surface_registry::write_entry(
                &reg_dir,
                &test_registry_entry(tmp.path(), &id, &format!("silent-{idx}"), pid, peer.port),
            )
            .unwrap();
        }
        let dead_peer_id = "s00000000000009c0";
        crate::surface_registry::write_entry(
            &reg_dir,
            &test_registry_entry(tmp.path(), dead_peer_id, "dead-peer", spawn_dead_pid(), 1),
        )
        .unwrap();

        let req = proxy_get_request(&surface, target_id, "session");
        let started = Instant::now();
        let resolved = resolve_proxy_target(&surface, &req).unwrap();
        let elapsed = started.elapsed();

        assert_eq!(resolved.port, target_server.port);
        assert_eq!(resolved.token, target_token);
        assert_eq!(target_server.health_probes.load(Ordering::Relaxed), 1);
        assert!(
            elapsed < Duration::from_millis(500),
            "direct proxy lookup should not block on silent peers, took {elapsed:?}"
        );
        for peer in &silent_peers {
            assert_eq!(peer.accepted_count(), 0);
        }
        assert!(crate::surface_registry::entry_path(&reg_dir, dead_peer_id).exists());

        let resp = handle_proxy_buffered(&surface, &req);
        assert_eq!(resp.status, 200);
        assert_eq!(target_server.health_probes.load(Ordering::Relaxed), 1);
        assert_eq!(target_server.proxy_requests.load(Ordering::Relaxed), 1);

        target_server.shutdown();
        let failed = handle_proxy_buffered(&surface, &req);
        assert_eq!(failed.status, 502);

        let after_invalidation = resolve_proxy_target(&surface, &req)
            .err()
            .expect("dead target must return 404 after cache invalidation");
        assert_eq!(after_invalidation.status, 404);
        assert!(!crate::surface_registry::entry_path(&reg_dir, target_id).exists());
    }

    #[test]
    fn resolve_proxy_target_returns_404_for_missing_or_dead_target_and_cleans_up_dead_entry() {
        let tmp = tempfile::tempdir().unwrap();
        let reg_dir = tmp.path().join("registry");
        std::fs::create_dir_all(&reg_dir).unwrap();

        let surface = test_surface_for_proxy(tmp.path(), "s00000000000009d0");
        surface.set_registry_dir_for_test(reg_dir.clone());

        let missing_req = proxy_get_request(&surface, "s00000000000009d1", "session");
        let missing_resp = resolve_proxy_target(&surface, &missing_req)
            .err()
            .expect("missing target must return 404");
        assert_eq!(missing_resp.status, 404);

        let dead_id = "s00000000000009d2";
        let silent = TestSilentPeer::start();
        crate::surface_registry::write_entry(
            &reg_dir,
            &test_registry_entry(
                tmp.path(),
                dead_id,
                "dead-target",
                spawn_dead_pid(),
                silent.port,
            ),
        )
        .unwrap();
        let dead_req = proxy_get_request(&surface, dead_id, "session");
        let dead_resp = resolve_proxy_target(&surface, &dead_req)
            .err()
            .expect("dead target must return 404");
        assert_eq!(dead_resp.status, 404);
        assert!(!crate::surface_registry::entry_path(&reg_dir, dead_id).exists());
        assert_eq!(silent.accepted_count(), 0);
    }

    #[test]
    fn default_surface_control_ops_list_live_probes_peers_in_parallel() {
        let tmp = tempfile::tempdir().unwrap();
        let reg_dir = tmp.path().join("registry");
        std::fs::create_dir_all(&reg_dir).unwrap();

        let self_id = "s00000000000009e0";
        let surface = test_surface_for_proxy(tmp.path(), self_id);
        surface.set_registry_dir_for_test(reg_dir.clone());

        let pid = std::process::id();
        let self_peer = TestSilentPeer::start();
        crate::surface_registry::write_entry(
            &reg_dir,
            &test_registry_entry(tmp.path(), self_id, "self", pid, self_peer.port),
        )
        .unwrap();

        let stalled: Vec<TestSilentPeer> = (0..5).map(|_| TestSilentPeer::start()).collect();
        for (idx, peer) in stalled.iter().enumerate() {
            let id = format!("s00000000000009f{idx}");
            crate::surface_registry::write_entry(
                &reg_dir,
                &test_registry_entry(tmp.path(), &id, &format!("p{idx}"), pid, peer.port),
            )
            .unwrap();
        }

        let ops = surface.surface_control_ops();
        let started = Instant::now();
        let entries = (ops.list_live)().unwrap();
        let elapsed = started.elapsed();

        assert_eq!(entries.len(), 6);
        assert_eq!(self_peer.accepted_count(), 0);
        for peer in &stalled {
            assert_eq!(peer.accepted_count(), 1);
        }
        assert!(
            elapsed < Duration::from_millis(1200),
            "expected parallel probes (~250ms) instead of serial, took {elapsed:?}"
        );
    }

    #[test]
    fn handle_run_log_falls_back_read_only_to_archived_run() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let init_out = std::process::Command::new("git")
            .args(["init", "-q", "-b", "main"])
            .current_dir(root)
            .output()
            .expect("git init");
        assert!(init_out.status.success());

        let surface_id = "s0000000000000a01";
        let other_surface_id = "s0000000000000a02";
        let surface = test_surface_for_proxy(root, surface_id);

        let arch_own = root.join(".wt/archive/2026-03/ARCH_OWN");
        std::fs::create_dir_all(&arch_own).unwrap();
        std::fs::write(
            arch_own.join("ARCH_OWN.start.json"),
            serde_json::json!({
                "id": "ARCH_OWN",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "surface": surface_id,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            arch_own.join("ARCH_OWN.json"),
            serde_json::json!({ "id": "ARCH_OWN", "outcome": "verified" }).to_string(),
        )
        .unwrap();
        std::fs::write(
            arch_own.join("ARCH_OWN.log"),
            "[Turn 1]\n● bash echo archived-log-line -> exit 0\n",
        )
        .unwrap();

        let arch_other = root.join(".wt/archive/2026-03/ARCH_OTHER");
        std::fs::create_dir_all(&arch_other).unwrap();
        std::fs::write(
            arch_other.join("ARCH_OTHER.start.json"),
            serde_json::json!({
                "id": "ARCH_OTHER",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "surface": other_surface_id,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(arch_other.join("ARCH_OTHER.log"), "secret\n").unwrap();

        let req_own = Request {
            method: "GET".to_string(),
            path: "/api/runs/ARCH_OWN/log".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let resp_own = handle_run_log(&surface, "ARCH_OWN", &req_own, 1_700_000_100);
        assert_eq!(resp_own.status, 200);
        let body: serde_json::Value = serde_json::from_slice(&resp_own.body).unwrap();
        assert_eq!(body["id"], "ARCH_OWN");
        assert_eq!(body["running"], false);
        assert!(
            body["tail"]
                .as_str()
                .unwrap_or("")
                .contains("archived-log-line"),
            "expected archived log tail, got: {body}"
        );

        let req_other = Request {
            method: "GET".to_string(),
            path: "/api/runs/ARCH_OTHER/log".to_string(),
            query: Vec::new(),
            headers: Vec::new(),
            body: Vec::new(),
        };
        let resp_other = handle_run_log(&surface, "ARCH_OTHER", &req_other, 1_700_000_100);
        assert_eq!(
            resp_other.status, 403,
            "archived run owned by another surface must remain isolated"
        );
    }

    struct StubAskProvider {
        model: String,
        answer: String,
        recorded: Arc<Mutex<Option<blyte_provider::Request>>>,
    }

    impl blyte_provider::Provider for StubAskProvider {
        fn complete(
            &self,
            req: &blyte_provider::Request,
        ) -> Result<blyte_provider::Response, blyte_provider::ProviderError> {
            *self.recorded.lock().unwrap() = Some(req.clone());
            Ok(blyte_provider::Response {
                text: self.answer.clone(),
                tool_calls: Vec::new(),
                usage: blyte_provider::Usage::default(),
                finish_reason: Some("STOP".to_string()),
            })
        }

        fn model_id(&self) -> String {
            self.model.clone()
        }
    }

    struct BlockingPromptRunner {
        started: Arc<(Mutex<bool>, Condvar)>,
        release: Arc<(Mutex<bool>, Condvar)>,
    }

    impl crate::session::PromptRunner for BlockingPromptRunner {
        fn run(
            &mut self,
            _prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(crate::session::EntryBody) + Sync),
        ) -> Result<(), String> {
            {
                let (lock, cv) = &*self.started;
                let mut started = lock.lock().unwrap();
                *started = true;
                cv.notify_all();
            }
            let (lock, cv) = &*self.release;
            let mut released = lock.lock().unwrap();
            while !*released {
                released = cv.wait(released).unwrap();
            }
            Ok(())
        }
    }

    fn git_ok(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(["-c", "user.name=test", "-c", "user.email=test@example.com"])
            .args(args)
            .current_dir(dir)
            .output()
            .expect("git command");
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn handle_run_ask_validates_routing_body_ownership_and_returns_answer() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git_ok(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("clean.rs"), "pub fn clean() {}\n").unwrap();
        git_ok(root, &["add", "."]);
        git_ok(root, &["commit", "-qm", "init", "--no-gpg-sign"]);
        let base_sha = git_ok(root, &["rev-parse", "HEAD"]);

        let surface_id = "s0000000000000b01";
        let other_surface_id = "s0000000000000b02";
        let surface = test_surface_for_proxy(root, surface_id);

        let wt_dir = root.join(".wt");
        std::fs::create_dir_all(&wt_dir).unwrap();
        let wt_own = wt_dir.join("RUN_OWN");
        git_ok(
            root,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "wip/RUN_OWN",
                wt_own.to_str().unwrap(),
                "HEAD",
            ],
        );
        std::fs::write(
            wt_own.join("clean.rs"),
            "pub fn clean() { keep_archived_logs(); }\n",
        )
        .unwrap();
        git_ok(&wt_own, &["add", "clean.rs"]);
        git_ok(
            &wt_own,
            &[
                "commit",
                "-qm",
                "fix(clean): keep archived logs",
                "--no-gpg-sign",
            ],
        );

        std::fs::write(
            wt_dir.join("RUN_OWN.task.md"),
            "# Keep archived logs\nUpdate clean.rs so archived logs remain readable.\n",
        )
        .unwrap();
        std::fs::write(
            wt_dir.join("RUN_OWN.start.json"),
            serde_json::json!({
                "id": "RUN_OWN",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "surface": surface_id,
                "base_sha": base_sha,
                "task_file": ".wt/RUN_OWN.task.md",
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt_dir.join("RUN_OWN.json"),
            serde_json::json!({
                "outcome": "verified",
                "turns": 3,
                "seconds": 25,
                "final_message": "Updated clean.rs to preserve archived logs.",
                "changed_files": ["clean.rs"],
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt_dir.join("RUN_OWN.checks.json"),
            serde_json::json!({
                "ts": 1_700_000_030u64,
                "flags": [],
                "fallbacks": [],
                "model_review": {
                    "status": "ok",
                    "model": "test/review",
                    "concerns": [
                        {
                            "file": "clean.rs",
                            "line": 1,
                            "severity": "low",
                            "text": "check empty archive dir"
                        }
                    ],
                    "fallbacks": []
                }
            })
            .to_string(),
        )
        .unwrap();

        std::fs::write(
            wt_dir.join("RUN_OTHER.start.json"),
            serde_json::json!({
                "id": "RUN_OTHER",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "surface": other_surface_id,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt_dir.join("RUN_OTHER.json"),
            serde_json::json!({ "outcome": "verified" }).to_string(),
        )
        .unwrap();

        let _ = surface.session.summary_store().apply_patch(
            crate::session::SurfaceSummaryPatch {
                goal: Some("Make archived run review seamless".to_string()),
                ..Default::default()
            },
            root,
            None,
        );

        let recorded: Arc<Mutex<Option<blyte_provider::Request>>> = Arc::new(Mutex::new(None));
        let recorded_clone = Arc::clone(&recorded);
        surface.set_review_ask_provider_factory(Arc::new(move |model| {
            Ok(Box::new(StubAskProvider {
                model: model.unwrap_or("default-model").to_string(),
                answer: "It updated `clean.rs` to keep archived logs.".to_string(),
                recorded: Arc::clone(&recorded_clone),
            }))
        }));

        let make_req = |method: &str, path: &str, body: Vec<u8>, with_token: bool| Request {
            method: method.to_string(),
            path: path.to_string(),
            query: Vec::new(),
            headers: if with_token {
                vec![(TOKEN_HEADER.to_string(), surface.token.clone())]
            } else {
                Vec::new()
            },
            body,
        };

        let resp_unauth = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/RUN_OWN/ask",
                br#"{"question":"hi"}"#.to_vec(),
                false,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_unauth.status, 403);

        let resp_get = route_inner(
            &surface,
            None,
            &make_req("GET", "/api/runs/RUN_OWN/ask", Vec::new(), true),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_get.status, 405);

        let resp_bad_id = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/..bad/ask",
                br#"{"question":"hi"}"#.to_vec(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_bad_id.status, 404);

        let resp_empty_q = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/RUN_OWN/ask",
                br#"{"question":"   "}"#.to_vec(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_empty_q.status, 400);

        let resp_bad_role = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/RUN_OWN/ask",
                br#"{"question":"why?","history":[{"role":"system","content":"nope"}]}"#.to_vec(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_bad_role.status, 400);

        let resp_unknown = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/NO_SUCH_RUN/ask",
                br#"{"question":"why?"}"#.to_vec(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_unknown.status, 404);

        let resp_other = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/RUN_OTHER/ask",
                br#"{"question":"why?"}"#.to_vec(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(resp_other.status, 403);

        let ok_body = serde_json::json!({
            "question": "Why did this touch clean.rs?",
            "history": [
                { "role": "user", "content": "What was the goal?" },
                { "role": "assistant", "content": "Preserving archived logs." }
            ]
        });
        let resp_ok = route_inner(
            &surface,
            None,
            &make_req(
                "POST",
                "/api/runs/RUN_OWN/ask",
                serde_json::to_vec(&ok_body).unwrap(),
                true,
            ),
            1_700_000_100,
            None,
            None,
        );
        assert_eq!(
            resp_ok.status,
            200,
            "body={}",
            String::from_utf8_lossy(&resp_ok.body)
        );
        let json: serde_json::Value = serde_json::from_slice(&resp_ok.body).unwrap();
        assert_eq!(
            json["answer"],
            "It updated `clean.rs` to keep archived logs."
        );
        assert_eq!(json["model"], "gemini-4-neon");

        let sent = recorded.lock().unwrap().clone().expect("provider invoked");
        assert!(sent.tools.is_empty());
        assert!(sent
            .system
            .contains("Update clean.rs so archived logs remain readable."));
        assert!(sent.system.contains("keep_archived_logs()"));
        assert!(sent.system.contains("check empty archive dir"));
        assert!(sent.system.contains("Make archived run review seamless"));
        assert_eq!(sent.messages.len(), 3);
    }

    #[test]
    fn handle_run_ask_succeeds_concurrently_while_main_session_is_busy() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git_ok(root, &["init", "-q", "-b", "main"]);
        std::fs::write(root.join("app.rs"), "fn main() {}\n").unwrap();
        git_ok(root, &["add", "."]);
        git_ok(root, &["commit", "-qm", "init", "--no-gpg-sign"]);

        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let release = Arc::new((Mutex::new(false), Condvar::new()));
        let runner = BlockingPromptRunner {
            started: Arc::clone(&started),
            release: Arc::clone(&release),
        };
        let session = Session::start(Box::new(runner), "gemini-4-neon".to_string());
        let mcp = Arc::new(crate::mcp::McpManager::empty_in(root));
        let surface_id = "s0000000000000b03";
        let surface = Surface {
            surface_id: surface_id.to_string(),
            surface_name: "host".to_string(),
            root: root.to_path_buf(),
            repo: "host".to_string(),
            session,
            session_id: "sess-busy-ask-test".to_string(),
            started_at: 1_700_000_000,
            runtime: crate::surface_version::SurfaceRuntimeInfo::current().unwrap(),
            days: 14,
            token: generate_token().unwrap(),
            message_credential: generate_token().unwrap(),
            open_codes: OpenCodes::new(),
            requests: Arc::new(RequestsState::new()),
            publisher: Arc::new(crate::requests::RealPublisher),
            mcp,
            reconcile_lock: Mutex::new(()),
            reconcile_requested: AtomicBool::new(false),
        };

        let wt_dir = root.join(".wt");
        std::fs::create_dir_all(&wt_dir).unwrap();
        std::fs::write(
            wt_dir.join("BUSY_RUN.start.json"),
            serde_json::json!({
                "id": "BUSY_RUN",
                "pid": 999999,
                "started_at": 1_700_000_000u64,
                "surface": surface_id,
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            wt_dir.join("BUSY_RUN.json"),
            serde_json::json!({ "outcome": "verified", "final_message": "done" }).to_string(),
        )
        .unwrap();

        let recorded: Arc<Mutex<Option<blyte_provider::Request>>> = Arc::new(Mutex::new(None));
        let recorded_clone = Arc::clone(&recorded);
        surface.set_review_ask_provider_factory(Arc::new(move |model| {
            Ok(Box::new(StubAskProvider {
                model: model.unwrap_or("default-model").to_string(),
                answer: "Answered while main session was busy.".to_string(),
                recorded: Arc::clone(&recorded_clone),
            }))
        }));

        surface
            .session
            .submit("long running turn", Vec::new())
            .unwrap();
        {
            let (lock, cv) = &*started;
            let mut is_started = lock.lock().unwrap();
            while !*is_started {
                is_started = cv.wait(is_started).unwrap();
            }
        }
        assert!(surface.session.info().busy, "main session should be busy");

        let req = Request {
            method: "POST".to_string(),
            path: "/api/runs/BUSY_RUN/ask".to_string(),
            query: Vec::new(),
            headers: vec![(TOKEN_HEADER.to_string(), surface.token.clone())],
            body: br#"{"question":"Does this work while busy?"}"#.to_vec(),
        };
        let resp = route_inner(&surface, None, &req, 1_700_000_100, None, None);
        assert_eq!(
            resp.status,
            200,
            "body={}",
            String::from_utf8_lossy(&resp.body)
        );
        let json: serde_json::Value = serde_json::from_slice(&resp.body).unwrap();
        assert_eq!(json["answer"], "Answered while main session was busy.");

        {
            let (lock, cv) = &*release;
            *lock.lock().unwrap() = true;
            cv.notify_all();
        }
    }
}
