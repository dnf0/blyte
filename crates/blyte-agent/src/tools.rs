//! The tool surface, and the one rule that shapes it: **everything executes synchronously**.
//!
//! There is no `run_in_background`, no job registry and no `job_output`. That is the single
//! most expensive measured failure mode in this project's history: EXP-081 spent 47.6% of all
//! input tokens on turns whose entire response was a variant of "the task is running in the
//! background, please wait", and the most costly turn ever recorded -- 1,384,188 input tokens
//! against 15,327,627 cached -- said exactly that and nothing else (FINDINGS 13.29).
//!
//! A slow test suite should cost wall-clock, which is free, instead of turns, which are not.
//! Blocking makes the failure unrepresentable rather than merely discouraged.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use blyte_provider::ToolSpec;
use serde_json::{json, Value};

use crate::approval::{matching_rule, Approval, ApprovalConfig};
use crate::fs::Fs;
use crate::shell::{poll_backoff, Shell, POLL_START};

pub trait PeerTools: Send + Sync {
    /// The running surfaces on this machine, as text for the model.
    fn surfaces(&self) -> Result<String, String>;
    /// Sends `message` to the surface named `name`; the text says delivered or held.
    fn tell(&self, name: &str, message: &str) -> Result<String, String>;
    /// Sends `message` to a surface identified by `name` and/or `folder`.
    fn tell_target(
        &self,
        name: Option<&str>,
        folder: Option<&str>,
        message: &str,
    ) -> Result<String, String> {
        match (name, folder) {
            (Some(target), None) => self.tell(target, message),
            (_, Some(_)) => {
                Err("targeting a folder is not supported by this tell tool".to_string())
            }
            (None, None) => Err("tell needs a name or folder, and a message".to_string()),
        }
    }
}

pub trait PublishTool: Send + Sync {
    fn publish(&self, request: &str, title: &str, body: &str) -> Result<String, String>;
}

pub trait LandTool: Send + Sync {
    fn land(&self, request: &str) -> Result<String, String>;

    /// Returns whether a background land is currently in flight for `request`.
    fn is_landing(&self, _request: &str) -> bool {
        false
    }
}

pub trait McpToolAccess: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec>;
    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome>;
    fn is_parallel_safe(&self, _name: &str) -> bool {
        false
    }
}

/// Built-in web tool backend (`web_fetch` and `web_search`), exposed only in
/// [`ToolMode::Conversation`] when enabled on the surface.
pub trait WebToolAccess: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec>;
    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome>;
    fn is_parallel_safe(&self, _name: &str) -> bool {
        true
    }
}

/// Built-in CDP browser automation tool backend (`browser`), exposed only in
/// [`ToolMode::Conversation`] when enabled on the surface.
pub trait BrowserToolAccess: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![browser_tool_spec()]
    }
    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome>;
    fn is_parallel_safe(&self, _name: &str) -> bool {
        false
    }
}

/// Built-in per-surface rolling summary tool backend (`update_summary`), exposed only in
/// [`ToolMode::Conversation`] during non-peer turns.
pub trait SummaryToolAccess: Send + Sync {
    fn tool_specs(&self) -> Vec<ToolSpec> {
        vec![update_summary_tool_spec()]
    }
    fn execute(&self, name: &str, args: &Value, root: &Path) -> Option<ToolOutcome>;
    fn is_parallel_safe(&self, _name: &str) -> bool {
        false
    }
}

/// Completion payload delivered when a background `bash` command finishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundBashCompletion {
    pub job_id: String,
    pub command: String,
    pub exit_code: i32,
    pub duration_ms: u64,
    pub output_path: PathBuf,
    pub output_tail: String,
    pub truncated: bool,
    pub unsandboxed: bool,
    pub request_id: Option<String>,
}

/// Metadata returned synchronously when a background `bash` command is spawned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundBashStarted {
    pub job_id: String,
    pub output_path: PathBuf,
}

/// Surface-installed backend for `bash(..., background: true)`.
///
/// Exposed only in [`ToolMode::Conversation`] when installed by a surface or caller with a
/// completion notification sink; implementer and research runners leave this unset so their
/// `bash` tool stays strictly synchronous.
pub trait BackgroundBash: Send + Sync {
    fn start(
        &self,
        cmd: std::process::Command,
        command_text: &str,
        root: &Path,
        unsandboxed: bool,
        request_id: Option<String>,
    ) -> Result<BackgroundBashStarted, String>;
}

const BACKGROUND_BASH_TAIL_BYTES: usize = 16 * 1024;

struct BackgroundTailBuffer {
    buf: std::collections::VecDeque<u8>,
    cap: usize,
    truncated: bool,
}

impl BackgroundTailBuffer {
    fn new(cap: usize) -> Self {
        Self {
            buf: std::collections::VecDeque::new(),
            cap,
            truncated: false,
        }
    }

    fn push(&mut self, chunk: &[u8]) {
        if chunk.is_empty() || self.cap == 0 {
            return;
        }
        if chunk.len() >= self.cap {
            if !self.buf.is_empty() || chunk.len() > self.cap {
                self.truncated = true;
            }
            self.buf.clear();
            self.buf.extend(&chunk[chunk.len() - self.cap..]);
        } else {
            let overflow = (self.buf.len() + chunk.len()).saturating_sub(self.cap);
            if overflow > 0 {
                self.buf.drain(..overflow);
                self.truncated = true;
            }
            self.buf.extend(chunk);
        }
    }

    fn into_string_lossy(self) -> (String, bool) {
        let raw: Vec<u8> = self.buf.into_iter().collect();
        let slice = if self.truncated {
            let mut skip = 0;
            while skip < raw.len() && skip < 3 && (raw[skip] & 0xC0) == 0x80 {
                skip += 1;
            }
            &raw[skip..]
        } else {
            &raw[..]
        };
        (String::from_utf8_lossy(slice).into_owned(), self.truncated)
    }
}

/// Default [`BackgroundBash`] implementation that spawns the command in its own process group,
/// tees combined stdout/stderr to a log file, and invokes a completion callback on exit.
pub struct CallbackBackgroundBash {
    output_dir: Option<PathBuf>,
    next_id: std::sync::atomic::AtomicU64,
    on_complete: Arc<dyn Fn(BackgroundBashCompletion) + Send + Sync>,
}

impl CallbackBackgroundBash {
    /// Creates a new callback-backed background bash runner.
    pub fn new<F>(on_complete: F) -> Self
    where
        F: Fn(BackgroundBashCompletion) + Send + Sync + 'static,
    {
        Self {
            output_dir: None,
            next_id: std::sync::atomic::AtomicU64::new(1),
            on_complete: Arc::new(on_complete),
        }
    }

    /// Overrides the directory where background command log files are written.
    pub fn with_output_dir(mut self, dir: PathBuf) -> Self {
        self.output_dir = Some(dir);
        self
    }

    fn resolve_output_path(&self, root: &Path, job_id: &str) -> PathBuf {
        if let Some(ref dir) = self.output_dir {
            dir.join(format!("bash-{job_id}.log"))
        } else if crate::sandbox::is_git_repository(root) {
            root.join(".wt").join(format!("bash-{job_id}.log"))
        } else if let Some(store) = blyte_run_store() {
            store.join(format!("bash-{job_id}.log"))
        } else {
            std::env::temp_dir().join(format!("blyte-bash-{}-{job_id}.log", std::process::id()))
        }
    }
}

fn spawn_background_log_drainer<R: std::io::Read + Send + 'static>(
    mut reader: R,
    log_file: Arc<std::sync::Mutex<std::fs::File>>,
    tail: Arc<std::sync::Mutex<BackgroundTailBuffer>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        use std::io::Write;
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    if let Ok(mut file) = log_file.lock() {
                        let _ = file.write_all(chunk);
                    }
                    if let Ok(mut t) = tail.lock() {
                        t.push(chunk);
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
    })
}

fn resolve_background_exit_code(
    code: Option<i32>,
    signal: Option<i32>,
    status: &impl std::fmt::Display,
) -> Result<i32, String> {
    if let Some(code) = code {
        Ok(code)
    } else if let Some(sig) = signal {
        Ok(128 + sig)
    } else {
        Err(format!(
            "background command exit status has no exit code or terminating signal ({status})"
        ))
    }
}

fn background_exit_code(status: std::process::ExitStatus) -> Result<i32, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        resolve_background_exit_code(status.code(), status.signal(), &status)
    }
    #[cfg(not(unix))]
    {
        resolve_background_exit_code(status.code(), None, &status)
    }
}

fn take_background_tail(
    tail: Arc<std::sync::Mutex<BackgroundTailBuffer>>,
) -> Result<(String, bool), String> {
    match Arc::try_unwrap(tail) {
        Ok(mutex) => mutex
            .into_inner()
            .map(BackgroundTailBuffer::into_string_lossy)
            .map_err(|_| "background command tail buffer mutex is poisoned".to_string()),
        Err(shared) => {
            let mut guard = shared
                .lock()
                .map_err(|_| "background command tail buffer mutex is poisoned".to_string())?;
            let taken = std::mem::replace(&mut *guard, BackgroundTailBuffer::new(0));
            Ok(taken.into_string_lossy())
        }
    }
}

impl BackgroundBash for CallbackBackgroundBash {
    fn start(
        &self,
        mut cmd: std::process::Command,
        command_text: &str,
        root: &Path,
        unsandboxed: bool,
        request_id: Option<String>,
    ) -> Result<BackgroundBashStarted, String> {
        use std::io::Write;
        use std::process::Stdio;

        let seq = self
            .next_id
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let job_id = format!("bg-{seq}");
        let output_path = self.resolve_output_path(root, &job_id);
        if let Some(parent) = output_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(&output_path)
            .map_err(|e| format!("cannot open {}: {e}", output_path.display()))?;

        cmd.stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let started = std::time::Instant::now();
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("failed to spawn background command: {e}"))?;
        let log_file = Arc::new(std::sync::Mutex::new(file));
        let tail = Arc::new(std::sync::Mutex::new(BackgroundTailBuffer::new(
            BACKGROUND_BASH_TAIL_BYTES,
        )));

        let out_handle = child
            .stdout
            .take()
            .map(|r| spawn_background_log_drainer(r, Arc::clone(&log_file), Arc::clone(&tail)));
        let err_handle = child
            .stderr
            .take()
            .map(|r| spawn_background_log_drainer(r, Arc::clone(&log_file), Arc::clone(&tail)));

        let on_complete = Arc::clone(&self.on_complete);
        let mon_job_id = job_id.clone();
        let mon_command = command_text.to_string();
        let mon_root = root.to_path_buf();
        let mon_output_path = output_path.clone();

        std::thread::Builder::new()
            .name(format!("blyte-bg-bash-{job_id}"))
            .spawn(move || {
                let exit_code = match child.wait() {
                    Ok(status) => match background_exit_code(status) {
                        Ok(code) => code,
                        Err(err) => panic!("{err}"),
                    },
                    Err(_) => 1,
                };
                if let Some(h) = out_handle {
                    let _ = h.join();
                }
                if let Some(h) = err_handle {
                    let _ = h.join();
                }
                if let Ok(mut f) = log_file.lock() {
                    let _ = f.flush();
                }
                let duration_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                let (raw_tail, truncated) = match take_background_tail(tail) {
                    Ok(taken) => taken,
                    Err(err) => panic!("{err}"),
                };
                let (safe_command, safe_tail) = match crate::redact::Redactor::for_root(&mon_root) {
                    Ok(redactor) => (
                        redactor.apply(&mon_command),
                        redactor.apply(&bound_output(raw_tail.trim_end())),
                    ),
                    Err(err) => (mon_command, format!("[output withheld: {err}]")),
                };
                on_complete(BackgroundBashCompletion {
                    job_id: mon_job_id,
                    command: safe_command,
                    exit_code,
                    duration_ms,
                    output_path: mon_output_path,
                    output_tail: safe_tail,
                    truncated,
                    unsandboxed,
                    request_id,
                });
            })
            .map_err(|e| format!("failed to spawn background command monitor: {e}"))?;

        Ok(BackgroundBashStarted {
            job_id,
            output_path,
        })
    }
}

/// Returns the compact `update_summary` [`ToolSpec`] exposed in conversation mode.
pub fn update_summary_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "update_summary".into(),
        description: "Update this surface's rolling Summary tab (goal, in_progress, done, next). Omitted fields preserve existing values; provided fields replace that field. Call whenever the user's goal shifts or a milestone completes or lands.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "goal": {
                    "type": "string",
                    "description": "Short 1-2 sentence statement of what we are working towards (up to 500 chars)"
                },
                "in_progress": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Active work items currently underway (up to 12 items)"
                },
                "done": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Completed milestones or landed PRs (up to 12 items)"
                },
                "next": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Upcoming steps or blockers (up to 12 items)"
                }
            }
        }),
    }
}

/// Returns the single compact `browser` [`ToolSpec`] exposed in conversation mode.
pub fn browser_tool_spec() -> ToolSpec {
    ToolSpec {
        name: "browser".into(),
        description: "Automate a local Chrome/Chromium page via CDP. Actions: open, snapshot, click, hover, select, upload, type, press, scroll, wait, eval, console, network, tabs, screenshot, close. Set visible: true to open a visible Chrome window the user can watch or sign into.".into(),
        parameters: json!({
            "type": "object",
            "properties": {
                "action": {
                    "type": "string",
                    "enum": [
                        "open",
                        "snapshot",
                        "click",
                        "hover",
                        "select",
                        "upload",
                        "type",
                        "press",
                        "scroll",
                        "wait",
                        "eval",
                        "console",
                        "network",
                        "tabs",
                        "screenshot",
                        "close"
                    ],
                    "description": "Browser action to perform"
                },
                "url": {
                    "type": "string",
                    "description": "http:// or https:// URL to navigate to (for action: open)"
                },
                "visible": {
                    "type": "boolean",
                    "description": "Set visible: true to open a visible Chrome window the user can watch or sign into (defaults to false headless)"
                },
                "target": {
                    "type": "string",
                    "description": "Element ref from snapshot (e.g. e1), CSS selector (for click, hover, select, upload, type, or wait), or tab index/id/substring (for tabs)"
                },
                "tab": {
                    "type": "string",
                    "description": "0-based tab index, target id, or URL/title substring to switch to (for tabs; omit to list open tabs)"
                },
                "text": {
                    "type": "string",
                    "description": "Text to enter into the target input (for type), option value/label (for select), single local file path (for upload when files is omitted), or visible text substring to wait for in document.body.innerText (for wait)"
                },
                "value": {
                    "type": "string",
                    "description": "Option value or visible label to choose from a <select> element (for select)"
                },
                "files": {
                    "type": "array",
                    "items": { "type": "string" },
                    "description": "Local file path(s) to upload to an <input type=\"file\"> element (for upload)"
                },
                "timeout_ms": {
                    "type": "integer",
                    "description": "Maximum wait duration in milliseconds (for wait, default 10000, clamped to 100..=30000)"
                },
                "clear": {
                    "type": "boolean",
                    "description": "Clear existing input before typing (for type) or clear buffer after reading (for console or network)"
                },
                "failed_only": {
                    "type": "boolean",
                    "description": "Return only failed requests (HTTP status >= 400 or network loading failures) (for network, defaults to false)"
                },
                "submit": {
                    "type": "boolean",
                    "description": "Press Enter after typing (for type)"
                },
                "key": {
                    "type": "string",
                    "description": "Keyboard key name such as Enter, Escape, Tab, Backspace, or ArrowDown (for press)"
                },
                "direction": {
                    "type": "string",
                    "enum": ["up", "down", "top", "bottom"],
                    "description": "Scroll direction (for scroll, defaults to down)"
                },
                "amount": {
                    "type": "integer",
                    "description": "Scroll distance in CSS pixels for up/down (for scroll)"
                },
                "expression": {
                    "type": "string",
                    "description": "JavaScript expression to evaluate on the page (for eval)"
                },
                "full_page": {
                    "type": "boolean",
                    "description": "Capture the full scrollable page instead of just the viewport (for screenshot)"
                }
            },
            "required": ["action"]
        }),
    }
}

/// Execution mode determining which optional tool surfaces may be exposed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolMode {
    Conversation,
    Implementer,
    Research,
}

impl ToolMode {
    pub fn allows_surface_tools(self) -> bool {
        matches!(self, ToolMode::Conversation)
    }

    pub fn allows_report_issue(self) -> bool {
        matches!(self, ToolMode::Implementer | ToolMode::Research)
    }
}

pub const REPORT_ISSUE_SUMMARY_MAX_CHARS: usize = 1_000;
pub const REPORT_ISSUE_CATEGORIES: [&str; 4] = ["task", "environment", "tool", "gate"];

/// A friction issue recorded by the agent during an unattended run via `report_issue`.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReportedIssue {
    pub category: String,
    pub summary: String,
    pub turn: usize,
}

/// Validates `report_issue` tool arguments and returns `(category, bounded_summary)`.
pub fn parse_report_issue_args(args: &Value) -> Result<(String, String), String> {
    let category = args
        .get("category")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "report_issue requires a string `category` (one of: {})",
                REPORT_ISSUE_CATEGORIES.join(", ")
            )
        })?;
    if !REPORT_ISSUE_CATEGORIES.contains(&category) {
        return Err(format!(
            "unknown report_issue category `{category}`; expected one of: {}",
            REPORT_ISSUE_CATEGORIES.join(", ")
        ));
    }
    let raw_summary = args
        .get("summary")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "report_issue requires a non-empty string `summary`".to_string())?;
    let summary: String = raw_summary
        .chars()
        .take(REPORT_ISSUE_SUMMARY_MAX_CHARS)
        .collect();
    Ok((category.to_string(), summary))
}

pub const PUBLISH_TITLE_MAX_CHARS: usize = 200;
pub const PUBLISH_BODY_MAX_BYTES: usize = 20_000;

static READ_ROOTS: std::sync::RwLock<Vec<PathBuf>> = std::sync::RwLock::new(Vec::new());
static DISPATCH_CMD: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);
static BLYTE_TOOL: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static BACKGROUND_STARTUP_WAIT_OVERRIDE: std::sync::RwLock<Option<Duration>> =
    std::sync::RwLock::new(None);
static BLYTE_TASKS_DIR: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static BLYTE_RUN_STORE: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static IN_PLACE_LOCK_PATH: std::sync::RwLock<Option<PathBuf>> = std::sync::RwLock::new(None);
static BLYTE_SURFACE: std::sync::RwLock<Option<String>> = std::sync::RwLock::new(None);
static APPROVAL: std::sync::RwLock<Option<ApprovalConfig>> = std::sync::RwLock::new(None);
static PEER_TOOLS: std::sync::RwLock<Option<Arc<dyn PeerTools>>> = std::sync::RwLock::new(None);
static PUBLISH_TOOL: std::sync::RwLock<Option<Arc<dyn PublishTool>>> = std::sync::RwLock::new(None);
static LAND_TOOL: std::sync::RwLock<Option<Arc<dyn LandTool>>> = std::sync::RwLock::new(None);
static WRITE_SCOPE: std::sync::RwLock<Option<WriteScope>> = std::sync::RwLock::new(None);
static GLOBAL_MCP_TOOLS: std::sync::RwLock<Option<Arc<dyn McpToolAccess>>> =
    std::sync::RwLock::new(None);
