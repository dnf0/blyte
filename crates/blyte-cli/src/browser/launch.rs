//! Chrome/Chromium binary discovery, isolated lazy launch, and clean process-group shutdown.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;

/// Environment variable overriding automatic Chrome/Chromium discovery.
pub const BROWSER_BIN_ENV: &str = "BLYTE_BROWSER_BIN";
/// Default timeout waiting for Chrome's DevTools debugging endpoint to become ready.
pub const DEFAULT_LAUNCH_TIMEOUT: Duration = Duration::from_secs(15);

const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
const SHUTDOWN_POLL: Duration = Duration::from_millis(15);

static PROFILE_COUNTER: AtomicU64 = AtomicU64::new(1);

const MACOS_CANDIDATES: &[&str] = &[
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/Applications/Google Chrome Canary.app/Contents/MacOS/Google Chrome Canary",
    "/Applications/Chromium.app/Contents/MacOS/Chromium",
    "/Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
];

const MACOS_HOME_SUFFIXES: &[&str] = &[
    "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "Applications/Chromium.app/Contents/MacOS/Chromium",
    "Applications/Brave Browser.app/Contents/MacOS/Brave Browser",
    "Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
];

const LINUX_PATH_CANDIDATES: &[&str] = &[
    "google-chrome",
    "google-chrome-stable",
    "chromium",
    "chromium-browser",
    "brave-browser",
    "microsoft-edge",
];

const LINUX_ABSOLUTE_CANDIDATES: &[&str] = &[
    "/usr/bin/google-chrome",
    "/usr/bin/google-chrome-stable",
    "/usr/bin/chromium",
    "/usr/bin/chromium-browser",
    "/snap/bin/chromium",
    "/usr/bin/brave-browser",
    "/usr/bin/microsoft-edge",
];

/// Configuration for launching a managed Chrome/Chromium instance.
#[derive(Debug, Clone)]
pub struct LaunchConfig {
    pub visible: bool,
    pub binary: Option<PathBuf>,
    pub startup_timeout: Duration,
    pub ephemeral: bool,
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            visible: false,
            binary: None,
            startup_timeout: DEFAULT_LAUNCH_TIMEOUT,
            ephemeral: false,
        }
    }
}

/// Discovers a Chrome/Chromium executable using `BLYTE_BROWSER_BIN` or OS defaults.
pub fn discover_browser_binary() -> Result<PathBuf, String> {
    let env_override = std::env::var(BROWSER_BIN_ENV).ok();
    let home = std::env::var_os("HOME").map(PathBuf::from);
    discover_browser_binary_with(
        env_override.as_deref(),
        std::env::consts::OS,
        home.as_deref(),
        &is_executable_file,
        &find_in_path,
    )
}

/// Deterministic helper for testing Chrome/Chromium binary discovery without touching the host environment.
pub fn discover_browser_binary_with(
    env_override: Option<&str>,
    os: &str,
    home: Option<&Path>,
    exists: &dyn Fn(&Path) -> bool,
    which: &dyn Fn(&str) -> Option<PathBuf>,
) -> Result<PathBuf, String> {
    if let Some(raw) = env_override.map(str::trim).filter(|s| !s.is_empty()) {
        let candidate = Path::new(raw);
        if candidate.is_absolute() || raw.contains(std::path::MAIN_SEPARATOR) || raw.contains('/') {
            if exists(candidate) {
                return Ok(candidate.to_path_buf());
            }
            return Err(format!(
                "{BROWSER_BIN_ENV} points to `{raw}`, which does not exist or is not executable"
            ));
        }
        if let Some(found) = which(raw) {
            return Ok(found);
        }
        if exists(candidate) {
            return Ok(candidate.to_path_buf());
        }
        return Err(format!(
            "{BROWSER_BIN_ENV} command `{raw}` was not found in PATH"
        ));
    }

    match os {
        "macos" => {
            for &path in MACOS_CANDIDATES {
                let p = Path::new(path);
                if exists(p) {
                    return Ok(p.to_path_buf());
                }
            }
            if let Some(home_dir) = home {
                for &suffix in MACOS_HOME_SUFFIXES {
                    let p = home_dir.join(suffix);
                    if exists(&p) {
                        return Ok(p);
                    }
                }
            }
            for &name in LINUX_PATH_CANDIDATES {
                if let Some(found) = which(name) {
                    return Ok(found);
                }
            }
        }
        "linux" => {
            for &name in LINUX_PATH_CANDIDATES {
                if let Some(found) = which(name) {
                    return Ok(found);
                }
            }
            for &path in LINUX_ABSOLUTE_CANDIDATES {
                let p = Path::new(path);
                if exists(p) {
                    return Ok(p.to_path_buf());
                }
            }
        }
        _ => {
            for &name in LINUX_PATH_CANDIDATES {
                if let Some(found) = which(name) {
                    return Ok(found);
                }
            }
        }
    }

    Err(format!(
        "could not find Chrome or Chromium; install Chrome/Chromium or set {BROWSER_BIN_ENV}"
    ))
}

