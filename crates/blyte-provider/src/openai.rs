//! OpenAI-compatible Chat Completions adapter (`openai/` and `openrouter/`).
//!
//! # Protocol and Wire Format
//!
//! OpenAI and compatible gateways (e.g. OpenRouter, Groq, vLLM, LM Studio) implement
//! the Chat Completions wire format (`POST /chat/completions` and `GET /models`):
//! - The system prompt is passed as the first message with `{"role": "system", "content": "..."}`.
//! - User and assistant messages use `role: "user"` and `role: "assistant"`.
//! - Consecutive tool invocations within a turn are merged into a single assistant message
//!   with `content: null` and an array of `tool_calls`.
//! - Tool results are passed with `{"role": "tool", "tool_call_id": "...", "content": "..."}`.
//! - Tool specifications are declared under `tools` with `type: "function"`.
//! - Output token limit is passed via `max_completion_tokens`.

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

/// OpenAI-compatible provider adapter.
#[derive(Debug)]
pub struct OpenAi {
    prefix: String,
    api_key: Option<String>,
    base_url: String,
    model: String,
    idle_timeout: Option<Duration>,
    stream_cap: Option<Duration>,
    last_timing: Mutex<Option<StreamTiming>>,
}

impl Clone for OpenAi {
    fn clone(&self) -> Self {
        Self {
            prefix: self.prefix.clone(),
            api_key: self.api_key.clone(),
            base_url: self.base_url.clone(),
            model: self.model.clone(),
            idle_timeout: self.idle_timeout,
            stream_cap: self.stream_cap,
            last_timing: Mutex::new(None),
        }
    }
}

impl OpenAi {
    /// Constructs an OpenAI provider instance with an explicit API key and default model/base URL.
    pub fn new(api_key: impl Into<String>) -> Self {
        Self {
            prefix: "openai".to_string(),
            api_key: Some(api_key.into()),
            base_url: "https://api.openai.com/v1".to_string(),
            model: "gpt-5.5".to_string(),
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        }
    }