static GLOBAL_WEB_TOOLS: std::sync::RwLock<Option<Arc<dyn WebToolAccess>>> =
    std::sync::RwLock::new(None);
static GLOBAL_BROWSER_TOOLS: std::sync::RwLock<Option<Arc<dyn BrowserToolAccess>>> =
    std::sync::RwLock::new(None);
static GLOBAL_SUMMARY_TOOLS: std::sync::RwLock<Option<Arc<dyn SummaryToolAccess>>> =
    std::sync::RwLock::new(None);
static GLOBAL_BACKGROUND_BASH: std::sync::RwLock<Option<Arc<dyn BackgroundBash>>> =
    std::sync::RwLock::new(None);
pub type RequestIdMinter = Arc<dyn Fn() -> String + Send + Sync>;

#[derive(Clone)]
pub struct ActiveRequestHandle(Arc<std::sync::Mutex<ActiveRequestState>>);

struct ActiveRequestState {
    id: String,
    minter: Option<RequestIdMinter>,
}

static FALLBACK_REQUEST_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

thread_local! {
    static BLYTE_REQUEST: std::cell::RefCell<Option<ActiveRequestHandle>> = const { std::cell::RefCell::new(None) };
    static BLYTE_STARTED_BY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    static MCP_TOOLS: std::cell::RefCell<Option<Option<Arc<dyn McpToolAccess>>>> = const { std::cell::RefCell::new(None) };
    static WEB_TOOLS: std::cell::RefCell<Option<Option<Arc<dyn WebToolAccess>>>> = const { std::cell::RefCell::new(None) };
    static BROWSER_TOOLS: std::cell::RefCell<Option<Option<Arc<dyn BrowserToolAccess>>>> = const { std::cell::RefCell::new(None) };
    static SUMMARY_TOOLS: std::cell::RefCell<Option<Option<Arc<dyn SummaryToolAccess>>>> = const { std::cell::RefCell::new(None) };
    static BACKGROUND_BASH: std::cell::RefCell<Option<Option<Arc<dyn BackgroundBash>>>> = const { std::cell::RefCell::new(None) };
}

/// Absolute, canonical directories where `write` and `edit` may write without user approval.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WriteScope {
    pub allowed: Vec<PathBuf>,
    pub edit_worktrees: Option<PathBuf>,
}

fn refused_blyte_tool_command(args: &[String]) -> Option<&'static str> {
    let first = args.first().map(|s| s.as_str())?;
    if first == "combine" {
        return Some("combine");
    }
    if first == "review" {
        let mut iter = args[1..].iter();
        while let Some(arg) = iter.next() {
            if arg == "--" {
                break;
            }
            if arg == "--model-review" {
                return Some("review --model-review");
            }
            let verdict_val = if arg == "--verdict" {
                iter.next().map(|s| s.as_str())
            } else {
                arg.strip_prefix("--verdict=")
            };
            if let Some(val) = verdict_val {
                if val.eq_ignore_ascii_case("accepted") {
                    return Some("review --verdict accepted");
                }
                if val.eq_ignore_ascii_case("fixed") {
                    return Some("review --verdict fixed");
                }
            }
        }
    }
    None
}

pub const BLYTE_TOOL_COMMANDS: [&str; 9] = [
    "dispatch",
    "wait",
    "status",
    "review",
    "plan",
    "init",
    "clean",
    "edit-start",
    "edit-finish",
];

pub const BLYTE_TOOL_NO_REPO_COMMANDS: [&str; 4] = ["dispatch", "wait", "status", "review"];

const NO_REPO_REFUSED_COMMANDS: [&str; 6] =
    ["plan", "init", "clean", "edit-start", "edit-finish", "undo"];

const DISPATCH_VALUE_FLAGS: [&str; 20] = [
    "-g",
    "--gate",
    "--tag",
    "--plan",
    "--plan-task",
    "--request",
    "--surface",
    "--started-by",
    "--base",
    "--report-to",
    "-m",
    "--model",
    "--max-seconds",
    "--max-turns",
    "--max-cost",
    "--fold-budget",
    "--sandbox",
    "--network",
    "--allow-read",
    "--pass-env",
];

const EDIT_FINISH_VALUE_FLAGS: [&str; 4] = ["--message", "--request", "--surface", "--started-by"];

pub const REFUSED_DISPATCH_OPTIONS: [&str; 6] = [
    "--sandbox",
    "--network",
    "--allow-read",
    "--pass-env",
    "--gate",
    "--no-path-check",
];

pub fn refused_dispatch_option_message(option: &str) -> String {
    format!("do not pass {option}; only the user can loosen a run's sandbox or replace its checks")
}

fn refused_dispatch_option(args: &[String]) -> Option<&'static str> {
    for arg in args.iter().skip(1) {
        for &opt in &REFUSED_DISPATCH_OPTIONS {
            if arg == opt
                || arg
                    .strip_prefix(opt)
                    .is_some_and(|rest| rest.starts_with('='))
            {
                return Some(opt);
            }
        }
        if arg.starts_with("-g") {
            return Some("-g");
        }
    }
    None
}

pub fn set_blyte_request(request: Option<String>) {
    let handle = request.map(|id| {
        ActiveRequestHandle(Arc::new(std::sync::Mutex::new(ActiveRequestState {
            id,
            minter: None,
        })))
    });
    BLYTE_REQUEST.with(|slot| {
        *slot.borrow_mut() = handle;
    });
}

pub fn set_blyte_request_with_minter(request: String, minter: RequestIdMinter) {
    let handle = ActiveRequestHandle(Arc::new(std::sync::Mutex::new(ActiveRequestState {
        id: request,
        minter: Some(minter),
    })));
    BLYTE_REQUEST.with(|slot| {
        *slot.borrow_mut() = Some(handle);
    });
}

pub fn blyte_request_handle() -> Option<ActiveRequestHandle> {
    BLYTE_REQUEST.with(|slot| slot.borrow().clone())
}

pub fn set_blyte_request_handle(handle: Option<ActiveRequestHandle>) {
    BLYTE_REQUEST.with(|slot| {
        *slot.borrow_mut() = handle;
    });
}

pub fn blyte_request() -> Option<String> {
    BLYTE_REQUEST.with(|slot| {
        slot.borrow().as_ref().map(|handle| {
            handle
                .0
                .lock()
                .expect("active request state lock poisoned")
                .id
                .clone()
        })
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RequestPublishState {
    Open,
    Published,
    Closed,
}

fn published_request_state(root: &Path, request_id: &str) -> Result<RequestPublishState, String> {
    let path = root
        .join(".wt")
        .join("combined")
        .join(format!("{request_id}.published.json"));
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(RequestPublishState::Open);
        }
        Err(e) => return Err(format!("failed to read {}: {e}", path.display())),
    };
    let val = serde_json::from_str::<Value>(&raw)
        .map_err(|e| format!("failed to parse {}: {e}", path.display()))?;
    let has_non_empty_str = |key: &str| {
        val.get(key)
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    };
    let landed = has_non_empty_str("landed_head");
    let archived = val.get("archived_at").and_then(|v| v.as_u64()).is_some();
    if landed || archived {
        return Ok(RequestPublishState::Closed);
    }
    if has_non_empty_str("pull_request_url") || has_non_empty_str("pushed_commit") {
        return Ok(RequestPublishState::Published);
    }
    Ok(RequestPublishState::Open)
}

fn request_is_landing(request_id: &str) -> bool {
    land_tool().is_some_and(|tool| tool.is_landing(request_id))
}

fn base_targets_request(explicit_base: Option<&str>, request_id: &str) -> bool {
    let Some(base) = explicit_base.map(str::trim).filter(|b| !b.is_empty()) else {
        return false;
    };
    let target = base.strip_prefix("refs/heads/").unwrap_or(base);
    target.strip_prefix("blyte/") == Some(request_id)
}

fn read_edit_record_base(root: &Path, edit_id: &str) -> Option<String> {
    if validate_dispatch_id(edit_id).is_err() {
        return None;
    }
    let path = root.join(".wt").join(format!("{edit_id}.edit.json"));
    let raw = std::fs::read_to_string(&path).ok()?;
    let val = serde_json::from_str::<Value>(&raw).ok()?;
    val.get("base")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

fn mint_fallback_request_id() -> Result<String, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))?
        .as_secs();
    let seq = FALLBACK_REQUEST_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    Ok(format!("r{secs}-{seq}"))
}

/// Rotates the active thread-local request ID to a freshly minted ID when it currently
/// matches `request`, so subsequent dispatches, edits, or background commands in the same
/// turn do not attach to `request`.
pub fn rotate_blyte_request_if_matching(request: &str) -> Result<Option<String>, String> {
    let Some(handle) = blyte_request_handle() else {
        return Ok(None);
    };
    let mut state = handle
        .0
        .lock()
        .map_err(|_| "active request state lock poisoned".to_string())?;
    if state.id != request {
        return Ok(Some(state.id.clone()));
    }
    let next = match state.minter.as_ref() {
        Some(minter) => minter(),
        None => mint_fallback_request_id()?,
    };
    if next == state.id {
        return Err(format!(
            "request ID minter returned already-active request ID `{next}`"
        ));
    }
    state.id = next.clone();
    Ok(Some(next))
}

/// Returns the active request ID for a new dispatch or direct edit without an explicit
/// follow-up base branch, minting a fresh ID when the current request is published,
/// landing, landed, or archived.
pub fn resolve_blyte_request_for_dispatch(root: &Path) -> Result<Option<String>, String> {
    resolve_blyte_request_for_dispatch_with_base(root, None)
}

/// Returns the active request ID for a new dispatch or direct edit, minting a fresh ID
/// whenever the current request is landing, landed, or archived, or when it is already
/// published and `explicit_base` does not explicitly target `blyte/<current-request>`.
pub fn resolve_blyte_request_for_dispatch_with_base(
    root: &Path,
    explicit_base: Option<&str>,
) -> Result<Option<String>, String> {
    let Some(handle) = blyte_request_handle() else {
        return Ok(None);
    };
    let mut state = handle
        .0
        .lock()
        .map_err(|_| "active request state lock poisoned".to_string())?;
    for _ in 0..64 {
        let can_reuse = !request_is_landing(&state.id)
            && match published_request_state(root, &state.id)? {
                RequestPublishState::Open => true,
                RequestPublishState::Published => base_targets_request(explicit_base, &state.id),
                RequestPublishState::Closed => false,
            };
        if can_reuse {
            return Ok(Some(state.id.clone()));
        }
        let next = match state.minter.as_ref() {
            Some(minter) => minter(),
            None => mint_fallback_request_id()?,
        };
        if next == state.id {
            return Err(format!(
                "request ID minter returned unavailable request ID `{next}`"
            ));
        }
        state.id = next;
    }
    Err(format!(
        "failed to mint an open request ID after 64 attempts (last: `{}`)",
        state.id
    ))
}

pub fn set_blyte_started_by(name: Option<String>) {
    BLYTE_STARTED_BY.with(|slot| {
        *slot.borrow_mut() = name;
    });
}

pub fn blyte_started_by() -> Option<String> {
    BLYTE_STARTED_BY.with(|slot| slot.borrow().clone())
}

pub fn set_blyte_tool(exe: Option<std::path::PathBuf>) {
    match BLYTE_TOOL.write() {
        Ok(mut lock) => *lock = exe,
        Err(poisoned) => *poisoned.into_inner() = exe,
    }
}

pub fn set_background_startup_wait(wait: Option<Duration>) {
    match BACKGROUND_STARTUP_WAIT_OVERRIDE.write() {
        Ok(mut lock) => *lock = wait,
        Err(poisoned) => *poisoned.into_inner() = wait,
    }
}

fn read_background_startup_wait(
    lock: &std::sync::RwLock<Option<Duration>>,
) -> Result<Duration, String> {
    lock.read()
        .map(|r| r.unwrap_or(BACKGROUND_STARTUP_WAIT))
        .map_err(|e| format!("background startup wait lock is poisoned: {e}"))
}

fn background_startup_wait() -> Result<Duration, String> {
    read_background_startup_wait(&BACKGROUND_STARTUP_WAIT_OVERRIDE)
}

