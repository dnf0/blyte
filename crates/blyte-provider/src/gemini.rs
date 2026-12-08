//! Gemini via the Generative Language API (AI Studio key auth) or Vertex AI.
//!
//! Two access paths share the wire shape (contents, systemInstruction, tools, generationConfig):
//! 1. AI Studio: uses an API key via `x-goog-api-key` header to `generativelanguage.googleapis.com`.
//! 2. Vertex AI: uses Application Default Credentials (`Authorization: Bearer <token>`) to
//!    `<location>-aiplatform.googleapis.com` (or `aiplatform.googleapis.com` when global).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};

use crate::{
    Message, ModelInfo, Provider, ProviderError, Request, Response, StreamTiming, ToolCall, Usage,
    UserPart,
};

/// High effort: every measured run (the A/B pairs and the evals, 2026-09) used `-high`.
pub const DEFAULT_MODEL: &str = "gemini-3.8-flash-high";

const API_ROOT: &str = "https://generativelanguage.googleapis.com/v1beta/models";

/// agy's effort suffixes that map onto Gemini's `thinkingLevel`. `-xhigh` and `-max` are
/// deliberately absent: they have no Gemini equivalent, so they stay in the model id and the
/// API rejects the request instead of running at a silently different effort.
const EFFORT_LEVELS: [&str; 3] = ["low", "medium", "high"];

const VERTEX_STANDARD_MODELS: &[(&str, &str)] = &[
    ("vertex/gemini-3.8-flash", "Gemini 3.8 Flash (Vertex AI)"),
    ("vertex/gemini-4-argon", "Gemini 4 Argon (Vertex AI)"),
    ("vertex/gemini-4-carbon", "Gemini 4 Carbon (Vertex AI)"),
    ("vertex/gemini-4-hydrogen", "Gemini 4 Hydrogen (Vertex AI)"),
    ("vertex/gemini-4-neon", "Gemini 4 Neon (Vertex AI)"),
];

/// Split `gemini-3.8-flash-high` into `("gemini-3.8-flash", Some("high"))`.
///
/// The eval pins every driver to one model string, agy's, which carries the effort as a
/// suffix. Sending that string to the API verbatim either fails or silently drops the effort --
/// the "`--model` not pinned" parity defect in another form.
pub fn split_effort(model: &str) -> (String, Option<String>) {
    for level in EFFORT_LEVELS {
        if let Some(base) = model.strip_suffix(&format!("-{level}")) {
            if !base.is_empty() {
                return (base.to_string(), Some(level.to_string()));
            }
        }
    }
    (model.to_string(), None)
}

/// Pure function computing the Vertex AI streamGenerateContent endpoint URL.
///
/// Host is `aiplatform.googleapis.com` when location is `global`, else `<location>-aiplatform.googleapis.com`.
/// The model identifier has any effort suffix stripped.
pub fn vertex_url(project: &str, location: &str, model: &str) -> String {
    let (base_model, _) = split_effort(model);
    let host = if location == "global" {
        "aiplatform.googleapis.com".to_string()
    } else {
        format!("{location}-aiplatform.googleapis.com")
    };
    format!("https://{host}/v1/projects/{project}/locations/{location}/publishers/google/models/{base_model}:streamGenerateContent?alt=sse")
}

/// Provider of OAuth2 access tokens for Vertex AI requests.
pub trait TokenSource: Send + Sync {
    fn token(&self) -> Result<String, ProviderError>;

    fn token_with_timeout(&self, _limit: Duration) -> Result<String, ProviderError> {
        self.token()
    }
}

impl<F> TokenSource for F
where
    F: Fn() -> Result<String, ProviderError> + Send + Sync,
{
    fn token(&self) -> Result<String, ProviderError> {
        self()
    }
}

/// Default token source running `gcloud auth application-default print-access-token`.
pub struct GcloudTokenSource;

const GCLOUD_TIMEOUT: Duration = Duration::from_secs(60);

#[doc(hidden)]
pub fn output_with_timeout(
    cmd: &mut std::process::Command,
    limit: Duration,
) -> std::io::Result<std::process::Output> {
    output_with_timeout_with_clock(cmd, limit, Instant::now)
}

#[doc(hidden)]
pub fn output_with_timeout_with_clock(
    cmd: &mut std::process::Command,
    limit: Duration,
    mut now: impl FnMut() -> Instant,
) -> std::io::Result<std::process::Output> {
    use std::io::Read;
    use std::process::Stdio;

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    let mut child = cmd.spawn()?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();

    let stdout_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(ref mut out) = stdout {
            out.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });
    let stderr_handle = std::thread::spawn(move || -> std::io::Result<Vec<u8>> {
        let mut buf = Vec::new();
        if let Some(ref mut err) = stderr {
            err.read_to_end(&mut buf)?;
        }
        Ok(buf)
    });

    let started = now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if now().saturating_duration_since(started) >= limit {
            let _ = child.kill();
            let _ = child.wait();
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "command timed out",
            ));
        }
        std::thread::sleep(Duration::from_millis(10));
    };

    let stdout_bytes = stdout_handle
        .join()
        .map_err(|_| std::io::Error::other("the thread reading the command's stdout panicked"))??;
    let stderr_bytes = stderr_handle
        .join()
        .map_err(|_| std::io::Error::other("the thread reading the command's stderr panicked"))??;

    Ok(std::process::Output {
        status,
        stdout: stdout_bytes,
        stderr: stderr_bytes,
    })
}

impl GcloudTokenSource {
    fn fetch_token(&self, limit: Duration) -> Result<String, ProviderError> {
        let mut cmd = std::process::Command::new("gcloud");
        cmd.args(["auth", "application-default", "print-access-token"]);
        cmd.env("CLOUDSDK_CORE_DISABLE_PROMPTS", "1");
        let output = output_with_timeout(&mut cmd, limit).map_err(|e| {
            if e.kind() == std::io::ErrorKind::TimedOut {
                ProviderError::Transport(format!(
                    "timed out: `gcloud auth application-default print-access-token` did not finish in {}s",
                    limit.as_secs()
                ))
            } else {
                ProviderError::Auth(format!(
                    "failed to execute `gcloud`: {e}; run `gcloud auth application-default login`"
                ))
            }
        })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(crate::health::classify_gcloud_stderr_for_provider_error(
                &stderr,
                output.status.code(),
            ));
        }

        let token = String::from_utf8(output.stdout)
            .map_err(|_| {
                ProviderError::Auth(
                    "invalid utf-8 in access token from gcloud; run `gcloud auth application-default login`"
                        .to_string(),
                )
            })?
            .trim()
            .to_string();

        if token.is_empty() {
            return Err(ProviderError::Auth(
                "gcloud returned empty access token; run `gcloud auth application-default login`"
                    .to_string(),
            ));
        }

        Ok(token)
    }
}

impl TokenSource for GcloudTokenSource {
    fn token(&self) -> Result<String, ProviderError> {
        self.fetch_token(GCLOUD_TIMEOUT)
    }

