//! ChatGPT-login adapter (`chatgpt/`), reusing a Codex CLI login without refreshing it.
//!
//! # Protocol and Wire Format
//!
//! Reuses the local Codex CLI login credentials stored in `$CODEX_HOME/auth.json`
//! (defaulting to `~/.codex/auth.json`). Never performs login or refreshes tokens,
//! avoiding token rotation conflicts with Codex CLI.
//!
//! Communicates with the OpenAI Responses API at `https://chatgpt.com/backend-api/codex/responses`
//! streaming over Server-Sent Events (SSE).

use serde_json::{json, Value};
use std::path::Path;
use std::sync::Mutex;

use crate::{
    Message, ModelInfo, Provider, ProviderError, Request, Response, StreamTiming,
    StreamTimingTracker, ToolCall, Usage, UserPart,
};

const DEFAULT_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";
const DEFAULT_HELPER_TIMEOUT_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// ChatGPT-login provider adapter reusing Codex CLI authentication.
#[derive(Debug)]
pub struct ChatGpt {
    access_token: String,
    account_id: String,
    base_url: String,
    model: String,
    idle_timeout: Option<std::time::Duration>,
    stream_cap: Option<std::time::Duration>,
    last_timing: Mutex<Option<StreamTiming>>,
}

impl Clone for ChatGpt {
    fn clone(&self) -> Self {
        Self {
            access_token: self.access_token.clone(),
            account_id: self.account_id.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            idle_timeout: self.idle_timeout,
            stream_cap: self.stream_cap,
            last_timing: Mutex::new(None),
        }
    }
}

impl ChatGpt {
    /// Loads credentials from the specified Codex home directory.
    ///
    /// Reads `<home>/auth.json`. Returns [`ProviderError::MissingKey`] with `"CODEX_HOME"`
    /// if the file is missing or unreadable. Returns [`ProviderError::Auth`] if the
    /// access token is missing, the account ID cannot be determined from either the JSON
    /// or the JWT payload claims, or if the token expires within 300 seconds of `now_unix`.
    pub fn from_codex_home(home: &Path, now_unix: u64) -> Result<Self, ProviderError> {
        let auth_path = home.join("auth.json");
        let content = std::fs::read_to_string(&auth_path)
            .map_err(|_| ProviderError::MissingKey("CODEX_HOME"))?;

        let auth_json: Value = serde_json::from_str(&content)
            .map_err(|e| ProviderError::Auth(format!("failed to parse auth.json: {e}")))?;

        let tokens = auth_json
            .get("tokens")
            .ok_or_else(|| ProviderError::Auth("missing tokens object in auth.json".to_string()))?;

        let access_token = tokens
            .get("access_token")
            .and_then(|t| t.as_str())
            .filter(|t| !t.trim().is_empty())
            .ok_or_else(|| ProviderError::Auth("missing access_token in auth.json".to_string()))?;

        // Parse JWT payload: header.payload.signature
        let parts: Vec<&str> = access_token.split('.').collect();
        if parts.len() < 2 {
            return Err(ProviderError::Auth(
                "invalid access_token JWT format in auth.json".to_string(),
            ));
        }

        let payload_bytes = decode_b64url(parts[1])
            .map_err(|e| ProviderError::Auth(format!("failed to decode JWT payload: {e}")))?;

        let payload_json: Value = serde_json::from_slice(&payload_bytes)
            .map_err(|e| ProviderError::Auth(format!("failed to parse JWT payload JSON: {e}")))?;

        // Token expiry check: exp claim in JWT payload
        let exp = payload_json
            .get("exp")
            .and_then(|e| e.as_u64())
            .ok_or_else(|| {
                ProviderError::Auth("missing exp claim in access_token JWT".to_string())
            })?;

        if exp <= now_unix.saturating_add(300) {
            return Err(ProviderError::Auth(
                "ChatGPT login token expired or expiring soon; run any codex command to refresh your ChatGPT login"
                    .to_string(),
            ));
        }

        // Account ID: tokens.account_id, or JWT claim "https://api.openai.com/auth" -> "chatgpt_account_id"
        let mut account_id = tokens
            .get("account_id")
            .and_then(|a| a.as_str())
            .filter(|a| !a.trim().is_empty())
            .map(String::from);

        if account_id.is_none() {
            account_id = payload_json
                .get("https://api.openai.com/auth")
                .and_then(|a| a.get("chatgpt_account_id"))
                .and_then(|id| id.as_str())
                .filter(|id| !id.trim().is_empty())
                .map(String::from);
        }

        let account_id = account_id.ok_or_else(|| {
            ProviderError::Auth("missing account_id in auth.json tokens and JWT claims".to_string())
        })?;

        Ok(Self {
            access_token: access_token.to_string(),
            account_id,
            base_url: DEFAULT_BASE_URL.to_string(),
            model: "gpt-5.5".to_string(),
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        })
    }