pub fn blyte_tool() -> Option<PathBuf> {
    BLYTE_TOOL
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_blyte_tasks_dir(dir: Option<PathBuf>) {
    match BLYTE_TASKS_DIR.write() {
        Ok(mut lock) => *lock = dir,
        Err(poisoned) => *poisoned.into_inner() = dir,
    }
}

pub fn blyte_tasks_dir() -> Option<PathBuf> {
    BLYTE_TASKS_DIR
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_blyte_run_store(dir: Option<PathBuf>) {
    match BLYTE_RUN_STORE.write() {
        Ok(mut lock) => *lock = dir,
        Err(poisoned) => *poisoned.into_inner() = dir,
    }
}

pub fn blyte_run_store() -> Option<PathBuf> {
    BLYTE_RUN_STORE
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_in_place_lock_path(path: Option<PathBuf>) {
    match IN_PLACE_LOCK_PATH.write() {
        Ok(mut lock) => *lock = path,
        Err(poisoned) => *poisoned.into_inner() = path,
    }
}

pub fn in_place_lock_path() -> Option<PathBuf> {
    IN_PLACE_LOCK_PATH
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_blyte_surface(surface: Option<String>) {
    match BLYTE_SURFACE.write() {
        Ok(mut lock) => *lock = surface,
        Err(poisoned) => *poisoned.into_inner() = surface,
    }
}

pub fn blyte_surface() -> Option<String> {
    BLYTE_SURFACE
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_approval(config: Option<ApprovalConfig>) {
    match APPROVAL.write() {
        Ok(mut lock) => *lock = config,
        Err(poisoned) => *poisoned.into_inner() = config,
    }
}

pub fn approval() -> Option<ApprovalConfig> {
    APPROVAL
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_peer_tools(tools: Option<Arc<dyn PeerTools>>) {
    match PEER_TOOLS.write() {
        Ok(mut lock) => *lock = tools,
        Err(poisoned) => *poisoned.into_inner() = tools,
    }
}

pub fn peer_tools() -> Option<Arc<dyn PeerTools>> {
    PEER_TOOLS
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_publish_tool(tool: Option<Arc<dyn PublishTool>>) {
    match PUBLISH_TOOL.write() {
        Ok(mut lock) => *lock = tool,
        Err(poisoned) => *poisoned.into_inner() = tool,
    }
}

pub fn publish_tool() -> Option<Arc<dyn PublishTool>> {
    PUBLISH_TOOL
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_land_tool(tool: Option<Arc<dyn LandTool>>) {
    match LAND_TOOL.write() {
        Ok(mut lock) => *lock = tool,
        Err(poisoned) => *poisoned.into_inner() = tool,
    }
}

pub fn land_tool() -> Option<Arc<dyn LandTool>> {
    LAND_TOOL
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

pub fn set_global_mcp_tools(tools: Option<Arc<dyn McpToolAccess>>) {
    match GLOBAL_MCP_TOOLS.write() {
        Ok(mut lock) => *lock = tools,
        Err(poisoned) => *poisoned.into_inner() = tools,
    }
}

fn read_global_mcp_tools(
    lock: &std::sync::RwLock<Option<Arc<dyn McpToolAccess>>>,
) -> Result<Option<Arc<dyn McpToolAccess>>, String> {
    lock.read()
        .map(|r| r.clone())
        .map_err(|e| format!("global MCP tools lock is poisoned: {e}"))
}

pub fn global_mcp_tools() -> Result<Option<Arc<dyn McpToolAccess>>, String> {
    read_global_mcp_tools(&GLOBAL_MCP_TOOLS)
}

pub fn set_mcp_tools(tools: Option<Arc<dyn McpToolAccess>>) {
    MCP_TOOLS.with(|cell| *cell.borrow_mut() = Some(tools));
}

pub fn mcp_tools_override() -> Option<Option<Arc<dyn McpToolAccess>>> {
    MCP_TOOLS.with(|cell| cell.borrow().clone())
}

pub fn restore_mcp_tools_override(prev: Option<Option<Arc<dyn McpToolAccess>>>) {
    MCP_TOOLS.with(|cell| *cell.borrow_mut() = prev);
}

pub fn mcp_tools() -> Result<Option<Arc<dyn McpToolAccess>>, String> {
    if let Some(local) = MCP_TOOLS.with(|cell| cell.borrow().clone()) {
        return Ok(local);
    }
    global_mcp_tools()
}

pub fn set_global_web_tools(tools: Option<Arc<dyn WebToolAccess>>) {
    match GLOBAL_WEB_TOOLS.write() {
        Ok(mut lock) => *lock = tools,
        Err(poisoned) => *poisoned.into_inner() = tools,
    }
}

fn read_global_web_tools(
    lock: &std::sync::RwLock<Option<Arc<dyn WebToolAccess>>>,
) -> Result<Option<Arc<dyn WebToolAccess>>, String> {
    lock.read()
        .map(|r| r.clone())
        .map_err(|e| format!("global web tools lock is poisoned: {e}"))
}

pub fn global_web_tools() -> Result<Option<Arc<dyn WebToolAccess>>, String> {
    read_global_web_tools(&GLOBAL_WEB_TOOLS)
}

pub fn set_web_tools(tools: Option<Arc<dyn WebToolAccess>>) {
    WEB_TOOLS.with(|cell| *cell.borrow_mut() = Some(tools));
}

pub fn web_tools_override() -> Option<Option<Arc<dyn WebToolAccess>>> {
    WEB_TOOLS.with(|cell| cell.borrow().clone())
}

pub fn restore_web_tools_override(prev: Option<Option<Arc<dyn WebToolAccess>>>) {
    WEB_TOOLS.with(|cell| *cell.borrow_mut() = prev);
}

pub fn web_tools() -> Result<Option<Arc<dyn WebToolAccess>>, String> {
    if let Some(local) = WEB_TOOLS.with(|cell| cell.borrow().clone()) {
        return Ok(local);
    }
    global_web_tools()
}

pub fn set_global_browser_tools(tools: Option<Arc<dyn BrowserToolAccess>>) {
    match GLOBAL_BROWSER_TOOLS.write() {
        Ok(mut lock) => *lock = tools,
        Err(poisoned) => *poisoned.into_inner() = tools,
    }
}

fn read_global_browser_tools(
    lock: &std::sync::RwLock<Option<Arc<dyn BrowserToolAccess>>>,
) -> Result<Option<Arc<dyn BrowserToolAccess>>, String> {
    lock.read()
        .map(|r| r.clone())
        .map_err(|e| format!("global browser tools lock is poisoned: {e}"))
}

pub fn global_browser_tools() -> Result<Option<Arc<dyn BrowserToolAccess>>, String> {
    read_global_browser_tools(&GLOBAL_BROWSER_TOOLS)
}

pub fn set_browser_tools(tools: Option<Arc<dyn BrowserToolAccess>>) {
    BROWSER_TOOLS.with(|cell| *cell.borrow_mut() = Some(tools));
}

pub fn browser_tools_override() -> Option<Option<Arc<dyn BrowserToolAccess>>> {
    BROWSER_TOOLS.with(|cell| cell.borrow().clone())
}

pub fn restore_browser_tools_override(prev: Option<Option<Arc<dyn BrowserToolAccess>>>) {
    BROWSER_TOOLS.with(|cell| *cell.borrow_mut() = prev);
}

pub fn browser_tools() -> Result<Option<Arc<dyn BrowserToolAccess>>, String> {
    if let Some(local) = BROWSER_TOOLS.with(|cell| cell.borrow().clone()) {
        return Ok(local);
    }
    global_browser_tools()
}

/// Thread-local RAII guard that installs a [`BrowserToolAccess`] override and restores the
/// previous thread-local override on drop.
pub struct BrowserToolsGuard {
    prev: Option<Option<Arc<dyn BrowserToolAccess>>>,
}

impl BrowserToolsGuard {
    /// Installs `tools` on the current thread and returns a guard that restores the previous override.
    pub fn enter(tools: Option<Arc<dyn BrowserToolAccess>>) -> Self {
        let prev = browser_tools_override();
        set_browser_tools(tools);
        Self { prev }
    }
}

impl Drop for BrowserToolsGuard {
    fn drop(&mut self) {
        restore_browser_tools_override(self.prev.take());
    }
}

pub fn set_global_summary_tools(tools: Option<Arc<dyn SummaryToolAccess>>) {
    match GLOBAL_SUMMARY_TOOLS.write() {
        Ok(mut lock) => *lock = tools,
        Err(poisoned) => *poisoned.into_inner() = tools,
    }
}

fn read_global_summary_tools(
    lock: &std::sync::RwLock<Option<Arc<dyn SummaryToolAccess>>>,
) -> Result<Option<Arc<dyn SummaryToolAccess>>, String> {
    lock.read()
        .map(|r| r.clone())
        .map_err(|e| format!("global summary tools lock is poisoned: {e}"))
}

pub fn global_summary_tools() -> Result<Option<Arc<dyn SummaryToolAccess>>, String> {
    read_global_summary_tools(&GLOBAL_SUMMARY_TOOLS)
}

pub fn set_summary_tools(tools: Option<Arc<dyn SummaryToolAccess>>) {
    SUMMARY_TOOLS.with(|cell| *cell.borrow_mut() = Some(tools));
}

pub fn summary_tools_override() -> Option<Option<Arc<dyn SummaryToolAccess>>> {
    SUMMARY_TOOLS.with(|cell| cell.borrow().clone())
}

pub fn restore_summary_tools_override(prev: Option<Option<Arc<dyn SummaryToolAccess>>>) {
    SUMMARY_TOOLS.with(|cell| *cell.borrow_mut() = prev);
}

pub fn summary_tools() -> Result<Option<Arc<dyn SummaryToolAccess>>, String> {
    if let Some(local) = SUMMARY_TOOLS.with(|cell| cell.borrow().clone()) {
        return Ok(local);
    }
    global_summary_tools()
}

/// Thread-local RAII guard that installs a [`SummaryToolAccess`] override and restores the
/// previous thread-local override on drop.
pub struct SummaryToolsGuard {
    prev: Option<Option<Arc<dyn SummaryToolAccess>>>,
}

impl SummaryToolsGuard {
    /// Installs `tools` on the current thread and returns a guard that restores the previous override.
    pub fn enter(tools: Option<Arc<dyn SummaryToolAccess>>) -> Self {
        let prev = summary_tools_override();
        set_summary_tools(tools);
        Self { prev }
    }
}

impl Drop for SummaryToolsGuard {
    fn drop(&mut self) {
        restore_summary_tools_override(self.prev.take());
    }
}

pub fn set_global_background_bash(handler: Option<Arc<dyn BackgroundBash>>) {
    match GLOBAL_BACKGROUND_BASH.write() {
        Ok(mut lock) => *lock = handler,
        Err(poisoned) => *poisoned.into_inner() = handler,
    }
}

fn read_global_background_bash(
    lock: &std::sync::RwLock<Option<Arc<dyn BackgroundBash>>>,
) -> Result<Option<Arc<dyn BackgroundBash>>, String> {
    lock.read()
        .map(|r| r.clone())
        .map_err(|e| format!("global background bash lock is poisoned: {e}"))
}

pub fn global_background_bash() -> Result<Option<Arc<dyn BackgroundBash>>, String> {
    read_global_background_bash(&GLOBAL_BACKGROUND_BASH)
}

pub fn set_background_bash(handler: Option<Arc<dyn BackgroundBash>>) {
    BACKGROUND_BASH.with(|cell| *cell.borrow_mut() = Some(handler));
}

pub fn background_bash_override() -> Option<Option<Arc<dyn BackgroundBash>>> {
    BACKGROUND_BASH.with(|cell| cell.borrow().clone())
}

pub fn restore_background_bash_override(prev: Option<Option<Arc<dyn BackgroundBash>>>) {
    BACKGROUND_BASH.with(|cell| *cell.borrow_mut() = prev);
}

pub fn background_bash() -> Result<Option<Arc<dyn BackgroundBash>>, String> {
    if let Some(local) = BACKGROUND_BASH.with(|cell| cell.borrow().clone()) {
        return Ok(local);
    }
    global_background_bash()
}

/// Thread-local RAII guard that installs a [`BackgroundBash`] override and restores the
/// previous thread-local override on drop.
pub struct BackgroundBashGuard {
    prev: Option<Option<Arc<dyn BackgroundBash>>>,
}

impl BackgroundBashGuard {
    /// Installs `handler` on the current thread and returns a guard that restores the previous override.
    pub fn enter(handler: Option<Arc<dyn BackgroundBash>>) -> Self {
        let prev = background_bash_override();
        set_background_bash(handler);
        Self { prev }
    }
}

impl Drop for BackgroundBashGuard {
    fn drop(&mut self) {
        restore_background_bash_override(self.prev.take());
    }
}

pub fn set_write_scope(scope: Option<WriteScope>) {
    match WRITE_SCOPE.write() {
        Ok(mut lock) => *lock = scope,
        Err(poisoned) => *poisoned.into_inner() = scope,
    }
}

pub fn write_scope() -> Option<WriteScope> {
    WRITE_SCOPE
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

/// Set the host dispatch command for the conversation model's `dispatch` tool.
pub fn set_dispatch_cmd(cmd: Option<String>) {
    match DISPATCH_CMD.write() {
        Ok(mut lock) => *lock = cmd,
        Err(poisoned) => *poisoned.into_inner() = cmd,
    }
}

/// The currently configured dispatch command, if any.
pub fn dispatch_cmd() -> Option<String> {
    DISPATCH_CMD
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

/// Extra directories allowed for reading with `read` and `grep`.
///
/// Later calls replace earlier ones.
pub fn set_read_roots(roots: Vec<PathBuf>) {
    match READ_ROOTS.write() {
        Ok(mut lock) => *lock = roots,
        Err(poisoned) => *poisoned.into_inner() = roots,
    }
}

/// The directories set with `set_read_roots`.
pub fn read_roots() -> Vec<PathBuf> {
    READ_ROOTS
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone())
}

/// Output over this many lines is distilled to head and tail before entering context.
///
/// Sized from measurement, not intuition: across 64 recorded command outputs the median was
/// 165-307 lines and exactly one exceeded a thousand -- at 25,105 lines, 88% of that run's
/// entire output volume and 26x the next largest (FINDINGS 13.26). The distribution is a heavy
/// tail, so the bound exists for the rare case; it must not clip the common one.
pub const OUTPUT_LINE_BUDGET: usize = 400;

/// Lines a `read` returns at once, within `MAX_OUTPUT_CHARS`. Larger than `OUTPUT_LINE_BUDGET`
/// because a file the model asked for is the point, not noise: at 400 lines a dogfood run spent
/// 15 turns paging through one 650-line file, each re-sending the whole prompt.
pub const READ_LINE_BUDGET: usize = 2_000;

/// Most matches a single search returns. The count of what was cut is always reported, so a
/// truncated search reads as truncated rather than as a complete answer with few hits.
pub const MAX_MATCHES: usize = 500;

/// Target excerpt budget for `grep` matches inside long lines. Minified code puts megabytes on one
/// line; centering around each match keeps hits readable without flooding output.
pub const MAX_LINE_CHARS: usize = 1_500;

/// Retained for public API compatibility with `bound_output_with`; tool output is bounded by
/// `OUTPUT_LINE_BUDGET` / `READ_LINE_BUDGET` and `MAX_OUTPUT_CHARS` rather than per-line clipping.
pub const READ_LINE_CHARS: usize = 2_000;

/// Most characters a single tool result may carry (about 15K tokens), after line distillation.
/// The final guarantee that one result cannot swamp the context.
pub const MAX_OUTPUT_CHARS: usize = 60_000;

const SMALL_OUTPUT_LINE_CEILING: usize = 2_000;

/// `bound_output_lines` with an ignored per-line length argument, kept for API compatibility.
pub fn bound_output_with(text: &str, line_budget: usize, _line_chars: usize) -> String {
    bound_output_lines(text, line_budget)
}

/// `bound_output` with a caller-chosen line budget (`read` uses `READ_LINE_BUDGET`).
pub fn bound_output_lines(text: &str, line_budget: usize) -> String {
    let char_count = text.chars().count();
    let distilled = if char_count <= MAX_OUTPUT_CHARS {
        let effective = line_budget.max(SMALL_OUTPUT_LINE_CEILING);
        if text.lines().count() > effective {
            distil(text, effective)
        } else {
            return text.to_string();
        }
    } else {
        distil(text, line_budget)
    };
    let total = distilled.chars().count();
    if total <= MAX_OUTPUT_CHARS {
        return distilled;
    }
    let head_n = MAX_OUTPUT_CHARS * 2 / 3;
    let tail_n = MAX_OUTPUT_CHARS - head_n;
    let head: String = distilled.chars().take(head_n).collect();
    let tail: String = distilled.chars().skip(total - tail_n).collect();
    format!(
        "{head}\n\n[... {} chars elided by blyte ...]\n\n{tail}",
        total - head_n - tail_n
    )
}

/// Bound a tool's output by size: distil to `OUTPUT_LINE_BUDGET` lines, then cap the total at
/// `MAX_OUTPUT_CHARS`, keeping head and tail. Output within both limits passes through unchanged.
pub fn bound_output(text: &str) -> String {
    bound_output_lines(text, OUTPUT_LINE_BUDGET)
}

/// Match-centred excerpt for long lines.
///
/// When `text` has at most `max` characters, return it unchanged. Otherwise keep the whole match
/// (cut the match itself to `max` characters if it alone is longer) and split the rest of the
/// `max` budget evenly before and after it, shifting any unused side to the other; prefix
/// `…[<n> chars] ` when characters were dropped before, and suffix ` …[<n> chars]` when dropped
/// after, `<n>` being the count dropped. Never split a UTF-8 character.
pub fn excerpt_around(text: &str, start: usize, end: usize, max: usize) -> String {
    let total_chars = text.chars().count();
    if total_chars <= max {
        return text.to_string();
    }
    if start > text.len()
        || end > text.len()
        || start > end
        || !text.is_char_boundary(start)
        || !text.is_char_boundary(end)
    {
        return text.to_string();
    }

    let before = &text[..start];
    let matched = &text[start..end];
    let after = &text[end..];

    let before_chars = before.chars().count();
    let match_chars = matched.chars().count();
    let after_chars = after.chars().count();

    if match_chars >= max {
        let kept_match: String = matched.chars().take(max).collect();
        let dropped_before = before_chars;
        let dropped_after = after_chars + (match_chars - max);
        let mut out = String::new();
        if dropped_before > 0 {
            out.push_str(&format!("…[{dropped_before} chars] "));
        }
        out.push_str(&kept_match);
        if dropped_after > 0 {
            out.push_str(&format!(" …[{dropped_after} chars]"));
        }
        return out;
    }

    let rem = max - match_chars;
    let half_before = rem / 2;
    let half_after = rem - half_before;

    let (take_before, take_after) = if before_chars < half_before {
        let tb = before_chars;
        let ta = (rem - tb).min(after_chars);
        (tb, ta)
    } else if after_chars < half_after {
        let ta = after_chars;
        let tb = (rem - ta).min(before_chars);
        (tb, ta)
    } else {
        (half_before, half_after)
    };

    let dropped_before = before_chars - take_before;
    let dropped_after = after_chars - take_after;

    let mut out = String::new();
    if dropped_before > 0 {
        out.push_str(&format!("…[{dropped_before} chars] "));
    }
    let kept_before: String = before
        .chars()
        .skip(dropped_before)
        .take(take_before)
        .collect();
    out.push_str(&kept_before);
    out.push_str(matched);
    let kept_after: String = after.chars().take(take_after).collect();
    out.push_str(&kept_after);
    if dropped_after > 0 {
        out.push_str(&format!(" …[{dropped_after} chars]"));
    }
    out
}

/// Most matches `excerpt_matches` shows from one line.
const MAX_EXCERPTS_PER_LINE: usize = 10;

/// An excerpt of a long `text` showing every match in `found` (byte ranges, in order; at most
/// `MAX_EXCERPTS_PER_LINE`) with some context each, within about `max` characters. One match is
/// `excerpt_around`. On sanitize-git-repo the first match in a 21,367-character line was an
/// innocent `hf_cache_dir`; the secret was 15,000 characters later.
pub fn excerpt_matches(text: &str, found: &[(usize, usize)], max: usize) -> String {
    if found.len() <= 1 || text.chars().count() <= max {
        return match found.first() {
            Some(&(s, e)) => excerpt_around(text, s, e, max),
            None => text.to_string(),
        };
    }
    let shown = &found[..found.len().min(MAX_EXCERPTS_PER_LINE)];
    let match_chars: usize = shown.iter().map(|&(s, e)| text[s..e].chars().count()).sum();
    let context = max.saturating_sub(match_chars) / (2 * shown.len());
    // Char-index windows around each match, merged where they overlap.
    let to_char = |b: usize| text[..b].chars().count();
    let total = text.chars().count();
    let mut windows: Vec<(usize, usize)> = Vec::new();
    for &(s, e) in shown {
        let (cs, ce) = (to_char(s), to_char(e));
        let w = (cs.saturating_sub(context), (ce + context).min(total));
        match windows.last_mut() {
            Some(last) if w.0 <= last.1 => last.1 = last.1.max(w.1),
            _ => windows.push(w),
        }
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut pos = 0;
    for (i, &(a, b)) in windows.iter().enumerate() {
        if a > pos {
            if i == 0 {
                out.push_str(&format!("…[{} chars] ", a - pos));
            } else {
                out.push_str(&format!(" …[{} chars] ", a - pos));
            }
        }
        out.extend(&chars[a..b]);
        pos = b;
    }
    if pos < total {
        out.push_str(&format!(" …[{} chars]", total - pos));
    }
    if found.len() > shown.len() {
        out.push_str(&format!(
            " [{} more matches in this line]",
            found.len() - shown.len()
        ));
    }
    out
}

fn split_grep_prefix(line: &str) -> (&str, &str) {
    static PREFIX_RE: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"^(\d+:\d+:|\d+:|.*?:\d+:)").unwrap());
    if let Some(m) = PREFIX_RE.find(line) {
        (&line[..m.end()], &line[m.end()..])
    } else {
        ("", line)
    }
}

/// Ceiling on a single MODEL-ISSUED command.
///
/// Deliberately much shorter than the gate's budget, because the two have different shapes. A
/// verification suite legitimately runs for many minutes and gets its own longer deadline in
/// `run::Runner`. A command the model types while exploring is almost always seconds, and when
/// it is not it is usually wrong: the first live run opened with `find / -name pytest`, which
/// at the previous 900s ceiling was entitled to fifteen minutes of walking the filesystem
/// before anything intervened. Enforcing a bound is not enough on its own -- the bound has to
/// be near the size of the work.
///
/// 300s still accommodates a genuine `npm install` or `cargo build`. Past that the command is
/// killed, the model is told so, and it can re-issue something narrower.
pub const COMMAND_TIMEOUT: Duration = Duration::from_secs(300);

/// Ceiling on `blyte edit-finish`, which runs the repository's verification gate in the foreground
/// and therefore needs a gate-sized budget rather than the 300s exploration command limit.
pub const EDIT_FINISH_TIMEOUT: Duration = Duration::from_secs(3600);

pub fn blyte_command_timeout(subcommand: &str) -> Duration {
    if subcommand == "edit-finish" {
        EDIT_FINISH_TIMEOUT
    } else {
        COMMAND_TIMEOUT
    }
}

fn command_ceiling(name: &str, args: &Value) -> Duration {
    if name == "blyte" {
        if let Some(first) = args
            .get("args")
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
        {
            return blyte_command_timeout(first);
        }
    }
    COMMAND_TIMEOUT
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ToolOutcome {
    pub content: String,
    pub is_error: bool,
    pub images: Vec<blyte_provider::ImagePart>,
}

impl ToolOutcome {
    pub fn ok(s: impl Into<String>) -> Self {
        Self {
            content: s.into(),
            is_error: false,
            images: Vec::new(),
        }
    }
    pub fn err(s: impl Into<String>) -> Self {
        Self {
            content: s.into(),
            is_error: true,
            images: Vec::new(),
        }
    }
    pub fn ok_with_images(s: impl Into<String>, images: Vec<blyte_provider::ImagePart>) -> Self {
        Self {
            content: s.into(),
            is_error: false,
            images,
        }
    }
    pub fn with_images(mut self, images: Vec<blyte_provider::ImagePart>) -> Self {
        self.images = images;
        self
    }
    pub fn with_image(mut self, image: blyte_provider::ImagePart) -> Self {
        self.images.push(image);
        self
    }
}

/// Keep head and tail, drop the middle, and say how much was dropped.
///
/// Truncating the tail alone would be worse than useless for the case this exists for: a test
/// runner puts its summary at the end, so tail-clipping hides the answer and keeps the noise.
pub fn distil(text: &str, budget: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() <= budget {
        return text.to_string();
    }
    let head = budget * 2 / 3;
    let tail = budget - head;
    let dropped = lines.len() - budget;
    let mut out = lines[..head].join("\n");
    out.push_str(&format!(
        "\n\n[... {dropped} lines elided by blyte ...]\n\n"
    ));
    out.push_str(&lines[lines.len() - tail..].join("\n"));
    out
}

/// Resolve `.` and `..` textually, without touching the filesystem.
///
/// Belt to `canonicalize`'s braces, and not redundant. `Path::starts_with` compares COMPONENTS,
/// so `/ws/../../escaped.rs` lexically starts with `/ws` and passes a naive containment check.
/// That makes the whole escape guarantee rest on canonicalize normalising `..` -- true for
/// `std::fs` and for `readlink -f`, but a property of the implementation rather than of the
/// check. Normalising first means a weak or failing canonicalize cannot be walked past.
///
/// Leading `..` that would climb above the root are dropped rather than preserved: there is no
/// legitimate path above the workspace, so collapsing them keeps the result inside where the
/// caller can still reject it on its merits.
fn lexically_normalize(p: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                if !out.pop() {
                    // Nothing to pop: keep it so an escape remains visible to the check
                    // rather than silently becoming the root itself.
                    out.push("..");
                }
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Reject a path that escapes the workspace.
///
/// Checked against the CANONICAL path, so `../` and symlinks cannot walk out. The previous
/// harness relied on a prompt rule -- "confine all inspections to the workspace" -- which is
/// exactly the kind of instruction Invariant IV exists because agents ignore under pressure.
fn resolve_in_workspace(fs: &dyn Fs, root: &Path, raw: &str) -> Result<PathBuf, String> {
    let joined = lexically_normalize(&if Path::new(raw).is_absolute() {
        PathBuf::from(raw)
    } else {
        root.join(raw)
    });
    let root_c = fs
        .canonicalize(root)
        .map_err(|e| format!("workspace root unreadable: {e}"))?;

    // Canonicalise the NEAREST EXISTING ancestor, starting with the target itself. Walking
    // straight to `.parent()` was wrong for a directory target: `Path::new("/a/b/.").parent()`
    // is `/a`, not `/a/b`, so searching the workspace root as `.` resolved to its parent and was
    // refused. Starting at the target and climbing only when it does not exist keeps both cases
    // right -- an existing directory checks itself, a file about to be created checks the
    // directory it will land in -- and neither is waved through unchecked.
    let mut probe = joined.as_path();
    let probe_c = loop {
        if let Ok(c) = fs.canonicalize(probe) {
            break c;
        }
        match probe.parent() {
            Some(p) => probe = p,
            // Nothing in the chain exists: fall back to a lexical check rather than allowing it.
            None => break joined.clone(),
        }
    };
    if !probe_c.starts_with(&root_c) {
        return Err(format!("path escapes the workspace: {raw}"));
    }
    Ok(joined)
}

fn resolve_real_target(fs: &dyn Fs, path: &Path) -> Result<PathBuf, String> {
    let mut probe = path;
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs.canonicalize(probe) {
            Ok(mut resolved) => {
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e) => {
                let exists_or_unreadable = if fs.is_local() {
                    match std::fs::symlink_metadata(probe) {
                        Ok(_) => true,
                        Err(meta_err) => meta_err.kind() != std::io::ErrorKind::NotFound,
                    }
                } else {
                    false
                };
                if exists_or_unreadable {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                }
                let Some(name) = probe.file_name() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                tail.push(name.to_os_string());
                let Some(parent) = probe.parent() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                probe = parent;
            }
        }
    }
}

/// Reports whether `real_target` lies inside an open direct edit's worktree under
/// `edit_worktrees`: `<edit_worktrees>/<id>/<rest>` where `<edit_worktrees>/<id>.edit.json`
/// exists, `<edit_worktrees>/<id>.json` does not exist (or records a retryable failure outcome),
/// `<edit_worktrees>/<id>` is a directory, and no path component below `<id>/` is `.git`.
fn is_in_open_edit_worktree(edit_worktrees: &Path, real_target: &Path) -> Result<bool, String> {
    use std::path::Component;
    let Ok(rel) = real_target.strip_prefix(edit_worktrees) else {
        return Ok(false);
    };
    let mut comps = rel.components();
    let Some(Component::Normal(id)) = comps.next() else {
        return Ok(false);
    };
    let mut has_child = false;
    for comp in comps {
        has_child = true;
        match comp {
            Component::Normal(name) if name == ".git" => return Ok(false),
            Component::Normal(_) => {}
            _ => return Ok(false),
        }
    }
    if !has_child {
        return Ok(false);
    }
    crate::sandbox::is_open_edit_worktree_id(edit_worktrees, id)
}

fn protected_read_refusal(verb: &str, path: &Path) -> String {
    format!(
        "{verb} was not made: {} is a credential path that this conversation cannot read",
        path.display()
    )
}

fn append_skipped_line(mut text: String, skipped: usize) -> String {
    if skipped > 0 {
        text.push_str(&format!("\n(credential paths skipped: {skipped})"));
    }
    text
}

fn resolve_host_prefix(fs: &dyn Fs, path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cannot determine current directory: {e}"))?
            .join(path)
    };
    let mut probe = abs.as_path();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    loop {
        match fs.canonicalize(probe) {
            Ok(mut resolved) => {
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e) => {
                let not_present = match std::fs::symlink_metadata(probe) {
                    Ok(_) => false,
                    Err(meta_err) => matches!(
                        meta_err.kind(),
                        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                    ),
                };
                if !not_present {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                }
                let Some(name) = probe.file_name() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                tail.push(name.to_os_string());
                let Some(parent) = probe.parent() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                probe = parent;
            }
        }
    }
}

fn check_protected_write(
    fs: &dyn Fs,
    root: &Path,
    tool: &str,
    raw_path: &str,
    path: &Path,
) -> Result<(), String> {
    if !fs.is_local() {
        return Ok(());
    }
    let home_raw = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .ok_or_else(|| format!("{tool}: cannot check protected paths without HOME"))?;
    let real_target = resolve_real_target(fs, path)?;
    let real_root = resolve_host_prefix(fs, root)?;
    let home = resolve_host_prefix(fs, Path::new(&home_raw))?;
    let mut state_dirs: Vec<PathBuf> = Vec::new();
    let mut push_state_dir = |raw: PathBuf| -> Result<(), String> {
        let resolved = resolve_host_prefix(fs, &raw)?;
        if !state_dirs.contains(&resolved) {
            state_dirs.push(resolved);
        }
        Ok(())
    };
    if let Some(dir) = crate::sandbox::state_blyte_dir() {
        push_state_dir(dir)?;
    }
    if let Some(dir) = std::env::var_os("BLYTE_STATE_DIR").filter(|d| !d.is_empty()) {
        push_state_dir(PathBuf::from(dir))?;
    }
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        push_state_dir(PathBuf::from(xdg).join("blyte"))?;
    }
    if state_dirs.is_empty() {
        if let Some(reason) = crate::write_guard::protected_write(&real_target, &home, None) {
            return Err(format!(
                "{tool}: {raw_path} is protected ({reason}); blyte does not write there"
            ));
        }
    } else {
        for dir in &state_dirs {
            let check_dir = if crate::sandbox::is_run_scratch_workspace(&real_root, dir)
                && real_target.starts_with(&real_root)
            {
                None
            } else {
                Some(dir.as_path())
            };
            if let Some(reason) =
                crate::write_guard::protected_write(&real_target, &home, check_dir)
            {
                return Err(format!(
                    "{tool}: {raw_path} is protected ({reason}); blyte does not write there"
                ));
            }
        }
    }
    Ok(())
}

pub fn check_write_scope(fs: &dyn Fs, tool: &str, path: &Path) -> Result<(), String> {
    let Some(scope) = write_scope() else {
        return Ok(());
    };
    let real_target = resolve_real_target(fs, path)?;
    let in_blyte_own = if fs.is_local() {
        crate::sandbox::is_in_blyte_own_dir(&real_target)?
    } else {
        false
    };
    if !in_blyte_own && scope.allowed.iter().any(|dir| real_target.starts_with(dir)) {
        return Ok(());
    }
    if let Some(edit_worktrees) = &scope.edit_worktrees {
        if is_in_open_edit_worktree(edit_worktrees, &real_target)? {
            return Ok(());
        }
    }
    let (reason, hint) = if in_blyte_own {
        (
            "inside blyte's own state or configuration".to_string(),
            "the user can approve writes to blyte's own state or configuration",
        )
    } else {
        let allowed_list = scope
            .allowed
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        (
            format!("outside the directories this conversation may write ({allowed_list})"),
            "the user can approve writes outside these directories",
        )
    };
    let cmd = format!("{tool} {}", real_target.display());
    let Some(cfg) = approval() else {
        return Err(format!(
            "write was not made: {} is {reason}; no approver is configured ({hint}).",
            real_target.display()
        ));
    };
    match cfg.approver.ask(&cmd, &reason) {
        Approval::Approved => Ok(()),
        Approval::Denied => Err(format!(
            "write was not made: {} is {reason}; the user refused ({hint}).",
            real_target.display()
        )),
        Approval::Unavailable => Err(format!(
            "write was not made: {} is {reason}; nobody can approve it in this run ({hint}).",
            real_target.display()
        )),
    }
}

/// Reject a path that escapes the workspace, unless an absolute path is inside a read root.
pub(crate) fn resolve_for_read(fs: &dyn Fs, root: &Path, raw: &str) -> Result<PathBuf, String> {
    if let Ok(p) = resolve_in_workspace(fs, root, raw) {
        return Ok(p);
    }
    let roots = READ_ROOTS
        .read()
        .map(|r| r.clone())
        .unwrap_or_else(|e| e.into_inner().clone());
    let p = Path::new(raw);
    if p.is_absolute() {
        let joined = lexically_normalize(p);
        let mut probe = joined.as_path();
        let probe_c = loop {
            if let Ok(c) = fs.canonicalize(probe) {
                break Some(c);
            }
            match probe.parent() {
                Some(p) => probe = p,
                None => break None,
            }
        };
        if let Some(probe_c) = probe_c {
            for r in &roots {
                if let Ok(rc) = fs.canonicalize(r) {
                    if probe_c.starts_with(&rc)
                        && !crate::sandbox::is_blocked_wt_read(&probe_c, &rc)
                    {
                        return Ok(joined);
                    }
                }
            }
        }
    }
    let extra = if roots.is_empty() {
        String::new()
    } else {
        let list: Vec<String> = roots.iter().map(|r| r.display().to_string()).collect();
        format!(" and {}", list.join(", "))
    };
    Err(format!(
        "path escapes the workspace: {raw}. This run can read the workspace{extra}. Do not look for another copy: if the task needs this path, say in your answer that it was not readable."
    ))
}

fn protected_with_read_root_wt(
    fs: &dyn Fs,
    root: &Path,
    raw_sub: &str,
    dir: &Path,
    protected: Arc<Vec<PathBuf>>,
) -> Result<Arc<Vec<PathBuf>>, String> {
    if resolve_in_workspace(fs, root, raw_sub).is_ok() {
        return Ok(protected);
    }
    let wt_dir = dir.join(".wt");
    let Ok(entries) = std::fs::read_dir(&wt_dir) else {
        return Ok(protected);
    };
    let root_canon = fs.canonicalize(root).ok();
    let mut extra = Vec::new();
    for entry in entries.flatten() {
        if entry.file_name() == std::ffi::OsStr::new("scratch") {
            continue;
        }
        let path = entry.path();
        if let Ok(resolved) = crate::sandbox::resolve_real_path(&path) {
            if root_canon.as_deref() == Some(resolved.as_path()) {
                continue;
            }
            if !protected.contains(&resolved) && !extra.contains(&resolved) {
                extra.push(resolved);
            }
        }
    }
    if extra.is_empty() {
        return Ok(protected);
    }
    let mut combined = (*protected).clone();
    combined.extend(extra);
    Ok(Arc::new(combined))
}

/// Single-quote for `bash -lc`, so a pattern containing spaces, `$` or `"` is passed verbatim.
fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// Optional accelerators worth telling the model about, because their presence changes strategy.
///
/// POSIX-guaranteed utilities (`sed`, `awk`, `find`, `xargs`, `grep`) are deliberately absent:
/// they are present everywhere, so listing them is noise in every prompt for no decision.
/// Pretty printers (bat, eza, dust, delta) and interactive tools are deliberately absent: their
/// colour, icons and pagers cost a model tokens it cannot use.
pub const ACCELERATORS: &[&str] = &["rg", "fd", "sd", "tokei", "jq", "ast-grep"];

/// Language toolchains. Reported against what the REPOSITORY declares, not as a bare list --
/// "this is a Node project and `npm` is not reachable" is actionable; "npm: absent" is not.
pub const TOOLCHAINS: &[&str] = &[
    "git", "cargo", "go", "npm", "yarn", "pnpm", "python3", "pytest", "node", "make",
];

/// What is reachable in the execution environment, probed through the seam.
pub fn available_binaries(shell: &dyn Shell, root: &Path) -> Result<Vec<String>, String> {
    let mut all: Vec<&'static str> = ACCELERATORS.to_vec();
    all.extend_from_slice(TOOLCHAINS);
    shell.available_binaries(root, &all)
}

fn bash_description(allow_background: bool) -> String {
    if allow_background {
        format!(
            "Run a shell command in the workspace and wait for it to finish (up to {}s), or pass \
             `background: true` for long-running commands (such as `cargo install`, full builds, \
             test suites, or cleanup scripts) to start the command in the background and return \
             immediately with its job id and log path instead of blocking the chat turn; you will \
             be notified when it exits with its exit code, duration, and output tail. \
             Output over {} characters or {} lines is elided in the middle. \
             To find files or search file contents use the `glob` and `grep` tools, not \
             `find`, `grep -r` or `rg` in the shell; they respect .gitignore, are capped \
             and cannot hang.",
            COMMAND_TIMEOUT.as_secs(),
            MAX_OUTPUT_CHARS,
            SMALL_OUTPUT_LINE_CEILING
        )
    } else {
        format!(
            "Run a shell command in the workspace and wait for it to finish. \
             Commands run to completion (up to {}s). \
             A background job started with its output redirected keeps running after the command \
             returns, and nothing reports when it exits. \
             Output over {} characters or {} lines is elided in the middle. \
             To find files or search file contents use the `glob` and `grep` tools, not \
             `find`, `grep -r` or `rg` in the shell; they respect .gitignore, are capped \
             and cannot hang.",
            COMMAND_TIMEOUT.as_secs(),
            MAX_OUTPUT_CHARS,
            SMALL_OUTPUT_LINE_CEILING
        )
    }
}

fn bash_parameters(allow_unsandboxed: bool, allow_background: bool) -> Value {
    let mut properties = serde_json::Map::new();
    properties.insert("command".into(), json!({"type": "string"}));
    if allow_unsandboxed {
        properties.insert(
            "unsandboxed".into(),
            json!({
                "type": "boolean",
                "description": "Run this one command outside the sandbox, with the user's network and credentials. It runs only if the user approves it."
            }),
        );
        properties.insert(
            "reason".into(),
            json!({
                "type": "string",
                "description": "One line telling the user why the command must leave the sandbox."
            }),
        );
    }
    if allow_background {
        properties.insert(
            "background".into(),
            json!({
                "type": "boolean",
                "description": "Run a long-running command in the background and return immediately with its job id and output log path instead of blocking the chat turn; you will be notified when it exits. Defaults to false."
            }),
        );
    }
    json!({
        "type": "object",
        "properties": properties,
        "required": ["command"]
    })
}

pub fn specs() -> Vec<ToolSpec> {
    match specs_for_mode(true) {
        Ok(tools) => tools,
        Err(err) => panic!("{err}"),
    }
}

pub fn specs_for_mode(include_mcp: bool) -> Result<Vec<ToolSpec>, String> {
    let mode = if include_mcp {
        ToolMode::Conversation
    } else {
        ToolMode::Implementer
    };
    specs_for_tool_mode(mode)
}

pub fn specs_for_tool_mode(mode: ToolMode) -> Result<Vec<ToolSpec>, String> {
    let allow_background_bash = mode.allows_surface_tools() && background_bash()?.is_some();
    let allow_unsandboxed = approval().is_some();
    let mut tools = vec![
        ToolSpec {
            name: "read".into(),
            description: "Read a file. Up to 2,000 lines (60,000 characters) come back in one call, so read whole files; pass start_line/end_line only for larger ones.".into(),
            parameters: json!({"type":"object","properties":{
                "path":{"type":"string"},
                "start_line":{"type":"integer","description":"1-indexed, inclusive"},
                "end_line":{"type":"integer","description":"1-indexed, inclusive"}},
                "required":["path"]}),
        },
        ToolSpec {
            name: "write".into(),
            description: "Create or overwrite a file with exact content.".into(),
            parameters: json!({"type":"object","properties":{
                "path":{"type":"string"},"content":{"type":"string"}},
                "required":["path","content"]}),
        },
        ToolSpec {
            name: "edit".into(),
            description: "Replace an exact, unique string in a file. Fails if absent or ambiguous."
                .into(),
            parameters: json!({"type":"object","properties":{
                "path":{"type":"string"},"old":{"type":"string"},"new":{"type":"string"}},
                "required":["path","old","new"]}),
        },
        ToolSpec {
            name: "bash".into(),
            description: bash_description(allow_background_bash),
            parameters: bash_parameters(allow_unsandboxed, allow_background_bash),
        },
        ToolSpec {
            name: "glob".into(),
            description: format!(
                "Find files by glob pattern, e.g. `src/**/*.rs`. Respects .gitignore; \
                 `.git` is skipped. Fast, and the right \
                 first move when you do not know where something lives. \
                 Capped at {MAX_MATCHES} matches, and the total is always reported."
            ),
            parameters: json!({"type":"object","properties":{
                "pattern":{"type":"string","description":"glob, relative to path (or the workspace)"},
                "path":{"type":"string","description":"directory to search under; defaults to the workspace; may be an absolute path under a read root"}},
                "required":["pattern"]}),
        },
        ToolSpec {
            name: "grep".into(),
            description: format!(
                "Search file contents by regular expression, returning `path:line:text`. \
                 Respects .gitignore. Use `glob` to find files by name and `grep` to find them \
                 by content. Capped at {MAX_MATCHES} matches, and the total is always reported."
            ),
            parameters: json!({"type":"object","properties":{
                "pattern":{"type":"string","description":"regular expression"},
                "path":{"type":"string","description":"subtree to search; defaults to the workspace"},
                "glob":{"type":"string","description":"restrict to files matching this glob, e.g. `*.ts`"}},
                "required":["pattern"]}),
        },
    ];
    if dispatch_cmd().is_some() {
        tools.push(ToolSpec {
            name: "dispatch".into(),
            description: "Delegate work to an implementer task on the host.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "task": {
                        "type": "string",
                        "description": "Task instructions for the implementer"
                    },
                    "gate": {
                        "type": "string",
                        "description": "Verification command that decides completion"
                    },
                    "max_seconds": {
                        "type": "integer",
                        "description": "Optional wall-clock limit in seconds"
                    }
                },
                "required": ["task", "gate"]
            }),
        });
    }
    if blyte_tool().is_some() {
        tools.push(ToolSpec {
            name: "blyte".into(),
            description: "Run one of blyte's own commands on the host: dispatch, wait, status, review, plan, init, clean, edit-start, edit-finish.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "args": {
                        "type": "array",
                        "items": {"type": "string"},
                        "description": "The words after `blyte`"
                    },
                    "background": {
                        "type": "boolean",
                        "description": "Start a `dispatch` or `edit-finish` in the background and return at once"
                    },
                    "task": {
                        "type": "string",
                        "description": "Task text for `dispatch`; blyte writes it to the tasks directory and passes that path"
                    }
                },
                "required": ["args"]
            }),
        });
    }
    if peer_tools().is_some() {
        tools.push(ToolSpec {
            name: "surfaces".into(),
            description: "List the surfaces running on this machine: name, repository, branch and what each is doing.".into(),
            parameters: json!({
                "type": "object",
                "properties": {}
            }),
        });
        tools.push(ToolSpec {
            name: "tell".into(),
            description: "Send a message to another surface by name or folder. If a folder is given and no surface is running there, asks the user (unless YOLO is enabled) before starting a detached --no-open surface in that folder and delivering the message. Its model reads it between turns as a message from this surface, not from its user. Returns delivered, started and delivered, or held.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "name": {
                        "type": "string",
                        "description": "Name or id of the target surface (optional when folder is provided)"
                    },
                    "folder": {
                        "type": "string",
                        "description": "Path to a directory on this machine; delivers to an already-running surface there, or starts a detached surface if none is running"
                    },
                    "message": {
                        "type": "string",
                        "description": "Message to send"
                    }
                },
                "required": ["message"]
            }),
        });
    }
    if publish_tool().is_some() {
        tools.push(ToolSpec {
            name: "publish".into(),
            description: "Push a combined request's branch to origin and open a pull request against the default branch. Asks the user first only when blyte.toml has [surface] publish = \"ask\". Merging is never done by the surface.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "request": {
                        "type": "string",
                        "description": "Request id of this surface to publish"
                    },
                    "title": {
                        "type": "string",
                        "description": "Pull request title"
                    },
                    "body": {
                        "type": "string",
                        "description": "Pull request body"
                    }
                },
                "required": ["request", "title", "body"]
            }),
        });
    }
    if land_tool().is_some() {
        tools.push(ToolSpec {
            name: "land".into(),
            description: "Start landing the pull request of a request you published into the default branch in the background. Validates the pull request, then runs the repository's landing check and asks the user in the background; returns immediately and notifies you when it merges or fails. Do not wait for it or claim the pull request is merged until notified.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "request": {
                        "type": "string",
                        "description": "Request id of this surface to land"
                    }
                },
                "required": ["request"]
            }),
        });
    }
    if mode.allows_report_issue() {
        tools.push(ToolSpec {
            name: "report_issue".into(),
            description: "Record a real problem with the task spec, environment/dependencies, a tool, or a flaky/broken gate step so the operator can review it later. Does not stop the run.".into(),
            parameters: json!({
                "type": "object",
                "properties": {
                    "category": {
                        "type": "string",
                        "enum": ["task", "environment", "tool", "gate"],
                        "description": "Category of the problem encountered"
                    },
                    "summary": {
                        "type": "string",
                        "description": "Concise description of the problem (up to 1,000 characters)"
                    }
                },
                "required": ["category", "summary"]
            }),
        });
    }
    if mode.allows_surface_tools() {
        let mut seen: std::collections::HashSet<String> =
            tools.iter().map(|t| t.name.clone()).collect();
        if blyte_started_by().is_none() {
            if let Some(web) = web_tools()? {
                for spec in web.tool_specs() {
                    if seen.insert(spec.name.clone()) {
                        tools.push(spec);
                    }
                }
            }
            if let Some(browser) = browser_tools()? {
                for spec in browser.tool_specs() {
                    if seen.insert(spec.name.clone()) {
                        tools.push(spec);
                    }
                }
            }
            if let Some(summary) = summary_tools()? {
                for spec in summary.tool_specs() {
                    if seen.insert(spec.name.clone()) {
                        tools.push(spec);
                    }
                }
            }
        }
        if let Some(mcp) = mcp_tools()? {
            for spec in mcp.tool_specs() {
                if seen.insert(spec.name.clone()) {
                    tools.push(spec);
                }
            }
        }
    }
    Ok(tools)
}

