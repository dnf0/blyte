//! Where commands actually run. A seam, not a hardcoded `bash -lc`.
//!
//! # Why this is a trait
//!
//! The model-facing `bash` tool must mean the same thing regardless of whether execution lands
//! on the host, inside a container, or on another machine. Baking the target into the tool --
//! or worse, into the prompt -- is how the previous harness produced its most expensive class
//! of bug: dependencies lived in a container, the worker was *told in prose* to reach them via
//! `./run-in-container`, and when that instruction went missing it edited the host while its
//! verification ran in the sandbox. Nothing was wrong with the tool; the environment was a
//! convention rather than a property.
//!
//! With a seam there is nothing to instruct and nothing to forget. A deployment composes the
//! executor; the model sees `bash` either way. This is the shape DeepSeek's harness settled on
//! (`ctx.shell` backed by `bash-local` or `bash-sandbox`, `ctx.sandbox` by `sandbox-local` or
//! `sandbox-ssh`) and it is right for the same reason.
//!
//! It also makes the environment probe honest: [`Shell::available_binaries`] runs *through* the
//! executor, so a container deployment reports what is reachable inside the container rather
//! than what happens to be installed on the host.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use crate::sandbox::Profile;

/// Variables the harness itself uses, never passed to the commands it runs: provider credentials
/// (the model could otherwise read them with `env`) and blyte's own configuration (a
/// `BLYTE_MODEL` in the environment broke the repository's provider tests). Every variable named
/// `BLYTE_*` is removed as well, except [`KEPT_BLYTE_ENV`]: an interactive session's id and the
/// surface's id and name, which the dispatches it starts must inherit so the usage log can
/// attribute them. Container commands never inherit the host environment.
pub const HARNESS_ENV: &[&str] = &[
    "GEMINI_API_KEY",
    "GOOGLE_API_KEY",
    "ANTHROPIC_API_KEY",
    "OLLAMA_API_KEY",
    "OLLAMA_HOST",
    "OPENAI_API_KEY",
    "OPENAI_BASE_URL",
    "OPENROUTER_API_KEY",
];

/// `BLYTE_*` variables that commands inherit so the usage log can attribute runs to their session
/// and surface.
pub const KEPT_BLYTE_ENV: &[&str] = &["BLYTE_SESSION", "BLYTE_SURFACE_ID", "BLYTE_SURFACE_NAME"];

const CREDENTIAL_SEGMENTS: &[&str] = &[
    "TOKEN",
    "SECRET",
    "SECRETS",
    "PASSWORD",
    "PASSWD",
    "PASS",
    "KEY",
    "CREDENTIAL",
    "CREDENTIALS",
    "AUTH",
    "COOKIE",
    "SESSION",
];

/// Whole names that select credentials without looking like one: the AWS profile variables pick a
/// profile in ~/.aws, which the sandbox denies (a passed profile makes boto fail on it).
const CREDENTIAL_NAMES: &[&str] = &[
    "AWS_PROFILE",
    "AWS_DEFAULT_PROFILE",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
];

static PASS_ENV: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();

/// True when the upper-cased name is one of `CREDENTIAL_NAMES`, or, split on `_`,
/// has a credential segment, or the value contains a URL with inline credentials.
pub fn credential_like(name: &str, value: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    if CREDENTIAL_NAMES.contains(&upper.as_str()) {
        return true;
    }
    if upper
        .split('_')
        .any(|seg| CREDENTIAL_SEGMENTS.contains(&seg))
    {
        return true;
    }
    has_inline_credentials(value)
}

fn has_inline_credentials(value: &str) -> bool {
    let mut rest = value;
    while let Some(idx) = rest.find("://") {
        let after_scheme = &rest[idx + 3..];
        let len = after_scheme
            .find(|c: char| c == '/' || c.is_whitespace())
            .unwrap_or(after_scheme.len());
        let authority_prefix = &after_scheme[..len];
        if let Some((userinfo, _)) = authority_prefix.split_once('@') {
            if let Some((_user, pass)) = userinfo.split_once(':') {
                if !pass.is_empty() {
                    return true;
                }
            }
        }
        rest = after_scheme;
    }
    false
}

/// Process-wide allow-list of environment variable names to keep even if they look like credentials.
///
/// Calling this a second time is a no-op.
pub fn set_pass_env(names: Vec<String>) {
    let _ = PASS_ENV.set(names);
}

/// Returns true when `name` is in the process-wide pass-through list set by [`set_pass_env`].
pub fn is_pass_env(name: &str) -> bool {
    PASS_ENV
        .get()
        .is_some_and(|passed| passed.iter().any(|p| p == name))
}

/// The sorted names of current process environment variables withheld by the credential filter.
pub fn withheld_env() -> Vec<String> {
    let mut withheld = Vec::new();
    for (key, val) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if HARNESS_ENV.iter().any(|&h| h == name.as_ref()) {
            continue;
        }
        if name.starts_with("BLYTE_") {
            continue;
        }
        if is_pass_env(&name) {
            continue;
        }
        let value = val.to_string_lossy();
        if credential_like(&name, &value) {
            withheld.push(name.into_owned());
        }
    }
    withheld.sort();
    withheld.dedup();
    withheld
}

pub const MODEL_SHELL_ENV: &str = "BLYTE_MODEL_SHELL";

pub fn model_shell_refusal_message(command: &str) -> String {
    format!(
        "error: blyte {command} writes a record only the user or the harness may write, and cannot be run from a model's shell"
    )
}

/// Remove blyte's own variables (the model API keys and `BLYTE_*`, except [`KEPT_BLYTE_ENV`]) from
/// a command about to run on this machine.
pub fn scrub_harness(cmd: &mut Command) {
    cmd.env_remove(MODEL_SHELL_ENV);
    for name in HARNESS_ENV {
        cmd.env_remove(name);
    }
    for (name, _) in std::env::vars_os() {
        let n = name.to_string_lossy();
        if n.starts_with("BLYTE_") && !KEPT_BLYTE_ENV.contains(&n.as_ref()) {
            cmd.env_remove(&name);
        }
    }
}

/// Remove the harness's own variables and credential-looking variables from a command about to run on this machine.
fn scrub(cmd: &mut Command) {
    scrub_harness(cmd);
    for name in withheld_env() {
        cmd.env_remove(name);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Output {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: i32,
}

impl Output {
    /// stdout and stderr as the model should see them: interleaved is not reconstructable
    /// after the fact, so stdout first then stderr, which is how a terminal usually reads.
    pub fn merged(&self) -> String {
        format!("{}{}", self.stdout, self.stderr)
    }
}

pub trait Shell: Send + Sync {
    /// Run a command to completion. Blocking by contract -- see `tools` for why.
    fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String>;

    /// Run a command the **model** issued. Where the executor keeps a persistent session, its
    /// `cd` and `export` carry over to the model's next command, as in a terminal. The default
    /// is `exec`: a fresh process in `cwd`.
    fn exec_user(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        self.exec(command, cwd, timeout)
    }

    fn exec_host(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let _ = (command, cwd, timeout);
        Err("this shell cannot run a command outside the sandbox".into())
    }

    /// Builds a [`Command`] to run a model-issued shell command in the background.
    ///
    /// When `unsandboxed` is `true`, builds a host command outside the sandbox (matching
    /// [`Self::exec_host`]); otherwise applies the shell's sandbox, environment, and working
    /// directory rules (matching [`Self::exec_user`]).
    fn build_background_command(
        &self,
        command: &str,
        cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        let _ = (command, cwd, unsandboxed);
        Err("this shell does not support background commands".into())
    }

    /// Human-readable description of where commands land, for the system prompt.
    /// A worker that knows it is inside a container does not go looking for the host.
    fn describe(&self) -> String;

    /// Which binaries exist **in the execution environment**, not on the conversation model's host.
    fn available_binaries(
        &self,
        cwd: &Path,
        candidates: &[&'static str],
    ) -> Result<Vec<String>, String> {
        // One probe rather than N: a remote or containerised shell pays a round trip per call,
        // and sixteen of them before the first turn is a poor way to start.
        let probe = if candidates.is_empty() {
            "true".to_string()
        } else {
            candidates
                .iter()
                .map(|b| format!("if command -v {b} >/dev/null 2>&1; then echo {b}; fi"))
                .collect::<Vec<_>>()
                .join("; ")
        };
        let o = self
            .exec(&probe, cwd, Duration::from_secs(30))
            .map_err(|e| format!("environment probe `{probe}` failed: {e}"))?;
        if o.exit_code != 0 {
            let detail = o.stderr.trim();
            return Err(if detail.is_empty() {
                format!(
                    "environment probe `{probe}` failed with exit status {}",
                    o.exit_code
                )
            } else {
                format!(
                    "environment probe `{probe}` failed with exit status {}: {detail}",
                    o.exit_code
                )
            });
        }
        Ok(o.stdout
            .lines()
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty())
            .collect())
    }
}

/// Cooperative cancellation handle that terminates an active command's process group.
#[derive(Debug, Default)]
pub struct CancelHandle {
    cancelled: AtomicBool,
    active_pgid: Mutex<Option<i32>>,
}

impl CancelHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }

    pub fn flag(&self) -> &AtomicBool {
        &self.cancelled
    }

    pub fn cancel(&self) {
        let pgid = {
            let guard = self.active_pgid.lock().unwrap_or_else(|e| e.into_inner());
            self.cancelled.store(true, Ordering::SeqCst);
            *guard
        };
        #[cfg(unix)]
        if let Some(pgid) = pgid {
            if pgid > 0 {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        #[cfg(not(unix))]
        let _ = pgid;
    }

    fn register_pgid(&self, pgid: i32) -> bool {
        let mut guard = self.active_pgid.lock().unwrap_or_else(|e| e.into_inner());
        if self.cancelled.load(Ordering::SeqCst) {
            return false;
        }
        *guard = Some(pgid);
        true
    }

    fn clear_pgid(&self) {
        let mut guard = self.active_pgid.lock().unwrap_or_else(|e| e.into_inner());
        *guard = None;
    }
}

#[cfg(unix)]
fn kill_pgid(pgid: i32) {
    if pgid > 0 {
        // SAFETY: negative pid targets the process group created via `process_group(0)`.
        unsafe {
            libc::kill(-pgid, libc::SIGKILL);
        }
    }
}

#[cfg(not(unix))]
fn kill_pgid(_pgid: i32) {}

fn kill_child_group(child: &mut Child) {
    #[cfg(unix)]
    {
        let pgid = child.id() as i32;
        if pgid > 0 {
            kill_pgid(pgid);
        } else {
            let _ = child.kill();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = child.kill();
    }
    let _ = child.wait();
}

struct PgidGuard<'a>(&'a CancelHandle);

impl Drop for PgidGuard<'_> {
    fn drop(&mut self) {
        self.0.clear_pgid();
    }
}

const PIPE_EOF_GRACE: Duration = Duration::from_millis(500);
const PIPE_EOF_MIN_GRACE: Duration = Duration::from_millis(50);
const PIPE_KILL_DRAIN: Duration = Duration::from_millis(200);
const LINGERING_PIPES_NOTE: &str =
    "\n[blyte: closed lingering stdout/stderr pipes after command exit]";
const PIPE_LOCK_POISONED: &str = "command pipe buffer lock poisoned";

#[derive(Default)]
struct PipeBuffers {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    stdout_eof: bool,
    stderr_eof: bool,
    closed: bool,
}

fn lock_pipe_buffers(
    pipes: &(Mutex<PipeBuffers>, Condvar),
) -> Result<std::sync::MutexGuard<'_, PipeBuffers>, String> {
    pipes.0.lock().map_err(|_| PIPE_LOCK_POISONED.to_string())
}

