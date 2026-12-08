//! Anthropic Claude via the Messages API (`POST /v1/messages`) and Models API (`GET /v1/models`).
//!
//! # Protocol and Wire Format
//!
//! Anthropic uses content blocks for multimodal and tool-use turns. Unlike Gemini (which expects
//! functionCall and functionResponse in `model` and `user` turns without explicit tool call IDs),
//! Anthropic requires explicit IDs:
//! - An assistant turn issues tool calls via `{"type": "tool_use", "id": "...", "name": "...", "input": {...}}`.
//! - The next user turn responds via `{"type": "tool_result", "tool_use_id": "...", "content": "...", "is_error": bool}`.
//! - The system prompt is passed as a top-level string field `"system"`, outside the `messages` array.
//! - Prompt caching marks cache breakpoints on the last tool and the newest message block; cache
//!   writes are tracked via `cache_creation_input_tokens` (`Usage.cache_write`), and cache reads
//!   are tracked via `cache_read_input_tokens` (`Usage.cached`).

use std::collections::BTreeMap;
use std::io::BufRead;
use std::ops::ControlFlow;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{
    Message, ModelInfo, Provider, ProviderError, Request, Response, StreamTiming,
    StreamTimingTracker, ToolCall, Usage, UserPart,
};

/// Default model identifier when `BLYTE_MODEL` is not specified in the environment.
const DEFAULT_MODEL: &str = "claude-3-7-sonnet-latest";

/// Base URL for Anthropic's REST API endpoints.
const API_ROOT: &str = "https://api.anthropic.com/v1";

/// Anthropic API version header required by all requests.
const ANTHROPIC_VERSION: &str = "2023-06-01";

/// Standard convenience aliases always made available for interactive selection.
const STANDARD_ALIASES: &[(&str, &str)] = &[
    ("claude-3-7-sonnet-latest", "Claude 3.7 Sonnet (Latest)"),
    ("claude-3-5-sonnet-latest", "Claude 3.5 Sonnet (Latest)"),
    ("claude-3-5-haiku-latest", "Claude 3.5 Haiku (Latest)"),
];

/// Returns the default `max_tokens` value for an Anthropic model when a request does not specify
/// `max_output_tokens`.
///
/// Uses `64_000` for Claude 4 and 3.7 families (`claude-opus-4*`, `claude-sonnet-4*`,
/// `claude-haiku-4*`, `claude-3-7*`) and `16_384` for other Claude models.
pub fn default_max_tokens_for_model(model: &str) -> u32 {
    let trimmed = model.trim();
    let base = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let lower = base.to_ascii_lowercase();
    if lower.starts_with("claude-opus-4")
        || lower.starts_with("claude-sonnet-4")
        || lower.starts_with("claude-haiku-4")
        || lower.starts_with("claude-3-7")
        || lower.starts_with("claude-3.7")
    {
        64_000
    } else {
        16_384
    }
}

/// Anthropic Claude model provider adapter.
pub struct Anthropic {
    api_key: String,
    api_root: String,
    model: String,
    idle_timeout: Option<Duration>,
    stream_cap: Option<Duration>,
    last_timing: Mutex<Option<StreamTiming>>,
}

impl Clone for Anthropic {
    fn clone(&self) -> Self {
        Self {
            api_key: self.api_key.clone(),
            api_root: self.api_root.clone(),
            model: self.model.clone(),
            idle_timeout: self.idle_timeout,
            stream_cap: self.stream_cap,
            last_timing: Mutex::new(None),
        }
    }
}