/// The search command. ripgrep honours .gitignore, which keeps dependency and build trees out of
/// results; the grep fallback (used when a container has no rg) excludes them explicitly, or a
/// search over node_modules returns megabyte-long minified lines.
pub fn grep_command(use_rg: bool, pattern: &str, sub: &str, glob: &str) -> String {
    if use_rg {
        let globarg = if glob.is_empty() {
            String::new()
        } else {
            format!("--glob {}", shell_quote(glob))
        };
        format!(
            "rg --line-number --no-heading --color never {globarg} -e {} {} | head -n {}",
            shell_quote(pattern),
            shell_quote(sub),
            MAX_MATCHES + 1
        )
    } else {
        let globarg = if glob.is_empty() {
            String::new()
        } else {
            format!("--include={}", shell_quote(glob))
        };
        let excludes = ["node_modules", ".git", "target", ".venv", "dist", "build"]
            .iter()
            .map(|d| format!("--exclude-dir={d}"))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "grep -rnIE {excludes} {globarg} -e {} {} | head -n {}",
            shell_quote(pattern),
            shell_quote(sub),
            MAX_MATCHES + 1
        )
    }
}

/// Execute one tool call.
///
/// `shell` decides WHERE commands land -- host, container, remote. The tools never know, which
/// is the point: the previous harness encoded that in a prompt instruction and the worker
/// edited the host whenever the instruction went missing.
///
/// `fs` decides WHERE files live. Kept separate from `shell` because the two can differ: a
/// container with a bind-mounted workspace shares the conversation model's files while running its
/// own commands, and a remote sandbox shares neither. Pairing the wrong two would have the
/// model editing one filesystem and verifying another.
pub fn execute(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
) -> ToolOutcome {
    execute_with_timeout(root, shell, fs, name, args, command_ceiling(name, args))
}

