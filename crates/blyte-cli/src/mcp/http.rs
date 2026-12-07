//! Streamable HTTP JSON-RPC 2.0 transport for remote MCP servers.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::sync::{Mutex, RwLock};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::mcp::client::McpTransport;
use crate::mcp::oauth::parse_www_authenticate_param;
use crate::mcp::protocol::{
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, McpError, JSONRPC_VERSION,
};

const ACCEPT_HEADER: &str = "application/json, text/event-stream";
const SESSION_ID_HEADER: &str = "Mcp-Session-Id";
const MAX_ERROR_BODY_BYTES: usize = 4096;
const MAX_SSE_BUFFER_BYTES: usize = 16 * 1024 * 1024;

struct SendError {
    error: McpError,
    sent_session_id: Option<String>,
}

impl SendError {
    fn boxed(error: McpError, sent_session_id: Option<String>) -> Box<Self> {
        Box::new(Self {
            error,
            sent_session_id,
        })
    }
}

/// JSON-RPC 2.0 transport speaking MCP Streamable HTTP (`application/json` and `text/event-stream`).
pub struct StreamableHttpTransport {
    url: String,
    headers: BTreeMap<String, String>,
    bearer_token: Option<String>,
    session_id: RwLock<Option<String>>,
    init_params: RwLock<Option<Value>>,
    reinit_lock: Mutex<()>,
    agent: ureq::Agent,
}

impl StreamableHttpTransport {
    /// Creates a new Streamable HTTP transport targeting `url`.
    pub fn new(
        url: impl Into<String>,
        headers: BTreeMap<String, String>,
        bearer_token: Option<String>,
    ) -> Self {
        Self {
            url: url.into(),
            headers,
            bearer_token,
            session_id: RwLock::new(None),
            init_params: RwLock::new(None),
            reinit_lock: Mutex::new(()),
            agent: ureq::AgentBuilder::new().build(),
        }
    }

    fn build_post(&self, timeout: Duration) -> Result<(ureq::Request, Option<String>), McpError> {
        let session_id = self
            .session_id
            .read()
            .map_err(|_| McpError::Transport {
                message: format!("HTTP session id lock for '{}' is poisoned", self.url),
                stderr: None,
            })?
            .clone();
        let mut req = self.agent.post(&self.url).timeout(timeout);
        for (k, v) in &self.headers {
            req = req.set(k, v);
        }
        req = req
            .set("Content-Type", "application/json")
            .set("Accept", ACCEPT_HEADER);
        if let Some(token) = &self.bearer_token {
            req = req.set("Authorization", &format!("Bearer {token}"));
        }
        if let Some(ref sid) = session_id {
            req = req.set(SESSION_ID_HEADER, sid);
        }
        Ok((req, session_id))
    }

    fn record_session_id(&self, resp: &ureq::Response) {
        if let Some(sid) = resp
            .header("mcp-session-id")
            .filter(|s| !s.trim().is_empty())
        {
            if let Ok(mut guard) = self.session_id.write() {
                *guard = Some(sid.trim().to_string());
            }
        }
    }