impl Anthropic {
    /// Constructs an Anthropic provider instance with an explicit API key and default model.
    ///
    /// # Parameters
    /// - `api_key`: Anthropic API credential string.
    ///
    /// # Returns
    /// An initialized [`Anthropic`] instance.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            api_key: api_key.into(),
            api_root: API_ROOT.to_string(),
            model: DEFAULT_MODEL.into(),
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        }
    }

    /// Constructs an Anthropic provider instance from environment variables.
    ///
    /// Reads `ANTHROPIC_API_KEY` for authentication credentials and optionally `BLYTE_MODEL`
    /// for overriding the default model identifier.
    ///
    /// # Returns
    /// An initialized [`Anthropic`] instance on success.
    ///
    /// # Errors
    /// Returns [`ProviderError::MissingKey`] if `ANTHROPIC_API_KEY` is unset or empty.
    pub fn from_env() -> Result<Self, ProviderError> {
        let api_key = std::env::var("ANTHROPIC_API_KEY")
            .map_err(|_| ProviderError::MissingKey("ANTHROPIC_API_KEY"))?;
        Ok(Self {
            api_key,
            api_root: API_ROOT.to_string(),
            model: std::env::var("BLYTE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.into()),
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        })
    }

    /// Sets the model identifier to use for completion requests.
    ///
    /// # Parameters
    /// - `model`: A model identifier string or alias.
    ///
    /// # Returns
    /// The updated [`Anthropic`] instance.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        self.model = model.into();
        self
    }

    /// Overrides the API root URL (e.g. for local testing).
    pub fn with_api_root(mut self, api_root: impl Into<String>) -> Self {
        self.api_root = api_root.into().trim_end_matches('/').to_string();
        self
    }

    #[doc(hidden)]
    pub fn with_stream_timeouts(mut self, idle: Duration, cap: Duration) -> Self {
        self.idle_timeout = Some(idle);
        self.stream_cap = Some(cap);
        self
    }

    /// Serializes a normalised [`Request`] into Anthropic's Messages API request body JSON.
    ///
    /// # Parameters
    /// - `req`: The generic turn request containing conversation messages, system prompt, and tools.
    ///
    /// # Returns
    /// A [`Value`] JSON object adhering to Anthropic's `POST /v1/messages` schema.
    pub fn body(&self, req: &Request) -> Value {
        // Convert messages into Anthropic's role and content block structures.
        let mut messages: Vec<Value> = Vec::new();

        let mut push_block = |role: &str, block: Value| {
            if let Some(last) = messages.last_mut() {
                if last.get("role").and_then(|r| r.as_str()) == Some(role) {
                    if let Some(content) = last.get_mut("content").and_then(|c| c.as_array_mut()) {
                        content.push(block);
                        return;
                    }
                }
            }
            messages.push(json!({
                "role": role,
                "content": [block],
            }));
        };

        for msg in &req.messages {
            match msg {
                Message::User(text) => {
                    push_block(
                        "user",
                        json!({
                            "type": "text",
                            "text": text,
                        }),
                    );
                }
                Message::UserParts(parts) => {
                    for part in parts {
                        let block = match part {
                            UserPart::Text(text) => json!({
                                "type": "text",
                                "text": text,
                            }),
                            UserPart::Image { mime_type, data } => json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": mime_type,
                                    "data": data.as_ref(),
                                },
                            }),
                        };
                        push_block("user", block);
                    }
                }
                Message::Assistant(text) => {
                    push_block(
                        "assistant",
                        json!({
                            "type": "text",
                            "text": text,
                        }),
                    );
                }
                Message::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    // Assistant tool invocations are represented as tool_use content blocks.
                    push_block(
                        "assistant",
                        json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": arguments,
                        }),
                    );
                }
                Message::ToolResult {
                    id,
                    content,
                    is_error,
                    images,
                    ..
                } => {
                    let content_val = if images.is_empty() {
                        json!(content)
                    } else {
                        let mut blocks = Vec::with_capacity(images.len() + 1);
                        if !content.is_empty() {
                            blocks.push(json!({
                                "type": "text",
                                "text": content,
                            }));
                        }
                        for img in images {
                            blocks.push(json!({
                                "type": "image",
                                "source": {
                                    "type": "base64",
                                    "media_type": img.mime_type,
                                    "data": img.data.as_ref(),
                                },
                            }));
                        }
                        Value::Array(blocks)
                    };
                    push_block(
                        "user",
                        json!({
                            "type": "tool_result",
                            "tool_use_id": id,
                            "content": content_val,
                            "is_error": is_error,
                        }),
                    );
                }
            }
        }

        let mut last_marked_idx = None;
        for (i, msg) in messages.iter_mut().enumerate().rev() {
            if mark_last_cacheable_block(msg) {
                last_marked_idx = Some(i);
                break;
            }
        }
        if let Some(last_idx) = last_marked_idx {
            if last_idx >= 2 {
                let prior_end = last_idx - 1;
                for msg in messages[..prior_end].iter_mut().rev() {
                    if mark_last_cacheable_block(msg) {
                        break;
                    }
                }
            }
        }

        let mut body = json!({
            "model": self.model,
            "max_tokens": req
                .max_output_tokens
                .unwrap_or_else(|| default_max_tokens_for_model(&self.model)),
            "messages": messages,
        });

        if !req.system.trim().is_empty() {
            body["system"] = json!([{
                "type": "text",
                "text": req.system,
                "cache_control": {"type": "ephemeral"},
            }]);
        }

        // Tools are converted to input_schema objects, or omitted entirely if empty.
        if !req.tools.is_empty() {
            let mut tools_json: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "name": t.name,
                        "description": t.description,
                        "input_schema": t.parameters,
                    })
                })
                .collect();
            if let Some(last_tool) = tools_json.last_mut() {
                last_tool["cache_control"] = json!({"type": "ephemeral"});
            }
            body["tools"] = json!(tools_json);
        }

        body
    }

    /// Serializes a normalised [`Request`] into Anthropic's streaming Messages API request body JSON.
    pub fn streaming_body(&self, req: &Request) -> Value {
        let mut body = self.body(req);
        body["stream"] = json!(true);
        body
    }

    /// Parses an Anthropic SSE stream from a buffered reader, invoking `on_text` on each `text_delta`.
    pub fn parse_sse_reader<R: BufRead>(
        reader: R,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        let started = Instant::now();
        let mut tracker = StreamTimingTracker::new(started);
        parse_anthropic_sse_reader(
            reader,
            on_text,
            None,
            None,
            started,
            Duration::ZERO,
            &mut tracker,
        )
    }

    /// Parses an Anthropic Messages API response JSON payload into a normalised [`Response`].
    ///
    /// # Parameters
    /// - `v`: The JSON response payload returned by the Messages endpoint.
    ///
    /// # Returns
    /// A normalised [`Response`] containing text output, tool invocations, and token usage.
    ///
    /// # Errors
    /// Returns [`ProviderError::Parse`] if the payload lacks a valid `content` array or cannot be parsed.
    pub fn parse(v: &Value) -> Result<Response, ProviderError> {
        // Ensure content array is present; error payloads or malformed responses fail fast.
        let content = v
            .get("content")
            .and_then(|c| c.as_array())
            .ok_or_else(|| ProviderError::Parse(format!("no content array in response: {v}")))?;

        let mut out = Response {
            finish_reason: v
                .get("stop_reason")
                .and_then(|s| s.as_str())
                .map(String::from),
            ..Default::default()
        };

        // Iterate through content blocks extracting plain text and tool_use invocations.
        for block in content {
            match block.get("type").and_then(|t| t.as_str()) {
                Some("text") => {
                    if let Some(text) = block.get("text").and_then(|t| t.as_str()) {
                        out.text.push_str(text);
                    }
                }
                Some("tool_use") => {
                    let id = block
                        .get("id")
                        .and_then(|i| i.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let name = block
                        .get("name")
                        .and_then(|n| n.as_str())
                        .unwrap_or_default()
                        .to_string();
                    let arguments = block.get("input").cloned().unwrap_or(json!({}));
                    out.tool_calls.push(ToolCall {
                        id,
                        name,
                        arguments,
                        signature: None,
                    });
                }
                _ => {}
            }
        }

        if let Some(u) = v.get("usage") {
            let n = |k: &str| u.get(k).and_then(|x| x.as_u64()).unwrap_or(0);
            let input_tokens = n("input_tokens");
            let cache_creation = n("cache_creation_input_tokens");
            let cache_read = n("cache_read_input_tokens");
            out.usage = Usage {
                input: input_tokens,
                cached: cache_read,
                cache_write: cache_creation,
                output: n("output_tokens"),
                thinking: 0,
            };
        }

        Ok(out)
    }

    /// Parses a model listing JSON payload from `GET /v1/models`.
    ///
    /// # Parameters
    /// - `v`: The JSON response payload returned by the Models endpoint.
    ///
    /// # Returns
    /// A vector of [`ModelInfo`] describing available models and standard aliases.
    ///
    /// # Errors
    /// Returns [`ProviderError::Parse`] if the payload cannot be processed.
    pub fn parse_models_list(v: &Value) -> Result<Vec<ModelInfo>, ProviderError> {
        let mut out = Vec::new();

        // Anthropic returns models in an array under the "data" key.
        if let Some(data) = v.get("data").and_then(|d| d.as_array()) {
            for m in data {
                let id = m.get("id").and_then(|i| i.as_str()).unwrap_or_default();
                if id.is_empty() {
                    continue;
                }

                let display_name = m
                    .get("display_name")
                    .and_then(|d| d.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| id.to_string());

                let description = m
                    .get("description")
                    .and_then(|d| d.as_str())
                    .map(String::from);

                out.push(ModelInfo {
                    id: id.to_string(),
                    display_name,
                    description,
                    provider: "anthropic".to_string(),
                    input_token_limit: None,
                });
            }
        }

        // Guarantee standard convenience aliases are selectable even if not listed directly.
        for &(alias_id, alias_name) in STANDARD_ALIASES {
            if !out.iter().any(|m| m.id == alias_id) {
                out.push(ModelInfo {
                    id: alias_id.to_string(),
                    display_name: alias_name.to_string(),
                    description: None,
                    provider: "anthropic".to_string(),
                    input_token_limit: None,
                });
            }
        }

        Ok(out)
    }
}