pub fn execute_with_timeout(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
    timeout: Duration,
) -> ToolOutcome {
    execute_with_timeout_for_mode(root, shell, fs, name, args, timeout, true)
}

pub(crate) fn is_parallel_safe_tool(name: &str, allow_mcp: bool) -> bool {
    match name {
        "read" | "grep" | "glob" => true,
        "bash" | "write" | "edit" | "blyte" | "publish" | "land" | "tell" | "surfaces"
        | "dispatch" | "browser" | "update_summary" | "report_issue" => false,
        _ if allow_mcp => {
            if blyte_started_by().is_none()
                && web_tools()
                    .ok()
                    .flatten()
                    .is_some_and(|web| web.is_parallel_safe(name))
            {
                return true;
            }
            mcp_tools()
                .ok()
                .flatten()
                .is_some_and(|mcp| mcp.is_parallel_safe(name))
        }
        _ => false,
    }
}

pub fn execute_with_timeout_for_tool_mode(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
    timeout: Duration,
    mode: ToolMode,
) -> ToolOutcome {
    execute_with_timeout_for_mode(
        root,
        shell,
        fs,
        name,
        args,
        timeout,
        mode.allows_surface_tools(),
    )
}

pub fn execute_with_timeout_for_mode(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
    timeout: Duration,
    allow_mcp: bool,
) -> ToolOutcome {
    match crate::redact::Redactor::for_root(root) {
        Ok(redactor) => execute_with_timeout_for_mode_and_redactor(
            root, shell, fs, name, args, timeout, allow_mcp, &redactor,
        ),
        Err(e) => ToolOutcome::err(e),
    }
}

#[allow(clippy::too_many_arguments)]
pub fn execute_with_timeout_for_mode_and_redactor(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
    timeout: Duration,
    allow_mcp: bool,
    redactor: &crate::redact::Redactor,
) -> ToolOutcome {
    let ceiling = command_ceiling(name, args);
    let mut outcome =
        execute_unbounded(root, shell, fs, name, args, ceiling.min(timeout), allow_mcp);
    outcome.content = if name == "read" {
        bound_output_lines(&outcome.content, READ_LINE_BUDGET)
    } else {
        bound_output_lines(&outcome.content, OUTPUT_LINE_BUDGET)
    };
    outcome.content = redactor.apply(&outcome.content);
    outcome
}

