//! Model providers, normalised behind one trait.
//!
//! # Why a trait from the first commit
//!
//! Gemini came first, because that is where the credits were and it is the model the EXP-081
//! baseline ran on, which kept the comparison honest; Anthropic, OpenAI-compatible, Ollama and
//! ChatGPT followed. The wire formats
//! differ in shape, not just in spelling -- Anthropic sends `tool_use` content blocks and
//! expects `tool_result`; Gemini sends `functionCall` parts and expects `functionResponse` --
//! so anything above this layer that touches a provider's own vocabulary has to be rewritten
//! per provider. Normalising once, here, is what makes swapping models a config change.
//!
//! # Why `ureq` and no async runtime
//!
//! This harness executes tools **synchronously and one at a time**. That is a deliberate design
//! decision, not an omission: 47.6% of all input tokens in EXP-081 were spent on turns whose
//! entire output was "waiting for the background task to finish", because the previous harness
//! backgrounded slow commands and made the agent poll for them -- each poll costing a full turn
//! carrying the whole conversation (FINDINGS 13.29). A blocking client makes that failure mode
//! unrepresentable.

pub mod anthropic;
pub mod chatgpt;
pub mod gemini;
pub mod health;
pub mod ollama;
pub mod openai;
pub mod registry;

pub use health::{
    check_provider_health, check_provider_health_with_probe, classify_auth_error, AuthErrorInput,
    AuthFailureInfo, ProviderHealth, ProviderHealthConfig, ProviderHealthStatus,
    DEFAULT_HEALTH_TIMEOUT, GCLOUD_ADC_RECOVERY_COMMAND,
};
pub use registry::{detect_provider_kind, discover_all_models, resolve_provider, ProviderKind};

/// Computes whole-call and read timeouts from an optional string value or defaults (600 s, 570 s).
/// Invalid or zero values fall back to the default.
pub fn model_timeouts_from(val: Option<&str>) -> (std::time::Duration, std::time::Duration) {
    let whole = val
        .and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(600);
    let read = whole.saturating_sub(30).max(30);
    (
        std::time::Duration::from_secs(whole),
        std::time::Duration::from_secs(read),
    )
}

/// Computes the streaming idle timeout in seconds from an optional string value or default (300 s): Gemini can think silently for minutes before a long reply.
/// Invalid or zero values fall back to the default.
pub fn model_idle_timeout_secs_from(val: Option<&str>) -> u64 {
    val.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(300)
}

/// Streaming idle timeout in seconds, derived from `BLYTE_MODEL_IDLE_TIMEOUT_SECS` or default 300 s, read once.
pub fn model_idle_timeout_secs() -> u64 {
    static IDLE: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *IDLE.get_or_init(|| {
        model_idle_timeout_secs_from(
            std::env::var("BLYTE_MODEL_IDLE_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )
    })
}

/// Computes the streaming whole-call cap in seconds from an optional string value or default (1800 s).
/// Invalid or zero values fall back to the default.
pub fn model_stream_cap_secs_from(val: Option<&str>) -> u64 {
    val.and_then(|s| s.trim().parse::<u64>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(1800)
}

/// Streaming whole-call cap in seconds, derived from `BLYTE_MODEL_STREAM_TIMEOUT_SECS` or default 1800 s, read once.
pub fn model_stream_cap_secs() -> u64 {
    static CAP: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *CAP.get_or_init(|| {
        model_stream_cap_secs_from(
            std::env::var("BLYTE_MODEL_STREAM_TIMEOUT_SECS")
                .ok()
                .as_deref(),
        )
    })
}

/// Timeouts (whole-call, read) derived from `BLYTE_MODEL_TIMEOUT_SECS` or default (600 s, 570 s), read once.
pub fn model_timeouts() -> (std::time::Duration, std::time::Duration) {
    static TIMEOUTS: std::sync::OnceLock<(std::time::Duration, std::time::Duration)> =
        std::sync::OnceLock::new();
    *TIMEOUTS.get_or_init(|| {
        model_timeouts_from(std::env::var("BLYTE_MODEL_TIMEOUT_SECS").ok().as_deref())
    })
}

/// Whole-call timeout in seconds, derived from `BLYTE_MODEL_TIMEOUT_SECS` or default 600 s.
pub fn model_timeout_secs() -> u64 {
    model_timeouts().0.as_secs()
}

/// Builds an HTTP client with the specified whole-call and read timeouts.
pub fn build_http_client(
    timeout: std::time::Duration,
    timeout_read: std::time::Duration,
) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout_read(timeout_read)
        .timeout(timeout)
        .build()
}

/// Builds an HTTP client for streaming calls with a 20 s connect timeout and `timeout_read(idle)`.
///
/// No whole-call `.timeout(..)` is set: in ureq 2 a whole-call timeout replaces the read timeout.
pub fn build_streaming_http_client(idle: std::time::Duration) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(std::time::Duration::from_secs(20))
        .timeout_read(idle)
        .timeout_write(idle)
        .build()
}

/// The process's one HTTP client. `ureq::Agent` pools connections, so every model call after
/// the first reuses one instead of paying a TCP and TLS handshake (15-45 ms) each time.
pub fn http_client() -> &'static ureq::Agent {
    static CLIENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        let (whole, read) = model_timeouts();
        build_http_client(whole, read)
    })
}

/// The process's shared HTTP client for streaming calls, with a connect timeout and idle read timeout.
pub fn streaming_http_client() -> &'static ureq::Agent {
    static CLIENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    CLIENT.get_or_init(|| {
        let idle = std::time::Duration::from_secs(model_idle_timeout_secs());
        build_streaming_http_client(idle)
    })
}

pub(crate) const DISCOVERY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Applies `cap` as a whole-call timeout only when it is shorter than the streaming agent's
/// `timeout_read(idle)`. In ureq 2, `.timeout(..)` replaces `timeout_read(..)`, so applying a
/// larger `cap` would disable the idle read timeout.
pub(crate) fn apply_streaming_timeout(
    req: ureq::Request,
    cap: std::time::Duration,
    idle: std::time::Duration,
) -> ureq::Request {
    if cap < idle {
        req.timeout(cap)
    } else {
        req
    }
}

/// Applies an optional per-request timeout to a pooled `ureq::Request`, clamping to the configured
/// whole-call timeout so the process-wide connection pool stays shared across turns.
pub(crate) fn apply_request_timeout(
    req: ureq::Request,
    timeout: Option<std::time::Duration>,
) -> ureq::Request {
    match timeout {
        Some(t) => {
            let (whole, _) = model_timeouts();
            req.timeout(whole.min(t))
        }
        None => req,
    }
}