    fn token_with_timeout(&self, limit: Duration) -> Result<String, ProviderError> {
        self.fetch_token(limit.min(GCLOUD_TIMEOUT))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct VertexCacheKey {
    project: String,
    location: String,
    credentials_file: Option<String>,
    gcloud_config_dir: Option<String>,
}

impl VertexCacheKey {
    fn from_env(project: &str, location: &str) -> Self {
        Self {
            project: project.to_string(),
            location: location.to_string(),
            credentials_file: std::env::var("GOOGLE_APPLICATION_CREDENTIALS")
                .ok()
                .filter(|s| !s.is_empty()),
            gcloud_config_dir: std::env::var("CLOUDSDK_CONFIG")
                .ok()
                .filter(|s| !s.is_empty()),
        }
    }
}

struct CachedTokenState {
    token: Option<(String, Instant)>,
    generation: u64,
}

struct TokenSlot {
    cached: Mutex<CachedTokenState>,
    refresh_in_flight: AtomicBool,
}

impl TokenSlot {
    fn new() -> Self {
        Self {
            cached: Mutex::new(CachedTokenState {
                token: None,
                generation: 0,
            }),
            refresh_in_flight: AtomicBool::new(false),
        }
    }
}

type SharedTokenSlot = Arc<TokenSlot>;
type SharedTokenMap = Mutex<std::collections::HashMap<VertexCacheKey, SharedTokenSlot>>;

#[derive(Clone)]
enum TokenCacheSlot {
    Shared(VertexCacheKey),
    Local(SharedTokenSlot),
}

fn shared_vertex_token_slot_from(
    map: &SharedTokenMap,
    key: VertexCacheKey,
) -> Result<SharedTokenSlot, ProviderError> {
    let mut guard = map.lock().map_err(|_| {
        ProviderError::Auth("Vertex AI shared token cache lock is poisoned".to_string())
    })?;
    Ok(guard
        .entry(key)
        .or_insert_with(|| Arc::new(TokenSlot::new()))
        .clone())
}

fn shared_vertex_token_slot(key: VertexCacheKey) -> Result<SharedTokenSlot, ProviderError> {
    static CACHE: std::sync::OnceLock<SharedTokenMap> = std::sync::OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    shared_vertex_token_slot_from(map, key)
}

/// Vertex AI authentication settings and access token cache.
#[derive(Clone)]
pub struct VertexAuth {
    pub project: String,
    pub location: String,
    token_source: Arc<dyn TokenSource>,
    token_ttl: Duration,
    soft_refresh_ttl: Duration,
    clock: Arc<dyn Fn() -> Instant + Send + Sync>,
    cached_token: TokenCacheSlot,
}

impl VertexAuth {
    pub fn new(project: impl Into<String>, location: impl Into<String>) -> Self {
        let project = project.into();
        let location = location.into();
        let cache_key = VertexCacheKey::from_env(&project, &location);
        Self {
            project,
            location,
            token_source: Arc::new(GcloudTokenSource),
            token_ttl: Duration::from_secs(45 * 60),
            soft_refresh_ttl: Duration::from_secs(35 * 60),
            clock: Arc::new(Instant::now),
            cached_token: TokenCacheSlot::Shared(cache_key),
        }
    }

    fn token_slot(&self) -> Result<SharedTokenSlot, ProviderError> {
        match &self.cached_token {
            TokenCacheSlot::Shared(key) => shared_vertex_token_slot(key.clone()),
            TokenCacheSlot::Local(slot) => Ok(Arc::clone(slot)),
        }
    }

    pub fn get_token(&self) -> Result<String, ProviderError> {
        self.get_token_with_timeout(GCLOUD_TIMEOUT)
    }

    pub(crate) fn get_token_with_timeout(&self, limit: Duration) -> Result<String, ProviderError> {
        let slot = self.token_slot()?;
        let mut lock = slot.cached.lock().map_err(|_| {
            ProviderError::Auth("Vertex AI cached token lock is poisoned".to_string())
        })?;
        let now = (self.clock)();
        if let Some((ref token, fetched_at)) = lock.token {
            if let Some(elapsed) = now.checked_duration_since(fetched_at) {
                if elapsed < self.token_ttl {
                    let result = token.clone();
                    let needs_soft_refresh = elapsed >= self.soft_refresh_ttl;
                    let generation = lock.generation;
                    drop(lock);
                    if needs_soft_refresh
                        && slot
                            .refresh_in_flight
                            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
                            .is_ok()
                    {
                        let bg_slot = Arc::clone(&slot);
                        let source = Arc::clone(&self.token_source);
                        let clock = Arc::clone(&self.clock);
                        let spawn_res = std::thread::Builder::new()
                            .name("vertex-adc-refresh".to_string())
                            .spawn(move || {
                                struct InFlightGuard(Arc<TokenSlot>);
                                impl Drop for InFlightGuard {
                                    fn drop(&mut self) {
                                        self.0.refresh_in_flight.store(false, Ordering::Release);
                                    }
                                }
                                let _guard = InFlightGuard(Arc::clone(&bg_slot));
                                if let Ok(fresh) = source.token_with_timeout(GCLOUD_TIMEOUT) {
                                    let fetched_at = clock();
                                    if let Ok(mut guard) = bg_slot.cached.lock() {
                                        if guard.generation == generation {
                                            guard.token = Some((fresh, fetched_at));
                                        }
                                    }
                                }
                            });
                        if spawn_res.is_err() {
                            slot.refresh_in_flight.store(false, Ordering::Release);
                        }
                    }
                    return Ok(result);
                }
            }
        }
        let token = self.token_source.token_with_timeout(limit)?;
        let fetched_at = (self.clock)();
        lock.token = Some((token.clone(), fetched_at));
        lock.generation = lock.generation.wrapping_add(1);
        Ok(token)
    }

    pub fn invalidate_token(&self) {
        if let Ok(slot) = self.token_slot() {
            if let Ok(mut lock) = slot.cached.lock() {
                lock.token = None;
                lock.generation = lock.generation.wrapping_add(1);
            }
        }
    }

    fn now(&self) -> Instant {
        (self.clock)()
    }
}

/// Minimum combined byte length of canonical `systemInstruction`, `tools`, and cacheable
/// conversation prefix JSON required before attempting Vertex AI explicit context cache creation.
pub const DEFAULT_VERTEX_CACHE_MIN_BYTES: usize = 8_192;

/// Number of Gemini `contents` entries per explicit context cache conversation prefix stride.
pub const DEFAULT_VERTEX_CACHE_PREFIX_STRIDE: usize = 6;

const VERTEX_EXPLICIT_CACHE_CAPACITY: usize = 32;
const VERTEX_CACHE_EXPIRY_MARGIN: Duration = Duration::from_secs(60);
const VERTEX_DEFAULT_CACHE_TTL_SECS: u64 = 1800;
const VERTEX_NEGATIVE_CACHE_COOLDOWN: Duration = Duration::from_secs(10 * 60);
const VERTEX_CACHE_CREATE_TIMEOUT: Duration = Duration::from_secs(30);
const VERTEX_MAX_CACHE_LIFETIME: Duration = Duration::from_secs(30 * 24 * 3600);

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Self {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: [0u8; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total_len = self.total_len.wrapping_add(data.len() as u64);
        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(data.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&data[..take]);
            self.buffer_len += take;
            data = &data[take..];
            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }
        while data.len() >= 64 {
            let block: [u8; 64] = data[..64].try_into().expect("64-byte SHA-256 chunk");
            self.compress(&block);
            data = &data[64..];
        }
        if !data.is_empty() {
            self.buffer[..data.len()].copy_from_slice(data);
            self.buffer_len = data.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.update(&[0x80]);
        let pad_len = if self.buffer_len <= 56 {
            56 - self.buffer_len
        } else {
            120 - self.buffer_len
        };
        let zeros = [0u8; 64];
        let mut remaining = pad_len;
        while remaining > 0 {
            let chunk = remaining.min(64);
            self.update(&zeros[..chunk]);
            remaining -= chunk;
        }
        self.update(&bit_len.to_be_bytes());
        let mut digest = [0u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            digest[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        digest
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(SHA256_K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

fn write_canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by_key(|(a, _)| *a);
            for (idx, (k, v)) in entries.into_iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&serde_json::to_string(k).expect("JSON string key serialization"));
                out.push(':');
                write_canonical_json(v, out);
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_canonical_json(item, out);
            }
            out.push(']');
        }
        primitive => {
            out.push_str(&serde_json::to_string(primitive).expect("JSON primitive serialization"));
        }
    }
}

fn canonical_json_string(value: &Value) -> String {
    let mut out = String::new();
    write_canonical_json(value, &mut out);
    out
}

fn canonical_json_array(items: &[Value]) -> String {
    let mut out = String::new();
    out.push('[');
    for (idx, item) in items.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        write_canonical_json(item, &mut out);
    }
    out.push(']');
    out
}

fn content_has_part_key(content: &Value, key: &str) -> bool {
    content
        .get("parts")
        .and_then(|p| p.as_array())
        .is_some_and(|parts| parts.iter().any(|part| part.get(key).is_some()))
}

fn is_clean_prefix_boundary(contents: &[Value], split: usize) -> bool {
    if split == 0 {
        return true;
    }
    if split >= contents.len() {
        return false;
    }
    !content_has_part_key(&contents[split - 1], "functionCall")
        && !content_has_part_key(&contents[split], "functionResponse")
}

/// Compute the cacheable prefix length of `contents` at a clean stride boundary.
///
/// Leaves at least one entry in the uncached tail whenever `contents` is non-empty,
/// and never splits a `functionCall` from its following `functionResponse`.
fn compute_cacheable_prefix_len(contents: &[Value], stride: usize) -> usize {
    if stride == 0 || contents.len() <= stride {
        return 0;
    }
    let max_prefix = contents.len() - 1;
    let mut split = (max_prefix / stride) * stride;
    while split > 0 && !is_clean_prefix_boundary(contents, split) {
        split -= 1;
    }
    split
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct ExplicitCacheKey([u8; 32]);

impl ExplicitCacheKey {
    fn compute(
        vertex_base_url: &str,
        model_id: &str,
        canonical_system: Option<&str>,
        canonical_tools: Option<&str>,
        canonical_prefix_contents: Option<&str>,
    ) -> Self {
        fn update_bytes(hasher: &mut Sha256, data: &[u8]) {
            hasher.update(&(data.len() as u64).to_be_bytes());
            hasher.update(data);
        }

        fn update_opt(hasher: &mut Sha256, opt: Option<&str>) {
            match opt {
                Some(s) => {
                    hasher.update(&[1]);
                    update_bytes(hasher, s.as_bytes());
                }
                None => hasher.update(&[0]),
            }
        }

        let mut hasher = Sha256::new();
        update_bytes(&mut hasher, vertex_base_url.as_bytes());
        update_bytes(&mut hasher, model_id.as_bytes());
        update_opt(&mut hasher, canonical_system);
        update_opt(&mut hasher, canonical_tools);
        update_opt(&mut hasher, canonical_prefix_contents);
        Self(hasher.finalize())
    }
}

struct ResolvedCachedContent {
    key: ExplicitCacheKey,
    resource_name: String,
    prefix_len: usize,
}

#[derive(Debug, Clone)]
enum CachedContentEntry {
    Active {
        resource_name: String,
        expires_at: Instant,
        usable_until: Instant,
        last_used: Instant,
    },
    Negative {
        expires_at: Instant,
        last_used: Instant,
    },
}

impl CachedContentEntry {
    fn last_used(&self) -> Instant {
        match self {
            Self::Active { last_used, .. } | Self::Negative { last_used, .. } => *last_used,
        }
    }

    fn is_live(&self, now: Instant) -> bool {
        match self {
            Self::Active {
                expires_at,
                usable_until,
                ..
            } => now < *usable_until && now < *expires_at,
            Self::Negative { expires_at, .. } => now < *expires_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum CacheLookup {
    Hit(String),
    Negative,
    Miss,
}

struct ExplicitContentCache {
    entries: Mutex<HashMap<ExplicitCacheKey, CachedContentEntry>>,
    capacity: usize,
}

impl ExplicitContentCache {
    fn new(capacity: usize) -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
            capacity,
        }
    }

    fn lookup(&self, key: &ExplicitCacheKey, now: Instant) -> CacheLookup {
        let mut map = self
            .entries
            .lock()
            .expect("Vertex AI explicit content cache lock poisoned");
        let outcome = match map.get_mut(key) {
            Some(CachedContentEntry::Active {
                resource_name,
                expires_at,
                usable_until,
                last_used,
            }) if now < *usable_until && now < *expires_at => {
                *last_used = now;
                return CacheLookup::Hit(resource_name.clone());
            }
            Some(CachedContentEntry::Negative {
                expires_at,
                last_used,
            }) if now < *expires_at => {
                *last_used = now;
                return CacheLookup::Negative;
            }
            Some(_) => true,
            None => false,
        };
        if outcome {
            map.remove(key);
        }
        CacheLookup::Miss
    }

    fn insert(&self, key: ExplicitCacheKey, entry: CachedContentEntry, now: Instant) {
        let mut map = self
            .entries
            .lock()
            .expect("Vertex AI explicit content cache lock poisoned");
        map.retain(|_, v| v.is_live(now));
        while map.len() >= self.capacity && !map.contains_key(&key) {
            let oldest = map
                .iter()
                .min_by_key(|(_, v)| v.last_used())
                .map(|(k, _)| *k);
            match oldest {
                Some(old_key) => {
                    map.remove(&old_key);
                }
                None => break,
            }
        }
        map.insert(key, entry);
    }

    fn insert_active(
        &self,
        key: ExplicitCacheKey,
        resource_name: String,
        expires_at: Instant,
        usable_until: Instant,
        now: Instant,
    ) {
        if now < usable_until && now < expires_at {
            self.insert(
                key,
                CachedContentEntry::Active {
                    resource_name,
                    expires_at,
                    usable_until,
                    last_used: now,
                },
                now,
            );
        }
    }

    fn insert_negative(&self, key: ExplicitCacheKey, expires_at: Instant, now: Instant) {
        if now < expires_at {
            self.insert(
                key,
                CachedContentEntry::Negative {
                    expires_at,
                    last_used: now,
                },
                now,
            );
        }
    }

    fn evict(&self, key: &ExplicitCacheKey) {
        let mut map = self
            .entries
            .lock()
            .expect("Vertex AI explicit content cache lock poisoned");
        map.remove(key);
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.entries
            .lock()
            .expect("Vertex AI explicit content cache lock poisoned")
            .len()
    }
}

fn vertex_explicit_cache() -> &'static ExplicitContentCache {
    static CACHE: OnceLock<ExplicitContentCache> = OnceLock::new();
    CACHE.get_or_init(|| ExplicitContentCache::new(VERTEX_EXPLICIT_CACHE_CAPACITY))
}

fn vertex_explicit_cache_enabled_from(val: Option<&str>) -> bool {
    match val {
        Some(s) => !matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "0" | "false" | "off"
        ),
        None => true,
    }
}

fn vertex_explicit_cache_enabled_from_env() -> bool {
    vertex_explicit_cache_enabled_from(std::env::var("BLYTE_VERTEX_EXPLICIT_CACHE").ok().as_deref())
}

fn vertex_cache_ttl_secs_from(val: Option<&str>) -> u64 {
    val.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(VERTEX_DEFAULT_CACHE_TTL_SECS)
}

fn vertex_cache_ttl_secs_from_env() -> u64 {
    vertex_cache_ttl_secs_from(std::env::var("BLYTE_VERTEX_CACHE_TTL_SECS").ok().as_deref())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct VertexCacheTarget {
    location_base: String,
    cached_contents_url: String,
    model_resource: String,
}

fn derive_vertex_cache_target(
    endpoint_url: &str,
    project: &str,
    location: &str,
    model: &str,
) -> VertexCacheTarget {
    let without_query = endpoint_url.split('?').next().unwrap_or(endpoint_url);
    let without_action = without_query
        .strip_suffix(":streamGenerateContent")
        .or_else(|| without_query.strip_suffix(":generateContent"))
        .unwrap_or(without_query);

    if let Some((base, model_tail)) = without_action.split_once("/publishers/google/models/") {
        let location_base = base.trim_end_matches('/').to_string();
        let cached_contents_url = format!("{location_base}/cachedContents");
        let model_resource = if let Some(idx) = location_base.find("/projects/") {
            format!(
                "{}/publishers/google/models/{model_tail}",
                &location_base[idx + 1..]
            )
        } else {
            format!("projects/{project}/locations/{location}/publishers/google/models/{model_tail}")
        };
        return VertexCacheTarget {
            location_base,
            cached_contents_url,
            model_resource,
        };
    }

    let location_base = without_action
        .rsplit_once('/')
        .map(|(prefix, _)| prefix)
        .unwrap_or(without_action)
        .trim_end_matches('/')
        .to_string();
    let cached_contents_url = format!("{location_base}/cachedContents");
    let model_resource =
        format!("projects/{project}/locations/{location}/publishers/google/models/{model}");
    VertexCacheTarget {
        location_base,
        cached_contents_url,
        model_resource,
    }
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = (y - era * 400) as u64;
    let m = month as u64;
    let d = day as u64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

fn parse_rfc3339_utc(s: &str) -> Option<Duration> {
    let bytes = s.as_bytes();
    if bytes.len() < 20 {
        return None;
    }
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: i64 = s.get(11..13)?.parse().ok()?;
    let minute: i64 = s.get(14..16)?.parse().ok()?;
    let second: i64 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }

    let mut rest = &s[19..];
    let mut nanos: u32 = 0;
    if let Some(after_dot) = rest.strip_prefix('.') {
        let digits_len = after_dot.bytes().take_while(|b| b.is_ascii_digit()).count();
        if digits_len == 0 {
            return None;
        }
        let frac = &after_dot[..digits_len];
        let mut mul: u32 = 100_000_000;
        for b in frac.bytes().take(9) {
            nanos += u32::from(b - b'0') * mul;
            mul /= 10;
        }
        rest = &after_dot[digits_len..];
    }

    let offset_secs: i64 = if matches!(rest, "Z" | "z") {
        0
    } else if rest.len() == 6 && rest.as_bytes()[3] == b':' {
        let sign = match rest.as_bytes()[0] {
            b'+' => 1i64,
            b'-' => -1i64,
            _ => return None,
        };
        let tz_h: i64 = rest.get(1..3)?.parse().ok()?;
        let tz_m: i64 = rest.get(4..6)?.parse().ok()?;
        if !(0..=23).contains(&tz_h) || !(0..=59).contains(&tz_m) {
            return None;
        }
        sign * (tz_h * 3600 + tz_m * 60)
    } else {
        return None;
    };

    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add(hour * 3600 + minute * 60 + second)?
        .checked_sub(offset_secs)?;
    if secs < 0 {
        return None;
    }
    Some(Duration::new(secs as u64, nanos))
}

fn compute_expires_at(now: Instant, ttl: Duration, expire_time: Option<&str>) -> Instant {
    let remaining = expire_time
        .and_then(parse_rfc3339_utc)
        .and_then(|expire_unix| {
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .ok()
                .map(|now_unix| expire_unix.saturating_sub(now_unix))
        })
        .unwrap_or(ttl)
        .min(VERTEX_MAX_CACHE_LIFETIME);
    now.checked_add(remaining)
        .unwrap_or(now + ttl.min(VERTEX_MAX_CACHE_LIFETIME))
}

fn compute_usable_until(now: Instant, expires_at: Instant) -> Instant {
    let lifetime = expires_at.saturating_duration_since(now);
    let margin = VERTEX_CACHE_EXPIRY_MARGIN.min(lifetime / 2);
    expires_at.checked_sub(margin).unwrap_or(now)
}

fn build_system_instruction(req: &Request) -> Option<Value> {
    if req.system.trim().is_empty() {
        None
    } else {
        Some(json!({"parts": [{"text": req.system}]}))
    }
}

fn build_tools_value(req: &Request) -> Option<Value> {
    if req.tools.is_empty() {
        None
    } else {
        let decls: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "name": t.name,
                    "description": t.description,
                    "parametersJsonSchema": t.parameters
                })
            })
            .collect();
        Some(json!([{ "functionDeclarations": decls }]))
    }
}