fn mark_last_cacheable_block(msg: &mut Value) -> bool {
    let Some(content) = msg.get_mut("content").and_then(|c| c.as_array_mut()) else {
        return false;
    };
    let Some(idx) = content.iter().rposition(|block| {
        block.get("type").and_then(|t| t.as_str()) != Some("text")
            || block
                .get("text")
                .and_then(|t| t.as_str())
                .is_some_and(|s| !s.is_empty())
    }) else {
        return false;
    };
    content[idx]["cache_control"] = json!({"type": "ephemeral"});
    true
}

struct PendingToolUse {
    id: String,
    name: String,
    input_json: String,
    initial_input: Option<Value>,
}

#[derive(Default)]
struct AnthropicStreamState {
    text: String,
    pending_tools: BTreeMap<usize, PendingToolUse>,
    input_tokens: u64,
    cache_creation_input_tokens: u64,
    cache_read_input_tokens: u64,
    output_tokens: u64,
    finish_reason: Option<String>,
    saw_message_stop: bool,
    non_sse_body: String,
}

impl AnthropicStreamState {
    fn apply_usage(&mut self, u: &Value) {
        if let Some(n) = u.get("input_tokens").and_then(Value::as_u64) {
            self.input_tokens = n;
        }
        if let Some(n) = u.get("cache_creation_input_tokens").and_then(Value::as_u64) {
            self.cache_creation_input_tokens = n;
        }
        if let Some(n) = u.get("cache_read_input_tokens").and_then(Value::as_u64) {
            self.cache_read_input_tokens = n;
        }
        if let Some(n) = u.get("output_tokens").and_then(Value::as_u64) {
            self.output_tokens = n;
        }
    }

