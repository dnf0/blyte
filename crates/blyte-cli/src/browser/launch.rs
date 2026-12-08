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
}

impl Default for LaunchConfig {
    fn default() -> Self {
        Self {
            visible: false,
            binary: None,
            startup_timeout: DEFAULT_LAUNCH_TIMEOUT,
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

/// A managed Chrome/Chromium child process with an isolated temporary user profile.
pub struct LaunchedBrowser {
    child: Option<Child>,
    pgid: Option<u32>,
    user_data_dir: PathBuf,
    page_ws_url: String,
    closed: bool,
}

impl LaunchedBrowser {
    /// Launches Chrome/Chromium lazily in an isolated temp profile and resolves the page CDP WebSocket URL.
    pub fn launch(config: &LaunchConfig) -> Result<Self, String> {
        let binary = match &config.binary {
            Some(path) => path.clone(),
            None => discover_browser_binary()?,
        };
        let user_data_dir = create_isolated_profile_dir()?;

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
                let _ = fs::remove_dir_all(&user_data_dir);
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
        .and_then(|port| resolve_page_ws_url(port, config.startup_timeout));

        let page_ws_url = match startup_res {
            Ok(url) => url,
            Err(err) => {
                terminate_process_group(&mut child, pgid);
                let _ = fs::remove_dir_all(&user_data_dir);
                return Err(err);
            }
        };

        Ok(Self {
            child: Some(child),
            pgid,
            user_data_dir,
            page_ws_url,
            closed: false,
        })
    }

    /// Returns the loopback CDP WebSocket URL for the initial page target.
    pub fn page_ws_url(&self) -> &str {
        &self.page_ws_url
    }

    /// Returns the path to the isolated temporary `--user-data-dir`.
    pub fn user_data_dir(&self) -> &Path {
        &self.user_data_dir
    }

    /// Terminates the Chrome process group and deletes its temporary profile directory.
    pub fn close(&mut self) {
        if self.closed {
            return;
        }
        self.closed = true;
        if let Some(mut child) = self.child.take() {
            terminate_process_group(&mut child, self.pgid);
        }
        let _ = fs::remove_dir_all(&self.user_data_dir);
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

fn create_isolated_profile_dir() -> Result<PathBuf, String> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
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
            let stderr_tail = err_rx
                .recv_timeout(Duration::from_millis(100))
                .unwrap_or_default();
            let detail = if stderr_tail.is_empty() {
                String::new()
            } else {
                format!(": {stderr_tail}")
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

fn extract_port_from_ws_url(ws_url: &str) -> Option<u16> {
    let rest = ws_url.strip_prefix("ws://")?;
    let authority = rest.split(['/', '?']).next()?;
    let port_str = authority.rsplit_once(':')?.1;
    let port = port_str.parse::<u16>().ok()?;
    (port > 0).then_some(port)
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

fn loopback_http_json(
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

    let mut raw = Vec::new();
    stream
        .take(2 * 1024 * 1024)
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read DevTools HTTP response: {e}"))?;

    let raw_str = String::from_utf8_lossy(&raw);
    let Some((headers, body)) = raw_str.split_once("\r\n\r\n") else {
        return Err("malformed HTTP response from Chrome DevTools".to_string());
    };
    let status_line = headers.lines().next().unwrap_or("");
    let status_code = status_line.split_whitespace().nth(1).unwrap_or("");
    if !status_code.starts_with('2') {
        return Err(format!("DevTools HTTP {path} returned {status_line}"));
    }
    let decoded_body = if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        decode_chunked_body(body)?
    } else {
        body.to_string()
    };
    serde_json::from_str(&decoded_body)
        .map_err(|e| format!("invalid JSON from DevTools {path}: {e}"))
}

fn decode_chunked_body(raw: &str) -> Result<String, String> {
    let mut out = String::new();
    let mut rest = raw;
    while let Some((size_line, after_size)) = rest.split_once("\r\n") {
        let size_hex = size_line.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_hex, 16)
            .map_err(|_| format!("invalid chunked size `{size_hex}` from DevTools"))?;
        if size == 0 {
            break;
        }
        if after_size.len() < size {
            return Err("truncated chunked response from DevTools".to_string());
        }
        out.push_str(&after_size[..size]);
        rest = after_size[size..].strip_prefix("\r\n").unwrap_or("");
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
