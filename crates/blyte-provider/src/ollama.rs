//! Ollama Cloud and custom endpoint provider adapter (`POST /chat` and `GET /tags`).
//!
//! # Protocol and Wire Format
//!
//! Ollama provides OpenAI-compatible chat endpoints with streaming, tool-calling, and model tag inspection.
//! This adapter supports both Ollama Cloud (`https://ollama.com/api`) with Bearer token authentication and
//! custom local/remote `$OLLAMA_HOST` endpoints:
//! - An assistant turn issues tool calls via `{"role": "assistant", "tool_calls": [{"id": "...", "type": "function", "function": {"name": "...", "arguments": {...}}}]}`.
//! - A tool response is sent via `{"role": "tool", "content": "..."}`.
//! - The system prompt is passed as an initial message with `{"role": "system", "content": "..."}` within the messages array.
//! - Model discovery is performed via `GET /api/tags` parsing the `models` array and details.
//! - Thinking is off unless the model name ends in `+think`.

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
const DEFAULT_MODEL: &str = "qwen2.5-coder:32b";

/// Default base URL for Ollama Cloud API.
const DEFAULT_API_ROOT: &str = "https://ollama.com/api";

/// Normalizes the API root URL so that trailing slashes are removed and the `/api` prefix
/// is consistently present (e.g. `http://localhost:11434` -> `http://localhost:11434/api`).
fn normalize_api_root(raw: &str) -> String {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.ends_with("/api") {
        trimmed.to_string()
    } else {
        format!("{trimmed}/api")
    }
}

/// Strips optional `ollama/` namespace prefix and `+think` suffix from the model name,
/// returning the cleaned wire model identifier and whether thinking was requested.
fn parse_model(raw: &str) -> (String, bool) {
    let stripped = raw.strip_prefix("ollama/").unwrap_or(raw);
    if let Some(base) = stripped.strip_suffix("+think") {
        (base.to_string(), true)
    } else {
        (stripped.to_string(), false)
    }
}

/// Ollama Cloud and local/remote endpoint provider adapter.
pub struct Ollama {
    api_key: Option<String>,
    api_root: String,
    model: String,
    think: bool,
    idle_timeout: Option<Duration>,
    stream_cap: Option<Duration>,
    last_timing: Mutex<Option<StreamTiming>>,
}

impl Clone for Ollama {
    fn clone(&self) -> Self {
        Self {
            api_key: self.api_key.clone(),
            api_root: self.api_root.clone(),
            model: self.model.clone(),
            think: self.think,
            idle_timeout: self.idle_timeout,
            stream_cap: self.stream_cap,
            last_timing: Mutex::new(None),
        }
    }
}