    fn handle_event(
        &mut self,
        event_name: Option<&str>,
        data: &str,
        on_text: &mut dyn FnMut(&str),
        tracker: &mut StreamTimingTracker,
    ) -> Result<ControlFlow<()>, ProviderError> {
        if data.trim().is_empty() {
            if event_name == Some("error") {
                return Err(ProviderError::Api {
                    status: 500,
                    body: "error event with empty data".to_string(),
                });
            }
            if event_name == Some("message_stop") {
                self.saw_message_stop = true;
                return Ok(ControlFlow::Break(()));
            }
            return Ok(ControlFlow::Continue(()));
        }

        let v: Value = match serde_json::from_str(data) {
            Ok(v) => v,
            Err(e) => {
                if event_name == Some("error") {
                    return Err(ProviderError::Api {
                        status: 500,
                        body: data.to_string(),
                    });
                }
                return Err(ProviderError::Parse(format!(
                    "failed to parse Anthropic SSE data: {e}"
                )));
            }
        };

        let event_type = v.get("type").and_then(Value::as_str).or(event_name);

        if event_name == Some("error")
            || event_type == Some("error")
            || v.get("error").is_some_and(|e| !e.is_null())
        {
            return Err(ProviderError::Api {
                status: anthropic_error_status(&v),
                body: data.to_string(),
            });
        }

        match event_type {
            Some("message_start") => {
                if let Some(msg) = v.get("message") {
                    if let Some(u) = msg.get("usage") {
                        self.apply_usage(u);
                    }
                    if let Some(sr) = msg.get("stop_reason").and_then(Value::as_str) {
                        self.finish_reason = Some(sr.to_string());
                    }
                }
            }
            Some("content_block_start") => {
                let idx = v
                    .get("index")
                    .and_then(Value::as_u64)
                    .and_then(|n| usize::try_from(n).ok())
                    .ok_or_else(|| {
                        ProviderError::Parse(
                            "Anthropic content_block_start missing index field".to_string(),
                        )
                    })?;
                if let Some(block) = v.get("content_block") {
                    match block.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            if let Some(text) = block.get("text").and_then(Value::as_str) {
                                if !text.is_empty() {
                                    tracker.record_output();
                                    self.text.push_str(text);
                                    on_text(text);
                                }
                            }
                        }
                        Some("tool_use") => {
                            let id = block
                                .get("id")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| {
                                    ProviderError::Parse(
                                        "Anthropic content_block_start tool_use missing id field"
                                            .to_string(),
                                    )
                                })?
                                .to_string();
                            let name = block
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                                .ok_or_else(|| {
                                    ProviderError::Parse(
                                        "Anthropic content_block_start tool_use missing name field"
                                            .to_string(),
                                    )
                                })?
                                .to_string();
                            let initial_input = block.get("input").cloned();
                            tracker.record_output();
                            self.pending_tools.insert(
                                idx,
                                PendingToolUse {
                                    id,
                                    name,
                                    input_json: String::new(),
                                    initial_input,
                                },
                            );
                        }
                        _ => {}
                    }
                }
            }
            Some("content_block_delta") => {
                let index = v.get("index").and_then(Value::as_u64).map(|n| n as usize);
                if let Some(delta) = v.get("delta") {
                    match delta.get("type").and_then(Value::as_str) {
                        Some("text_delta") => {
                            if let Some(chunk) = delta.get("text").and_then(Value::as_str) {
                                if !chunk.is_empty() {
                                    tracker.record_output();
                                    self.text.push_str(chunk);
                                    on_text(chunk);
                                }
                            }
                        }
                        Some("input_json_delta") => {
                            if let Some(partial) = delta.get("partial_json").and_then(Value::as_str)
                            {
                                let Some(idx) = index else {
                                    return Err(ProviderError::Parse(
                                        "input_json_delta missing content block index".to_string(),
                                    ));
                                };
                                let Some(tool) = self.pending_tools.get_mut(&idx) else {
                                    return Err(ProviderError::Parse(format!(
                                        "input_json_delta for unknown content block index {idx}"
                                    )));
                                };
                                tracker.record_output();
                                tool.input_json.push_str(partial);
                            }
                        }
                        Some("thinking_delta") | Some("signature_delta") => {}
                        _ => {}
                    }
                }
            }
            Some("content_block_stop") | Some("ping") => {}
            Some("message_delta") => {
                if let Some(delta) = v.get("delta") {
                    if let Some(sr) = delta.get("stop_reason").and_then(Value::as_str) {
                        self.finish_reason = Some(sr.to_string());
                    }
                }
                if let Some(u) = v.get("usage") {
                    self.apply_usage(u);
                }
            }
            Some("message_stop") => {
                self.saw_message_stop = true;
                return Ok(ControlFlow::Break(()));
            }
            _ => {}
        }

        Ok(ControlFlow::Continue(()))
    }

    fn finish(self) -> Result<Response, ProviderError> {
        if !self.saw_message_stop {
            if !self.non_sse_body.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&self.non_sse_body) {
                    if v.get("type").and_then(Value::as_str) == Some("error")
                        || v.get("error").is_some_and(|e| !e.is_null())
                    {
                        return Err(ProviderError::Api {
                            status: anthropic_error_status(&v),
                            body: self.non_sse_body,
                        });
                    }
                }
            }
            return Err(ProviderError::Parse(
                "incomplete Anthropic SSE stream: missing message_stop".to_string(),
            ));
        }

        let mut tool_calls = Vec::with_capacity(self.pending_tools.len());
        for (_, tool) in self.pending_tools {
            let arguments = if !tool.input_json.trim().is_empty() {
                serde_json::from_str(&tool.input_json).map_err(|e| {
                    ProviderError::Parse(format!(
                        "invalid tool_use input JSON for '{}': {e}",
                        tool.name
                    ))
                })?
            } else {
                tool.initial_input.unwrap_or_else(|| json!({}))
            };
            tool_calls.push(ToolCall {
                id: tool.id,
                name: tool.name,
                arguments,
                signature: None,
            });
        }

        Ok(Response {
            text: self.text,
            tool_calls,
            usage: Usage {
                input: self.input_tokens,
                cached: self.cache_read_input_tokens,
                cache_write: self.cache_creation_input_tokens,
                output: self.output_tokens,
                thinking: 0,
            },
            finish_reason: self.finish_reason,
        })
    }
}