    fn send_json(
        &self,
        operation: &str,
        body: &str,
        total_timeout: Duration,
        deadline: Instant,
    ) -> Result<ureq::Response, Box<SendError>> {
        let remaining = remaining_until(deadline, operation, total_timeout)
            .map_err(|e| SendError::boxed(e, None))?;
        let (req, sent_session_id) = self
            .build_post(remaining)
            .map_err(|e| SendError::boxed(e, None))?;
        match req.send_string(body) {
            Ok(resp) => {
                self.record_session_id(&resp);
                Ok(resp)
            }
            Err(ureq::Error::Status(401, resp)) => {
                let www_authenticate = resp.header("www-authenticate").map(str::to_string);
                Err(SendError::boxed(
                    McpError::NeedsAuth {
                        www_authenticate,
                        status: 401,
                    },
                    sent_session_id,
                ))
            }
            Err(ureq::Error::Status(403, resp)) => {
                let www_authenticate = resp.header("www-authenticate").map(str::to_string);
                if www_authenticate
                    .as_deref()
                    .is_some_and(is_insufficient_scope_challenge)
                {
                    Err(SendError::boxed(
                        McpError::NeedsAuth {
                            www_authenticate,
                            status: 403,
                        },
                        sent_session_id,
                    ))
                } else {
                    let body = read_capped_body(resp, MAX_ERROR_BODY_BYTES);
                    Err(SendError::boxed(
                        McpError::HttpStatus { status: 403, body },
                        sent_session_id,
                    ))
                }
            }
            Err(ureq::Error::Status(status, resp)) => {
                let body = read_capped_body(resp, MAX_ERROR_BODY_BYTES);
                Err(SendError::boxed(
                    McpError::HttpStatus { status, body },
                    sent_session_id,
                ))
            }
            Err(ureq::Error::Transport(t)) => {
                let err = if is_timeout_transport(&t) || Instant::now() >= deadline {
                    McpError::Timeout {
                        operation: operation.to_string(),
                        timeout: total_timeout,
                    }
                } else {
                    McpError::Transport {
                        message: format!("HTTP request to '{}' failed: {t}", self.url),
                        stderr: None,
                    }
                };
                Err(SendError::boxed(err, sent_session_id))
            }
        }
    }

    fn send_request_once(
        &self,
        request_id: u64,
        method: &str,
        encoded: &str,
        total_timeout: Duration,
        deadline: Instant,
    ) -> Result<Value, Box<SendError>> {
        let resp = self.send_json(method, encoded, total_timeout, deadline)?;
        let content_type = resp.content_type().to_ascii_lowercase();
        let parsed = match content_type.as_str() {
            "application/json" => {
                let text = resp.into_string().map_err(|e| {
                    map_body_read_error(
                        e,
                        method,
                        total_timeout,
                        "failed reading JSON response body",
                    )
                });
                match text {
                    Ok(text) => serde_json::from_str::<JsonRpcResponse>(&text)
                        .map_err(|e| {
                            McpError::Protocol(format!("invalid JSON-RPC response body: {e}"))
                        })
                        .and_then(|parsed| {
                            if !parsed.matches_id(request_id)
                                && !(parsed.id.is_none() && parsed.error.is_some())
                            {
                                return Err(McpError::Protocol(format!(
                                    "JSON-RPC response id {:?} did not match request id {request_id}",
                                    parsed.id
                                )));
                            }
                            parsed.into_result()
                        }),
                    Err(e) => Err(e),
                }
            }
            "text/event-stream" => parse_sse_response_with_limits(
                resp.into_reader(),
                request_id,
                method,
                total_timeout,
                deadline,
                MAX_SSE_BUFFER_BYTES,
            ),
            other => Err(McpError::Protocol(format!(
                "unexpected Content-Type '{other}' from MCP HTTP server"
            ))),
        };
        parsed.map_err(|e| SendError::boxed(e, None))
    }

    fn send_notification_once(
        &self,
        method: &str,
        encoded: &str,
        total_timeout: Duration,
        deadline: Instant,
    ) -> Result<(), Box<SendError>> {
        let resp = self.send_json(method, encoded, total_timeout, deadline)?;
        let _ = read_capped_body(resp, MAX_ERROR_BODY_BYTES);
        Ok(())
    }

    fn reinitialize_expired_session(
        &self,
        expired_sid: &str,
        operation: &str,
        total_timeout: Duration,
        deadline: Instant,
    ) -> Result<(), McpError> {
        let _reinit_guard = self.reinit_lock.lock().map_err(|_| McpError::Transport {
            message: format!("HTTP re-initialize lock for '{}' is poisoned", self.url),
            stderr: None,
        })?;
        {
            let mut guard = self.session_id.write().map_err(|_| McpError::Transport {
                message: format!("HTTP session id lock for '{}' is poisoned", self.url),
                stderr: None,
            })?;
            if let Some(ref current) = *guard {
                if current != expired_sid {
                    return Ok(());
                }
            }
            *guard = None;
        }

        let _ = remaining_until(deadline, operation, total_timeout)?;
        let init_params = self
            .init_params
            .read()
            .map_err(|_| McpError::Transport {
                message: format!("HTTP init_params lock for '{}' is poisoned", self.url),
                stderr: None,
            })?
            .clone()
            .ok_or_else(|| {
                McpError::Protocol(format!(
                    "cannot re-initialize expired MCP HTTP session for '{}': missing prior initialize parameters",
                    self.url
                ))
            })?;
        let init_req = JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION,
            id: 1,
            method: "initialize",
            params: Some(init_params),
        };
        let init_encoded = serde_json::to_string(&init_req).map_err(|e| {
            McpError::Protocol(format!("failed to serialize re-initialize request: {e}"))
        })?;
        self.send_request_once(1, "initialize", &init_encoded, total_timeout, deadline)
            .map_err(|err| err.error)?;

