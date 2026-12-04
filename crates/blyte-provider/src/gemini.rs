//! Gemini via the Generative Language API (AI Studio key auth) or Vertex AI.
//!
//! Two access paths share the wire shape (contents, systemInstruction, tools, generationConfig):
//! 1. AI Studio: uses an API key via `x-goog-api-key` header to `generativelanguage.googleapis.com`.
//! 2. Vertex AI: uses Application Default Credentials (`Authorization: Bearer <token>`) to
//!    `<location>-aiplatform.googleapis.com` (or `aiplatform.googleapis.com` when global).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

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
}

/// Authentication credentials for Gemini: API key or Vertex AI.
pub enum Auth {
    ApiKey(String),
    Vertex(VertexAuth),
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
                    // Echoed verbatim. Gemini 3.x binds the model's reasoning to the call and
                    // rejects the turn outright if it is absent.
                    if let Some(sig) = signature {
                        part["thoughtSignature"] = json!(sig);
                    }
                    // Calls from one turn are one model content: either following text in an
                    // assistant response or a preceding tool call in a parallel batch. Gemini
                    // signs only the first call of a parallel batch, so a batch split into
                    // separate turns would be rejected, as would consecutive model turns.
                    if matches!(prev, Some(Message::ToolCall { .. } | Message::Assistant(_))) {
                        push_part(&mut contents, part);
                    } else {
                        contents.push(json!({"role": "model", "parts": [part]}));
                    }
                }
                // Gemini carries no tool-call id: a functionResponse is matched to its call by
                // NAME and position. Ids are kept in our own Message type anyway, because the
                // loop needs them and other providers require them.
                Message::ToolResult {
                    name,
                    content,
                    is_error,
                    ..
                } => {
                    let part = json!({"functionResponse": {
                        "name": name,
                        "response": {"output": content, "error": is_error}
                    }});
                    if matches!(prev, Some(Message::ToolResult { .. })) {
                        push_part(&mut contents, part);
                    } else {
                        contents.push(json!({"role": "user", "parts": [part]}));
                    }
                }
            }
            prev = Some(m);
        }

        let mut body = json!({ "contents": contents });
        if !req.system.trim().is_empty() {
            body["systemInstruction"] = json!({"parts": [{"text": req.system}]});
        }
        if !req.tools.is_empty() {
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
            body["tools"] = json!([{ "functionDeclarations": decls }]);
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
                // promptTokenCount INCLUDES cached tokens, so subtract to get what was actually
                // fresh. Reporting the raw figure would overstate the cost of a well-cached
                // turn, which is the number this harness exists to reduce.
                input: n("promptTokenCount").saturating_sub(n("cachedContentTokenCount")),
                cached: n("cachedContentTokenCount"),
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
        let mut last_data = started;
        let result = Self::read_stream(reader, cap, started, timing, &mut last_data);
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
    ApiError { status: u16, body: String },
    TransportError(String),
    IoError(std::io::Error),
}

