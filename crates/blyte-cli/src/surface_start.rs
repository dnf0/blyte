use std::ffi::{OsStr, OsString};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
#[cfg(unix)]
use std::os::unix::process::CommandExt;

const START_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_INTERVAL: Duration = Duration::from_millis(25);
const TAIL_LINES: usize = 20;

pub const STRIPPED_ENV_VARS: &[&str] = &[
    "BLYTE_SESSION",
    crate::usage_log::SURFACE_ID_ENV,
    crate::usage_log::SURFACE_NAME_ENV,
    "BLYTE_DISPATCH_ID",
    "BLYTE_DISPATCH_PARENT",
    "BLYTE_MODEL_SHELL",
    "__BLYTE_IN_GATE",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StartedSurface {
    pub name: String,
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetachedSurface {
    pub id: String,
    pub name: String,
    pub port: u16,
    pub token: String,
    pub pid: u32,
    pub log_path: PathBuf,
}

pub fn surface_log_path_for_id(state_dir: &Path, id: &str) -> PathBuf {
    state_dir.join("surface").join(format!("{id}.log"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    BadRequest(String),
    FolderNotFound(PathBuf),
    Internal(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedStartLine {
    name: String,
    port: u16,
    token: String,
}

pub fn expand_start_folder_with_home(raw: &str, home: Option<&OsStr>) -> Result<PathBuf, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("folder must not be empty".to_string());
    }
    if trimmed.contains('\0') {
        return Err("folder path must not contain NUL bytes".to_string());
    }

    let path = if trimmed == "~" {
        let home_dir = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            format!("cannot expand folder {trimmed}: HOME is not set or is empty")
        })?;
        PathBuf::from(home_dir)
    } else if let Some(rest) = trimmed.strip_prefix("~/") {
        let home_dir = home.filter(|v| !v.is_empty()).ok_or_else(|| {
            format!("cannot expand folder {trimmed}: HOME is not set or is empty")
        })?;
        PathBuf::from(home_dir).join(rest.trim_start_matches('/'))
    } else {
        PathBuf::from(trimmed)
    };

    if !path.is_absolute() {
        return Err(format!(
            "folder {} must be an absolute path",
            path.display()
        ));
    }

    Ok(path)
}

fn normalize_path_for_safety(path: &Path) -> PathBuf {
    let mut resolved = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Prefix(p) => resolved.push(p.as_os_str()),
            Component::RootDir => resolved.push(comp.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                if let Ok(canon) = resolved.canonicalize() {
                    resolved = canon;
                }
                resolved.pop();
            }
            Component::Normal(part) => {
                resolved.push(part);
                if let Ok(canon) = resolved.canonicalize() {
                    resolved = canon;
                }
            }
        }
    }
    resolved
}

fn check_ancestors_not_files(path: &Path) -> Result<(), StartError> {
    if fs::symlink_metadata(path).is_ok() {
        return Err(StartError::BadRequest(format!(
            "path is not a directory: {}",
            path.display()
        )));
    }
    for ancestor in path.ancestors().skip(1) {
        match fs::metadata(ancestor) {
            Ok(meta) => {
                if !meta.is_dir() {
                    return Err(StartError::BadRequest(format!(
                        "path is not a directory: {}",
                        ancestor.display()
                    )));
                }
                break;
            }
            Err(e) if e.kind() == ErrorKind::NotFound => {
                if fs::symlink_metadata(ancestor).is_ok() {
                    return Err(StartError::BadRequest(format!(
                        "path is not a directory: {}",
                        ancestor.display()
                    )));
                }
            }
            Err(e) if e.kind() == ErrorKind::NotADirectory => {
                return Err(StartError::BadRequest(format!(
                    "path is not a directory: {}",
                    path.display()
                )));
            }
            Err(e) => {
                return Err(StartError::BadRequest(format!(
                    "cannot inspect folder {}: {e}",
                    ancestor.display()
                )));
            }
        }
    }
    Ok(())
}

fn check_safe_to_create_folder(
    path: &Path,
    normalized: &Path,
    home: Option<&OsStr>,
    state_dir: Option<&Path>,
) -> Result<(), String> {
    let state_canon = state_dir.map(normalize_path_for_safety);
    if let Some(home_os) = home.filter(|v| !v.is_empty()) {
        let home_canon = normalize_path_for_safety(Path::new(home_os));
        if let Some(reason) = blyte_agent::write_guard::protected_write(
            normalized,
            &home_canon,
            state_canon.as_deref(),
        ) {
            return Err(format!(
                "refusing to create protected folder {} ({reason})",
                path.display()
            ));
        }
    } else if let Some(ref sd) = state_canon {
        if !sd.as_os_str().is_empty() && normalized.starts_with(sd) {
            return Err(format!(
                "refusing to create protected folder {} (blyte's own files)",
                path.display()
            ));
        }
    }
    Ok(())
}