        let _ = remaining_until(deadline, operation, total_timeout)?;
        let notif = JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION,
            method: "notifications/initialized",
            params: None,
        };
        let notif_encoded = serde_json::to_string(&notif).map_err(|e| {
            McpError::Protocol(format!("failed to serialize initialized notification: {e}"))
        })?;
        self.send_notification_once(
            "notifications/initialized",
            &notif_encoded,
            total_timeout,
            deadline,
        )
        .map_err(|err| err.error)?;
        Ok(())
    }
}

impl McpTransport for StreamableHttpTransport {
    fn send_request(
        &self,
        request_id: u64,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let deadline = Instant::now() + timeout;
        if method == "initialize" {
            if let Ok(mut guard) = self.init_params.write() {
                *guard = params.clone();
            }
        }
        let req = JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION,
            id: request_id,
            method,
            params,
        };
        let encoded = serde_json::to_string(&req)
            .map_err(|e| McpError::Protocol(format!("failed to serialize request: {e}")))?;
        match self.send_request_once(request_id, method, &encoded, timeout, deadline) {
            Ok(val) => Ok(val),
            Err(err)
                if matches!(err.error, McpError::HttpStatus { status: 404, .. })
                    && err.sent_session_id.is_some()
                    && method != "initialize" =>
            {
                let expired_sid = err.sent_session_id.as_deref().unwrap_or("");
                self.reinitialize_expired_session(expired_sid, method, timeout, deadline)?;
                self.send_request_once(request_id, method, &encoded, timeout, deadline)
                    .map_err(|retry_err| retry_err.error)
            }
            Err(err) => Err(err.error),
        }
    }

    fn send_notification(
        &self,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<(), McpError> {
        let deadline = Instant::now() + timeout;
        let notif = JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION,
            method,
            params,
        };
        let encoded = serde_json::to_string(&notif)
            .map_err(|e| McpError::Protocol(format!("failed to serialize notification: {e}")))?;
        match self.send_notification_once(method, &encoded, timeout, deadline) {
            Ok(()) => Ok(()),
            Err(err)
                if matches!(err.error, McpError::HttpStatus { status: 404, .. })
                    && err.sent_session_id.is_some()
                    && method != "notifications/initialized" =>
            {
                let expired_sid = err.sent_session_id.as_deref().unwrap_or("");
                self.reinitialize_expired_session(expired_sid, method, timeout, deadline)?;
                self.send_notification_once(method, &encoded, timeout, deadline)
                    .map_err(|retry_err| retry_err.error)
            }
            Err(err) => Err(err.error),
        }
    }
}

fn is_insufficient_scope_challenge(header: &str) -> bool {
    parse_www_authenticate_param(header, "error")
        .is_some_and(|v| v.eq_ignore_ascii_case("insufficient_scope"))
}

fn remaining_until(
    deadline: Instant,
    operation: &str,
    total_timeout: Duration,
) -> Result<Duration, McpError> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(McpError::Timeout {
            operation: operation.to_string(),
            timeout: total_timeout,
        })
    } else {
        Ok(remaining)
    }
}

enum ReadLineError {
    Io(std::io::Error),
    TooLarge,
}