    /// Constructs an OpenAI provider instance from environment variables.
    ///
    /// Reads `OPENAI_API_KEY` (optional if `OPENAI_BASE_URL` is set), `OPENAI_BASE_URL`
    /// (optional, defaults to `https://api.openai.com/v1`, trailing slashes trimmed),
    /// and `BLYTE_MODEL` (optional, defaults to `gpt-5.5` with any `openai/` prefix stripped).
    ///
    /// # Errors
    /// Returns [`ProviderError::MissingKey`] with `"OPENAI_API_KEY"` if neither
    /// `OPENAI_API_KEY` nor `OPENAI_BASE_URL` is configured.
    pub fn openai_from_env() -> Result<Self, ProviderError> {
        let api_key = std::env::var("OPENAI_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty());
        let base_url = std::env::var("OPENAI_BASE_URL")
            .ok()
            .filter(|u| !u.trim().is_empty());

        if api_key.is_none() && base_url.is_none() {
            return Err(ProviderError::MissingKey("OPENAI_API_KEY"));
        }

        let base_url = base_url
            .unwrap_or_else(|| "https://api.openai.com/v1".to_string())
            .trim_end_matches('/')
            .to_string();

        let raw_model = std::env::var("BLYTE_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "gpt-5.5".to_string());
        let model = raw_model
            .strip_prefix("openai/")
            .unwrap_or(&raw_model)
            .to_string();

        Ok(Self {
            prefix: "openai".to_string(),
            api_key,
            base_url,
            model,
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        })
    }

    /// Constructs an OpenRouter provider instance from environment variables.
    ///
    /// Reads `OPENROUTER_API_KEY` (required) and connects to `https://openrouter.ai/api/v1`.
    /// Reads `BLYTE_MODEL` (optional, defaults to `openai/gpt-5.5` with any `openrouter/` prefix stripped).
    ///
    /// # Errors
    /// Returns [`ProviderError::MissingKey`] with `"OPENROUTER_API_KEY"` if the key is not set.
    pub fn openrouter_from_env() -> Result<Self, ProviderError> {
        let api_key = std::env::var("OPENROUTER_API_KEY")
            .ok()
            .filter(|k| !k.trim().is_empty())
            .ok_or(ProviderError::MissingKey("OPENROUTER_API_KEY"))?;

        let base_url = "https://openrouter.ai/api/v1".to_string();

        let raw_model = std::env::var("BLYTE_MODEL")
            .ok()
            .filter(|m| !m.trim().is_empty())
            .unwrap_or_else(|| "openai/gpt-5.5".to_string());
        let model = raw_model
            .strip_prefix("openrouter/")
            .unwrap_or(&raw_model)
            .to_string();

        Ok(Self {
            prefix: "openrouter".to_string(),
            api_key: Some(api_key),
            base_url,
            model,
            idle_timeout: None,
            stream_cap: None,
            last_timing: Mutex::new(None),
        })
    }

    /// Sets the model identifier to use for requests.
    pub fn with_model(mut self, model: impl Into<String>) -> Self {
        let m = model.into();
        let prefix_slash = format!("{}/", self.prefix);
        self.model = m.strip_prefix(&prefix_slash).unwrap_or(&m).to_string();
        self
    }

    /// Sets or overrides the base URL, trimming any trailing slashes.
    pub fn with_base_url(mut self, base_url: impl Into<String>) -> Self {
        self.base_url = base_url.into().trim_end_matches('/').to_string();
        self
    }

    /// Sets or overrides the API key for Bearer authentication.
    pub fn with_api_key(mut self, api_key: impl Into<String>) -> Self {
        self.api_key = Some(api_key.into());
        self
    }

    #[doc(hidden)]
    pub fn with_stream_timeouts(mut self, idle: Duration, cap: Duration) -> Self {
        self.idle_timeout = Some(idle);
        self.stream_cap = Some(cap);
        self
    }

    /// Returns the configured API key if present.
    pub fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }

    fn uses_openrouter_anthropic_cache(&self) -> bool {
        if self.prefix != "openrouter" {
            return false;
        }
        let lower = self.model.to_ascii_lowercase();
        lower.starts_with("anthropic/") || lower.contains("claude")
    }

    /// Serializes a normalised [`Request`] into an OpenAI Chat Completions JSON body.
    pub fn body(&self, req: &Request) -> Value {
        let openrouter_anthropic_cache = self.uses_openrouter_anthropic_cache();
        let mut messages: Vec<Value> = Vec::new();
        let has_system = !req.system.trim().is_empty();

        if has_system {
            if openrouter_anthropic_cache {
                messages.push(json!({
                    "role": "system",
                    "content": [{
                        "type": "text",
                        "text": req.system,
                        "cache_control": {"type": "ephemeral"},
                    }],
                }));
            } else {
                messages.push(json!({
                    "role": "system",
                    "content": req.system,
                }));
            }
        }

        let mut iter = req.messages.iter().peekable();
        while let Some(msg) = iter.next() {
            match msg {
                Message::User(text) => {
                    messages.push(json!({
                        "role": "user",
                        "content": text,
                    }));
                }
                Message::UserParts(parts) => {
                    let content: Vec<Value> = parts
                        .iter()
                        .map(|part| match part {
                            UserPart::Text(text) => json!({
                                "type": "text",
                                "text": text,
                            }),
                            UserPart::Image { mime_type, data } => json!({
                                "type": "image_url",
                                "image_url": {
                                    "url": format!("data:{mime_type};base64,{data}"),
                                },
                            }),
                        })
                        .collect();
                    messages.push(json!({
                        "role": "user",
                        "content": content,
                    }));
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
                            tool_calls.push(openai_tool_call_json(id, name, arguments));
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
                    let mut tool_calls = vec![openai_tool_call_json(id, name, arguments)];

                    while let Some(Message::ToolCall { .. }) = iter.peek() {
                        if let Some(Message::ToolCall {
                            id,
                            name,
                            arguments,
                            ..
                        }) = iter.next()
                        {
                            tool_calls.push(openai_tool_call_json(id, name, arguments));
                        }
                    }

                    messages.push(json!({
                        "role": "assistant",
                        "content": Value::Null,
                        "tool_calls": tool_calls,
                    }));
                }
                Message::ToolResult {
                    id,
                    content,
                    images,
                    ..
                } => {
                    let mut pending_images: Vec<Value> = Vec::new();
                    messages.push(json!({
                        "role": "tool",
                        "tool_call_id": id,
                        "content": content,
                    }));
                    for img in images {
                        pending_images.push(json!({
                            "type": "image_url",
                            "image_url": {
                                "url": format!("data:{};base64,{}", img.mime_type, img.data),
                            },
                        }));
                    }
                    while let Some(Message::ToolResult { .. }) = iter.peek() {
                        if let Some(Message::ToolResult {
                            id,
                            content,
                            images,
                            ..
                        }) = iter.next()
                        {
                            messages.push(json!({
                                "role": "tool",
                                "tool_call_id": id,
                                "content": content,
                            }));
                            for img in images {
                                pending_images.push(json!({
                                    "type": "image_url",
                                    "image_url": {
                                        "url": format!("data:{};base64,{}", img.mime_type, img.data),
                                    },
                                }));
                            }
                        }
                    }
                    if !pending_images.is_empty() {
                        messages.push(json!({
                            "role": "user",
                            "content": pending_images,
                        }));
                    }
                }
            }
        }

        if openrouter_anthropic_cache {
            let convo_start = usize::from(has_system);
            apply_openrouter_message_cache(&mut messages[convo_start..]);
        }

        let mut body = json!({
            "model": self.model,
            "messages": messages,
        });

        if !req.tools.is_empty() {
            let mut tools_json: Vec<Value> = req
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
            if openrouter_anthropic_cache {
                if let Some(last_tool) = tools_json.last_mut() {
                    last_tool["cache_control"] = json!({"type": "ephemeral"});
                }
            }
            body["tools"] = json!(tools_json);
        }

        if let Some(tokens) = req.max_output_tokens {
            body["max_completion_tokens"] = json!(tokens);
        }

        body
    }

    /// Serializes a normalised [`Request`] into an OpenAI-compatible streaming Chat Completions request body JSON.
    pub fn streaming_body(&self, req: &Request) -> Value {
        let mut body = self.body(req);
        body["stream"] = json!(true);
        body["stream_options"] = json!({"include_usage": true});
        body
    }

    /// Parses an OpenAI-compatible Chat Completions SSE stream from a buffered reader, invoking `on_text` on each content delta.
    pub fn parse_sse_reader<R: BufRead>(
        reader: R,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        let started = Instant::now();
        let mut tracker = StreamTimingTracker::new(started);
        parse_openai_sse_reader(
            reader,
            on_text,
            None,
            None,
            started,
            Duration::ZERO,
            &mut tracker,
        )
    }

    /// Parses an OpenAI Chat Completions response JSON payload into a normalised [`Response`].
    pub fn parse(v: &Value) -> Result<Response, ProviderError> {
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

        let choice = v
            .get("choices")
            .and_then(|c| c.as_array())
            .and_then(|a| a.first())
            .ok_or_else(|| ProviderError::Parse(format!("no choices in response: {v}")))?;

        let message = choice.get("message");

        let text = message
            .and_then(|m| m.get("content"))
            .and_then(|c| c.as_str())
            .unwrap_or_default()
            .to_string();

        let mut tool_calls = Vec::new();
        if let Some(calls) = message
            .and_then(|m| m.get("tool_calls"))
            .and_then(|c| c.as_array())
        {
            for (i, call) in calls.iter().enumerate() {
                let function = call.get("function");
                let name = function
                    .and_then(|f| f.get("name"))
                    .and_then(|n| n.as_str())
                    .unwrap_or_default()
                    .to_string();

                let arguments = match function.and_then(|f| f.get("arguments")) {
                    Some(Value::String(s)) => serde_json::from_str(s).unwrap_or_else(|_| json!({})),
                    Some(Value::Object(map)) => Value::Object(map.clone()),
                    _ => json!({}),
                };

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

        let finish_reason = choice
            .get("finish_reason")
            .and_then(|r| r.as_str())
            .map(String::from);

        let usage = v
            .get("usage")
            .filter(|u| u.is_object())
            .map(parse_usage)
            .unwrap_or_default();

        Ok(Response {
            text,
            tool_calls,
            usage,
            finish_reason,
        })
    }

    /// Parses a model listing JSON payload from `GET /models`.
    pub fn parse_models_list(&self, v: &Value) -> Result<Vec<ModelInfo>, ProviderError> {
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

        let mut out = Vec::new();
        if let Some(data) = v.get("data").and_then(|d| d.as_array()) {
            for m in data {
                if let Some(id) = m.get("id").and_then(|i| i.as_str()) {
                    if id.is_empty() {
                        continue;
                    }
                    let input_token_limit = m
                        .get("context_length")
                        .and_then(|v| v.as_u64())
                        .filter(|&n| n > 0);
                    out.push(ModelInfo {
                        id: id.to_string(),
                        display_name: id.to_string(),
                        description: None,
                        provider: self.prefix.clone(),
                        input_token_limit,
                    });
                }
            }
        }

        Ok(out)
    }
}

fn openai_tool_call_json(id: &str, name: &str, arguments: &Value) -> Value {
    json!({
        "id": id,
        "type": "function",
        "function": {
            "name": name,
            "arguments": match arguments {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            },
        }
    })
}

fn is_openrouter_part_cacheable(part: &Value) -> bool {
    part.get("type").and_then(|t| t.as_str()) != Some("text")
        || part
            .get("text")
            .and_then(|t| t.as_str())
            .is_some_and(|s| !s.is_empty())
}

fn is_openrouter_message_cacheable(msg: &Value) -> bool {
    match msg.get("content") {
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(parts)) => parts.iter().any(is_openrouter_part_cacheable),
        _ => false,
    }
}

fn mark_openrouter_message_cache(msg: &mut Value) -> bool {
    match msg.get_mut("content") {
        Some(Value::String(s)) if !s.is_empty() => {
            let text = std::mem::take(s);
            msg["content"] = json!([{
                "type": "text",
                "text": text,
                "cache_control": {"type": "ephemeral"},
            }]);
            true
        }
        Some(Value::Array(parts)) => {
            let Some(idx) = parts.iter().rposition(is_openrouter_part_cacheable) else {
                return false;
            };
            parts[idx]["cache_control"] = json!({"type": "ephemeral"});
            true
        }
        _ => false,
    }
}

fn is_user_or_tool_role(msg: &Value) -> bool {
    matches!(
        msg.get("role").and_then(|r| r.as_str()),
        Some("user") | Some("tool")
    )
}

fn apply_openrouter_message_cache(convo: &mut [Value]) {
    let Some(last_idx) = convo.iter().rposition(is_openrouter_message_cacheable) else {
        return;
    };
    mark_openrouter_message_cache(&mut convo[last_idx]);

    let last_is_user_side = is_user_or_tool_role(&convo[last_idx]);
    let mut idx = last_idx;
    while idx > 0 && is_user_or_tool_role(&convo[idx - 1]) == last_is_user_side {
        idx -= 1;
    }
    if idx == 0 {
        return;
    }
    let opposite_side = !last_is_user_side;
    while idx > 0 && is_user_or_tool_role(&convo[idx - 1]) == opposite_side {
        idx -= 1;
    }
    if idx == 0 {
        return;
    }
    if let Some(prev_idx) = convo[..idx]
        .iter()
        .rposition(is_openrouter_message_cacheable)
    {
        mark_openrouter_message_cache(&mut convo[prev_idx]);
    }
}

fn parse_usage(u: &Value) -> Usage {
    let prompt_tokens = u.get("prompt_tokens").and_then(|x| x.as_u64()).unwrap_or(0);
    let cached = u
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let input = prompt_tokens.saturating_sub(cached);

    let completion_tokens = u
        .get("completion_tokens")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let thinking = u
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let output = completion_tokens.saturating_sub(thinking);

    Usage {
        input,
        cached,
        cache_write: 0,
        output,
        thinking,
    }
}

fn openai_error_status(err: &Value) -> u16 {
    if let Some(code) = err
        .get("code")
        .and_then(Value::as_u64)
        .and_then(|c| u16::try_from(c).ok())
    {
        return code;
    }
    if let Some(code_str) = err.get("code").and_then(Value::as_str) {
        if let Ok(code) = code_str.parse::<u16>() {
            return code;
        }
        match code_str {
            "rate_limit_exceeded" => return 429,
            "invalid_api_key" => return 401,
            "model_not_found" => return 404,
            "context_length_exceeded" => return 400,
            _ => {}
        }
    }
    match err.get("type").and_then(Value::as_str) {
        Some("invalid_request_error") => 400,
        Some("authentication_error") => 401,
        Some("permission_error") => 403,
        Some("not_found_error") => 404,
        Some("rate_limit_error") | Some("insufficient_quota") => 429,
        Some("overloaded_error") => 503,
        _ => 500,
    }
}

#[derive(Default)]
struct PendingToolCall {
    id: String,
    name: String,
    arguments: String,
    arguments_value: Option<Value>,
}

#[derive(Default)]
struct OpenAiStreamState {
    text: String,
    pending_tools: BTreeMap<usize, PendingToolCall>,
    usage: Usage,
    finish_reason: Option<String>,
    saw_choice: bool,
    saw_done: bool,
    non_sse_body: String,
}

impl OpenAiStreamState {
    fn handle_payload(
        &mut self,
        payload: &str,
        on_text: &mut dyn FnMut(&str),
        tracker: &mut StreamTimingTracker,
    ) -> Result<ControlFlow<()>, ProviderError> {
        let data = payload.trim();
        if data.is_empty() {
            return Ok(ControlFlow::Continue(()));
        }
        if data == "[DONE]" {
            self.saw_done = true;
            return Ok(ControlFlow::Break(()));
        }

        let chunk: Value = serde_json::from_str(data)
            .map_err(|e| ProviderError::Parse(format!("failed to parse OpenAI SSE data: {e}")))?;

        if let Some(err) = chunk.get("error").filter(|e| !e.is_null()) {
            return Err(ProviderError::Api {
                status: openai_error_status(err),
                body: data.to_string(),
            });
        }

        if let Some(u) = chunk.get("usage").filter(|u| u.is_object()) {
            self.usage = parse_usage(u);
        }

        if let Some(choice) = chunk
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|arr| arr.first())
        {
            if let Some(err) = choice.get("error").filter(|e| !e.is_null()) {
                return Err(ProviderError::Api {
                    status: openai_error_status(err),
                    body: data.to_string(),
                });
            }

            self.saw_choice = true;

            if let Some(reason) = choice
                .get("finish_reason")
                .and_then(Value::as_str)
                .filter(|r| !r.is_empty())
            {
                self.finish_reason = Some(reason.to_string());
            }

            if let Some(delta) = choice.get("delta") {
                if let Some(content) = delta.get("content").and_then(Value::as_str) {
                    if !content.is_empty() {
                        tracker.record_output();
                        self.text.push_str(content);
                        on_text(content);
                    }
                }

                if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    if !calls.is_empty() {
                        tracker.record_output();
                    }
                    for tc in calls {
                        let Some(idx) = tc
                            .get("index")
                            .and_then(Value::as_u64)
                            .and_then(|n| usize::try_from(n).ok())
                        else {
                            return Err(ProviderError::Parse(
                                "OpenAI SSE tool_calls delta missing index field".to_string(),
                            ));
                        };
                        let entry = self.pending_tools.entry(idx).or_default();
                        if let Some(id) = tc
                            .get("id")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                        {
                            if entry.id.is_empty() {
                                entry.id = id.to_string();
                            }
                        }
                        if let Some(func) = tc.get("function") {
                            if let Some(name) = func
                                .get("name")
                                .and_then(Value::as_str)
                                .filter(|s| !s.is_empty())
                            {
                                entry.name.push_str(name);
                            }
                            match func.get("arguments") {
                                Some(Value::String(s)) => entry.arguments.push_str(s),
                                Some(Value::Object(map)) => {
                                    entry.arguments_value = Some(Value::Object(map.clone()));
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
        }

        Ok(ControlFlow::Continue(()))
    }

    fn finish(self) -> Result<Response, ProviderError> {
        if !self.saw_done {
            if !self.non_sse_body.is_empty() {
                if let Ok(v) = serde_json::from_str::<Value>(&self.non_sse_body) {
                    if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                        return Err(ProviderError::Api {
                            status: openai_error_status(err),
                            body: self.non_sse_body,
                        });
                    }
                }
            }
            return Err(ProviderError::Parse(
                "truncated OpenAI SSE stream: missing [DONE] sentinel".to_string(),
            ));
        }

        if self.finish_reason.as_deref() == Some("error") {
            return Err(ProviderError::Api {
                status: 500,
                body: "OpenAI SSE stream terminated with finish_reason=error".to_string(),
            });
        }

        if !self.saw_choice {
            return Err(ProviderError::Parse(
                "empty OpenAI SSE stream: no choices received".to_string(),
            ));
        }

        let mut tool_calls = Vec::with_capacity(self.pending_tools.len());
        for (idx, tc) in self.pending_tools {
            let id = if tc.id.is_empty() {
                format!("call_{idx}")
            } else {
                tc.id
            };
            let arguments = if !tc.arguments.trim().is_empty() {
                serde_json::from_str(&tc.arguments).map_err(|e| {
                    ProviderError::Parse(format!(
                        "invalid tool call arguments JSON for '{}': {e}",
                        tc.name
                    ))
                })?
            } else {
                tc.arguments_value.unwrap_or_else(|| json!({}))
            };
            tool_calls.push(ToolCall {
                id,
                name: tc.name,
                arguments,
                signature: None,
            });
        }

        Ok(Response {
            text: self.text,
            tool_calls,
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

fn is_complete_sse_payload(joined: &str) -> bool {
    let trimmed = joined.trim();
    trimmed == "[DONE]" || serde_json::from_str::<Value>(trimmed).is_ok()
}

fn parse_openai_sse_reader<R: BufRead>(
    mut reader: R,
    on_text: &mut dyn FnMut(&str),
    deadline: Option<Instant>,
    req_timeout: Option<Duration>,
    started: Instant,
    cap: Duration,
    tracker: &mut StreamTimingTracker,
) -> Result<Response, ProviderError> {
    let mut state = OpenAiStreamState::default();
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
            if !data_lines.is_empty() {
                let data = data_lines.join("\n");
                let _ = state.handle_payload(&data, on_text, tracker)?;
            }
            break;
        }

        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_lines.is_empty() {
                let data = data_lines.join("\n");
                data_lines.clear();
                if matches!(
                    state.handle_payload(&data, on_text, tracker)?,
                    ControlFlow::Break(())
                ) {
                    break;
                }
            }
            continue;
        }

        if trimmed.starts_with(':')
            || trimmed.starts_with("event:")
            || trimmed.starts_with("id:")
            || trimmed.starts_with("retry:")
        {
            continue;
        }

        if let Some(rest) = trimmed.strip_prefix("data:") {
            tracker.record_data();
            let payload = rest.strip_prefix(' ').unwrap_or(rest);
            if !data_lines.is_empty() {
                let pending = data_lines.join("\n");
                if is_complete_sse_payload(&pending) {
                    data_lines.clear();
                    if matches!(
                        state.handle_payload(&pending, on_text, tracker)?,
                        ControlFlow::Break(())
                    ) {
                        break;
                    }
                }
            }
            data_lines.push(payload.to_string());
        } else if state.non_sse_body.len() < 4096 {
            state.non_sse_body.push_str(trimmed);
            state.non_sse_body.push('\n');
        }
    }

    state.finish()
}

impl Provider for OpenAi {
    /// Executes a synchronous completion request to `{base}/chat/completions`.
    fn complete(&self, req: &Request) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/chat/completions", self.base_url);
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

    /// Executes a live SSE streaming completion request to `{base}/chat/completions`.
    fn complete_streaming(
        &self,
        req: &Request,
        on_text: &mut dyn FnMut(&str),
    ) -> Result<Response, ProviderError> {
        *self.last_timing.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let url = format!("{}/chat/completions", self.base_url);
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
                .set("accept", "text/event-stream"),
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
                            if let Some(err) = v.get("error").filter(|e| !e.is_null()) {
                                Err(ProviderError::Api {
                                    status: openai_error_status(err),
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
                    parse_openai_sse_reader(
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

    /// Returns the provider telemetry identifier (e.g. `openai/gpt-5.5` or `openrouter/...`).
    fn model_id(&self) -> String {
        format!("{}/{}", self.prefix, self.model)
    }

    /// Discovers available models by querying `GET /models`.
    fn list_models(&self) -> Result<Vec<ModelInfo>, ProviderError> {
        self.list_models_with_timeout(crate::DISCOVERY_TIMEOUT)
    }

    fn list_models_with_timeout(
        &self,
        timeout: std::time::Duration,
    ) -> Result<Vec<ModelInfo>, ProviderError> {
        let url = format!("{}/models", self.base_url);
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
                self.parse_models_list(&v)
            }
            Err(ureq::Error::Status(status, r)) => Err(crate::api_error_from_response(status, r)),
            Err(e) => Err(ProviderError::Transport(e.to_string())),
        }
    }

    fn clone_handle(&self) -> Option<std::sync::Arc<dyn Provider + Send + Sync>> {
        Some(std::sync::Arc::new(self.clone()))
    }
}