fn close_pipe_buffers(pipes: &(Mutex<PipeBuffers>, Condvar)) -> Result<(), String> {
    let mut guard = lock_pipe_buffers(pipes)?;
    guard.closed = true;
    Ok(())
}

fn take_pipe_buffers(
    pipes: &(Mutex<PipeBuffers>, Condvar),
) -> Result<(Vec<u8>, Vec<u8>, bool, bool), String> {
    let mut guard = lock_pipe_buffers(pipes)?;
    guard.closed = true;
    Ok((
        std::mem::take(&mut guard.stdout),
        std::mem::take(&mut guard.stderr),
        guard.stdout_eof,
        guard.stderr_eof,
    ))
}

fn spawn_pipe_reader<R: Read + Send + 'static>(
    mut reader: R,
    pipes: Arc<(Mutex<PipeBuffers>, Condvar)>,
    is_stdout: bool,
) -> std::thread::JoinHandle<Result<(), String>> {
    std::thread::spawn(move || {
        let mut chunk = vec![0u8; 64 * 1024];
        loop {
            match reader.read(&mut chunk) {
                Ok(0) => {
                    let mut guard = lock_pipe_buffers(&pipes).inspect_err(|_| {
                        pipes.1.notify_all();
                    })?;
                    if is_stdout {
                        guard.stdout_eof = true;
                    } else {
                        guard.stderr_eof = true;
                    }
                    pipes.1.notify_all();
                    return Ok(());
                }
                Ok(n) => {
                    let mut guard = lock_pipe_buffers(&pipes).inspect_err(|_| {
                        pipes.1.notify_all();
                    })?;
                    if guard.closed {
                        return Ok(());
                    }
                    if is_stdout {
                        guard.stdout.extend_from_slice(&chunk[..n]);
                    } else {
                        guard.stderr.extend_from_slice(&chunk[..n]);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => {
                    let mut guard = lock_pipe_buffers(&pipes).inspect_err(|_| {
                        pipes.1.notify_all();
                    })?;
                    if is_stdout {
                        guard.stdout_eof = true;
                    } else {
                        guard.stderr_eof = true;
                    }
                    pipes.1.notify_all();
                    return Ok(());
                }
            }
        }
    })
}

fn wait_for_pipes_eof(
    pipes: &(Mutex<PipeBuffers>, Condvar),
    max_wait: Duration,
    cancel: Option<&CancelHandle>,
) -> Result<bool, String> {
    let (_, cvar) = pipes;
    let deadline = Instant::now() + max_wait;
    let mut poll = POLL_START;
    let mut guard = lock_pipe_buffers(pipes)?;
    loop {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Ok(false);
        }
        if guard.stdout_eof && guard.stderr_eof {
            return Ok(true);
        }
        let now = Instant::now();
        if now >= deadline {
            return Ok(false);
        }
        let remaining = deadline.saturating_duration_since(now);
        let wait = if cancel.is_some() {
            let (w, next) = poll_backoff(poll, remaining);
            poll = next;
            w
        } else {
            remaining
        };
        let (g, _) = cvar
            .wait_timeout(guard, wait)
            .map_err(|_| PIPE_LOCK_POISONED.to_string())?;
        guard = g;
    }
}

pub const POLL_START: Duration = Duration::from_millis(1);

/// How long to sleep before checking a child again, and the interval to use next time:
/// 1 ms doubling to 50 ms, never longer than the time left before the deadline.
pub fn poll_backoff(current: Duration, remaining: Duration) -> (Duration, Duration) {
    (
        current.min(remaining),
        (current * 2).min(Duration::from_millis(50)),
    )
}

/// Executes a command with timeout enforcement, pipe draining, and process group isolation.
///
/// # Arguments
///
/// * `cmd` - The prepared [`Command`] ready to be configured and spawned.
/// * `timeout` - Maximum duration allowed before the process and its descendants are terminated.
///
/// # Returns
///
/// Returns an [`Output`] containing collected stdout, stderr, and the process exit code,
/// or an error message if the process cannot be spawned or waited on. On timeout, returns
/// exit code 124 with a notice appended to stderr.
fn exec_command(cmd: Command, timeout: Duration) -> Result<Output, String> {
    exec_command_cancellable(cmd, timeout, None)
}

fn exec_command_cancellable(
    mut cmd: Command,
    timeout: Duration,
    cancel: Option<&CancelHandle>,
) -> Result<Output, String> {
    if cancel.is_some_and(CancelHandle::is_cancelled) {
        return Err("command cancelled".into());
    }

    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let program = cmd.get_program().to_string_lossy().into_owned();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("cannot run command `{program}`: {e}"))?;

    let pgid = child.id() as i32;
    let _pgid_guard = if let Some(handle) = cancel {
        if !handle.register_pgid(pgid) {
            kill_child_group(&mut child);
            return Err("command cancelled".into());
        }
        Some(PgidGuard(handle))
    } else {
        None
    };

    let so = child.stdout.take().ok_or("no stdout")?;
    let se = child.stderr.take().ok_or("no stderr")?;
    let pipes = Arc::new((Mutex::new(PipeBuffers::default()), Condvar::new()));
    let t_out = spawn_pipe_reader(so, Arc::clone(&pipes), true);
    let t_err = spawn_pipe_reader(se, Arc::clone(&pipes), false);

    let deadline = Instant::now() + timeout;
    let mut poll = POLL_START;
    let mut was_cancelled = false;
    let status = loop {
        match child.try_wait().map_err(|e| format!("wait failed: {e}"))? {
            Some(s) => break Some(s),
            None if cancel.is_some_and(CancelHandle::is_cancelled) => {
                was_cancelled = true;
                kill_child_group(&mut child);
                break None;
            }
            None if Instant::now() >= deadline => {
                kill_child_group(&mut child);
                break None;
            }
            None => {
                let remaining = deadline.saturating_duration_since(Instant::now());
                let (sleep, next) = poll_backoff(poll, remaining);
                std::thread::sleep(sleep);
                poll = next;
            }
        }
    };

    if was_cancelled || cancel.is_some_and(CancelHandle::is_cancelled) {
        kill_pgid(pgid);
        close_pipe_buffers(&pipes)?;
        return Err("command cancelled".into());
    }

    let mut pipes_were_lingering = false;
    match status {
        Some(_) => {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let min_grace = PIPE_EOF_MIN_GRACE.min(timeout);
            let grace = remaining.clamp(min_grace, PIPE_EOF_GRACE);
            if !wait_for_pipes_eof(&pipes, grace, cancel)?
                && !cancel.is_some_and(CancelHandle::is_cancelled)
            {
                pipes_were_lingering = true;
                kill_pgid(pgid);
                wait_for_pipes_eof(&pipes, PIPE_KILL_DRAIN, cancel)?;
            }
        }
        None => {
            wait_for_pipes_eof(&pipes, PIPE_KILL_DRAIN, cancel)?;
        }
    }

    if cancel.is_some_and(CancelHandle::is_cancelled) {
        kill_pgid(pgid);
        close_pipe_buffers(&pipes)?;
        return Err("command cancelled".into());
    }

    let (stdout_bytes, stderr_bytes, stdout_eof, stderr_eof) = take_pipe_buffers(&pipes)?;

    if stdout_eof {
        t_out
            .join()
            .map_err(|_| "command stdout reader thread panicked".to_string())??;
    }
    if stderr_eof {
        t_err
            .join()
            .map_err(|_| "command stderr reader thread panicked".to_string())??;
    }

    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let mut stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

    match status {
        Some(s) => {
            if pipes_were_lingering {
                stderr.push_str(LINGERING_PIPES_NOTE);
            }
            Ok(Output {
                stdout,
                stderr,
                exit_code: s.code().unwrap_or(-1),
            })
        }
        None => Ok(Output {
            stdout,
            stderr: format!("{stderr}\n[killed by blyte after {}s]", timeout.as_secs()),
            exit_code: 124,
        }),
    }
}

