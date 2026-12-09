//! Chrome DevTools Protocol (CDP) JSON-RPC client with bounded timeouts and event capture.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::browser::ws::{WsClient, WsMessage};

/// Maximum number of console messages and page exceptions retained per session.
pub const MAX_CONSOLE_ENTRIES: usize = 100;
/// Maximum number of completed or failed network requests retained per session.
pub const MAX_NETWORK_ENTRIES: usize = 100;
/// Default timeout for a single CDP command response.
pub const DEFAULT_COMMAND_TIMEOUT: Duration = Duration::from_secs(15);

const MAX_TRACKED_NETWORK_REQUESTS: usize = 512;

/// A captured browser console message or uncaught JavaScript exception.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConsoleEntry {
    pub level: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u64>,
}

/// A captured HTTP network response or loading failure from CDP `Network` events.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NetworkEntry {
    pub method: String,
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub resource_type: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error_text: Option<String>,
}

impl NetworkEntry {
    /// Returns `true` when this request failed to load or returned an HTTP 4xx/5xx status.
    pub fn is_failed(&self) -> bool {
        self.error_text.is_some() || self.status.is_some_and(|s| s >= 400)
    }
}

#[derive(Debug, Clone)]
struct TrackedNetworkRequest {
    method: String,
    url: String,
    resource_type: Option<String>,
}

/// Stateful CDP JSON-RPC client multiplexed over a loopback [`WsClient`].
pub struct CdpClient {
    ws: WsClient,
    next_id: u64,
    command_timeout: Duration,
    console_entries: VecDeque<ConsoleEntry>,
    network_requests: HashMap<String, TrackedNetworkRequest>,
    network_request_order: VecDeque<String>,
    network_entries: VecDeque<NetworkEntry>,
    load_events: u64,
}

impl CdpClient {
    /// Connects to a loopback CDP WebSocket endpoint using [`DEFAULT_COMMAND_TIMEOUT`].
    pub fn connect(ws_url: &str) -> Result<Self, String> {
        Self::connect_with_timeout(ws_url, DEFAULT_COMMAND_TIMEOUT)
    }

    /// Connects to a loopback CDP WebSocket endpoint with an explicit command timeout.
    pub fn connect_with_timeout(ws_url: &str, timeout: Duration) -> Result<Self, String> {
        let ws = WsClient::connect_with_timeout(ws_url, timeout)?;
        Ok(Self {
            ws,
            next_id: 1,
            command_timeout: timeout,
            console_entries: VecDeque::new(),
            network_requests: HashMap::new(),
            network_request_order: VecDeque::new(),
            network_entries: VecDeque::new(),
            load_events: 0,
        })
    }

    /// Updates the default command timeout.
    pub fn set_command_timeout(&mut self, timeout: Duration) {
        self.command_timeout = timeout;
    }

    /// Sends a CDP command and waits for its matching JSON-RPC response, capturing interleaved events.
    pub fn send(&mut self, method: &str, params: Value) -> Result<Value, String> {
        self.send_with_timeout(method, params, self.command_timeout)
    }