fn is_vertex_auth_403(body: &str) -> bool {
    let lower = body.to_ascii_lowercase();
    crate::health::has_explicit_gcloud_auth_marker(&lower)
        || lower.contains("unauthenticated")
        || lower.contains("invalid_credentials")
        || lower.contains("access_token")
}

fn is_cached_content_error(status: u16, body: &str) -> bool {
    if status == 404 {
        return true;
    }
    if status == 400 {
        let lower = body.to_ascii_lowercase();
        return lower.contains("cachedcontent")
            || lower.contains("cached_content")
            || lower.contains("cached content")
            || (lower.contains("cache")
                && (lower.contains("expired")
                    || lower.contains("not found")
                    || lower.contains("invalid")));
    }
    false
}

/// Authentication credentials for Gemini: API key or Vertex AI.
#[derive(Clone)]
pub enum Auth {
    ApiKey(String),
    Vertex(VertexAuth),
}

/// Build the Gemini `contents` wire array from request messages, preserving parallel
/// `functionCall` batching, `thoughtSignature` forwarding, and `functionResponse` grouping.
fn build_contents(req: &Request) -> Vec<Value> {
    let mut contents: Vec<Value> = Vec::new();
    let mut prev: Option<&Message> = None;
    for m in &req.messages {
        match m {
            Message::User(t) => contents.push(json!({
                "role": "user", "parts": [{"text": t}]
            })),
            Message::UserParts(parts) => {
                let encoded: Vec<Value> = parts
                    .iter()
                    .map(|part| match part {
                        UserPart::Text(t) => json!({"text": t}),
                        UserPart::Image { mime_type, data } => json!({
                            "inlineData": {
                                "mimeType": mime_type,
                                "data": data.as_ref(),
                            }
                        }),
                    })
                    .collect();
                contents.push(json!({
                    "role": "user",
                    "parts": encoded,
                }));
            }
            Message::Assistant(t) => contents.push(json!({
                "role": "model", "parts": [{"text": t}]
            })),
            Message::ToolCall {
                name,
                arguments,
                signature,
                ..
            } => {
                let mut part = json!({"functionCall": {"name": name, "args": arguments}});
                if let Some(sig) = signature {
                    part["thoughtSignature"] = json!(sig);
                }
                if matches!(prev, Some(Message::ToolCall { .. } | Message::Assistant(_))) {
                    push_part(&mut contents, part);
                } else {
                    contents.push(json!({"role": "model", "parts": [part]}));
                }
            }
            Message::ToolResult {
                name,
                content,
                is_error,
                images,
                ..
            } => {
                let mut fr = json!({
                    "name": name,
                    "response": {"output": content, "error": is_error}
                });
                if !images.is_empty() {
                    let img_parts: Vec<Value> = images
                        .iter()
                        .map(|img| {
                            json!({
                                "inlineData": {
                                    "mimeType": img.mime_type,
                                    "data": img.data.as_ref(),
                                }
                            })
                        })
                        .collect();
                    fr["parts"] = json!(img_parts);
                }
                let part = json!({"functionResponse": fr});
                if matches!(prev, Some(Message::ToolResult { .. })) {
                    push_part(&mut contents, part);
                } else {
                    contents.push(json!({"role": "user", "parts": [part]}));
                }
            }
        }
        prev = Some(m);
    }
    contents
}

/// Append a part to the last content. Used to keep a parallel batch in one content.
fn push_part(contents: &mut [Value], part: Value) {
    if let Some(parts) = contents.last_mut().and_then(|c| c["parts"].as_array_mut()) {
        parts.push(part);
    }
}

fn thought_summaries_from(val: Option<&str>) -> bool {
    val.map(|s| {
        matches!(
            s.trim().to_ascii_lowercase().as_str(),
            "1" | "true" | "yes" | "on"
        )
    })
    .unwrap_or(false)
}

fn thought_summaries_from_env() -> bool {
    thought_summaries_from(
        std::env::var("BLYTE_GEMINI_THOUGHT_SUMMARIES")
            .ok()
            .as_deref(),
    )
}

fn duration_ms(d: Duration) -> u64 {
    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
}

/// Timing of a call that failed before any data was read.
fn no_data_timing(started: Instant) -> StreamTiming {
    StreamTiming {
        first_data_ms: None,
        first_output_ms: None,
        max_gap_ms: duration_ms(started.elapsed()),
        data_events: 0,
    }
}

const DEFAULT_HELPER_TIMEOUT_GRACE: Duration = Duration::from_secs(5);

pub struct Gemini {
    auth: Auth,
    api_root: Option<String>,
    model: String,
    thinking_level: Option<String>,
    thought_summaries: bool,
    idle_timeout: Option<Duration>,
    stream_cap: Option<Duration>,
    helper_timeout_grace: Duration,
    vertex_cache_min_bytes: usize,
    last_timing: Mutex<Option<StreamTiming>>,
}

