//! Deterministic CLI authentication check and login command runner for `[[surface.auth_checks]]`.

use std::collections::VecDeque;
use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use crate::config::CustomAuthCheckConfig;

/// Default timeout for running a custom CLI re-authentication login command (5 minutes).
pub const DEFAULT_AUTH_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

const MAX_CAPTURE_BYTES: usize = 64 * 1024;
const MAX_STREAM_LINE_BYTES: usize = 16 * 1024;
const MAX_SUMMARY_CHARS: usize = 400;

/// Result of running a single custom CLI authentication check.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct CustomAuthCheckResult {
    pub name: String,
    pub healthy: bool,
    pub message: String,
    pub login_command: String,
    pub can_reauth: bool,
}

enum ShellRunOutcome {
    Exited {
        status: ExitStatus,
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
    TimedOut {
        stdout: Vec<u8>,
        stderr: Vec<u8>,
    },
}

enum ShellRunError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
    PipeRead(String),
}

type LineCallback = Arc<Mutex<dyn FnMut(&str) + Send>>;

#[derive(Clone)]
struct LiveLineEmitter {
    redactor: Arc<blyte_agent::redact::Redactor>,
    callback: LineCallback,
}

impl LiveLineEmitter {
    fn emit_raw_bytes(&self, raw: &[u8]) {
        let text = String::from_utf8_lossy(raw);
        let redacted = redact_with_redactor(&self.redactor, &text);
        let trimmed = redacted.trim();
        if trimmed.is_empty() {
            return;
        }
        if let Ok(mut cb) = self.callback.lock() {
            cb(trimmed);
        }
    }
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    // SAFETY: `pid` is the leader of the child process group created via `process_group(0)`.
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}

fn push_bounded_tail(buf: &mut VecDeque<u8>, chunk: &[u8], max_bytes: usize) {
    if max_bytes == 0 || chunk.is_empty() {
        return;
    }
    if chunk.len() >= max_bytes {
        buf.clear();
        buf.extend(&chunk[chunk.len() - max_bytes..]);
        return;
    }
    let overflow = (buf.len() + chunk.len()).saturating_sub(max_bytes);
    if overflow > 0 {
        buf.drain(..overflow);
    }
    buf.extend(chunk);
}

fn drain_complete_lines(pending: &mut Vec<u8>, emitter: &LiveLineEmitter) {
    let mut start = 0;
    for (idx, &byte) in pending.iter().enumerate() {
        if byte == b'\n' || byte == b'\r' {
            if idx > start {
                emitter.emit_raw_bytes(&pending[start..idx]);
            }
            start = idx + 1;
        }
    }
    if start > 0 {
        pending.drain(..start);
    }
    if pending.len() >= MAX_STREAM_LINE_BYTES {
        emitter.emit_raw_bytes(pending);
        pending.clear();
    }
}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
    live_emitter: Option<LiveLineEmitter>,
) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut captured = VecDeque::new();
        let mut pending = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    push_bounded_tail(&mut captured, chunk, max_bytes);
                    if let Some(ref emitter) = live_emitter {
                        pending.extend_from_slice(chunk);
                        drain_complete_lines(&mut pending, emitter);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if let Some(ref emitter) = live_emitter {
            if !pending.is_empty() {
                emitter.emit_raw_bytes(&pending);
            }
        }
        Ok(captured.into_iter().collect())
    })
}

fn join_reader(
    handle: Option<std::thread::JoinHandle<std::io::Result<Vec<u8>>>>,
    stream_name: &str,
) -> Result<Vec<u8>, ShellRunError> {
    let Some(h) = handle else {
        return Ok(Vec::new());
    };
    match h.join() {
        Ok(Ok(bytes)) => Ok(bytes),
        Ok(Err(err)) => Err(ShellRunError::PipeRead(format!(
            "failed reading {stream_name}: {err}"
        ))),
        Err(_) => Err(ShellRunError::PipeRead(format!(
            "thread reading {stream_name} panicked"
        ))),
    }
}

