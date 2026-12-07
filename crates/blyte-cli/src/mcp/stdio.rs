//! Stdio JSON-RPC 2.0 transport for local MCP servers.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::mcp::client::McpTransport;
use crate::mcp::protocol::{
    JsonRpcNotification, JsonRpcRequest, JsonRpcResponse, McpError, JSONRPC_VERSION,
};

const MAX_STDERR_BYTES: usize = 64 * 1024;
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
const SHUTDOWN_POLL: Duration = Duration::from_millis(10);
const EOF_STDERR_WAIT: Duration = Duration::from_millis(50);

enum StdoutEvent {
    Line(String),
    Eof,
    IoError(String),
}

struct StdioInner {
    child: Child,
    stdin: Option<ChildStdin>,
    stdout_rx: Receiver<StdoutEvent>,
    _stdout_thread: Option<JoinHandle<()>>,
    _stderr_thread: Option<JoinHandle<()>>,
}

/// JSON-RPC 2.0 transport communicating over a child process's stdin and stdout.
pub struct StdioTransport {
    inner: Mutex<StdioInner>,
    stderr_buf: Arc<Mutex<String>>,
}

impl StdioTransport {
    /// Spawns the configured command with `args` and extra `env` variables.
    pub fn spawn(
        command: &str,
        args: &[String],
        env: &BTreeMap<String, String>,
    ) -> Result<Self, McpError> {
        let mut cmd = Command::new(command);
        cmd.args(args)
            .envs(env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        let mut child = cmd.spawn().map_err(|e| McpError::Transport {
            message: format!("failed to spawn MCP server command '{command}': {e}"),
            stderr: None,
        })?;

        let stdin = child.stdin.take().ok_or_else(|| McpError::Transport {
            message: format!("failed to open stdin pipe for MCP server '{command}'"),
            stderr: None,
        })?;
        let stdout = child.stdout.take().ok_or_else(|| McpError::Transport {
            message: format!("failed to open stdout pipe for MCP server '{command}'"),
            stderr: None,
        })?;
        let stderr = child.stderr.take().ok_or_else(|| McpError::Transport {
            message: format!("failed to open stderr pipe for MCP server '{command}'"),
            stderr: None,
        })?;

        let (tx, rx) = mpsc::channel();
        let stdout_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match reader.read_line(&mut line) {
                    Ok(0) => {
                        let _ = tx.send(StdoutEvent::Eof);
                        break;
                    }
                    Ok(_) => {
                        if tx.send(StdoutEvent::Line(line.clone())).is_err() {
                            break;
                        }
                    }
                    Err(e) => {
                        let _ = tx.send(StdoutEvent::IoError(e.to_string()));
                        break;
                    }
                }
            }
        });

        let stderr_buf = Arc::new(Mutex::new(String::new()));
        let stderr_capture = Arc::clone(&stderr_buf);
        let stderr_thread = thread::spawn(move || {
            let mut reader = BufReader::new(stderr);
            let mut chunk = [0u8; 4096];
            loop {
                match reader.read(&mut chunk) {
                    Ok(0) => break,
                    Ok(n) => {
                        let text = String::from_utf8_lossy(&chunk[..n]);
                        if let Ok(mut guard) = stderr_capture.lock() {
                            guard.push_str(&text);
                            if guard.len() > MAX_STDERR_BYTES {
                                let excess = guard.len() - MAX_STDERR_BYTES;
                                let mut cut = excess;
                                while cut < guard.len() && !guard.is_char_boundary(cut) {
                                    cut += 1;
                                }
                                guard.drain(..cut);
                            }
                        }
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self {
            inner: Mutex::new(StdioInner {
                child,
                stdin: Some(stdin),
                stdout_rx: rx,
                _stdout_thread: Some(stdout_thread),
                _stderr_thread: Some(stderr_thread),
            }),
            stderr_buf,
        })
    }

    /// Returns a snapshot of captured stderr output, if non-empty.
    pub fn stderr_output(&self) -> Option<String> {
        self.stderr_buf
            .lock()
            .ok()
            .map(|s| s.clone())
            .filter(|s| !s.trim().is_empty())
    }

    fn write_line(&self, inner: &mut StdioInner, payload: &str) -> Result<(), McpError> {
        let Some(stdin) = inner.stdin.as_mut() else {
            return Err(McpError::Transport {
                message: "MCP server stdin is closed".to_string(),
                stderr: self.stderr_output(),
            });
        };
        if let Err(e) = stdin
            .write_all(payload.as_bytes())
            .and_then(|()| stdin.write_all(b"\n"))
            .and_then(|()| stdin.flush())
        {
            thread::sleep(EOF_STDERR_WAIT);
            return Err(McpError::Transport {
                message: format!("failed writing to MCP server stdin: {e}"),
                stderr: self.stderr_output(),
            });
        }
        Ok(())
    }
}

impl McpTransport for StdioTransport {
    fn send_request(
        &self,
        request_id: u64,
        method: &str,
        params: Option<Value>,
        timeout: Duration,
    ) -> Result<Value, McpError> {
        let req = JsonRpcRequest {
            jsonrpc: JSONRPC_VERSION,
            id: request_id,
            method,
            params,
        };
        let encoded = serde_json::to_string(&req)
            .map_err(|e| McpError::Protocol(format!("failed to serialize request: {e}")))?;
        let mut inner = self.inner.lock().map_err(|_| McpError::Transport {
            message: "MCP stdio transport lock is poisoned".to_string(),
            stderr: self.stderr_output(),
        })?;
        self.write_line(&mut inner, &encoded)?;

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(McpError::Timeout {
                    operation: method.to_string(),
                    timeout,
                });
            }
            let remaining = deadline - now;
            match inner.stdout_rx.recv_timeout(remaining) {
                Ok(StdoutEvent::Line(line)) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let raw: Value = serde_json::from_str(trimmed).map_err(|e| {
                        let stderr = self.stderr_output();
                        match stderr {
                            Some(s) => McpError::Protocol(format!(
                                "invalid JSON from stdio MCP server: {e} (line: {trimmed}; stderr: {})",
                                s.trim()
                            )),
                            None => McpError::Protocol(format!(
                                "invalid JSON from stdio MCP server: {e} (line: {trimmed})"
                            )),
                        }
                    })?;
                    let method_field = raw.get("method");
                    let has_result_or_error =
                        raw.get("result").is_some() || raw.get("error").is_some();
                    if let Some(method_val) = method_field {
                        if !has_result_or_error {
                            let server_method = method_val.as_str().ok_or_else(|| {
                                McpError::Protocol(format!(
                                    "stdio MCP server sent JSON-RPC message with non-string 'method' field: {method_val}"
                                ))
                            })?;
                            if let Some(req_id) = raw.get("id").filter(|id| !id.is_null()) {
                                let reply = if server_method == "ping" {
                                    serde_json::json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "id": req_id,
                                        "result": {}
                                    })
                                } else {
                                    serde_json::json!({
                                        "jsonrpc": JSONRPC_VERSION,
                                        "id": req_id,
                                        "error": {
                                            "code": -32601,
                                            "message": format!("Method not found: {server_method}")
                                        }
                                    })
                                };
                                let encoded_reply = serde_json::to_string(&reply).map_err(|e| {
                                    McpError::Protocol(format!(
                                        "failed to serialize response to server request '{server_method}': {e}"
                                    ))
                                })?;
                                self.write_line(&mut inner, &encoded_reply)?;
                            }
                            continue;
                        }
                    }
                    let resp: JsonRpcResponse = serde_json::from_value(raw).map_err(|e| {
                        McpError::Protocol(format!("malformed JSON-RPC response: {e}"))
                    })?;
                    if resp.matches_id(request_id) {
                        return resp.into_result();
                    }
                    if resp.id.is_none() && resp.error.is_some() {
                        return resp.into_result();
                    }
                }
                Ok(StdoutEvent::Eof) | Err(RecvTimeoutError::Disconnected) => {
                    thread::sleep(EOF_STDERR_WAIT);
                    let exit_detail = match inner.child.try_wait() {
                        Ok(Some(status)) => format!(" (exit status: {status})"),
                        _ => String::new(),
                    };
                    return Err(McpError::Transport {
                        message: format!(
                            "stdio MCP server closed stdout before replying to '{method}'{exit_detail}"
                        ),
                        stderr: self.stderr_output(),
                    });
                }
                Ok(StdoutEvent::IoError(msg)) => {
                    thread::sleep(EOF_STDERR_WAIT);
                    return Err(McpError::Transport {
                        message: format!("failed reading stdio MCP server stdout: {msg}"),
                        stderr: self.stderr_output(),
                    });
                }
                Err(RecvTimeoutError::Timeout) => {
                    return Err(McpError::Timeout {
                        operation: method.to_string(),
                        timeout,
                    });
                }
            }
        }
    }

    fn send_notification(
        &self,
        method: &str,
        params: Option<Value>,
        _timeout: Duration,
    ) -> Result<(), McpError> {
        let notif = JsonRpcNotification {
            jsonrpc: JSONRPC_VERSION,
            method,
            params,
        };
        let encoded = serde_json::to_string(&notif)
            .map_err(|e| McpError::Protocol(format!("failed to serialize notification: {e}")))?;
        let mut inner = self.inner.lock().map_err(|_| McpError::Transport {
            message: "MCP stdio transport lock is poisoned".to_string(),
            stderr: self.stderr_output(),
        })?;
        self.write_line(&mut inner, &encoded)
    }
}