impl Gemini {
    /// Reads `GEMINI_API_KEY`, falling back to `GOOGLE_API_KEY` as pillars does.
    pub fn from_env() -> Result<Self, ProviderError> {
        let api_key = std::env::var("GEMINI_API_KEY")
            .or_else(|_| std::env::var("GOOGLE_API_KEY"))
            .map_err(|_| ProviderError::MissingKey("GEMINI_API_KEY"))?;
        let (model, thinking_level) =
            split_effort(&std::env::var("BLYTE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()));
        Ok(Self {
            auth: Auth::ApiKey(api_key),
            api_root: None,
            model,
            thinking_level,
            thought_summaries: thought_summaries_from_env(),
            idle_timeout: None,
            stream_cap: None,
            helper_timeout_grace: DEFAULT_HELPER_TIMEOUT_GRACE,
            vertex_cache_min_bytes: DEFAULT_VERTEX_CACHE_MIN_BYTES,
            last_timing: Mutex::new(None),
        })
    }

    /// Reads Vertex AI credentials from environment variables:
    /// project from `GOOGLE_CLOUD_PROJECT`, else `CLOUDSDK_CORE_PROJECT`;
    /// location from `GOOGLE_CLOUD_LOCATION`, default `"global"`.
    pub fn vertex_from_env() -> Result<Self, ProviderError> {
        let project = std::env::var("GOOGLE_CLOUD_PROJECT")
            .ok()
            .filter(|s| !s.is_empty())
            .or_else(|| {
                std::env::var("CLOUDSDK_CORE_PROJECT")
                    .ok()
                    .filter(|s| !s.is_empty())
            })
            .ok_or(ProviderError::MissingKey("GOOGLE_CLOUD_PROJECT"))?;

        let location = std::env::var("GOOGLE_CLOUD_LOCATION")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "global".to_string());

        let env_model = std::env::var("BLYTE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into());
        let clean = env_model.strip_prefix("vertex/").unwrap_or(&env_model);
        let clean = if clean == "vertex" {
            DEFAULT_MODEL
        } else {
            clean
        };
        let (model, thinking_level) = split_effort(clean);

        Ok(Self {
            auth: Auth::Vertex(VertexAuth::new(project, location)),
            api_root: None,
            model,
            thinking_level,
            thought_summaries: thought_summaries_from_env(),
            idle_timeout: None,
            stream_cap: None,
            helper_timeout_grace: DEFAULT_HELPER_TIMEOUT_GRACE,
            vertex_cache_min_bytes: DEFAULT_VERTEX_CACHE_MIN_BYTES,
            last_timing: Mutex::new(None),
        })
    }

    /// Explicit API key constructor.
    pub fn new_api_key(api_key: impl Into<String>) -> Self {
        let (model, thinking_level) = split_effort(DEFAULT_MODEL);
        Self {
            auth: Auth::ApiKey(api_key.into()),
            api_root: None,
            model,
            thinking_level,
            thought_summaries: false,
            idle_timeout: None,
            stream_cap: None,
            helper_timeout_grace: DEFAULT_HELPER_TIMEOUT_GRACE,
            vertex_cache_min_bytes: DEFAULT_VERTEX_CACHE_MIN_BYTES,
            last_timing: Mutex::new(None),
        }
    }

    /// Explicit Vertex constructor with default model.
    pub fn new_vertex(project: impl Into<String>, location: impl Into<String>) -> Self {
        let (model, thinking_level) = split_effort(DEFAULT_MODEL);
        Self {
            auth: Auth::Vertex(VertexAuth::new(project, location)),
            api_root: None,
            model,
            thinking_level,
            thought_summaries: false,
            idle_timeout: None,
            stream_cap: None,
            helper_timeout_grace: DEFAULT_HELPER_TIMEOUT_GRACE,
            vertex_cache_min_bytes: DEFAULT_VERTEX_CACHE_MIN_BYTES,
            last_timing: Mutex::new(None),
        }
    }

    pub fn with_api_root(mut self, api_root: impl Into<String>) -> Self {
        self.api_root = Some(api_root.into().trim_end_matches('/').to_string());
        self
    }

    #[doc(hidden)]
    pub fn with_stream_timeouts(mut self, idle: Duration, cap: Duration) -> Self {
        self.idle_timeout = Some(idle);
        self.stream_cap = Some(cap);
        self
    }

    #[doc(hidden)]
    pub fn with_helper_timeout_grace(mut self, grace: Duration) -> Self {
        self.helper_timeout_grace = grace;
        self
    }

    /// Override the minimum byte threshold for Vertex AI explicit context caching.
    #[doc(hidden)]
    pub fn with_vertex_cache_min_bytes(mut self, min_bytes: usize) -> Self {
        self.vertex_cache_min_bytes = min_bytes;
        self
    }

    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let m = model.into();
        let clean = m.strip_prefix("vertex/").unwrap_or(&m);
        let (model, thinking_level) = split_effort(clean);
        self.model = model;
        self.thinking_level = thinking_level;
        self
    }

    pub fn with_thought_summaries(mut self, enabled: bool) -> Self {
        self.thought_summaries = enabled;
        self
    }

    pub fn with_token_source(mut self, source: impl TokenSource + 'static) -> Self {
        if let Auth::Vertex(ref mut v) = self.auth {
            v.token_source = Arc::new(source);
            v.cached_token = TokenCacheSlot::Local(Arc::new(TokenSlot::new()));
        }
        self
    }

    pub fn with_clock(mut self, clock: impl Fn() -> Instant + Send + Sync + 'static) -> Self {
        if let Auth::Vertex(ref mut v) = self.auth {
            v.clock = Arc::new(clock);
            v.cached_token = TokenCacheSlot::Local(Arc::new(TokenSlot::new()));
        }
        self
    }

    pub fn project(&self) -> Option<&str> {
        match &self.auth {
            Auth::Vertex(v) => Some(&v.project),
            Auth::ApiKey(_) => None,
        }
    }

    pub fn location(&self) -> Option<&str> {
        match &self.auth {
            Auth::Vertex(v) => Some(&v.location),
            Auth::ApiKey(_) => None,
        }
    }

    pub fn endpoint_url(&self) -> String {
        match (&self.auth, &self.api_root) {
            (_, Some(root)) => format!("{root}/{}:streamGenerateContent?alt=sse", self.model),
            (Auth::ApiKey(_), None) => {
                format!("{API_ROOT}/{}:streamGenerateContent?alt=sse", self.model)
            }
            (Auth::Vertex(v), None) => vertex_url(&v.project, &v.location, &self.model),
        }
    }

    pub fn get_token(&self) -> Result<String, ProviderError> {
        match &self.auth {
            Auth::Vertex(v) => v.get_token(),
            Auth::ApiKey(k) => Ok(k.clone()),
        }
    }

    pub fn invalidate_token(&self) {
        if let Auth::Vertex(v) = &self.auth {
            v.invalidate_token();
        }
    }

    /// The `thinkingLevel` sent with every request, if the model string carried an effort.
    pub fn thinking_level(&self) -> Option<&str> {
        self.thinking_level.as_deref()
    }

    /// Build the request body. Separated from the HTTP call so the wire shape is testable
    /// without a network or a key -- the mapping is where the bugs live, not the POST.
    pub fn body(&self, req: &Request) -> Value {
        self.body_with_cached_content(req, None)
    }

    /// Build the request body, optionally referencing a Vertex AI explicit `cachedContent`
    /// resource. When `cached_content` is `Some`, `systemInstruction`, `tools`, and `toolConfig`
    /// are omitted because Vertex AI rejects requests combining them with `cachedContent`.
    pub fn body_with_cached_content(&self, req: &Request, cached_content: Option<&str>) -> Value {
        self.build_request_body(req, build_contents(req), cached_content)
    }

    fn build_request_body(
        &self,
        req: &Request,
        contents: Vec<Value>,
        cached_content: Option<&str>,
    ) -> Value {
        let mut body = json!({ "contents": contents });
        if let Some(name) = cached_content {
            body["cachedContent"] = json!(name);
        } else {
            if let Some(sys) = build_system_instruction(req) {
                body["systemInstruction"] = sys;
            }
            if let Some(tools) = build_tools_value(req) {
                body["tools"] = tools;
            }
        }
        let mut generation = serde_json::Map::new();
        if let Some(max) = req.max_output_tokens {
            generation.insert("maxOutputTokens".into(), json!(max));
        }
        let mut thinking = serde_json::Map::new();
        if let Some(level) = &self.thinking_level {
            thinking.insert("thinkingLevel".into(), json!(level));
        }
        if self.thought_summaries {
            thinking.insert("includeThoughts".into(), json!(true));
        }
        if !thinking.is_empty() {
            generation.insert("thinkingConfig".into(), Value::Object(thinking));
        }
        if !generation.is_empty() {
            body["generationConfig"] = Value::Object(generation);
        }
        body
    }

    /// Parse a response body. Also separated for testing: this is where a provider's shape
    /// changes silently under you.
    pub fn parse(v: &Value) -> Result<Response, ProviderError> {
        let usage = if let Some(u) = v.get("usageMetadata") {
            let n = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
            Usage {
                input: n("promptTokenCount").saturating_sub(n("cachedContentTokenCount")),
                cached: n("cachedContentTokenCount"),
                cache_write: 0,
                output: n("candidatesTokenCount"),
                thinking: n("thoughtsTokenCount"),
            }
        } else {
            Usage::default()
        };

        let Some(cand) = v.get("candidates").and_then(|c| c.get(0)) else {
            let pf = v.get("promptFeedback");
            let block_reason = pf
                .and_then(|p| p.get("blockReason"))
                .and_then(|r| r.as_str())
                .map(String::from);
            let block_reason_message = pf
                .and_then(|p| p.get("blockReasonMessage"))
                .and_then(|m| m.as_str())
                .map(String::from);
            return Err(ProviderError::NoAnswer {
                block_reason,
                block_reason_message,
                usage,
            });
        };

        if !cand.is_object() {
            return Err(ProviderError::Parse(format!("malformed candidate in {v}")));
        }

        if let Some(c) = cand.get("content") {
            if !c.is_object() {
                return Err(ProviderError::Parse(format!("malformed candidate in {v}")));
            }
            if let Some(p) = c.get("parts") {
                if !p.is_array() {
                    return Err(ProviderError::Parse(format!("malformed candidate in {v}")));
                }
            }
        }

        let mut out = Response {
            finish_reason: cand
                .get("finishReason")
                .and_then(|f| f.as_str())
                .map(String::from),
            usage,
            ..Default::default()
        };

        if let Some(parts) = cand.pointer("/content/parts").and_then(|p| p.as_array()) {
            let mut pending_signature: Option<String> = None;
            for (i, part) in parts.iter().enumerate() {
                let is_thought = part
                    .get("thought")
                    .and_then(|t| t.as_bool())
                    .unwrap_or(false);
                if !is_thought {
                    if let Some(t) = part.get("text").and_then(|t| t.as_str()) {
                        out.text.push_str(t);
                    }
                }
                if let Some(fc) = part.get("functionCall") {
                    let sig = part
                        .get("thoughtSignature")
                        .and_then(|s| s.as_str())
                        .map(String::from)
                        .or_else(|| pending_signature.take());
                    pending_signature = None;
                    out.tool_calls.push(ToolCall {
                        signature: sig,
                        // Synthesised: Gemini does not issue ids. Stable within a turn, which
                        // is all the loop needs to pair a result with its call.
                        id: format!("call_{i}"),
                        name: fc
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or_default()
                            .to_string(),
                        arguments: fc.get("args").cloned().unwrap_or(json!({})),
                    });
                } else if let Some(s) = part.get("thoughtSignature").and_then(|s| s.as_str()) {
                    pending_signature = Some(s.to_string());
                }
            }
        }

        Ok(out)
    }

    /// Read an SSE stream from `:streamGenerateContent?alt=sse`, merge the chunks into a single
    /// `generateContent`-shaped JSON value, and parse it with [`Self::parse`].
    pub fn parse_stream<R: std::io::BufRead>(
        reader: R,
        cap: Duration,
        started: Instant,
    ) -> Result<Response, ProviderError> {
        Self::parse_stream_timed(reader, cap, started, &mut StreamTiming::default())
    }

    /// As [`Self::parse_stream`], and fills `timing` with when the data arrived. `timing` is
    /// complete on every return path, including errors: the trailing silence (from the last data
    /// event, or from `started`, to the end of the stream) is added after the read loop returns.
    pub fn parse_stream_timed<R: std::io::BufRead>(
        reader: R,
        cap: Duration,
        started: Instant,
        timing: &mut StreamTiming,
    ) -> Result<Response, ProviderError> {
        Self::parse_stream_timed_with_text(reader, cap, started, timing, None)
    }

    /// As [`Self::parse_stream_timed`], invoking `on_text` as non-thought assistant text arrives.
    pub fn parse_stream_timed_with_text<R: std::io::BufRead>(
        reader: R,
        cap: Duration,
        started: Instant,
        timing: &mut StreamTiming,
        on_text: Option<&mut dyn FnMut(&str)>,
    ) -> Result<Response, ProviderError> {
        let mut last_data = started;
        let result = Self::read_stream(reader, cap, started, timing, &mut last_data, on_text);
        let trailing = duration_ms(last_data.elapsed());
        timing.max_gap_ms = timing.max_gap_ms.max(trailing);
        result
    }

    fn read_stream<R: std::io::BufRead>(
        mut reader: R,
        cap: Duration,
        started: Instant,
        timing: &mut StreamTiming,
        last_data: &mut Instant,
        mut on_text: Option<&mut dyn FnMut(&str)>,
    ) -> Result<Response, ProviderError> {
        let mut merged_parts: Vec<Value> = Vec::new();
        let mut finish_reason: Option<Value> = None;
        let mut usage_metadata: Option<Value> = None;
        let mut prompt_feedback: Option<Value> = None;
        let mut model_version: Option<Value> = None;
        let mut saw_candidate = false;

        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).map_err(|e| {
                let msg = e.to_string();
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                ) && !msg.to_ascii_lowercase().contains("timed out")
                {
                    ProviderError::Transport(format!("timed out: {e}"))
                } else {
                    ProviderError::Transport(msg)
                }
            })?;
            if n == 0 {
                if started.elapsed() > cap {
                    return Err(ProviderError::Transport(format!(
                        "timed out: stream exceeded {}s",
                        cap.as_secs()
                    )));
                }
                break;
            }
            if started.elapsed() > cap {
                return Err(ProviderError::Transport(format!(
                    "timed out: stream exceeded {}s",
                    cap.as_secs()
                )));
            }

            let trimmed = line.trim();
            if trimmed.is_empty()
                || trimmed.starts_with(':')
                || trimmed.starts_with("event:")
                || trimmed.starts_with("id:")
                || trimmed.starts_with("retry:")
            {
                continue;
            }
            let Some(rest) = trimmed.strip_prefix("data:") else {
                continue;
            };
            let now = Instant::now();
            timing.first_data_ms = timing
                .first_data_ms
                .or(Some(duration_ms(now.duration_since(started))));
            timing.max_gap_ms = timing
                .max_gap_ms
                .max(duration_ms(now.duration_since(*last_data)));
            timing.data_events = timing.data_events.saturating_add(1);
            *last_data = now;
            let data = rest.trim();
            if data.is_empty() || data == "[DONE]" {
                continue;
            }

            let chunk: Value = serde_json::from_str(data)
                .map_err(|e| ProviderError::Parse(format!("failed to parse SSE data: {e}")))?;

            if let Some(err_val) = chunk.get("error") {
                if !err_val.is_null() {
                    let status = err_val
                        .get("code")
                        .and_then(|c| c.as_u64())
                        .and_then(|c| u16::try_from(c).ok())
                        .unwrap_or(500);
                    return Err(ProviderError::Api {
                        status,
                        body: data.to_string(),
                    });
                }
            }

            if let Some(u) = chunk.get("usageMetadata") {
                usage_metadata = Some(u.clone());
            }
            if let Some(pf) = chunk.get("promptFeedback") {
                prompt_feedback = Some(pf.clone());
            }
            if let Some(mv) = chunk.get("modelVersion") {
                model_version = Some(mv.clone());
            }