fn run_shell_with_timeout(
    command: &str,
    cwd: &Path,
    timeout: Duration,
    live_emitter: Option<LiveLineEmitter>,
) -> Result<ShellRunOutcome, ShellRunError> {
    let mut cmd = Command::new("sh");
    cmd.arg("-c")
        .arg(command)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let started = Instant::now();
    let mut child = cmd.spawn().map_err(ShellRunError::Spawn)?;
    let pid = child.id();

    let stdout_handle = child
        .stdout
        .take()
        .map(|out| spawn_bounded_reader(out, MAX_CAPTURE_BYTES, live_emitter.clone()));
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| spawn_bounded_reader(err, MAX_CAPTURE_BYTES, live_emitter));

    let deadline = started + timeout;
    let mut poll = Duration::from_millis(5);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    kill_process_group(pid);
                    let _ = child.kill();
                    let _ = child.wait();
                    let stdout_res = join_reader(stdout_handle, "stdout");
                    let stderr_res = join_reader(stderr_handle, "stderr");
                    let stdout = stdout_res?;
                    let stderr = stderr_res?;
                    return Ok(ShellRunOutcome::TimedOut { stdout, stderr });
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(poll.min(remaining));
                poll = (poll * 2).min(Duration::from_millis(50));
            }
            Err(err) => {
                kill_process_group(pid);
                let _ = child.kill();
                let _ = child.wait();
                if let Some(h) = stdout_handle {
                    let _ = h.join();
                }
                if let Some(h) = stderr_handle {
                    let _ = h.join();
                }
                return Err(ShellRunError::Wait(err));
            }
        }
    };

    let stdout_res = join_reader(stdout_handle, "stdout");
    let stderr_res = join_reader(stderr_handle, "stderr");
    let stdout = stdout_res?;
    let stderr = stderr_res?;
    Ok(ShellRunOutcome::Exited {
        status,
        stdout,
        stderr,
    })
}