impl Drop for StdioInner {
    fn drop(&mut self) {
        self.stdin.take();
        let deadline = Instant::now() + SHUTDOWN_GRACE;
        while Instant::now() < deadline {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) => thread::sleep(SHUTDOWN_POLL),
                Err(_) => break,
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn stdio_replies_to_server_initiated_ping_and_unsupported_requests() {
        let script = r#"
import json, sys

line = sys.stdin.readline()
req = json.loads(line)

sys.stdout.write(json.dumps({"jsonrpc": "2.0", "method": "notifications/progress", "params": {}}) + "\n")
sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": 42, "method": "ping"}) + "\n")
sys.stdout.flush()
ping_reply = json.loads(sys.stdin.readline())
assert ping_reply == {"jsonrpc": "2.0", "id": 42, "result": {}}, f"bad ping reply: {ping_reply}"

sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": "srv-2", "method": "sampling/createMessage", "params": {}}) + "\n")
sys.stdout.flush()
unsupported_reply = json.loads(sys.stdin.readline())
assert unsupported_reply["id"] == "srv-2", f"bad id: {unsupported_reply}"
assert unsupported_reply["error"]["code"] == -32601, f"bad error: {unsupported_reply}"

sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": req["id"], "result": {"handled": True}}) + "\n")
sys.stdout.flush()
"#;

        let transport = StdioTransport::spawn(
            "python3",
            &["-u".to_string(), "-c".to_string(), script.to_string()],
            &BTreeMap::new(),
        )
        .expect("python3 mock stdio server should spawn");
        let res = transport
            .send_request(1, "tools/list", Some(json!({})), Duration::from_secs(5))
            .expect("client request should succeed after replying to server requests");
        assert_eq!(res, json!({"handled": true}));
    }

    #[test]
    fn stdio_rejects_server_message_with_non_string_method() {
        let script = r#"
import json, sys

sys.stdin.readline()
sys.stdout.write(json.dumps({"jsonrpc": "2.0", "id": 7, "method": 123}) + "\n")
sys.stdout.flush()
"#;

        let transport = StdioTransport::spawn(
            "python3",
            &["-u".to_string(), "-c".to_string(), script.to_string()],
            &BTreeMap::new(),
        )
        .expect("python3 mock stdio server should spawn");
        let err = transport
            .send_request(1, "tools/list", Some(json!({})), Duration::from_secs(5))
            .unwrap_err();
        assert!(
            matches!(
                err,
                McpError::Protocol(ref m) if m.contains("non-string 'method'")
            ),
            "expected Protocol error for non-string method, got: {err:?}"
        );
    }
}