    /// Constructs a ChatGPT provider instance from the ambient environment.
    ///
    /// Reads credentials from `$CODEX_HOME` or falls back to `~/.codex`.
    /// Reads `BLYTE_MODEL` (optional, defaults to `gpt-5.5` with any `chatgpt/` prefix stripped).
    pub fn from_env() -> Result<Self, ProviderError> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);

        let home = if let Ok(h) = std::env::var("CODEX_HOME").map(|h| h.trim().to_string()) {
            if !h.is_empty() {
                std::path::PathBuf::from(h)
            } else if let Ok(home_dir) = std::env::var("HOME") {
                std::path::PathBuf::from(home_dir).join(".codex")
            } else {
                std::path::PathBuf::from(".codex")
            }
        } else if let Ok(home_dir) = std::env::var("HOME") {
            std::path::PathBuf::from(home_dir).join(".codex")
        } else {
            std::path::PathBuf::from(".codex")
        };

        let raw_model = std::env::var("BLYTE_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "gpt-5.5".to_string());
        let model = raw_model
            .strip_prefix("chatgpt/")
            .unwrap_or(&raw_model)
            .to_string();

        Self::from_codex_home(&home, now).map(|p| p.with_model(model))
    }

    /// Sets the model identifier to use for requests.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let m = model.into();
        self.model = m.strip_prefix("chatgpt/").unwrap_or(&m).to_string();
        self
    }

    /// Overrides the base URL (e.g. for local testing).
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    #[doc(hidden)]
    pub fn with_stream_timeouts(
        mut self,
        idle: std::time::Duration,
        cap: std::time::Duration,
    ) -> Self {
        self.idle_timeout = Some(idle);
        self.stream_cap = Some(cap);
        self
    }

    /// Returns the ChatGPT account identifier.
    pub fn account_id(&self) -> &str {
        &self.account_id
    }

    /// Serializes a normalised [`Request`] into an OpenAI Responses API streaming request body.
    pub fn body(&self, req: &Request) -> Value {
        let instructions = if req.system.trim().is_empty() {
            "You are a helpful assistant.".to_string()
        } else {
            req.system.clone()
        };

        let mut input: Vec<Value> = Vec::new();
        for msg in &req.messages {
            match msg {
                Message::User(text) => {
                    input.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": [
                            {
                                "type": "input_text",
                                "text": text,
                            }
                        ]
                    }));
                }
                Message::UserParts(parts) => {
                    let content: Vec<Value> = parts
                        .iter()
                        .map(|part| match part {
                            UserPart::Text(text) => json!({
                                "type": "input_text",
                                "text": text,
                            }),
                            UserPart::Image { mime_type, data } => json!({
                                "type": "input_image",
                                "image_url": format!("data:{mime_type};base64,{data}"),
                            }),
                        })
                        .collect();
                    input.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": content,
                    }));
                }
                Message::Assistant(text) => {
                    input.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": [
                            {
                                "type": "output_text",
                                "text": text,
                            }
                        ]
                    }));
                }
                Message::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    input.push(json!({
                        "type": "function_call",
                        "call_id": id,
                        "name": name,
                        "arguments": match arguments {
                            Value::String(s) => s.clone(),
                            other => other.to_string(),
                        },
                    }));
                }
                Message::ToolResult {
                    id,
                    content,
                    images,
                    ..
                } => {
                    let output = if images.is_empty() {
                        json!(content)
                    } else {
                        let mut parts = Vec::with_capacity(images.len() + 1);
                        if !content.is_empty() {
                            parts.push(json!({
                                "type": "input_text",
                                "text": content,
                            }));
                        }
                        for img in images {
                            parts.push(json!({
                                "type": "input_image",
                                "image_url": format!("data:{};base64,{}", img.mime_type, img.data),
                            }));
                        }
                        Value::Array(parts)
                    };
                    input.push(json!({
                        "type": "function_call_output",
                        "call_id": id,
                        "output": output,
                    }));
                }
            }
        }

        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                json!({
                    "type": "function",
                    "name": t.name,
                    "description": t.description,
                    "parameters": t.parameters,
                    "strict": false,
                })
            })
            .collect();

        let mut body = json!({
            "model": self.model,
            "instructions": instructions,
            "input": input,
            "tools": tools,
            "tool_choice": "auto",
            "parallel_tool_calls": true,
            "store": false,
            "stream": true,
        });

        if let Some(tokens) = req.max_output_tokens {
            body["max_output_tokens"] = json!(tokens);
        }

        body
    }

    /// Parses an SSE response stream line-by-line into a normalised [`Response`], enforcing
    /// stream cap deadlines and skipping JSON deserialization for ignored delta events.
    pub fn parse_sse_reader<R: std::io::Read>(
        reader: R,
        idle: std::time::Duration,
        cap: std::time::Duration,
        deadline: std::time::Instant,
    ) -> Result<Response, ProviderError> {
        Self::parse_sse_reader_with_text(reader, idle, cap, deadline, None)
    }

    /// As [`Self::parse_sse_reader`], invoking `on_text` as output text deltas arrive.
    pub fn parse_sse_reader_with_text<R: std::io::Read>(
        reader: R,
        idle: std::time::Duration,
        cap: std::time::Duration,
        deadline: std::time::Instant,
        on_text: Option<&mut dyn FnMut(&str)>,
    ) -> Result<Response, ProviderError> {
        Self::parse_sse_reader_inner(reader, idle, cap, deadline, on_text, None)
    }

    fn parse_sse_reader_inner<R: std::io::Read>(
        reader: R,
        idle: std::time::Duration,
        cap: std::time::Duration,
        deadline: std::time::Instant,
        mut on_text: Option<&mut dyn FnMut(&str)>,
        mut tracker: Option<&mut StreamTimingTracker>,
    ) -> Result<Response, ProviderError> {
        use std::io::BufRead;

        let mut buf = std::io::BufReader::new(reader);
        let mut line = String::new();
        let mut tool_calls = Vec::new();
        let mut response_text = String::new();
        let mut usage = Usage::default();
        let mut finish_reason = None;
        let mut current_event: Option<String> = None;

        loop {
            if std::time::Instant::now() >= deadline {
                return Err(ProviderError::Transport(format!(
                    "timed out: stream exceeded {cap:?}"
                )));
            }
            line.clear();
            let n = match buf.read_line(&mut line) {
                Ok(n) => n,
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) =>
                {
                    if std::time::Instant::now() >= deadline {
                        return Err(ProviderError::Transport(format!(
                            "timed out: stream exceeded {cap:?}"
                        )));
                    }
                    return Err(ProviderError::Transport(format!(
                        "timed out: stream idle for {idle:?}"
                    )));
                }
                Err(e) => {
                    return Err(ProviderError::Transport(format!("stream read error: {e}")));
                }
            };
            if n == 0 {
                break;
            }

            let trimmed = line.trim();
            if trimmed.is_empty() {
                current_event = None;
                continue;
            }
            if trimmed.starts_with(':') {
                continue;
            }

            if let Some(ev) = trimmed.strip_prefix("event:") {
                current_event = Some(ev.trim().to_string());
                continue;
            }

            if let Some(rest) = trimmed.strip_prefix("data:") {
                if let Some(t) = tracker.as_deref_mut() {
                    t.record_data();
                }
                let data = rest.trim();
                if data == "[DONE]" || data.is_empty() {
                    continue;
                }

                if !should_parse_sse_event(current_event.as_deref(), on_text.is_some()) {
                    if matches!(
                        current_event.as_deref(),
                        Some(
                            "response.output_text.delta" | "response.function_call_arguments.delta"
                        )
                    ) {
                        if let Some(t) = tracker.as_deref_mut() {
                            t.record_output();
                        }
                    }
                    continue;
                }

                let v: Value = match serde_json::from_str(data) {
                    Ok(v) => v,
                    Err(e) => {
                        if current_event.as_deref() == Some("error") {
                            return Err(ProviderError::Api {
                                status: 500,
                                body: data.to_string(),
                            });
                        }
                        return Err(ProviderError::Parse(format!(
                            "failed to parse SSE data: {e}"
                        )));
                    }
                };

                let event_type = v.get("type").and_then(|t| t.as_str()).unwrap_or("");

                if event_type == "response.failed"
                    || current_event.as_deref() == Some("response.failed")
                {
                    let err_obj = v
                        .get("response")
                        .and_then(|r| r.get("error"))
                        .filter(|e| !e.is_null())
                        .or_else(|| v.get("error").filter(|e| !e.is_null()))
                        .unwrap_or(&v);
                    return Err(ProviderError::Api {
                        status: chatgpt_error_status(err_obj, &v, data)?,
                        body: data.to_string(),
                    });
                }

                if current_event.as_deref() == Some("error")
                    || event_type == "error"
                    || v.get("error").is_some_and(|e| !e.is_null())
                {
                    let err_obj = v.get("error").filter(|e| !e.is_null()).unwrap_or(&v);
                    return Err(ProviderError::Api {
                        status: chatgpt_error_status(err_obj, &v, data)?,
                        body: data.to_string(),
                    });
                }

                if event_type == "response.output_text.delta" {
                    if let Some(delta) = v
                        .get("delta")
                        .and_then(|d| d.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        if let Some(t) = tracker.as_deref_mut() {
                            t.record_output();
                        }
                        if let Some(cb) = on_text.as_deref_mut() {
                            cb(delta);
                        }
                    }
                    continue;
                }

                if event_type == "response.function_call_arguments.delta" {
                    if let Some(t) = tracker.as_deref_mut() {
                        t.record_output();
                    }
                    continue;
                }

                if event_type == "response.output_item.done" {
                    if let Some(item) = v.get("item") {
                        let item_type = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        match item_type {
                            "function_call" => {
                                if let Some(t) = tracker.as_deref_mut() {
                                    t.record_output();
                                }
                                let id = item
                                    .get("call_id")
                                    .and_then(|id| id.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                let name = item
                                    .get("name")
                                    .and_then(|n| n.as_str())
                                    .unwrap_or_default()
                                    .to_string();
                                let arguments = match item.get("arguments") {
                                    Some(Value::String(s)) => {
                                        serde_json::from_str(s).unwrap_or_else(|_| json!({}))
                                    }
                                    Some(val) => val.clone(),
                                    None => json!({}),
                                };
                                tool_calls.push(ToolCall {
                                    id,
                                    name,
                                    arguments,
                                    signature: None,
                                });
                            }
                            "message" => {
                                if let Some(content) =
                                    item.get("content").and_then(|c| c.as_array())
                                {
                                    for part in content {
                                        if let Some(t) = part.get("text").and_then(|x| x.as_str()) {
                                            if !t.is_empty() {
                                                if let Some(tr) = tracker.as_deref_mut() {
                                                    tr.record_output();
                                                }
                                            }
                                            response_text.push_str(t);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                } else if event_type == "response.completed"
                    || event_type == "response.incomplete"
                    || current_event.as_deref() == Some("response.completed")
                    || current_event.as_deref() == Some("response.incomplete")
                {
                    let is_incomplete = event_type == "response.incomplete"
                        || current_event.as_deref() == Some("response.incomplete");
                    if let Some(resp) = v.get("response") {
                        if let Some(status) = resp
                            .get("status")
                            .and_then(|s| s.as_str())
                            .filter(|s| !s.is_empty())
                        {
                            finish_reason = Some(status.to_string());
                        } else if is_incomplete {
                            let reason = resp
                                .get("incomplete_details")
                                .and_then(|d| d.get("reason"))
                                .and_then(|r| r.as_str())
                                .filter(|s| !s.is_empty())
                                .unwrap_or("incomplete");
                            finish_reason = Some(reason.to_string());
                        }
                        if let Some(u) = resp.get("usage") {
                            let input_tokens =
                                u.get("input_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                            let cached = u
                                .get("input_tokens_details")
                                .and_then(|d| d.get("cached_tokens"))
                                .and_then(|x| x.as_u64())
                                .unwrap_or(0);
                            let input = input_tokens.saturating_sub(cached);

                            let output_tokens =
                                u.get("output_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
                            let thinking = u
                                .get("output_tokens_details")
                                .and_then(|d| d.get("reasoning_tokens"))
                                .and_then(|x| x.as_u64())
                                .unwrap_or(0);
                            let output = output_tokens.saturating_sub(thinking);

                            usage = Usage {
                                input,
                                cached,
                                cache_write: 0,
                                output,
                                thinking,
                            };
                        }
                    } else if is_incomplete {
                        finish_reason = Some("incomplete".to_string());
                    }
                }
            }
        }

        Ok(Response {
            text: response_text,
            tool_calls,
            usage,
            finish_reason,
        })
    }

    /// Parses an SSE text payload into a normalised [`Response`].
    pub fn parse_sse(text: &str) -> Result<Response, ProviderError> {
        let cap = std::time::Duration::from_secs(3600);
        let deadline = std::time::Instant::now() + cap;
        Self::parse_sse_reader(std::io::Cursor::new(text.as_bytes()), cap, cap, deadline)
    }
}

fn extract_chatgpt_error_status(obj: &Value) -> Option<u16> {
    if let Some(status) = obj
        .get("status")
        .and_then(Value::as_u64)
        .and_then(|c| u16::try_from(c).ok())
        .filter(|&c| (400..=599).contains(&c))
    {
        return Some(status);
    }
    if let Some(code) = obj
        .get("code")
        .and_then(Value::as_u64)
        .and_then(|c| u16::try_from(c).ok())
        .filter(|&c| (400..=599).contains(&c))
    {
        return Some(code);
    }
    if let Some(code_str) = obj.get("code").and_then(Value::as_str) {
        let lower = code_str.trim().to_ascii_lowercase();
        if let Ok(code) = lower.parse::<u16>() {
            if (400..=599).contains(&code) {
                return Some(code);
            }
        }
        match lower.as_str() {
            "rate_limit_exceeded"
            | "rate_limit_error"
            | "rate_limit"
            | "too_many_requests"
            | "insufficient_quota"
            | "usage_limit_reached"
            | "quota_exceeded" => return Some(429),
            "invalid_api_key"
            | "authentication_error"
            | "unauthorized"
            | "unauthenticated"
            | "token_expired"
            | "expired_token"
            | "invalid_token"
            | "account_deactivated" => return Some(401),
            "permission_error"
            | "permission_denied"
            | "forbidden"
            | "access_denied"
            | "unsupported_country_region_territory" => return Some(403),
            "invalid_request_error"
            | "invalid_request"
            | "context_length_exceeded"
            | "invalid_value"
            | "bad_request"
            | "missing_required_parameter" => return Some(400),
            "not_found_error" | "not_found" | "model_not_found" => return Some(404),
            "timeout" | "request_timeout" => return Some(408),
            "bad_gateway" => return Some(502),
            "overloaded_error"
            | "overloaded"
            | "server_overloaded"
            | "service_unavailable"
            | "engine_overloaded"
            | "capacity_exceeded" => return Some(503),
            "gateway_timeout" => return Some(504),
            "server_error" | "internal_error" | "internal_server_error" => return Some(500),
            _ => {
                if lower.contains("rate_limit") || lower.contains("quota") {
                    return Some(429);
                }
                if lower.contains("overloaded") || lower.contains("unavailable") {
                    return Some(503);
                }
            }
        }
    }
    if let Some(err_type) = obj.get("type").and_then(Value::as_str) {
        match err_type.trim().to_ascii_lowercase().as_str() {
            "invalid_request_error" => return Some(400),
            "authentication_error" | "unauthorized" => return Some(401),
            "permission_error" | "forbidden" => return Some(403),
            "not_found_error" => return Some(404),
            "rate_limit_error" | "rate_limit_exceeded" | "insufficient_quota" | "tokens" => {
                return Some(429);
            }
            "overloaded_error" | "service_unavailable" => return Some(503),
            "server_error" | "api_error" => return Some(500),
            _ => {}
        }
    }
    None
}

fn chatgpt_error_status(err: &Value, root: &Value, data: &str) -> Result<u16, ProviderError> {
    extract_chatgpt_error_status(err)
        .or_else(|| extract_chatgpt_error_status(root))
        .ok_or_else(|| {
            ProviderError::Parse(format!(
                "ChatGPT SSE error payload lacks a recognized status, code, or type: {data}"
            ))
        })
}

fn should_parse_sse_event(event_name: Option<&str>, want_text_deltas: bool) -> bool {
    match event_name {
        None => true,
        Some("response.output_text.delta") => want_text_deltas,
        Some(ev) if ev.ends_with(".delta") => false,
        Some(
            "response.created"
            | "response.in_progress"
            | "response.output_item.added"
            | "response.content_part.added"
            | "response.content_part.done"
            | "response.output_text.done"
            | "response.function_call_arguments.done"
            | "response.reasoning_summary_part.added"
            | "response.reasoning_summary_part.done"
            | "response.reasoning_summary_text.done",
        ) => false,
        Some(_) => true,
    }
}

fn compute_deadline(
    started: std::time::Instant,
    cap: std::time::Duration,
) -> Result<std::time::Instant, ProviderError> {
    started.checked_add(cap).ok_or_else(|| {
        ProviderError::Transport(format!("stream deadline overflow for cap {cap:?}"))
    })
}

enum SseStreamEvent {
    HeadOk,
    Chunk(Vec<u8>),
    Eof,
    ApiError {
        status: u16,
        body: String,
        retry_after: Option<std::time::Duration>,
    },
    TransportError(String),
    IoError(std::io::Error),
}

struct SseChannelReader {
    rx: std::sync::mpsc::Receiver<SseStreamEvent>,
    buf: Vec<u8>,
    pos: usize,
    idle: std::time::Duration,
    cap: std::time::Duration,
    deadline: std::time::Instant,
    eof: bool,
}

impl std::io::Read for SseChannelReader {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        if std::time::Instant::now() >= self.deadline {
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
            let remaining = self
                .deadline
                .saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    format!("timed out: stream exceeded {:?}", self.cap),
                ));
            }
            let wait = self.idle.min(remaining);
            match self.rx.recv_timeout(wait) {
                Ok(SseStreamEvent::Chunk(bytes)) => {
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
                Ok(SseStreamEvent::Eof) => {
                    self.eof = true;
                    return Ok(0);
                }
                Ok(SseStreamEvent::IoError(e)) => return Err(e),
                Ok(SseStreamEvent::TransportError(msg)) => return Err(std::io::Error::other(msg)),
                Ok(SseStreamEvent::HeadOk) | Ok(SseStreamEvent::ApiError { .. }) => continue,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                    if std::time::Instant::now() >= self.deadline {
                        return Err(std::io::Error::new(
                            std::io::ErrorKind::TimedOut,
                            format!("timed out: stream exceeded {:?}", self.cap),
                        ));
                    }
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("timed out: stream idle for {:?}", self.idle),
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

impl ChatGpt {
    fn complete_inner(
        &self,
        req: &Request,
        on_text: Option<&mut dyn FnMut(&str)>,
    ) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/responses", self.base_url);
        let agent = crate::streaming_http_client().clone();
        let base_idle = self
            .idle_timeout
            .unwrap_or_else(|| std::time::Duration::from_secs(crate::model_idle_timeout_secs()));
        let base_cap = self
            .stream_cap
            .unwrap_or_else(|| std::time::Duration::from_secs(crate::model_stream_cap_secs()));
        let idle = req.timeout.map_or(base_idle, |t| base_idle.min(t));
        let cap = req.timeout.map_or(base_cap, |t| base_cap.min(t));
        let started = std::time::Instant::now();
        let mut tracker = StreamTimingTracker::new(started);
        let deadline = match compute_deadline(started, cap) {
            Ok(d) => d,
            Err(e) => {
                *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) =
                    Some(tracker.finish());
                return Err(e);
            }
        };
        let user_agent = format!("blyte/{}", env!("CARGO_PKG_VERSION"));
        let body = self.body(req);
        let auth_header = format!("Bearer {}", self.access_token);
        let account_id = self.account_id.clone();

        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        if remaining.is_zero() {
            *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = Some(tracker.finish());
            return Err(crate::with_request_timeout_message(
                ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                req.timeout,
                started,
            ));
        }
        let default_idle = std::time::Duration::from_secs(crate::model_idle_timeout_secs());
        let ureq_timeout = remaining.saturating_add(DEFAULT_HELPER_TIMEOUT_GRACE);
        let (tx, rx) = std::sync::mpsc::channel();

        std::thread::spawn(move || {
            let mut req_builder = agent
                .post(&url)
                .set("Authorization", &auth_header)
                .set("ChatGPT-Account-ID", &account_id)
                .set("Accept", "text/event-stream")
                .set("Content-Type", "application/json")
                .set("originator", "blyte")
                .set("User-Agent", &user_agent);
            if ureq_timeout < default_idle {
                req_builder = req_builder.timeout(ureq_timeout);
            }
            match req_builder.send_json(body) {
                Ok(r) => {
                    if tx.send(SseStreamEvent::HeadOk).is_err() {
                        return;
                    }
                    let mut reader = r.into_reader();
                    let mut buf = [0u8; 8192];
                    loop {
                        match std::io::Read::read(&mut reader, &mut buf) {
                            Ok(0) => {
                                drop(reader);
                                let _ = tx.send(SseStreamEvent::Eof);
                                break;
                            }
                            Ok(n) => {
                                if tx.send(SseStreamEvent::Chunk(buf[..n].to_vec())).is_err() {
                                    break;
                                }
                            }
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            Err(e) => {
                                drop(reader);
                                let _ = tx.send(SseStreamEvent::IoError(e));
                                break;
                            }
                        }
                    }
                }
                Err(ureq::Error::Status(status, r)) => {
                    let retry_after = crate::extract_retry_after(&r);
                    let body = r.into_string().unwrap_or_default();
                    let _ = tx.send(SseStreamEvent::ApiError {
                        status,
                        body,
                        retry_after,
                    });
                }
                Err(e) => {
                    let _ = tx.send(SseStreamEvent::TransportError(e.to_string()));
                }
            }
        });

        let wait = idle.min(deadline.saturating_duration_since(std::time::Instant::now()));
        let result = match rx.recv_timeout(wait) {
            Ok(SseStreamEvent::HeadOk) => {
                let reader = SseChannelReader {
                    rx,
                    buf: Vec::new(),
                    pos: 0,
                    idle,
                    cap,
                    deadline,
                    eof: false,
                };
                Self::parse_sse_reader_inner(
                    reader,
                    idle,
                    cap,
                    deadline,
                    on_text,
                    Some(&mut tracker),
                )
            }
            Ok(SseStreamEvent::ApiError {
                status,
                body,
                retry_after,
            }) => Err(crate::api_error_with_retry_after(status, body, retry_after)),
            Ok(SseStreamEvent::TransportError(msg)) => Err(ProviderError::Transport(msg)),
            Ok(SseStreamEvent::IoError(e)) => Err(ProviderError::Transport(e.to_string())),
            Ok(SseStreamEvent::Chunk(_)) | Ok(SseStreamEvent::Eof) => Err(
                ProviderError::Transport("unexpected stream state before response headers".into()),
            ),
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if std::time::Instant::now() >= deadline {
                    Err(ProviderError::Transport(format!(
                        "timed out: stream exceeded {cap:?}"
                    )))
                } else {
                    Err(ProviderError::Transport(format!(
                        "timed out: stream idle for {idle:?}"
                    )))
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => Err(ProviderError::Transport(
                "request thread disconnected before response headers".into(),
            )),
        };

        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = Some(tracker.finish());
        result.map_err(|e| crate::with_request_timeout_message(e, req.timeout, started))
    }
}

impl Provider for ChatGpt {
    /// Executes a synchronous streaming Responses API request and aggregates the SSE body.
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        self.complete_inner(req, None)
    }

    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        self.complete_inner(req, Some(on_text))
    }

    fn last_stream_timing(&self) -> Option<StreamTiming> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Returns the provider telemetry identifier (e.g. `chatgpt/gpt-5.5`).
    fn model_id(&self) -> String {
        format!("chatgpt/{}", self.model)
    }

    /// Lists supported models without making network calls.
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        Ok(vec![ModelInfo {
            id: "gpt-5.5".to_string(),
            display_name: "gpt-5.5".to_string(),
            description: None,
            provider: "chatgpt".to_string(),
            input_token_limit: None,
        }])
    }

    fn clone_handle(&self) -> Option<std::sync::Arc<dyn Provider + Send + Sync>> {
        Some(std::sync::Arc::new(self.clone()))
    }
}

/// Decodes an unpadded or padded base64url string.
fn decode_b64url(s: &str) -> Result<Vec<u8>, String> {
    let s = s.trim_end_matches('=');
    let mut out = Vec::new();
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for &b in s.as_bytes() {
        let val = match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'-' => 62,
            b'_' => 63,
            _ => return Err(format!("invalid base64url byte: {}", b as char)),
        };
        buf = (buf << 6) | (val as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
            buf &= (1 << bits) - 1;
        }
    }
    Ok(out)
}