/// Builds isolated Chrome CLI arguments using an ephemeral `--user-data-dir` and `--remote-debugging-port=0`.
pub fn build_chrome_args(user_data_dir: &Path, visible: bool) -> Vec<String> {
    let mut args = vec![
        "--remote-debugging-port=0".to_string(),
        "--remote-debugging-address=127.0.0.1".to_string(),
        format!("--user-data-dir={}", user_data_dir.display()),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-default-apps".to_string(),
        "--disable-extensions".to_string(),
        "--disable-sync".to_string(),
        "--disable-translate".to_string(),
        "--metrics-recording-only".to_string(),
        "--mute-audio".to_string(),
        "--password-store=basic".to_string(),
        "--use-mock-keychain".to_string(),
        "--window-size=1280,800".to_string(),
    ];
    if !visible {
        args.push("--headless=new".to_string());
        args.push("--disable-gpu".to_string());
    }
    args.push("about:blank".to_string());
    args
}

/// Metadata for a Chrome DevTools `page` target returned by `/json/list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageTarget {
    pub id: String,
    pub title: String,
    pub url: String,
    pub ws_url: Option<String>,
}

/// A managed Chrome/Chromium child process with an isolated user profile.
pub struct LaunchedBrowser {
    child: Option<Child>,
    pgid: Option<u32>,
    user_data_dir: PathBuf,
    ephemeral_profile: bool,
    profile_lock: Option<ProfileLock>,
    devtools_port: u16,
    page_ws_url: String,
    closed: bool,
}

struct ProfileLock {
    #[cfg(unix)]
    file: fs::File,
}

#[cfg(unix)]
impl Drop for ProfileLock {
    fn drop(&mut self) {
        use std::os::unix::io::AsRawFd;

        let _ = unsafe { libc::flock(self.file.as_raw_fd(), libc::LOCK_UN) };
    }
}