fn format_duration(duration: Duration) -> String {
    if duration.as_secs() > 0 && duration.subsec_millis() == 0 {
        format!("{}s", duration.as_secs())
    } else if duration.as_secs() > 0 {
        format!("{:.1}s", duration.as_secs_f64())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

fn format_exit_status(status: ExitStatus) -> String {
    status
        .code()
        .map(|c| format!("exit code {c}"))
        .unwrap_or_else(|| "terminated by signal".to_string())
}

fn redact_token_prefix(text: &str, prefix: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find(prefix) {
        out.push_str(&rest[..idx]);
        let after = &rest[idx + prefix.len()..];
        let token_len = after
            .bytes()
            .take_while(|b| {
                !b.is_ascii_whitespace() && !matches!(b, b'"' | b'\'' | b',' | b';' | b')')
            })
            .count();
        if token_len > 0 {
            out.push_str("[redacted]");
            rest = &after[token_len..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn redact_with_redactor(redactor: &blyte_agent::redact::Redactor, raw: &str) -> String {
    let mut text = redactor.apply(raw);
    for prefix in ["ya29.", "Bearer ", "bearer "] {
        text = redact_token_prefix(&text, prefix);
    }
    text
}

fn build_redactor(cwd: &Path) -> Result<blyte_agent::redact::Redactor, String> {
    blyte_agent::redact::Redactor::for_root(cwd)
        .map_err(|err| format!("failed to initialize secret redactor: {err}"))
}

fn redact_output(raw: &str, cwd: &Path) -> Result<String, String> {
    let redactor = build_redactor(cwd)?;
    Ok(redact_with_redactor(&redactor, raw))
}

fn truncate_collapsed(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for (idx, ch) in collapsed.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    out
}

fn tail_collapsed(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let total = collapsed.chars().count();
    if total <= max_chars {
        return collapsed;
    }
    let skip = total - max_chars;
    let mut out = String::with_capacity(max_chars + 3);
    out.push('…');
    out.extend(collapsed.chars().skip(skip));
    out
}

fn summarize_output(stderr: &[u8], stdout: &[u8], cwd: &Path) -> Result<String, String> {
    let raw_stderr = String::from_utf8_lossy(stderr);
    let raw_stdout = String::from_utf8_lossy(stdout);
    let chosen = if !raw_stderr.trim().is_empty() {
        raw_stderr.as_ref()
    } else if !raw_stdout.trim().is_empty() {
        raw_stdout.as_ref()
    } else {
        return Ok(String::new());
    };
    let redacted = redact_output(chosen, cwd)?;
    Ok(truncate_collapsed(&redacted, MAX_SUMMARY_CHARS))
}

fn summarize_output_with_redactor(
    stderr: &[u8],
    stdout: &[u8],
    redactor_res: &Result<blyte_agent::redact::Redactor, String>,
) -> Result<String, String> {
    let raw_stderr = String::from_utf8_lossy(stderr);
    let raw_stdout = String::from_utf8_lossy(stdout);
    let chosen = if !raw_stderr.trim().is_empty() {
        raw_stderr.as_ref()
    } else if !raw_stdout.trim().is_empty() {
        raw_stdout.as_ref()
    } else {
        return Ok(String::new());
    };
    let redactor = redactor_res.as_ref().map_err(Clone::clone)?;
    let redacted = redact_with_redactor(redactor, chosen);
    Ok(truncate_collapsed(&redacted, MAX_SUMMARY_CHARS))
}

fn summarize_timeout_output(
    stderr: &[u8],
    stdout: &[u8],
    redactor_res: &Result<blyte_agent::redact::Redactor, String>,
) -> Result<String, String> {
    let raw_stdout = String::from_utf8_lossy(stdout);
    let raw_stderr = String::from_utf8_lossy(stderr);
    let out_trimmed = raw_stdout.trim();
    let err_trimmed = raw_stderr.trim();
    let combined = match (out_trimmed.is_empty(), err_trimmed.is_empty()) {
        (true, true) => return Ok(String::new()),
        (false, true) => out_trimmed.to_string(),
        (true, false) => err_trimmed.to_string(),
        (false, false) => format!("{out_trimmed}\n{err_trimmed}"),
    };
    let redactor = redactor_res.as_ref().map_err(Clone::clone)?;
    let redacted = redact_with_redactor(redactor, &combined);
    Ok(tail_collapsed(&redacted, MAX_SUMMARY_CHARS))
}

/// Runs a custom CLI authentication check command via `sh -c` in `cwd` with a bounded timeout.
pub fn run_custom_auth_check(cfg: &CustomAuthCheckConfig, cwd: &Path) -> CustomAuthCheckResult {
    let name = cfg.name.clone();
    let login_command = cfg.login.trim().to_string();
    let can_reauth = !login_command.is_empty();

    if cfg.check.trim().is_empty() {
        return CustomAuthCheckResult {
            name,
            healthy: false,
            message: format!("auth check `{}` has an empty check command", cfg.name),
            login_command,
            can_reauth,
        };
    }

    let timeout = cfg.effective_timeout();
    match run_shell_with_timeout(&cfg.check, cwd, timeout, None) {
        Ok(ShellRunOutcome::Exited { status, .. }) if status.success() => CustomAuthCheckResult {
            name,
            healthy: true,
            message: String::new(),
            login_command,
            can_reauth,
        },
        Ok(ShellRunOutcome::Exited {
            status,
            stdout,
            stderr,
        }) => {
            let code = format_exit_status(status);
            let message = match summarize_output(&stderr, &stdout, cwd) {
                Ok(summary) if summary.is_empty() => {
                    format!("auth check `{}` failed ({code})", cfg.name)
                }
                Ok(summary) => summary,
                Err(err) => format!(
                    "auth check `{}` failed ({code}); output withheld: {err}",
                    cfg.name
                ),
            };
            CustomAuthCheckResult {
                name,
                healthy: false,
                message,
                login_command,
                can_reauth,
            }
        }
        Ok(ShellRunOutcome::TimedOut { .. }) => CustomAuthCheckResult {
            name,
            healthy: false,
            message: format!(
                "auth check `{}` timed out after {}",
                cfg.name,
                format_duration(timeout)
            ),
            login_command,
            can_reauth,
        },
        Err(ShellRunError::Spawn(err)) => CustomAuthCheckResult {
            name,
            healthy: false,
            message: format!("failed to start auth check `{}`: {err}", cfg.name),
            login_command,
            can_reauth,
        },
        Err(ShellRunError::Wait(err)) => CustomAuthCheckResult {
            name,
            healthy: false,
            message: format!("failed waiting for auth check `{}`: {err}", cfg.name),
            login_command,
            can_reauth,
        },
        Err(ShellRunError::PipeRead(detail)) => CustomAuthCheckResult {
            name,
            healthy: false,
            message: format!("auth check `{}` output error: {detail}", cfg.name),
            login_command,
            can_reauth,
        },
    }
}

/// Runs a custom CLI re-authentication login command via `sh -c` in `cwd` with a bounded timeout.
pub fn run_custom_auth_login(
    cfg: &CustomAuthCheckConfig,
    cwd: &Path,
    timeout: Duration,
) -> Result<(), String> {
    run_custom_auth_login_streaming(cfg, cwd, timeout, |_| {})
}

/// Runs a custom CLI re-authentication login command via `sh -c` in `cwd` with a bounded timeout,
/// streaming each redacted stdout/stderr line incrementally to `on_line` as it arrives.
pub fn run_custom_auth_login_streaming<F>(
    cfg: &CustomAuthCheckConfig,
    cwd: &Path,
    timeout: Duration,
    on_line: F,
) -> Result<(), String>
where
    F: FnMut(&str) + Send + 'static,
{
    if cfg.login.trim().is_empty() {
        return Err(format!(
            "auth check `{}` has no login command configured",
            cfg.name
        ));
    }

    let redactor_res = build_redactor(cwd);
    let live_emitter = redactor_res.as_ref().ok().map(|redactor| LiveLineEmitter {
        redactor: Arc::new(redactor.clone()),
        callback: Arc::new(Mutex::new(on_line)),
    });

    match run_shell_with_timeout(&cfg.login, cwd, timeout, live_emitter) {
        Ok(ShellRunOutcome::Exited { status, .. }) if status.success() => Ok(()),
        Ok(ShellRunOutcome::Exited {
            status,
            stdout,
            stderr,
        }) => {
            let code = format_exit_status(status);
            match summarize_output_with_redactor(&stderr, &stdout, &redactor_res) {
                Ok(summary) if summary.is_empty() => {
                    Err(format!("login command for `{}` failed ({code})", cfg.name))
                }
                Ok(summary) => Err(format!(
                    "login command for `{}` failed ({code}): {summary}",
                    cfg.name
                )),
                Err(err) => Err(format!(
                    "login command for `{}` failed ({code}); output withheld: {err}",
                    cfg.name
                )),
            }
        }
        Ok(ShellRunOutcome::TimedOut { stdout, stderr }) => {
            let duration = format_duration(timeout);
            match summarize_timeout_output(&stderr, &stdout, &redactor_res) {
                Ok(summary) if summary.is_empty() => Err(format!(
                    "login command for `{}` timed out after {duration}",
                    cfg.name
                )),
                Ok(summary) => Err(format!(
                    "login command for `{}` timed out after {duration}: {summary}",
                    cfg.name
                )),
                Err(err) => Err(format!(
                    "login command for `{}` timed out after {duration}; output withheld: {err}",
                    cfg.name
                )),
            }
        }
        Err(ShellRunError::Spawn(err)) => Err(format!(
            "failed to start login command for `{}`: {err}",
            cfg.name
        )),
        Err(ShellRunError::Wait(err)) => Err(format!(
            "failed waiting for login command for `{}`: {err}",
            cfg.name
        )),
        Err(ShellRunError::PipeRead(detail)) => Err(format!(
            "login command for `{}` output error: {detail}",
            cfg.name
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingReader;

    impl Read for FailingReader {
        fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("simulated pipe read failure"))
        }
    }

    #[test]
    fn join_reader_surfaces_pipe_read_error() {
        let handle = spawn_bounded_reader(FailingReader, MAX_CAPTURE_BYTES, None);
        let err = match join_reader(Some(handle), "stderr") {
            Err(ShellRunError::PipeRead(detail)) => detail,
            Ok(_) => panic!("expected pipe read error"),
            Err(_) => panic!("expected ShellRunError::PipeRead"),
        };
        assert!(
            err.contains("stderr") && err.contains("simulated pipe read failure"),
            "expected stream name and error detail, got: {err}"
        );
    }

    #[test]
    fn join_reader_surfaces_panicked_reader_thread() {
        let handle = std::thread::spawn(|| -> std::io::Result<Vec<u8>> {
            panic!("simulated reader panic");
        });
        let err = match join_reader(Some(handle), "stdout") {
            Err(ShellRunError::PipeRead(detail)) => detail,
            Ok(_) => panic!("expected reader panic error"),
            Err(_) => panic!("expected ShellRunError::PipeRead"),
        };
        assert!(
            err.contains("stdout") && err.contains("panicked"),
            "expected stream name and panic detail, got: {err}"
        );
    }
}