fn anthropic_error_status(v: &Value) -> u16 {
    let err_type = v
        .get("error")
        .and_then(|e| e.get("type"))
        .and_then(Value::as_str);
    match err_type {
        Some("invalid_request_error") => 400,
        Some("authentication_error") => 401,
        Some("permission_error") => 403,
        Some("not_found_error") => 404,
        Some("request_too_large") => 413,
        Some("rate_limit_error") => 429,
        Some("overloaded_error") => 503,
        _ => 500,
    }
}

fn error_body_read_error(
    status: u16,
    e: std::io::Error,
    req_timeout: Option<Duration>,
    started: Instant,
) -> ProviderError {
    let msg = e.to_string();
    let is_timeout = matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) || msg.to_ascii_lowercase().contains("timed out")
        || req_timeout.is_some_and(|t| started.elapsed() >= t);
    let err = if is_timeout {
        ProviderError::Transport(format!(
            "timed out reading HTTP {status} error response body: {msg}"
        ))
    } else {
        ProviderError::Transport(format!(
            "failed to read HTTP {status} error response body: {msg}"
        ))
    };
    crate::with_request_timeout_message(err, req_timeout, started)
}

fn stream_io_error(
    e: std::io::Error,
    req_timeout: Option<Duration>,
    started: Instant,
) -> ProviderError {
    let msg = e.to_string();
    let is_timeout = matches!(
        e.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    ) || msg.to_ascii_lowercase().contains("timed out")
        || req_timeout.is_some_and(|t| started.elapsed() >= t);
    let err = if is_timeout {
        ProviderError::Transport(format!("timed out: {msg}"))
    } else {
        ProviderError::Transport(format!("stream read error: {msg}"))
    };
    crate::with_request_timeout_message(err, req_timeout, started)
}