/// Default scheduling niceness applied to background build and check subprocesses.
pub const BACKGROUND_NICE_PRIORITY: i32 = 10;

#[cfg(unix)]
fn find_nice_binary() -> Option<&'static Path> {
    const CANDIDATES: &[&str] = &["/usr/bin/nice", "/bin/nice"];
    CANDIDATES.iter().map(Path::new).find(|p| p.is_file())
}

/// Builds a [`Command`] that executes `program` at an increased Unix scheduling niceness.
///
/// On Unix, when `nice > 0` and a system `nice` binary (`/usr/bin/nice` or `/bin/nice`) is
/// present, wraps `program` via `nice -n <nice> <program>` so child spawning stays
/// `posix_spawn`-safe without `pre_exec` hooks. Falls back directly to `Command::new(program)`
/// when `nice <= 0`, on non-Unix platforms, or if no system `nice` binary is available.
pub fn nice_command(program: impl AsRef<std::ffi::OsStr>, nice: i32) -> Command {
    #[cfg(unix)]
    if nice > 0 {
        if let Some(nice_bin) = find_nice_binary() {
            let mut cmd = Command::new(nice_bin);
            cmd.arg("-n").arg(nice.to_string()).arg(program);
            return cmd;
        }
    }
    #[cfg(not(unix))]
    let _ = nice;
    Command::new(program)
}

/// Commands run on this machine, in the workspace directory.
#[derive(Debug, Default, Clone)]
pub struct LocalShell {
    pub profile: Option<Profile>,
    pub tmpdir: Option<PathBuf>,
    _tmpdir_guard: Option<crate::sandbox::OwnedTmpDir>,
    pub extra_env: Option<Vec<(String, String)>>,
    pub nice: Option<i32>,
}

impl PartialEq for LocalShell {
    fn eq(&self, other: &Self) -> bool {
        self.profile == other.profile
            && self.tmpdir == other.tmpdir
            && self.extra_env == other.extra_env
            && self.nice == other.nice
    }
}

impl Eq for LocalShell {}

#[allow(non_upper_case_globals)]
pub const LocalShell: LocalShell = LocalShell {
    profile: None,
    tmpdir: None,
    _tmpdir_guard: None,
    extra_env: None,
    nice: None,
};

impl LocalShell {
    /// Creates an unsandboxed local shell.
    pub fn new() -> Self {
        Self {
            profile: None,
            tmpdir: None,
            _tmpdir_guard: None,
            extra_env: None,
            nice: None,
        }
    }

    /// Creates a local shell sandboxed with the given profile.
    pub fn sandboxed(profile: impl Into<Profile>) -> Self {
        Self {
            profile: Some(profile.into()),
            tmpdir: None,
            _tmpdir_guard: None,
            extra_env: None,
            nice: None,
        }
    }

    /// Overrides `TMPDIR` for commands executed by this shell when `tmpdir` is `Some`.
    pub fn with_tmpdir(mut self, tmpdir: Option<PathBuf>) -> Self {
        let guard = match tmpdir.as_deref() {
            Some(dir) => match crate::sandbox::retain_private_temp_dir(dir) {
                Ok(guard) => guard,
                Err(err) => panic!("{err}"),
            },
            None => None,
        };
        self.tmpdir = tmpdir;
        self._tmpdir_guard = guard;
        self
    }

    /// Sets additional environment variables for commands executed by this shell after scrubbing.
    pub fn with_extra_env(mut self, extra_env: Vec<(String, String)>) -> Self {
        self.extra_env = if extra_env.is_empty() {
            None
        } else {
            Some(extra_env)
        };
        self
    }

    /// Sets a Unix scheduling niceness increment for commands executed by this shell.
    pub fn with_nice(mut self, nice: Option<i32>) -> Self {
        self.nice = nice;
        self
    }

    fn build_command(&self, command: &str, cwd: &Path) -> Result<Command, String> {
        let full_command = inherited_path_prefix() + command;
        let command = full_command.as_str();
        let make_cmd = |program: &str| match self.nice {
            Some(nice) => nice_command(program, nice),
            None => Command::new(program),
        };
        let mut cmd = match &self.profile {
            Some(Profile::Seatbelt(profile)) => {
                let mut c = make_cmd("/usr/bin/sandbox-exec");
                c.args(["-p", profile, "bash", "-lc", command]);
                c
            }
            Some(Profile::Landlock(paths)) => {
                #[cfg(target_os = "linux")]
                {
                    let mut c = make_cmd("bash");
                    c.arg("-lc").arg(command);
                    crate::sandbox::landlock_pre_exec(&mut c, paths, None, false)
                        .map_err(|e| e.to_string())?;
                    c
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = paths;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "Landlock is only supported on Linux",
                    )
                    .to_string());
                }
            }
            Some(Profile::LandlockOffline(paths)) => {
                #[cfg(target_os = "linux")]
                {
                    let mut c = make_cmd("bash");
                    c.arg("-lc").arg(command);
                    crate::sandbox::landlock_pre_exec(&mut c, paths, None, true)
                        .map_err(|e| e.to_string())?;
                    c
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = paths;
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "Landlock is only supported on Linux",
                    )
                    .to_string());
                }
            }
            Some(Profile::LandlockConfined {
                write,
                read,
                block_tcp,
            }) => {
                #[cfg(target_os = "linux")]
                {
                    let mut c = make_cmd("bash");
                    c.arg("-lc").arg(command);
                    crate::sandbox::landlock_pre_exec(&mut c, write, Some(read), *block_tcp)
                        .map_err(|e| e.to_string())?;
                    c
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = (write, read, block_tcp);
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::Unsupported,
                        "Landlock is only supported on Linux",
                    )
                    .to_string());
                }
            }
            None => {
                let mut c = make_cmd("bash");
                c.arg("-lc").arg(command);
                c
            }
        };
        cmd.current_dir(cwd);
        scrub(&mut cmd);
        if let Some(ref tmpdir) = self.tmpdir {
            cmd.env("TMPDIR", tmpdir);
        }
        if let Some(ref extra_env) = self.extra_env {
            for (k, v) in extra_env {
                cmd.env(k, v);
            }
        }
        Ok(cmd)
    }

    fn build_host_command(&self, command: &str, cwd: &Path) -> Command {
        let full_command = inherited_path_prefix() + command;
        let mut cmd = Command::new("bash");
        cmd.arg("-lc").arg(&full_command);
        cmd.current_dir(cwd);
        scrub_harness(&mut cmd);
        cmd.env(MODEL_SHELL_ENV, "1");
        cmd
    }
}

impl Shell for LocalShell {
    fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let cmd = self.build_command(command, cwd)?;
        exec_command(cmd, timeout)
    }

    fn exec_user(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let mut cmd = self.build_command(command, cwd)?;
        cmd.env(MODEL_SHELL_ENV, "1");
        exec_command(cmd, timeout)
    }

    fn exec_host(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let cmd = self.build_host_command(command, cwd);
        exec_command(cmd, timeout)
    }

    fn build_background_command(
        &self,
        command: &str,
        cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        if unsandboxed {
            Ok(self.build_host_command(command, cwd))
        } else {
            let mut cmd = self.build_command(command, cwd)?;
            cmd.env(MODEL_SHELL_ENV, "1");
            Ok(cmd)
        }
    }

    fn describe(&self) -> String {
        "Commands run directly on this machine, in the workspace directory.".into()
    }
}

/// A [`LocalShell`] whose running command can be stopped via a [`CancelHandle`].
#[derive(Debug, Clone)]
pub struct CancellableLocalShell {
    pub inner: LocalShell,
    pub cancel: Arc<CancelHandle>,
}