impl Ollama {
    /// Constructs an Ollama provider instance from environment variables, falling back to defaults.
    ///
    /// Reads `OLLAMA_API_KEY` (optional), `OLLAMA_HOST` (optional, defaults to `https://ollama.com/api`),
    /// and `BLYTE_MODEL` (optional, defaults to `qwen2.5-coder:32b`). Never fails: when neither
    /// `OLLAMA_API_KEY` nor `OLLAMA_HOST` is set, an unauthenticated instance with default API root is created.
    ///
    /// # Returns
    /// An initialized [`Ollama`] instance.
    pub fn from_env_or_default() -> Self {
        let api_key = std::env::var("OLLAMA_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty());

        let host = std::env::var("OLLAMA_HOST")
            .ok()
            .filter(|h| !h.trim().is_empty());

        Self::from_parts(api_key, host)
    }

    /// Constructs an Ollama provider instance from environment variables.
    ///
    /// Reads `OLLAMA_API_KEY` (optional for local hosts, required for Ollama Cloud),
    /// `OLLAMA_HOST` (optional, defaults to `https://ollama.com/api`), and `BLYTE_MODEL`
    /// (optional, defaults to `qwen2.5-coder:32b`).
    ///
    /// # Returns
    /// An initialized [`Ollama`] instance on success.
    ///
    /// # Errors
    /// Returns [`ProviderError::MissingKey`] if neither `OLLAMA_API_KEY` nor `OLLAMA_HOST` is set.
    pub fn from_env() -> Result<Self, ProviderError> {
        // Read optional API key, treating whitespace-only values as unset.
        let api_key = std::env::var("OLLAMA_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty());

        // Read optional custom host root, stripping trailing slashes for clean path joining.
        let host = std::env::var("OLLAMA_HOST")
            .ok()
            .filter(|h| !h.trim().is_empty());

        // Require at least one configuration vector so callers receive clear diagnostics.
        if api_key.is_none() && host.is_none() {
            return Err(ProviderError::MissingKey("OLLAMA_API_KEY"));
        }

        Ok(Self::from_parts(api_key, host))
    }

    fn from_parts(api_key: Option<String>, host: Option<String>) -> Self {
        // Default to Ollama Cloud API root when no host override is specified.
        let api_root = host
            .map(|h| normalize_api_root(&h))
            .unwrap_or_else(|| DEFAULT_API_ROOT.to_string());

        // Strip any provider prefix to keep wire requests clean while accepting uniform IDs.
        let raw_model = std::env::var("BLYTE_MODEL").unwrap_or_else(|_| DEFAULT_MODEL.to_string());
        let (model, think) = parse_model(&raw_model);

        Self {
            api_key,
            api_root,
            model,
            think,
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        }
    }

    /// Sets the model identifier to use for completion requests.
    ///
    /// # Parameters
    /// - `model`: A model identifier string or tag name.
    ///
    /// # Returns
    /// The updated [`Ollama`] instance.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let (model, think) = parse_model(&model.into());
        self.model = model;
        self.think = think;
        self
    }

    /// Sets the API root URL for Ollama requests.
    ///
    /// Ensures trailing slashes are stripped and standard `/api` suffix is present
    /// (e.g. `http://localhost:11434` -> `http://localhost:11434/api`).
    ///
    /// # Parameters
    /// - `api_root`: Base URL string (e.g. `https://ollama.com/api` or `http://localhost:11434`).
    ///
    /// # Returns
    /// The updated [`Ollama`] instance.
    pub fn with_api_root(mut self, api_root: impl Into<String>) -> Self {
        self.api_root = normalize_api_root(&api_root.into());
        self
    }

    /// Sets or overrides the API key for Bearer authentication.
    ///
    /// # Parameters
    /// - `key`: API token string.
    ///
    /// # Returns
    /// The updated [`Ollama`] instance.
    pub fn with_api_key(mut self, key: impl Into<String>) -> Self {
        self.api_key = Some(key.into());
        self
    }

    #[doc(hidden)]
    pub fn with_stream_timeouts(mut self, idle: Duration, cap: Duration) -> Self {
        self.idle_timeout = Some(idle);
        self.stream_cap = Some(cap);
        self
    }

    /// Returns the configured API root base URL.
    pub fn api_root(&self) -> &str {
        &self.api_root
    }

    /// Returns the configured API key if one was provided.
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    /// Serializes a normalised [`Request`] into Ollama's `POST /chat` JSON body.
    ///
    /// # Parameters
    /// - `req`: The generic turn request containing conversation messages, system prompt, and tools.
    ///
    /// # Returns
    /// A [`Value`] JSON object adhering to Ollama's chat completion schema.
    pub fn body(&self, req: &Request) -> Value {
        let mut messages: Vec<Value> = Vec::new();

        // System prompt is passed as the first message with role "system" when non-empty.
        if !req.system.trim().is_empty() {
            messages.push(json!({
                "role": "system",
                "content": req.system,
            }));
        }

        let mut iter = req.messages.iter().peekable();
        while let Some(m) = iter.next() {
            match m {
                Message::User(text) => {
                    messages.push(json!({
                        "role": "user",
                        "content": text,
                    }));
                }
                Message::UserParts(parts) => {
                    let content = parts
                        .iter()
                        .filter_map(|p| match p {
                            UserPart::Text(t) => Some(t.as_str()),
                            UserPart::Image { .. } => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    let images: Vec<&str> = parts
                        .iter()
                        .filter_map(|p| match p {
                            UserPart::Image { data, .. } => Some(data.as_ref()),
                            UserPart::Text(_) => None,
                        })
                        .collect();
                    let mut entry = json!({
                        "role": "user",
                        "content": content,
                    });
                    if !images.is_empty() {
                        entry["images"] = json!(images);
                    }
                    messages.push(entry);
                }
                Message::Assistant(text) => {
                    let mut tool_calls = Vec::new();
                    while let Some(Message::ToolCall { .. }) = iter.peek() {
                        if let Some(Message::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        }) = iter.next()
                        {
                            tool_calls.push(ollama_tool_call_json(id, name, arguments));
                        }
                    }

                    if tool_calls.is_empty() {
                        messages.push(json!({
                            "role": "assistant",
                            "content": text,
                        }));
                    } else {
                        messages.push(json!({
                            "role": "assistant",
                            "content": text,
                            "tool_calls": tool_calls,
                        }));
                    }
                }
                Message::ToolCall {
                    id,
                    name,
                    arguments,
                    ..
                } => {
                    let mut tool_calls = vec![ollama_tool_call_json(id, name, arguments)];
                    while let Some(Message::ToolCall { .. }) = iter.peek() {
                        if let Some(Message::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        }) = iter.next()
                        {
                            tool_calls.push(ollama_tool_call_json(id, name, arguments));
                        }
                    }
                    messages.push(json!({
                        "role": "assistant",
                        "content": "",
                        "tool_calls": tool_calls,
                    }));
                }
                Message::ToolResult {
                    id,
                    content,
                    images,
                    ..
                } => {
                    let mut entry = json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": content,
                    });
                    if !images.is_empty() {
                        let imgs: Vec<&str> = images.iter().map(|img| img.data.as_ref()).collect();
                        entry["images"] = json!(imgs);
                    }
                    messages.push(entry);
                }
            }
        }