pub fn prepare_start_folder_with_home(
    raw: &str,
    home: Option<&OsStr>,
    state_dir: Option<&Path>,
    create_if_missing: bool,
) -> Result<PathBuf, StartError> {
    let path = expand_start_folder_with_home(raw, home).map_err(StartError::BadRequest)?;

    match fs::metadata(&path) {
        Ok(meta) => {
            if !meta.is_dir() {
                return Err(StartError::BadRequest(format!(
                    "path is not a directory: {}",
                    path.display()
                )));
            }
            return Ok(path);
        }
        Err(e) if e.kind() == ErrorKind::NotADirectory => {
            return Err(StartError::BadRequest(format!(
                "path is not a directory: {}",
                path.display()
            )));
        }
        Err(e) if e.kind() == ErrorKind::NotFound => {
            check_ancestors_not_files(&path)?;
        }
        Err(e) => {
            return Err(StartError::BadRequest(format!(
                "cannot inspect folder {}: {e}",
                path.display()
            )));
        }
    }

    if !create_if_missing {
        return Err(StartError::FolderNotFound(path));
    }

    let normalized = normalize_path_for_safety(&path);
    check_safe_to_create_folder(&path, &normalized, home, state_dir)
        .map_err(StartError::BadRequest)?;

    if let Err(e) = fs::create_dir_all(&normalized) {
        let msg = format!("failed to create folder {}: {e}", path.display());
        return match e.kind() {
            ErrorKind::PermissionDenied
            | ErrorKind::InvalidInput
            | ErrorKind::NotADirectory
            | ErrorKind::AlreadyExists => Err(StartError::BadRequest(msg)),
            _ => Err(StartError::Internal(msg)),
        };
    }

    Ok(normalized)
}

pub fn resolve_start_folder(raw: &str) -> Result<PathBuf, String> {
    let home = std::env::var_os("HOME");
    resolve_start_folder_with_home(raw, home.as_deref())
}

pub fn resolve_start_folder_with_home(raw: &str, home: Option<&OsStr>) -> Result<PathBuf, String> {
    prepare_start_folder_with_home(raw, home, None, false).map_err(|err| match err {
        StartError::BadRequest(msg) | StartError::Internal(msg) => msg,
        StartError::FolderNotFound(path) => format!("folder does not exist: {}", path.display()),
    })
}

fn random_hex_16() -> Result<String, String> {
    let mut bytes = [0u8; 8];
    let mut file =
        fs::File::open("/dev/urandom").map_err(|e| format!("failed to open /dev/urandom: {e}"))?;
    file.read_exact(&mut bytes)
        .map_err(|e| format!("failed to read /dev/urandom: {e}"))?;
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(16);
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    Ok(out)
}

fn ensure_private_dir(dir: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))
            .map_err(|e| format!("failed to set permissions on {}: {e}", dir.display()))?;
    }
    #[cfg(not(unix))]
    {
        fs::create_dir_all(dir).map_err(|e| format!("failed to create {}: {e}", dir.display()))?;
    }
    Ok(())
}

fn create_private_log_file_in(dir: &Path, prefix: &str) -> Result<(PathBuf, fs::File), String> {
    ensure_private_dir(dir)?;

    for _ in 0..16 {
        let name = format!("{prefix}{}.log", random_hex_16()?);
        let path = dir.join(name);
        let mut opts = OpenOptions::new();
        opts.create_new(true).read(true).write(true);
        #[cfg(unix)]
        opts.mode(0o600);
        match opts.open(&path) {
            Ok(file) => {
                #[cfg(unix)]
                {
                    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).map_err(|e| {
                        let _ = fs::remove_file(&path);
                        format!("failed to set permissions on {}: {e}", path.display())
                    })?;
                }
                return Ok((path, file));
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(format!("failed to create log file {}: {e}", path.display()));
            }
        }
    }

    Err(format!(
        "failed to create a unique log file in {}",
        dir.display()
    ))
}

fn create_log_file(state_dir: &Path) -> Result<(PathBuf, fs::File), String> {
    create_private_log_file_in(&state_dir.join("surface-starts"), "")
}