impl LaunchedBrowser {
    /// Launches Chrome/Chromium lazily in an isolated profile and resolves the page CDP WebSocket URL.
    pub fn launch(config: &LaunchConfig) -> Result<Self, String> {
        let binary = match &config.binary {
            Some(path) => path.clone(),
            None => discover_browser_binary()?,
        };
        let (user_data_dir, ephemeral_profile, profile_lock) = if config.ephemeral {
            (create_isolated_profile_dir()?, true, None)
        } else {
            acquire_browser_profile_dir()?
        };

        let mut cmd = Command::new(&binary);
        cmd.args(build_chrome_args(&user_data_dir, config.visible))
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());

        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }

        let mut child = match cmd.spawn() {
            Ok(child) => child,
            Err(e) => {
                if ephemeral_profile {
                    let _ = fs::remove_dir_all(&user_data_dir);
                }
                return Err(format!(
                    "failed to launch browser `{}`: {e}",
                    binary.display()
                ));
            }
        };
        let pgid = Some(child.id());

        let stderr = child.stderr.take();
        let (ws_tx, ws_rx) = mpsc::channel::<String>();
        let (err_tx, err_rx) = mpsc::channel::<String>();
        if let Some(stderr) = stderr {
            thread::spawn(move || {
                let mut reader = BufReader::new(stderr);
                let mut line = String::new();
                let mut tail = Vec::new();
                loop {
                    line.clear();
                    match reader.read_line(&mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            let trimmed = line.trim();
                            if let Some(url) = parse_devtools_listening_line(trimmed) {
                                let _ = ws_tx.send(url);
                            }
                            if !trimmed.is_empty() {
                                if tail.len() >= 12 {
                                    tail.remove(0);
                                }
                                tail.push(trimmed.to_string());
                            }
                        }
                    }
                }
                let _ = err_tx.send(tail.join("\n"));
            });
        }

        let startup_res = wait_for_devtools_port(
            &mut child,
            &user_data_dir,
            &ws_rx,
            &err_rx,
            config.startup_timeout,
        )
        .and_then(|port| resolve_page_ws_url(port, config.startup_timeout).map(|url| (port, url)));

        let (devtools_port, page_ws_url) = match startup_res {
            Ok(pair) => pair,
            Err(err) => {
                terminate_process_group(&mut child, pgid);
                if ephemeral_profile {
                    let _ = fs::remove_dir_all(&user_data_dir);
                }
                return Err(err);
            }
        };

        Ok(Self {
            child: Some(child),
            pgid,
            user_data_dir,
            ephemeral_profile,
            profile_lock,
            devtools_port,
            page_ws_url,
            closed: false,
        })
    }

    /// Returns the loopback Chrome DevTools HTTP debugging port.
    pub fn devtools_port(&self) -> u16 {
        self.devtools_port
    }

    /// Returns the loopback CDP WebSocket URL for the initial page target.
    pub fn page_ws_url(&self) -> &str {
        &self.page_ws_url
    }

    /// Returns the path to the isolated `--user-data-dir`.
    pub fn user_data_dir(&self) -> &Path {
        &self.user_data_dir
    }

    /// Terminates the Chrome process group and deletes its profile directory if ephemeral.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(mut child) = self.child.take() {
            terminate_process_group(&mut child, self.pgid);
        }
        if self.ephemeral_profile {
            let _ = fs::remove_dir_all(&self.user_data_dir);
        }
        self.profile_lock.take();
    }
}

impl Drop for LaunchedBrowser {
    fn drop(&mut self) {
        self.close();
    }
}

/// Extracts `ws://127.0.0.1:<port>/...` from Chrome's stderr `DevTools listening on ...` line.
pub fn parse_devtools_listening_line(line: &str) -> Option<String> {
    let idx = line.find("DevTools listening on ")?;
    let rest = line[idx + "DevTools listening on ".len()..].trim();
    let url = rest.split_whitespace().next()?;
    if url.starts_with("ws://") {
        Some(url.to_string())
    } else {
        None
    }
}

fn system_time_nanos(now: SystemTime) -> Result<u128, String> {
    now.duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))
}

fn persistent_profile_dir() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty()) {
        return Some(PathBuf::from(xdg).join("blyte").join("browser-profile"));
    }
    std::env::var_os("HOME")
        .filter(|v| !v.is_empty())
        .map(|home| {
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("blyte")
                .join("browser-profile")
        })
}

fn acquire_browser_profile_dir() -> Result<(PathBuf, bool, Option<ProfileLock>), String> {
    if let Some(dir) = persistent_profile_dir() {
        return acquire_profile_dir_at(&dir);
    }
    let temp = create_isolated_profile_dir()?;
    Ok((temp, true, None))
}