        let mut body = json!({
            "model": self.model,
            "stream": false,
            "think": self.think,
            "messages": messages,
        });

        if let Some(max_tokens) = req.max_output_tokens {
            body["options"] = json!({
                "num_predict": max_tokens,
            });
        }

        if !req.tools.is_empty() {
            let tools_json: Vec<Value> = req
                .tools
                .iter()
                .map(|t| {
                    json!({
                        "type": "function",
                        "function": {
                            "name": t.name,
                            "description": t.description,
                            "parameters": t.parameters,
                        }
                    })
                })
                .collect();
            body["tools"] = json!(tools_json);
        }

        body
    }

    /// Serializes a normalised [`Request`] into Ollama's streaming `POST /chat` JSON body.
    pub fn streaming_body(&self, req: &Request) -> Value {
        let mut body = self.body(req);
        body["stream"] = json!(true);
        body
    }

    /// Parses an Ollama NDJSON stream from a buffered reader, invoking `on_text` on each content delta.
    pub fn parse_ndjson_reader<R: BufRead>(
        reader: R,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        let started = Instant::now();
        let mut tracker = StreamTimingTracker::new(started);
        parse_ollama_ndjson_reader(
            reader,
            on_text,
            None,
            None,
            started,
            Duration::ZERO,
            &mut tracker,
        )
    }

    /// Parses an Ollama `POST /chat` response JSON payload into a normalised [`Response`].
    ///
    /// # Parameters
    /// - `v`: The JSON response payload returned by the chat completion endpoint.
    ///
    /// # Returns
    /// A normalised [`Response`] containing text output, tool invocations, and token usage.
    ///
    /// # Errors
    /// Returns [`ProviderError::Parse`] if the payload reports an error or lacks a valid `message` object.
    pub fn parse(v: &Value) -> Result<Response, ProviderError> {
        // Intercept provider error messages in the body and fail fast.
        if let Some(err) = v.get("error") {
            if !err.is_null() {
                let msg = if let Some(s) = err.as_str() {
                    s.to_string()
                } else if let Some(s) = err.get("message").and_then(|m| m.as_str()) {
                    s.to_string()
                } else {
                    err.to_string()
                };
                return Err(ProviderError::Parse(msg));
            }
        }

        // Ensure the assistant message object is present in the response.
        let message = v
            .get("message")
            .and_then(|m| m.as_object())
            .ok_or_else(|| ProviderError::Parse(format!("no message object in response: {v}")))?;

        // Extract primary textual output if available.
        let text = message
            .get("content")
            .and_then(|c| c.as_str())
            .unwrap_or_default()
            .to_string();

        // Parse tool calls from message.tool_calls array.
        let mut tool_calls = Vec::new();
        if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
            for (i, call) in calls.iter().enumerate() {
                let function = call.get("function");
                let name = function
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or_default()
                    .to_string();

                // Ollama tool call arguments can arrive as pre-parsed JSON objects or serialized strings.
                let arguments = match function.and_then(|f| f.get("arguments")) {
                    Some(Value::Object(map)) => Value::Object(map.clone()),
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                    _ => json!({}),
                };

                // Fall back to synthetic call ID if the provider did not supply one.
                let id = call
                    .get("id")
                    .and_then(|id_val| id_val.as_str())
                    .map(String::from)
                    .unwrap_or_else(|| format!("call_{i}"));

                tool_calls.push(ToolCall {
                    id,
                    name,
                    arguments,
                    signature: None,
                });
            }
        }

        // Finish reason is extracted from done_reason if present.
        let finish_reason = v
            .get("done_reason")
            .and_then(|r| r.as_str())
            .map(String::from);

        let usage = Usage {
            input: v
                .get("prompt_eval_count")
                .and_then(|x| x.as_u64())
                .unwrap_or(0),
            cached: 0,
            cache_write: 0,
            output: v.get("eval_count").and_then(|x| x.as_u64()).unwrap_or(0),
            thinking: 0,
        };

        Ok(Response {
            text,
            tool_calls,
            usage,
            finish_reason,
        })
    }

    /// Parses a model listing JSON payload from `GET /tags`.
    ///
    /// # Parameters
    /// - `v`: The JSON response payload returned by the tags endpoint.
    ///
    /// # Returns
    /// A vector of [`ModelInfo`] describing available models and their quantization/parameter details.
    ///
    /// # Errors
    /// Returns [`ProviderError::Parse`] if the payload cannot be parsed.
    pub fn parse_models_list(v: &Value) -> Result<Vec<ModelInfo>, ProviderError> {
        let mut out = Vec::new();

        // Ollama returns models in an array under the "models" key.
        if let Some(models) = v.get("models").and_then(|m| m.as_array()) {
            for m in models {
                let name = m.get("name").and_then(|n| n.as_str()).unwrap_or_default();
                if name.is_empty() {
                    continue;
                }

                // Format model details (parameter size and quantization level) into a concise description.
                let description = m.get("details").and_then(|d| {
                    let param_size = d.get("parameter_size").and_then(|s| s.as_str());
                    let quant = d.get("quantization_level").and_then(|q| q.as_str());
                    match (param_size, quant) {
                        (Some(p), Some(q)) => Some(format!("{p}, {q}")),
                        (Some(p), None) => Some(p.to_string()),
                        (None, Some(q)) => Some(q.to_string()),
                        (None, None) => None,
                    }
                });

                out.push(ModelInfo {
                    id: name.to_string(),
                    display_name: name.to_string(),
                    description,
                    provider: "ollama".to_string(),
                    input_token_limit: None,
                });
            }
        }

        Ok(out)
    }
}