/// Formats a timeout error with the request's time limit `t` when `req.timeout` is `Some(t)`.
pub(crate) fn with_request_timeout_message(
    err: ProviderError,
    timeout: Option<std::time::Duration>,
    started: std::time::Instant,
) -> ProviderError {
    if let Some(t) = timeout {
        if err.is_timeout()
            || (matches!(err, ProviderError::Transport(_)) && started.elapsed() >= t)
        {
            let detail = match &err {
                ProviderError::Transport(s) => s.as_str(),
                _ => "timed out",
            };
            return ProviderError::Transport(format!(
                "timed out: request's time limit of {t:?} ({}s) was reached: {detail}",
                t.as_secs()
            ));
        }
    }
    err
}

pub(crate) fn body_read_error(
    e: std::io::Error,
    timeout: Option<std::time::Duration>,
    started: std::time::Instant,
) -> ProviderError {
    let msg = e.to_string();
    let is_io_timeout = matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) || msg.to_ascii_lowercase().contains("timed out")
        || timeout.is_some_and(|t| started.elapsed() >= t);
    if is_io_timeout {
        let err = ProviderError::Transport(format!("timed out: {msg}"));
        with_request_timeout_message(err, timeout, started)
    } else {
        ProviderError::Parse(msg)
    }
}

use serde::{Deserialize, Serialize};

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("no API key: set {0}")]
    MissingKey(&'static str),
    #[error("authentication: {0}")]
    Auth(String),
    #[error("transport: {0}")]
    Transport(String),
    #[error("provider returned {status}: {body}")]
    Api { status: u16, body: String },
    #[error("could not parse provider response: {0}")]
    Parse(String),
    #[error("{}", format_no_answer(.block_reason.as_deref(), .block_reason_message.as_deref()))]
    NoAnswer {
        block_reason: Option<String>,
        block_reason_message: Option<String>,
        usage: Usage,
    },
}

fn format_no_answer(reason: Option<&str>, message: Option<&str>) -> String {
    match (reason, message) {
        (Some(r), Some(m)) => format!("Gemini returned no answer: prompt blocked ({r}): {m}"),
        (Some(r), None) => format!("Gemini returned no answer: prompt blocked ({r})"),
        (None, Some(m)) => format!("Gemini returned no answer: {m}"),
        (None, None) => "Gemini returned no answer".to_string(),
    }
}

impl ProviderError {
    /// Whether an HTTP status code indicates a transient provider failure worth retrying.
    pub fn is_transient_http_status(status: u16) -> bool {
        matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529)
    }

    /// Whether this error represents a transport timeout.
    pub fn is_timeout(&self) -> bool {
        match self {
            ProviderError::Transport(s) => {
                let lower = s.to_ascii_lowercase();
                lower.contains("timed out") || lower.contains("timeout")
            }
            _ => false,
        }
    }

    /// Parses a server-supplied retry delay from this error, when present.
    ///
    /// Recognizes `[retry-after: <N>s]` annotations captured from HTTP `Retry-After` headers
    /// as well as Gemini's `"retryDelay": "<N>s"` JSON error field.
    pub fn retry_after(&self) -> Option<std::time::Duration> {
        let ProviderError::Api { body, .. } = self else {
            return None;
        };
        if let Some(d) = parse_retry_after_tag(body) {
            return Some(d);
        }
        parse_retry_delay_json_field(body)
    }

    /// Classifies this error as a non-retryable authentication failure when applicable.
    pub fn classify_auth_error(&self) -> Option<AuthFailureInfo> {
        crate::health::classify_auth_error(self)
    }

    /// Whether this error represents a non-retryable authentication failure.
    pub fn is_auth_error(&self) -> bool {
        self.classify_auth_error().is_some()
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

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

fn parse_http_month(s: &str) -> Option<u32> {
    if s.len() != 3 {
        return None;
    }
    match s.to_ascii_lowercase().as_str() {
        "jan" => Some(1),
        "feb" => Some(2),
        "mar" => Some(3),
        "apr" => Some(4),
        "may" => Some(5),
        "jun" => Some(6),
        "jul" => Some(7),
        "aug" => Some(8),
        "sep" => Some(9),
        "oct" => Some(10),
        "nov" => Some(11),
        "dec" => Some(12),
        _ => None,
    }
}

fn parse_hms(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.split(':');
    let h: u64 = parts.next()?.parse().ok()?;
    let m: u64 = parts.next()?.parse().ok()?;
    let sec: u64 = parts.next()?.parse().ok()?;
    if parts.next().is_some() || h > 23 || m > 59 || sec > 60 {
        return None;
    }
    Some((h, m, sec.min(59)))
}

fn parse_http_date_unix_secs(raw: &str) -> Option<u64> {
    let trimmed = raw.trim();
    let (year, month, day, hms) = if let Some((_, rest)) = trimmed.split_once(',') {
        let tokens: Vec<&str> = rest.split_whitespace().collect();
        if tokens.len() == 5 && tokens[4].eq_ignore_ascii_case("GMT") {
            let day: u32 = tokens[0].parse().ok()?;
            let month = parse_http_month(tokens[1])?;
            let year: i64 = tokens[2].parse().ok()?;
            (year, month, day, tokens[3])
        } else if tokens.len() == 3 && tokens[2].eq_ignore_ascii_case("GMT") {
            let mut date_parts = tokens[0].split('-');
            let day: u32 = date_parts.next()?.parse().ok()?;
            let month = parse_http_month(date_parts.next()?)?;
            let yy: i64 = date_parts.next()?.parse().ok()?;
            if date_parts.next().is_some() || !(0..=99).contains(&yy) {
                return None;
            }
            let year = if yy >= 70 { 1900 + yy } else { 2000 + yy };
            (year, month, day, tokens[1])
        } else {
            return None;
        }
    } else {
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        if tokens.len() != 5 {
            return None;
        }
        let month = parse_http_month(tokens[1])?;
        let day: u32 = tokens[2].parse().ok()?;
        let year: i64 = tokens[4].parse().ok()?;
        (year, month, day, tokens[3])
    };

    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let (h, m, s) = parse_hms(hms)?;
    let days = days_from_civil(year, month, day);
    let secs = days
        .checked_mul(86_400)?
        .checked_add((h * 3600 + m * 60 + s) as i64)?;
    u64::try_from(secs).ok()
}

/// Parses an HTTP `Retry-After` header value (integer/decimal seconds or HTTP-date) relative to `now`.
pub fn parse_retry_after_header_at(
    value: &str,
    now: std::time::SystemTime,
) -> Option<std::time::Duration> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(secs) = trimmed.parse::<u64>() {
        return Some(std::time::Duration::from_secs(secs));
    }
    if !trimmed.starts_with('-') && !trimmed.starts_with('+') {
        if let Ok(secs) = trimmed.parse::<f64>() {
            if secs.is_finite() && secs >= 0.0 {
                return Some(std::time::Duration::from_secs_f64(secs));
            }
        }
    }
    let target_secs = parse_http_date_unix_secs(trimmed)?;
    let now_dur = now.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(std::time::Duration::from_secs(target_secs).saturating_sub(now_dur))
}