impl Shell for CancellableLocalShell {
    fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let cmd = self.inner.build_command(command, cwd)?;
        exec_command_cancellable(cmd, timeout, Some(&self.cancel))
    }

    fn exec_user(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let mut cmd = self.inner.build_command(command, cwd)?;
        cmd.env(MODEL_SHELL_ENV, "1");
        exec_command_cancellable(cmd, timeout, Some(&self.cancel))
    }

    fn exec_host(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        let cmd = self.inner.build_host_command(command, cwd);
        exec_command_cancellable(cmd, timeout, Some(&self.cancel))
    }

    fn build_background_command(
        &self,
        command: &str,
        cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        self.inner
            .build_background_command(command, cwd, unsandboxed)
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
}

/// Commands run inside an already-running container via `docker exec`.
///
/// The case the previous harness handled with a prose instruction. Here the model still calls
/// `bash` and cannot route around it, because there is no host shell in its tool surface.
#[derive(Debug, Clone)]
pub struct ContainerShell {
    pub container_id: String,
    /// Where the workspace is mounted inside the container.
    pub workdir: PathBuf,
}

impl ContainerShell {
    fn build_command(&self, command: &str, model_shell: bool) -> Command {
        let mut cmd = Command::new("docker");
        cmd.args(["exec", "-i"]);
        if model_shell {
            cmd.args(["-e", "BLYTE_MODEL_SHELL=1"]);
        }
        cmd.arg("-w")
            .arg(&self.workdir)
            .arg(&self.container_id)
            .args(["bash", "-lc", command]);
        cmd
    }
}

impl Shell for ContainerShell {
    fn exec(&self, command: &str, _cwd: &Path, timeout: Duration) -> Result<Output, String> {
        exec_command(self.build_command(command, false), timeout)
    }

    fn exec_user(&self, command: &str, _cwd: &Path, timeout: Duration) -> Result<Output, String> {
        exec_command(self.build_command(command, true), timeout)
    }

    fn build_background_command(
        &self,
        command: &str,
        _cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        if unsandboxed {
            Err("this shell cannot run a command outside the sandbox".into())
        } else {
            Ok(self.build_command(command, true))
        }
    }

    fn describe(&self) -> String {
        format!(
            "Commands run inside the project container at {}. Project dependencies are \
             installed there, not on the host.",
            self.workdir.display()
        )
    }
}

/// A [`ContainerShell`] whose running command can be stopped via a [`CancelHandle`].
#[derive(Debug, Clone)]
pub struct CancellableContainerShell {
    pub inner: ContainerShell,
    pub cancel: Arc<CancelHandle>,
}

impl Shell for CancellableContainerShell {
    fn exec(&self, command: &str, _cwd: &Path, timeout: Duration) -> Result<Output, String> {
        exec_command_cancellable(
            self.inner.build_command(command, false),
            timeout,
            Some(&self.cancel),
        )
    }

    fn exec_user(&self, command: &str, _cwd: &Path, timeout: Duration) -> Result<Output, String> {
        exec_command_cancellable(
            self.inner.build_command(command, true),
            timeout,
            Some(&self.cancel),
        )
    }

    fn build_background_command(
        &self,
        command: &str,
        cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        self.inner
            .build_background_command(command, cwd, unsandboxed)
    }

    fn describe(&self) -> String {
        self.inner.describe()
    }
}

/// Single-quote for a POSIX shell.
fn quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// macOS `path_helper` in the login profile reorders PATH.
pub fn inherited_path_prefix() -> String {
    match std::env::var("PATH") {
        Ok(path) if !path.is_empty() => format!("export PATH={}:\"$PATH\"; ", quote(&path)),
        _ => String::new(),
    }
}

/// How to start a session's shell: a login shell, as `bash -lc` gives today.
#[derive(Debug, Clone)]
pub enum Launcher {
    /// `bash -l` on this machine, starting in `root`, optionally sandboxed under a profile.
    Local {
        root: PathBuf,
        profile: Option<Profile>,
        tmpdir: Option<PathBuf>,
        extra_env: Vec<(String, String)>,
    },
    /// `bash -l` inside a running container, starting in `workdir`.
    Container {
        container_id: String,
        workdir: PathBuf,
        extra_env: Vec<(String, String)>,
    },
}

impl Launcher {
    fn command(&self, model_shell: bool) -> std::io::Result<Command> {
        match self {
            Launcher::Local {
                root,
                profile,
                tmpdir,
                extra_env,
            } => {
                let mut c = match profile {
                    Some(Profile::Seatbelt(p)) => {
                        let mut cmd = Command::new("/usr/bin/sandbox-exec");
                        cmd.args(["-p", p, "bash", "-l"]);
                        cmd
                    }
                    Some(Profile::Landlock(paths)) => {
                        #[cfg(target_os = "linux")]
                        {
                            let mut cmd = Command::new("bash");
                            cmd.arg("-l");
                            crate::sandbox::landlock_pre_exec(&mut cmd, paths, None, false)?;
                            cmd
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            let _ = paths;
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::Unsupported,
                                "Landlock is only supported on Linux",
                            ));
                        }
                    }
                    Some(Profile::LandlockOffline(paths)) => {
                        #[cfg(target_os = "linux")]
                        {
                            let mut cmd = Command::new("bash");
                            cmd.arg("-l");
                            crate::sandbox::landlock_pre_exec(&mut cmd, paths, None, true)?;
                            cmd
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            let _ = paths;
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::Unsupported,
                                "Landlock is only supported on Linux",
                            ));
                        }
                    }
                    Some(Profile::LandlockConfined {
                        write,
                        read,
                        block_tcp,
                    }) => {
                        #[cfg(target_os = "linux")]
                        {
                            let mut cmd = Command::new("bash");
                            cmd.arg("-l");
                            crate::sandbox::landlock_pre_exec(
                                &mut cmd,
                                write,
                                Some(read),
                                *block_tcp,
                            )?;
                            cmd
                        }
                        #[cfg(not(target_os = "linux"))]
                        {
                            let _ = (write, read, block_tcp);
                            return Err(std::io::Error::new(
                                std::io::ErrorKind::Unsupported,
                                "Landlock is only supported on Linux",
                            ));
                        }
                    }
                    None => {
                        let mut cmd = Command::new("bash");
                        cmd.arg("-l");
                        cmd
                    }
                };
                c.current_dir(root);
                scrub(&mut c);
                if let Some(ref tmpdir) = tmpdir {
                    c.env("TMPDIR", tmpdir);
                }
                if model_shell {
                    c.env(MODEL_SHELL_ENV, "1");
                }
                for (k, v) in extra_env {
                    c.env(k, v);
                }
                Ok(c)
            }
            Launcher::Container {
                container_id,
                workdir,
                extra_env,
            } => {
                let mut c = Command::new("docker");
                c.args(["exec", "-i"]);
                if model_shell {
                    c.args(["-e", "BLYTE_MODEL_SHELL=1"]);
                }
                for (k, v) in extra_env {
                    c.args(["-e", &format!("{k}={v}")]);
                }
                c.arg("-w")
                    .arg(workdir)
                    .arg(container_id)
                    .args(["bash", "-l"]);
                Ok(c)
            }
        }
    }

    fn with_profile(&self, profile: Profile) -> Self {
        match self {
            Launcher::Local {
                root,
                tmpdir,
                extra_env,
                ..
            } => Launcher::Local {
                root: root.clone(),
                profile: Some(profile),
                tmpdir: tmpdir.clone(),
                extra_env: extra_env.clone(),
            },
            Launcher::Container {
                container_id,
                workdir,
                extra_env,
            } => Launcher::Container {
                container_id: container_id.clone(),
                workdir: workdir.clone(),
                extra_env: extra_env.clone(),
            },
        }
    }

    /// The process-per-command executor this launcher replaces, used whenever a session
    /// cannot start.
    fn fallback(&self) -> Box<dyn Shell> {
        self.fallback_with_cancel(None)
    }

    fn fallback_with_cancel(&self, cancel: Option<Arc<CancelHandle>>) -> Box<dyn Shell> {
        match self {
            Launcher::Local {
                profile,
                tmpdir,
                extra_env,
                ..
            } => {
                let inner = match profile {
                    Some(p) => LocalShell::sandboxed(p.clone())
                        .with_tmpdir(tmpdir.clone())
                        .with_extra_env(extra_env.clone()),
                    None => LocalShell::new()
                        .with_tmpdir(tmpdir.clone())
                        .with_extra_env(extra_env.clone()),
                };
                match cancel {
                    Some(cancel) => Box::new(CancellableLocalShell { inner, cancel }),
                    None => Box::new(inner),
                }
            }
            Launcher::Container {
                container_id,
                workdir,
                ..
            } => {
                let inner = ContainerShell {
                    container_id: container_id.clone(),
                    workdir: workdir.clone(),
                };
                match cancel {
                    Some(cancel) => Box::new(CancellableContainerShell { inner, cancel }),
                    None => Box::new(inner),
                }
            }
        }
    }
}