/// The tools themselves; `execute` bounds whatever they return.
fn execute_unbounded(
    root: &Path,
    shell: &dyn Shell,
    fs: &dyn Fs,
    name: &str,
    args: &Value,
    command_timeout: Duration,
    allow_mcp: bool,
) -> ToolOutcome {
    let s = |k: &str| {
        args.get(k)
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string()
    };
    match name {
        "read" => {
            let path = match resolve_for_read(fs, root, &s("path")) {
                Ok(p) => p,
                Err(e) => return ToolOutcome::err(e),
            };
            if fs.is_local() {
                match crate::sandbox::is_protected_read(&path) {
                    Ok(true) => return ToolOutcome::err(protected_read_refusal("read", &path)),
                    Ok(false) => {}
                    Err(e) => return ToolOutcome::err(e),
                }
            }
            let body = match fs.read(&path) {
                Ok(b) => b,
                Err(e) => return ToolOutcome::err(e),
            };
            let lines: Vec<&str> = body.lines().collect();
            let start = args
                .get("start_line")
                .and_then(|v| v.as_u64())
                .unwrap_or(1)
                .max(1) as usize;
            if lines.is_empty() && start == 1 {
                return ToolOutcome::ok("(empty file)");
            }
            let end = args
                .get("end_line")
                .and_then(|v| v.as_u64())
                .map(|e| e as usize)
                .unwrap_or(lines.len())
                .min(lines.len());
            if start > lines.len() {
                return ToolOutcome::err(format!(
                    "{} has {} lines; start_line {start} is past the end",
                    s("path"),
                    lines.len()
                ));
            }
            if end < start {
                return ToolOutcome::err(format!(
                    "end_line {end} is before start_line {start} in {}",
                    s("path")
                ));
            }
            // Numbered, because an agent that cannot cite a line cannot edit precisely.
            let body = lines[start - 1..end]
                .iter()
                .enumerate()
                .map(|(i, l)| format!("{:>6}\t{l}", start + i))
                .collect::<Vec<_>>()
                .join("\n");
            ToolOutcome::ok(distil(&body, READ_LINE_BUDGET))
        }
        "write" => {
            let raw_path = s("path");
            let path = match resolve_in_workspace(fs, root, &raw_path) {
                Ok(p) => p,
                Err(e) => return ToolOutcome::err(e),
            };
            if let Err(e) = check_protected_write(fs, root, "write", &raw_path, &path) {
                return ToolOutcome::err(e);
            }
            if let Err(e) = check_in_place_lock(fs, root, &path) {
                return ToolOutcome::err(e);
            }
            if let Err(e) = check_write_scope(fs, "write", &path) {
                return ToolOutcome::err(e);
            }
            match fs.write(&path, &s("content")) {
                Ok(_) => ToolOutcome::ok(format!("wrote {raw_path}")),
                Err(e) => ToolOutcome::err(e),
            }
        }
        "edit" => {
            let raw_path = s("path");
            let path = match resolve_in_workspace(fs, root, &raw_path) {
                Ok(p) => p,
                Err(e) => return ToolOutcome::err(e),
            };
            if let Err(e) = check_protected_write(fs, root, "edit", &raw_path, &path) {
                return ToolOutcome::err(e);
            }
            if let Err(e) = check_in_place_lock(fs, root, &path) {
                return ToolOutcome::err(e);
            }
            if let Err(e) = check_write_scope(fs, "edit", &path) {
                return ToolOutcome::err(e);
            }
            let body = match fs.read(&path) {
                Ok(b) => b,
                Err(e) => return ToolOutcome::err(e),
            };
            let (old, new) = (s("old"), s("new"));
            match body.matches(&old).count() {
                0 => ToolOutcome::err(format!("`old` not found in {}. Read it first.", s("path"))),
                // Ambiguity is an error, never a guess: replacing the first of several matches
                // silently edits the wrong place and the agent cannot tell.
                n if n > 1 => ToolOutcome::err(format!(
                    "`old` appears {n} times in {}; include more context to make it unique",
                    s("path")
                )),
                _ => match fs.write(&path, &body.replacen(&old, &new, 1)) {
                    Ok(_) => ToolOutcome::ok(format!("edited {}", s("path"))),
                    Err(e) => ToolOutcome::err(e),
                },
            }
        }
        "bash" => {
            let command = s("command");
            let unsandboxed = args
                .get("unsandboxed")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let background = match args.get("background") {
                None | Some(Value::Null) => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => return ToolOutcome::err("`background` must be a boolean"),
            };
            if background {
                if !allow_mcp {
                    return ToolOutcome::err(
                        "background bash execution is only available on interactive surfaces",
                    );
                }
                let handler = match background_bash() {
                    Ok(Some(h)) => h,
                    Ok(None) => {
                        return ToolOutcome::err(
                            "background bash execution is not available in this run (no completion notification sink is configured)",
                        );
                    }
                    Err(e) => return ToolOutcome::err(e),
                };
                let banner = if unsandboxed {
                    let Some(cfg) = approval() else {
                        return ToolOutcome::err(
                            "this run cannot run commands outside the sandbox",
                        );
                    };
                    let reason_raw = s("reason");
                    let reason = reason_raw.trim();
                    if reason.is_empty() {
                        return ToolOutcome::err(
                            "give a one-line reason with an unsandboxed command",
                        );
                    }
                    if let Some(rule) = matching_rule(&command, &cfg.rules) {
                        Some(format!(
                            "started outside the sandbox (allowed by rule \"{rule}\")"
                        ))
                    } else {
                        match cfg.approver.ask(&command, reason) {
                            Approval::Approved => Some(
                                "started outside the sandbox (approved by the user)".to_string(),
                            ),
                            Approval::Denied => {
                                return ToolOutcome::err(
                                    "the user refused this command; it was not run. Do not try to run it another way.",
                                );
                            }
                            Approval::Unavailable => {
                                return ToolOutcome::err(
                                    "nobody can approve a command in this run, so it was not run",
                                );
                            }
                        }
                    }
                } else {
                    None
                };
                let prepared_cmd = match shell.build_background_command(&command, root, unsandboxed)
                {
                    Ok(cmd) => cmd,
                    Err(e) => return ToolOutcome::err(e),
                };
                let request_id = blyte_request();
                match handler.start(prepared_cmd, &command, root, unsandboxed, request_id) {
                    Ok(started) => {
                        let msg = format!(
                            "started background command {}; output: {}. You will be notified when it exits.",
                            started.job_id,
                            started.output_path.display()
                        );
                        match banner {
                            Some(b) => ToolOutcome::ok(format!("{b}\n{msg}")),
                            None => ToolOutcome::ok(msg),
                        }
                    }
                    Err(e) => ToolOutcome::err(e),
                }
            } else if unsandboxed {
                let Some(cfg) = approval() else {
                    return ToolOutcome::err("this run cannot run commands outside the sandbox");
                };
                let reason_raw = s("reason");
                let reason = reason_raw.trim();
                if reason.is_empty() {
                    return ToolOutcome::err("give a one-line reason with an unsandboxed command");
                }
                let banner = if let Some(rule) = matching_rule(&command, &cfg.rules) {
                    format!("ran outside the sandbox (allowed by rule \"{rule}\")")
                } else {
                    match cfg.approver.ask(&command, reason) {
                        Approval::Approved => {
                            "ran outside the sandbox (approved by the user)".to_string()
                        }
                        Approval::Denied => {
                            return ToolOutcome::err(
                                "the user refused this command; it was not run. Do not try to run it another way.",
                            );
                        }
                        Approval::Unavailable => {
                            return ToolOutcome::err(
                                "nobody can approve a command in this run, so it was not run",
                            );
                        }
                    }
                };
                match shell.exec_host(&command, root, command_timeout) {
                    Ok(o) => {
                        let merged = o.merged();
                        let body = merged.trim_end();
                        ToolOutcome {
                            content: format!("{banner}\nexit {}\n{body}", o.exit_code),
                            is_error: o.exit_code != 0,
                            images: Vec::new(),
                        }
                    }
                    Err(e) => ToolOutcome::err(e),
                }
            } else {
                match shell.exec_user(&command, root, command_timeout) {
                    Ok(o) => {
                        let merged = o.merged();
                        let body = merged.trim_end();
                        ToolOutcome {
                            content: format!("exit {}\n{body}", o.exit_code),
                            is_error: o.exit_code != 0,
                            images: Vec::new(),
                        }
                    }
                    Err(e) => ToolOutcome::err(e),
                }
            }
        }
        "glob" => {
            let pattern = s("pattern");
            let raw_path = s("path");
            let sub = if raw_path.is_empty() { "." } else { &raw_path };
            let dir = match resolve_for_read(fs, root, sub) {
                Ok(d) => d,
                Err(e) => return ToolOutcome::err(e),
            };
            let local_protected = if fs.is_local() {
                let protected = match crate::sandbox::protected_read_paths_cached() {
                    Ok(p) => p,
                    Err(e) => return ToolOutcome::err(e),
                };
                match crate::sandbox::is_protected_read_with(&dir, &protected) {
                    Ok(true) => return ToolOutcome::err(protected_read_refusal("glob", &dir)),
                    Ok(false) => {
                        match protected_with_read_root_wt(fs, root, sub, &dir, protected) {
                            Ok(p) => Some(p),
                            Err(e) => return ToolOutcome::err(e),
                        }
                    }
                    Err(e) => return ToolOutcome::err(e),
                }
            } else {
                None
            };
            let outcome = |mut hits: Vec<String>, total_hits: Option<usize>, skipped: usize| {
                let capped =
                    total_hits.is_some_and(|t| t > MAX_MATCHES) || hits.len() > MAX_MATCHES;
                if hits.len() > MAX_MATCHES {
                    hits.truncate(MAX_MATCHES);
                }
                let text = if hits.is_empty() {
                    format!("no files match {pattern}")
                } else {
                    let shown: Vec<String> = if raw_path.is_empty() {
                        hits
                    } else {
                        let base = Path::new(&raw_path);
                        hits.into_iter()
                            .map(|h| base.join(h).to_string_lossy().into_owned())
                            .collect()
                    };
                    if capped {
                        let notice = match total_hits {
                            Some(total) => format!(
                                "[capped at {MAX_MATCHES} of {total} matches; narrow the pattern or pass `path` to see the rest]"
                            ),
                            None => format!(
                                "[capped at {MAX_MATCHES} matches; narrow the pattern or pass `path` to see the rest]"
                            ),
                        };
                        format!("{}\n\n{notice}", shown.join("\n"))
                    } else {
                        format!("{} file(s):\n{}", shown.len(), shown.join("\n"))
                    }
                };
                ToolOutcome::ok(append_skipped_line(text, skipped))
            };
            if let Some(ref protected) = local_protected {
                match crate::search::glob_paths_checked_with(
                    &dir,
                    &pattern,
                    MAX_MATCHES,
                    Arc::clone(protected),
                ) {
                    Ok(Some(res)) => outcome(res.hits, Some(res.total_hits), res.skipped),
                    Ok(None) => ToolOutcome::err(format!("invalid glob pattern: {pattern}")),
                    Err(e) => ToolOutcome::err(e),
                }
            } else {
                if !crate::search::is_valid_glob_pattern(&pattern) {
                    return ToolOutcome::err(format!("invalid glob pattern: {pattern}"));
                }
                let list_cmd = "if git rev-parse --is-inside-work-tree >/dev/null 2>&1; then \
                     git -c core.quotePath=off -c core.fsmonitor=false ls-files -co --exclude-standard; \
                     else find . -mindepth 1 \\( -name .git -prune \\) -o -print 2>/dev/null | sed 's|^\\./||'; fi";
                match shell.exec(list_cmd, &dir, command_timeout) {
                    Ok(o) if o.exit_code == 0 => {
                        match crate::search::glob_filter_with_total(
                            &o.stdout,
                            &pattern,
                            MAX_MATCHES,
                        ) {
                            Some(res) => outcome(res.hits, Some(res.total_hits), 0),
                            None => ToolOutcome::err(format!("invalid glob pattern: {pattern}")),
                        }
                    }
                    Ok(o) => ToolOutcome::err(format!("glob failed: {}", o.merged().trim())),
                    Err(e) => ToolOutcome::err(format!("glob failed: {e}")),
                }
            }
        }
        "grep" => {
            let pattern = s("pattern");
            let sub = {
                let p = s("path");
                if p.is_empty() {
                    ".".to_string()
                } else {
                    p
                }
            };
            let search_root = match resolve_for_read(fs, root, &sub) {
                Ok(p) => p,
                Err(e) => return ToolOutcome::err(e),
            };
            let local_protected = if fs.is_local() {
                let protected = match crate::sandbox::protected_read_paths_cached() {
                    Ok(p) => p,
                    Err(e) => return ToolOutcome::err(e),
                };
                match crate::sandbox::is_protected_read_with(&search_root, &protected) {
                    Ok(true) => {
                        return ToolOutcome::err(protected_read_refusal("grep", &search_root))
                    }
                    Ok(false) => {
                        match protected_with_read_root_wt(fs, root, &sub, &search_root, protected) {
                            Ok(p) => Some(p),
                            Err(e) => return ToolOutcome::err(e),
                        }
                    }
                    Err(e) => return ToolOutcome::err(e),
                }
            } else {
                None
            };
            let glob_str = s("glob");
            let (lines, total_hits, skipped): (Vec<String>, Option<usize>, usize) =
                if let Some(protected) = local_protected {
                    match crate::search::grep_lines_checked_with(
                        root,
                        &sub,
                        &pattern,
                        &glob_str,
                        MAX_MATCHES,
                        protected,
                    ) {
                        Ok(res) => (res.hits, Some(res.total_hits), res.skipped),
                        Err(e) => return ToolOutcome::err(format!("grep failed: {e}")),
                    }
                } else {
                    let cmd = format!(
                        "if command -v rg >/dev/null 2>&1; then {}; else {}; fi",
                        grep_command(true, &pattern, &sub, &glob_str),
                        grep_command(false, &pattern, &sub, &glob_str)
                    );
                    match shell.exec(&cmd, root, command_timeout) {
                        Ok(o) => (
                            o.stdout
                                .lines()
                                .filter(|l| !l.trim().is_empty())
                                .map(String::from)
                                .collect(),
                            None,
                            0,
                        ),
                        Err(e) => return ToolOutcome::err(format!("grep failed: {e}")),
                    }
                };
            if lines.is_empty() {
                return ToolOutcome::ok(append_skipped_line(
                    format!("no matches for {pattern}"),
                    skipped,
                ));
            }
            let capped = total_hits.is_some_and(|t| t > MAX_MATCHES) || lines.len() > MAX_MATCHES;
            let pattern_re = regex::Regex::new(&pattern).ok();
            let lines: Vec<String> = lines
                .into_iter()
                .take(MAX_MATCHES)
                .map(|line| {
                    if line.chars().count() <= MAX_LINE_CHARS {
                        return line;
                    }
                    let Some(ref re) = pattern_re else {
                        return line;
                    };
                    let (prefix, rest) = split_grep_prefix(&line);
                    let found: Vec<(usize, usize)> =
                        re.find_iter(rest).map(|m| (m.start(), m.end())).collect();
                    if found.is_empty() {
                        line
                    } else {
                        format!("{prefix}{}", excerpt_matches(rest, &found, MAX_LINE_CHARS))
                    }
                })
                .collect();
            if capped {
                let notice = match total_hits {
                    Some(total) => format!(
                        "[capped at {MAX_MATCHES} of {total} matches; narrow the pattern or pass `glob` to see the rest]"
                    ),
                    None => format!(
                        "[capped at {MAX_MATCHES} matches; narrow the pattern or pass `glob` to see the rest]"
                    ),
                };
                ToolOutcome::ok(append_skipped_line(
                    format!("{}\n\n{notice}", lines.join("\n")),
                    skipped,
                ))
            } else {
                ToolOutcome::ok(append_skipped_line(
                    format!("{} match(es):\n{}", lines.len(), lines.join("\n")),
                    skipped,
                ))
            }
        }
        "dispatch" => {
            let Some(cmd) = dispatch_cmd() else {
                return ToolOutcome::err("unknown tool: dispatch");
            };
            let json_bytes = match serialize_dispatch_args(args) {
                Ok(bytes) => bytes,
                Err(msg) => return ToolOutcome::err(msg),
            };
            let parent_session = dispatch_parent_session();
            let mut cmd_builder = std::process::Command::new("sh");
            cmd_builder
                .arg("-c")
                .arg(&cmd)
                .env("BLYTE_DISPATCH_PARENT", &parent_session)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            if root.is_dir() {
                cmd_builder.current_dir(root);
            }
            let mut child = match cmd_builder.spawn() {
                Ok(c) => c,
                Err(e) => return ToolOutcome::err(format!("dispatch failed to spawn: {e}")),
            };

            let Some(mut stdin) = child.stdin.take() else {
                let _ = child.kill();
                let _ = child.wait();
                return ToolOutcome::err("dispatch failed: stdin pipe unavailable");
            };
            let write_err = std::io::Write::write_all(&mut stdin, &json_bytes).err();
            drop(stdin);

            match (write_err, child.wait_with_output()) {
                (None, Ok(output)) if output.status.success() => {
                    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
                    ToolOutcome::ok(stdout)
                }
                (None, Ok(output)) => ToolOutcome::err(format_dispatch_failure(&output)),
                (None, Err(e)) => ToolOutcome::err(format!("dispatch command failed: {e}")),
                (Some(write_err), Ok(output)) if output.status.success() => ToolOutcome::err(
                    format!("dispatch failed to write arguments to stdin: {write_err}"),
                ),
                (Some(write_err), Ok(output)) => ToolOutcome::err(format!(
                    "{}\ndispatch also failed to write arguments to stdin: {write_err}",
                    format_dispatch_failure(&output)
                )),
                (Some(write_err), Err(wait_err)) => ToolOutcome::err(format!(
                    "dispatch failed to write arguments to stdin: {write_err}; dispatch command also failed: {wait_err}"
                )),
            }
        }
        "blyte" => {
            let Some(exe) = blyte_tool() else {
                return ToolOutcome::err("unknown tool: blyte");
            };
            let cmd_args: Vec<String> = match args.get("args").and_then(|v| v.as_array()) {
                Some(arr) => {
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        match item.as_str() {
                            Some(s) => out.push(s.to_string()),
                            None => return ToolOutcome::err("args must be an array of strings"),
                        }
                    }
                    out
                }
                None => Vec::new(),
            };
            let Some(first) = cmd_args.first().map(|s| s.as_str()) else {
                return ToolOutcome::err(format!(
                    "the blyte tool runs only: {}",
                    BLYTE_TOOL_COMMANDS.join(", ")
                ));
            };
            if let Some(refused) = refused_blyte_tool_command(&cmd_args) {
                return ToolOutcome::err(crate::shell::model_shell_refusal_message(refused));
            }
            let is_repo = crate::sandbox::is_git_repository(root);
            if !is_repo {
                if NO_REPO_REFUSED_COMMANDS.contains(&first) {
                    return ToolOutcome::err(NO_REPO_BLYTE_COMMAND_ERROR);
                }
                if !BLYTE_TOOL_NO_REPO_COMMANDS.contains(&first) {
                    return ToolOutcome::err(format!(
                        "the blyte tool runs only: {}",
                        BLYTE_TOOL_NO_REPO_COMMANDS.join(", ")
                    ));
                }
            } else if !BLYTE_TOOL_COMMANDS.contains(&first) {
                return ToolOutcome::err(format!(
                    "the blyte tool runs only: {}",
                    BLYTE_TOOL_COMMANDS.join(", ")
                ));
            }
            let background = args
                .get("background")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            if background && !matches!(first, "dispatch" | "edit-finish") {
                return ToolOutcome::err("only dispatch and edit-finish can run in the background");
            }
            let task_text: Option<&str> = match args.get("task") {
                None | Some(Value::Null) => None,
                Some(v) => match v.as_str() {
                    Some(s) => Some(s),
                    None => return ToolOutcome::err("task must be a string"),
                },
            };
            if task_text.is_some() && first != "dispatch" {
                return ToolOutcome::err("task can only be passed with dispatch");
            }

            let mut exec_args = cmd_args.clone();
            let mut dispatch_id: Option<String> = None;
            let mut explicit_base: Option<String> = None;
            let mut background_out_dir: Option<PathBuf> = None;
            if matches!(first, "dispatch" | "edit-finish") {
                if cmd_args
                    .iter()
                    .skip(1)
                    .any(|a| a == "--request" || a.starts_with("--request="))
                {
                    return ToolOutcome::err("do not pass --request; blyte sets it automatically");
                }
                if cmd_args
                    .iter()
                    .skip(1)
                    .any(|a| a == "--surface" || a.starts_with("--surface="))
                {
                    return ToolOutcome::err("do not pass --surface; blyte sets it automatically");
                }
                if cmd_args
                    .iter()
                    .skip(1)
                    .any(|a| a == "--started-by" || a.starts_with("--started-by="))
                {
                    return ToolOutcome::err(
                        "do not pass --started-by; blyte sets it automatically",
                    );
                }
                if first == "dispatch" {
                    if let Some(opt) = refused_dispatch_option(&cmd_args) {
                        return ToolOutcome::err(refused_dispatch_option_message(opt));
                    }
                    let parsed = parse_dispatch_args(&cmd_args);
                    if background {
                        let out_dir = if is_repo {
                            root.join(".wt")
                        } else {
                            let Some(store) = blyte_run_store() else {
                                return ToolOutcome::err(
                                    "run store is not configured for background dispatch outside a git repository",
                                );
                            };
                            store
                        };
                        background_out_dir = Some(out_dir);
                    }
                    if let Some(text) = task_text {
                        if text.trim().is_empty() {
                            return ToolOutcome::err("task must not be empty");
                        }
                        if parsed.has_plan || parsed.has_plan_task {
                            return ToolOutcome::err("do not pass task with --plan or --plan-task");
                        }
                        if parsed.has_task_file {
                            return ToolOutcome::err("do not pass both task and a task file path");
                        }
                        let Some((id_idx, ref id)) = parsed.id else {
                            return ToolOutcome::err("dispatch needs an id");
                        };
                        if id.is_empty() {
                            return ToolOutcome::err("dispatch needs an id");
                        }
                        let tasks_dir = if is_repo {
                            root.join(".wt").join("tasks")
                        } else {
                            let Some(dir) = blyte_tasks_dir() else {
                                return ToolOutcome::err(
                                    "tasks directory is not configured for dispatch outside a git repository",
                                );
                            };
                            dir
                        };
                        let task_path = match write_inline_task(&tasks_dir, id, text) {
                            Ok(p) => p,
                            Err(e) => return ToolOutcome::err(e),
                        };
                        exec_args.insert(id_idx + 1, task_path.to_string_lossy().into_owned());
                    }
                    explicit_base = parsed.base;
                    dispatch_id = parsed.id.map(|(_, id)| id).filter(|id| !id.is_empty());
                } else if first == "edit-finish" {
                    if background {
                        background_out_dir = Some(root.join(".wt"));
                    }
                    dispatch_id = parse_edit_finish_id(&cmd_args);
                    if is_repo {
                        explicit_base = dispatch_id
                            .as_deref()
                            .and_then(|id| read_edit_record_base(root, id));
                    }
                }
                let resolved_req = if is_repo {
                    match resolve_blyte_request_for_dispatch_with_base(
                        root,
                        explicit_base.as_deref(),
                    ) {
                        Ok(req) => req,
                        Err(e) => return ToolOutcome::err(e),
                    }
                } else {
                    blyte_request()
                };
                if let Some(req_id) = resolved_req {
                    if let Some(pos) = exec_args.iter().position(|a| a == "--") {
                        exec_args.insert(pos, req_id);
                        exec_args.insert(pos, "--request".to_string());
                    } else {
                        exec_args.push("--request".to_string());
                        exec_args.push(req_id);
                    }
                }
                if let Some(surface_id) = blyte_surface() {
                    if let Some(pos) = exec_args.iter().position(|a| a == "--") {
                        exec_args.insert(pos, surface_id);
                        exec_args.insert(pos, "--surface".to_string());
                    } else {
                        exec_args.push("--surface".to_string());
                        exec_args.push(surface_id);
                    }
                }
                if let Some(started_by) = blyte_started_by() {
                    if let Some(pos) = exec_args.iter().position(|a| a == "--") {
                        exec_args.insert(pos, started_by);
                        exec_args.insert(pos, "--started-by".to_string());
                    } else {
                        exec_args.push("--started-by".to_string());
                        exec_args.push(started_by);
                    }
                }
            }

            let parent_session = dispatch_parent_session();
            let mut cmd_builder = std::process::Command::new(&exe);
            cmd_builder
                .args(&exec_args)
                .env("BLYTE_DISPATCH_PARENT", &parent_session)
                .env_remove(crate::shell::MODEL_SHELL_ENV)
                .stdin(std::process::Stdio::null());
            if root.is_dir() {
                cmd_builder.current_dir(root);
            }

            if background {
                let Some(id) = dispatch_id else {
                    return ToolOutcome::err(format!("{first} needs an id"));
                };
                if let Err(e) = validate_dispatch_id(&id) {
                    return ToolOutcome::err(e);
                }
                let Some(out_dir) = background_out_dir else {
                    return ToolOutcome::err(
                        "run store is not configured for background dispatch outside a git repository",
                    );
                };
                return run_background_command(cmd_builder, &out_dir, first, &id);
            }

            match run_command_bounded(cmd_builder, command_timeout) {
                Ok((0, stdout, _stderr)) => ToolOutcome::ok(stdout),
                Ok((2, stdout, stderr)) if first == "wait" => {
                    let lines: Vec<&str> = stderr.lines().collect();
                    let tail = if lines.len() > OUTPUT_LINE_BUDGET {
                        lines[lines.len() - OUTPUT_LINE_BUDGET..].join("\n")
                    } else {
                        stderr.trim_end().to_string()
                    };
                    let mut parts = vec!["still waiting".to_string()];
                    if !stdout.trim().is_empty() {
                        parts.push(stdout.trim_end().to_string());
                    }
                    if !tail.trim().is_empty() {
                        parts.push(tail);
                    }
                    ToolOutcome::ok(parts.join("\n"))
                }
                Ok((code, stdout, stderr)) => {
                    let lines: Vec<&str> = stderr.lines().collect();
                    let tail = if lines.len() > OUTPUT_LINE_BUDGET {
                        lines[lines.len() - OUTPUT_LINE_BUDGET..].join("\n")
                    } else {
                        stderr.trim_end().to_string()
                    };
                    let mut parts = vec![format!("exit {code}")];
                    if !stdout.trim().is_empty() {
                        parts.push(stdout.trim_end().to_string());
                    }
                    if !tail.trim().is_empty() {
                        parts.push(tail);
                    }
                    ToolOutcome::err(parts.join("\n"))
                }
                Err(e) => ToolOutcome::err(e),
            }
        }
        "surfaces" => {
            let Some(peer) = peer_tools() else {
                return ToolOutcome::err("the surfaces tool is not available here");
            };
            match peer.surfaces() {
                Ok(text) => ToolOutcome::ok(text),
                Err(text) => ToolOutcome::err(text),
            }
        }
        "tell" => {
            let Some(peer) = peer_tools() else {
                return ToolOutcome::err("the tell tool is not available here");
            };
            let target_name = match args.get("name") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                }
                Some(_) => {
                    return ToolOutcome::err("tell needs a name or folder, and a message");
                }
            };
            let target_folder = match args.get("folder") {
                None | Some(Value::Null) => None,
                Some(Value::String(s)) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        Some(trimmed)
                    }
                }
                Some(_) => {
                    return ToolOutcome::err("tell needs a name or folder, and a message");
                }
            };
            let Some(message) = args
                .get("message")
                .and_then(|v| v.as_str())
                .filter(|v| !v.trim().is_empty())
            else {
                return ToolOutcome::err("tell needs a name or folder, and a message");
            };
            if target_name.is_none() && target_folder.is_none() {
                return ToolOutcome::err("tell needs a name or folder, and a message");
            }
            match peer.tell_target(target_name, target_folder, message) {
                Ok(text) => ToolOutcome::ok(text),
                Err(text) => ToolOutcome::err(text),
            }
        }
        "publish" => {
            let Some(tool) = publish_tool() else {
                return ToolOutcome::err("the publish tool is not available here");
            };
            if !crate::sandbox::is_git_repository(root) {
                return ToolOutcome::err(NOT_A_GIT_REPOSITORY_ERROR);
            }
            if let Some(started_by) = blyte_started_by() {
                return ToolOutcome::err(format!(
                    "cannot publish during a turn started by another surface ({started_by})"
                ));
            }
            let Some(obj) = args.as_object() else {
                return ToolOutcome::err("publish arguments must be an object");
            };
            for key in obj.keys() {
                if !matches!(key.as_str(), "request" | "title" | "body") {
                    return ToolOutcome::err(format!("publish does not accept field {key}"));
                }
            }
            let Some(request) = obj
                .get("request")
                .and_then(|v| v.as_str())
                .filter(|v| !v.trim().is_empty())
            else {
                return ToolOutcome::err("publish needs a non-empty request");
            };
            let Some(title) = obj.get("title").and_then(|v| v.as_str()) else {
                return ToolOutcome::err("publish needs a title");
            };
            let Some(body) = obj.get("body").and_then(|v| v.as_str()) else {
                return ToolOutcome::err("publish needs a body");
            };
            if title.trim().is_empty() {
                return ToolOutcome::err("publish title must not be blank");
            }
            if title.chars().count() > PUBLISH_TITLE_MAX_CHARS {
                return ToolOutcome::err(format!(
                    "publish title must be at most {PUBLISH_TITLE_MAX_CHARS} characters"
                ));
            }
            if body.len() > PUBLISH_BODY_MAX_BYTES {
                return ToolOutcome::err(format!(
                    "publish body must be at most {PUBLISH_BODY_MAX_BYTES} bytes"
                ));
            }
            match tool.publish(request, title.trim(), body) {
                Ok(text) => ToolOutcome::ok(text),
                Err(text) => ToolOutcome::err(text),
            }
        }
        "land" => {
            let Some(tool) = land_tool() else {
                return ToolOutcome::err("the land tool is not available here");
            };
            if !crate::sandbox::is_git_repository(root) {
                return ToolOutcome::err(NOT_A_GIT_REPOSITORY_ERROR);
            }
            if let Some(started_by) = blyte_started_by() {
                return ToolOutcome::err(format!(
                    "cannot land during a turn started by another surface ({started_by})"
                ));
            }
            let Some(obj) = args.as_object() else {
                return ToolOutcome::err("land arguments must be an object");
            };
            for key in obj.keys() {
                if key != "request" {
                    return ToolOutcome::err(format!("land does not accept field {key}"));
                }
            }
            let Some(request) = obj
                .get("request")
                .and_then(|v| v.as_str())
                .filter(|v| !v.trim().is_empty())
            else {
                return ToolOutcome::err("land needs a non-empty request");
            };
            match tool.land(request) {
                Ok(text) => ToolOutcome::ok(text),
                Err(text) => ToolOutcome::err(text),
            }
        }
        "report_issue" if !allow_mcp => match parse_report_issue_args(args) {
            Ok((category, _summary)) => ToolOutcome::ok(format!(
                "Recorded issue ({category}). Continue if you can, or stop if blocked."
            )),
            Err(err) => ToolOutcome::err(err),
        },
        other => {
            if allow_mcp {
                if blyte_started_by().is_none() {
                    match web_tools() {
                        Ok(Some(web)) => {
                            if let Some(outcome) = web.execute(other, args, root) {
                                return outcome;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => return ToolOutcome::err(err),
                    }
                    match browser_tools() {
                        Ok(Some(browser)) => {
                            if let Some(outcome) = browser.execute(other, args, root) {
                                return outcome;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => return ToolOutcome::err(err),
                    }
                    match summary_tools() {
                        Ok(Some(summary)) => {
                            if let Some(outcome) = summary.execute(other, args, root) {
                                return outcome;
                            }
                        }
                        Ok(None) => {}
                        Err(err) => return ToolOutcome::err(err),
                    }
                } else if matches!(other, "web_fetch" | "web_search") {
                    return ToolOutcome::err(
                        "web tools are disabled during inter-surface peer turns",
                    );
                } else if other == "browser" {
                    return ToolOutcome::err(
                        "browser tool is disabled during inter-surface peer turns",
                    );
                } else if other == "update_summary" {
                    return ToolOutcome::err(
                        "update_summary tool is disabled during inter-surface peer turns",
                    );
                }
                match mcp_tools() {
                    Ok(Some(mcp)) => {
                        if let Some(outcome) = mcp.execute(other, args, root) {
                            return outcome;
                        }
                    }
                    Ok(None) => {}
                    Err(err) => return ToolOutcome::err(err),
                }
            }
            ToolOutcome::err(format!("unknown tool: {other}"))
        }
    }
}

const NOT_A_GIT_REPOSITORY_ERROR: &str = "this folder is not a git repository, and direct edits, combining and publishing need one. If the user wants a repository here, ask to run \"git init\" and then an empty first commit (git commit --allow-empty) with the bash tool and unsandboxed: true; the user approves each command. Add only the files the user names afterwards, never \"git add -A\": the folder may hold credentials.";
const NO_REPO_BLYTE_COMMAND_ERROR: &str = "this folder is not a git repository; here the blyte tool runs only dispatch, wait, status and review. `blyte undo <id>` is for the user to run. Other commands need a git repository (run `git init` and an empty first commit only when the user wants one).";
const BACKGROUND_STARTUP_WAIT: Duration = Duration::from_secs(2);
const BACKGROUND_STARTUP_POLL: Duration = Duration::from_millis(50);

struct ParsedDispatchArgs {
    id: Option<(usize, String)>,
    base: Option<String>,
    has_task_file: bool,
    has_plan: bool,
    has_plan_task: bool,
}

fn parse_dispatch_args(cmd_args: &[String]) -> ParsedDispatchArgs {
    let mut i = 1;
    let mut after_dd = false;
    let mut id: Option<(usize, String)> = None;
    let mut base: Option<String> = None;
    let mut has_task_file = false;
    let mut has_plan = false;
    let mut has_plan_task = false;
    while i < cmd_args.len() {
        let arg = &cmd_args[i];
        if !after_dd {
            if arg == "--" {
                after_dd = true;
                i += 1;
                continue;
            }
            if arg == "--base" {
                if let Some(val) = cmd_args.get(i + 1) {
                    base = Some(val.clone());
                }
                i += 2;
                continue;
            }
            if let Some(val) = arg.strip_prefix("--base=") {
                base = Some(val.to_string());
                i += 1;
                continue;
            }
            if arg == "--plan" || arg.starts_with("--plan=") {
                has_plan = true;
            }
            if arg == "--plan-task" || arg.starts_with("--plan-task=") {
                has_plan_task = true;
            }
            if DISPATCH_VALUE_FLAGS.contains(&arg.as_str()) {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg != "-" {
                i += 1;
                continue;
            }
        }
        if id.is_none() {
            id = Some((i, arg.clone()));
        } else {
            has_task_file = true;
        }
        i += 1;
    }
    ParsedDispatchArgs {
        id,
        base,
        has_task_file,
        has_plan,
        has_plan_task,
    }
}

fn parse_edit_finish_id(cmd_args: &[String]) -> Option<String> {
    let mut i = 1;
    let mut after_dd = false;
    while i < cmd_args.len() {
        let arg = &cmd_args[i];
        if !after_dd {
            if arg == "--" {
                after_dd = true;
                i += 1;
                continue;
            }
            if EDIT_FINISH_VALUE_FLAGS.contains(&arg.as_str()) {
                i += 2;
                continue;
            }
            if arg.starts_with('-') && arg != "-" {
                i += 1;
                continue;
            }
        }
        return (!arg.is_empty()).then(|| arg.clone());
    }
    None
}

fn validate_dispatch_id(id: &str) -> Result<(), String> {
    if id.is_empty()
        || id == "."
        || id == ".."
        || id.contains('/')
        || id.contains('\\')
        || id.contains('\0')
    {
        return Err(format!("invalid dispatch id: {id}"));
    }
    Ok(())
}

fn write_inline_task(tasks_dir: &Path, id: &str, text: &str) -> Result<PathBuf, String> {
    validate_dispatch_id(id)?;
    let task_path = tasks_dir.join(format!("{id}.md"));
    if let Err(e) = std::fs::create_dir_all(tasks_dir) {
        return Err(format!(
            "cannot create tasks directory {} for {}: {e}",
            tasks_dir.display(),
            task_path.display()
        ));
    }
    match std::fs::read_to_string(&task_path) {
        Ok(existing) => {
            if existing != text {
                return Err(format!(
                    "task file {} already exists with different content",
                    task_path.display()
                ));
            }
            Ok(task_path)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::write(&task_path, text)
                .map_err(|we| format!("cannot write task file {}: {we}", task_path.display()))?;
            Ok(task_path)
        }
        Err(e) => Err(format!(
            "cannot read existing task file {}: {e}",
            task_path.display()
        )),
    }
}

fn check_in_place_lock(fs: &dyn Fs, root: &Path, path: &Path) -> Result<(), String> {
    if !fs.is_local() || crate::sandbox::is_git_repository(root) {
        return Ok(());
    }
    let root_c = fs
        .canonicalize(root)
        .map_err(|e| format!("workspace root unreadable: {e}"))?;
    let real_target = resolve_real_target(fs, path)?;
    if !real_target.starts_with(&root_c) {
        return Ok(());
    }
    let lock_path = match in_place_lock_path() {
        Some(p) => p,
        None if blyte_tool().is_some() => {
            return Err(
                "in-place lock path is not configured for writing outside a git repository"
                    .to_string(),
            );
        }
        None => return Ok(()),
    };
    match crate::folder_lock::holder(&lock_path)? {
        Some(holder) => Err(format!(
            "run {} is editing this folder; wait for it to finish",
            holder.id
        )),
        None => Ok(()),
    }
}

fn run_background_command(
    mut cmd_builder: std::process::Command,
    out_dir: &Path,
    subcmd: &str,
    id: &str,
) -> ToolOutcome {
    let startup_wait = match background_startup_wait() {
        Ok(d) => d,
        Err(e) => return ToolOutcome::err(e),
    };
    let out_path = out_dir.join(format!("{id}.{subcmd}.out"));
    if let Err(e) = std::fs::create_dir_all(out_dir) {
        return ToolOutcome::err(format!(
            "cannot create {} for {}: {e}",
            out_dir.display(),
            out_path.display()
        ));
    }
    let out_file = match std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(true)
        .open(&out_path)
    {
        Ok(f) => f,
        Err(e) => {
            return ToolOutcome::err(format!("cannot open {}: {e}", out_path.display()));
        }
    };
    let err_file = match out_file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            return ToolOutcome::err(format!(
                "cannot clone output file {}: {e}",
                out_path.display()
            ));
        }
    };
    cmd_builder
        .stdout(std::process::Stdio::from(out_file))
        .stderr(std::process::Stdio::from(err_file));

    let mut child = match cmd_builder.spawn() {
        Ok(c) => c,
        Err(e) => return ToolOutcome::err(format!("blyte failed to spawn: {e}")),
    };
    drop(cmd_builder);

    let deadline = std::time::Instant::now() + startup_wait;
    let exited = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                let now = std::time::Instant::now();
                if now >= deadline {
                    break None;
                }
                std::thread::sleep(BACKGROUND_STARTUP_POLL.min(deadline - now));
            }
            Err(e) => {
                return ToolOutcome::err(format!("blyte wait failed for {subcmd} {id}: {e}"));
            }
        }
    };

    match exited {
        Some(status) => {
            let raw = match std::fs::read(&out_path) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) => {
                    return ToolOutcome::err(format!(
                        "{subcmd} {id} exited ({status}), and reading {} failed: {e}",
                        out_path.display()
                    ));
                }
            };
            let body = raw.trim_end();
            if status.success() {
                if body.is_empty() {
                    ToolOutcome::ok(format!("{subcmd} {id} finished"))
                } else {
                    ToolOutcome::ok(format!("{subcmd} {id} finished\n{body}"))
                }
            } else {
                let header = match status.code() {
                    Some(code) => format!("{subcmd} {id} failed to start (exit {code})"),
                    None => format!("{subcmd} {id} failed to start ({status})"),
                };
                if body.is_empty() {
                    ToolOutcome::err(header)
                } else {
                    ToolOutcome::err(format!("{header}\n{body}"))
                }
            }
        }
        None => {
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            let started_msg = if subcmd == "dispatch" {
                format!(
                    "started {id} in the background; use wait to learn when it ends; output: {}",
                    out_path.display()
                )
            } else {
                format!(
                    "started {subcmd} {id} in the background; output: {}",
                    out_path.display()
                )
            };
            ToolOutcome::ok(started_msg)
        }
    }
}