fn parse_anthropic_sse_reader<R: BufRead>(
    mut reader: R,
    on_text: &mut dyn FnMut(&str),
    deadline: Option<Instant>,
    req_timeout: Option<Duration>,
    started: Instant,
    cap: Duration,
    tracker: &mut StreamTimingTracker,
) -> Result<Response, ProviderError> {
    let mut state = AnthropicStreamState::default();
    let mut event_name: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();
    let mut line = String::new();

    loop {
        if deadline.is_some_and(|d| Instant::now() >= d) {
            return Err(crate::with_request_timeout_message(
                ProviderError::Transport(format!("timed out: stream exceeded {cap:?}")),
                req_timeout,
                started,
            ));
        }

        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| stream_io_error(e, req_timeout, started))?;

        if n == 0 {
            if !data_lines.is_empty() || event_name.is_some() {
                let data = data_lines.join("\n");
                let _ = state.handle_event(event_name.as_deref(), &data, on_text, tracker)?;
            }
            break;
        }

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_lines.is_empty() || event_name.is_some() {
                let data = data_lines.join("\n");
                let ev = event_name.take();
                data_lines.clear();
                if matches!(
                    state.handle_event(ev.as_deref(), &data, on_text, tracker)?,
                    ControlFlow::Break(())
                ) {
                    break;
                }
            }
            continue;
        }

        if trimmed.starts_with(':') || trimmed.starts_with("id:") || trimmed.starts_with("retry:") {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("event:") {
            event_name = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("data:") {
            tracker.record_data();
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            data_lines.push(payload.to_string());
        } else if state.non_sse_body.len() < 4096 {
            state.non_sse_body.push_str(trimmed);
            state.non_sse_body.push('\n');
        }
    }

    state.finish()
}

impl Provider for Anthropic {
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/messages", self.api_root);
        let agent = crate::http_client();
        let started = Instant::now();
        let resp = crate::apply_request_timeout(
            agent
                .post(&url)
                .set("x-api-key", &self.api_key)
                .set("anthropic-version", ANTHROPIC_VERSION)
                .set("content-type", "application/json"),
            req.timeout,
        )
        .send_json(self.body(req));