fn ollama_tool_call_json(id: &str, name: &str, arguments: &Value) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {
            "name": name,
            "arguments": arguments,
        }
    })
}

fn extract_ollama_error(v: &Value) -> Option<String> {
    let err = v.get("error")?;
    if err.is_null() {
        return None;
    }
    Some(if let Some(s) = err.as_str() {
        s.to_string()
    } else if let Some(s) = err.get("message").and_then(|m| m.as_str()) {
        s.to_string()
    } else {
        err.to_string()
    })
}

fn parse_ollama_tool_calls(
    message: &serde_json::Map<String, Value>,
    tool_calls: &mut Vec<ToolCall>,
) -> Result<(), ProviderError> {
    if let Some(calls) = message.get("tool_calls").and_then(|c| c.as_array()) {
        for call in calls {
            let function = call.get("function");
            let name = function
                .and_then(|f| f.get("name"))
                .and_then(|n| n.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| {
                    ProviderError::Parse(format!(
                        "Ollama tool call missing string function.name: {call}"
                    ))
                })?
                .to_string();

            let arguments = match function.and_then(|f| f.get("arguments")) {
                Some(Value::Object(map)) => Value::Object(map.clone()),
                Some(Value::String(s)) => serde_json::from_str(s).map_err(|e| {
                    ProviderError::Parse(format!(
                        "invalid Ollama tool call arguments JSON for '{name}': {e}"
                    ))
                })?,
                _ => json!({}),
            };

            let id = call
                .get("id")
                .and_then(|id_val| id_val.as_str())
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| format!("call_{}", tool_calls.len()));

            tool_calls.push(ToolCall {
                id,
                name,
                arguments,
                signature: None,
            });
        }
    }
    Ok(())
}

#[derive(Default)]
struct OllamaStreamState {
    text: String,
    tool_calls: Vec<ToolCall>,
    usage: Usage,
    finish_reason: Option<String>,
    saw_done: bool,
}