fn acquire_profile_dir_at(dir: &Path) -> Result<(PathBuf, bool, Option<ProfileLock>), String> {
    if let Some(parent) = dir.parent() {
        fs::create_dir_all(parent).map_err(|e| {
            format!(
                "failed to create browser state directory {}: {e}",
                parent.display()
            )
        })?;
    }
    fs::create_dir_all(dir).map_err(|e| {
        format!(
            "failed to create persistent browser profile dir {}: {e}",
            dir.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(0o700));
    }

    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;

        let lock_path = dir.with_extension("lock");
        let file = fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| {
                format!(
                    "failed to open browser profile lock {}: {e}",
                    lock_path.display()
                )
            })?;
        let ret = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if ret == 0 {
            let _ = fs::remove_file(dir.join("DevToolsActivePort"));
            return Ok((dir.to_path_buf(), false, Some(ProfileLock { file })));
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::EWOULDBLOCK) || err.raw_os_error() == Some(libc::EAGAIN)
        {
            let temp = create_isolated_profile_dir()?;
            return Ok((temp, true, None));
        }
        Err(format!(
            "failed to lock browser profile {}: {err}",
            lock_path.display()
        ))
    }

    #[cfg(not(unix))]
    {
        let _ = fs::remove_file(dir.join("DevToolsActivePort"));
        Ok((dir.to_path_buf(), false, None))
    }
}

fn create_isolated_profile_dir() -> Result<PathBuf, String> {
    let nanos = system_time_nanos(SystemTime::now())?;
    let seq = PROFILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "blyte-browser-profile-{}-{}-{}",
        std::process::id(),
        nanos,
        seq
    ));
    fs::create_dir_all(&dir).map_err(|e| {
        format!(
            "failed to create isolated browser profile dir {}: {e}",
            dir.display()
        )
    })?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&dir, fs::Permissions::from_mode(0o700));
    }
    Ok(dir)
}

fn wait_for_devtools_port(
    child: &mut Child,
    user_data_dir: &Path,
    ws_rx: &mpsc::Receiver<String>,
    err_rx: &mpsc::Receiver<String>,
    timeout: Duration,
) -> Result<u16, String> {
    let deadline = Instant::now() + timeout;
    let active_port_file = user_data_dir.join("DevToolsActivePort");

    while Instant::now() < deadline {
        if let Ok(ws_url) = ws_rx.try_recv() {
            if let Some(port) = extract_port_from_ws_url(&ws_url) {
                return Ok(port);
            }
        }
        if let Ok(contents) = fs::read_to_string(&active_port_file) {
            if let Some(first_line) = contents.lines().next() {
                if let Ok(port) = first_line.trim().parse::<u16>() {
                    if port > 0 {
                        return Ok(port);
                    }
                }
            }
        }
        if let Ok(Some(status)) = child.try_wait() {
            let detail = match err_rx.recv_timeout(Duration::from_millis(100)) {
                Ok(stderr_tail) if !stderr_tail.is_empty() => format!(": {stderr_tail}"),
                Ok(_) => String::new(),
                Err(e) => format!("; failed to read browser stderr tail: {e}"),
            };
            return Err(format!(
                "browser exited before DevTools became ready ({status}){detail}"
            ));
        }
        thread::sleep(Duration::from_millis(25));
    }

    Err(format!(
        "timed out after {}ms waiting for Chrome DevTools debugging port",
        timeout.as_millis()
    ))
}

pub(crate) fn extract_port_from_ws_url(ws_url: &str) -> Option<u16> {
    let rest = ws_url.strip_prefix("ws://")?;
    let authority = rest.split(['/', '?']).next()?;
    let port_str = authority.rsplit_once(':')?.1;
    let port = port_str.parse::<u16>().ok()?;
    (port > 0).then_some(port)
}

/// Queries the DevTools loopback HTTP `/json/list` endpoint and returns all open `page` targets.
pub fn list_page_targets(port: u16, timeout: Duration) -> Result<Vec<PageTarget>, String> {
    let payload = loopback_http_json(port, "GET", "/json/list", timeout)?;
    parse_page_targets(payload)
}