    /// Sends a CDP command with a specific timeout budget.
    pub fn send_with_timeout(
        &mut self,
        method: &str,
        params: Value,
        timeout: Duration,
    ) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1);

        let payload = json!({
            "id": id,
            "method": method,
            "params": params,
        });
        let encoded = serde_json::to_string(&payload)
            .map_err(|e| format!("failed to serialize CDP command {method}: {e}"))?;
        self.ws.send_text(&encoded)?;

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(format!(
                    "CDP command {method} timed out after {}ms",
                    timeout.as_millis()
                ));
            }
            let remaining = deadline.saturating_duration_since(now);
            let Some(msg) = self.ws.recv_with_timeout(remaining)? else {
                return Err(format!(
                    "CDP command {method} timed out after {}ms",
                    timeout.as_millis()
                ));
            };

            match msg {
                WsMessage::Text(text) => {
                    let parsed: Value = serde_json::from_str(&text)
                        .map_err(|e| format!("invalid JSON from CDP: {e}"))?;
                    if let Some(resp_id) = parsed.get("id").and_then(|v| v.as_u64()) {
                        if resp_id == id {
                            if let Some(err_obj) = parsed.get("error") {
                                let code = err_obj
                                    .get("code")
                                    .and_then(|v| v.as_i64())
                                    .ok_or_else(|| {
                                        format!(
                                            "CDP error response for {method} is missing integer `error.code`"
                                        )
                                    })?;
                                let message = err_obj
                                    .get("message")
                                    .and_then(|v| v.as_str())
                                    .ok_or_else(|| {
                                        format!(
                                            "CDP error response for {method} is missing string `error.message`"
                                        )
                                    })?;
                                return Err(format!("CDP error in {method} ({code}): {message}"));
                            }
                            return parsed.get("result").cloned().ok_or_else(|| {
                                format!("CDP response for {method} is missing `result`")
                            });
                        }
                    } else {
                        self.handle_event(&parsed)?;
                    }
                }
                WsMessage::Binary(_) => {}
                WsMessage::Close(code, reason) => {
                    return Err(format!(
                        "CDP WebSocket closed during {method} (code={code:?}, reason={reason})"
                    ));
                }
            }
        }
    }

    /// Returns the total number of `Page.loadEventFired` events observed so far.
    pub fn load_event_count(&self) -> u64 {
        self.load_events
    }

    /// Waits up to `timeout` for a new `Page.loadEventFired` beyond `prev_load_count`.
    pub fn wait_for_load(
        &mut self,
        prev_load_count: u64,
        timeout: Duration,
    ) -> Result<bool, String> {
        if self.load_events > prev_load_count {
            return Ok(true);
        }
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let step = remaining.min(Duration::from_millis(100));
            match self.ws.recv_with_timeout(step) {
                Ok(Some(WsMessage::Text(text))) => {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                        self.handle_event(&parsed)?;
                        if self.load_events > prev_load_count {
                            return Ok(true);
                        }
                    }
                }
                Ok(Some(WsMessage::Close(_, _))) => return Ok(false),
                Ok(Some(WsMessage::Binary(_))) => {}
                Ok(None) => {}
                Err(_) => return Ok(false),
            }
        }
        Ok(self.load_events > prev_load_count)
    }

    /// Drains any pending CDP events arriving within `timeout`.
    pub fn drain_events(&mut self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.ws.recv_with_timeout(remaining) {
                Ok(Some(WsMessage::Text(text))) => {
                    if let Ok(parsed) = serde_json::from_str::<Value>(&text) {
                        self.handle_event(&parsed)?;
                    }
                }
                Ok(Some(WsMessage::Binary(_))) => {}
                Ok(Some(WsMessage::Close(_, _))) | Ok(None) | Err(_) => break,
            }
        }
        Ok(())
    }

    /// Returns captured console entries and optionally clears the buffer.
    pub fn console_entries(&mut self, clear: bool) -> Vec<ConsoleEntry> {
        let out: Vec<ConsoleEntry> = self.console_entries.iter().cloned().collect();
        if clear {
            self.console_entries.clear();
        }
        out
    }

    /// Clears captured console entries.
    pub fn clear_console(&mut self) {
        self.console_entries.clear();
    }

    /// Returns captured completed/failed network entries, optionally filtered to failures and/or cleared.
    pub fn network_entries(&mut self, failed_only: bool, clear: bool) -> Vec<NetworkEntry> {
        let out: Vec<NetworkEntry> = self
            .network_entries
            .iter()
            .filter(|entry| !failed_only || entry.is_failed())
            .cloned()
            .collect();
        if clear {
            self.network_entries.clear();
        }
        out
    }

    /// Clears captured network entries and pending request metadata.
    pub fn clear_network(&mut self) {
        self.network_entries.clear();
        self.network_requests.clear();
        self.network_request_order.clear();
    }

    /// Sends a WebSocket close frame to cleanly terminate the CDP session.
    pub fn close(&mut self) {
        let _ = self.ws.send_close(1000, "session closed");
    }

    fn handle_event(&mut self, event: &Value) -> Result<(), String> {
        let Some(method) = event.get("method").and_then(|v| v.as_str()) else {
            return Ok(());
        };
        let params = event.get("params");
        match method {
            "Page.loadEventFired" => {
                self.load_events = self.load_events.saturating_add(1);
            }
            "Runtime.consoleAPICalled" => {
                if let Some(params) = params {
                    let level = params
                        .get("type")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            "Runtime.consoleAPICalled event is missing string `params.type`"
                                .to_string()
                        })?
                        .to_string();
                    let text = format_console_args(params.get("args"));
                    let (source, line) = extract_stack_origin(params.get("stackTrace"));
                    self.push_console(ConsoleEntry {
                        level,
                        text,
                        source,
                        line,
                    });
                }
            }
            "Runtime.exceptionThrown" => {
                if let Some(details) = params.and_then(|p| p.get("exceptionDetails")) {
                    let base_text = details
                        .get("text")
                        .and_then(|v| v.as_str())
                        .ok_or_else(|| {
                            "Runtime.exceptionThrown event is missing string `exceptionDetails.text`"
                                .to_string()
                        })?;
                    let exc_desc = details
                        .get("exception")
                        .and_then(|e| {
                            e.get("description")
                                .and_then(|v| v.as_str())
                                .or_else(|| e.get("value").and_then(|v| v.as_str()))
                        })
                        .unwrap_or("");
                    let text = if exc_desc.is_empty() || exc_desc == base_text {
                        base_text.to_string()
                    } else if base_text.is_empty() {
                        exc_desc.to_string()
                    } else {
                        format!("{base_text}: {exc_desc}")
                    };
                    let source = details
                        .get("url")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| extract_stack_origin(details.get("stackTrace")).0);
                    let line = details
                        .get("lineNumber")
                        .and_then(|v| v.as_u64())
                        .map(|n| n + 1)
                        .or_else(|| extract_stack_origin(details.get("stackTrace")).1);
                    self.push_console(ConsoleEntry {
                        level: "exception".to_string(),
                        text,
                        source,
                        line,
                    });
                }
            }
            "Network.requestWillBeSent" => {
                if let Some(params) = params {
                    if let Some(request_id) = params
                        .get("requestId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                    {
                        let request = params.get("request");
                        let method = request
                            .and_then(|r| r.get("method"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                "Network.requestWillBeSent event is missing non-empty string `request.method`"
                                    .to_string()
                            })?
                            .to_string();
                        let url = request
                            .and_then(|r| r.get("url"))
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .ok_or_else(|| {
                                "Network.requestWillBeSent event is missing non-empty string `request.url`"
                                    .to_string()
                            })?
                            .to_string();
                        let resource_type = params
                            .get("type")
                            .and_then(|v| v.as_str())
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        self.track_network_request(
                            request_id.to_string(),
                            TrackedNetworkRequest {
                                method,
                                url,
                                resource_type,
                            },
                        );
                    }
                }
            }
            "Network.responseReceived" => {
                if let Some(params) = params {
                    let request_id = params
                        .get("requestId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());
                    let tracked = request_id
                        .and_then(|id| self.network_requests.get(id))
                        .cloned();
                    let response = params.get("response");
                    let url = response
                        .and_then(|r| r.get("url"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| {
                            tracked
                                .as_ref()
                                .map(|t| t.url.clone())
                                .filter(|s| !s.is_empty())
                        })
                        .ok_or_else(|| {
                            "Network.responseReceived event is missing both `response.url` and tracked request `url`"
                                .to_string()
                        })?;
                    let method = tracked
                        .as_ref()
                        .map(|t| t.method.clone())
                        .ok_or_else(|| match request_id {
                            Some(id) => format!(
                                "Network.responseReceived event for requestId `{id}` is missing tracked request metadata (`method`)"
                            ),
                            None => "Network.responseReceived event is missing `requestId` and tracked request metadata (`method`)"
                                .to_string(),
                        })?;
                    let status = response
                        .and_then(|r| r.get("status"))
                        .and_then(|v| v.as_u64())
                        .and_then(|n| u16::try_from(n).ok());
                    let status_text = response
                        .and_then(|r| r.get("statusText"))
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let resource_type = params
                        .get("type")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or_else(|| tracked.and_then(|t| t.resource_type));
                    self.push_network(NetworkEntry {
                        method,
                        url,
                        status,
                        status_text,
                        resource_type,
                        error_text: None,
                    });
                }
            }
            "Network.loadingFailed" => {
                if let Some(params) = params {
                    let request_id = params
                        .get("requestId")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty());
                    let tracked = request_id
                        .and_then(|id| self.network_requests.get(id))
                        .cloned()
                        .ok_or_else(|| match request_id {
                            Some(id) => format!(
                                "Network.loadingFailed event for requestId `{id}` is missing tracked request metadata (`method` and `url`)"
                            ),
                            None => "Network.loadingFailed event is missing `requestId` and tracked request metadata (`method` and `url`)"
                                .to_string(),
                        })?;
                    let method = tracked.method;
                    let url = tracked.url;
                    let resource_type = params
                        .get("type")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .or(tracked.resource_type);
                    let error_text = params
                        .get("errorText")
                        .and_then(|v| v.as_str())
                        .filter(|s| !s.is_empty())
                        .or_else(|| {
                            params
                                .get("blockedReason")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                        })
                        .map(str::to_string)
                        .ok_or_else(|| {
                            "Network.loadingFailed event is missing non-empty `errorText` and `blockedReason`"
                                .to_string()
                        })?;
                    self.push_network(NetworkEntry {
                        method,
                        url,
                        status: None,
                        status_text: None,
                        resource_type,
                        error_text: Some(error_text),
                    });
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn push_console(&mut self, entry: ConsoleEntry) {
        while self.console_entries.len() >= MAX_CONSOLE_ENTRIES {
            self.console_entries.pop_front();
        }
        self.console_entries.push_back(entry);
    }

    fn track_network_request(&mut self, request_id: String, tracked: TrackedNetworkRequest) {
        let is_new = !self.network_requests.contains_key(&request_id);
        self.network_requests.insert(request_id.clone(), tracked);
        if is_new {
            self.network_request_order.push_back(request_id);
            while self.network_request_order.len() > MAX_TRACKED_NETWORK_REQUESTS {
                if let Some(evicted) = self.network_request_order.pop_front() {
                    self.network_requests.remove(&evicted);
                }
            }
        }
    }

    fn push_network(&mut self, entry: NetworkEntry) {
        while self.network_entries.len() >= MAX_NETWORK_ENTRIES {
            self.network_entries.pop_front();
        }
        self.network_entries.push_back(entry);
    }
}

fn format_console_args(args: Option<&Value>) -> String {
    let Some(items) = args.and_then(|v| v.as_array()) else {
        return String::new();
    };
    let mut parts = Vec::with_capacity(items.len());
    for item in items {
        if let Some(val) = item.get("value") {
            match val {
                Value::String(s) => parts.push(s.clone()),
                other => parts.push(other.to_string()),
            }
        } else if let Some(desc) = item.get("description").and_then(|v| v.as_str()) {
            parts.push(desc.to_string());
        } else if let Some(unser) = item.get("unserializableValue").and_then(|v| v.as_str()) {
            parts.push(unser.to_string());
        } else if let Some(ty) = item.get("type").and_then(|v| v.as_str()) {
            parts.push(format!("[{ty}]"));
        }
    }
    parts.join(" ")
}

fn extract_stack_origin(stack_trace: Option<&Value>) -> (Option<String>, Option<u64>) {
    let Some(frame) = stack_trace
        .and_then(|st| st.get("callFrames"))
        .and_then(|frames| frames.as_array())
        .and_then(|frames| frames.first())
    else {
        return (None, None);
    };
    let source = frame
        .get("url")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let line = frame
        .get("lineNumber")
        .and_then(|v| v.as_u64())
        .map(|n| n + 1);
    (source, line)
}