        match resp {
            Ok(r) => {
                let v: Value = r
                    .into_json()
                    .map_err(|e| crate::body_read_error(e, req.timeout, started))?;
                Self::parse(&v)
            }
            Err(ureq::Error::Status(status, r)) => Err(crate::api_error_from_response(status, r)),
            Err(e) => Err(crate::with_request_timeout_message(
                ProviderError::Transport(e.to_string()),
                req.timeout,
                started,
            )),
        }
    }

    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/messages", self.api_root);
        let idle = self
            .idle_timeout
            .unwrap_or_else(|| Duration::from_secs(crate::model_idle_timeout_secs()));
        let stream_cap = self
            .stream_cap
            .unwrap_or_else(|| Duration::from_secs(crate::model_stream_cap_secs()));
        let agent = match self.idle_timeout {
            Some(custom_idle) => crate::build_streaming_http_client(custom_idle),
            None => crate::streaming_http_client().clone(),
        };
        let started = Instant::now();
        let mut tracker = StreamTimingTracker::new(started);
        let cap = req.timeout.map_or(stream_cap, |t| stream_cap.min(t));
        let deadline = started.checked_add(cap);

        let req_builder = crate::apply_streaming_timeout(
            agent
                .post(&url)
                .set("x-api-key", &self.api_key)
                .set("anthropic-version", ANTHROPIC_VERSION)
                .set("content-type", "application/json")
                .set("accept", "text/event-stream"),
            cap,
            idle,
        );

        let resp = req_builder.send_json(self.streaming_body(req));

        let result = match resp {
            Ok(r) => {
                let content_type = r.content_type().to_ascii_lowercase();
                if content_type == "application/json" || content_type.ends_with("+json") {
                    match r
                        .into_json::<Value>()
                        .map_err(|e| crate::body_read_error(e, req.timeout, started))
                    {
                        Ok(v) => {
                            tracker.record_data();
                            if v.get("type").and_then(Value::as_str) == Some("error")
                                || v.get("error").is_some_and(|e| !e.is_null())
                            {
                                Err(ProviderError::Api {
                                    status: anthropic_error_status(&v),
                                    body: v.to_string(),
                                })
                            } else {
                                match Self::parse(&v) {
                                    Ok(parsed) => {
                                        if !parsed.text.is_empty() || !parsed.tool_calls.is_empty()
                                        {
                                            tracker.record_output();
                                        }
                                        if !parsed.text.is_empty() {
                                            on_text(&parsed.text);
                                        }
                                        Ok(parsed)
                                    }
                                    Err(e) => Err(e),
                                }
                            }
                        }
                        Err(e) => Err(e),
                    }
                } else {
                    let reader = std::io::BufReader::new(r.into_reader());
                    parse_anthropic_sse_reader(
                        reader,
                        on_text,
                        deadline,
                        req.timeout,
                        started,
                        cap,
                        &mut tracker,
                    )
                }
            }
            Err(ureq::Error::Status(status, r)) => {
                let retry_after = crate::extract_retry_after(&r);
                match r
                    .into_string()
                    .map_err(|e| error_body_read_error(status, e, req.timeout, started))
                {
                    Ok(body) => Err(crate::api_error_with_retry_after(status, body, retry_after)),
                    Err(e) => Err(e),
                }
            }
            Err(e) => Err(crate::with_request_timeout_message(
                ProviderError::Transport(e.to_string()),
                req.timeout,
                started,
            )),
        };

        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = Some(tracker.finish());
        result
    }

    fn last_stream_timing(&self) -> Option<StreamTiming> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn model_id(&self) -> String {
        format!("anthropic/{}", self.model)
    }

    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models_with_timeout(crate::DISCOVERY_TIMEOUT)
    }

    fn list_models_with_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/models", self.api_root);
        let agent = crate::http_client();
        let resp = agent
            .get(&url)
            .timeout(timeout)
            .set("x-api-key", &self.api_key)
            .set("anthropic-version", ANTHROPIC_VERSION)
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

    fn clone_handle(&self) -> Option<std::sync::Arc<dyn Provider + Send + Sync>> {
        Some(std::sync::Arc::new(self.clone()))
    }
}