fn parse_page_targets(payload: Value) -> Result<Vec<PageTarget>, String> {
    let Value::Array(targets) = payload else {
        return Err("unexpected /json/list payload from Chrome DevTools".to_string());
    };
    let mut pages = Vec::new();
    for target in targets {
        if target.get("type").and_then(|v| v.as_str()) != Some("page") {
            continue;
        }
        let id = target
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                "Chrome DevTools /json/list page target is missing non-empty string `id`"
                    .to_string()
            })?
            .to_string();
        let title = target
            .get("title")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!("Chrome DevTools /json/list page target `{id}` is missing string `title`")
            })?
            .to_string();
        let url = target
            .get("url")
            .and_then(|v| v.as_str())
            .ok_or_else(|| {
                format!("Chrome DevTools /json/list page target `{id}` is missing string `url`")
            })?
            .to_string();
        let ws_url = target
            .get("webSocketDebuggerUrl")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        pages.push(PageTarget {
            id,
            title,
            url,
            ws_url,
        });
    }
    Ok(pages)
}

fn resolve_page_ws_url(port: u16, timeout: Duration) -> Result<String, String> {
    let deadline = Instant::now() + timeout;
    let mut last_err = String::new();

    while Instant::now() < deadline {
        match loopback_http_json(port, "GET", "/json/list", Duration::from_secs(2)) {
            Ok(Value::Array(targets)) => {
                for target in &targets {
                    let is_page = target.get("type").and_then(|v| v.as_str()) == Some("page");
                    if is_page {
                        if let Some(ws_url) =
                            target.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                        {
                            return Ok(ws_url.to_string());
                        }
                    }
                }
                if let Ok(created) =
                    loopback_http_json(port, "PUT", "/json/new?about:blank", Duration::from_secs(2))
                {
                    if let Some(ws_url) =
                        created.get("webSocketDebuggerUrl").and_then(|v| v.as_str())
                    {
                        return Ok(ws_url.to_string());
                    }
                }
            }
            Ok(_) => {
                last_err = "unexpected /json/list payload from Chrome DevTools".to_string();
            }
            Err(e) => {
                last_err = e;
            }
        }
        thread::sleep(Duration::from_millis(50));
    }

    Err(format!(
        "failed to discover page WebSocket target on 127.0.0.1:{port}: {last_err}"
    ))
}