fn format_dispatch_failure(output: &std::process::Output) -> String {
    let stderr_str = String::from_utf8_lossy(&output.stderr);
    let lines: Vec<&str> = stderr_str.lines().collect();
    let tail = if lines.len() > OUTPUT_LINE_BUDGET {
        lines[lines.len() - OUTPUT_LINE_BUDGET..].join("\n")
    } else if !stderr_str.trim().is_empty() {
        stderr_str.trim_end().to_string()
    } else {
        match output.status.code() {
            Some(code) => format!("exit {code}"),
            None => format!("terminated without exit code ({})", output.status),
        }
    };
    let stdout = String::from_utf8_lossy(&output.stdout);
    if stdout.trim().is_empty() {
        tail
    } else {
        format!("{}\n{tail}", stdout.trim_end())
    }
}

fn serialize_dispatch_args<T: serde::Serialize>(args: &T) -> Result<Vec<u8>, String> {
    serde_json::to_vec(args).map_err(|e| format!("dispatch failed to serialize arguments: {e}"))
}

fn dispatch_parent_session() -> String {
    std::env::var("BLYTE_SESSION")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs())
                .unwrap_or(0);
            format!("{now}-{}", std::process::id())
        })
}

fn run_command_bounded(
    mut cmd: std::process::Command,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    use std::io::Read;
    use std::process::Stdio;

    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("blyte failed to spawn: {e}"))?;

    let mut so = child.stdout.take().ok_or("no stdout")?;
    let mut se = child.stderr.take().ok_or("no stderr")?;
    let t_out = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });
    let t_err = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        String::from_utf8_lossy(&b).into_owned()
    });

    let deadline = std::time::Instant::now() + timeout;
    let mut poll = POLL_START;
    let status = loop {
        match child
            .try_wait()
            .map_err(|e| format!("blyte wait failed: {e}"))?
        {
            Some(s) => break Some(s),
            None if std::time::Instant::now() >= deadline => {
                #[cfg(unix)]
                {
                    let pgid = child.id() as i32;
                    if pgid > 0 {
                        unsafe {
                            libc::kill(-pgid, libc::SIGKILL);
                        }
                    } else {
                        let _ = child.kill();
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = child.kill();
                }
                let _ = child.wait();
                break None;
            }
            None => {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let (sleep, next) = poll_backoff(poll, remaining);
                std::thread::sleep(sleep);
                poll = next;
            }
        }
    };

    let stdout = t_out
        .join()
        .map_err(|_| "blyte: reading the command's output failed".to_string())?;
    let stderr = t_err
        .join()
        .map_err(|_| "blyte: reading the command's errors failed".to_string())?;

    match status {
        Some(s) => match s.code() {
            Some(code) => Ok((code, stdout, stderr)),
            None => Err(format!(
                "blyte ended without an exit code ({s}); its output so far:\n{stdout}{stderr}"
            )),
        },
        None => Ok((
            124,
            stdout,
            format!("{stderr}\n[killed by blyte after {}s]", timeout.as_secs()),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bash_description_says_background_jobs_keep_running() {
        let all = specs();
        let desc = &all
            .iter()
            .find(|t| t.name == "bash")
            .expect("bash spec missing")
            .description;
        assert!(
            desc.contains(
                "A background job started with its output redirected keeps running after the command returns, and nothing reports when it exits."
            ),
            "got {desc:?}"
        );
        assert!(
            !desc.contains("there is no background mode"),
            "got {desc:?}"
        );
    }

    #[test]
    fn serialize_dispatch_args_surfaces_serialization_error() {
        struct FailingSerialize;

        impl serde::Serialize for FailingSerialize {
            fn serialize<S: serde::Serializer>(&self, _serializer: S) -> Result<S::Ok, S::Error> {
                Err(serde::ser::Error::custom("unsupported map key"))
            }
        }

        let err = serialize_dispatch_args(&FailingSerialize).unwrap_err();
        assert!(err.contains("serialize"), "got: {err}");
        assert!(err.contains("unsupported map key"), "got: {err}");
    }

    #[test]
    fn check_in_place_lock_ignores_targets_outside_root() {
        struct LockReset;
        impl Drop for LockReset {
            fn drop(&mut self) {
                set_blyte_tool(None);
                set_in_place_lock_path(None);
            }
        }
        let _reset = LockReset;
        let root = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let lock_dir = tempfile::tempdir().unwrap();
        let lock_path = lock_dir.path().join("in-place.lock");
        let fs = crate::fs::LocalFs;

        set_blyte_tool(Some(lock_dir.path().join("blyte-stub")));
        set_in_place_lock_path(None);

        let outside_file = outside.path().join("scratch.txt");
        let inside_file = root.path().join("note.txt");

        assert!(check_in_place_lock(&fs, root.path(), &outside_file).is_ok());
        let missing = check_in_place_lock(&fs, root.path(), &inside_file).unwrap_err();
        assert!(missing.contains("lock"), "{missing}");

        set_in_place_lock_path(Some(lock_path.clone()));
        let _held = crate::folder_lock::acquire(
            &lock_path,
            &crate::folder_lock::Holder {
                pid: std::process::id(),
                kind: "run".to_string(),
                id: "R9".to_string(),
            },
        )
        .unwrap();

        assert!(check_in_place_lock(&fs, root.path(), &outside_file).is_ok());
        let held_err = check_in_place_lock(&fs, root.path(), &inside_file).unwrap_err();
        assert_eq!(
            held_err,
            "run R9 is editing this folder; wait for it to finish"
        );
    }

    #[test]
    fn read_background_startup_wait_returns_error_when_lock_is_poisoned() {
        let lock = std::sync::RwLock::new(None);
        assert_eq!(
            read_background_startup_wait(&lock).unwrap(),
            BACKGROUND_STARTUP_WAIT
        );

        let override_wait = Duration::from_millis(50);
        *lock.write().unwrap() = Some(override_wait);
        assert_eq!(read_background_startup_wait(&lock).unwrap(), override_wait);

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = lock.write().unwrap();
            panic!("poison background startup wait lock");
        }));

        let err = read_background_startup_wait(&lock).unwrap_err();
        assert!(
            err.contains("background startup wait lock"),
            "unexpected error: {err}"
        );
        assert!(err.contains("poisoned"), "unexpected error: {err}");
    }

    #[test]
    fn read_global_mcp_tools_returns_error_when_lock_is_poisoned() {
        struct DummyMcp;
        impl McpToolAccess for DummyMcp {
            fn tool_specs(&self) -> Vec<ToolSpec> {
                Vec::new()
            }
            fn execute(
                &self,
                _exposed_name: &str,
                _args: &Value,
                _cwd: &Path,
            ) -> Option<ToolOutcome> {
                None
            }
        }

        let lock: std::sync::RwLock<Option<Arc<dyn McpToolAccess>>> = std::sync::RwLock::new(None);
        assert!(read_global_mcp_tools(&lock).unwrap().is_none());

        *lock.write().unwrap() = Some(Arc::new(DummyMcp));
        assert!(read_global_mcp_tools(&lock).unwrap().is_some());

        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = lock.write().unwrap();
            panic!("poison global MCP tools lock");
        }));

        let err = match read_global_mcp_tools(&lock) {
            Ok(_) => panic!("expected poisoned lock error"),
            Err(err) => err,
        };
        assert!(
            err.contains("global MCP tools lock"),
            "unexpected error: {err}"
        );
        assert!(err.contains("poisoned"), "unexpected error: {err}");
    }

    #[test]
    fn execute_with_timeout_for_mode_propagates_thread_local_mcp_tools_to_worker_thread() {
        struct StubShell;
        impl Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<crate::shell::Output, String> {
                Ok(crate::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        struct StubMcpAccess;
        impl McpToolAccess for StubMcpAccess {
            fn tool_specs(&self) -> Vec<ToolSpec> {
                vec![ToolSpec {
                    name: "mcp__slack__slack_read_user_profile".to_string(),
                    description: "Read a Slack user profile".to_string(),
                    parameters: serde_json::json!({
                        "type": "object",
                        "properties": { "user_id": { "type": "string" } }
                    }),
                }]
            }

            fn execute(
                &self,
                exposed_name: &str,
                args: &Value,
                _cwd: &Path,
            ) -> Option<ToolOutcome> {
                if exposed_name == "mcp__slack__slack_read_user_profile" {
                    let uid = args["user_id"].as_str().unwrap_or("missing");
                    Some(ToolOutcome::ok(format!("profile:{uid}")))
                } else {
                    None
                }
            }
        }

        let prev_global = global_mcp_tools().unwrap();
        let prev_local = mcp_tools_override();
        set_global_mcp_tools(None);
        set_mcp_tools(Some(Arc::new(StubMcpAccess)));

        let advertised: Vec<String> = specs_for_mode(true)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(advertised
            .iter()
            .any(|n| n == "mcp__slack__slack_read_user_profile"));

        let root = tempfile::tempdir().unwrap();
        let outcome = execute_with_timeout_for_mode(
            root.path(),
            &StubShell,
            &crate::fs::LocalFs,
            "mcp__slack__slack_read_user_profile",
            &serde_json::json!({"user_id": "U77"}),
            Duration::from_secs(5),
            true,
        );
        set_global_mcp_tools(prev_global);
        restore_mcp_tools_override(prev_local);

        assert!(
            !outcome.is_error,
            "execute_with_timeout_for_mode must not lose MCP_TOOLS on its spawned thread: {}",
            outcome.content
        );
        assert_eq!(outcome.content, "profile:U77");
    }

    #[test]
    fn web_tools_only_exposed_in_conversation_mode_and_not_during_peer_turns() {
        struct StubShell;
        impl Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<crate::shell::Output, String> {
                Ok(crate::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        struct StubWebAccess;
        impl WebToolAccess for StubWebAccess {
            fn tool_specs(&self) -> Vec<ToolSpec> {
                vec![
                    ToolSpec {
                        name: "web_fetch".to_string(),
                        description: "Fetch a URL".to_string(),
                        parameters: serde_json::json!({"type": "object"}),
                    },
                    ToolSpec {
                        name: "web_search".to_string(),
                        description: "Search the web".to_string(),
                        parameters: serde_json::json!({"type": "object"}),
                    },
                ]
            }

            fn execute(&self, name: &str, args: &Value, _root: &Path) -> Option<ToolOutcome> {
                match name {
                    "web_fetch" => Some(ToolOutcome::ok(format!(
                        "fetched:{}",
                        args["url"].as_str().unwrap_or("")
                    ))),
                    "web_search" => Some(ToolOutcome::ok(format!(
                        "searched:{}",
                        args["query"].as_str().unwrap_or("")
                    ))),
                    _ => None,
                }
            }
        }

        let prev_global = global_web_tools().unwrap();
        let prev_local = web_tools_override();
        let prev_started = blyte_started_by();
        set_global_web_tools(None);
        set_web_tools(Some(Arc::new(StubWebAccess)));
        set_blyte_started_by(None);

        let conv_names: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(conv_names.iter().any(|n| n == "web_fetch"));
        assert!(conv_names.iter().any(|n| n == "web_search"));

        for mode in [ToolMode::Implementer, ToolMode::Research] {
            let names: Vec<String> = specs_for_tool_mode(mode)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert!(!names.iter().any(|n| n == "web_fetch"));
            assert!(!names.iter().any(|n| n == "web_search"));
        }

        assert!(is_parallel_safe_tool("web_fetch", true));
        assert!(!is_parallel_safe_tool("web_fetch", false));

        let root = tempfile::tempdir().unwrap();
        let conv_outcome = execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &crate::fs::LocalFs,
            "web_fetch",
            &serde_json::json!({"url": "https://example.com"}),
            Duration::from_secs(5),
            ToolMode::Conversation,
        );
        assert!(!conv_outcome.is_error);
        assert_eq!(conv_outcome.content, "fetched:https://example.com");

        let impl_outcome = execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &crate::fs::LocalFs,
            "web_fetch",
            &serde_json::json!({"url": "https://example.com"}),
            Duration::from_secs(5),
            ToolMode::Implementer,
        );
        assert!(impl_outcome.is_error);
        assert!(impl_outcome.content.contains("unknown tool"));

        set_blyte_started_by(Some("peer-surface".to_string()));
        let peer_names: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!peer_names.iter().any(|n| n == "web_fetch"));
        assert!(!peer_names.iter().any(|n| n == "web_search"));
        let peer_outcome = execute_with_timeout_for_tool_mode(
            root.path(),
            &StubShell,
            &crate::fs::LocalFs,
            "web_fetch",
            &serde_json::json!({"url": "https://example.com"}),
            Duration::from_secs(5),
            ToolMode::Conversation,
        );
        assert!(peer_outcome.is_error);
        assert!(peer_outcome.content.contains("inter-surface"));

        set_blyte_started_by(prev_started);
        set_global_web_tools(prev_global);
        restore_web_tools_override(prev_local);
    }

    #[test]
    fn browser_tool_only_exposed_in_conversation_mode_and_not_during_peer_turns() {
        struct StubShell;
        impl Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<crate::shell::Output, String> {
                Ok(crate::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        struct StubBrowserAccess;
        impl BrowserToolAccess for StubBrowserAccess {
            fn execute(&self, name: &str, args: &Value, _root: &Path) -> Option<ToolOutcome> {
                if name != "browser" {
                    return None;
                }
                if args["action"].as_str() == Some("screenshot") {
                    Some(ToolOutcome::ok_with_images(
                        "captured screenshot",
                        vec![blyte_provider::ImagePart::new("image/png", "iVBORw0KGgo=")],
                    ))
                } else {
                    Some(ToolOutcome::ok(format!(
                        "browser:{}",
                        args["action"].as_str().unwrap_or("")
                    )))
                }
            }
        }

        let prev_global = global_browser_tools().unwrap();
        let prev_started = blyte_started_by();
        set_global_browser_tools(None);
        set_blyte_started_by(None);

        let without_browser: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!without_browser.iter().any(|n| n == "browser"));

        {
            let _guard = BrowserToolsGuard::enter(Some(Arc::new(StubBrowserAccess)));

            let conv_specs = specs_for_tool_mode(ToolMode::Conversation).unwrap();
            let browser_spec = conv_specs
                .iter()
                .find(|s| s.name == "browser")
                .expect("browser tool must be exposed in Conversation mode");
            assert!(
                browser_spec.description.contains("visible: true"),
                "description={}",
                browser_spec.description
            );

            for mode in [ToolMode::Implementer, ToolMode::Research] {
                let names: Vec<String> = specs_for_tool_mode(mode)
                    .unwrap()
                    .into_iter()
                    .map(|s| s.name)
                    .collect();
                assert!(
                    !names.iter().any(|n| n == "browser"),
                    "browser must not be exposed in {mode:?}"
                );
            }

            assert!(!is_parallel_safe_tool("browser", true));
            assert!(!is_parallel_safe_tool("browser", false));

            let root = tempfile::tempdir().unwrap();
            let conv_outcome = execute_with_timeout_for_tool_mode(
                root.path(),
                &StubShell,
                &crate::fs::LocalFs,
                "browser",
                &serde_json::json!({"action": "screenshot"}),
                Duration::from_secs(5),
                ToolMode::Conversation,
            );
            assert!(!conv_outcome.is_error);
            assert_eq!(conv_outcome.content, "captured screenshot");
            assert_eq!(conv_outcome.images.len(), 1);
            assert_eq!(conv_outcome.images[0].mime_type, "image/png");

            for mode in [ToolMode::Implementer, ToolMode::Research] {
                let outcome = execute_with_timeout_for_tool_mode(
                    root.path(),
                    &StubShell,
                    &crate::fs::LocalFs,
                    "browser",
                    &serde_json::json!({"action": "snapshot"}),
                    Duration::from_secs(5),
                    mode,
                );
                assert!(outcome.is_error);
                assert!(outcome.content.contains("unknown tool"));
            }

            set_blyte_started_by(Some("peer-surface".to_string()));
            let peer_names: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert!(!peer_names.iter().any(|n| n == "browser"));
            let peer_outcome = execute_with_timeout_for_tool_mode(
                root.path(),
                &StubShell,
                &crate::fs::LocalFs,
                "browser",
                &serde_json::json!({"action": "open", "url": "https://example.com"}),
                Duration::from_secs(5),
                ToolMode::Conversation,
            );
            assert!(peer_outcome.is_error);
            assert!(peer_outcome.content.contains("inter-surface"));
            set_blyte_started_by(None);
        }

        let after_drop: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(
            !after_drop.iter().any(|n| n == "browser"),
            "BrowserToolsGuard must restore override on drop"
        );

        set_blyte_started_by(prev_started);
        set_global_browser_tools(prev_global);
    }

    #[test]
    fn summary_tool_only_exposed_in_conversation_mode_and_not_during_peer_turns() {
        struct StubShell;
        impl Shell for StubShell {
            fn exec(
                &self,
                _command: &str,
                _cwd: &Path,
                _timeout: Duration,
            ) -> Result<crate::shell::Output, String> {
                Ok(crate::shell::Output {
                    exit_code: 0,
                    stdout: String::new(),
                    stderr: String::new(),
                })
            }

            fn describe(&self) -> String {
                "stub".to_string()
            }
        }

        struct StubSummaryAccess;
        impl SummaryToolAccess for StubSummaryAccess {
            fn execute(&self, name: &str, args: &Value, _root: &Path) -> Option<ToolOutcome> {
                if name != "update_summary" {
                    return None;
                }
                let goal = args["goal"].as_str().unwrap_or("");
                Some(ToolOutcome::ok(format!("Summary updated:{goal}")))
            }
        }

        let prev_global = global_summary_tools().unwrap();
        let prev_started = blyte_started_by();
        set_global_summary_tools(None);
        set_blyte_started_by(None);

        let without_summary: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(!without_summary.iter().any(|n| n == "update_summary"));

        {
            let _guard = SummaryToolsGuard::enter(Some(Arc::new(StubSummaryAccess)));

            let conv_specs = specs_for_tool_mode(ToolMode::Conversation).unwrap();
            let spec = conv_specs
                .iter()
                .find(|s| s.name == "update_summary")
                .expect("update_summary tool must be exposed in Conversation mode");
            assert!(spec.parameters["properties"]["goal"].is_object());
            assert!(spec.parameters["properties"]["in_progress"].is_object());
            assert!(spec.parameters["properties"]["done"].is_object());
            assert!(spec.parameters["properties"]["next"].is_object());

            for mode in [ToolMode::Implementer, ToolMode::Research] {
                let names: Vec<String> = specs_for_tool_mode(mode)
                    .unwrap()
                    .into_iter()
                    .map(|s| s.name)
                    .collect();
                assert!(
                    !names.iter().any(|n| n == "update_summary"),
                    "update_summary must not be exposed in {mode:?}"
                );
            }

            assert!(!is_parallel_safe_tool("update_summary", true));
            assert!(!is_parallel_safe_tool("update_summary", false));

            let root = tempfile::tempdir().unwrap();
            let conv_outcome = execute_with_timeout_for_tool_mode(
                root.path(),
                &StubShell,
                &crate::fs::LocalFs,
                "update_summary",
                &serde_json::json!({"goal": "ship summary"}),
                Duration::from_secs(5),
                ToolMode::Conversation,
            );
            assert!(!conv_outcome.is_error);
            assert_eq!(conv_outcome.content, "Summary updated:ship summary");

            for mode in [ToolMode::Implementer, ToolMode::Research] {
                let outcome = execute_with_timeout_for_tool_mode(
                    root.path(),
                    &StubShell,
                    &crate::fs::LocalFs,
                    "update_summary",
                    &serde_json::json!({"goal": "blocked"}),
                    Duration::from_secs(5),
                    mode,
                );
                assert!(outcome.is_error);
                assert!(outcome.content.contains("unknown tool"));
            }

            set_blyte_started_by(Some("peer-surface".to_string()));
            let peer_names: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
                .unwrap()
                .into_iter()
                .map(|s| s.name)
                .collect();
            assert!(!peer_names.iter().any(|n| n == "update_summary"));
            let peer_outcome = execute_with_timeout_for_tool_mode(
                root.path(),
                &StubShell,
                &crate::fs::LocalFs,
                "update_summary",
                &serde_json::json!({"goal": "peer attempt"}),
                Duration::from_secs(5),
                ToolMode::Conversation,
            );
            assert!(peer_outcome.is_error);
            assert!(peer_outcome.content.contains("inter-surface"));
            set_blyte_started_by(None);
        }

        let after_drop: Vec<String> = specs_for_tool_mode(ToolMode::Conversation)
            .unwrap()
            .into_iter()
            .map(|s| s.name)
            .collect();
        assert!(
            !after_drop.iter().any(|n| n == "update_summary"),
            "SummaryToolsGuard must restore override on drop"
        );

        set_blyte_started_by(prev_started);
        set_global_summary_tools(prev_global);
    }

    #[test]
    fn resolve_dispatch_mints_fresh_request_after_landed_head() {
        let root = tempfile::tempdir().unwrap();
        let combined_dir = root.path().join(".wt").join("combined");
        std::fs::create_dir_all(&combined_dir).unwrap();

        let seq = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let seq_clone = Arc::clone(&seq);
        let minter: RequestIdMinter = Arc::new(move || {
            let n = seq_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            format!("sess-req-{n}")
        });
        set_blyte_request_with_minter("sess-req-1".to_string(), minter);

        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-req-1")
        );

        std::fs::write(
            combined_dir.join("sess-req-1.published.json"),
            r#"{"request":"sess-req-1","branch":"blyte/sess-req-1","pushed_head":null,"pushed_at":null,"pull_request_url":null,"pull_request_number":null,"landed_head":null,"landed_at":null}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-req-1")
        );

        std::fs::write(
            combined_dir.join("sess-req-1.published.json"),
            r#"{"request":"sess-req-1","branch":"blyte/sess-req-1","pushed_head":null,"pushed_at":null,"pull_request_url":null,"pull_request_number":null,"landed_head":"abcdef1234567890","landed_at":1700000000}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-req-2")
        );
        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-req-2")
        );

        set_blyte_request(None);
    }

    #[test]
    fn resolve_dispatch_mints_fresh_request_after_publish_unless_base_targets_request() {
        let root = tempfile::tempdir().unwrap();
        let combined_dir = root.path().join(".wt").join("combined");
        std::fs::create_dir_all(&combined_dir).unwrap();

        let seq = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let make_minter = |seq: &Arc<std::sync::atomic::AtomicU64>| -> RequestIdMinter {
            let seq_clone = Arc::clone(seq);
            Arc::new(move || {
                let n = seq_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                format!("sess-req-{n}")
            })
        };

        std::fs::write(
            combined_dir.join("sess-req-1.published.json"),
            r#"{"pushed_commit":"abc1234","pull_request_url":"https://github.com/example/repo/pull/25"}"#,
        )
        .unwrap();

        set_blyte_request_with_minter("sess-req-1".to_string(), make_minter(&seq));
        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(root.path(), Some("blyte/sess-req-1"))
                .unwrap()
                .as_deref(),
            Some("sess-req-1")
        );
        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(
                root.path(),
                Some("refs/heads/blyte/sess-req-1"),
            )
            .unwrap()
            .as_deref(),
            Some("sess-req-1")
        );
        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(root.path(), Some("main"))
                .unwrap()
                .as_deref(),
            Some("sess-req-2")
        );

        std::fs::write(
            combined_dir.join("sess-req-2.published.json"),
            r#"{"pushed_commit":"def5678"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-req-3")
        );

        std::fs::write(
            combined_dir.join("sess-req-3.published.json"),
            r#"{"pushed_commit":"def5678","pull_request_url":"https://github.com/example/repo/pull/26","archived_at":1700000001}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(root.path(), Some("blyte/sess-req-3"))
                .unwrap()
                .as_deref(),
            Some("sess-req-4")
        );

        std::fs::write(
            combined_dir.join("sess-req-4.published.json"),
            r#"{"pushed_commit":"def5678","pull_request_url":"https://github.com/example/repo/pull/27","landed_head":"def5678"}"#,
        )
        .unwrap();
        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(root.path(), Some("blyte/sess-req-4"))
                .unwrap()
                .as_deref(),
            Some("sess-req-5")
        );

        set_blyte_request(None);
    }

    #[test]
    fn resolve_dispatch_mints_fresh_request_while_landing_even_with_explicit_base() {
        struct LandingFake(String);
        impl LandTool for LandingFake {
            fn land(&self, _request: &str) -> Result<String, String> {
                Ok(String::new())
            }
            fn is_landing(&self, request: &str) -> bool {
                request == self.0
            }
        }
        struct ResetLandTool;
        impl Drop for ResetLandTool {
            fn drop(&mut self) {
                set_land_tool(None);
                set_blyte_request(None);
            }
        }
        let _reset = ResetLandTool;

        let root = tempfile::tempdir().unwrap();
        let combined_dir = root.path().join(".wt").join("combined");
        std::fs::create_dir_all(&combined_dir).unwrap();
        std::fs::write(
            combined_dir.join("sess-landing-1.published.json"),
            r#"{"pushed_commit":"abc1234","pull_request_url":"https://github.com/example/repo/pull/99"}"#,
        )
        .unwrap();

        set_land_tool(Some(Arc::new(LandingFake("sess-landing-1".to_string()))));
        let seq = Arc::new(std::sync::atomic::AtomicU64::new(1));
        let seq_clone = Arc::clone(&seq);
        set_blyte_request_with_minter(
            "sess-landing-1".to_string(),
            Arc::new(move || {
                let n = seq_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                format!("sess-landing-{n}")
            }),
        );

        assert_eq!(
            resolve_blyte_request_for_dispatch_with_base(
                root.path(),
                Some("blyte/sess-landing-1"),
            )
            .unwrap()
            .as_deref(),
            Some("sess-landing-2")
        );
        assert_eq!(
            resolve_blyte_request_for_dispatch(root.path())
                .unwrap()
                .as_deref(),
            Some("sess-landing-2")
        );
    }

    #[test]
    fn tool_outcome_image_helpers_and_default() {
        let img = blyte_provider::ImagePart::new("image/png", "QUJD");
        let empty = ToolOutcome::default();
        assert!(empty.content.is_empty());
        assert!(!empty.is_error);
        assert!(empty.images.is_empty());

        let with_one = ToolOutcome::ok("captured").with_image(img.clone());
        assert_eq!(with_one.content, "captured");
        assert!(!with_one.is_error);
        assert_eq!(with_one.images, vec![img.clone()]);

        let with_many = ToolOutcome::ok_with_images("captured", vec![img.clone()]);
        assert_eq!(with_many, with_one);

        let via_builder = ToolOutcome::ok("captured").with_images(vec![img]);
        assert_eq!(via_builder, with_one);
    }

    #[test]
    fn background_exit_code_fails_when_code_and_signal_are_absent() {
        assert_eq!(
            resolve_background_exit_code(Some(0), None, &"exit 0").unwrap(),
            0
        );
        assert_eq!(
            resolve_background_exit_code(None, Some(9), &"signal 9").unwrap(),
            137
        );

        let err = resolve_background_exit_code(None, None, &"stopped").unwrap_err();
        assert!(
            err.contains("exit code") && err.contains("terminating signal"),
            "unexpected error: {err}"
        );

        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            assert_eq!(
                background_exit_code(std::process::ExitStatus::from_raw(0)).unwrap(),
                0
            );
            assert_eq!(
                background_exit_code(std::process::ExitStatus::from_raw(7 << 8)).unwrap(),
                7
            );
            assert_eq!(
                background_exit_code(std::process::ExitStatus::from_raw(9)).unwrap(),
                137
            );
            let unix_err =
                background_exit_code(std::process::ExitStatus::from_raw(0x057f)).unwrap_err();
            assert!(
                unix_err.contains("exit code") && unix_err.contains("terminating signal"),
                "unexpected error: {unix_err}"
            );
        }
    }

    #[test]
    fn take_background_tail_fails_when_mutex_is_poisoned() {
        let unique_healthy = Arc::new(std::sync::Mutex::new(BackgroundTailBuffer::new(64)));
        unique_healthy.lock().unwrap().push(b"unique");
        assert_eq!(
            take_background_tail(unique_healthy).unwrap(),
            ("unique".to_string(), false)
        );

        let shared_healthy = Arc::new(std::sync::Mutex::new(BackgroundTailBuffer::new(64)));
        shared_healthy.lock().unwrap().push(b"shared");
        let _extra_ref = Arc::clone(&shared_healthy);
        assert_eq!(
            take_background_tail(shared_healthy).unwrap(),
            ("shared".to_string(), false)
        );

        let unique_poisoned = Arc::new(std::sync::Mutex::new(BackgroundTailBuffer::new(64)));
        let poison_clone = Arc::clone(&unique_poisoned);
        let _ = std::thread::spawn(move || {
            let _guard = poison_clone.lock().unwrap();
            panic!("poison unique tail buffer");
        })
        .join();
        let unique_err = take_background_tail(unique_poisoned).unwrap_err();
        assert!(
            unique_err.contains("tail buffer") && unique_err.contains("poisoned"),
            "unexpected error: {unique_err}"
        );

        let shared_poisoned = Arc::new(std::sync::Mutex::new(BackgroundTailBuffer::new(64)));
        let poison_clone = Arc::clone(&shared_poisoned);
        let _ = std::thread::spawn(move || {
            let _guard = poison_clone.lock().unwrap();
            panic!("poison shared tail buffer");
        })
        .join();
        let _extra_poisoned_ref = Arc::clone(&shared_poisoned);
        let shared_err = take_background_tail(shared_poisoned).unwrap_err();
        assert!(
            shared_err.contains("tail buffer") && shared_err.contains("poisoned"),
            "unexpected error: {shared_err}"
        );
    }
}