/// Parses an HTTP `Retry-After` header value (integer/decimal seconds or HTTP-date) relative to the current system clock.
pub fn parse_retry_after_header(value: &str) -> Option<std::time::Duration> {
    parse_retry_after_header_at(value, std::time::SystemTime::now())
}

pub(crate) fn extract_retry_after(resp: &ureq::Response) -> Option<std::time::Duration> {
    resp.header("retry-after")
        .and_then(parse_retry_after_header)
        .or_else(|| {
            resp.header("retry-after-ms")
                .and_then(|v| v.trim().parse::<u64>().ok())
                .map(std::time::Duration::from_millis)
        })
}

fn format_retry_after_secs(d: std::time::Duration) -> String {
    if d.subsec_nanos() == 0 {
        format!("{}s", d.as_secs())
    } else {
        let s = format!("{:.3}", d.as_secs_f64());
        let trimmed = s.trim_end_matches('0').trim_end_matches('.');
        format!("{trimmed}s")
    }
}

pub(crate) fn api_error_with_retry_after(
    status: u16,
    body: String,
    retry_after: Option<std::time::Duration>,
) -> ProviderError {
    let body = match retry_after {
        Some(d) => {
            let tag = format!("[retry-after: {}]", format_retry_after_secs(d));
            if body.is_empty() {
                tag
            } else {
                format!("{body} {tag}")
            }
        }
        None => body,
    };
    ProviderError::Api { status, body }
}

pub(crate) fn api_error_from_response(status: u16, resp: ureq::Response) -> ProviderError {
    let retry_after = extract_retry_after(&resp);
    match resp.into_string() {
        Ok(body) => api_error_with_retry_after(status, body, retry_after),
        Err(e) => {
            let msg = e.to_string();
            let is_timeout = matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            ) || msg.to_ascii_lowercase().contains("timed out");
            if is_timeout {
                ProviderError::Transport(format!(
                    "timed out reading HTTP {status} error response body: {msg}"
                ))
            } else {
                ProviderError::Transport(format!(
                    "failed to read HTTP {status} error response body: {msg}"
                ))
            }
        }
    }
}

fn parse_retry_after_tag(body: &str) -> Option<std::time::Duration> {
    let marker = "[retry-after:";
    let start = body.rfind(marker)? + marker.len();
    let rest = &body[start..];
    let end = rest.find(']')?;
    let val = rest[..end].trim();
    if let Some(ms_str) = val.strip_suffix("ms") {
        let ms: u64 = ms_str.trim().parse().ok()?;
        return Some(std::time::Duration::from_millis(ms));
    }
    let secs_str = val.strip_suffix('s').unwrap_or(val).trim();
    if let Ok(secs) = secs_str.parse::<u64>() {
        return Some(std::time::Duration::from_secs(secs));
    }
    let secs: f64 = secs_str.parse().ok()?;
    if secs.is_finite() && secs >= 0.0 {
        Some(std::time::Duration::from_secs_f64(secs))
    } else {
        None
    }
}

fn parse_retry_delay_json_field(body: &str) -> Option<std::time::Duration> {
    let key = "\"retryDelay\"";
    let rest = &body[body.find(key)? + key.len()..];
    let value = &rest[rest.find('"')? + 1..];
    let secs: f64 = value[..value.find('s')?].trim().parse().ok()?;
    if secs.is_finite() && secs >= 0.0 {
        Some(std::time::Duration::from_secs_f64(secs))
    } else {
        None
    }
}

/// A tool the model may call. Provider-neutral; each adapter renders it into its own schema.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolSpec {
    pub name: String,
    pub description: String,
    /// JSON Schema for the tool's parameters.
    pub parameters: serde_json::Value,
}

/// One model turn's request. `system` is held separately because every provider treats it
/// differently, and because it is the part that stays constant and therefore caches.
#[derive(Debug, Clone, Default)]
pub struct Request {
    pub system: String,
    pub messages: Vec<Message>,
    pub tools: Vec<ToolSpec>,
    pub max_output_tokens: Option<u32>,
    /// The most this one call may take, from send to the last byte; `None` keeps each provider's
    /// own limits.
    pub timeout: Option<std::time::Duration>,
}

mod arc_str_serde {
    use std::sync::Arc;

    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &Arc<str>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(v)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Arc<str>, D::Error> {
        let s = String::deserialize(d)?;
        Ok(Arc::from(s))
    }
}

/// An image attachment: its MIME type and its bytes, base64-encoded (standard alphabet, padded).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImagePart {
    pub mime_type: String,
    #[serde(with = "arc_str_serde")]
    pub data: std::sync::Arc<str>,
}

impl ImagePart {
    /// Creates an [`ImagePart`] from a MIME type and base64-encoded image payload.
    pub fn new(mime_type: impl Into<String>, data: impl Into<std::sync::Arc<str>>) -> Self {
        Self {
            mime_type: mime_type.into(),
            data: data.into(),
        }
    }
}