enum HeadOutcome {
    Ok(std::sync::mpsc::Receiver<StreamEvent>),
    Api { status: u16, body: String },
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
                let body = r.into_string().unwrap_or_default();
                let _ = tx.send(StreamEvent::ApiError { status, body });
            }
            Err(e) => {
                let _ = tx.send(StreamEvent::TransportError(e.to_string()));
            }
        }
    });

    let wait = idle.min(deadline.saturating_duration_since(Instant::now()));
    match rx.recv_timeout(wait) {
        Ok(StreamEvent::HeadOk) => HeadOutcome::Ok(rx),
        Ok(StreamEvent::ApiError { status, body }) => HeadOutcome::Api { status, body },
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

impl Gemini {
    /// One streaming call. `timing` is set once the call has been sent, on success and on error.
    fn complete_timed(
        &self,
        req: &Request,
        timing: &mut Option<StreamTiming>,
    ) -> Result<Response, ProviderError> {
        let url = self.endpoint_url();
        let agent = crate::streaming_http_client().clone();
        let body_bytes: Arc<[u8]> = serde_json::to_vec(&self.body(req))
            .map_err(|e| ProviderError::Parse(format!("failed to serialize request body: {e}")))?
            .into();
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
            Auth::ApiKey(key) => start_stream_request(
                agent,
                url,
                ("x-goog-api-key", key.clone()),
                body_bytes,
                timeouts,
            ),
            Auth::Vertex(vertex) => {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    *timing = Some(no_data_timing(started));
                    return Err(crate::with_request_timeout_message(
                        ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                        req.timeout,
                        started,
                    ));
                }
                let token = match vertex.get_token_with_timeout(rem) {
                    Ok(t) => t,
                    Err(e) => {
                        if !e.is_auth_error() && Instant::now() >= deadline {
                            *timing = Some(no_data_timing(started));
                            return Err(crate::with_request_timeout_message(
                                ProviderError::Transport(format!(
                                    "timed out: stream exceeded {cap:?}"
                                )),
                                req.timeout,
                                started,
                            ));
                        }
                        return Err(e);
                    }
                };
                let first = start_stream_request(
                    agent.clone(),
                    url.clone(),
                    ("Authorization", format!("Bearer {token}")),
                    Arc::clone(&body_bytes),
                    timeouts,
                );
                if matches!(first, HeadOutcome::Api { status: 401, .. }) {
                    let rem = deadline.saturating_duration_since(Instant::now());
                    if rem.is_zero() {
                        *timing = Some(no_data_timing(started));
                        return Err(crate::with_request_timeout_message(
                            ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                            req.timeout,
                            started,
                        ));
                    }
                    vertex.invalidate_token();
                    let new_token = match vertex.get_token_with_timeout(rem) {
                        Ok(t) => t,
                        Err(e) => {
                            if !e.is_auth_error() && Instant::now() >= deadline {
                                *timing = Some(no_data_timing(started));
                                return Err(crate::with_request_timeout_message(
                                    ProviderError::Transport(format!(
                                        "timed out: stream exceeded {cap:?}"
                                    )),
                                    req.timeout,
                                    started,
                                ));
                            }
                            return Err(e);
                        }
                    };
                    if deadline.saturating_duration_since(Instant::now()).is_zero() {
                        *timing = Some(no_data_timing(started));
                        return Err(crate::with_request_timeout_message(
                            ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                            req.timeout,
                            started,
                        ));
                    }
                    let second = start_stream_request(
                        agent,
                        url,
                        ("Authorization", format!("Bearer {new_token}")),
                        body_bytes,
                        timeouts,
                    );
                    if let HeadOutcome::Api { status: 401, body } = second {
                        *timing = Some(no_data_timing(started));
                        return Err(ProviderError::Auth(format!(
                            "Vertex AI rejected credentials (HTTP 401) after token refresh: {}; run `{}`",
                            body.trim(),
                            crate::health::GCLOUD_ADC_RECOVERY_COMMAND
                        )));
                    }
                    second
                } else if let HeadOutcome::Api { status: 403, body } = first {
                    let lower = body.to_ascii_lowercase();
                    if crate::health::has_explicit_gcloud_auth_marker(&lower)
                        || lower.contains("unauthenticated")
                        || lower.contains("invalid_credentials")
                        || lower.contains("access_token")
                    {
                        *timing = Some(no_data_timing(started));
                        return Err(ProviderError::Auth(format!(
                            "Vertex AI authentication rejected (HTTP 403): {}; run `{}`",
                            body.trim(),
                            crate::health::GCLOUD_ADC_RECOVERY_COMMAND
                        )));
                    }
                    HeadOutcome::Api { status: 403, body }
                } else {
                    first
                }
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
                let parsed = Self::parse_stream_timed(reader, cap, started, &mut call_timing);
                *timing = Some(call_timing);
                parsed
            }
            HeadOutcome::Api { status, body } => {
                *timing = Some(no_data_timing(started));
                Err(ProviderError::Api { status, body })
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
        let result = self.complete_timed(req, &mut timing);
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
            Auth::Vertex(_) => return Ok(Vec::new()),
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
            Err(ureq::Error::Status(status, r)) => Err(ProviderError::Api {
                status,
                body: r.into_string().unwrap_or_default(),
            }),
            Err(e) => Err(ProviderError::Transport(e.to_string())),
        }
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
}