pub fn fetch_health_surface_id(port: u16) -> Result<String, String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let timeout = Duration::from_secs(5);
    let mut stream = TcpStream::connect_timeout(&addr, timeout)
        .map_err(|e| format!("failed to connect to surface health endpoint on port {port}: {e}"))?;
    let _ = stream.set_read_timeout(Some(timeout));
    let _ = stream.set_write_timeout(Some(timeout));
    let req =
        format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("failed to write health request on port {port}: {e}"))?;
    let mut raw = Vec::new();
    stream
        .read_to_end(&mut raw)
        .map_err(|e| format!("failed to read health response on port {port}: {e}"))?;
    let text = String::from_utf8_lossy(&raw);
    let (_, body) = text
        .split_once("\r\n\r\n")
        .ok_or_else(|| format!("malformed health response from port {port}"))?;
    let parsed: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("invalid health JSON from port {port}: {e}"))?;
    let id = parsed
        .get("surface_id")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("health response from port {port} is missing surface_id"))?;
    Ok(id.to_string())
}

fn parse_start_line(line: &str) -> Option<ParsedStartLine> {
    let trimmed = line.trim_end_matches('\r');
    let rest = trimmed.strip_prefix("blyte: surface ")?;
    let (name, url) = rest.rsplit_once(" at ")?;
    if name.is_empty() {
        return None;
    }
    let after_host = url.strip_prefix("http://127.0.0.1:")?;
    let (port_str, token) = after_host.split_once("/#token=")?;
    let port: u16 = port_str.parse().ok()?;
    if port == 0 {
        return None;
    }
    let token = token.trim();
    if token.is_empty() {
        return None;
    }
    Some(ParsedStartLine {
        name: name.to_string(),
        port,
        token: token.to_string(),
    })
}

fn find_start_line_in_complete_lines(text: &str) -> Option<ParsedStartLine> {
    let mut rest = text;
    while let Some((line, after)) = rest.split_once('\n') {
        if let Some(parsed) = parse_start_line(line) {
            return Some(parsed);
        }
        rest = after;
    }
    None
}

fn redact_tokens(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(idx) = rest.find("#token=") {
        out.push_str(&rest[..idx]);
        out.push_str("#token=<redacted>");
        let after = &rest[idx + "#token=".len()..];
        let end = after
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ']'))
            .unwrap_or(after.len());
        rest = &after[end..];
    }
    out.push_str(rest);
    out
}

fn last_lines_redacted(text: &str, max_lines: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    let joined = lines[start..].join("\n");
    redact_tokens(&joined)
}

pub fn start_surface_in(raw_folder: &str, state_dir: &Path) -> Result<StartedSurface, StartError> {
    start_surface_in_with_options(raw_folder, state_dir, false)
}

pub fn start_surface_in_with_options(
    raw_folder: &str,
    state_dir: &Path,
    create_if_missing: bool,
) -> Result<StartedSurface, StartError> {
    let home = std::env::var_os("HOME");
    let folder = prepare_start_folder_with_home(
        raw_folder,
        home.as_deref(),
        Some(state_dir),
        create_if_missing,
    )?;
    let exe = std::env::current_exe()
        .map_err(|e| StartError::Internal(format!("failed to locate blyte executable: {e}")))?;
    start_surface_with_exe(
        &folder,
        state_dir,
        &exe,
        &["--foreground", "--no-open"],
        START_TIMEOUT,
    )
}

fn promote_start_log(
    state_dir: &Path,
    staging_path: &Path,
    surface_id: &str,
) -> Result<PathBuf, String> {
    let dest = surface_log_path_for_id(state_dir, surface_id);
    if let Some(parent) = dest.parent() {
        ensure_private_dir(parent)?;
    }
    fs::rename(staging_path, &dest).map_err(|e| {
        format!(
            "failed to move surface log from {} to {}: {e}",
            staging_path.display(),
            dest.display()
        )
    })?;
    Ok(dest)
}

pub fn launch_detached_surface(
    folder: &Path,
    state_dir: &Path,
    args: &[OsString],
) -> Result<DetachedSurface, String> {
    let exe =
        std::env::current_exe().map_err(|e| format!("failed to locate blyte executable: {e}"))?;
    launch_detached_surface_with_exe(folder, state_dir, &exe, args, START_TIMEOUT)
}