/// One part of a multipart user message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum UserPart {
    Text(String),
    /// An image: its MIME type and its bytes, base64-encoded (standard alphabet, padded).
    Image {
        mime_type: String,
        #[serde(with = "arc_str_serde")]
        data: std::sync::Arc<str>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub enum Message {
    /// Text from the user or runtime.
    User(String),
    /// Multipart user content, such as text alongside images.
    UserParts(Vec<UserPart>),
    /// The model's own prior text.
    Assistant(String),
    /// The model asked to call a tool.
    ///
    /// `signature` is an opaque provider token that must be handed back verbatim when the call
    /// is replayed in history. Gemini 3.x rejects a `functionCall` whose `thoughtSignature` is
    /// missing -- the model's reasoning is cryptographically bound to the call, and a turn that
    /// drops it fails with INVALID_ARGUMENT rather than degrading quietly. Neutral here on
    /// purpose: the loop carries it without needing to know what it means, and providers that
    /// have no such concept leave it None.
    ToolCall {
        id: String,
        name: String,
        arguments: serde_json::Value,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// What the tool returned. `is_error` lets a provider mark failure where it supports it.
    ToolResult {
        id: String,
        name: String,
        content: String,
        is_error: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<ImagePart>,
    },
}

impl Message {
    /// Returns the text of a `User` message, or the `Text` parts of a `UserParts` message joined
    /// with `\n`; `None` for non-user messages.
    pub fn user_text(&self) -> Option<String> {
        match self {
            Message::User(t) => Some(t.clone()),
            Message::UserParts(parts) => Some(
                parts
                    .iter()
                    .filter_map(|p| match p {
                        UserPart::Text(t) => Some(t.as_str()),
                        UserPart::Image { .. } => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        }
    }
}

/// What a model turn produced. A turn yields text, tool calls, or both.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Response {
    pub text: String,
    pub tool_calls: Vec<ToolCall>,
    pub usage: Usage,
    /// The provider's own stop reason, verbatim, for diagnosis.
    pub finish_reason: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    pub arguments: serde_json::Value,
    /// See [`Message::ToolCall`]. Opaque; round-tripped verbatim.
    pub signature: Option<String>,
}

/// When a streamed model call's data arrived. A "data event" is one SSE `data:` line.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StreamTiming {
    /// Milliseconds from the start of the call to its first data event; `None` if none arrived.
    pub first_data_ms: Option<u64>,
    /// Milliseconds from the start of the call to its first non-thought output (text or tool call); `None` if none arrived.
    #[serde(default)]
    pub first_output_ms: Option<u64>,
    /// The longest wait for data, in milliseconds: from the start of the call to the first
    /// data event, between consecutive data events, or from the last data event to the end
    /// of the stream (its end, an error, or a timeout).
    pub max_gap_ms: u64,
    /// Data events received.
    pub data_events: u32,
}

/// Converts a duration to whole milliseconds, saturating at `u64::MAX` for durations exceeding
/// `u64::MAX` milliseconds (~584.9 million years).
fn duration_ms(d: std::time::Duration) -> u64 {
    let millis = d.as_millis();
    if millis > u128::from(u64::MAX) {
        u64::MAX
    } else {
        millis as u64
    }
}

/// Tracks timing milestones during a streamed model call and finalizes a [`StreamTiming`].
#[derive(Debug, Clone)]
pub struct StreamTimingTracker {
    started: std::time::Instant,
    last_data: std::time::Instant,
    first_data_ms: Option<u64>,
    first_output_ms: Option<u64>,
    max_gap_ms: u64,
    data_events: u32,
}

impl StreamTimingTracker {
    /// Starts tracking a stream beginning at `started`.
    pub fn new(started: std::time::Instant) -> Self {
        Self {
            started,
            last_data: started,
            first_data_ms: None,
            first_output_ms: None,
            max_gap_ms: 0,
            data_events: 0,
        }
    }

    /// Records the arrival of one stream data event at the current instant.
    pub fn record_data(&mut self) {
        self.record_data_at(std::time::Instant::now());
    }

    /// Records the arrival of one stream data event at `now`.
    pub fn record_data_at(&mut self, now: std::time::Instant) {
        let since_start = duration_ms(now.saturating_duration_since(self.started));
        let gap = duration_ms(now.saturating_duration_since(self.last_data));
        self.first_data_ms = self.first_data_ms.or(Some(since_start));
        self.max_gap_ms = self.max_gap_ms.max(gap);
        self.data_events = self.data_events.saturating_add(1);
        self.last_data = now;
    }

    /// Records the arrival of non-thought output (assistant text or tool call) at the current instant.
    pub fn record_output(&mut self) {
        self.record_output_at(std::time::Instant::now());
    }

    /// Records the arrival of non-thought output (assistant text or tool call) at `now`.
    pub fn record_output_at(&mut self, now: std::time::Instant) {
        if self.first_output_ms.is_none() {
            self.first_output_ms = Some(duration_ms(now.saturating_duration_since(self.started)));
        }
    }

    /// Finalizes the timing snapshot at the current instant, accounting for any trailing silence.
    pub fn finish(self) -> StreamTiming {
        self.finish_at(std::time::Instant::now())
    }

    /// Finalizes the timing snapshot at `now`, accounting for any trailing silence.
    pub fn finish_at(self, now: std::time::Instant) -> StreamTiming {
        let trailing = duration_ms(now.saturating_duration_since(self.last_data));
        StreamTiming {
            first_data_ms: self.first_data_ms,
            first_output_ms: self.first_output_ms,
            max_gap_ms: self.max_gap_ms.max(trailing),
            data_events: self.data_events,
        }
    }
}

/// Token accounting, normalised.
///
/// `cached` and `cache_write` are reported separately rather than folded into `input` because the
/// distinction is the entire economics of a long run: EXP-081 recorded a single turn at 1,384,188
/// input tokens against 15,327,627 cached. A harness that cannot see both numbers cannot tell an
/// expensive turn from a well-cached one.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Usage {
    pub input: u64,
    pub cached: u64,
    #[serde(default)]
    pub cache_write: u64,
    pub output: u64,
    pub thinking: u64,
}

/// List prices in USD per million tokens: fresh input, cached input, optional cache write
/// (defaults to `1.25 * input` when `None`), and output. Thinking is billed as output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pricing {
    pub input: f64,
    pub cached: f64,
    pub cache_write: Option<f64>,
    pub output: f64,
}

impl Pricing {
    /// Constructs a [`Pricing`] with default cache-write pricing (`1.25 * input`).
    pub const fn new(input: f64, cached: f64, output: f64) -> Self {
        Self {
            input,
            cached,
            cache_write: None,
            output,
        }
    }

    /// Overrides the cache-write price in USD per million tokens.
    pub const fn with_cache_write(mut self, rate: f64) -> Self {
        self.cache_write = Some(rate);
        self
    }

    /// Effective cache-write price in USD per million tokens (`cache_write`, or `1.25 * input`).
    pub fn cache_write_rate(&self) -> f64 {
        self.cache_write.unwrap_or(self.input * 1.25)
    }

    /// What `u` costs in USD. `Usage.input` is fresh input only; cached reads and cache writes
    /// are counted separately, and thinking tokens are billed at the output rate.
    pub fn cost(&self, u: &Usage) -> f64 {
        (u.input as f64 * self.input
            + u.cached as f64 * self.cached
            + u.cache_write as f64 * self.cache_write_rate()
            + (u.output + u.thinking) as f64 * self.output)
            / 1e6
    }
}

fn utc_date_from_epoch_secs(secs: u64) -> (u32, u32, u32) {
    let days = secs / 86_400;
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year as u32, m as u32, d as u32)
}

fn today_utc() -> (u32, u32, u32) {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    utc_date_from_epoch_secs(secs)
}