pub(crate) fn loopback_http_json(
    port: u16,
    method: &str,
    path: &str,
    timeout: Duration,
) -> Result<Value, String> {
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("failed to connect to DevTools HTTP endpoint {addr}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));

    let req =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed to write DevTools HTTP request: {e}"))?;

    const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let mut expected_total_len: Option<usize> = None;
    let mut is_chunked = false;
    let mut header_end_pos: Option<usize> = None;

    loop {
        if raw.len() >= MAX_RESPONSE_BYTES {
            break;
        }
        let max_read = (MAX_RESPONSE_BYTES - raw.len()).min(buf.len());
        match stream.read(&mut buf[..max_read]) {
            Ok(0) => break,
            Ok(n) => {
                raw.extend_from_slice(&buf[..n]);
                if header_end_pos.is_none() {
                    if let Some(end) = find_header_end(&raw) {
                        header_end_pos = Some(end);
                        let headers = std::str::from_utf8(&raw[..end]).map_err(|e| {
                            format!("DevTools HTTP {path} headers are not valid UTF-8: {e}")
                        })?;
                        for line in headers.lines().skip(1) {
                            if let Some((name, value)) = line.split_once(':') {
                                if name.trim().eq_ignore_ascii_case("content-length") {
                                    if let Ok(len) = value.trim().parse::<usize>() {
                                        expected_total_len =
                                            Some(end.saturating_add(4).saturating_add(len));
                                    }
                                } else if name.trim().eq_ignore_ascii_case("transfer-encoding")
                                    && value.to_ascii_lowercase().contains("chunked")
                                {
                                    is_chunked = true;
                                }
                            }
                        }
                    }
                }
                if let Some(total) = expected_total_len {
                    if raw.len() >= total {
                        raw.truncate(total);
                        break;
                    }
                } else if is_chunked {
                    if let Some(end) = header_end_pos {
                        let body = &raw[end + 4..];
                        if body == b"0\r\n\r\n" || body.ends_with(b"\r\n0\r\n\r\n") {
                            break;
                        }
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                return Err(format!("failed to read DevTools HTTP response: {e}"));
            }
        }
    }

    parse_http_json_response(&raw, path)
}

fn find_header_end(bytes: &[u8]) -> Option<usize> {
    bytes.windows(4).position(|w| w == b"\r\n\r\n")
}

fn find_crlf(bytes: &[u8]) -> Option<usize> {
    bytes.windows(2).position(|w| w == b"\r\n")
}

fn parse_http_json_response(raw: &[u8], path: &str) -> Result<Value, String> {
    let Some(header_end) = find_header_end(raw) else {
        return Err("malformed HTTP response from Chrome DevTools".to_string());
    };
    let headers = std::str::from_utf8(&raw[..header_end])
        .map_err(|e| format!("DevTools HTTP {path} headers are not valid UTF-8: {e}"))?;
    let body = &raw[header_end + 4..];

    let status_line = headers
        .lines()
        .next()
        .filter(|line| !line.trim().is_empty())
        .ok_or_else(|| format!("DevTools HTTP {path} response is missing HTTP status line"))?;
    let status_code = status_line.split_whitespace().nth(1).ok_or_else(|| {
        format!("DevTools HTTP {path} response status line is missing status code: `{status_line}`")
    })?;
    if !status_code.starts_with('2') {
        return Err(format!("DevTools HTTP {path} returned {status_line}"));
    }
    let decoded_body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked_body(body)?
    } else {
        body.to_vec()
    };
    let decoded_str = String::from_utf8(decoded_body)
        .map_err(|e| format!("DevTools HTTP {path} response body is not valid UTF-8: {e}"))?;
    serde_json::from_str(&decoded_str)
        .map_err(|e| format!("invalid JSON from DevTools {path}: {e}"))
}

fn decode_chunked_body(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut rest = raw;
    loop {
        let Some(crlf_idx) = find_crlf(rest) else {
            return Err(
                "chunked response from DevTools is missing chunk size terminator `\\r\\n`"
                    .to_string(),
            );
        };
        let size_line = std::str::from_utf8(&rest[..crlf_idx])
            .map_err(|e| format!("invalid UTF-8 in DevTools chunk size line: {e}"))?;
        let size_hex = size_line
            .split(';')
            .next()
            .ok_or_else(|| "chunked response from DevTools is missing chunk size".to_string())?
            .trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunked size `{size_hex}` from DevTools"))?;
        let after_size = &rest[crlf_idx + 2..];
        if size == 0 {
            break;
        }
        if after_size.len() < size {
            return Err("truncated chunked response from DevTools".to_string());
        }
        out.extend_from_slice(&after_size[..size]);
        rest = after_size[size..].strip_prefix(b"\r\n").ok_or_else(|| {
            "chunked response from DevTools is missing trailing `\\r\\n` after chunk data"
                .to_string()
        })?;
    }
    Ok(out)
}

fn terminate_process_group(child: &mut Child, pgid: Option<u32>) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }

    #[cfg(unix)]
    if let Some(pid) = pgid.filter(|&p| p > 0 && p <= i32::MAX as u32) {
        // SAFETY: `pid` is the positive process-group leader from `process_group(0)`, so `-pid` signals only this browser group.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGTERM);
        }
    }

    #[cfg(not(unix))]
    {
        let _ = pgid;
        let _ = child.kill();
    }

    let deadline = Instant::now() + SHUTDOWN_GRACE;
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        thread::sleep(SHUTDOWN_POLL);
    }

    #[cfg(unix)]
    if let Some(pid) = pgid.filter(|&p| p > 0 && p <= i32::MAX as u32) {
        // SAFETY: `pid` is the positive process-group leader from `process_group(0)`, so `-pid` force-kills only this browser group.
        unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn find_in_path(name: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(name);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn system_time_nanos_errors_before_unix_epoch() {
        let before_epoch = UNIX_EPOCH - Duration::from_secs(1);
        let err = system_time_nanos(before_epoch).expect_err("clock before UNIX_EPOCH must fail");
        assert!(err.contains("UNIX_EPOCH"), "err={err}");
    }

    #[cfg(unix)]
    #[test]
    fn persistent_profile_clears_stale_port_and_falls_back_when_locked() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let profile = tmp.path().join("browser-profile");
        fs::create_dir_all(&profile).expect("mkdir");
        fs::write(
            profile.join("DevToolsActivePort"),
            "9999\n/devtools/browser/old\n",
        )
        .expect("write stale port");

        let (dir1, eph1, lock1) = acquire_profile_dir_at(&profile).expect("first acquire");
        assert_eq!(dir1, profile);
        assert!(!eph1);
        assert!(lock1.is_some());
        assert!(!profile.join("DevToolsActivePort").exists());

        let (dir2, eph2, lock2) =
            acquire_profile_dir_at(&profile).expect("second acquire falls back");
        assert_ne!(dir2, profile);
        assert!(eph2);
        assert!(lock2.is_none());
        let _ = fs::remove_dir_all(&dir2);

        drop(lock1);
        let (dir3, eph3, lock3) =
            acquire_profile_dir_at(&profile).expect("re-acquire after release");
        assert_eq!(dir3, profile);
        assert!(!eph3);
        assert!(lock3.is_some());
    }

    #[test]
    fn loopback_http_json_returns_promptly_on_keepalive_content_length() {
        let listener = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).expect("bind");
        let port = listener.local_addr().expect("local_addr").port();
        let (done_tx, done_rx) = mpsc::channel::<()>();
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().expect("accept");
            let mut req_buf = [0u8; 512];
            let _ = stream.read(&mut req_buf);
            let body =
                r#"[{"type":"page","webSocketDebuggerUrl":"ws://127.0.0.1:9222/devtools/page/1"}]"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            stream.write_all(resp.as_bytes()).expect("write response");
            stream.flush().expect("flush");
            let _ = done_rx.recv_timeout(Duration::from_secs(5));
        });

        let started = Instant::now();
        let val = loopback_http_json(port, "GET", "/json/list", Duration::from_secs(2))
            .expect("must parse keep-alive response without waiting for EOF");
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "must return immediately once Content-Length arrives, took {:?}",
            started.elapsed()
        );
        assert_eq!(
            val[0]["webSocketDebuggerUrl"].as_str(),
            Some("ws://127.0.0.1:9222/devtools/page/1")
        );
        let _ = done_tx.send(());
        server.join().expect("server join");
    }

    #[cfg(unix)]
    #[test]
    fn wait_for_devtools_port_reports_stderr_channel_failure_on_early_exit() {
        let dir = tempfile::tempdir().expect("tempdir");

        let mut child_disc = Command::new("sh")
            .args(["-c", "exit 1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived process");
        let (_ws_tx, ws_rx) = mpsc::channel::<String>();
        let (err_tx, err_rx) = mpsc::channel::<String>();
        drop(err_tx);
        let err = wait_for_devtools_port(
            &mut child_disc,
            dir.path(),
            &ws_rx,
            &err_rx,
            Duration::from_secs(2),
        )
        .expect_err("early exit must error");
        assert!(err.contains("stderr tail"), "err={err}");

        let mut child_timeout = Command::new("sh")
            .args(["-c", "exit 1"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn short-lived process");
        let (_ws_tx2, ws_rx2) = mpsc::channel::<String>();
        let (_held_err_tx, err_rx2) = mpsc::channel::<String>();
        let err_timeout = wait_for_devtools_port(
            &mut child_timeout,
            dir.path(),
            &ws_rx2,
            &err_rx2,
            Duration::from_secs(2),
        )
        .expect_err("early exit with stderr timeout must error");
        assert!(err_timeout.contains("stderr tail"), "err={err_timeout}");
        assert!(err_timeout.contains("timed out"), "err={err_timeout}");
    }

    #[test]
    fn parse_http_json_response_errors_when_status_line_or_code_missing() {
        let err_no_status = parse_http_json_response(b"\r\n\r\n{}", "/json/list")
            .expect_err("missing status line must fail");
        assert!(err_no_status.contains("status line"), "err={err_no_status}");

        let err_no_code = parse_http_json_response(b"HTTP/1.1\r\n\r\n{}", "/json/list")
            .expect_err("missing status code must fail");
        assert!(err_no_code.contains("status code"), "err={err_no_code}");
    }

    #[test]
    fn decode_chunked_body_handles_multibyte_utf8_split_across_chunks() {
        let json_payload = r#"[{"type":"page","title":"🚀 日本語"}]"#;
        let bytes = json_payload.as_bytes();
        let emoji_start = json_payload.find('🚀').expect("emoji offset");
        let split_point = emoji_start + 2;
        assert!(
            !json_payload.is_char_boundary(split_point),
            "split point must lie inside a multi-byte UTF-8 sequence"
        );

        let part1 = &bytes[..split_point];
        let part2 = &bytes[split_point..];

        let mut raw_http = Vec::new();
        raw_http.extend_from_slice(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nContent-Type: application/json\r\n\r\n",
        );
        raw_http.extend_from_slice(format!("{:x}\r\n", part1.len()).as_bytes());
        raw_http.extend_from_slice(part1);
        raw_http.extend_from_slice(b"\r\n");
        raw_http.extend_from_slice(format!("{:x}\r\n", part2.len()).as_bytes());
        raw_http.extend_from_slice(part2);
        raw_http.extend_from_slice(b"\r\n0\r\n\r\n");

        let parsed =
            parse_http_json_response(&raw_http, "/json/list").expect("split UTF-8 chunks decode");
        assert_eq!(parsed[0]["title"].as_str(), Some("🚀 日本語"));
    }

    #[test]
    fn decode_chunked_body_errors_when_trailing_crlf_missing() {
        let err_eof =
            decode_chunked_body(b"5\r\nhello").expect_err("missing trailing CRLF at EOF must fail");
        assert!(err_eof.contains("trailing"), "err={err_eof}");

        let err_bad = decode_chunked_body(b"5\r\nhelloXX0\r\n\r\n")
            .expect_err("invalid chunk terminator must fail");
        assert!(err_bad.contains("trailing"), "err={err_bad}");
    }

    #[test]
    fn parse_page_targets_errors_when_id_title_or_url_missing() {
        let missing_id = parse_page_targets(serde_json::json!([
            { "type": "page", "title": "App", "url": "http://localhost:3000" }
        ]))
        .expect_err("missing id must fail");
        assert!(missing_id.contains("id"), "err={missing_id}");

        let empty_id = parse_page_targets(serde_json::json!([
            { "id": "", "type": "page", "title": "App", "url": "http://localhost:3000" }
        ]))
        .expect_err("empty id must fail");
        assert!(empty_id.contains("id"), "err={empty_id}");

        let missing_title = parse_page_targets(serde_json::json!([
            { "id": "tab-1", "type": "page", "url": "http://localhost:3000" }
        ]))
        .expect_err("missing title must fail");
        assert!(missing_title.contains("title"), "err={missing_title}");

        let missing_url = parse_page_targets(serde_json::json!([
            { "id": "tab-1", "type": "page", "title": "App" }
        ]))
        .expect_err("missing url must fail");
        assert!(missing_url.contains("url"), "err={missing_url}");

        let explicit_empty_title = parse_page_targets(serde_json::json!([
            { "id": "tab-1", "type": "page", "title": "", "url": "about:blank" }
        ]))
        .expect("explicit empty title should succeed");
        assert_eq!(explicit_empty_title.len(), 1);
        assert_eq!(explicit_empty_title[0].title, "");
    }
}
