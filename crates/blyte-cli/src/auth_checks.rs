//! Deterministic CLI authentication check and login command runner for `[[surface.auth_checks]]`.

use std::io::Read;
use std::path::Path;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

use crate::config::CustomAuthCheckConfig;

/// Default timeout for running a custom CLI re-authentication login command (5 minutes).
pub const DEFAULT_AUTH_LOGIN_TIMEOUT: Duration = Duration::from_secs(300);

const MAX_CAPTURE_BYTES: usize = 64 * 1024;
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
    TimedOut,
}

enum ShellRunError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
    PipeRead(String),
}

#[cfg(unix)]
fn kill_process_group(pid: u32) {
    // SAFETY: `pid` is the leader of the child process group created via `setpgid(0, 0)`.
    unsafe {
        libc::killpg(pid as libc::pid_t, libc::SIGKILL);
    }
}

#[cfg(not(unix))]
fn kill_process_group(_pid: u32) {}

fn spawn_bounded_reader<R: Read + Send + 'static>(
    mut reader: R,
    max_bytes: usize,
) -> std::thread::JoinHandle<std::io::Result<Vec<u8>>> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if captured.len() < max_bytes {
                        let keep = (max_bytes - captured.len()).min(n);
                        captured.extend_from_slice(&buf[..keep]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(captured)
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
        // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the shell and its descendants for timeout cleanup.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }

    let started = Instant::now();
    let mut child = cmd.spawn().map_err(ShellRunError::Spawn)?;
    let pid = child.id();

    let stdout_handle = child
        .stdout
        .take()
        .map(|out| spawn_bounded_reader(out, MAX_CAPTURE_BYTES));
    let stderr_handle = child
        .stderr
        .take()
        .map(|err| spawn_bounded_reader(err, MAX_CAPTURE_BYTES));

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
                    if let Some(h) = stdout_handle {
                        let _ = h.join();
                    }
                    if let Some(h) = stderr_handle {
                        let _ = h.join();
                    }
                    return Ok(ShellRunOutcome::TimedOut);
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

    let stdout = join_reader(stdout_handle, "stdout")?;
    let stderr = join_reader(stderr_handle, "stderr")?;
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

fn env_secret_pairs() -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    for &name in blyte_agent::shell::HARNESS_ENV {
        if let Some(value) = std::env::var_os(name) {
            pairs.push((name.to_string(), value.to_string_lossy().into_owned()));
        }
    }
    for name in blyte_agent::shell::withheld_env() {
        if let Some(value) = std::env::var_os(&name) {
            pairs.push((name, value.to_string_lossy().into_owned()));
        }
    }
    pairs
}

fn redact_output(raw: &str, cwd: &Path) -> String {
    let redactor = blyte_agent::redact::Redactor::for_root(cwd)
        .unwrap_or_else(|_| blyte_agent::redact::Redactor::from_pairs(env_secret_pairs()));
    let mut text = redactor.apply(raw);
    for prefix in ["ya29.", "Bearer ", "bearer "] {
        text = redact_token_prefix(&text, prefix);
    }
    text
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

fn summarize_output(stderr: &[u8], stdout: &[u8], cwd: &Path) -> String {
    let raw_stderr = String::from_utf8_lossy(stderr);
    let raw_stdout = String::from_utf8_lossy(stdout);
    let chosen = if !raw_stderr.trim().is_empty() {
        raw_stderr.as_ref()
    } else if !raw_stdout.trim().is_empty() {
        raw_stdout.as_ref()
    } else {
        return String::new();
    };
    let redacted = redact_output(chosen, cwd);
    truncate_collapsed(&redacted, MAX_SUMMARY_CHARS)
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
    match run_shell_with_timeout(&cfg.check, cwd, timeout) {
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
            let summary = summarize_output(&stderr, &stdout, cwd);
            let message = if summary.is_empty() {
                format!(
                    "auth check `{}` failed ({})",
                    cfg.name,
                    format_exit_status(status)
                )
            } else {
                summary
            };
            CustomAuthCheckResult {
                name,
                healthy: false,
                message,
                login_command,
                can_reauth,
            }
        }
        Ok(ShellRunOutcome::TimedOut) => CustomAuthCheckResult {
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
    if cfg.login.trim().is_empty() {
        return Err(format!(
            "auth check `{}` has no login command configured",
            cfg.name
        ));
    }

    match run_shell_with_timeout(&cfg.login, cwd, timeout) {
        Ok(ShellRunOutcome::Exited { status, .. }) if status.success() => Ok(()),
        Ok(ShellRunOutcome::Exited {
            status,
            stdout,
            stderr,
        }) => {
            let summary = summarize_output(&stderr, &stdout, cwd);
            let code = format_exit_status(status);
            if summary.is_empty() {
                Err(format!("login command for `{}` failed ({code})", cfg.name))
            } else {
                Err(format!(
                    "login command for `{}` failed ({code}): {summary}",
                    cfg.name
                ))
            }
        }
        Ok(ShellRunOutcome::TimedOut) => Err(format!(
            "login command for `{}` timed out after {}",
            cfg.name,
            format_duration(timeout)
        )),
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