/// How a session command ended.
pub enum RunResult {
    Done(Output),
    /// The deadline passed; the session must be killed. Paths hold what the command wrote.
    TimedOut {
        out: String,
        err: String,
    },
    /// The command was cancelled via [`CancelHandle`]; the session must be killed.
    Cancelled,
    /// The shell ended before reporting (e.g. the command ran `exit`).
    Died {
        out: String,
        err: String,
    },
    Failed(String),
}

/// One long-lived `bash -l`. A command arrives through a heredoc read by the `read` builtin; its
/// stdout and stderr go to their own files and come back behind a header of exact byte lengths.
pub struct Session {
    child: Child,
    stdin: ChildStdin,
    chunks: Receiver<Vec<u8>>,
    buf: Vec<u8>,
    tmp: String,
    is_local: bool,
    next: u64,
    nonce: String,
}

const READY: &str = "__BLYTE_READY__ ";

/// A per-process token for heredoc delimiters, so no command or file content can end one early.
fn nonce() -> String {
    let t = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{t:x}{:x}", std::process::id())
}

enum ReadErr {
    Timeout,
    Cancelled,
    Closed,
    Malformed(String),
}

fn parse_header(header: &str) -> Result<(i32, usize, usize), String> {
    let malformed = || format!("shell returned a malformed result header: {header}");
    let mut f = header.split(' ');
    let exit_code: i32 = f
        .next()
        .ok_or_else(malformed)?
        .parse()
        .map_err(|_| malformed())?;
    let no: usize = f
        .next()
        .ok_or_else(malformed)?
        .parse()
        .map_err(|_| malformed())?;
    let ne: usize = f
        .next()
        .ok_or_else(malformed)?
        .parse()
        .map_err(|_| malformed())?;
    if f.next().is_some() || no.checked_add(ne).is_none() {
        return Err(malformed());
    }
    Ok((exit_code, no, ne))
}

impl Session {
    pub fn start(launcher: &Launcher) -> Result<Session, String> {
        Self::start_with_marker(launcher, false, None)
    }