pub fn pricing_on(model_id: &str, date: (u32, u32, u32)) -> Option<Pricing> {
    let trimmed = model_id.trim();
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();

    if lower.starts_with("gemini-3.8-flash") {
        return Some(Pricing::new(0.75, 0.075, 3.75));
    }
    if lower.starts_with("gemini-4-hydrogen") {
        return Some(Pricing::new(1.50, 0.075, 7.50));
    }
    if lower.starts_with("gemini-4-neon") {
        return Some(Pricing::new(3.00, 0.15, 15.00));
    }
    if lower.starts_with("gemini-4-argon") || lower.starts_with("gemini-4-carbon") {
        if date <= (2026, 11, 30) {
            return Some(Pricing::new(2.00, 0.10, 10.00));
        } else {
            return Some(Pricing::new(4.00, 0.20, 20.00));
        }
    }
    if lower.starts_with("gemini-2.5-pro") {
        return Some(Pricing::new(1.25, 0.125, 10.00));
    }
    if lower.starts_with("gemini-2.5-flash-lite") {
        return Some(Pricing::new(0.10, 0.01, 0.40));
    }
    if lower.starts_with("gemini-2.5-flash") {
        return Some(Pricing::new(0.30, 0.03, 2.50));
    }

    if lower.starts_with("claude-opus-4-5")
        || lower.starts_with("claude-opus-4.5")
        || lower.starts_with("claude-opus-4-6")
        || lower.starts_with("claude-opus-4.6")
    {
        return Some(Pricing::new(5.00, 0.50, 25.00).with_cache_write(6.25));
    }
    if lower.starts_with("claude-opus-4") {
        return Some(Pricing::new(15.00, 1.50, 75.00).with_cache_write(18.75));
    }
    if lower.starts_with("claude-sonnet-4")
        || lower.starts_with("claude-3-7-sonnet")
        || lower.starts_with("claude-3.7-sonnet")
        || lower.starts_with("claude-3-5-sonnet")
        || lower.starts_with("claude-3.5-sonnet")
    {
        return Some(Pricing::new(3.00, 0.30, 15.00).with_cache_write(3.75));
    }
    if lower.starts_with("claude-haiku-4") {
        return Some(Pricing::new(1.00, 0.10, 5.00).with_cache_write(1.25));
    }
    if lower.starts_with("claude-3-5-haiku") || lower.starts_with("claude-3.5-haiku") {
        return Some(Pricing::new(0.80, 0.08, 4.00).with_cache_write(1.00));
    }

    if lower.starts_with("gpt-5") {
        if lower.contains("-nano") {
            return Some(Pricing::new(0.05, 0.005, 0.40));
        }
        if lower.contains("-mini") {
            return Some(Pricing::new(0.25, 0.025, 2.00));
        }
        return Some(Pricing::new(1.25, 0.125, 10.00));
    }
    if lower.starts_with("gpt-4.1-nano") {
        return Some(Pricing::new(0.10, 0.025, 0.40));
    }
    if lower.starts_with("gpt-4.1-mini") {
        return Some(Pricing::new(0.40, 0.10, 1.60));
    }
    if lower.starts_with("gpt-4.1") {
        return Some(Pricing::new(2.00, 0.50, 8.00));
    }
    if lower.starts_with("gpt-4o-mini") {
        return Some(Pricing::new(0.15, 0.075, 0.60));
    }
    if lower.starts_with("gpt-4o") {
        return Some(Pricing::new(2.50, 1.25, 10.00));
    }
    if lower.starts_with("o3-mini") {
        return Some(Pricing::new(1.10, 0.55, 4.40));
    }
    if lower.starts_with("o3-pro") {
        return Some(Pricing::new(20.00, 20.00, 80.00));
    }
    if lower == "o3" || lower.starts_with("o3-") {
        return Some(Pricing::new(2.00, 0.50, 8.00));
    }
    if lower.starts_with("o4-mini") {
        return Some(Pricing::new(1.10, 0.275, 4.40));
    }

    None
}

pub fn pricing(model_id: &str) -> Option<Pricing> {
    pricing_on(model_id, today_utc())
}

/// Returns the estimated USD cost of `u` for `model_id`, or `None` if `model_id` has no known pricing.
pub fn cost_usd(model_id: &str, u: &Usage) -> Option<f64> {
    pricing(model_id).map(|p| p.cost(u))
}