            if let Some(cand) = chunk.get("candidates").and_then(|c| c.get(0)) {
                if !cand.is_object() {
                    return Err(ProviderError::Parse(format!(
                        "malformed candidate in {chunk}"
                    )));
                }
                if let Some(c) = cand.get("content") {
                    if !c.is_object() {
                        return Err(ProviderError::Parse(format!(
                            "malformed candidate in {chunk}"
                        )));
                    }
                    if let Some(p) = c.get("parts") {
                        if !p.is_array() {
                            return Err(ProviderError::Parse(format!(
                                "malformed candidate in {chunk}"
                            )));
                        }
                    }
                }

                saw_candidate = true;
                if let Some(fr) = cand.get("finishReason") {
                    if !fr.is_null() {
                        finish_reason = Some(fr.clone());
                    }
                }
                if let Some(parts) = cand.pointer("/content/parts").and_then(|p| p.as_array()) {
                    for part in parts {
                        let is_text_only = part.get("text").and_then(|t| t.as_str()).is_some()
                            && part.get("functionCall").is_none();
                        let thought_flag = part
                            .get("thought")
                            .and_then(|b| b.as_bool())
                            .unwrap_or(false);

                        let has_non_thought_output = part.get("functionCall").is_some()
                            || (!thought_flag
                                && part
                                    .get("text")
                                    .and_then(|t| t.as_str())
                                    .is_some_and(|s| !s.is_empty()));
                        if has_non_thought_output {
                            timing.first_output_ms = timing
                                .first_output_ms
                                .or(Some(duration_ms(now.duration_since(started))));
                        }

                        if !thought_flag {
                            if let Some(text) = part
                                .get("text")
                                .and_then(|t| t.as_str())
                                .filter(|s| !s.is_empty())
                            {
                                if let Some(cb) = on_text.as_deref_mut() {
                                    cb(text);
                                }
                            }
                        }

                        if is_text_only && thought_flag {
                            let prev_is_thought_only = merged_parts.last().is_some_and(|prev| {
                                prev.get("functionCall").is_none()
                                    && prev
                                        .get("thought")
                                        .and_then(|b| b.as_bool())
                                        .unwrap_or(false)
                            });
                            if prev_is_thought_only {
                                if let Some(sig) = part.get("thoughtSignature") {
                                    if let Some(obj) =
                                        merged_parts.last_mut().and_then(|p| p.as_object_mut())
                                    {
                                        obj.insert("thoughtSignature".into(), sig.clone());
                                    }
                                }
                            } else {
                                let mut placeholder = serde_json::Map::new();
                                placeholder.insert("thought".into(), Value::Bool(true));
                                if let Some(sig) = part.get("thoughtSignature") {
                                    placeholder.insert("thoughtSignature".into(), sig.clone());
                                }
                                merged_parts.push(Value::Object(placeholder));
                            }
                            continue;
                        }

                        let can_concat = is_text_only
                            && merged_parts.last().is_some_and(|prev| {
                                prev.get("text").and_then(|t| t.as_str()).is_some()
                                    && prev.get("functionCall").is_none()
                                    && !prev
                                        .get("thought")
                                        .and_then(|b| b.as_bool())
                                        .unwrap_or(false)
                            });

                        if can_concat {
                            if let Some(prev) = merged_parts.last_mut() {
                                if let Some(curr_text) = part.get("text").and_then(|t| t.as_str()) {
                                    if let Some(Value::String(prev_text)) = prev.get_mut("text") {
                                        prev_text.push_str(curr_text);
                                    }
                                }
                                if let Some(sig) = part.get("thoughtSignature") {
                                    if let Some(obj) = prev.as_object_mut() {
                                        obj.insert("thoughtSignature".into(), sig.clone());
                                    }
                                }
                            }
                        } else {
                            merged_parts.push(part.clone());
                        }
                    }
                }
            }
        }

        let mut merged = serde_json::Map::new();
        if saw_candidate {
            let mut cand = serde_json::Map::new();
            let mut content = serde_json::Map::new();
            content.insert("role".into(), json!("model"));
            content.insert("parts".into(), Value::Array(merged_parts));
            cand.insert("content".into(), Value::Object(content));
            if let Some(fr) = finish_reason {
                cand.insert("finishReason".into(), fr);
            }
            merged.insert("candidates".into(), Value::Array(vec![Value::Object(cand)]));
        }
        if let Some(u) = usage_metadata {
            merged.insert("usageMetadata".into(), u);
        }
        if let Some(pf) = prompt_feedback {
            merged.insert("promptFeedback".into(), pf);
        }
        if let Some(mv) = model_version {
            merged.insert("modelVersion".into(), mv);
        }

        Self::parse(&Value::Object(merged))
    }

    /// Parse a models list response body from Google GenAI `models.list`.
    ///
    /// # Parameters
    /// - `v`: The parsed JSON response object from the models endpoint.
    ///
    /// # Returns
    /// A vector of [`ModelInfo`] describing models that support `generateContent`.
    ///
    /// # Errors
    /// Returns [`ProviderError::Parse`] if the payload cannot be processed.
    pub fn parse_models_list(v: &Value) -> Result<Vec<ModelInfo>, ProviderError> {
        let mut out = Vec::new();
        // The models endpoint returns an array under the "models" key.
        if let Some(models) = v.get("models").and_then(|m| m.as_array()) {
            for m in models {
                // Models advertise supported operations; filter out models without content generation (e.g. embedContent only).
                let supports_generation = m
                    .get("supportedGenerationMethods")
                    .and_then(|g| g.as_array())
                    .map(|arr| {
                        arr.iter()
                            .any(|method| method.as_str() == Some("generateContent"))
                    })
                    .unwrap_or(false);

                if !supports_generation {
                    continue;
                }

                // Google prefixes model resource names with "models/"; strip it to yield the canonical model identifier.
                let raw_name = m.get("name").and_then(|n| n.as_str()).unwrap_or_default();
                let id = raw_name
                    .strip_prefix("models/")
                    .unwrap_or(raw_name)
                    .to_string();
                if id.is_empty() {
                    continue;
                }

                // Use the human-readable displayName if provided; fallback to the model identifier.
                let display_name = m
                    .get("displayName")
                    .and_then(|d| d.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| id.clone());

                let description = m
                    .get("description")
                    .and_then(|d| d.as_str())
                    .map(String::from);

                let input_token_limit = m
                    .get("inputTokenLimit")
                    .and_then(|v| v.as_u64())
                    .filter(|&n| n > 0);

                out.push(ModelInfo {
                    id,
                    display_name,
                    description,
                    provider: "gemini".to_string(),
                    input_token_limit,
                });
            }
        }
        Ok(out)
    }
}

enum StreamEvent {
    HeadOk,
    Chunk(Vec<u8>),
    Eof,
    ApiError {
        status: u16,
        body: String,
        retry_after: Option<Duration>,
    },
    TransportError(String),
    IoError(std::io::Error),
}

enum HeadOutcome {
    Ok(std::sync::mpsc::Receiver<StreamEvent>),
    Api {
        status: u16,
        body: String,
        retry_after: Option<Duration>,
    },
    Transport(String),
}

struct ChannelReader {
    rx: std::sync::mpsc::Receiver<StreamEvent>,
    buf: Vec<u8>,
    pos: usize,
    idle: Duration,
    cap: Duration,
    deadline: Instant,
    eof: bool,
}

impl std::io::Read for ChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if Instant::now() >= self.deadline {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("timed out: stream exceeded {:?}", self.cap),
            ));
        }
        if self.pos < self.buf.len() {
            let n = out.len().min(self.buf.len() - self.pos);
            out[..n].copy_from_slice(&self.buf[self.pos..self.pos + n]);
            self.pos += n;
            if self.pos == self.buf.len() {
                self.buf.clear();
                self.pos = 0;
            }
            return Ok(n);
        }
        if self.eof {
            return Ok(0);
        }
        loop {
            let remaining = self.deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("timed out: stream exceeded {:?}", self.cap),
                ));
            }
            let wait = self.idle.min(remaining);
            match self.rx.recv_timeout(wait) {
                Ok(StreamEvent::Chunk(bytes)) => {
                    if bytes.is_empty() {
                        continue;
                    }
                    let n = out.len().min(bytes.len());
                    out[..n].copy_from_slice(&bytes[..n]);
                    if n < bytes.len() {
                        self.buf = bytes;
                        self.pos = n;
                    }
                    return Ok(n);
                }
                Ok(StreamEvent::Eof) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(StreamEvent::IoError(e)) => return Err(e),
                Ok(StreamEvent::TransportError(msg)) => return Err(std::io::Error::other(msg)),
                Ok(StreamEvent::HeadOk) | Ok(StreamEvent::ApiError { .. }) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if Instant::now() >= self.deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("timed out: stream exceeded {:?}", self.cap),
                        ));
                    }
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("timed out: idle for {:?}", self.idle),
                    ));
                }
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::UnexpectedEof,
                        "stream reader disconnected",
                    ));
                }
            }
        }
    }
}

#[derive(Clone, Copy)]
struct StreamTimeouts {
    idle: Duration,
    cap: Duration,
    deadline: Instant,
    helper_grace: Duration,
}