impl OllamaStreamState {
    fn handle_chunk(
        &mut self,
        line: &str,
        on_text: &mut dyn FnMut(&str),
        tracker: &mut StreamTimingTracker,
    ) -> Result<ControlFlow<()>, ProviderError> {
        let v: Value = serde_json::from_str(line).map_err(|e| {
            ProviderError::Parse(format!("failed to parse Ollama NDJSON chunk: {e}"))
        })?;

        if let Some(msg) = extract_ollama_error(&v) {
            return Err(ProviderError::Parse(msg));
        }

        if let Some(message) = v.get("message").and_then(Value::as_object) {
            if let Some(content) = message
                .get("content")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            {
                tracker.record_output();
                self.text.push_str(content);
                on_text(content);
            }
            let prev_tools = self.tool_calls.len();
            parse_ollama_tool_calls(message, &mut self.tool_calls)?;
            if self.tool_calls.len() > prev_tools {
                tracker.record_output();
            }
        }

        if let Some(n) = v.get("prompt_eval_count").and_then(Value::as_u64) {
            self.usage.input = n;
        }
        if let Some(n) = v.get("eval_count").and_then(Value::as_u64) {
            self.usage.output = n;
        }
        if let Some(reason) = v
            .get("done_reason")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.finish_reason = Some(reason.to_string());
        }

        if v.get("done").and_then(Value::as_bool) == Some(true) {
            self.saw_done = true;
            return Ok(ControlFlow::Break(()));
        }

        Ok(ControlFlow::Continue(()))
    }

    fn finish(self) -> Result<Response, ProviderError> {
        if !self.saw_done {
            return Err(ProviderError::Parse(
                "incomplete Ollama NDJSON stream: missing done=true".to_string(),
            ));
        }
        Ok(Response {
            text: self.text,
            tool_calls: self.tool_calls,
            usage: self.usage,
            finish_reason: self.finish_reason,
        })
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

fn parse_ollama_ndjson_reader<R: BufRead>(
    mut reader: R,
    on_text: &mut dyn FnMut(&str),
    deadline: Option<Instant>,
    req_timeout: Option<Duration>,
    started: Instant,
    cap: Duration,
    tracker: &mut StreamTimingTracker,
) -> Result<Response, ProviderError> {
    let mut state = OllamaStreamState::default();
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
            break;
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        tracker.record_data();
        if matches!(
            state.handle_chunk(trimmed, on_text, tracker)?,
            ControlFlow::Break(())
        ) {
            break;
        }
    }

    state.finish()
}

impl Provider for Ollama {
    /// Executes a synchronous completion request to Ollama's `POST /chat` endpoint.
    ///
    /// Attaches Bearer authentication header when `api_key` is present.
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/chat", self.api_root);
        let agent = crate::http_client();
        let started = Instant::now();
        let mut req_builder = crate::apply_request_timeout(
            agent.post(&url).set("content-type", "application/json"),
            req.timeout,
        );

        if let Some(ref key) = self.api_key {
            req_builder = req_builder.set("Authorization", &format!("Bearer {key}"));
        }

        let resp = req_builder.send_json(self.body(req));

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

    /// Executes a live NDJSON streaming completion request to Ollama's `POST /chat` endpoint.
    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/chat", self.api_root);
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

        let mut req_builder = crate::apply_streaming_timeout(
            agent
                .post(&url)
                .set("content-type", "application/json")
                .set("accept", "application/x-ndjson"),
            cap,
            idle,
        );
        if let Some(ref key) = self.api_key {
            req_builder = req_builder.set("Authorization", &format!("Bearer {key}"));
        }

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
                            match Self::parse(&v) {
                                Ok(parsed) => {
                                    if !parsed.text.is_empty() || !parsed.tool_calls.is_empty() {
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
                        Err(e) => Err(e),
                    }
                } else {
                    let reader = std::io::BufReader::new(r.into_reader());
                    parse_ollama_ndjson_reader(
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

    /// Returns the provider telemetry identifier (e.g. `ollama/qwen2.5-coder:32b`).
    fn model_id(&self) -> String {
        format!("ollama/{}", self.model)
    }

    /// Discovers available models by querying `GET /tags`.
    ///
    /// Attaches Bearer authentication header when `api_key` is present.
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models_with_timeout(crate::DISCOVERY_TIMEOUT)
    }

    fn list_models_with_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/tags", self.api_root);
        let agent = crate::http_client();
        let mut req_builder = agent.get(&url).timeout(timeout);

        if let Some(ref key) = self.api_key {
            req_builder = req_builder.set("Authorization", &format!("Bearer {key}"));
        }

        let resp = req_builder.call();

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