fn read_bounded_line(
    reader: &mut impl BufRead,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> Result<usize, ReadLineError> {
    out.clear();
    let mut total = 0usize;
    loop {
        let available = match reader.fill_buf() {
            Ok(buf) => buf,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(ReadLineError::Io(e)),
        };
        if available.is_empty() {
            return Ok(total);
        }
        if let Some(nl_pos) = available.iter().position(|&b| b == b'\n') {
            let take = nl_pos + 1;
            if total.saturating_add(take) > max_bytes {
                return Err(ReadLineError::TooLarge);
            }
            out.extend_from_slice(&available[..take]);
            reader.consume(take);
            total += take;
            return Ok(total);
        }
        let len = available.len();
        if total.saturating_add(len) > max_bytes {
            return Err(ReadLineError::TooLarge);
        }
        out.extend_from_slice(available);
        reader.consume(len);
        total += len;
    }
}

fn parse_sse_response_with_limits(
    reader: impl Read,
    request_id: u64,
    operation: &str,
    timeout: Duration,
    deadline: Instant,
    max_buffer_bytes: usize,
) -> Result<Value, McpError> {
    let mut buf = BufReader::new(reader);
    let mut line_bytes = Vec::new();
    let mut event_type: Option<String> = None;
    let mut data_lines: Vec<String> = Vec::new();
    let mut event_bytes: usize = 0;

    loop {
        if Instant::now() >= deadline {
            return Err(McpError::Timeout {
                operation: operation.to_string(),
                timeout,
            });
        }
        let n = match read_bounded_line(&mut buf, &mut line_bytes, max_buffer_bytes) {
            Ok(n) => n,
            Err(ReadLineError::Io(e)) => {
                return Err(map_body_read_error(
                    e,
                    operation,
                    timeout,
                    "failed reading SSE stream",
                ));
            }
            Err(ReadLineError::TooLarge) => {
                return Err(McpError::Protocol(format!(
                    "SSE event exceeded maximum buffer size of {max_buffer_bytes} bytes"
                )));
            }
        };
        if Instant::now() >= deadline {
            return Err(McpError::Timeout {
                operation: operation.to_string(),
                timeout,
            });
        }
        if n == 0 {
            if let Some(res) = dispatch_sse_event(
                &mut event_type,
                &mut data_lines,
                &mut event_bytes,
                request_id,
            )? {
                return res;
            }
            return Err(McpError::Protocol(format!(
                "SSE stream ended without a JSON-RPC response for request id {request_id}"
            )));
        }

        let line = std::str::from_utf8(&line_bytes)
            .map_err(|e| McpError::Protocol(format!("invalid UTF-8 in SSE stream: {e}")))?;
        let trimmed = line.trim_end_matches(&['\r', '\n'][..]);
        if trimmed.is_empty() {
            if let Some(res) = dispatch_sse_event(
                &mut event_type,
                &mut data_lines,
                &mut event_bytes,
                request_id,
            )? {
                return res;
            }
            continue;
        }
        if trimmed.starts_with(':') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("event:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            event_type = if value.is_empty() {
                None
            } else {
                Some(value.to_string())
            };
        } else if let Some(rest) = trimmed.strip_prefix("data:") {
            let value = rest.strip_prefix(' ').unwrap_or(rest);
            let added = if data_lines.is_empty() {
                value.len()
            } else {
                value.len().saturating_add(1)
            };
            event_bytes = event_bytes.saturating_add(added);
            if event_bytes > max_buffer_bytes {
                return Err(McpError::Protocol(format!(
                    "SSE event exceeded maximum buffer size of {max_buffer_bytes} bytes"
                )));
            }
            data_lines.push(value.to_string());
        }
    }
}

fn dispatch_sse_event(
    event_type: &mut Option<String>,
    data_lines: &mut Vec<String>,
    event_bytes: &mut usize,
    request_id: u64,
) -> Result<Option<Result<Value, McpError>>, McpError> {
    let current_event = event_type.take();
    *event_bytes = 0;
    if data_lines.is_empty() {
        return Ok(None);
    }
    if let Some(ev) = current_event.as_deref() {
        if ev != "message" {
            data_lines.clear();
            return Ok(None);
        }
    }
    let payload = data_lines.join("\n");
    data_lines.clear();
    let trimmed = payload.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    let raw: Value = serde_json::from_str(trimmed)
        .map_err(|e| McpError::Protocol(format!("invalid JSON in SSE data event: {e}")))?;
    let has_method = raw.get("method").is_some();
    let has_result_or_error = raw.get("result").is_some() || raw.get("error").is_some();
    if has_method && !has_result_or_error {
        return Ok(None);
    }
    let resp: JsonRpcResponse = serde_json::from_value(raw).map_err(|e| {
        McpError::Protocol(format!("malformed JSON-RPC response in SSE event: {e}"))
    })?;
    if resp.matches_id(request_id) || (resp.id.is_none() && resp.error.is_some()) {
        return Ok(Some(resp.into_result()));
    }
    Ok(None)
}