/// Returns a fallback context window size in tokens for a model when provider discovery
/// metadata has not reported an explicit `input_token_limit`.
///
/// Strips any leading provider namespace (e.g. `vertex/`, `anthropic/`, `openrouter/anthropic/`)
/// before matching model families:
/// - Gemini (`gemini*`): `1_048_576`
/// - Claude 4 Sonnet / Claude 4.5 & 4.6 Opus/Sonnet: `1_000_000`; other Claude: `200_000`
/// - OpenAI GPT-5 / GPT-4.1: `1_047_576`; o1 / o3 / o4: `200_000`
/// - Llama 4 (`llama-4*` / `llama4*`): `1_048_576`
/// - Qwen3 (`qwen3*`) and Kimi (`kimi*`): `262_144`
/// - Grok 4 (`grok-4*`): `256_000`; other Grok (`grok*`): `131_072`
/// - DeepSeek (`deepseek*`): `131_072`
/// - Other models (e.g. `gpt-4o`, `qwen2.5*`): `128_000`
pub fn default_context_window_for_model(model: &str) -> u64 {
    let trimmed = model.trim();
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    if lower.starts_with("gemini") {
        1_048_576
    } else if lower.starts_with("claude") {
        if lower.starts_with("claude-sonnet-4")
            || lower.starts_with("claude-opus-4-5")
            || lower.starts_with("claude-opus-4.5")
            || lower.starts_with("claude-opus-4-6")
            || lower.starts_with("claude-opus-4.6")
            || lower.starts_with("claude-4-5")
            || lower.starts_with("claude-4.5")
            || lower.starts_with("claude-4-6")
            || lower.starts_with("claude-4.6")
        {
            1_000_000
        } else {
            200_000
        }
    } else if lower.starts_with("gpt-5") || lower.starts_with("gpt-4.1") {
        1_047_576
    } else if lower.starts_with("o1") || lower.starts_with("o3") || lower.starts_with("o4") {
        200_000
    } else if lower.starts_with("llama-4") || lower.starts_with("llama4") {
        1_048_576
    } else if lower.starts_with("qwen3") || lower.starts_with("kimi") {
        262_144
    } else if lower.starts_with("grok-4") {
        256_000
    } else if lower.starts_with("grok") || lower.starts_with("deepseek") {
        131_072
    } else {
        128_000
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_pricing_gemini_4_argon() {
        let intro = Pricing::new(2.00, 0.10, 10.00);
        let post_intro = Pricing::new(4.00, 0.20, 20.00);
        let expected = if today_utc() <= (2026, 11, 30) {
            intro
        } else {
            post_intro
        };

        let p = pricing("vertex/gemini-4-argon").expect("known price");
        assert_eq!(p, expected);

        let p2 = pricing("gemini-4-argon").expect("known price");
        assert_eq!(p2, expected);
    }

    #[test]
    fn test_pricing_on_gemini_4_argon_cutoff() {
        let intro = Pricing::new(2.00, 0.10, 10.00);
        let post_intro = Pricing::new(4.00, 0.20, 20.00);

        for model in ["gemini-4-argon", "vertex/gemini-4-argon"] {
            assert_eq!(pricing_on(model, (2026, 10, 1)), Some(intro));
            assert_eq!(pricing_on(model, (2026, 11, 30)), Some(intro));
            assert_eq!(pricing_on(model, (2026, 12, 1)), Some(post_intro));
            assert_eq!(pricing_on(model, (2027, 1, 1)), Some(post_intro));
        }
    }

    #[test]
    fn test_pricing_on_other_models_unchanged() {
        let flash = Pricing::new(0.75, 0.075, 3.75);
        assert_eq!(pricing_on("gemini-3.8-flash", (2026, 11, 30)), Some(flash));
        assert_eq!(pricing_on("gemini-3.8-flash", (2026, 12, 1)), Some(flash));
        assert_eq!(pricing_on("unknown-model", (2026, 11, 30)), None);
        assert_eq!(pricing_on("unknown-model", (2026, 12, 1)), None);
    }

    #[test]
    fn test_stream_timing_tracker_records_milestones_and_gaps() {
        let t0 = std::time::Instant::now();
        let mut tracker = StreamTimingTracker::new(t0);
        tracker.record_data_at(t0 + std::time::Duration::from_millis(40));
        tracker.record_data_at(t0 + std::time::Duration::from_millis(90));
        tracker.record_output_at(t0 + std::time::Duration::from_millis(90));
        tracker.record_output_at(t0 + std::time::Duration::from_millis(120));
        tracker.record_data_at(t0 + std::time::Duration::from_millis(240));
        let timing = tracker.finish_at(t0 + std::time::Duration::from_millis(260));
        assert_eq!(timing.first_data_ms, Some(40));
        assert_eq!(timing.first_output_ms, Some(90));
        assert_eq!(timing.max_gap_ms, 150);
        assert_eq!(timing.data_events, 3);

        let empty =
            StreamTimingTracker::new(t0).finish_at(t0 + std::time::Duration::from_millis(75));
        assert_eq!(empty.first_data_ms, None);
        assert_eq!(empty.first_output_ms, None);
        assert_eq!(empty.max_gap_ms, 75);
        assert_eq!(empty.data_events, 0);
    }

    #[test]
    fn test_duration_ms_saturates_at_u64_max() {
        assert_eq!(duration_ms(std::time::Duration::from_millis(0)), 0);
        assert_eq!(
            duration_ms(std::time::Duration::from_millis(12_345)),
            12_345
        );
        assert_eq!(
            duration_ms(std::time::Duration::from_millis(u64::MAX)),
            u64::MAX
        );
        assert_eq!(duration_ms(std::time::Duration::MAX), u64::MAX);
    }

    #[test]
    fn test_usage_cache_write_serde_backward_compatibility() {
        let legacy_json = r#"{"input":1200,"cached":400,"output":80,"thinking":15}"#;
        let parsed: Usage = serde_json::from_str(legacy_json).expect("legacy Usage JSON parses");
        assert_eq!(
            parsed,
            Usage {
                input: 1200,
                cached: 400,
                cache_write: 0,
                output: 80,
                thinking: 15,
            }
        );

        let with_cache_write = Usage {
            input: 50,
            cached: 12_000,
            cache_write: 3_000,
            output: 20,
            thinking: 0,
        };
        let encoded = serde_json::to_string(&with_cache_write).expect("Usage serializes");
        let round_trip: Usage = serde_json::from_str(&encoded).expect("Usage deserializes");
        assert_eq!(round_trip, with_cache_write);
        assert_eq!(Usage::default().cache_write, 0);
    }

    #[test]
    fn test_pricing_cache_write_default_and_override_cost() {
        let u = Usage {
            input: 1_000_000,
            cached: 1_000_000,
            cache_write: 1_000_000,
            output: 100_000,
            thinking: 100_000,
        };

        let default_rate = Pricing::new(2.00, 0.20, 10.00);
        assert!((default_rate.cache_write_rate() - 2.50).abs() < 1e-12);
        let expected_default = 2.00 + 0.20 + 2.50 + 2.00;
        assert!((default_rate.cost(&u) - expected_default).abs() < 1e-12);

        let custom_rate = default_rate.with_cache_write(4.00);
        assert!((custom_rate.cache_write_rate() - 4.00).abs() < 1e-12);
        let expected_custom = 2.00 + 0.20 + 4.00 + 2.00;
        assert!((custom_rate.cost(&u) - expected_custom).abs() < 1e-12);
    }

    #[test]
    fn test_pricing_on_and_cost_usd_claude_openai_and_gemini() {
        let d = (2026, 11, 19);

        let sonnet4 = pricing_on("anthropic/claude-sonnet-4-6", d).expect("claude-sonnet-4-6");
        assert_eq!(
            sonnet4,
            Pricing::new(3.00, 0.30, 15.00).with_cache_write(3.75)
        );
        assert_eq!(pricing_on("claude-sonnet-4-20250514", d), Some(sonnet4));
        assert_eq!(
            pricing_on("openrouter/anthropic/claude-3-7-sonnet-latest", d),
            Some(sonnet4)
        );

        let opus46 = pricing_on("anthropic/claude-opus-4-6", d).expect("claude-opus-4-6");
        assert_eq!(
            opus46,
            Pricing::new(5.00, 0.50, 25.00).with_cache_write(6.25)
        );
        let opus4 = pricing_on("claude-opus-4-20250514", d).expect("claude-opus-4");
        assert_eq!(
            opus4,
            Pricing::new(15.00, 1.50, 75.00).with_cache_write(18.75)
        );
        let haiku4 = pricing_on("claude-haiku-4-5", d).expect("claude-haiku-4-5");
        assert_eq!(
            haiku4,
            Pricing::new(1.00, 0.10, 5.00).with_cache_write(1.25)
        );

        let claude_usage = Usage {
            input: 100_000,
            cached: 1_000_000,
            cache_write: 200_000,
            output: 50_000,
            thinking: 0,
        };
        let expected_sonnet_cost =
            (100_000.0 * 3.00 + 1_000_000.0 * 0.30 + 200_000.0 * 3.75 + 50_000.0 * 15.00) / 1e6;
        let got_sonnet_cost =
            cost_usd("anthropic/claude-sonnet-4-5", &claude_usage).expect("sonnet cost");
        assert!((got_sonnet_cost - expected_sonnet_cost).abs() < 1e-12);

        let gpt5 = pricing_on("openai/gpt-5.5", d).expect("gpt-5.5");
        assert_eq!(gpt5, Pricing::new(1.25, 0.125, 10.00));
        assert_eq!(pricing_on("chatgpt/gpt-5.4", d), Some(gpt5));
        assert_eq!(
            pricing_on("openai/gpt-5-mini", d),
            Some(Pricing::new(0.25, 0.025, 2.00))
        );
        assert_eq!(
            pricing_on("gpt-5-nano", d),
            Some(Pricing::new(0.05, 0.005, 0.40))
        );
        assert_eq!(
            pricing_on("openai/gpt-4.1", d),
            Some(Pricing::new(2.00, 0.50, 8.00))
        );
        assert_eq!(
            pricing_on("gpt-4.1-mini", d),
            Some(Pricing::new(0.40, 0.10, 1.60))
        );
        assert_eq!(
            pricing_on("gpt-4o", d),
            Some(Pricing::new(2.50, 1.25, 10.00))
        );
        assert_eq!(
            pricing_on("gpt-4o-mini", d),
            Some(Pricing::new(0.15, 0.075, 0.60))
        );
        assert_eq!(
            pricing_on("openai/o3", d),
            Some(Pricing::new(2.00, 0.50, 8.00))
        );
        assert_eq!(
            pricing_on("openai/o3-mini", d),
            Some(Pricing::new(1.10, 0.55, 4.40))
        );
        assert_eq!(
            pricing_on("openai/o4-mini-2025-04-16", d),
            Some(Pricing::new(1.10, 0.275, 4.40))
        );

        let openai_usage = Usage {
            input: 400_000,
            cached: 600_000,
            cache_write: 0,
            output: 100_000,
            thinking: 50_000,
        };
        let expected_gpt5 = (400_000.0 * 1.25 + 600_000.0 * 0.125 + 150_000.0 * 10.00) / 1e6;
        assert!(
            (cost_usd("openai/gpt-5.5", &openai_usage).expect("gpt-5 cost") - expected_gpt5).abs()
                < 1e-12
        );

        assert_eq!(
            pricing_on("vertex/gemini-2.5-pro-high", d),
            Some(Pricing::new(1.25, 0.125, 10.00))
        );
        assert_eq!(
            pricing_on("gemini/gemini-2.5-flash", d),
            Some(Pricing::new(0.30, 0.03, 2.50))
        );
        assert_eq!(
            pricing_on("gemini-2.5-flash-lite", d),
            Some(Pricing::new(0.10, 0.01, 0.40))
        );
        assert_eq!(cost_usd("ollama/qwen2.5-coder:32b", &openai_usage), None);
    }

    #[test]
    fn test_utc_date_from_epoch_secs() {
        assert_eq!(utc_date_from_epoch_secs(0), (1970, 1, 1));
        assert_eq!(utc_date_from_epoch_secs(1_796_083_199), (2026, 11, 30));
        assert_eq!(utc_date_from_epoch_secs(1_796_083_200), (2026, 12, 1));
    }

    #[test]
    fn test_message_user_text() {
        assert_eq!(Message::User("hi".into()).user_text(), Some("hi".into()));
        assert_eq!(
            Message::UserParts(vec![
                UserPart::Text("first".into()),
                UserPart::Image {
                    mime_type: "image/png".into(),
                    data: std::sync::Arc::from("QUJD"),
                },
                UserPart::Text("second".into()),
            ])
            .user_text(),
            Some("first\nsecond".into())
        );
        assert_eq!(
            Message::UserParts(vec![UserPart::Image {
                mime_type: "image/png".into(),
                data: std::sync::Arc::from("QUJD"),
            }])
            .user_text(),
            Some(String::new())
        );
        assert_eq!(Message::Assistant("hi".into()).user_text(), None);
    }

    #[test]
    fn test_default_context_window_for_model() {
        assert_eq!(
            default_context_window_for_model("gemini-3.8-flash"),
            1_048_576
        );
        assert_eq!(
            default_context_window_for_model("vertex/gemini-4-argon"),
            1_048_576
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-sonnet-4-6"),
            1_000_000
        );
        assert_eq!(
            default_context_window_for_model("openrouter/anthropic/claude-opus-4-6"),
            1_000_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-sonnet-4-5"),
            1_000_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-sonnet-4-20250514"),
            1_000_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-opus-4-5"),
            1_000_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-haiku-4-5"),
            200_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-3-7-sonnet-latest"),
            200_000
        );
        assert_eq!(
            default_context_window_for_model("anthropic/claude-3-5-sonnet-latest"),
            200_000
        );
        assert_eq!(
            default_context_window_for_model("openai/gpt-5.5"),
            1_047_576
        );
        assert_eq!(default_context_window_for_model("openai/o3"), 200_000);
        assert_eq!(default_context_window_for_model("openai/gpt-4o"), 128_000);
        assert_eq!(
            default_context_window_for_model("ollama/qwen2.5-coder:32b"),
            128_000
        );
        assert_eq!(
            default_context_window_for_model("ollama/qwen3-coder:30b"),
            262_144
        );
        assert_eq!(
            default_context_window_for_model("openrouter/deepseek/deepseek-r1"),
            131_072
        );
        assert_eq!(
            default_context_window_for_model("openrouter/x-ai/grok-4"),
            256_000
        );
        assert_eq!(
            default_context_window_for_model("openrouter/x-ai/grok-3"),
            131_072
        );
        assert_eq!(
            default_context_window_for_model("openrouter/moonshotai/kimi-k2.5"),
            262_144
        );
        assert_eq!(
            default_context_window_for_model("openrouter/meta-llama/llama-4-maverick"),
            1_048_576
        );
    }

    #[test]
    fn test_is_transient_http_status() {
        for status in [408, 429, 500, 502, 503, 504, 529] {
            assert!(
                ProviderError::is_transient_http_status(status),
                "expected status {status} to be transient"
            );
        }
        for status in [200, 400, 401, 403, 404, 413, 422, 501] {
            assert!(
                !ProviderError::is_transient_http_status(status),
                "expected status {status} not to be transient"
            );
        }
    }

    #[test]
    fn test_parse_retry_after_header_seconds_and_http_dates() {
        let now = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_760_000_000);

        assert_eq!(
            parse_retry_after_header_at("30", now),
            Some(std::time::Duration::from_secs(30))
        );
        assert_eq!(
            parse_retry_after_header_at(" 120 ", now),
            Some(std::time::Duration::from_secs(120))
        );
        assert_eq!(
            parse_retry_after_header_at("0", now),
            Some(std::time::Duration::ZERO)
        );
        assert_eq!(
            parse_retry_after_header_at("1.5", now),
            Some(std::time::Duration::from_millis(1500))
        );

        let imf_target = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_796_083_200);
        let imf_now = imf_target - std::time::Duration::from_secs(45);
        assert_eq!(
            parse_retry_after_header_at("Tue, 01 Dec 2026 00:00:00 GMT", imf_now),
            Some(std::time::Duration::from_secs(45))
        );
        assert_eq!(
            parse_retry_after_header_at(
                "Tue, 01 Dec 2026 00:00:00 GMT",
                imf_target + std::time::Duration::from_secs(10)
            ),
            Some(std::time::Duration::ZERO)
        );
        assert_eq!(
            parse_retry_after_header_at("Tuesday, 01-Dec-26 00:00:00 GMT", imf_now),
            Some(std::time::Duration::from_secs(45))
        );
        assert_eq!(
            parse_retry_after_header_at("Tue Dec  1 00:00:00 2026", imf_now),
            Some(std::time::Duration::from_secs(45))
        );

        assert_eq!(parse_retry_after_header_at("", now), None);
        assert_eq!(parse_retry_after_header_at("-5", now), None);
        assert_eq!(parse_retry_after_header_at("not-a-date", now), None);
        assert_eq!(
            parse_retry_after_header_at("Tue, 32 Dec 2026 00:00:00 GMT", imf_now),
            None
        );

        let pre_epoch = std::time::UNIX_EPOCH
            .checked_sub(std::time::Duration::from_secs(10))
            .expect("pre-epoch SystemTime should be representable");
        assert_eq!(
            parse_retry_after_header_at("Tue, 01 Dec 2026 00:00:00 GMT", pre_epoch),
            None
        );
    }

    #[test]
    fn test_api_error_from_response_fails_loudly_when_body_unreadable() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().expect("local addr");
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut req_buf = [0u8; 1024];
            let _ = stream.read(&mut req_buf);
            let _ = stream.write_all(
                b"HTTP/1.1 502 Bad Gateway\r\nTransfer-Encoding: chunked\r\n\r\nnot-a-chunk\r\n",
            );
            let _ = stream.flush();
        });

        let url = format!("http://{addr}/");
        let err = match ureq::get(&url).call() {
            Err(ureq::Error::Status(status, resp)) => api_error_from_response(status, resp),
            other => panic!("expected HTTP status error, got {other:?}"),
        };
        handle.join().expect("server thread");

        match err {
            ProviderError::Transport(msg) => {
                assert!(
                    msg.contains("HTTP 502 error response body"),
                    "expected error naming HTTP 502 error response body, got: {msg}"
                );
            }
            other => panic!("expected Transport error for unreadable error body, got {other:?}"),
        }
    }

    #[test]
    fn test_provider_error_retry_after_extraction() {
        let with_header = api_error_with_retry_after(
            429,
            "rate limited".into(),
            Some(std::time::Duration::from_secs(17)),
        );
        assert_eq!(
            with_header.retry_after(),
            Some(std::time::Duration::from_secs(17))
        );

        let with_fractional = api_error_with_retry_after(
            429,
            String::new(),
            Some(std::time::Duration::from_millis(1500)),
        );
        assert_eq!(
            with_fractional.retry_after(),
            Some(std::time::Duration::from_millis(1500))
        );

        let gemini_json = ProviderError::Api {
            status: 429,
            body: r#"{"error":{"details":[{"retryDelay":"37s"}]}}"#.into(),
        };
        assert_eq!(
            gemini_json.retry_after(),
            Some(std::time::Duration::from_secs(37))
        );

        let plain = ProviderError::Api {
            status: 503,
            body: "service unavailable".into(),
        };
        assert_eq!(plain.retry_after(), None);
        assert_eq!(
            ProviderError::Transport("timeout".into()).retry_after(),
            None
        );
    }

    #[test]
    fn test_tool_result_serde_backward_compatibility_and_images_roundtrip() {
        let legacy_json =
            r#"{"ToolResult":{"id":"c1","name":"read","content":"ok","is_error":false}}"#;
        let decoded: Message = serde_json::from_str(legacy_json).expect("legacy ToolResult JSON");
        assert_eq!(
            decoded,
            Message::ToolResult {
                id: "c1".into(),
                name: "read".into(),
                content: "ok".into(),
                is_error: false,
                images: Vec::new(),
            }
        );

        let reserialized = serde_json::to_value(&decoded).expect("serialize empty images");
        assert!(
            reserialized["ToolResult"].get("images").is_none(),
            "empty images must be omitted from JSON: {reserialized}"
        );

        let with_image = Message::ToolResult {
            id: "c2".into(),
            name: "browser_screenshot".into(),
            content: "captured viewport".into(),
            is_error: false,
            images: vec![ImagePart::new("image/png", "QUJD")],
        };
        let encoded = serde_json::to_string(&with_image).expect("serialize with image");
        let roundtripped: Message = serde_json::from_str(&encoded).expect("deserialize with image");
        assert_eq!(roundtripped, with_image);
    }
}