fn start_stream_request(
    agent: ureq::Agent,
    url: String,
    auth_header: (&'static str, String),
    body: Arc<[u8]>,
    timeouts: StreamTimeouts,
) -> HeadOutcome {
    let StreamTimeouts {
        idle,
        cap,
        deadline,
        helper_grace,
    } = timeouts;
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return HeadOutcome::Transport(format!("timed out: stream exceeded {cap:?}"));
    }
    let default_idle = Duration::from_secs(crate::model_idle_timeout_secs());
    let ureq_timeout = remaining.saturating_add(helper_grace);
    let (tx, rx) = std::sync::mpsc::channel();
    let (header_name, header_value) = auth_header;

    std::thread::spawn(move || {
        let mut req = agent
            .post(&url)
            .set(header_name, &header_value)
            .set("content-type", "application/json")
            .set("Accept", "text/event-stream");
        if ureq_timeout < default_idle {
            req = req.timeout(ureq_timeout);
        }
        let resp = req.send_bytes(&body);

        match resp {
            Ok(r) => {
                if tx.send(StreamEvent::HeadOk).is_err() {
                    return;
                }
                let mut reader = r.into_reader();
                let mut buf = [0u8; 8192];
                loop {
                    match std::io::Read::read(&mut reader, &mut buf) {
                        Ok(0) => {
                            drop(reader);
                            let _ = tx.send(StreamEvent::Eof);
                            break;
                        }
                        Ok(n) => {
                            if tx.send(StreamEvent::Chunk(buf[..n].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            drop(reader);
                            let _ = tx.send(StreamEvent::IoError(e));
                            break;
                        }
                    }
                }
            }
            Err(ureq::Error::Status(status, r)) => {
                let retry_after = crate::extract_retry_after(&r);
                let body = r.into_string().unwrap_or_default();
                let _ = tx.send(StreamEvent::ApiError {
                    status,
                    body,
                    retry_after,
                });
            }
            Err(e) => {
                let _ = tx.send(StreamEvent::TransportError(e.to_string()));
            }
        }
    });

    let wait = idle.min(deadline.saturating_duration_since(Instant::now()));
    match rx.recv_timeout(wait) {
        Ok(StreamEvent::HeadOk) => HeadOutcome::Ok(rx),
        Ok(StreamEvent::ApiError {
            status,
            body,
            retry_after,
        }) => HeadOutcome::Api {
            status,
            body,
            retry_after,
        },
        Ok(StreamEvent::TransportError(msg)) => HeadOutcome::Transport(msg),
        Ok(StreamEvent::IoError(e)) => HeadOutcome::Transport(e.to_string()),
        Ok(StreamEvent::Chunk(_)) | Ok(StreamEvent::Eof) => {
            HeadOutcome::Transport("unexpected stream state before response headers".to_string())
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            if Instant::now() >= deadline {
                HeadOutcome::Transport(format!("timed out: stream exceeded {cap:?}"))
            } else {
                HeadOutcome::Transport(format!("timed out: idle for {idle:?}"))
            }
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => HeadOutcome::Transport(
            "request thread disconnected before response headers".to_string(),
        ),
    }
}

fn fetch_vertex_token_with_deadline(
    vertex: &VertexAuth,
    deadline: Instant,
    cap: Duration,
    req_timeout: Option<Duration>,
    started: Instant,
    timing: &mut Option<StreamTiming>,
) -> Result<String, ProviderError> {
    let rem = deadline.saturating_duration_since(Instant::now());
    if rem.is_zero() {
        *timing = Some(no_data_timing(started));
        return Err(crate::with_request_timeout_message(
            ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
            req_timeout,
            started,
        ));
    }
    match vertex.get_token_with_timeout(rem) {
        Ok(t) => Ok(t),
        Err(e) => {
            if !e.is_auth_error() && Instant::now() >= deadline {
                *timing = Some(no_data_timing(started));
                return Err(crate::with_request_timeout_message(
                    ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                    req_timeout,
                    started,
                ));
            }
            Err(e)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn send_vertex_stream_request(
    agent: &ureq::Agent,
    url: &str,
    vertex: &VertexAuth,
    token: &mut String,
    body_bytes: Arc<[u8]>,
    timeouts: StreamTimeouts,
    req_timeout: Option<Duration>,
    started: Instant,
    timing: &mut Option<StreamTiming>,
) -> Result<HeadOutcome, ProviderError> {
    let first = start_stream_request(
        agent.clone(),
        url.to_string(),
        ("Authorization", format!("Bearer {token}")),
        Arc::clone(&body_bytes),
        timeouts,
    );
    if matches!(first, HeadOutcome::Api { status: 401, .. }) {
        vertex.invalidate_token();
        *token = fetch_vertex_token_with_deadline(
            vertex,
            timeouts.deadline,
            timeouts.cap,
            req_timeout,
            started,
            timing,
        )?;
        if timeouts
            .deadline
            .saturating_duration_since(Instant::now())
            .is_zero()
        {
            *timing = Some(no_data_timing(started));
            return Err(crate::with_request_timeout_message(
                ProviderError::Transport(format!("timed out: stream exceeded {:?}", timeouts.cap)),
                req_timeout,
                started,
            ));
        }
        let second = start_stream_request(
            agent.clone(),
            url.to_string(),
            ("Authorization", format!("Bearer {token}")),
            body_bytes,
            timeouts,
        );
        if let HeadOutcome::Api {
            status: 401, body, ..
        } = second
        {
            *timing = Some(no_data_timing(started));
            return Err(ProviderError::Auth(format!(
                "Vertex AI rejected credentials (HTTP 401) after token refresh: {}; run `{}`",
                body.trim(),
                crate::health::GCLOUD_ADC_RECOVERY_COMMAND
            )));
        }
        if let HeadOutcome::Api {
            status: 403,
            body,
            retry_after,
        } = second
        {
            if is_vertex_auth_403(&body) {
                *timing = Some(no_data_timing(started));
                return Err(ProviderError::Auth(format!(
                    "Vertex AI authentication rejected (HTTP 403): {}; run `{}`",
                    body.trim(),
                    crate::health::GCLOUD_ADC_RECOVERY_COMMAND
                )));
            }
            return Ok(HeadOutcome::Api {
                status: 403,
                body,
                retry_after,
            });
        }
        Ok(second)
    } else if let HeadOutcome::Api {
        status: 403,
        body,
        retry_after,
    } = first
    {
        if is_vertex_auth_403(&body) {
            *timing = Some(no_data_timing(started));
            return Err(ProviderError::Auth(format!(
                "Vertex AI authentication rejected (HTTP 403): {}; run `{}`",
                body.trim(),
                crate::health::GCLOUD_ADC_RECOVERY_COMMAND
            )));
        }
        Ok(HeadOutcome::Api {
            status: 403,
            body,
            retry_after,
        })
    } else {
        Ok(first)
    }
}

impl Gemini {
    #[allow(clippy::too_many_arguments)]
    fn resolve_vertex_cached_content(
        &self,
        agent: &ureq::Agent,
        endpoint_url: &str,
        vertex: &VertexAuth,
        token: &mut String,
        req: &Request,
        contents: &[Value],
        timeouts: StreamTimeouts,
        started: Instant,
        timing: &mut Option<StreamTiming>,
    ) -> Result<Option<ResolvedCachedContent>, ProviderError> {
        if !vertex_explicit_cache_enabled_from_env() {
            return Ok(None);
        }
        let system_val = build_system_instruction(req);
        let tools_val = build_tools_value(req);
        let prefix_len = compute_cacheable_prefix_len(contents, DEFAULT_VERTEX_CACHE_PREFIX_STRIDE);
        if system_val.is_none() && tools_val.is_none() && prefix_len == 0 {
            return Ok(None);
        }
        let canonical_system = system_val.as_ref().map(canonical_json_string);
        let canonical_tools = tools_val.as_ref().map(canonical_json_string);
        let canonical_prefix =
            (prefix_len > 0).then(|| canonical_json_array(&contents[..prefix_len]));
        let combined_bytes = canonical_system.as_ref().map_or(0, String::len)
            + canonical_tools.as_ref().map_or(0, String::len)
            + canonical_prefix.as_ref().map_or(0, String::len);
        if combined_bytes < self.vertex_cache_min_bytes {
            return Ok(None);
        }

        let target = derive_vertex_cache_target(
            endpoint_url,
            &vertex.project,
            &vertex.location,
            &self.model,
        );
        let key = ExplicitCacheKey::compute(
            &target.location_base,
            &self.model,
            canonical_system.as_deref(),
            canonical_tools.as_deref(),
            canonical_prefix.as_deref(),
        );
        let cache = vertex_explicit_cache();
        let now = vertex.now();
        match cache.lookup(&key, now) {
            CacheLookup::Hit(resource_name) => {
                return Ok(Some(ResolvedCachedContent {
                    key,
                    resource_name,
                    prefix_len,
                }));
            }
            CacheLookup::Negative => return Ok(None),
            CacheLookup::Miss => {}
        }

        let ttl = Duration::from_secs(vertex_cache_ttl_secs_from_env());
        let mut create_body = json!({
            "model": target.model_resource,
            "ttl": format!("{}s", ttl.as_secs().max(1)),
        });
        if let Some(sys) = system_val {
            create_body["systemInstruction"] = sys;
        }
        if let Some(tools) = tools_val {
            create_body["tools"] = tools;
        }
        if prefix_len > 0 {
            create_body["contents"] = Value::Array(contents[..prefix_len].to_vec());
        }
        let payload = serde_json::to_vec(&create_body).map_err(|e| {
            ProviderError::Parse(format!("failed to serialize cachedContents body: {e}"))
        })?;

        let rem = timeouts.deadline.saturating_duration_since(Instant::now());
        if rem.is_zero() {
            *timing = Some(no_data_timing(started));
            return Err(crate::with_request_timeout_message(
                ProviderError::Transport(format!("timed out: stream exceeded {:?}", timeouts.cap)),
                req.timeout,
                started,
            ));
        }

        let post_once =
            |tok: &str, timeout: Duration| -> Result<ureq::Response, Box<ureq::Error>> {
                agent
                    .post(&target.cached_contents_url)
                    .timeout(timeout)
                    .set("Authorization", &format!("Bearer {tok}"))
                    .set("content-type", "application/json")
                    .send_bytes(&payload)
                    .map_err(Box::new)
            };

        let first_timeout = rem.min(VERTEX_CACHE_CREATE_TIMEOUT);
        let resp = match post_once(token, first_timeout) {
            Err(err) if matches!(*err, ureq::Error::Status(401, _)) => {
                vertex.invalidate_token();
                *token = fetch_vertex_token_with_deadline(
                    vertex,
                    timeouts.deadline,
                    timeouts.cap,
                    req.timeout,
                    started,
                    timing,
                )?;
                let rem_retry = timeouts.deadline.saturating_duration_since(Instant::now());
                if rem_retry.is_zero() {
                    *timing = Some(no_data_timing(started));
                    return Err(crate::with_request_timeout_message(
                        ProviderError::Transport(format!(
                            "timed out: stream exceeded {:?}",
                            timeouts.cap
                        )),
                        req.timeout,
                        started,
                    ));
                }
                match post_once(token, rem_retry.min(VERTEX_CACHE_CREATE_TIMEOUT)) {
                    Err(err) if matches!(*err, ureq::Error::Status(401, _)) => {
                        let body = match *err {
                            ureq::Error::Status(_, r) => r.into_string().unwrap_or_default(),
                            _ => String::new(),
                        };
                        *timing = Some(no_data_timing(started));
                        return Err(ProviderError::Auth(format!(
                            "Vertex AI rejected credentials (HTTP 401) after token refresh: {}; run `{}`",
                            body.trim(),
                            crate::health::GCLOUD_ADC_RECOVERY_COMMAND
                        )));
                    }
                    other => other,
                }
            }
            other => other,
        };

        let finished_now = vertex.now();
        match resp.map_err(|e| *e) {
            Ok(r) => {
                let Ok(v) = r.into_json::<Value>() else {
                    return Ok(None);
                };
                let Some(name) = v
                    .get("name")
                    .and_then(|n| n.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                else {
                    return Ok(None);
                };
                let expire_time = v.get("expireTime").and_then(|e| e.as_str());
                let expires_at = compute_expires_at(finished_now, ttl, expire_time);
                let usable_until = compute_usable_until(finished_now, expires_at);
                cache.insert_active(key, name.clone(), expires_at, usable_until, finished_now);
                Ok(Some(ResolvedCachedContent {
                    key,
                    resource_name: name,
                    prefix_len,
                }))
            }
            Err(ureq::Error::Status(403, r)) => {
                let body = r.into_string().unwrap_or_default();
                if is_vertex_auth_403(&body) {
                    *timing = Some(no_data_timing(started));
                    return Err(ProviderError::Auth(format!(
                        "Vertex AI authentication rejected (HTTP 403): {}; run `{}`",
                        body.trim(),
                        crate::health::GCLOUD_ADC_RECOVERY_COMMAND
                    )));
                }
                cache.insert_negative(
                    key,
                    finished_now + VERTEX_NEGATIVE_CACHE_COOLDOWN,
                    finished_now,
                );
                Ok(None)
            }
            Err(ureq::Error::Status(status, _)) if (400..500).contains(&status) => {
                cache.insert_negative(
                    key,
                    finished_now + VERTEX_NEGATIVE_CACHE_COOLDOWN,
                    finished_now,
                );
                Ok(None)
            }
            Err(ureq::Error::Status(_, _)) | Err(ureq::Error::Transport(_)) => {
                if Instant::now() >= timeouts.deadline {
                    *timing = Some(no_data_timing(started));
                    return Err(crate::with_request_timeout_message(
                        ProviderError::Transport(format!(
                            "timed out: stream exceeded {:?}",
                            timeouts.cap
                        )),
                        req.timeout,
                        started,
                    ));
                }
                Ok(None)
            }
        }
    }

    /// One streaming call. `timing` is set once the call has been sent, on success and on error.
    fn complete_timed(
        &self,
        req: &Request,
        timing: &mut Option<StreamTiming>,
        on_text: Option<&mut dyn FnMut(&str)>,
    ) -> Result<Response, ProviderError> {
        let url = self.endpoint_url();
        let agent = crate::streaming_http_client().clone();
        let base_idle = self
            .idle_timeout
            .unwrap_or_else(|| Duration::from_secs(crate::model_idle_timeout_secs()));
        let base_cap = self
            .stream_cap
            .unwrap_or_else(|| Duration::from_secs(crate::model_stream_cap_secs()));
        let idle = req.timeout.map_or(base_idle, |t| base_idle.min(t));
        let cap = req.timeout.map_or(base_cap, |t| base_cap.min(t));
        let started = Instant::now();
        let deadline = started
            .checked_add(cap)
            .unwrap_or_else(|| started + Duration::from_secs(365 * 24 * 3600));
        let timeouts = StreamTimeouts {
            idle,
            cap,
            deadline,
            helper_grace: self.helper_timeout_grace,
        };

        let outcome = match &self.auth {
            Auth::ApiKey(key) => {
                let body_bytes: Arc<[u8]> = serde_json::to_vec(&self.body(req))
                    .map_err(|e| {
                        ProviderError::Parse(format!("failed to serialize request body: {e}"))
                    })?
                    .into();
                start_stream_request(
                    agent,
                    url,
                    ("x-goog-api-key", key.clone()),
                    body_bytes,
                    timeouts,
                )
            }
            Auth::Vertex(vertex) => {
                let mut token = fetch_vertex_token_with_deadline(
                    vertex,
                    deadline,
                    cap,
                    req.timeout,
                    started,
                    timing,
                )?;
                let mut full_contents = Some(build_contents(req));
                let cached = self.resolve_vertex_cached_content(
                    &agent,
                    &url,
                    vertex,
                    &mut token,
                    req,
                    full_contents.as_deref().expect("full_contents present"),
                    timeouts,
                    started,
                    timing,
                )?;
                let body_val = match &cached {
                    Some(resolved) => {
                        let contents = full_contents.as_deref().expect("full_contents present");
                        self.build_request_body(
                            req,
                            contents[resolved.prefix_len..].to_vec(),
                            Some(&resolved.resource_name),
                        )
                    }
                    None => self.build_request_body(
                        req,
                        full_contents.take().expect("full_contents present"),
                        None,
                    ),
                };
                let body_bytes: Arc<[u8]> = serde_json::to_vec(&body_val)
                    .map_err(|e| {
                        ProviderError::Parse(format!("failed to serialize request body: {e}"))
                    })?
                    .into();
                let mut outcome = send_vertex_stream_request(
                    &agent,
                    &url,
                    vertex,
                    &mut token,
                    body_bytes,
                    timeouts,
                    req.timeout,
                    started,
                    timing,
                )?;
                if let Some(resolved) = cached {
                    if let HeadOutcome::Api {
                        status, ref body, ..
                    } = outcome
                    {
                        if is_cached_content_error(status, body) {
                            vertex_explicit_cache().evict(&resolved.key);
                            let fallback_contents = full_contents
                                .take()
                                .expect("full_contents retained for retry");
                            let fallback_bytes: Arc<[u8]> = serde_json::to_vec(
                                &self.build_request_body(req, fallback_contents, None),
                            )
                            .map_err(|e| {
                                ProviderError::Parse(format!(
                                    "failed to serialize request body: {e}"
                                ))
                            })?
                            .into();
                            outcome = send_vertex_stream_request(
                                &agent,
                                &url,
                                vertex,
                                &mut token,
                                fallback_bytes,
                                timeouts,
                                req.timeout,
                                started,
                                timing,
                            )?;
                        }
                    }
                }
                outcome
            }
        };

        let result = match outcome {
            HeadOutcome::Ok(rx) => {
                let channel_reader = ChannelReader {
                    rx,
                    buf: Vec::new(),
                    pos: 0,
                    idle,
                    cap,
                    deadline,
                    eof: false,
                };
                let reader = std::io::BufReader::new(channel_reader);
                let mut call_timing = StreamTiming::default();
                let parsed = Self::parse_stream_timed_with_text(
                    reader,
                    cap,
                    started,
                    &mut call_timing,
                    on_text,
                );
                *timing = Some(call_timing);
                parsed
            }
            HeadOutcome::Api {
                status,
                body,
                retry_after,
            } => {
                *timing = Some(no_data_timing(started));
                Err(crate::api_error_with_retry_after(status, body, retry_after))
            }
            HeadOutcome::Transport(msg) => {
                *timing = Some(no_data_timing(started));
                Err(ProviderError::Transport(msg))
            }
        };
        result.map_err(|e| crate::with_request_timeout_message(e, req.timeout, started))
    }
}

impl Provider for Gemini {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut timing = None;
        let result = self.complete_timed(req, &mut timing, None);
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = timing;
        result
    }

    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut timing = None;
        let result = self.complete_timed(req, &mut timing, Some(on_text));
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = timing;
        result
    }

    fn last_stream_timing(&self) -> Option<StreamTiming> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn model_id(&self) -> String {
        match self.auth {
            Auth::Vertex(_) => format!("vertex/{}", self.model),
            Auth::ApiKey(_) => format!("gemini/{}", self.model),
        }
    }

    fn effort(&self) -> Option<String> {
        self.thinking_level().map(String::from)
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models_with_timeout(crate::DISCOVERY_TIMEOUT)
    }

    fn list_models_with_timeout(&self, timeout: Duration) -> Result<Vec<ModelInfo>, ProviderError> {
        let api_key = match &self.auth {
            Auth::ApiKey(key) => key,
            Auth::Vertex(_) => {
                let mut models: Vec<ModelInfo> = VERTEX_STANDARD_MODELS
                    .iter()
                    .map(|&(id, display_name)| ModelInfo {
                        id: id.to_string(),
                        display_name: display_name.to_string(),
                        description: None,
                        provider: "vertex".to_string(),
                        input_token_limit: Some(crate::default_context_window_for_model(id)),
                    })
                    .collect();
                let configured_id = format!("vertex/{}", self.model);
                if !models.iter().any(|m| m.id == configured_id) {
                    models.push(ModelInfo {
                        id: configured_id.clone(),
                        display_name: configured_id.clone(),
                        description: None,
                        provider: "vertex".to_string(),
                        input_token_limit: Some(crate::default_context_window_for_model(
                            &configured_id,
                        )),
                    });
                }
                return Ok(models);
            }
        };
        let url = self.api_root.as_deref().unwrap_or(API_ROOT);
        let agent = crate::http_client();
        let resp = agent
            .get(url)
            .timeout(timeout)
            .set("x-goog-api-key", api_key)
            .call();

        match resp {
            Ok(r) => {
                let v: Value = r
                    .into_json()
                    .map_err(|e| ProviderError::Parse(e.to_string()))?;
                Self::parse_models_list(&v)
            }
            Err(ureq::Error::Status(status, r)) => Err(crate::api_error_from_response(status, r)),
            Err(e) => Err(ProviderError::Transport(e.to_string())),
        }
    }

    fn clone_handle(&self) -> Option<Arc<dyn Provider + Send + Sync>> {
        Some(Arc::new(Self {
            auth: self.auth.clone(),
            api_root: self.api_root.clone(),
            model: self.model.clone(),
            thinking_level: self.thinking_level.clone(),
            thought_summaries: self.thought_summaries,
            idle_timeout: self.idle_timeout,
            stream_cap: self.stream_cap,
            helper_timeout_grace: self.helper_timeout_grace,
            vertex_cache_min_bytes: self.vertex_cache_min_bytes,
            last_timing: Mutex::new(None),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn test_vertex_url_cases() {
        assert_eq!(
            vertex_url("p", "global", "gemini-4-argon"),
            "https://aiplatform.googleapis.com/v1/projects/p/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
        assert_eq!(
            vertex_url("p", "us-central1", "gemini-4-argon"),
            "https://us-central1-aiplatform.googleapis.com/v1/projects/p/locations/us-central1/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
    }

    #[test]
    fn test_vertex_effort_suffix_url_and_thinking() {
        let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon-high");
        assert_eq!(
            g.endpoint_url(),
            "https://aiplatform.googleapis.com/v1/projects/p/locations/global/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse"
        );
        assert_eq!(g.thinking_level(), Some("high"));
        assert_eq!(g.effort(), Some("high".to_string()));
    }

    #[test]
    fn test_vertex_model_id() {
        let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon");
        assert_eq!(g.model_id(), "vertex/gemini-4-argon");
    }

    #[test]
    fn test_vertex_token_cache_ttl() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_clone = calls.clone();

        let source = move || {
            let n = calls_clone.fetch_add(1, Ordering::SeqCst);
            Ok(format!("tok-{n}"))
        };

        let now = Instant::now();
        let cur = Arc::new(Mutex::new(now));
        let cur_clone = cur.clone();
        let clock = move || *cur_clone.lock().unwrap();

        let g = Gemini::new_vertex("p", "global")
            .with_token_source(source)
            .with_clock(clock);

        assert_eq!(g.get_token().unwrap(), "tok-0");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // Within 45 minutes: cached
        *cur.lock().unwrap() = now + Duration::from_secs(30 * 60);
        assert_eq!(g.get_token().unwrap(), "tok-0");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // After 45 minutes: fetches again
        *cur.lock().unwrap() = now + Duration::from_secs(46 * 60);
        assert_eq!(g.get_token().unwrap(), "tok-1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_vertex_single_flight_and_process_wide_shared_cache() {
        let calls = Arc::new(AtomicUsize::new(0));
        let make_auth = |calls: Arc<AtomicUsize>| {
            let mut auth = VertexAuth::new("shared-sf-proj-unique", "global");
            auth.token_source = Arc::new(move || {
                std::thread::sleep(Duration::from_millis(60));
                let n = calls.fetch_add(1, Ordering::SeqCst);
                Ok(format!("shared-tok-{n}"))
            });
            auth
        };

        let a1 = Arc::new(make_auth(Arc::clone(&calls)));
        let a2 = Arc::new(make_auth(Arc::clone(&calls)));
        let a3 = Arc::new(make_auth(Arc::clone(&calls)));

        let tokens: Vec<String> = std::thread::scope(|scope| {
            let handles: Vec<_> = [&a1, &a2, &a3]
                .into_iter()
                .map(|a| {
                    let a = Arc::clone(a);
                    scope.spawn(move || a.get_token().unwrap())
                })
                .collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect()
        });

        assert_eq!(tokens, vec!["shared-tok-0", "shared-tok-0", "shared-tok-0"]);
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let a4 = make_auth(Arc::clone(&calls));
        assert_eq!(a4.get_token().unwrap(), "shared-tok-0");
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        a4.invalidate_token();
        assert_eq!(a1.get_token().unwrap(), "shared-tok-1");
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn test_shared_vertex_token_cache_poisoned_lock_returns_error() {
        let map: Arc<SharedTokenMap> = Arc::new(Mutex::new(std::collections::HashMap::new()));
        let map_clone = Arc::clone(&map);
        let _ = std::thread::spawn(move || {
            let _guard = map_clone.lock().unwrap();
            panic!("poison shared token cache map");
        })
        .join();

        let key = VertexCacheKey::from_env("poison-proj", "global");
        match shared_vertex_token_slot_from(&map, key) {
            Err(ProviderError::Auth(msg)) => {
                assert!(msg.contains("shared token cache lock is poisoned"), "{msg}");
            }
            Err(other) => panic!("expected Auth error, got {other:?}"),
            Ok(_) => panic!("expected poisoned shared cache lock to fail"),
        }
    }

    #[test]
    fn test_vertex_cached_token_poisoned_lock_returns_error() {
        let g = Gemini::new_vertex("poison-token-proj", "global").with_token_source(|| {
            panic!("poison cached token lock");
        });

        let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _ = g.get_token();
        }));
        assert!(panicked.is_err());

        match g.get_token() {
            Err(ProviderError::Auth(msg)) => {
                assert!(msg.contains("cached token lock is poisoned"), "{msg}");
            }
            Err(other) => panic!("expected Auth error, got {other:?}"),
            Ok(tok) => panic!("expected poisoned cached token lock to fail, got {tok}"),
        }
    }

    fn hex_digest(bytes: &[u8; 32]) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(64);
        for &b in bytes {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    #[test]
    fn test_sha256_known_vectors() {
        let h_empty = Sha256::new();
        assert_eq!(
            hex_digest(&h_empty.finalize()),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let mut h_abc = Sha256::new();
        h_abc.update(b"abc");
        assert_eq!(
            hex_digest(&h_abc.finalize()),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        let mut h_long = Sha256::new();
        h_long.update(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq");
        assert_eq!(
            hex_digest(&h_long.finalize()),
            "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
        );
    }

    #[test]
    fn test_canonical_json_sorts_object_keys_recursively() {
        let a: Value = serde_json::from_str(r#"{"b":1,"a":{"d":4,"c":3},"arr":[{"z":1,"y":2}]}"#)
            .expect("parse a");
        let b: Value = serde_json::from_str(r#"{"a":{"c":3,"d":4},"arr":[{"y":2,"z":1}],"b":1}"#)
            .expect("parse b");
        assert_eq!(canonical_json_string(&a), canonical_json_string(&b));
        assert_eq!(
            canonical_json_string(&a),
            r#"{"a":{"c":3,"d":4},"arr":[{"y":2,"z":1}],"b":1}"#
        );
    }

    #[test]
    fn test_explicit_cache_key_determinism_and_sensitivity() {
        let k1 = ExplicitCacheKey::compute(
            "https://base",
            "m1",
            Some("sys"),
            Some("tools"),
            Some("[1,2]"),
        );
        let k2 = ExplicitCacheKey::compute(
            "https://base",
            "m1",
            Some("sys"),
            Some("tools"),
            Some("[1,2]"),
        );
        assert_eq!(k1, k2);
        assert_ne!(
            k1,
            ExplicitCacheKey::compute(
                "https://other",
                "m1",
                Some("sys"),
                Some("tools"),
                Some("[1,2]")
            )
        );
        assert_ne!(
            k1,
            ExplicitCacheKey::compute(
                "https://base",
                "m2",
                Some("sys"),
                Some("tools"),
                Some("[1,2]")
            )
        );
        assert_ne!(
            k1,
            ExplicitCacheKey::compute(
                "https://base",
                "m1",
                Some("sys2"),
                Some("tools"),
                Some("[1,2]")
            )
        );
        assert_ne!(
            k1,
            ExplicitCacheKey::compute(
                "https://base",
                "m1",
                Some("sys"),
                Some("tools2"),
                Some("[1,2]")
            )
        );
        assert_ne!(
            k1,
            ExplicitCacheKey::compute(
                "https://base",
                "m1",
                Some("sys"),
                Some("tools"),
                Some("[1,3]")
            )
        );
        assert_ne!(
            k1,
            ExplicitCacheKey::compute("https://base", "m1", Some("sys"), Some("tools"), None)
        );
        assert_ne!(
            ExplicitCacheKey::compute("https://base", "m1", None, Some("tools"), None),
            ExplicitCacheKey::compute("https://base", "m1", Some(""), Some("tools"), None)
        );
        assert_ne!(
            ExplicitCacheKey::compute("https://base", "m1", Some("sys"), None, None),
            ExplicitCacheKey::compute("https://base", "m1", Some("sys"), None, Some(""))
        );
    }

    #[test]
    fn test_compute_cacheable_prefix_len_strides_and_tool_boundaries() {
        let user = |t: &str| json!({"role": "user", "parts": [{"text": t}]});
        let model = |t: &str| json!({"role": "model", "parts": [{"text": t}]});
        let call = |n: &str| {
            json!({
                "role": "model",
                "parts": [{"functionCall": {"name": n, "args": {}}}]
            })
        };
        let resp = |n: &str| {
            json!({
                "role": "user",
                "parts": [{"functionResponse": {"name": n, "response": {"output": "ok", "error": false}}}]
            })
        };

        assert_eq!(compute_cacheable_prefix_len(&[], 6), 0);
        assert_eq!(compute_cacheable_prefix_len(&[user("0")], 6), 0);
        assert_eq!(compute_cacheable_prefix_len(&vec![user("0"); 6], 6), 0);
        assert_eq!(compute_cacheable_prefix_len(&vec![user("0"); 7], 0), 0);

        let text_7 = vec![
            user("u0"),
            model("m1"),
            user("u2"),
            model("m3"),
            user("u4"),
            model("m5"),
            user("u6"),
        ];
        assert_eq!(compute_cacheable_prefix_len(&text_7, 6), 6);

        let mut text_12 = text_7.clone();
        text_12.extend([
            model("m7"),
            user("u8"),
            model("m9"),
            user("u10"),
            model("m11"),
        ]);
        assert_eq!(compute_cacheable_prefix_len(&text_12, 6), 6);

        let mut text_13 = text_12;
        text_13.push(user("u12"));
        assert_eq!(compute_cacheable_prefix_len(&text_13, 6), 12);

        let tool_7 = vec![
            user("task"),
            call("read"),
            resp("read"),
            call("edit"),
            resp("edit"),
            call("bash"),
            resp("bash"),
        ];
        assert_eq!(compute_cacheable_prefix_len(&tool_7, 6), 5);

        let mut tool_9 = tool_7;
        tool_9.extend([call("grep"), resp("grep")]);
        assert_eq!(compute_cacheable_prefix_len(&tool_9, 6), 5);

        let mut tool_13 = tool_9;
        tool_13.extend([call("t5"), resp("t5"), call("t6"), resp("t6")]);
        assert_eq!(compute_cacheable_prefix_len(&tool_13, 6), 11);

        let all_calls = vec![
            call("a"),
            call("b"),
            call("c"),
            call("d"),
            call("e"),
            call("f"),
            resp("f"),
        ];
        assert_eq!(compute_cacheable_prefix_len(&all_calls, 6), 0);

        assert_eq!(
            canonical_json_array(&[json!({"b": 1, "a": 2})]),
            r#"[{"a":2,"b":1}]"#
        );
    }

    #[test]
    fn test_derive_vertex_cache_target_variants() {
        let global = derive_vertex_cache_target(
            &vertex_url("my-proj", "global", "gemini-4-argon-high"),
            "my-proj",
            "global",
            "gemini-4-argon",
        );
        assert_eq!(
            global.location_base,
            "https://aiplatform.googleapis.com/v1/projects/my-proj/locations/global"
        );
        assert_eq!(
            global.cached_contents_url,
            "https://aiplatform.googleapis.com/v1/projects/my-proj/locations/global/cachedContents"
        );
        assert_eq!(
            global.model_resource,
            "projects/my-proj/locations/global/publishers/google/models/gemini-4-argon"
        );

        let regional = derive_vertex_cache_target(
            &vertex_url("my-proj", "us-central1", "gemini-3.8-flash"),
            "my-proj",
            "us-central1",
            "gemini-3.8-flash",
        );
        assert_eq!(
            regional.cached_contents_url,
            "https://us-central1-aiplatform.googleapis.com/v1/projects/my-proj/locations/us-central1/cachedContents"
        );
        assert_eq!(
            regional.model_resource,
            "projects/my-proj/locations/us-central1/publishers/google/models/gemini-3.8-flash"
        );

        let mock_publisher = derive_vertex_cache_target(
            "http://127.0.0.1:9999/v1/projects/p/locations/us-east1/publishers/google/models/gemini-4-argon:streamGenerateContent?alt=sse",
            "p",
            "us-east1",
            "gemini-4-argon",
        );
        assert_eq!(
            mock_publisher.cached_contents_url,
            "http://127.0.0.1:9999/v1/projects/p/locations/us-east1/cachedContents"
        );
        assert_eq!(
            mock_publisher.model_resource,
            "projects/p/locations/us-east1/publishers/google/models/gemini-4-argon"
        );

        let mock_bare = derive_vertex_cache_target(
            "http://127.0.0.1:9999/gemini-4-argon:streamGenerateContent?alt=sse",
            "p",
            "global",
            "gemini-4-argon",
        );
        assert_eq!(
            mock_bare.cached_contents_url,
            "http://127.0.0.1:9999/cachedContents"
        );
        assert_eq!(
            mock_bare.model_resource,
            "projects/p/locations/global/publishers/google/models/gemini-4-argon"
        );
    }

    #[test]
    fn test_vertex_explicit_cache_env_and_ttl_parsing() {
        assert!(vertex_explicit_cache_enabled_from(None));
        assert!(vertex_explicit_cache_enabled_from(Some("")));
        assert!(vertex_explicit_cache_enabled_from(Some("1")));
        assert!(vertex_explicit_cache_enabled_from(Some("true")));
        assert!(!vertex_explicit_cache_enabled_from(Some("0")));
        assert!(!vertex_explicit_cache_enabled_from(Some("false")));
        assert!(!vertex_explicit_cache_enabled_from(Some("FALSE")));
        assert!(!vertex_explicit_cache_enabled_from(Some(" off ")));
        assert!(!vertex_explicit_cache_enabled_from(Some("Off")));

        assert_eq!(vertex_cache_ttl_secs_from(None), 1800);
        assert_eq!(vertex_cache_ttl_secs_from(Some("600")), 600);
        assert_eq!(vertex_cache_ttl_secs_from(Some(" 3600 ")), 3600);
        assert_eq!(vertex_cache_ttl_secs_from(Some("0")), 1800);
        assert_eq!(vertex_cache_ttl_secs_from(Some("-10")), 1800);
        assert_eq!(vertex_cache_ttl_secs_from(Some("invalid")), 1800);
    }

    #[test]
    fn test_parse_rfc3339_utc_formats() {
        assert_eq!(
            parse_rfc3339_utc("1970-01-01T00:00:00Z"),
            Some(Duration::from_secs(0))
        );
        assert_eq!(
            parse_rfc3339_utc("2026-12-01T00:00:00Z"),
            Some(Duration::from_secs(1_796_083_200))
        );
        assert_eq!(
            parse_rfc3339_utc("2026-12-01T00:00:00.250000Z"),
            Some(Duration::new(1_796_083_200, 250_000_000))
        );
        assert_eq!(
            parse_rfc3339_utc("2026-12-01T02:00:00+02:00"),
            Some(Duration::from_secs(1_796_083_200))
        );
        assert_eq!(parse_rfc3339_utc("not-a-timestamp"), None);
        assert_eq!(parse_rfc3339_utc("2026-13-01T00:00:00Z"), None);
    }

    #[test]
    fn test_explicit_content_cache_capacity_expiry_and_negative_cooldown() {
        let cache = ExplicitContentCache::new(2);
        let t0 = Instant::now();
        let k1 = ExplicitCacheKey::compute("u", "m", Some("1"), None, None);
        let k2 = ExplicitCacheKey::compute("u", "m", Some("2"), None, None);
        let k3 = ExplicitCacheKey::compute("u", "m", Some("3"), None, None);

        let exp = t0 + Duration::from_secs(1800);
        let usable = compute_usable_until(t0, exp);
        cache.insert_active(k1, "res/1".into(), exp, usable, t0);
        cache.insert_active(k2, "res/2".into(), exp, usable, t0 + Duration::from_secs(1));
        assert_eq!(cache.len(), 2);

        assert_eq!(
            cache.lookup(&k1, t0 + Duration::from_secs(2)),
            CacheLookup::Hit("res/1".into())
        );

        cache.insert_active(k3, "res/3".into(), exp, usable, t0 + Duration::from_secs(3));
        assert_eq!(cache.len(), 2);
        assert_eq!(
            cache.lookup(&k2, t0 + Duration::from_secs(4)),
            CacheLookup::Miss
        );
        assert_eq!(
            cache.lookup(&k1, t0 + Duration::from_secs(4)),
            CacheLookup::Hit("res/1".into())
        );

        assert_eq!(
            cache.lookup(&k1, t0 + Duration::from_secs(1740)),
            CacheLookup::Miss
        );

        let neg_exp = t0 + Duration::from_secs(600);
        cache.insert_negative(k2, neg_exp, t0);
        assert_eq!(
            cache.lookup(&k2, t0 + Duration::from_secs(599)),
            CacheLookup::Negative
        );
        assert_eq!(
            cache.lookup(&k2, t0 + Duration::from_secs(600)),
            CacheLookup::Miss
        );
    }

    #[test]
    fn test_is_cached_content_error_classification() {
        assert!(is_cached_content_error(404, "not found"));
        assert!(is_cached_content_error(
            400,
            r#"{"error":{"message":"CachedContent resource is expired"}}"#
        ));
        assert!(is_cached_content_error(400, "Invalid cached_content name"));
        assert!(!is_cached_content_error(
            400,
            "Invalid thinkingLevel in generationConfig"
        ));
        assert!(!is_cached_content_error(
            500,
            "cachedContent internal error"
        ));
    }

    #[test]
    fn test_body_with_cached_content_omits_system_and_tools() {
        let g = Gemini::new_vertex("p", "global").with_model("gemini-4-argon-high");
        let req = Request {
            system: "long system prompt".into(),
            messages: vec![Message::User("hi".into())],
            tools: vec![crate::ToolSpec {
                name: "read".into(),
                description: "read file".into(),
                parameters: json!({"type": "object"}),
            }],
            max_output_tokens: Some(512),
            timeout: None,
        };
        let uncached = g.body(&req);
        assert!(uncached.get("cachedContent").is_none());
        assert!(uncached.get("systemInstruction").is_some());
        assert!(uncached.get("tools").is_some());

        let cached = g
            .body_with_cached_content(&req, Some("projects/p/locations/global/cachedContents/123"));
        assert_eq!(
            cached["cachedContent"],
            "projects/p/locations/global/cachedContents/123"
        );
        assert!(cached.get("systemInstruction").is_none());
        assert!(cached.get("tools").is_none());
        assert!(cached.get("toolConfig").is_none());
        assert!(cached.get("contents").is_some());
        assert_eq!(cached["generationConfig"]["maxOutputTokens"], 512);
    }
}