fn read_capped_body(resp: ureq::Response, max_bytes: usize) -> String {
    let mut reader = resp.into_reader().take(max_bytes as u64);
    let mut buf = Vec::new();
    let _ = reader.read_to_end(&mut buf);
    String::from_utf8_lossy(&buf).into_owned()
}

fn is_timeout_io_error(err: &std::io::Error) -> bool {
    matches!(
        err.kind(),
        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
    )
}

fn map_body_read_error(
    err: std::io::Error,
    operation: &str,
    timeout: Duration,
    context: &str,
) -> McpError {
    if is_timeout_io_error(&err) {
        McpError::Timeout {
            operation: operation.to_string(),
            timeout,
        }
    } else {
        McpError::Transport {
            message: format!("{context}: {err}"),
            stderr: None,
        }
    }
}

fn is_timeout_transport(t: &ureq::Transport) -> bool {
    if let Some(io_err) =
        std::error::Error::source(t).and_then(|s| s.downcast_ref::<std::io::Error>())
    {
        if is_timeout_io_error(io_err) {
            return true;
        }
    }
    t.message()
        .map(|m| m.to_ascii_lowercase().contains("timed out"))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::protocol::MCP_PROTOCOL_VERSION;
    use serde_json::json;
    use std::io::Write as _;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread;

    fn read_http_request(stream: &mut std::net::TcpStream) -> (String, String) {
        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let mut header_end = None;
        let mut content_len = 0usize;
        loop {
            let n = stream.read(&mut chunk).unwrap_or(0);
            if n == 0 {
                break;
            }
            buf.extend_from_slice(&chunk[..n]);
            if header_end.is_none() {
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    header_end = Some(pos + 4);
                    let headers = String::from_utf8_lossy(&buf[..pos]);
                    for line in headers.lines() {
                        if let Some((k, v)) = line.split_once(':') {
                            if k.trim().eq_ignore_ascii_case("content-length") {
                                content_len = v.trim().parse().unwrap_or(0);
                            }
                        }
                    }
                }
            }
            if let Some(end) = header_end {
                if buf.len() >= end + content_len {
                    break;
                }
            }
        }
        let end = header_end.unwrap_or(buf.len());
        let headers = String::from_utf8_lossy(&buf[..end]).into_owned();
        let body = String::from_utf8_lossy(&buf[end..]).into_owned();
        (headers, body)
    }

    #[test]
    fn parse_sse_ignores_non_message_keepalive_events() {
        let sse = concat!(
            "event: ping\n",
            "data: keepalive\n",
            "\n",
            "event: endpoint\n",
            "data: not json at all\n",
            "\n",
            "event: message\n",
            "data: {\"jsonrpc\":\"2.0\",\"id\":7,\"result\":{\"ok\":true}}\n",
            "\n"
        );
        let timeout = Duration::from_secs(5);
        let res = parse_sse_response_with_limits(
            sse.as_bytes(),
            7,
            "tools/call",
            timeout,
            Instant::now() + timeout,
            1024,
        )
        .unwrap();
        assert_eq!(res, json!({"ok": true}));
    }

    #[test]
    fn parse_sse_enforces_buffer_limit_for_single_line_and_multiline_data() {
        let timeout = Duration::from_secs(5);
        let long_line = format!("data: {}\n\n", "x".repeat(200));
        let err_line = parse_sse_response_with_limits(
            long_line.as_bytes(),
            1,
            "tools/call",
            timeout,
            Instant::now() + timeout,
            64,
        )
        .unwrap_err();
        assert!(
            matches!(err_line, McpError::Protocol(ref m) if m.contains("maximum buffer size")),
            "expected buffer limit protocol error, got: {err_line:?}"
        );

        let multiline = concat!(
            "data: 012345678901234567890123456789\n",
            "data: 012345678901234567890123456789\n",
            "data: 012345678901234567890123456789\n",
            "\n"
        );
        let err_multi = parse_sse_response_with_limits(
            multiline.as_bytes(),
            1,
            "tools/call",
            timeout,
            Instant::now() + timeout,
            64,
        )
        .unwrap_err();
        assert!(
            matches!(err_multi, McpError::Protocol(ref m) if m.contains("maximum buffer size")),
            "expected multiline buffer limit protocol error, got: {err_multi:?}"
        );
    }

    #[test]
    fn parse_sse_enforces_overall_instant_deadline() {
        struct TrickleReader {
            emitted: usize,
        }
        impl Read for TrickleReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                thread::sleep(Duration::from_millis(25));
                self.emitted += 1;
                let msg = b": keepalive\n";
                let n = msg.len().min(buf.len());
                buf[..n].copy_from_slice(&msg[..n]);
                Ok(n)
            }
        }
        let timeout = Duration::from_millis(60);
        let err = parse_sse_response_with_limits(
            TrickleReader { emitted: 0 },
            1,
            "tools/call",
            timeout,
            Instant::now() + timeout,
            1024,
        )
        .unwrap_err();
        assert!(
            matches!(err, McpError::Timeout { .. }),
            "expected Timeout error, got: {err:?}"
        );
    }

    #[test]
    fn http_403_insufficient_scope_maps_to_needs_auth_while_plain_403_stays_http_status() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            for idx in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = read_http_request(&mut stream);
                let resp = if idx == 0 {
                    concat!(
                        "HTTP/1.1 403 Forbidden\r\n",
                        "WWW-Authenticate: Bearer error=\"insufficient_scope\", scope=\"repo:write\"\r\n",
                        "Content-Length: 9\r\n",
                        "Connection: close\r\n\r\n",
                        "forbidden"
                    )
                } else {
                    concat!(
                        "HTTP/1.1 403 Forbidden\r\n",
                        "Content-Length: 9\r\n",
                        "Connection: close\r\n\r\n",
                        "forbidden"
                    )
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let transport = StreamableHttpTransport::new(
            format!("http://127.0.0.1:{port}/mcp"),
            BTreeMap::new(),
            None,
        );
        let err1 = transport
            .send_request(1, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap_err();
        match err1 {
            McpError::NeedsAuth {
                www_authenticate,
                status,
            } => {
                assert_eq!(status, 403);
                assert!(www_authenticate
                    .as_deref()
                    .is_some_and(|h| h.contains("insufficient_scope")));
            }
            other => panic!("expected NeedsAuth(403), got: {other:?}"),
        }

        let err2 = transport
            .send_request(2, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap_err();
        assert!(
            matches!(err2, McpError::HttpStatus { status: 403, .. }),
            "expected HttpStatus(403), got: {err2:?}"
        );
        server.join().unwrap();
    }

    #[test]
    fn http_404_with_session_id_clears_session_and_reinitializes_once() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen_requests = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
        let seen_clone = Arc::clone(&seen_requests);
        let call_count = Arc::new(AtomicUsize::new(0));
        let count_clone = Arc::clone(&call_count);

        let server = thread::spawn(move || {
            for _ in 0..5 {
                let (mut stream, _) = listener.accept().unwrap();
                let (headers, body) = read_http_request(&mut stream);
                let sid = headers.lines().find_map(|line| {
                    let (k, v) = line.split_once(':')?;
                    if k.trim().eq_ignore_ascii_case("mcp-session-id") {
                        Some(v.trim().to_string())
                    } else {
                        None
                    }
                });
                let parsed: Value = serde_json::from_str(&body).unwrap();
                let method = parsed["method"].as_str().unwrap_or("").to_string();
                let id = parsed.get("id").cloned();
                seen_clone
                    .lock()
                    .unwrap()
                    .push((method.clone(), sid.clone()));
                let step = count_clone.fetch_add(1, Ordering::SeqCst);

                let resp = match (step, method.as_str(), sid.as_deref()) {
                    (0, "initialize", None) => {
                        let b = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": MCP_PROTOCOL_VERSION,
                                "capabilities": {},
                                "serverInfo": {"name": "mock", "version": "1"}
                            }
                        }))
                        .unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-1\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            b.len(),
                            b
                        )
                    }
                    (1, "tools/list", Some("sess-1")) => concat!(
                        "HTTP/1.1 404 Not Found\r\n",
                        "Content-Length: 15\r\n",
                        "Connection: close\r\n\r\n",
                        "session expired"
                    )
                    .to_string(),
                    (2, "initialize", None) => {
                        let b = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": MCP_PROTOCOL_VERSION,
                                "capabilities": {},
                                "serverInfo": {"name": "mock", "version": "1"}
                            }
                        }))
                        .unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: sess-2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            b.len(),
                            b
                        )
                    }
                    (3, "notifications/initialized", Some("sess-2")) => concat!(
                        "HTTP/1.1 202 Accepted\r\n",
                        "Content-Length: 0\r\n",
                        "Connection: close\r\n\r\n"
                    )
                    .to_string(),
                    (4, "tools/list", Some("sess-2")) => {
                        let b = serde_json::to_string(&json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {"tools": []}
                        }))
                        .unwrap();
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            b.len(),
                            b
                        )
                    }
                    other => panic!("unexpected request: {other:?}"),
                };
                let _ = stream.write_all(resp.as_bytes());
            }
        });

        let transport = StreamableHttpTransport::new(
            format!("http://127.0.0.1:{port}/mcp"),
            BTreeMap::new(),
            None,
        );
        transport
            .send_request(1, "initialize", Some(json!({})), Duration::from_secs(5))
            .unwrap();
        let tools = transport
            .send_request(2, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap();
        assert_eq!(tools, json!({"tools": []}));
        server.join().unwrap();

        let recorded = seen_requests.lock().unwrap().clone();
        assert_eq!(
            recorded,
            vec![
                ("initialize".to_string(), None),
                ("tools/list".to_string(), Some("sess-1".to_string())),
                ("initialize".to_string(), None),
                (
                    "notifications/initialized".to_string(),
                    Some("sess-2".to_string())
                ),
                ("tools/list".to_string(), Some("sess-2".to_string())),
            ]
        );
    }

    #[test]
    fn http_404_without_session_id_does_not_reinitialize() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 9\r\nConnection: close\r\n\r\nnot found",
            );
        });

        let transport = StreamableHttpTransport::new(
            format!("http://127.0.0.1:{port}/mcp"),
            BTreeMap::new(),
            None,
        );
        let err = transport
            .send_request(1, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap_err();
        assert!(matches!(err, McpError::HttpStatus { status: 404, .. }));
        server.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn http_404_reinit_fails_when_init_params_missing() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits_clone = Arc::clone(&hits);
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let _ = read_http_request(&mut stream);
            hits_clone.fetch_add(1, Ordering::SeqCst);
            let _ = stream.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 15\r\nConnection: close\r\n\r\nsession expired",
            );
        });

        let transport = StreamableHttpTransport::new(
            format!("http://127.0.0.1:{port}/mcp"),
            BTreeMap::new(),
            None,
        );
        *transport.session_id.write().unwrap() = Some("sess-1".to_string());

        let err = transport
            .send_request(1, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap_err();
        assert!(
            matches!(
                err,
                McpError::Protocol(ref m) if m.contains("missing prior initialize parameters")
            ),
            "expected Protocol error for missing init_params, got: {err:?}"
        );
        server.join().unwrap();
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn http_404_reinit_fails_when_init_params_lock_poisoned() {
        let transport =
            StreamableHttpTransport::new("http://127.0.0.1:1/mcp", BTreeMap::new(), None);
        *transport.session_id.write().unwrap() = Some("sess-1".to_string());
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = transport.init_params.write().unwrap();
            panic!("poison init_params lock");
        }));

        let timeout = Duration::from_secs(5);
        let err = transport
            .reinitialize_expired_session("sess-1", "tools/list", timeout, Instant::now() + timeout)
            .unwrap_err();
        assert!(
            matches!(
                err,
                McpError::Transport { ref message, .. }
                    if message.contains("init_params") && message.contains("poisoned")
            ),
            "expected Transport error for poisoned init_params lock, got: {err:?}"
        );
    }
}