/// Metadata describing a model supported by a provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelInfo {
    /// Identifier passed to the provider or config (e.g. `gemini-3.8-flash`).
    pub id: String,
    /// Human-friendly display name (e.g. `Gemini 3.8 Flash`).
    pub display_name: String,
    /// Optional description of the model's capabilities or purpose.
    pub description: Option<String>,
    /// Provider identifier (e.g. `gemini`).
    pub provider: String,
    /// Maximum input tokens accepted by the model, when reported by the provider.
    #[serde(default)]
    pub input_token_limit: Option<u64>,
}

pub trait Provider {
    /// One blocking model call.
    fn complete(&self, req: &Request) -> Result<Response, ProviderError>;
    /// One blocking model call, invoking `on_text` as assistant text deltas arrive.
    ///
    /// Providers that do not stream incrementally fall back to [`Self::complete`] and emit
    /// the completed text once if non-empty.
    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        let resp = self.complete(req)?;
        if !resp.text.is_empty() {
            on_text(&resp.text);
        }
        Ok(resp)
    }
    /// Identifier recorded in telemetry, e.g. `gemini/gemini-3.8-flash`.
    fn model_id(&self) -> String;
    /// Known context window size in tokens for this provider's active model.
    ///
    /// Defaults to [`default_context_window_for_model`] applied to [`Self::model_id`].
    fn context_window(&self) -> u64 {
        default_context_window_for_model(&self.model_id())
    }
    /// Effort level if configured for this provider, e.g. "high".
    fn effort(&self) -> Option<String> {
        None
    }
    /// Lists available models supported by this provider for the configured credentials.
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(Vec::new())
    }
    /// Lists available models using a bounded request timeout for discovery probes.
    fn list_models_with_timeout(
        &self,
        _timeout: std::time::Duration,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models()
    }
    /// Timing of the most recent `complete` call on this provider, whether it succeeded or
    /// failed; `None` for a provider that does not stream or has made no call.
    fn last_stream_timing(&self) -> Option<StreamTiming> {
        None
    }
    /// Returns an owned, thread-safe handle to this provider when supported.
    ///
    /// Allows callers holding only `&dyn Provider` to execute a blocking call on a
    /// worker thread and unblock immediately on cancellation without dangling references.
    fn clone_handle(&self) -> Option<std::sync::Arc<dyn Provider + Send + Sync>> {
        None
    }
}