pub fn launch_detached_surface_with_exe(
    folder: &Path,
    state_dir: &Path,
    exe: &Path,
    args: &[OsString],
    timeout: Duration,
) -> Result<DetachedSurface, String> {
    let surface_dir = state_dir.join("surface");
    let (log_path, stdout_file) = create_private_log_file_in(&surface_dir, ".starting-")?;
    let stderr_file = match stdout_file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_file(&log_path);
            return Err(format!("failed to duplicate log file handle: {e}"));
        }
    };

    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    for var in STRIPPED_ENV_VARS {
        cmd.env_remove(var);
    }

    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = fs::remove_file(&log_path);
            return Err(format!(
                "failed to start blyte in {}: {e}",
                folder.display()
            ));
        }
    };
    let pid = child.id();

    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(bytes) = fs::read(&log_path) {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(parsed) = find_start_line_in_complete_lines(&text) {
                let surface_id = match fetch_health_surface_id(parsed.port) {
                    Ok(id) => id,
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = fs::remove_file(&log_path);
                        return Err(e);
                    }
                };
                let final_log = match promote_start_log(state_dir, &log_path, &surface_id) {
                    Ok(path) => path,
                    Err(e) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        let _ = fs::remove_file(&log_path);
                        return Err(e);
                    }
                };
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(DetachedSurface {
                    id: surface_id,
                    name: parsed.name,
                    port: parsed.port,
                    token: parsed.token,
                    pid,
                    log_path: final_log,
                });
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = match fs::read(&log_path) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        let _ = fs::remove_file(&log_path);
                        return Err(format!(
                            "surface in {} exited before starting ({status}); failed to read start log {}: {e}",
                            folder.display(),
                            log_path.display()
                        ));
                    }
                };
                let text = String::from_utf8_lossy(&bytes);
                let _ = fs::remove_file(&log_path);
                let tail = last_lines_redacted(&text, TAIL_LINES);
                let msg = if tail.trim().is_empty() {
                    format!(
                        "surface in {} exited before starting ({status})",
                        folder.display()
                    )
                } else {
                    format!(
                        "surface in {} exited before starting ({status}):\n{tail}",
                        folder.display()
                    )
                };
                return Err(msg);
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&log_path);
                return Err(format!("failed to check started surface process: {e}"));
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "timed out after {} s waiting for surface in {} to start; log kept at {}",
                timeout.as_secs(),
                folder.display(),
                log_path.display()
            ));
        }
        std::thread::sleep(POLL_INTERVAL.min(remaining));
    }
}