    fn start_with_marker(
        launcher: &Launcher,
        model_shell: bool,
        cancel: Option<&CancelHandle>,
    ) -> Result<Session, String> {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return Err("command cancelled".into());
        }
        let mut cmd = launcher
            .command(model_shell)
            .map_err(|e| format!("cannot start a shell session: {e}"))?;
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("cannot start a shell session: {e}"))?;
        let stdin = child.stdin.take().ok_or("no stdin")?;
        let mut stdout = child.stdout.take().ok_or("no stdout")?;
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let mut chunk = vec![0u8; 64 * 1024];
            loop {
                match stdout.read(&mut chunk) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => {
                        if tx.send(chunk[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                }
            }
        });
        let is_local = matches!(launcher, Launcher::Local { .. });
        let mut s = Session {
            child,
            stdin,
            chunks: rx,
            buf: Vec::new(),
            tmp: String::new(),
            is_local,
            next: 0,
            nonce: nonce(),
        };
        let init = match launcher {
            Launcher::Local { .. } => inherited_path_prefix(),
            Launcher::Container { .. } => String::new(),
        };
        s.send(&format!(
            "{init}__blyte_p=\"$PATH\"; \
             __blyte_t=$(mktemp -d 2>/dev/null || {{ mkdir -p /tmp/blyte.$$ && echo /tmp/blyte.$$; }}); \
             echo \"__BLYTE_READY__ $__blyte_t\"\n",
        ))?;
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            match s.read_line(deadline, cancel) {
                Ok(l) if l.starts_with(READY) => {
                    s.tmp = l[READY.len()..].trim().to_string();
                    return Ok(s);
                }
                Ok(_) => continue,
                Err(ReadErr::Cancelled) => {
                    s.kill();
                    return Err("command cancelled".into());
                }
                Err(_) => {
                    s.kill();
                    return Err("the shell session did not start".into());
                }
            }
        }
    }

    fn send(&mut self, script: &str) -> Result<(), String> {
        self.stdin
            .write_all(script.as_bytes())
            .and_then(|_| self.stdin.flush())
            .map_err(|e| format!("the shell session closed: {e}"))
    }

    fn fill(&mut self, deadline: Instant, cancel: Option<&CancelHandle>) -> Result<(), ReadErr> {
        let mut poll = POLL_START;
        loop {
            if cancel.is_some_and(CancelHandle::is_cancelled) {
                return Err(ReadErr::Cancelled);
            }
            let now = Instant::now();
            if now >= deadline {
                return Err(ReadErr::Timeout);
            }
            let remaining = deadline.saturating_duration_since(now);
            let wait = if cancel.is_some() {
                let (w, next) = poll_backoff(poll, remaining);
                poll = next;
                w
            } else {
                remaining
            };
            match self.chunks.recv_timeout(wait) {
                Ok(c) => {
                    self.buf.extend_from_slice(&c);
                    return Ok(());
                }
                Err(RecvTimeoutError::Timeout) => {
                    if cancel.is_none() || Instant::now() >= deadline {
                        return Err(ReadErr::Timeout);
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    if cancel.is_some_and(CancelHandle::is_cancelled) {
                        return Err(ReadErr::Cancelled);
                    }
                    return Err(ReadErr::Closed);
                }
            }
        }
    }

    /// The next line of session output, without its newline.
    fn read_line(
        &mut self,
        deadline: Instant,
        cancel: Option<&CancelHandle>,
    ) -> Result<String, ReadErr> {
        loop {
            if let Some(i) = self.buf.iter().position(|&b| b == b'\n') {
                let line: Vec<u8> = self.buf.drain(..=i).collect();
                return Ok(String::from_utf8_lossy(&line[..i]).into_owned());
            }
            self.fill(deadline, cancel)?;
        }
    }

    /// Exactly `n` bytes of session output.
    fn read_exact(
        &mut self,
        n: usize,
        deadline: Instant,
        cancel: Option<&CancelHandle>,
    ) -> Result<Vec<u8>, ReadErr> {
        while self.buf.len() < n {
            self.fill(deadline, cancel)?;
        }
        Ok(self.buf.drain(..n).collect())
    }

    fn kill_process(&mut self) {
        #[cfg(unix)]
        {
            let pgid = self.child.id() as i32;
            if pgid > 0 {
                unsafe {
                    libc::kill(-pgid, libc::SIGKILL);
                }
            }
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// Kill the session and everything it started, removing its local scratch directory.
    pub fn kill(&mut self) {
        self.kill_process();
        if self.is_local && !self.tmp.is_empty() {
            let _ = std::fs::remove_dir_all(&self.tmp);
        }
    }

    /// Run `command` to completion. `cwd: Some(dir)` runs it in a subshell in `dir`, so nothing
    /// it does persists; `None` runs it in the session itself, so `cd` and `export` carry over.
    pub fn run(&mut self, command: &str, cwd: Option<&Path>, timeout: Duration) -> RunResult {
        self.run_cancellable(command, cwd, timeout, None)
    }

    fn run_cancellable(
        &mut self,
        command: &str,
        cwd: Option<&Path>,
        timeout: Duration,
        cancel: Option<&CancelHandle>,
    ) -> RunResult {
        if cancel.is_some_and(CancelHandle::is_cancelled) {
            return RunResult::Cancelled;
        }
        let id = self.next;
        self.next += 1;
        let (out, err) = (
            format!("{}/{id}.o", self.tmp),
            format!("{}/{id}.e", self.tmp),
        );
        let (qo, qe, qt) = (quote(&out), quote(&err), quote(&self.tmp));
        let delim = format!("__BLYTE_CMD_{id}_{}__", self.nonce);
        let body = match cwd {
            Some(d) => format!(
                "( cd {} && eval \"$__blyte_c\" )",
                quote(&d.to_string_lossy())
            ),
            None => "eval \"$__blyte_c\"".to_string(),
        };
        let safe_path = "${PATH:+${PATH}:}${__blyte_p:+${__blyte_p}:}/usr/bin:/bin";
        let cleanup_cmd = if self.is_local {
            String::new()
        } else {
            format!("PATH=\"{safe_path}\" command rm -f -- {qo} {qe} 2>/dev/null\n")
        };
        let script = format!(
            "__blyte_e_on=0; case $- in *e*) __blyte_e_on=1; set +e ;; esac\n\
             IFS= read -r -d '' __blyte_c <<'{delim}'\n{command}\n{delim}\n\
             [ -d {qt} ] || PATH=\"{safe_path}\" command mkdir -p {qt} 2>/dev/null\n\
             if [ \"$__blyte_e_on\" = 1 ]; then set -e; fi\n\
             __blyte_r=0; {body} </dev/null >{qo} 2>{qe} || __blyte_r=$?\n\
             __blyte_e_on=0; case $- in *e*) __blyte_e_on=1; set +e ;; esac\n\
             __blyte_no=0; [ -s {qo} ] && __blyte_no=$(LC_ALL=C PATH=\"{safe_path}\" command wc -c < {qo})\n\
             __blyte_ne=0; [ -s {qe} ] && __blyte_ne=$(LC_ALL=C PATH=\"{safe_path}\" command wc -c < {qe})\n\
             printf '__BLYTE_{id}__ %d %d %d\\n' \"$__blyte_r\" \"${{__blyte_no:-0}}\" \"${{__blyte_ne:-0}}\"\n\
             if [ \"${{__blyte_no:-0}}\" -gt 0 ] && [ \"${{__blyte_ne:-0}}\" -gt 0 ]; then \
                 PATH=\"{safe_path}\" command cat -- {qo} {qe}; \
             elif [ \"${{__blyte_no:-0}}\" -gt 0 ]; then \
                 PATH=\"{safe_path}\" command cat -- {qo}; \
             elif [ \"${{__blyte_ne:-0}}\" -gt 0 ]; then \
                 PATH=\"{safe_path}\" command cat -- {qe}; \
             fi\n\
             {cleanup_cmd}\
             unset __blyte_c __blyte_no __blyte_ne __blyte_r\n\
             if [ \"$__blyte_e_on\" = 1 ]; then unset __blyte_e_on; set -e; else unset __blyte_e_on; fi\n"
        );
        if self.send(&script).is_err() {
            return RunResult::Died { out, err };
        }
        let marker = format!("__BLYTE_{id}__ ");
        let deadline = Instant::now() + timeout;
        let fail = |e: ReadErr, out: String, err: String| match e {
            ReadErr::Timeout => RunResult::TimedOut { out, err },
            ReadErr::Cancelled => RunResult::Cancelled,
            ReadErr::Closed => RunResult::Died { out, err },
            ReadErr::Malformed(msg) => RunResult::Failed(msg),
        };
        let header = loop {
            match self.read_line(deadline, cancel) {
                Ok(l) => {
                    if let Some(rest) = l.strip_prefix(&marker) {
                        break rest.to_string();
                    }
                }
                Err(e) => return fail(e, out, err),
            }
        };
        let (exit_code, no, ne) = match parse_header(&header) {
            Ok(parsed) => parsed,
            Err(msg) => return fail(ReadErr::Malformed(msg), out, err),
        };
        match self.read_exact(no + ne, deadline, cancel) {
            Ok(bytes) => {
                if self.is_local {
                    let _ = std::fs::remove_file(&out);
                    let _ = std::fs::remove_file(&err);
                }
                RunResult::Done(Output {
                    stdout: String::from_utf8_lossy(&bytes[..no]).into_owned(),
                    stderr: String::from_utf8_lossy(&bytes[no..]).into_owned(),
                    exit_code,
                })
            }
            Err(e) => fail(e, out, err),
        }
    }

    /// Remove the session's scratch directory, then end it.
    fn close(&mut self) {
        let _ = self.send(&format!("rm -rf {}; exit 0\n", quote(&self.tmp)));
        let deadline = Instant::now() + Duration::from_millis(300);
        while Instant::now() < deadline {
            if let Ok(Some(_)) = self.child.try_wait() {
                if self.is_local && !self.tmp.is_empty() {
                    let _ = std::fs::remove_dir_all(&self.tmp);
                }
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        self.kill();
    }
}

pub type ProfileBuilder = Arc<dyn Fn() -> Result<Profile, String> + Send + Sync>;

pub const SHELL_RESTART_NOTICE: &str =
    "blyte: the shell restarted because the open edits changed; exported variables were reset";

struct UserSession {
    session: Session,
    profile: Option<Profile>,
}

/// Commands through persistent sessions instead of a process each: one session for the
/// harness's own commands (each in a fresh subshell in the directory asked for, never affected
/// by the model's) and one for the model's `bash` (its `cd` and `export` carry over). Falls back
/// to a process per command, exactly as [`LocalShell`] / [`ContainerShell`], when a session
/// cannot start.
///
/// A `docker exec` per call cost 60-110 ms and a container `edit` about 300 ms; a session round
/// trip costs a few milliseconds (harness_bench, 2026-09-24).
pub struct PersistentShell {
    launcher: Launcher,
    profile_builder: Option<ProfileBuilder>,
    cancel: Option<Arc<CancelHandle>>,
    harness: Mutex<Option<Session>>,
    user: Mutex<Option<UserSession>>,
    fallback: Box<dyn Shell>,
    _tmpdir_guard: Option<crate::sandbox::OwnedTmpDir>,
}

impl PersistentShell {
    pub fn new(launcher: Launcher) -> Self {
        let tmpdir_guard = match &launcher {
            Launcher::Local {
                tmpdir: Some(dir), ..
            } => match crate::sandbox::retain_private_temp_dir(dir) {
                Ok(guard) => guard,
                Err(err) => panic!("{err}"),
            },
            _ => None,
        };
        let fallback = launcher.fallback();
        Self {
            launcher,
            profile_builder: None,
            cancel: None,
            harness: Mutex::new(None),
            user: Mutex::new(None),
            fallback,
            _tmpdir_guard: tmpdir_guard,
        }
    }

    pub fn with_profile_builder(mut self, builder: ProfileBuilder) -> Self {
        self.profile_builder = Some(builder);
        self
    }

    pub fn with_cancel(mut self, cancel: Arc<CancelHandle>) -> Self {
        self.cancel = Some(cancel);
        self.fallback = self.launcher.fallback_with_cancel(self.cancel.clone());
        self
    }

    pub fn with_tmpdir(mut self, tmpdir: Option<PathBuf>) -> Self {
        if let Launcher::Local {
            tmpdir: ref mut slot,
            ..
        } = self.launcher
        {
            let guard = match tmpdir.as_deref() {
                Some(dir) => match crate::sandbox::retain_private_temp_dir(dir) {
                    Ok(guard) => guard,
                    Err(err) => panic!("{err}"),
                },
                None => None,
            };
            *slot = tmpdir;
            self._tmpdir_guard = guard;
            self.fallback = self.launcher.fallback_with_cancel(self.cancel.clone());
        }
        self
    }

    pub fn with_env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let pair = (key.into(), value.into());
        match &mut self.launcher {
            Launcher::Local { extra_env, .. } | Launcher::Container { extra_env, .. } => {
                extra_env.push(pair);
            }
        }
        self.fallback = self.launcher.fallback_with_cancel(self.cancel.clone());
        self
    }

    pub fn local(root: PathBuf) -> Self {
        Self::new(Launcher::Local {
            root,
            profile: None,
            tmpdir: None,
            extra_env: Vec::new(),
        })
    }

    pub fn local_sandboxed(root: PathBuf, profile: impl Into<Profile>) -> Self {
        Self::new(Launcher::Local {
            root,
            profile: Some(profile.into()),
            tmpdir: None,
            extra_env: Vec::new(),
        })
    }

    pub fn container(container_id: String, workdir: PathBuf) -> Self {
        Self::new(Launcher::Container {
            container_id,
            workdir,
            extra_env: Vec::new(),
        })
    }

    /// Whether the harness session is (or can be) running. False means every call falls back.
    pub fn is_persistent(&self) -> bool {
        let mut g = self.harness.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            *g = Session::start_with_marker(&self.launcher, false, self.cancel.as_deref()).ok();
        }
        g.is_some()
    }

    fn cleanup_tmp_dir(&self, fallback: &dyn Shell, tmp: &str) {
        if tmp.is_empty() {
            return;
        }
        if matches!(self.launcher, Launcher::Local { .. }) {
            let _ = std::fs::remove_dir_all(tmp);
        } else {
            let _ = fallback.exec(
                &format!("rm -rf -- {}", quote(tmp)),
                Path::new("/"),
                Duration::from_secs(10),
            );
        }
    }

    fn collect_aborted_output(
        &self,
        fallback: &dyn Shell,
        tmp: &str,
        out: &str,
        err: &str,
        note: String,
        code: i32,
    ) -> Output {
        let cat = |p: &str| {
            fallback
                .exec(
                    &format!("cat -- {q} 2>/dev/null; rm -f -- {q}", q = quote(p)),
                    Path::new("/"),
                    Duration::from_secs(30),
                )
                .map(|o| o.stdout)
                .unwrap_or_default()
        };
        let (stdout, stderr) = (cat(out), cat(err));
        self.cleanup_tmp_dir(fallback, tmp);
        Output {
            stdout,
            stderr: format!("{stderr}{note}"),
            exit_code: code,
        }
    }

    /// Run through `self.harness`, starting it if needed. `None` when no session can start.
    fn run_harness(
        &self,
        command: &str,
        cwd: &Path,
        timeout: Duration,
    ) -> Option<Result<Output, String>> {
        if self
            .cancel
            .as_deref()
            .is_some_and(CancelHandle::is_cancelled)
        {
            return Some(Err("command cancelled".into()));
        }
        let mut g = self.harness.lock().unwrap_or_else(|e| e.into_inner());
        if g.is_none() {
            match Session::start_with_marker(&self.launcher, false, self.cancel.as_deref()) {
                Ok(session) => *g = Some(session),
                Err(e) if e == "command cancelled" => return Some(Err(e)),
                Err(_) => return None,
            }
        }
        let session = g.as_mut()?;
        let tmp = session.tmp.clone();
        let (out, err, note, code) = match session.run_cancellable(
            command,
            Some(cwd),
            timeout,
            self.cancel.as_deref(),
        ) {
            RunResult::Done(o) => return Some(Ok(o)),
            RunResult::Cancelled => {
                session.kill();
                *g = None;
                drop(g);
                self.cleanup_tmp_dir(self.launcher.fallback().as_ref(), &tmp);
                return Some(Err("command cancelled".into()));
            }
            RunResult::Failed(msg) => {
                session.kill();
                *g = None;
                drop(g);
                self.cleanup_tmp_dir(self.launcher.fallback().as_ref(), &tmp);
                return Some(Err(msg));
            }
            RunResult::TimedOut { out, err } => (
                out,
                err,
                format!("\n[killed by blyte after {}s]", timeout.as_secs()),
                124,
            ),
            RunResult::Died { out, err } => (
                out,
                err,
                "[the shell exited; the next command starts a fresh shell in the workspace root]"
                    .to_string(),
                1,
            ),
        };
        session.kill_process();
        *g = None;
        drop(g);
        let cleanup_fallback = self.launcher.fallback();
        Some(Ok(self.collect_aborted_output(
            cleanup_fallback.as_ref(),
            &tmp,
            &out,
            &err,
            note,
            code,
        )))
    }

    fn run_user(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        if self
            .cancel
            .as_deref()
            .is_some_and(CancelHandle::is_cancelled)
        {
            return Err("command cancelled".into());
        }
        let desired_profile = match &self.profile_builder {
            Some(builder) => Some(builder()?),
            None => None,
        };
        let launcher = match &desired_profile {
            Some(profile) => self.launcher.with_profile(profile.clone()),
            None => self.launcher.clone(),
        };

        let mut restarted = false;
        let mut g = self
            .user
            .lock()
            .map_err(|_| "persistent user shell lock poisoned".to_string())?;

        let mut saved_cwd = None;
        if let (Some(desired), Some(existing)) = (&desired_profile, g.as_mut()) {
            if existing.profile.as_ref() != Some(desired) {
                if let RunResult::Done(o) = existing.session.run_cancellable(
                    "pwd",
                    None,
                    Duration::from_secs(5),
                    self.cancel.as_deref(),
                ) {
                    if o.exit_code == 0 {
                        let dir = o.stdout.trim_end_matches(&['\n', '\r'][..]);
                        if !dir.is_empty() {
                            saved_cwd = Some(PathBuf::from(dir));
                        }
                    }
                }
                existing.session.close();
                *g = None;
                restarted = true;
            }
        }

        if g.is_none() {
            match Session::start_with_marker(&launcher, true, self.cancel.as_deref()) {
                Ok(mut session) => {
                    if let Some(dir) = saved_cwd {
                        let _ = session.run_cancellable(
                            &format!("cd -- {}", quote(&dir.to_string_lossy())),
                            None,
                            Duration::from_secs(5),
                            self.cancel.as_deref(),
                        );
                    }
                    *g = Some(UserSession {
                        session,
                        profile: desired_profile,
                    });
                }
                Err(e) if e == "command cancelled" => return Err(e),
                Err(_) => {
                    drop(g);
                    let mut out = if self.profile_builder.is_some() {
                        launcher
                            .fallback_with_cancel(self.cancel.clone())
                            .exec_user(command, cwd, timeout)?
                    } else {
                        self.fallback.exec_user(command, cwd, timeout)?
                    };
                    if restarted {
                        out.stdout = format!("{SHELL_RESTART_NOTICE}\n{}", out.stdout);
                    }
                    return Ok(out);
                }
            }
        }

        let user = g.as_mut().unwrap();
        let tmp = user.session.tmp.clone();
        let mut output = match user.session.run_cancellable(
            command,
            None,
            timeout,
            self.cancel.as_deref(),
        ) {
            RunResult::Done(o) => o,
            RunResult::Cancelled => {
                user.session.kill();
                *g = None;
                drop(g);
                let cleanup_fallback = if self.profile_builder.is_some() {
                    launcher.fallback()
                } else {
                    self.launcher.fallback()
                };
                self.cleanup_tmp_dir(cleanup_fallback.as_ref(), &tmp);
                return Err("command cancelled".into());
            }
            RunResult::Failed(msg) => {
                user.session.kill();
                *g = None;
                drop(g);
                let cleanup_fallback = if self.profile_builder.is_some() {
                    launcher.fallback()
                } else {
                    self.launcher.fallback()
                };
                self.cleanup_tmp_dir(cleanup_fallback.as_ref(), &tmp);
                return Err(msg);
            }
            RunResult::TimedOut { out, err } => {
                user.session.kill_process();
                *g = None;
                drop(g);
                let fallback = if self.profile_builder.is_some() {
                    launcher.fallback()
                } else {
                    self.launcher.fallback()
                };
                self.collect_aborted_output(
                    fallback.as_ref(),
                    &tmp,
                    &out,
                    &err,
                    format!("\n[killed by blyte after {}s]", timeout.as_secs()),
                    124,
                )
            }
            RunResult::Died { out, err } => {
                user.session.kill_process();
                *g = None;
                drop(g);
                let fallback = if self.profile_builder.is_some() {
                    launcher.fallback()
                } else {
                    self.launcher.fallback()
                };
                self.collect_aborted_output(
                    fallback.as_ref(),
                    &tmp,
                    &out,
                    &err,
                    "[the shell exited; the next command starts a fresh shell in the workspace root]"
                        .to_string(),
                    1,
                )
            }
        };
        if restarted {
            output.stdout = format!("{SHELL_RESTART_NOTICE}\n{}", output.stdout);
        }
        Ok(output)
    }
}

impl Shell for PersistentShell {
    fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        self.run_harness(command, cwd, timeout)
            .unwrap_or_else(|| self.fallback.exec(command, cwd, timeout))
    }

    fn exec_user(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        self.run_user(command, cwd, timeout)
    }

    fn exec_host(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
        self.fallback.exec_host(command, cwd, timeout)
    }

    fn build_background_command(
        &self,
        command: &str,
        cwd: &Path,
        unsandboxed: bool,
    ) -> Result<Command, String> {
        if unsandboxed {
            return self.fallback.build_background_command(command, cwd, true);
        }
        if let Some(builder) = &self.profile_builder {
            let desired_profile = builder()?;
            let launcher = self.launcher.with_profile(desired_profile);
            return launcher
                .fallback()
                .build_background_command(command, cwd, false);
        }
        self.fallback.build_background_command(command, cwd, false)
    }

    fn describe(&self) -> String {
        format!(
            "{} Your `bash` commands share one shell session: `cd` and `export` carry over to \
             later commands. File tools always resolve paths from the workspace root.",
            self.fallback.describe()
        )
    }
}

impl Drop for PersistentShell {
    fn drop(&mut self) {
        if let Some(mut s) = self
            .harness
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
        {
            s.close();
        }
        if let Some(mut u) = self.user.lock().unwrap_or_else(|e| e.into_inner()).take() {
            u.session.close();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn persistent_shell_poisoned_user_lock_returns_error() {
        let tmp = tempfile::tempdir().unwrap();
        let shell = Arc::new(PersistentShell::local(tmp.path().to_path_buf()));
        let shell_for_thread = Arc::clone(&shell);
        let handle = std::thread::spawn(move || {
            let _guard = shell_for_thread.user.lock().unwrap();
            panic!("poison user shell lock");
        });
        assert!(handle.join().is_err());

        let err = shell
            .exec_user("echo hi", tmp.path(), Duration::from_secs(5))
            .unwrap_err();
        assert!(
            err.contains("persistent user shell lock poisoned"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn persistent_shell_profile_builder_error_fails_command() {
        let tmp = tempfile::tempdir().unwrap();
        let shell =
            PersistentShell::local(tmp.path().to_path_buf()).with_profile_builder(Arc::new(|| {
                Err("cannot read .wt: permission denied".into())
            }));
        let err = shell
            .exec_user("echo hi", tmp.path(), Duration::from_secs(5))
            .unwrap_err();
        assert_eq!(err, "cannot read .wt: permission denied");
    }

    #[test]
    fn parse_header_accepts_valid_and_rejects_malformed() {
        assert_eq!(parse_header("0 3 4"), Ok((0, 3, 4)));
        assert_eq!(parse_header("127 0 12"), Ok((127, 0, 12)));
        assert_eq!(parse_header("-1 0 0"), Ok((-1, 0, 0)));

        for bad in ["", "x 1 2", "0 1", "0 -1 2", "0 1 2 3"] {
            let err = parse_header(bad).unwrap_err();
            assert_eq!(
                err,
                format!("shell returned a malformed result header: {bad}")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn persistent_shell_rejects_malformed_result_header_and_recovers() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let shell = PersistentShell::local(root.clone());
        let err = shell
            .exec_user(
                "printf() { builtin printf '__BLYTE_0__ x 1 2\\n'; }",
                &root,
                Duration::from_secs(10),
            )
            .unwrap_err();
        assert_eq!(err, "shell returned a malformed result header: x 1 2");

        let recovered = shell
            .exec_user("echo ok", &root, Duration::from_secs(10))
            .unwrap();
        assert_eq!(recovered.exit_code, 0);
        assert_eq!(recovered.stdout, "ok\n");
    }

    struct FailingExecShell {
        outcome: Result<Output, String>,
    }

    impl Shell for FailingExecShell {
        fn exec(&self, _command: &str, _cwd: &Path, _timeout: Duration) -> Result<Output, String> {
            self.outcome.clone()
        }

        fn describe(&self) -> String {
            "failing".into()
        }
    }

    struct UnspawnableShell;

    impl Shell for UnspawnableShell {
        fn exec(&self, command: &str, cwd: &Path, timeout: Duration) -> Result<Output, String> {
            let mut cmd = Command::new("/nonexistent-blyte-probe-binary");
            cmd.arg("-c").arg(command).current_dir(cwd);
            exec_command(cmd, timeout)
        }

        fn describe(&self) -> String {
            "unspawnable".into()
        }
    }

    #[test]
    fn available_binaries_returns_err_when_probe_cannot_be_spawned() {
        let tmp = tempfile::tempdir().unwrap();
        let err = UnspawnableShell
            .available_binaries(tmp.path(), &["git", "cargo"])
            .unwrap_err();
        assert!(err.contains("command -v git"), "got: {err}");
        assert!(
            err.contains("/nonexistent-blyte-probe-binary"),
            "got: {err}"
        );
    }

    #[test]
    fn available_binaries_returns_err_when_probe_exits_nonzero() {
        let shell = FailingExecShell {
            outcome: Ok(Output {
                stdout: String::new(),
                stderr: "Error response from daemon: container is not running\n".into(),
                exit_code: 125,
            }),
        };
        let err = shell
            .available_binaries(Path::new("."), &["git", "cargo"])
            .unwrap_err();
        assert!(err.contains("command -v git"), "got: {err}");
        assert!(err.contains("125"), "got: {err}");
        assert!(err.contains("container is not running"), "got: {err}");
    }

    #[test]
    fn available_binaries_succeeds_when_all_candidates_are_absent() {
        let tmp = tempfile::tempdir().unwrap();
        let bins = LocalShell
            .available_binaries(
                tmp.path(),
                &[
                    "blyte_nonexistent_probe_binary_a",
                    "blyte_nonexistent_probe_binary_b",
                ],
            )
            .expect("missing candidates must not fail the probe");
        assert!(bins.is_empty(), "got: {bins:?}");
    }

    #[cfg(unix)]
    #[test]
    fn exec_command_cancellable_returns_promptly_when_background_child_holds_pipes_open() {
        let mut cmd = Command::new("bash");
        cmd.args(["-c", "echo before; sleep 60 &"]);

        let started = Instant::now();
        let out = exec_command_cancellable(cmd, Duration::from_secs(5), None).unwrap();
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(2),
            "expected prompt return despite lingering background child, took {elapsed:?}"
        );
        assert_eq!(out.exit_code, 0, "unexpected exit code: {out:?}");
        assert_eq!(out.stdout, "before\n");
        assert!(
            out.stderr.contains(LINGERING_PIPES_NOTE.trim()),
            "expected lingering pipes note in stderr, got: {:?}",
            out.stderr
        );
    }

    #[cfg(unix)]
    #[test]
    fn exec_command_cancellable_cancel_unblocks_lingering_pipe_drain() {
        let cancel = Arc::new(CancelHandle::new());
        let cancel_trigger = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            cancel_trigger.cancel();
        });

        let mut cmd = Command::new("bash");
        cmd.args(["-c", "sleep 60 &"]);

        let started = Instant::now();
        let err = exec_command_cancellable(cmd, Duration::from_secs(5), Some(&cancel)).unwrap_err();
        let elapsed = started.elapsed();

        assert_eq!(err, "command cancelled");
        assert!(
            elapsed < Duration::from_secs(2),
            "expected prompt cancellation during pipe drain, took {elapsed:?}"
        );
    }

    #[test]
    fn wait_for_pipes_eof_returns_false_when_reader_never_reaches_eof() {
        struct BlockingReader {
            first: Option<&'static [u8]>,
            release: Receiver<()>,
        }

        impl Read for BlockingReader {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if let Some(chunk) = self.first.take() {
                    let n = chunk.len().min(buf.len());
                    buf[..n].copy_from_slice(&chunk[..n]);
                    return Ok(n);
                }
                let _ = self.release.recv();
                Ok(0)
            }
        }

        let (tx_out, rx_out) = mpsc::channel();
        let pipes = Arc::new((Mutex::new(PipeBuffers::default()), Condvar::new()));
        let t_out = spawn_pipe_reader(
            BlockingReader {
                first: Some(b"partial-output"),
                release: rx_out,
            },
            Arc::clone(&pipes),
            true,
        );
        let t_err = spawn_pipe_reader(std::io::empty(), Arc::clone(&pipes), false);

        let started = Instant::now();
        let reached_eof = wait_for_pipes_eof(&pipes, Duration::from_millis(80), None).unwrap();
        let elapsed = started.elapsed();

        assert!(!reached_eof);
        assert!(
            elapsed < Duration::from_secs(1),
            "wait_for_pipes_eof did not respect bound: {elapsed:?}"
        );

        let captured = {
            let mut guard = pipes.0.lock().unwrap();
            guard.closed = true;
            assert!(!guard.stdout_eof);
            assert!(guard.stderr_eof);
            std::mem::take(&mut guard.stdout)
        };
        assert_eq!(captured, b"partial-output");

        let _ = tx_out.send(());
        t_out.join().unwrap().unwrap();
        t_err.join().unwrap().unwrap();
    }

    fn poisoned_pipes() -> Arc<(Mutex<PipeBuffers>, Condvar)> {
        let pipes = Arc::new((Mutex::new(PipeBuffers::default()), Condvar::new()));
        let pipes_for_thread = Arc::clone(&pipes);
        let handle = std::thread::spawn(move || {
            let _guard = pipes_for_thread.0.lock().unwrap();
            panic!("poison pipe buffer lock");
        });
        assert!(handle.join().is_err());
        pipes
    }

    #[test]
    fn spawn_pipe_reader_fails_loudly_on_poisoned_lock() {
        struct FailingReader;
        impl Read for FailingReader {
            fn read(&mut self, _buf: &mut [u8]) -> std::io::Result<usize> {
                Err(std::io::Error::other("broken pipe"))
            }
        }

        let err_eof = spawn_pipe_reader(std::io::empty(), poisoned_pipes(), true)
            .join()
            .unwrap()
            .unwrap_err();
        assert!(err_eof.contains(PIPE_LOCK_POISONED), "got: {err_eof}");

        let err_data = spawn_pipe_reader(
            std::io::Cursor::new(b"hello".to_vec()),
            poisoned_pipes(),
            true,
        )
        .join()
        .unwrap()
        .unwrap_err();
        assert!(err_data.contains(PIPE_LOCK_POISONED), "got: {err_data}");

        let err_read = spawn_pipe_reader(FailingReader, poisoned_pipes(), false)
            .join()
            .unwrap()
            .unwrap_err();
        assert!(err_read.contains(PIPE_LOCK_POISONED), "got: {err_read}");
    }

    #[test]
    fn wait_for_pipes_eof_fails_loudly_on_poisoned_lock() {
        let pipes = poisoned_pipes();
        let err = wait_for_pipes_eof(&pipes, Duration::from_millis(50), None).unwrap_err();
        assert!(err.contains(PIPE_LOCK_POISONED), "got: {err}");
    }

    #[test]
    fn wait_for_pipes_eof_fails_loudly_when_lock_poisoned_during_wait() {
        let pipes = Arc::new((Mutex::new(PipeBuffers::default()), Condvar::new()));
        let pipes_for_poisoner = Arc::clone(&pipes);
        let (tx, rx) = mpsc::channel();
        let poisoner = std::thread::spawn(move || {
            let _ = rx.recv();
            std::thread::sleep(Duration::from_millis(30));
            let _guard = pipes_for_poisoner.0.lock().unwrap();
            pipes_for_poisoner.1.notify_all();
            panic!("poison pipe buffer lock during wait");
        });

        let started = Instant::now();
        let _ = tx.send(());
        let err = wait_for_pipes_eof(&pipes, Duration::from_secs(5), None).unwrap_err();
        let elapsed = started.elapsed();

        assert!(poisoner.join().is_err());
        assert!(err.contains(PIPE_LOCK_POISONED), "got: {err}");
        assert!(
            elapsed < Duration::from_secs(2),
            "expected prompt wake on poisoned condvar wait, took {elapsed:?}"
        );
    }

    #[test]
    fn close_and_take_pipe_buffers_fail_loudly_on_poisoned_lock() {
        let err_close = close_pipe_buffers(&poisoned_pipes()).unwrap_err();
        assert!(err_close.contains(PIPE_LOCK_POISONED), "got: {err_close}");

        let err_take = take_pipe_buffers(&poisoned_pipes()).unwrap_err();
        assert!(err_take.contains(PIPE_LOCK_POISONED), "got: {err_take}");
    }
}