pub fn start_surface_with_exe(
    folder: &Path,
    state_dir: &Path,
    exe: &Path,
    args: &[&str],
    timeout: Duration,
) -> Result<StartedSurface, StartError> {
    let (log_path, stdout_file) = create_log_file(state_dir).map_err(StartError::Internal)?;
    let stderr_file = match stdout_file.try_clone() {
        Ok(f) => f,
        Err(e) => {
            let _ = fs::remove_file(&log_path);
            return Err(StartError::Internal(format!(
                "failed to duplicate log file handle: {e}"
            )));
        }
    };

    let mut cmd = Command::new(exe);
    cmd.args(args)
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout_file))
        .stderr(Stdio::from(stderr_file));

    for var in STRIPPED_ENV_VARS {
        cmd.env_remove(var);
    }

    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }

    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(e) => {
            let _ = fs::remove_file(&log_path);
            return Err(StartError::Internal(format!(
                "failed to start blyte in {}: {e}",
                folder.display()
            )));
        }
    };

    let deadline = Instant::now() + timeout;
    loop {
        if let Ok(bytes) = fs::read(&log_path) {
            let text = String::from_utf8_lossy(&bytes);
            if let Some(parsed) = find_start_line_in_complete_lines(&text) {
                if let Ok(surface_id) = fetch_health_surface_id(parsed.port) {
                    if promote_start_log(state_dir, &log_path, &surface_id).is_err() {
                        let _ = fs::remove_file(&log_path);
                    }
                } else {
                    let _ = fs::remove_file(&log_path);
                }
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                let code = crate::surfaces_cmd::request_open_code_at(
                    &parsed.name,
                    parsed.port,
                    &parsed.token,
                )
                .map_err(StartError::Internal)?;
                return Ok(StartedSurface {
                    name: parsed.name,
                    url: format!("http://127.0.0.1:{}/#open={code}", parsed.port),
                });
            }
        }

        match child.try_wait() {
            Ok(Some(status)) => {
                let bytes = match fs::read(&log_path) {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        let _ = fs::remove_file(&log_path);
                        return Err(StartError::Internal(format!(
                            "surface in {} exited before starting ({status}); failed to read start log {}: {e}",
                            folder.display(),
                            log_path.display()
                        )));
                    }
                };
                let text = String::from_utf8_lossy(&bytes);
                let _ = fs::remove_file(&log_path);
                let tail = last_lines_redacted(&text, TAIL_LINES);
                let msg = if tail.trim().is_empty() {
                    format!(
                        "surface in {} exited before starting ({status})",
                        folder.display()
                    )
                } else {
                    format!(
                        "surface in {} exited before starting ({status}):\n{tail}",
                        folder.display()
                    )
                };
                return Err(StartError::Internal(msg));
            }
            Ok(None) => {}
            Err(e) => {
                let _ = child.kill();
                let _ = child.wait();
                let _ = fs::remove_file(&log_path);
                return Err(StartError::Internal(format!(
                    "failed to check started surface process: {e}"
                )));
            }
        }

        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            let _ = child.kill();
            let _ = child.wait();
            return Err(StartError::Internal(format!(
                "timed out after {} s waiting for surface in {} to start; log kept at {}",
                timeout.as_secs(),
                folder.display(),
                log_path.display()
            )));
        }
        std::thread::sleep(POLL_INTERVAL.min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_folder_checks_tilde_absolute_exists_and_is_dir() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let sub = home.join("proj");
        fs::create_dir_all(&sub).unwrap();
        let file = temp.path().join("file.txt");
        fs::write(&file, "hi").unwrap();
        let missing = temp.path().join("nope");

        let resolved = resolve_start_folder_with_home("~/proj", Some(home.as_os_str())).unwrap();
        assert_eq!(resolved, sub);

        let err_no_home = resolve_start_folder_with_home("~/proj", None).unwrap_err();
        assert!(err_no_home.contains("~/proj"), "{err_no_home}");
        assert!(err_no_home.contains("HOME"), "{err_no_home}");

        let err_empty_home =
            resolve_start_folder_with_home("~/proj", Some(OsStr::new(""))).unwrap_err();
        assert!(err_empty_home.contains("HOME"), "{err_empty_home}");

        let err_rel = resolve_start_folder_with_home("relative/dir", None).unwrap_err();
        assert!(err_rel.contains("relative/dir"), "{err_rel}");
        assert!(err_rel.contains("absolute"), "{err_rel}");

        let err_missing =
            resolve_start_folder_with_home(&missing.to_string_lossy(), None).unwrap_err();
        assert!(
            err_missing.contains(&missing.display().to_string()),
            "{err_missing}"
        );
        assert!(err_missing.contains("does not exist"), "{err_missing}");
        assert!(!missing.exists());

        let err_file = resolve_start_folder_with_home(&file.to_string_lossy(), None).unwrap_err();
        assert!(err_file.contains(&file.display().to_string()), "{err_file}");
        assert!(err_file.contains("not a directory"), "{err_file}");
    }

    #[test]
    fn prepare_start_folder_handles_missing_files_protected_dirs_and_create() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let state = temp.path().join("state");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&state).unwrap();

        let file = temp.path().join("plain-file");
        fs::write(&file, "data").unwrap();

        let missing = home.join("projects/brand-new");
        let err_not_found = prepare_start_folder_with_home(
            "~/projects/brand-new",
            Some(home.as_os_str()),
            Some(&state),
            false,
        )
        .unwrap_err();
        assert_eq!(err_not_found, StartError::FolderNotFound(missing.clone()));
        assert!(!missing.exists());

        let err_file = prepare_start_folder_with_home(
            &file.to_string_lossy(),
            Some(home.as_os_str()),
            Some(&state),
            false,
        )
        .unwrap_err();
        let StartError::BadRequest(msg_file) = err_file else {
            panic!("expected BadRequest for regular file, got {err_file:?}");
        };
        assert!(msg_file.contains("path is not a directory"), "{msg_file}");

        let under_file = file.join("nested/sub");
        for create in [false, true] {
            let err_under_file = prepare_start_folder_with_home(
                &under_file.to_string_lossy(),
                Some(home.as_os_str()),
                Some(&state),
                create,
            )
            .unwrap_err();
            let StartError::BadRequest(msg) = err_under_file else {
                panic!("expected BadRequest when parent is a file (create={create}), got {err_under_file:?}");
            };
            assert!(msg.contains("path is not a directory"), "{msg}");
        }

        for protected in [
            "~/.ssh",
            "~/.aws",
            "~/.gnupg",
            "~/.ssh/sub",
            "~/work/../.aws",
        ] {
            let err_prot = prepare_start_folder_with_home(
                protected,
                Some(home.as_os_str()),
                Some(&state),
                true,
            )
            .unwrap_err();
            let StartError::BadRequest(msg) = err_prot else {
                panic!("expected BadRequest for protected path {protected}, got {err_prot:?}");
            };
            assert!(
                msg.contains("protected"),
                "expected protected error for {protected}: {msg}"
            );
        }
        assert!(!home.join(".ssh").exists());
        assert!(!home.join(".aws").exists());
        assert!(!home.join(".gnupg").exists());

        let created = prepare_start_folder_with_home(
            "~/projects/brand-new",
            Some(home.as_os_str()),
            Some(&state),
            true,
        )
        .unwrap();
        assert!(created.is_dir());
        assert!(missing.is_dir());
    }

    #[test]
    fn parse_and_redact_start_line() {
        let line = "blyte: surface demo at http://127.0.0.1:4321/#token=secret123\n";
        let parsed = find_start_line_in_complete_lines(line).unwrap();
        assert_eq!(parsed.name, "demo");
        assert_eq!(parsed.port, 4321);
        assert_eq!(parsed.token, "secret123");

        assert!(find_start_line_in_complete_lines(
            "blyte: surface demo at http://127.0.0.1:4321/#token=partial"
        )
        .is_none());

        let redacted = redact_tokens("http://127.0.0.1:4321/#token=secret123 done");
        assert!(!redacted.contains("secret123"), "{redacted}");
        assert!(redacted.contains("#token=<redacted>"), "{redacted}");
    }

    #[cfg(unix)]
    #[test]
    fn timeout_kills_child_and_keeps_log_file() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let folder = temp.path().join("work");
        fs::create_dir_all(&folder).unwrap();

        let err = start_surface_with_exe(
            &folder,
            &state,
            Path::new("/bin/sleep"),
            &["30"],
            Duration::from_millis(150),
        )
        .unwrap_err();
        let StartError::Internal(msg) = err else {
            panic!("expected internal error, got {err:?}");
        };
        assert!(msg.contains("timed out"), "{msg}");
        let log_dir = state.join("surface-starts");
        let entries: Vec<_> = fs::read_dir(&log_dir)
            .unwrap()
            .filter_map(|e| e.ok())
            .collect();
        assert_eq!(entries.len(), 1);
        let log_path = entries[0].path();
        assert!(msg.contains(&log_path.display().to_string()), "{msg}");
        let dir_mode = fs::metadata(&log_dir).unwrap().permissions().mode() & 0o777;
        let file_mode = fs::metadata(&log_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(dir_mode, 0o700);
        assert_eq!(file_mode, 0o600);
    }

    #[cfg(unix)]
    #[test]
    fn early_exit_reports_unreadable_start_log() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let folder = temp.path().join("work");
        fs::create_dir_all(&folder).unwrap();
        let log_dir = state.join("surface-starts");
        let log_dir_str = log_dir.to_string_lossy().into_owned();

        let err = start_surface_with_exe(
            &folder,
            &state,
            Path::new("/bin/sh"),
            &["-c", "rm -f \"$1\"/*.log; exit 1", "sh", &log_dir_str],
            Duration::from_secs(5),
        )
        .unwrap_err();
        let StartError::Internal(msg) = err else {
            panic!("expected internal error, got {err:?}");
        };
        assert!(msg.contains("failed to read start log"), "{msg}");
        assert!(msg.contains(&log_dir_str), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn early_exit_removes_start_log_file() {
        let temp = tempfile::tempdir().unwrap();
        let state = temp.path().join("state");
        let folder = temp.path().join("work");
        fs::create_dir_all(&folder).unwrap();

        let err = start_surface_with_exe(
            &folder,
            &state,
            Path::new("/bin/sh"),
            &["-c", "echo boom >&2; exit 1"],
            Duration::from_secs(5),
        )
        .unwrap_err();
        let StartError::Internal(msg) = err else {
            panic!("expected internal error, got {err:?}");
        };
        assert!(msg.contains("boom"), "{msg}");
        let log_dir = state.join("surface-starts");
        assert!(log_dir.is_dir());
        let remaining: Vec<_> = fs::read_dir(&log_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        assert!(remaining.is_empty(), "leftover log files: {remaining:?}");
    }
}
