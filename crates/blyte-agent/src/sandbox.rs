//! Sandbox profile generation and host sandbox detection for macOS (Seatbelt) and Linux (Landlock).
//!
//! Restricts local shell command execution to prevent writes outside of the workspace,
//! git common directory, temporary folders, and standard developer tool caches.
//!
//! # Platform differences and scope limits
//!
//! - On macOS, Seatbelt (SBPL) restricts writes and denies reading credential stores and
//!   environment secret files unless explicitly permitted via allow-lists.
//! - On Linux, Landlock restricts writes and restricts reads via an allowlist: commands can read
//!   only system directories, the workspace, tool caches under `$HOME`, and `--allow-read` grants;
//!   credential stores and other files under `$HOME` are not granted and therefore unreadable.
//!   The harness environment filter applies on both platforms.
//!
//! # Network isolation (`--network=off`)
//!
//! - On macOS, Seatbelt denies outbound network connections while allowing loopback (`localhost:*`)
//!   and Unix domain sockets, then explicitly denies known Docker daemon sockets.
//! - On Linux, Landlock (ABI >= 4, Linux 6.7+) handles TCP connection restriction (`AccessNet::ConnectTcp`),
//!   denying all outbound TCP connections (including localhost). UDP and Unix sockets are not restricted by Landlock.

pub mod grants;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

/// Sandbox profile restricting command execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Profile {
    /// An SBPL profile string for `sandbox-exec` on macOS.
    Seatbelt(String),
    /// A list of write-allowed directory paths for Landlock on Linux.
    Landlock(Vec<PathBuf>),
    /// A list of write-allowed directory paths for Landlock on Linux, blocking outbound TCP connections.
    LandlockOffline(Vec<PathBuf>),
    /// Write-allowed and read-allowed directory paths for Landlock on Linux, optionally blocking outbound TCP connections.
    LandlockConfined {
        write: Vec<PathBuf>,
        read: Vec<PathBuf>,
        block_tcp: bool,
    },
}

impl From<String> for Profile {
    fn from(s: String) -> Self {
        Profile::Seatbelt(s)
    }
}

impl From<&str> for Profile {
    fn from(s: &str) -> Self {
        Profile::Seatbelt(s.to_string())
    }
}

/// Returns the Landlock ABI version supported by the running kernel, or 0 if unsupported or on other platforms.
#[cfg(target_os = "linux")]
pub fn landlock_abi() -> i64 {
    unsafe {
        libc::syscall(
            libc::SYS_landlock_create_ruleset,
            std::ptr::null::<libc::c_void>(),
            0usize,
            1u32,
        ) as i64
    }
}

/// Returns the Landlock ABI version supported by the running kernel, or 0 if unsupported or on other platforms.
#[cfg(not(target_os = "linux"))]
pub fn landlock_abi() -> i64 {
    0
}

/// Returns whether sandbox execution is available on this system.
///
/// On macOS, returns true when `/usr/bin/sandbox-exec` is present on disk.
/// On Linux, returns true when the kernel supports Landlock.
/// On other platforms, returns false.
pub fn available() -> bool {
    #[cfg(target_os = "macos")]
    {
        Path::new("/usr/bin/sandbox-exec").exists()
    }
    #[cfg(target_os = "linux")]
    {
        landlock_abi() >= 1
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

/// Escapes a path for inclusion in an SBPL rule.
fn escape_path(path: &Path) -> String {
    let s = path.to_string_lossy();
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

fn escape_subpath(path: &Path) -> String {
    let canon = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    escape_path(&canon)
}

/// Generates an SBPL (Seatbelt Profile Language) profile denying file writes outside allowed paths.
///
/// # Arguments
///
/// * `allowed` - Paths where file write operations should be permitted.
///
/// # Returns
///
/// An SBPL profile string allowing general operations, denying writes by default, and
/// explicitly whitelisting writes under each path in `allowed` plus `/dev/null`, `/dev/tty`, and `/dev/fd`.
pub fn profile(allowed: &[PathBuf]) -> String {
    // Start with the base policy: allow default operations, but deny all file writes.
    let mut out = String::from("(version 1)(allow default)(deny file-write*)");

    // Allow recursive writes under each specified path, resolving symlinks when possible.
    for path in allowed {
        let escaped = escape_subpath(path);
        out.push_str(&format!(r#"(allow file-write* (subpath "{escaped}"))"#));
    }

    // Permit writes to essential standard I/O pseudo-devices.
    out.push_str(
        r#"(allow file-write* (literal "/dev/null") (literal "/dev/tty") (subpath "/dev/fd"))"#,
    );
    out
}

/// Returns the list of standard credential and secret store paths under `home` that should be denied reading.
pub fn read_denied(home: &Path) -> Vec<PathBuf> {
    const DENIED_PATHS: &[&str] = &[
        ".ssh",
        ".aws",
        ".azure",
        ".config/blyte/env",
        ".config/gcloud",
        ".config/gh",
        ".kube",
        ".gnupg",
        ".docker/config.json",
        ".git-credentials",
        ".netrc",
        ".pypirc",
        ".cargo/credentials.toml",
        ".cargo/credentials",
        ".codex",
        "Library/Keychains",
        "Library/Cookies",
        "Library/Safari",
        "Library/Application Support/Google/Chrome",
        "Library/Application Support/Firefox",
        "Library/Application Support/Arc",
        "Library/Application Support/BraveSoftware",
    ];
    DENIED_PATHS.iter().map(|sub| home.join(sub)).collect()
}

/// Returns the list of standard read-allowed paths for a confined Landlock sandbox on Linux.
///
/// In order: system roots, tool directories under `home` (if given), and `allow_read` grants.
pub fn read_allowed(home: Option<&Path>, allow_read: &[PathBuf]) -> Vec<PathBuf> {
    let mut allowed = Vec::new();

    const SYSTEM_ROOTS: &[&str] = &[
        "/usr", "/lib", "/lib32", "/lib64", "/libx32", "/bin", "/sbin", "/etc", "/opt", "/proc",
        "/sys", "/dev", "/run", "/var", "/tmp", "/snap", "/nix",
    ];
    for root in SYSTEM_ROOTS {
        allowed.push(PathBuf::from(root));
    }

    if let Some(home) = home {
        const TOOL_DIRS: &[&str] = &[
            ".cargo",
            ".rustup",
            ".cache",
            ".local/bin",
            ".local/lib",
            ".local/share/uv",
            ".local/share/pnpm",
            ".local/share/mise",
            ".npm",
            ".nvm",
            ".pyenv",
            ".rbenv",
            ".asdf",
            ".bun",
            ".deno",
            ".gradle",
            ".m2",
            "go",
            ".config/git",
            ".gitconfig",
            ".gitignore_global",
            ".gitattributes",
            ".profile",
            ".bashrc",
            ".bash_profile",
            ".bash_login",
            ".inputrc",
            ".editorconfig",
            ".docker/buildx",
        ];
        for sub in TOOL_DIRS {
            allowed.push(home.join(sub));
        }
    }

    allowed.extend(allow_read.iter().cloned());
    allowed
}

/// System temporary directories where tests may create and read `.env` files.
const TEMP_DOT_ENV_DIRS: &[&str] = &["/private/tmp", "/private/var/folders"];

/// Generates an SBPL profile denying file writes outside `write`, denying file reads under
/// `deny_read` and any `.env` file, allowing `.env` files under `/private/tmp` and
/// `/private/var/folders` outside `workspace` (so tests can read `.env` files they create in temp
/// folders while the workspace `.env` stays denied), and granting file reads back under
/// `allow_read`.
/// Reads are denied as `file-read-data`: contents and directory listings are refused, but `stat`
/// still works (pytest stats every path while collecting, including `.env`).
pub fn profile_with(
    workspace: &Path,
    write: &[PathBuf],
    deny_read: &[PathBuf],
    allow_read: &[PathBuf],
) -> String {
    let mut out = profile(write);
    for path in deny_read {
        let escaped = escape_subpath(path);
        out.push_str(&format!(r#"(deny file-read-data (subpath "{escaped}"))"#));
    }
    out.push_str(r##"(deny file-read-data (regex #"/\.env$"))"##);
    let escaped_ws = escape_subpath(workspace);
    for dir in TEMP_DOT_ENV_DIRS {
        out.push_str(&format!(
            r##"(allow file-read-data (require-all (subpath "{dir}") (require-not (subpath "{escaped_ws}")) (regex #"/\.env$")))"##
        ));
    }
    for path in allow_read {
        let escaped = escape_subpath(path);
        out.push_str(&format!(r#"(allow file-read-data (subpath "{escaped}"))"#));
    }
    out
}

#[cfg(any(not(target_os = "macos"), test))]
fn push_carved_children(dir: &Path, excluded: &[&str], allowed: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| {
                let name = entry.file_name();
                !excluded.iter().any(|ex| name == std::ffi::OsStr::new(ex))
            })
            .map(|entry| entry.path())
            .collect();
        paths.sort();
        allowed.extend(paths);
    }
}

#[cfg(any(not(target_os = "macos"), test))]
fn push_linux_home_grants(home_path: &Path, allowed: &mut Vec<PathBuf>) {
    for sub in [
        ".cargo",
        ".cache",
        ".npm",
        "Library/Caches",
        "go/pkg",
        ".docker/buildx",
    ] {
        allowed.push(home_path.join(sub));
    }
    push_carved_children(&home_path.join(".gradle"), &["init.d"], allowed);
    push_carved_children(&home_path.join(".m2"), &["settings.xml"], allowed);
    let local_dir = home_path.join(".local");
    push_carved_children(&local_dir, &["state", "bin", "lib", "share"], allowed);
    push_carved_children(&local_dir.join("state"), &["blyte"], allowed);
    let share_dir = local_dir.join("share");
    push_carved_children(&share_dir, &["uv", "mise", "pipx", "keyrings"], allowed);
    push_carved_children(&share_dir.join("uv"), &["tools"], allowed);
}

fn push_home_grants(allowed: &mut Vec<PathBuf>) {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_path = PathBuf::from(home);
        #[cfg(target_os = "macos")]
        {
            for sub in [
                ".cargo",
                ".cache",
                ".npm",
                "Library/Caches",
                ".gradle",
                ".m2",
                "go/pkg",
                ".docker/buildx",
                ".local",
            ] {
                allowed.push(home_path.join(sub));
            }
        }
        #[cfg(not(target_os = "macos"))]
        {
            push_linux_home_grants(&home_path, allowed);
        }
    }
}

/// Returns the blyte state directory (`$BLYTE_STATE_DIR` when set and non-empty, else
/// `$XDG_STATE_HOME/blyte` when set, else `$HOME/.local/state/blyte`).
pub fn state_blyte_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("BLYTE_STATE_DIR") {
        if !dir.is_empty() {
            return Some(PathBuf::from(dir));
        }
    }
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME") {
        if !xdg.is_empty() {
            return Some(PathBuf::from(xdg).join("blyte"));
        }
    }
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(|h| PathBuf::from(h).join(".local").join("state").join("blyte"))
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

/// Returns the directory holding surface authentication tokens (`<state_blyte_dir>/surface`).
pub fn surface_token_dir() -> Option<PathBuf> {
    state_blyte_dir().map(|d| d.join("surface"))
}

/// Returns the path to the surface authentication token for `main_checkout`.
pub fn surface_token_path(main_checkout: &Path) -> Result<PathBuf, String> {
    let dir = surface_token_dir().ok_or_else(|| {
        "cannot determine surface token directory: neither XDG_STATE_HOME nor HOME is set"
            .to_string()
    })?;
    let canon = canonicalize_existing_prefix(main_checkout);
    let key = format!("{:016x}", fnv1a64(canon.as_os_str().as_encoded_bytes()));
    Ok(dir.join(format!("{key}.token")))
}

/// A surface id is `s` followed by exactly 16 lowercase hex digits.
pub fn validate_surface_id(id: &str) -> Result<(), String> {
    let bytes = id.as_bytes();
    let valid = bytes.len() == 17
        && bytes[0] == b's'
        && bytes[1..]
            .iter()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    if valid {
        Ok(())
    } else {
        Err(format!("invalid surface id: {id}"))
    }
}

/// `<surface_token_dir()>/<id>.token`. Errors if the id is invalid or the directory is unknown.
pub fn surface_token_path_for_id(surface_id: &str) -> Result<PathBuf, String> {
    validate_surface_id(surface_id)?;
    let dir = surface_token_dir().ok_or_else(|| {
        "cannot determine surface token directory: neither XDG_STATE_HOME nor HOME is set"
            .to_string()
    })?;
    Ok(dir.join(format!("{surface_id}.token")))
}

/// `<surface_token_dir()>/<id>.message`. Errors if the id is invalid or the directory is unknown.
pub fn surface_message_path_for_id(surface_id: &str) -> Result<PathBuf, String> {
    validate_surface_id(surface_id)?;
    let dir = surface_token_dir().ok_or_else(|| {
        "cannot determine surface token directory: neither XDG_STATE_HOME nor HOME is set"
            .to_string()
    })?;
    Ok(dir.join(format!("{surface_id}.message")))
}

const MAX_SYMLINK_DEPTH: usize = 40;

enum PathPart {
    Prefix(std::ffi::OsString),
    RootDir,
    CurDir,
    ParentDir,
    Normal(std::ffi::OsString),
}

impl From<std::path::Component<'_>> for PathPart {
    fn from(comp: std::path::Component<'_>) -> Self {
        match comp {
            std::path::Component::Prefix(p) => Self::Prefix(p.as_os_str().to_os_string()),
            std::path::Component::RootDir => Self::RootDir,
            std::path::Component::CurDir => Self::CurDir,
            std::path::Component::ParentDir => Self::ParentDir,
            std::path::Component::Normal(s) => Self::Normal(s.to_os_string()),
        }
    }
}

pub(crate) fn resolve_real_path(path: &Path) -> Result<PathBuf, String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|e| format!("cannot determine current directory: {e}"))?
            .join(path)
    };
    match abs.canonicalize() {
        Ok(resolved) => return Ok(resolved),
        Err(e)
            if matches!(
                e.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) => {}
        Err(e) => return Err(format!("cannot canonicalize {}: {e}", abs.display())),
    }

    let mut queue: std::collections::VecDeque<PathPart> =
        abs.components().map(PathPart::from).collect();
    let mut cur = PathBuf::new();
    let mut missing = false;
    let mut symlinks_followed = 0usize;

    while let Some(part) = queue.pop_front() {
        match part {
            PathPart::Prefix(p) => cur.push(p),
            PathPart::RootDir => cur.push(std::path::MAIN_SEPARATOR_STR),
            PathPart::CurDir => {}
            PathPart::ParentDir => {
                cur.pop();
            }
            PathPart::Normal(name) => {
                cur.push(&name);
                if missing {
                    continue;
                }
                match std::fs::symlink_metadata(&cur) {
                    Ok(meta) if meta.file_type().is_symlink() => {
                        symlinks_followed += 1;
                        if symlinks_followed > MAX_SYMLINK_DEPTH {
                            return Err(format!(
                                "cannot canonicalize {}: too many levels of symbolic links",
                                abs.display()
                            ));
                        }
                        let target = std::fs::read_link(&cur)
                            .map_err(|e| format!("cannot read link {}: {e}", cur.display()))?;
                        if target.is_absolute() {
                            cur.clear();
                        } else {
                            cur.pop();
                        }
                        for comp in target.components().rev() {
                            queue.push_front(PathPart::from(comp));
                        }
                    }
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
                        ) =>
                    {
                        cur.pop();
                        if !cur.as_os_str().is_empty() {
                            cur = cur.canonicalize().map_err(|ce| {
                                format!("cannot canonicalize {}: {ce}", cur.display())
                            })?;
                        }
                        cur.push(&name);
                        missing = true;
                    }
                    Err(e) => {
                        return Err(format!("cannot canonicalize {}: {e}", cur.display()));
                    }
                }
            }
        }
    }

    if !missing && !cur.as_os_str().is_empty() {
        if let Ok(resolved) = cur.canonicalize() {
            return Ok(resolved);
        }
    }
    Ok(cur)
}

fn resolve_protected_prefix(path: &Path) -> Result<PathBuf, String> {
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
        match probe.canonicalize() {
            Ok(mut resolved) => {
                for part in tail.into_iter().rev() {
                    resolved.push(part);
                }
                return Ok(resolved);
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::NotFound
                        | std::io::ErrorKind::NotADirectory
                        | std::io::ErrorKind::PermissionDenied
                ) =>
            {
                let Some(name) = probe.file_name() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                tail.push(name.to_os_string());
                let Some(parent) = probe.parent() else {
                    return Err(format!("cannot canonicalize {}: {e}", probe.display()));
                };
                probe = parent;
            }
            Err(e) => {
                return Err(format!("cannot canonicalize {}: {e}", probe.display()));
            }
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct ProtectedPathsKey {
    home: Option<std::ffi::OsString>,
    blyte_state_dir: Option<std::ffi::OsString>,
    xdg_state_home: Option<std::ffi::OsString>,
    cwd: Option<PathBuf>,
}

impl ProtectedPathsKey {
    fn current() -> Result<Self, String> {
        let home = std::env::var_os("HOME").filter(|h| !h.is_empty());
        let blyte_state_dir = std::env::var_os("BLYTE_STATE_DIR").filter(|d| !d.is_empty());
        let xdg_state_home = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty());
        let needs_cwd = [
            home.as_deref(),
            blyte_state_dir.as_deref(),
            xdg_state_home.as_deref(),
        ]
        .into_iter()
        .flatten()
        .any(|p| !Path::new(p).is_absolute());
        let cwd = if needs_cwd {
            Some(
                std::env::current_dir()
                    .map_err(|e| format!("cannot determine current directory: {e}"))?,
            )
        } else {
            None
        };
        Ok(Self {
            home,
            blyte_state_dir,
            xdg_state_home,
            cwd,
        })
    }
}

fn protected_read_paths_cache() -> &'static Mutex<HashMap<ProtectedPathsKey, Arc<Vec<PathBuf>>>> {
    static CACHE: OnceLock<Mutex<HashMap<ProtectedPathsKey, Arc<Vec<PathBuf>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn compute_protected_read_paths() -> Result<Vec<PathBuf>, String> {
    let mut raw = Vec::new();
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_path = Path::new(&home);
        raw.extend(read_denied(home_path));
        let blyte_env = home_path.join(".config/blyte/env");
        if !raw.contains(&blyte_env) {
            raw.push(blyte_env);
        }
    }
    if let Some(dir) = surface_token_dir() {
        if !raw.contains(&dir) {
            raw.push(dir);
        }
    }
    let mut out = Vec::with_capacity(raw.len());
    for path in raw {
        let resolved = resolve_protected_prefix(&path)?;
        if !out.contains(&resolved) {
            out.push(resolved);
        }
    }
    Ok(out)
}

pub(crate) fn protected_read_paths_cached() -> Result<Arc<Vec<PathBuf>>, String> {
    let key = ProtectedPathsKey::current()?;
    if let Ok(guard) = protected_read_paths_cache().lock() {
        if let Some(cached) = guard.get(&key) {
            return Ok(Arc::clone(cached));
        }
    }
    let computed = Arc::new(compute_protected_read_paths()?);
    if let Ok(mut guard) = protected_read_paths_cache().lock() {
        if guard.len() >= 32 {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&computed));
    }
    Ok(computed)
}

/// Returns the paths denied for reading by the sandbox profile, resolved on their existing prefix.
pub fn protected_read_paths() -> Result<Vec<PathBuf>, String> {
    protected_read_paths_cached().map(|p| (*p).clone())
}

pub(crate) fn is_protected_read_with(path: &Path, protected: &[PathBuf]) -> Result<bool, String> {
    let real = resolve_real_path(path)?;
    let dot_env = std::ffi::OsStr::new(".env");
    if path.file_name() == Some(dot_env) || real.file_name() == Some(dot_env) {
        return Ok(true);
    }
    Ok(protected.iter().any(|p| real.starts_with(p)))
}

/// Reports whether `path` resolves to a credential path or `.env` file denied for reading.
pub fn is_protected_read(path: &Path) -> Result<bool, String> {
    let protected = protected_read_paths_cached()?;
    is_protected_read_with(path, &protected)
}

/// Reports whether `workspace_root` is a non-repository research scratch folder under `state_dir`.
pub fn is_run_scratch_workspace(workspace_root: &Path, state_dir: &Path) -> bool {
    let Ok(rel) = workspace_root.strip_prefix(state_dir) else {
        return false;
    };
    let mut comps = rel.components();
    let (Some(c0), Some(c1), Some(c2), Some(c3), None) = (
        comps.next(),
        comps.next(),
        comps.next(),
        comps.next(),
        comps.next(),
    ) else {
        return false;
    };
    let (
        std::path::Component::Normal(p0),
        std::path::Component::Normal(p1),
        std::path::Component::Normal(p2),
        std::path::Component::Normal(p3),
    ) = (c0, c1, c2, c3)
    else {
        return false;
    };
    p0 == "folders"
        && p2 == "runs"
        && p3
            .to_str()
            .and_then(|s| s.strip_suffix(".scratch"))
            .is_some_and(|prefix| !prefix.is_empty())
        && p1.to_str().is_some_and(|s| {
            s.len() == 16 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
        })
}

pub(crate) fn is_in_blyte_own_dir(real_target: &Path) -> Result<bool, String> {
    let mut raw = Vec::new();
    if let Some(dir) = state_blyte_dir() {
        raw.push(dir);
    }
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|d| !d.is_empty()) {
        raw.push(PathBuf::from(xdg).join("blyte"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_path = PathBuf::from(home);
        raw.push(home_path.join(".local").join("state").join("blyte"));
        raw.push(home_path.join(".config").join("blyte"));
    }
    for dir in raw {
        let resolved = resolve_protected_prefix(&dir)?;
        if real_target.starts_with(&resolved) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn canonicalize_existing_prefix(path: &Path) -> PathBuf {
    if let Ok(canon) = path.canonicalize() {
        return canon;
    }
    let mut tail = Vec::new();
    let mut cur = path;
    while let Some(name) = cur.file_name() {
        tail.push(name.to_os_string());
        match cur.parent() {
            Some(parent) => {
                cur = parent;
                if let Ok(mut canon) = cur.canonicalize() {
                    for part in tail.into_iter().rev() {
                        canon.push(part);
                    }
                    return canon;
                }
            }
            None => break,
        }
    }
    path.to_path_buf()
}

const PROTECTED_HOME_PATHS: &[&str] = &[
    ".cargo/bin",
    ".cargo/config",
    ".cargo/config.toml",
    ".cargo/credentials",
    ".cargo/credentials.toml",
    ".cargo/env",
    ".cargo/env.fish",
    ".cargo/env.nu",
    ".local/bin",
    ".local/lib",
    ".local/state/blyte",
    ".local/share/uv/tools",
    ".local/share/mise",
    ".local/share/pipx",
    ".local/share/keyrings",
    ".gradle/init.d",
    ".m2/settings.xml",
];

#[cfg(target_os = "macos")]
fn deny_protected_home_writes(mut profile: String) -> String {
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let home_path = PathBuf::from(home);
        for sub in PROTECTED_HOME_PATHS {
            let escaped = escape_path(&canonicalize_existing_prefix(&home_path.join(sub)));
            profile.push_str(&format!(r#"(deny file-write* (subpath "{escaped}"))"#));
        }
    }
    profile
}

#[cfg(target_os = "macos")]
/// Seatbelt lets an earlier `allow file-read-data` override a later `deny file-read*`, so each read
/// deny here is written for `file-read-data` as well.
fn deny_state_blyte_write(mut profile: String) -> String {
    if let Some(dir) = state_blyte_dir() {
        let escaped = escape_path(&canonicalize_existing_prefix(&dir));
        profile.push_str(&format!(r#"(deny file-write* (subpath "{escaped}"))"#));
    }
    if let Some(dir) = surface_token_dir() {
        let escaped = escape_path(&canonicalize_existing_prefix(&dir));
        profile.push_str(&format!(
            r#"(deny file-read* (subpath "{escaped}"))(deny file-read-data (subpath "{escaped}"))"#
        ));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
        let env_path = PathBuf::from(home).join(".config/blyte/env");
        let escaped = escape_path(&canonicalize_existing_prefix(&env_path));
        profile.push_str(&format!(
            r#"(deny file-read* (subpath "{escaped}"))(deny file-read-data (subpath "{escaped}"))"#
        ));
    }
    profile
}

/// Returns the minimal repo-local `sccache` write paths to allow inside the sandbox for `root`.
///
/// Paths are returned only when `SCCACHE_DIR` is explicitly set to `<main_checkout>/.wt/sccache`.
/// If `SCCACHE_DIR` is unset or points anywhere else (including outside the repository), nothing
/// is granted.
pub fn sccache_sandbox_paths(root: &Path) -> Vec<PathBuf> {
    let Some(raw_dir) = std::env::var_os("SCCACHE_DIR").filter(|v| !v.is_empty()) else {
        return Vec::new();
    };
    let expected = main_checkout_root(root).join(".wt").join("sccache");
    let expected_real = canonicalize_existing_prefix(&expected);
    let configured_real = canonicalize_existing_prefix(Path::new(&raw_dir));
    if configured_real != expected_real {
        return Vec::new();
    }
    vec![expected_real]
}

/// Computes the default list of write-allowed paths for a local workspace run.
///
/// Includes the workspace root, the git common directory (if in a git repo), system temp dirs,
/// and common developer caches under `$HOME`.
///
/// # Arguments
///
/// * `root` - Workspace directory path.
///
/// # Returns
///
/// A vector of paths that should be allowed for file writes under the sandbox.
pub fn default_allowed(root: &Path) -> Vec<PathBuf> {
    let mut allowed = Vec::new();
    allowed.push(root.to_path_buf());

    if let Some(common_dir) = git_common_dir(root) {
        allowed.push(common_dir);
    }

    allowed.push(PathBuf::from("/private/tmp"));
    allowed.push(PathBuf::from("/private/var/folders"));
    allowed.push(PathBuf::from("/tmp"));
    allowed.push(PathBuf::from("/var/tmp"));
    allowed.push(PathBuf::from("/dev"));

    if let Some(tmp) = std::env::var_os("TMPDIR") {
        if !tmp.is_empty() {
            allowed.push(PathBuf::from(tmp));
        }
    }

    push_home_grants(&mut allowed);

    // Allow tool caches in enclosing node_modules above the worktree (vitest's .vite-temp, etc.).
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    let home_canon = home.as_deref().and_then(|h| h.canonicalize().ok());
    let is_home = |p: &Path| -> bool {
        if let Some(h) = home.as_deref() {
            if p == h {
                return true;
            }
        }
        if let Some(hc) = home_canon.as_deref() {
            if p == hc || p.canonicalize().ok().as_deref() == Some(hc) {
                return true;
            }
        }
        false
    };

    if !is_home(root) {
        for a in root.ancestors().skip(1) {
            if is_home(a) {
                break;
            }
            let nm = a.join("node_modules");
            if nm.is_dir() {
                for name in [".vite-temp", ".vite", ".cache"] {
                    let dir = nm.join(name);
                    let _ = std::fs::create_dir_all(&dir);
                    allowed.push(dir);
                }
            }
        }
    }

    allowed.extend(sccache_sandbox_paths(root));

    allowed
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct DotGitFingerprint {
    path: PathBuf,
    is_dir: bool,
    is_symlink: bool,
    len: u64,
    modified: Option<std::time::SystemTime>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct GitCommonDirKey {
    root: PathBuf,
    dot_git: Option<DotGitFingerprint>,
}

fn find_dot_git_fingerprint(root: &Path) -> Option<DotGitFingerprint> {
    for dir in root.ancestors() {
        let candidate = dir.join(".git");
        if let Ok(meta) = std::fs::symlink_metadata(&candidate) {
            #[cfg(unix)]
            let (dev, ino) = {
                use std::os::unix::fs::MetadataExt;
                (meta.dev(), meta.ino())
            };
            return Some(DotGitFingerprint {
                path: candidate,
                is_dir: meta.is_dir(),
                is_symlink: meta.file_type().is_symlink(),
                len: meta.len(),
                modified: meta.modified().ok(),
                #[cfg(unix)]
                dev,
                #[cfg(unix)]
                ino,
            });
        }
    }
    None
}

fn git_common_dir_cache() -> &'static Mutex<HashMap<GitCommonDirKey, Option<PathBuf>>> {
    static CACHE: OnceLock<Mutex<HashMap<GitCommonDirKey, Option<PathBuf>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn git_common_dir_uncached(root: &Path) -> Option<PathBuf> {
    let output = std::process::Command::new("git")
        .args(["-C"])
        .arg(root)
        .args(["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().map(str::trim).find(|s| !s.is_empty())?;
    Some(PathBuf::from(line))
}

fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let has_git_env = std::env::var_os("GIT_DIR").is_some_and(|v| !v.is_empty())
        || std::env::var_os("GIT_COMMON_DIR").is_some_and(|v| !v.is_empty());
    if has_git_env {
        return git_common_dir_uncached(root);
    }
    let abs_root = if root.is_absolute() {
        root.to_path_buf()
    } else {
        match std::env::current_dir() {
            Ok(cwd) => cwd.join(root),
            Err(_) => return git_common_dir_uncached(root),
        }
    };
    let key = GitCommonDirKey {
        dot_git: find_dot_git_fingerprint(&abs_root),
        root: abs_root,
    };
    if let Ok(guard) = git_common_dir_cache().lock() {
        if let Some(cached) = guard.get(&key) {
            return cached.clone();
        }
    }
    let computed = git_common_dir_uncached(root);
    if let Ok(mut guard) = git_common_dir_cache().lock() {
        if guard.len() >= 256 {
            guard.clear();
        }
        guard.insert(key, computed.clone());
    }
    computed
}

/// Returns whether `root` is inside a git repository.
pub fn is_git_repository(root: &Path) -> bool {
    git_common_dir(root).is_some()
}

fn canonicalize_or_missing(path: &Path) -> Result<PathBuf, String> {
    match path.canonicalize() {
        Ok(p) => Ok(p),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(path.to_path_buf()),
        Err(e) => Err(format!("cannot canonicalize {}: {e}", path.display())),
    }
}

fn main_checkout_root(root: &Path) -> PathBuf {
    if let Some(common_dir) = git_common_dir(root) {
        if common_dir.file_name() == Some(std::ffi::OsStr::new(".git")) {
            if let Some(main_root) = common_dir.parent() {
                return main_root
                    .canonicalize()
                    .unwrap_or_else(|_| main_root.to_path_buf());
            }
        }
    }
    root.canonicalize().unwrap_or_else(|_| root.to_path_buf())
}

fn main_checkout_root_checked(root: &Path) -> Result<PathBuf, String> {
    if let Some(common_dir) = git_common_dir(root) {
        if common_dir.file_name() == Some(std::ffi::OsStr::new(".git")) {
            if let Some(main_root) = common_dir.parent() {
                return canonicalize_or_missing(main_root);
            }
        }
    }
    canonicalize_or_missing(root)
}

fn create_private_temp_dir(path: &Path) -> Result<bool, String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "cannot create private temp directory {}: {e}",
                path.display()
            )
        })?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
        let mut builder = std::fs::DirBuilder::new();
        builder.mode(0o700);
        let created = match builder.create(path) {
            Ok(()) => true,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = std::fs::metadata(path).map_err(|me| {
                    format!(
                        "cannot inspect private temp directory {}: {me}",
                        path.display()
                    )
                })?;
                if !meta.is_dir() {
                    return Err(format!(
                        "cannot create private temp directory {}: path exists and is not a directory",
                        path.display()
                    ));
                }
                false
            }
            Err(e) => {
                return Err(format!(
                    "cannot create private temp directory {}: {e}",
                    path.display()
                ));
            }
        };
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).map_err(|e| {
            format!(
                "cannot set permissions on private temp directory {}: {e}",
                path.display()
            )
        })?;
        Ok(created)
    }
    #[cfg(not(unix))]
    {
        match std::fs::create_dir(path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let meta = std::fs::metadata(path).map_err(|me| {
                    format!(
                        "cannot inspect private temp directory {}: {me}",
                        path.display()
                    )
                })?;
                if !meta.is_dir() {
                    return Err(format!(
                        "cannot create private temp directory {}: path exists and is not a directory",
                        path.display()
                    ));
                }
                Ok(false)
            }
            Err(e) => Err(format!(
                "cannot create private temp directory {}: {e}",
                path.display()
            )),
        }
    }
}

type PrivateTmpDirRefs = Arc<Mutex<HashMap<PathBuf, usize>>>;

static PRIVATE_TMPDIR_REFS: OnceLock<PrivateTmpDirRefs> = OnceLock::new();

fn private_tmpdir_refs() -> &'static PrivateTmpDirRefs {
    PRIVATE_TMPDIR_REFS.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

fn lock_private_tmpdir_refs(
    registry: &PrivateTmpDirRefs,
) -> Result<std::sync::MutexGuard<'_, HashMap<PathBuf, usize>>, String> {
    registry
        .lock()
        .map_err(|_| "private temp directory refcount lock is poisoned".to_string())
}

fn normalize_private_tmpdir_key(path: &Path) -> Result<PathBuf, String> {
    path.canonicalize().map_err(|e| {
        format!(
            "cannot canonicalize private temp directory {}: {e}",
            path.display()
        )
    })
}

#[derive(Debug)]
pub(crate) struct OwnedTmpDir {
    path: PathBuf,
    refs: PrivateTmpDirRefs,
}

impl OwnedTmpDir {
    fn try_clone(&self) -> Result<Self, String> {
        let mut refs = lock_private_tmpdir_refs(&self.refs)?;
        if let Some(count) = refs.get_mut(&self.path) {
            *count += 1;
        }
        Ok(Self {
            path: self.path.clone(),
            refs: Arc::clone(&self.refs),
        })
    }

    fn release(&self) -> Result<(), String> {
        let mut refs = lock_private_tmpdir_refs(&self.refs)?;
        if let Some(count) = refs.get_mut(&self.path) {
            *count -= 1;
            if *count == 0 {
                refs.remove(&self.path);
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }
        Ok(())
    }
}

impl Clone for OwnedTmpDir {
    fn clone(&self) -> Self {
        match self.try_clone() {
            Ok(cloned) => cloned,
            Err(err) => panic!("{err}"),
        }
    }
}

impl Drop for OwnedTmpDir {
    fn drop(&mut self) {
        if let Err(err) = self.release() {
            if std::thread::panicking() {
                eprintln!("blyte: failed to release private temp directory during unwind: {err}");
            } else {
                panic!("{err}");
            }
        }
    }
}

fn create_unmanaged_private_temp_dir_in(
    registry: &PrivateTmpDirRefs,
    path: &Path,
) -> Result<bool, String> {
    let _lock = lock_private_tmpdir_refs(registry)?;
    create_private_temp_dir(path)
}

fn acquire_private_temp_dir_in(
    registry: &PrivateTmpDirRefs,
    path: &Path,
) -> Result<(bool, Option<OwnedTmpDir>), String> {
    let mut refs = lock_private_tmpdir_refs(registry)?;
    let created = create_private_temp_dir(path)?;
    let key = match normalize_private_tmpdir_key(path) {
        Ok(key) => key,
        Err(err) => {
            if created {
                let _ = std::fs::remove_dir_all(path);
            }
            return Err(err);
        }
    };
    if created {
        *refs.entry(key.clone()).or_insert(0) += 1;
        Ok((
            true,
            Some(OwnedTmpDir {
                path: key,
                refs: Arc::clone(registry),
            }),
        ))
    } else if let Some(count) = refs.get_mut(&key) {
        *count += 1;
        Ok((
            false,
            Some(OwnedTmpDir {
                path: key,
                refs: Arc::clone(registry),
            }),
        ))
    } else {
        Ok((false, None))
    }
}

fn acquire_private_temp_dir(path: &Path) -> Result<(bool, Option<OwnedTmpDir>), String> {
    acquire_private_temp_dir_in(private_tmpdir_refs(), path)
}

fn retain_private_temp_dir_in(
    registry: &PrivateTmpDirRefs,
    path: &Path,
) -> Result<Option<OwnedTmpDir>, String> {
    let mut refs = lock_private_tmpdir_refs(registry)?;
    let key = normalize_private_tmpdir_key(path)?;
    let Some(count) = refs.get_mut(&key) else {
        return Ok(None);
    };
    *count += 1;
    Ok(Some(OwnedTmpDir {
        path: key,
        refs: Arc::clone(registry),
    }))
}

pub(crate) fn retain_private_temp_dir(path: &Path) -> Result<Option<OwnedTmpDir>, String> {
    retain_private_temp_dir_in(private_tmpdir_refs(), path)
}

/// Returns the `.wt/tasks` directory under the main checkout for `root`.
pub fn conversation_tasks_dir(root: &Path) -> PathBuf {
    main_checkout_root(root).join(".wt").join("tasks")
}

/// Returns the `.wt/scratch` directory under the main checkout for `root`.
pub fn conversation_scratch_dir(root: &Path) -> PathBuf {
    main_checkout_root(root).join(".wt").join("scratch")
}

/// Reports whether `target` lies inside `<read_root>/.wt/` outside the readable `.wt/scratch`
/// directory.
pub fn is_blocked_wt_read(target: &Path, read_root: &Path) -> bool {
    let Ok(rel) = target.strip_prefix(read_root) else {
        return false;
    };
    let mut comps = rel.components();
    match comps.next() {
        Some(std::path::Component::Normal(first)) if first == ".wt" => {}
        _ => return false,
    }
    !matches!(
        comps.next(),
        Some(std::path::Component::Normal(second)) if second == "scratch"
    )
}

/// Writable directories for a conversation sandbox and an optional private `TMPDIR` created when
/// one or more default entries contained the repository root.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConversationPaths {
    pub allowed: Vec<PathBuf>,
    pub tmpdir: Option<PathBuf>,
    pub created_tmpdir: bool,
}

/// Sandbox profile and optional private `TMPDIR` for a conversation shell.
#[derive(Debug, Clone)]
pub struct ConversationSandbox {
    pub profile: Profile,
    pub tmpdir: Option<PathBuf>,
    _tmpdir_guard: Option<OwnedTmpDir>,
}

impl PartialEq for ConversationSandbox {
    fn eq(&self, other: &Self) -> bool {
        self.profile == other.profile && self.tmpdir == other.tmpdir
    }
}

impl Eq for ConversationSandbox {}

enum PrivateTmpMode {
    ComputeOnly,
    CreateUnmanaged,
    CreateManaged,
}

fn conversation_paths_inner(
    root: &Path,
    mode: PrivateTmpMode,
) -> Result<(ConversationPaths, Option<OwnedTmpDir>), String> {
    let root_cmp = canonicalize_or_missing(root)?;
    let common_dir = git_common_dir(root);
    let is_repo = common_dir.is_some();
    let main_cmp = match common_dir {
        Some(ref dir) if dir.file_name() == Some(std::ffi::OsStr::new(".git")) => {
            match dir.parent() {
                Some(main_root) => canonicalize_or_missing(main_root)?,
                None => root_cmp.clone(),
            }
        }
        _ => root_cmp.clone(),
    };
    let mut raw = vec![
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/folders"),
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/dev"),
    ];

    if let Some(tmp) = std::env::var_os("TMPDIR") {
        if !tmp.is_empty() {
            raw.push(PathBuf::from(tmp));
        }
    }

    push_home_grants(&mut raw);

    let mut allowed = Vec::with_capacity(raw.len() + 3);
    if is_repo {
        allowed.push(main_cmp.join(".wt").join("tasks"));
        allowed.push(main_cmp.join(".wt").join("scratch"));
    }
    let mut removed = false;
    for entry in raw {
        let entry_cmp = canonicalize_or_missing(&entry)?;
        if root_cmp.starts_with(&entry_cmp) || main_cmp.starts_with(&entry_cmp) {
            removed = true;
        } else {
            allowed.push(entry);
        }
    }

    let (tmpdir, created_tmpdir, tmpdir_guard) = if removed {
        let private_tmp = if is_repo {
            root_cmp
                .join(".wt")
                .join("tmp")
                .join(std::process::id().to_string())
        } else {
            let mut temp_grants = Vec::new();
            if let Some(tmp) = std::env::var_os("TMPDIR") {
                if !tmp.is_empty() {
                    temp_grants.push(PathBuf::from(tmp));
                }
            }
            temp_grants.push(PathBuf::from("/private/tmp"));
            temp_grants.push(PathBuf::from("/tmp"));
            temp_grants.push(PathBuf::from("/var/tmp"));

            let mut chosen = None;
            for grant in temp_grants {
                let grant_cmp = canonicalize_or_missing(&grant)?;
                if root_cmp.starts_with(&grant_cmp) || grant_cmp.starts_with(&root_cmp) {
                    continue;
                }
                if grant_cmp.is_dir() {
                    chosen = Some(grant_cmp);
                    break;
                }
            }
            let Some(grant) = chosen else {
                return Err(format!(
                    "cannot choose private temp directory for {}: no remaining writable temp directory",
                    root.display()
                ));
            };
            grant.join(format!("blyte-{}", std::process::id()))
        };
        let (created, guard) = match mode {
            PrivateTmpMode::ComputeOnly => (false, None),
            PrivateTmpMode::CreateUnmanaged => (
                create_unmanaged_private_temp_dir_in(private_tmpdir_refs(), &private_tmp)?,
                None,
            ),
            PrivateTmpMode::CreateManaged => acquire_private_temp_dir(&private_tmp)?,
        };
        allowed.push(private_tmp.clone());
        (Some(private_tmp), created, guard)
    } else {
        (None, false, None)
    };

    Ok((
        ConversationPaths {
            allowed,
            tmpdir,
            created_tmpdir,
        },
        tmpdir_guard,
    ))
}

/// Computes the writable directories for the `--converse` sandbox and creates a private temp
/// directory under `<root>/.wt/tmp/<pid>` whenever an ancestor of `root` (or `root` itself) had to
/// be removed from the default list.
pub fn conversation_paths(root: &Path) -> Result<ConversationPaths, String> {
    Ok(conversation_paths_inner(root, PrivateTmpMode::CreateUnmanaged)?.0)
}

/// Returns the writable directories allowed for the `--converse` sandboxed shell:
/// `.wt/tasks` and `.wt/scratch` under the main checkout, system temporary directories, and common
/// developer caches, excluding any entry that is `root` or an ancestor of it.
pub fn conversation_allowed(root: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(conversation_paths_inner(root, PrivateTmpMode::ComputeOnly)?
        .0
        .allowed)
}

fn path_exists(path: &Path) -> Result<bool, String> {
    match std::fs::metadata(path) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot check {}: {e}", path.display())),
    }
}

fn is_retryable_edit_summary(summary_path: &Path) -> Result<bool, String> {
    let raw = match std::fs::read_to_string(summary_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(true),
        Err(e) => return Err(format!("cannot check {}: {e}", summary_path.display())),
    };
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&raw) else {
        return Ok(false);
    };
    Ok(matches!(
        val.get("outcome").and_then(|v| v.as_str()),
        Some("gate_failed" | "review_findings" | "out_of_scope" | "error")
    ))
}

pub(crate) fn is_open_edit_worktree_id(
    wt_dir: &Path,
    id: &std::ffi::OsStr,
) -> Result<bool, String> {
    let mut edit_name = id.to_os_string();
    edit_name.push(".edit.json");
    let edit_marker = wt_dir.join(edit_name);
    if !path_exists(&edit_marker)? {
        return Ok(false);
    }
    let mut summary_name = id.to_os_string();
    summary_name.push(".json");
    let summary_marker = wt_dir.join(summary_name);
    if !is_retryable_edit_summary(&summary_marker)? {
        return Ok(false);
    }
    let worktree = wt_dir.join(id);
    match std::fs::metadata(&worktree) {
        Ok(m) => Ok(m.is_dir()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(format!("cannot check {}: {e}", worktree.display())),
    }
}

/// Returns the sorted worktree directories `<main_checkout>/.wt/<id>` for currently open direct
/// edits (where `<id>.edit.json` exists, `<id>.json` does not exist or records a retryable failure
/// outcome, and `<id>` is a directory).
pub fn open_edit_worktrees(main_checkout: &Path) -> Result<Vec<PathBuf>, String> {
    let wt_dir = main_checkout.join(".wt");
    let entries = match std::fs::read_dir(&wt_dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", wt_dir.display())),
    };
    let mut worktrees = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", wt_dir.display()))?;
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        let Some(id) = name_str.strip_suffix(".edit.json") else {
            continue;
        };
        if id.is_empty() {
            continue;
        }
        if is_open_edit_worktree_id(&wt_dir, std::ffi::OsStr::new(id))? {
            worktrees.push(wt_dir.join(id));
        }
    }
    worktrees.sort();
    Ok(worktrees)
}

#[cfg(target_os = "macos")]
fn allow_edit_worktrees(mut base: String, edit_worktrees: &[PathBuf]) -> String {
    for wt in edit_worktrees {
        let canon = wt.canonicalize().unwrap_or_else(|_| wt.to_path_buf());
        let escaped_wt = escape_path(&canon);
        let escaped_git = escape_path(&canon.join(".git"));
        base.push_str(&format!(
            r#"(allow file-write* (subpath "{escaped_wt}"))(deny file-write* (literal "{escaped_git}"))"#
        ));
    }
    base
}

/// Returns the `--converse` sandbox profile and optional private `TMPDIR` for the current platform.
pub fn conversation_sandbox(
    root: &Path,
    allow_read: &[PathBuf],
) -> Result<ConversationSandbox, String> {
    conversation_sandbox_net(root, allow_read, true)
}

/// Returns the `--converse` sandbox profile and optional private `TMPDIR` with network configuration.
pub fn conversation_sandbox_net(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
) -> Result<ConversationSandbox, String> {
    conversation_sandbox_with_edits(root, allow_read, network, &[])
}

#[cfg(not(target_os = "macos"))]
fn confine_linux_sandbox(
    write: Vec<PathBuf>,
    read: Vec<PathBuf>,
    allow_read: &[PathBuf],
    network: bool,
    existing_tmpdir: Option<PathBuf>,
    existing_tmpdir_guard: Option<OwnedTmpDir>,
) -> Result<ConversationSandbox, String> {
    let home = std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from);
    if let Some(home_path) = home.as_deref() {
        let cargo_dir = home_path.join(".cargo");
        if cargo_dir.is_dir() {
            for sub in ["registry", "git"] {
                let dir = cargo_dir.join(sub);
                std::fs::create_dir_all(&dir)
                    .map_err(|e| format!("cannot create {}: {e}", dir.display()))?;
            }
        }
    }

    let protected = protected_read_paths()?;
    let mut own_protected = Vec::new();
    if let Some(home_path) = home.as_deref() {
        own_protected.push(resolve_protected_prefix(
            &home_path.join(".config/blyte/env"),
        )?);
    }
    if let Some(dir) = surface_token_dir() {
        let resolved = resolve_protected_prefix(&dir)?;
        if !own_protected.contains(&resolved) {
            own_protected.push(resolved);
        }
    }

    let mut temp_dirs = vec![
        PathBuf::from("/tmp"),
        PathBuf::from("/var/tmp"),
        PathBuf::from("/private/tmp"),
        PathBuf::from("/private/var/folders"),
    ];
    let env_tmpdir = std::env::var_os("TMPDIR")
        .filter(|t| !t.is_empty())
        .map(PathBuf::from);
    if let Some(tmp) = env_tmpdir.as_ref() {
        temp_dirs.push(tmp.clone());
    }

    let mut carve_dirs = Vec::new();
    let mut write_protected = Vec::new();
    if let Some(home_path) = home.as_deref() {
        for sub in [
            ".cargo",
            ".gradle",
            ".m2",
            ".local",
            ".local/state",
            ".local/share",
            ".local/share/uv",
        ] {
            carve_dirs.push(home_path.join(sub));
        }
        for sub in PROTECTED_HOME_PATHS {
            write_protected.push(home_path.join(sub));
        }
    }

    let descend_dirs = [PathBuf::from("/var"), PathBuf::from("/opt")];
    let descend_stop: Vec<PathBuf> = home.into_iter().collect();

    let rules = grants::GrantRules {
        protected: &protected,
        own_protected: &own_protected,
        temp_dirs: &temp_dirs,
        carve_dirs: &carve_dirs,
        carve_write_excluded: &[],
        write_protected: &write_protected,
        descend_dirs: &descend_dirs,
        descend_stop: &descend_stop,
        user_allow_read: allow_read,
    };
    let mut confined = grants::confine_grants(write, read, &rules)?;

    let (tmpdir, tmpdir_guard) = if !confined.dropped_temp.is_empty() && existing_tmpdir.is_none() {
        let mut candidates = Vec::new();
        if let Some(tmp) = env_tmpdir {
            candidates.push(tmp);
        }
        candidates.push(PathBuf::from("/tmp"));
        candidates.push(PathBuf::from("/var/tmp"));
        let chosen = grants::choose_private_tmp(&candidates, &confined.dropped_temp, &protected)?;
        let (_, guard) = acquire_private_temp_dir(&chosen)?;
        confined.write.push(chosen.clone());
        (Some(chosen), guard)
    } else {
        (existing_tmpdir, existing_tmpdir_guard)
    };

    Ok(ConversationSandbox {
        profile: Profile::LandlockConfined {
            write: confined.write,
            read: confined.read,
            block_tcp: !network,
        },
        tmpdir,
        _tmpdir_guard: tmpdir_guard,
    })
}

/// Returns the `--converse` sandbox profile and optional private `TMPDIR` allowing writes in the
/// given open edit worktrees.
pub fn conversation_sandbox_with_edits(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
    edit_worktrees: &[PathBuf],
) -> Result<ConversationSandbox, String> {
    let (paths, tmpdir_guard) = conversation_paths_inner(root, PrivateTmpMode::CreateManaged)?;
    #[cfg(target_os = "macos")]
    {
        let deny_read = match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => read_denied(Path::new(&home)),
            _ => Vec::new(),
        };
        let base = deny_protected_home_writes(deny_state_blyte_write(allow_edit_worktrees(
            profile_with(root, &paths.allowed, &deny_read, allow_read),
            edit_worktrees,
        )));
        let profiled = if network {
            base
        } else {
            let socks = match std::env::var_os("HOME") {
                Some(home) if !home.is_empty() => docker_sockets(Path::new(&home)),
                _ => Vec::new(),
            };
            offline(base, &socks)
        };
        Ok(ConversationSandbox {
            profile: Profile::Seatbelt(deny_unix_sockets(profiled, &current_agent_sockets())),
            tmpdir: paths.tmpdir,
            _tmpdir_guard: tmpdir_guard,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let home = std::env::var_os("HOME");
        let home_path = home.as_ref().filter(|h| !h.is_empty()).map(Path::new);
        let mut extra_read = vec![root.to_path_buf()];
        if let Some(common_dir) = git_common_dir(root) {
            extra_read.push(common_dir);
        }
        let main_wt = main_checkout_root_checked(root)?.join(".wt");
        if main_wt.exists() {
            extra_read.push(main_wt);
        }
        extra_read.extend_from_slice(allow_read);
        let mut write = paths.allowed;
        write.extend(edit_worktrees.iter().cloned());
        let read = read_allowed(home_path, &extra_read);
        confine_linux_sandbox(write, read, allow_read, network, paths.tmpdir, tmpdir_guard)
    }
}

/// Builds the `--converse` sandbox including all currently open edit worktrees.
pub fn conversation_sandbox_for_open_edits(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
) -> Result<ConversationSandbox, String> {
    let main = main_checkout_root_checked(root)?;
    let edits = open_edit_worktrees(&main)?;
    conversation_sandbox_with_edits(root, allow_read, network, &edits)
}

/// Returns the `--converse` sandbox profile for the current platform.
pub fn conversation_profile(root: &Path, allow_read: &[PathBuf]) -> Result<Profile, String> {
    Ok(conversation_sandbox(root, allow_read)?.profile)
}

/// Returns the `--converse` sandbox profile with network configuration.
pub fn conversation_profile_net(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
) -> Result<Profile, String> {
    Ok(conversation_sandbox_net(root, allow_read, network)?.profile)
}

/// Builds the `--converse` sandbox profile including all currently open edit worktrees.
pub fn conversation_profile_for_open_edits(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
) -> Result<Profile, String> {
    Ok(conversation_sandbox_for_open_edits(root, allow_read, network)?.profile)
}

#[derive(Clone, PartialEq, Eq)]
struct ConversationProfileSnapshot {
    root: PathBuf,
    main_checkout: PathBuf,
    open_edits: Vec<PathBuf>,
    allow_read: Vec<PathBuf>,
    network: bool,
    main_wt_exists: bool,
    home: Option<std::ffi::OsString>,
    blyte_state_dir: Option<std::ffi::OsString>,
    xdg_state_home: Option<std::ffi::OsString>,
    tmpdir: Option<std::ffi::OsString>,
    #[cfg(target_os = "macos")]
    ssh_auth_sock: Option<std::ffi::OsString>,
    #[cfg(target_os = "macos")]
    pass_ssh_auth_sock: bool,
    #[cfg(not(target_os = "macos"))]
    home_cargo_is_dir: bool,
    cwd: Option<PathBuf>,
}

impl ConversationProfileSnapshot {
    fn capture(root: &Path, allow_read: &[PathBuf], network: bool) -> Result<Self, String> {
        let main_checkout = main_checkout_root_checked(root)?;
        let open_edits = open_edit_worktrees(&main_checkout)?;
        let main_wt_exists = main_checkout.join(".wt").exists();
        let home = std::env::var_os("HOME").filter(|v| !v.is_empty());
        let blyte_state_dir = std::env::var_os("BLYTE_STATE_DIR").filter(|v| !v.is_empty());
        let xdg_state_home = std::env::var_os("XDG_STATE_HOME").filter(|v| !v.is_empty());
        let tmpdir = std::env::var_os("TMPDIR").filter(|v| !v.is_empty());
        #[cfg(target_os = "macos")]
        let ssh_auth_sock = std::env::var_os("SSH_AUTH_SOCK").filter(|v| !v.is_empty());
        #[cfg(target_os = "macos")]
        let pass_ssh_auth_sock = crate::shell::is_pass_env("SSH_AUTH_SOCK");
        #[cfg(not(target_os = "macos"))]
        let home_cargo_is_dir = home
            .as_deref()
            .is_some_and(|h| Path::new(h).join(".cargo").is_dir());

        #[cfg(target_os = "macos")]
        let ssh_auth_sock_relative = ssh_auth_sock
            .as_deref()
            .is_some_and(|p| !Path::new(p).is_absolute());
        #[cfg(not(target_os = "macos"))]
        let ssh_auth_sock_relative = false;

        let needs_cwd = !root.is_absolute()
            || allow_read.iter().any(|p| !p.is_absolute())
            || [
                home.as_deref(),
                blyte_state_dir.as_deref(),
                xdg_state_home.as_deref(),
                tmpdir.as_deref(),
            ]
            .into_iter()
            .flatten()
            .any(|p| !Path::new(p).is_absolute())
            || ssh_auth_sock_relative;
        let cwd = if needs_cwd {
            Some(
                std::env::current_dir()
                    .map_err(|e| format!("cannot determine current directory: {e}"))?,
            )
        } else {
            None
        };

        Ok(Self {
            root: root.to_path_buf(),
            main_checkout,
            open_edits,
            allow_read: allow_read.to_vec(),
            network,
            main_wt_exists,
            home,
            blyte_state_dir,
            xdg_state_home,
            tmpdir,
            #[cfg(target_os = "macos")]
            ssh_auth_sock,
            #[cfg(target_os = "macos")]
            pass_ssh_auth_sock,
            #[cfg(not(target_os = "macos"))]
            home_cargo_is_dir,
            cwd,
        })
    }
}

/// Caches `--converse` sandbox profiles for open edits across calls until open edits or
/// sandbox-affecting environment inputs change.
pub struct ConversationProfileCache {
    root: PathBuf,
    allow_read: Vec<PathBuf>,
    network: bool,
    cached: Mutex<Option<(ConversationProfileSnapshot, Profile)>>,
    builds: std::sync::atomic::AtomicUsize,
}

impl ConversationProfileCache {
    /// Creates a cache for `conversation_profile_for_open_edits(root, allow_read, network)`.
    pub fn new(root: PathBuf, allow_read: Vec<PathBuf>, network: bool) -> Self {
        Self {
            root,
            allow_read,
            network,
            cached: Mutex::new(None),
            builds: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    /// Returns the cached profile if inputs are unchanged, or rebuilds and caches it.
    pub fn get_or_build(&self) -> Result<Profile, String> {
        let snapshot =
            ConversationProfileSnapshot::capture(&self.root, &self.allow_read, self.network)?;
        let mut guard = self
            .cached
            .lock()
            .map_err(|_| "conversation profile cache lock poisoned".to_string())?;
        if let Some((cached_snap, cached_profile)) = guard.as_ref() {
            if *cached_snap == snapshot {
                return Ok(cached_profile.clone());
            }
        }
        let built = conversation_sandbox_with_edits(
            &self.root,
            &self.allow_read,
            self.network,
            &snapshot.open_edits,
        )?
        .profile;
        self.builds
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        *guard = Some((snapshot, built.clone()));
        Ok(built)
    }

    /// Returns how many times the sandbox profile has been rebuilt.
    pub fn build_count(&self) -> usize {
        self.builds.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// Returns a [`crate::shell::ProfileBuilder`] backed by this cache.
    pub fn builder(self: &Arc<Self>) -> crate::shell::ProfileBuilder {
        let cache = Arc::clone(self);
        Arc::new(move || cache.get_or_build())
    }
}

/// Returns a [`crate::shell::ProfileBuilder`] that memoizes
/// [`conversation_profile_for_open_edits`] across unchanged open edits and sandbox environment.
pub fn cached_conversation_profile_builder(
    root: PathBuf,
    allow_read: Vec<PathBuf>,
    network: bool,
) -> crate::shell::ProfileBuilder {
    Arc::new(ConversationProfileCache::new(root, allow_read, network)).builder()
}

/// Returns the standard Unix socket paths used by Docker and container runtimes.
pub fn docker_sockets(home: &Path) -> Vec<PathBuf> {
    vec![
        PathBuf::from("/var/run/docker.sock"),
        home.join(".docker/run/docker.sock"),
        home.join(".colima/default/docker.sock"),
        home.join(".orbstack/run/docker.sock"),
    ]
}

/// Returns the Unix socket paths used by ssh and gpg agents, in order and without duplicates.
///
/// Includes `ssh_auth_sock` when given, followed by the standard gpg-agent and 1Password agent
/// socket paths under `home`. On Linux, Landlock does not control connecting to a Unix socket by
/// path, so only environment scrubbing (`SSH_AUTH_SOCK` and `SSH_AGENT_PID`) applies there.
pub fn agent_sockets(home: &Path, ssh_auth_sock: Option<&Path>) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(sock) = ssh_auth_sock {
        if !sock.as_os_str().is_empty() {
            out.push(sock.to_path_buf());
        }
    }
    for rel in [
        ".gnupg/S.gpg-agent.ssh",
        ".gnupg/S.gpg-agent",
        ".1password/agent.sock",
        "Library/Group Containers/2BUA8C4S2C.com.1password/t/agent.sock",
    ] {
        let path = home.join(rel);
        if !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

#[cfg(target_os = "macos")]
fn current_agent_sockets() -> Vec<PathBuf> {
    let ssh_auth_sock = if crate::shell::is_pass_env("SSH_AUTH_SOCK") {
        None
    } else {
        std::env::var_os("SSH_AUTH_SOCK")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    };
    match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => agent_sockets(Path::new(&home), ssh_auth_sock.as_deref()),
        _ => ssh_auth_sock.into_iter().collect(),
    }
}

fn deny_unix_sockets(mut profile: String, sockets: &[PathBuf]) -> String {
    if sockets.is_empty() {
        return profile;
    }
    let mut paths = Vec::new();
    for s in sockets {
        if !paths.contains(s) {
            paths.push(s.clone());
        }
        let canon = canonicalize_existing_prefix(s);
        if canon != *s && !paths.contains(&canon) {
            paths.push(canon);
        }
    }
    profile.push_str("(deny network-outbound");
    for p in paths {
        let escaped = escape_path(&p);
        profile.push_str(&format!(
            r#" (remote unix-socket (path-literal "{escaped}"))"#
        ));
    }
    profile.push(')');
    profile
}

/// Augments an SBPL profile string with network-denial rules, allowing loopback and unix sockets,
/// then denying the specified Docker unix sockets (and their canonicalised paths if different).
pub fn offline(mut profile: String, docker_sockets: &[PathBuf]) -> String {
    profile.push_str(
        r#"(deny network-outbound)(allow network-outbound (remote ip "localhost:*"))(allow network-outbound (remote unix-socket))"#,
    );
    deny_unix_sockets(profile, docker_sockets)
}

#[cfg(target_os = "macos")]
fn is_in_non_state_protected_home(real_path: &Path) -> bool {
    let in_blyte_state = state_blyte_dir().is_some_and(|state_dir| {
        let real_state = canonicalize_existing_prefix(&state_dir);
        real_path.starts_with(&real_state)
    }) || std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .is_some_and(|home| {
            let real_default_state =
                canonicalize_existing_prefix(&PathBuf::from(home).join(".local/state/blyte"));
            real_path.starts_with(&real_default_state)
        });
    !in_blyte_state
        && std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .is_some_and(|home| {
                let home_path = PathBuf::from(home);
                PROTECTED_HOME_PATHS.iter().any(|sub| {
                    let protected = canonicalize_existing_prefix(&home_path.join(sub));
                    real_path.starts_with(&protected)
                })
            })
}

fn isolated_wt_dirs(root: &Path, read_roots: &[PathBuf]) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut push_unique = |p: PathBuf| {
        if !dirs.contains(&p) {
            dirs.push(p);
        }
    };
    let real_root = canonicalize_existing_prefix(root);
    if let Some(parent) = real_root.parent() {
        if parent.file_name() == Some(std::ffi::OsStr::new(".wt")) {
            push_unique(parent.to_path_buf());
        }
    }
    for r in read_roots {
        let real_r = canonicalize_existing_prefix(r);
        let direct_wt = real_r.join(".wt");
        if direct_wt.is_dir()
            || (is_git_repository(&real_r) && main_checkout_root(&real_r) == real_r)
        {
            push_unique(direct_wt);
        }
    }
    dirs
}

#[cfg(target_os = "macos")]
fn finish_default_profile_base(root: &Path, mut profile: String) -> String {
    let real_root = canonicalize_existing_prefix(root);
    let is_scratch = state_blyte_dir().is_some_and(|state_dir| {
        let real_state = canonicalize_existing_prefix(&state_dir);
        is_run_scratch_workspace(&real_root, &real_state)
    });
    let reallow_root = is_scratch || is_in_non_state_protected_home(&real_root);
    if reallow_root {
        let escaped = escape_path(&real_root);
        profile.push_str(&format!(r#"(allow file-write* (subpath "{escaped}"))"#));
    }
    if let Some(common_dir) = git_common_dir(root) {
        let real_common = canonicalize_existing_prefix(&common_dir);
        let covered_by_root = reallow_root && real_common.starts_with(&real_root);
        if !covered_by_root && is_in_non_state_protected_home(&real_common) {
            let escaped = escape_path(&real_common);
            profile.push_str(&format!(r#"(allow file-write* (subpath "{escaped}"))"#));
        }
        for sub in ["hooks", "config"] {
            let escaped = escape_path(&canonicalize_existing_prefix(&real_common.join(sub)));
            profile.push_str(&format!(r#"(deny file-write* (subpath "{escaped}"))"#));
        }
    }
    for sccache_path in sccache_sandbox_paths(root) {
        let covered_by_root = reallow_root && sccache_path.starts_with(&real_root);
        if !covered_by_root && is_in_non_state_protected_home(&sccache_path) {
            let escaped = escape_path(&sccache_path);
            profile.push_str(&format!(r#"(allow file-write* (subpath "{escaped}"))"#));
        }
    }
    profile
}

#[cfg(target_os = "macos")]
fn default_profile_base(root: &Path, allow_read: &[PathBuf]) -> String {
    let deny_read = match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => read_denied(Path::new(&home)),
        _ => Vec::new(),
    };
    let profile = deny_protected_home_writes(deny_state_blyte_write(profile_with(
        root,
        &default_allowed(root),
        &deny_read,
        allow_read,
    )));
    finish_default_profile_base(root, profile)
}

#[cfg(target_os = "macos")]
fn research_profile_base(root: &Path, read_roots: &[PathBuf], allow_read: &[PathBuf]) -> String {
    let deny_read = match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => read_denied(Path::new(&home)),
        _ => Vec::new(),
    };
    let wt_dirs = isolated_wt_dirs(root, read_roots);
    let real_root = canonicalize_existing_prefix(root);
    let mut out = profile(&default_allowed(root));
    for wt in &wt_dirs {
        let escaped_wt = escape_path(wt);
        out.push_str(&format!(
            r#"(deny file-read-data (subpath "{escaped_wt}"))"#
        ));
    }
    for wt in &wt_dirs {
        let escaped_scratch = escape_path(&wt.join("scratch"));
        out.push_str(&format!(
            r#"(allow file-read-data (subpath "{escaped_scratch}"))"#
        ));
    }
    if wt_dirs.iter().any(|wt| real_root.starts_with(wt)) {
        let escaped_root = escape_path(&real_root);
        out.push_str(&format!(
            r#"(allow file-read-data (subpath "{escaped_root}"))"#
        ));
    }
    for path in &deny_read {
        let escaped = escape_subpath(path);
        out.push_str(&format!(r#"(deny file-read-data (subpath "{escaped}"))"#));
    }
    out.push_str(r##"(deny file-read-data (regex #"/\.env$"))"##);
    let escaped_ws = escape_subpath(root);
    for dir in TEMP_DOT_ENV_DIRS {
        out.push_str(&format!(
            r##"(allow file-read-data (require-all (subpath "{dir}") (require-not (subpath "{escaped_ws}")) (regex #"/\.env$")))"##
        ));
    }
    for path in allow_read {
        let escaped = escape_subpath(path);
        out.push_str(&format!(r#"(allow file-read-data (subpath "{escaped}"))"#));
    }
    let profile = deny_protected_home_writes(deny_state_blyte_write(out));
    finish_default_profile_base(root, profile)
}

/// Returns the default macOS sandbox profile.
///
/// Denies writes outside `default_allowed` and reads under credential stores.
#[cfg(target_os = "macos")]
fn default_profile(root: &Path, allow_read: &[PathBuf]) -> Profile {
    Profile::Seatbelt(deny_unix_sockets(
        default_profile_base(root, allow_read),
        &current_agent_sockets(),
    ))
}

/// Returns the default macOS sandbox profile with network configuration.
///
/// When `network` is true, returns the same profile as [`default_profile`].
/// When `network` is false, returns an offline profile denying outbound network connections.
#[cfg(target_os = "macos")]
fn default_profile_net(root: &Path, allow_read: &[PathBuf], network: bool) -> Profile {
    if network {
        return default_profile(root, allow_read);
    }
    let base = default_profile_base(root, allow_read);
    let socks = match std::env::var_os("HOME") {
        Some(home) if !home.is_empty() => docker_sockets(Path::new(&home)),
        _ => Vec::new(),
    };
    Profile::Seatbelt(deny_unix_sockets(
        offline(base, &socks),
        &current_agent_sockets(),
    ))
}

#[cfg(target_os = "macos")]
fn research_profile_net(
    root: &Path,
    read_roots: &[PathBuf],
    allow_read: &[PathBuf],
    network: bool,
) -> Profile {
    let base = research_profile_base(root, read_roots, allow_read);
    let profiled = if network {
        base
    } else {
        let socks = match std::env::var_os("HOME") {
            Some(home) if !home.is_empty() => docker_sockets(Path::new(&home)),
            _ => Vec::new(),
        };
        offline(base, &socks)
    };
    Profile::Seatbelt(deny_unix_sockets(profiled, &current_agent_sockets()))
}

/// Returns the default sandbox profile and optional private `TMPDIR` with network enabled.
pub fn default_sandbox(root: &Path, allow_read: &[PathBuf]) -> Result<ConversationSandbox, String> {
    default_sandbox_net(root, allow_read, true)
}

/// Returns the default sandbox profile and optional private `TMPDIR`.
pub fn default_sandbox_net(
    root: &Path,
    allow_read: &[PathBuf],
    network: bool,
) -> Result<ConversationSandbox, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(ConversationSandbox {
            profile: default_profile_net(root, allow_read, network),
            tmpdir: None,
            _tmpdir_guard: None,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let home = std::env::var_os("HOME");
        let home_path = home.as_ref().filter(|h| !h.is_empty()).map(Path::new);
        let write = default_allowed(root);
        let read = read_allowed(home_path, allow_read);
        confine_linux_sandbox(write, read, allow_read, network, None, None)
    }
}

/// Returns the `--research` sandbox profile and optional private `TMPDIR` with network enabled.
pub fn research_sandbox(
    root: &Path,
    read_roots: &[PathBuf],
    allow_read: &[PathBuf],
) -> Result<ConversationSandbox, String> {
    research_sandbox_net(root, read_roots, allow_read, true)
}

/// Returns the `--research` sandbox profile and optional private `TMPDIR`.
///
/// Isolates `.wt/` directories (logs, surfaces, tasks, sibling worktrees) for reads while keeping
/// the run's own scratch workspace `root` and `<repo>/.wt/scratch` readable.
pub fn research_sandbox_net(
    root: &Path,
    read_roots: &[PathBuf],
    allow_read: &[PathBuf],
    network: bool,
) -> Result<ConversationSandbox, String> {
    #[cfg(target_os = "macos")]
    {
        Ok(ConversationSandbox {
            profile: research_profile_net(root, read_roots, allow_read, network),
            tmpdir: None,
            _tmpdir_guard: None,
        })
    }
    #[cfg(not(target_os = "macos"))]
    {
        let home = std::env::var_os("HOME");
        let home_path = home.as_ref().filter(|h| !h.is_empty()).map(Path::new);
        let write = default_allowed(root);
        let wt_dirs = isolated_wt_dirs(root, read_roots);
        let mut extra_read = Vec::new();
        for r in read_roots {
            let real_r = canonicalize_existing_prefix(r);
            let child_wt = real_r.join(".wt");
            if wt_dirs.contains(&child_wt) && child_wt.exists() {
                push_carved_children(&real_r, &[".wt"], &mut extra_read);
                let scratch = child_wt.join("scratch");
                if scratch.exists() && !extra_read.contains(&scratch) {
                    extra_read.push(scratch);
                }
            } else if !extra_read.contains(r) {
                extra_read.push(r.clone());
            }
        }
        for wt in &wt_dirs {
            let scratch = wt.join("scratch");
            if scratch.exists() && !extra_read.contains(&scratch) {
                extra_read.push(scratch);
            }
        }
        for path in allow_read {
            if !extra_read.contains(path) {
                extra_read.push(path.clone());
            }
        }
        let read = read_allowed(home_path, &extra_read);
        confine_linux_sandbox(write, read, allow_read, network, None, None)
    }
}

/// Sets up Landlock sandbox rules in the child process before exec.
#[cfg(target_os = "linux")]
pub(crate) fn landlock_pre_exec(
    cmd: &mut std::process::Command,
    write: &[PathBuf],
    read: Option<&[PathBuf]>,
    block_tcp: bool,
) -> std::io::Result<()> {
    use landlock::{
        path_beneath_rules, Access, AccessFs, AccessNet, Ruleset, RulesetAttr, RulesetCreated,
        RulesetCreatedAttr, ABI,
    };
    use std::os::unix::process::CommandExt;
    use std::sync::Mutex;

    if block_tcp && landlock_abi() < 4 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "needs Linux 6.7 or later",
        ));
    }

    let mut ruleset = Ruleset::default()
        .handle_access(AccessFs::from_write(ABI::V5))
        .map_err(std::io::Error::other)?;

    if read.is_some() {
        ruleset = ruleset
            .handle_access(AccessFs::from_read(ABI::V5))
            .map_err(std::io::Error::other)?;
    }

    if block_tcp {
        ruleset = ruleset
            .handle_access(AccessNet::ConnectTcp)
            .map_err(std::io::Error::other)?;
    }

    let ruleset: RulesetCreated = ruleset.create().map_err(std::io::Error::other)?;

    let ruleset: RulesetCreated = match read {
        Some(read_paths) => ruleset
            .add_rules(path_beneath_rules(write, AccessFs::from_all(ABI::V5)))
            .map_err(std::io::Error::other)?
            .add_rules(path_beneath_rules(read_paths, AccessFs::from_read(ABI::V5)))
            .map_err(std::io::Error::other)?,
        None => ruleset
            .add_rules(path_beneath_rules(write, AccessFs::from_write(ABI::V5)))
            .map_err(std::io::Error::other)?,
    };

    let ruleset = Mutex::new(Some(ruleset));
    unsafe {
        cmd.pre_exec(move || {
            // SAFETY: In the child process after fork in a multi-threaded parent,
            // we must not allocate memory or use non-async-signal-safe functions.
            // On error return Err(std::io::Error::from_raw_os_error(libc::EPERM)),
            // never a formatted error.
            let mut guard = ruleset
                .lock()
                .map_err(|_| std::io::Error::from_raw_os_error(libc::EPERM))?;
            let r = guard
                .take()
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPERM))?;
            if r.restrict_self().is_err() {
                return Err(std::io::Error::from_raw_os_error(libc::EPERM));
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_edit_worktrees_empty_when_wt_missing() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(
            open_edit_worktrees(tmp.path()).unwrap(),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn open_edit_worktrees_sorted_and_filtered() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::create_dir_all(wt.join("B")).unwrap();
        std::fs::create_dir_all(wt.join("A")).unwrap();
        std::fs::create_dir_all(wt.join("Done")).unwrap();
        std::fs::create_dir_all(wt.join("NoMarker")).unwrap();
        std::fs::write(wt.join("NotADir"), "file\n").unwrap();

        std::fs::write(wt.join("B.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("A.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("Done.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("Done.json"), "{}\n").unwrap();
        std::fs::create_dir_all(wt.join("RetryGate")).unwrap();
        std::fs::write(wt.join("RetryGate.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("RetryGate.json"), "{\"outcome\":\"gate_failed\"}\n").unwrap();
        std::fs::create_dir_all(wt.join("RetryReview")).unwrap();
        std::fs::write(wt.join("RetryReview.edit.json"), "{}\n").unwrap();
        std::fs::write(
            wt.join("RetryReview.json"),
            "{\"outcome\":\"review_findings\"}\n",
        )
        .unwrap();
        std::fs::create_dir_all(wt.join("Verified")).unwrap();
        std::fs::write(wt.join("Verified.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("Verified.json"), "{\"outcome\":\"verified\"}\n").unwrap();
        std::fs::write(wt.join("MissingDir.edit.json"), "{}\n").unwrap();
        std::fs::write(wt.join("NotADir.edit.json"), "{}\n").unwrap();

        let got = open_edit_worktrees(tmp.path()).unwrap();
        assert_eq!(
            got,
            vec![
                wt.join("A"),
                wt.join("B"),
                wt.join("RetryGate"),
                wt.join("RetryReview"),
            ]
        );
    }

    #[test]
    fn open_edit_worktrees_errors_on_unreadable_wt() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt");
        std::fs::write(&wt, "not a directory\n").unwrap();
        let err = open_edit_worktrees(tmp.path()).unwrap_err();
        assert!(err.contains(&wt.display().to_string()), "{err}");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn conversation_profile_with_edits_denies_worktree_git() {
        let tmp = tempfile::tempdir().unwrap();
        let wt = tmp.path().join(".wt/E1");
        std::fs::create_dir_all(&wt).unwrap();
        let Profile::Seatbelt(sbpl) =
            conversation_sandbox_with_edits(tmp.path(), &[], false, std::slice::from_ref(&wt))
                .unwrap()
                .profile
        else {
            panic!("expected Seatbelt profile on macOS");
        };
        let canon = wt.canonicalize().unwrap();
        let escaped_wt = escape_path(&canon);
        let escaped_git = escape_path(&canon.join(".git"));
        let expected = format!(
            r#"(allow file-write* (subpath "{escaped_wt}"))(deny file-write* (literal "{escaped_git}"))"#
        );
        assert!(sbpl.contains(&expected), "{sbpl}");
    }

    #[test]
    fn linux_home_grants_carve_gradle_m2_and_local_share() {
        let home = tempfile::tempdir().unwrap();
        for dir in [
            ".gradle/caches",
            ".gradle/init.d",
            ".m2/repository",
            ".local/bin",
            ".local/lib",
            ".local/state/blyte",
            ".local/state/other",
            ".local/share/pnpm",
            ".local/share/uv/python",
            ".local/share/uv/tools",
            ".local/share/mise",
            ".local/share/pipx",
            ".local/share/keyrings",
            ".local/custom",
        ] {
            std::fs::create_dir_all(home.path().join(dir)).unwrap();
        }
        std::fs::write(home.path().join(".m2/settings.xml"), "<settings/>").unwrap();

        let mut allowed = Vec::new();
        push_linux_home_grants(home.path(), &mut allowed);

        for expected in [
            ".gradle/caches",
            ".m2/repository",
            ".local/state/other",
            ".local/share/pnpm",
            ".local/share/uv/python",
            ".local/custom",
            "go/pkg",
        ] {
            assert!(
                allowed.contains(&home.path().join(expected)),
                "expected {expected} in {allowed:?}"
            );
        }
        for excluded in [
            ".gradle",
            ".gradle/init.d",
            ".m2",
            ".m2/settings.xml",
            ".local",
            ".local/bin",
            ".local/lib",
            ".local/state",
            ".local/state/blyte",
            ".local/share",
            ".local/share/uv",
            ".local/share/uv/tools",
            ".local/share/mise",
            ".local/share/pipx",
            ".local/share/keyrings",
        ] {
            assert!(
                !allowed.contains(&home.path().join(excluded)),
                "{excluded} must not be in {allowed:?}"
            );
        }
    }

    fn panic_message(payload: Box<dyn std::any::Any + Send>) -> String {
        if let Some(msg) = payload.downcast_ref::<String>() {
            msg.clone()
        } else if let Some(msg) = payload.downcast_ref::<&str>() {
            (*msg).to_string()
        } else {
            "<non-string panic>".to_string()
        }
    }

    fn poison_private_tmpdir_refs(registry: &PrivateTmpDirRefs) {
        let poisoned = Arc::clone(registry);
        let _ = std::thread::spawn(move || {
            let _guard = poisoned.lock().expect("lock before poison");
            panic!("intentional private tmpdir refs poison");
        })
        .join();
    }

    #[test]
    fn normalize_and_retain_private_tmpdir_error_when_canonicalization_fails() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("missing-private-tmpdir");
        let err = normalize_private_tmpdir_key(&missing).unwrap_err();
        assert!(
            err.contains(&missing.display().to_string()),
            "expected missing path in error, got: {err}"
        );

        let registry: PrivateTmpDirRefs = Arc::new(Mutex::new(HashMap::new()));
        let retain_err = retain_private_temp_dir_in(&registry, &missing).unwrap_err();
        assert!(
            retain_err.contains(&missing.display().to_string()),
            "expected missing path in retain error, got: {retain_err}"
        );

        #[cfg(unix)]
        {
            let loop_a = tmp.path().join("loop-a");
            let loop_b = tmp.path().join("loop-b");
            std::os::unix::fs::symlink(&loop_b, &loop_a).unwrap();
            std::os::unix::fs::symlink(&loop_a, &loop_b).unwrap();
            let loop_err = normalize_private_tmpdir_key(&loop_a).unwrap_err();
            assert!(
                loop_err.contains(&loop_a.display().to_string()),
                "expected symlink loop path in error, got: {loop_err}"
            );
        }
    }

    #[test]
    fn private_tmpdir_registry_operations_fail_when_lock_is_poisoned() {
        let tmp = tempfile::tempdir().unwrap();
        let existing_dir = tmp.path().join("blyte-owned");
        let new_dir = tmp.path().join("blyte-uncreated");
        let registry: PrivateTmpDirRefs = Arc::new(Mutex::new(HashMap::new()));

        let (created, owned) = acquire_private_temp_dir_in(&registry, &existing_dir).unwrap();
        assert!(created);
        let owned = owned.expect("expected owned temp dir guard");
        assert!(existing_dir.is_dir());

        poison_private_tmpdir_refs(&registry);

        let acquire_err = acquire_private_temp_dir_in(&registry, &new_dir).unwrap_err();
        assert!(
            acquire_err.contains("private temp directory refcount lock")
                && acquire_err.contains("poisoned"),
            "unexpected acquire error: {acquire_err}"
        );
        assert!(!new_dir.exists());

        let retain_err = retain_private_temp_dir_in(&registry, &existing_dir).unwrap_err();
        assert!(
            retain_err.contains("private temp directory refcount lock")
                && retain_err.contains("poisoned"),
            "unexpected retain error: {retain_err}"
        );

        let unmanaged_err = create_unmanaged_private_temp_dir_in(&registry, &new_dir).unwrap_err();
        assert!(
            unmanaged_err.contains("private temp directory refcount lock")
                && unmanaged_err.contains("poisoned"),
            "unexpected unmanaged create error: {unmanaged_err}"
        );
        assert!(!new_dir.exists());

        let try_clone_err = owned.try_clone().unwrap_err();
        assert!(
            try_clone_err.contains("private temp directory refcount lock")
                && try_clone_err.contains("poisoned"),
            "unexpected try_clone error: {try_clone_err}"
        );

        let clone_panic =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| owned.clone())).unwrap_err();
        let clone_msg = panic_message(clone_panic);
        assert!(
            clone_msg.contains("private temp directory refcount lock")
                && clone_msg.contains("poisoned"),
            "unexpected clone panic: {clone_msg}"
        );

        let release_err = owned.release().unwrap_err();
        assert!(
            release_err.contains("private temp directory refcount lock")
                && release_err.contains("poisoned"),
            "unexpected release error: {release_err}"
        );

        let drop_panic =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drop(owned))).unwrap_err();
        let drop_msg = panic_message(drop_panic);
        assert!(
            drop_msg.contains("private temp directory refcount lock")
                && drop_msg.contains("poisoned"),
            "unexpected drop panic: {drop_msg}"
        );
        assert!(existing_dir.is_dir());
    }

    #[test]
    fn is_blocked_wt_read_allows_wt_scratch_and_blocks_other_wt_entries() {
        let repo = Path::new("/repo");
        assert!(!is_blocked_wt_read(Path::new("/repo/src/lib.rs"), repo));
        assert!(!is_blocked_wt_read(Path::new("/repo/.wt/scratch"), repo));
        assert!(!is_blocked_wt_read(
            Path::new("/repo/.wt/scratch/bench/a.rs"),
            repo
        ));
        assert!(is_blocked_wt_read(Path::new("/repo/.wt"), repo));
        assert!(is_blocked_wt_read(
            Path::new("/repo/.wt/surfaces/s1/entries.jsonl"),
            repo
        ));
        assert!(is_blocked_wt_read(Path::new("/repo/.wt/tasks/T1.md"), repo));
        assert!(is_blocked_wt_read(Path::new("/repo/.wt/OTHER.log"), repo));
        assert!(is_blocked_wt_read(
            Path::new("/repo/.wt/OTHER/src/a.rs"),
            repo
        ));
        assert!(!is_blocked_wt_read(
            Path::new("/repo/.wt/surfaces/s1/attachments/img.png"),
            Path::new("/repo/.wt/surfaces/s1/attachments")
        ));
    }

    #[test]
    fn research_sandbox_isolates_wt_while_allowing_wt_scratch_and_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let ws = repo.join(".wt/R1");
        let scratch = repo.join(".wt/scratch");
        let surfaces = repo.join(".wt/surfaces/s1");
        let src = repo.join("src");
        std::fs::create_dir_all(&ws).unwrap();
        std::fs::create_dir_all(&scratch).unwrap();
        std::fs::create_dir_all(&surfaces).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        assert!(std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&repo)
            .status()
            .unwrap()
            .success());

        let sb = research_sandbox_net(&ws, std::slice::from_ref(&repo), &[], true).unwrap();
        let wt_canon = repo.join(".wt").canonicalize().unwrap();
        let scratch_canon = scratch.canonicalize().unwrap();
        let ws_canon = ws.canonicalize().unwrap();
        let src_canon = src.canonicalize().unwrap();

        match sb.profile {
            Profile::Seatbelt(sbpl) => {
                let deny_wt = format!(
                    r#"(deny file-read-data (subpath "{}"))"#,
                    escape_path(&wt_canon)
                );
                let allow_scratch = format!(
                    r#"(allow file-read-data (subpath "{}"))"#,
                    escape_path(&scratch_canon)
                );
                let allow_ws = format!(
                    r#"(allow file-read-data (subpath "{}"))"#,
                    escape_path(&ws_canon)
                );
                let deny_env = r##"(deny file-read-data (regex #"/\.env$"))"##;
                let deny_wt_idx = sbpl.find(&deny_wt).expect("deny .wt rule present");
                let allow_scratch_idx = sbpl
                    .find(&allow_scratch)
                    .expect("allow .wt/scratch rule present");
                let allow_ws_idx = sbpl.find(&allow_ws).expect("allow workspace rule present");
                let deny_env_idx = sbpl.find(deny_env).expect("deny .env rule present");
                assert!(deny_wt_idx < allow_scratch_idx, "{sbpl}");
                assert!(deny_wt_idx < allow_ws_idx, "{sbpl}");
                assert!(allow_scratch_idx < deny_env_idx, "{sbpl}");
                assert!(
                    !sbpl.contains(&format!(
                        r#"(allow file-write* (subpath "{}"))"#,
                        escape_path(&scratch_canon)
                    )),
                    "research sandbox must not allow writes to .wt/scratch: {sbpl}"
                );
            }
            Profile::LandlockConfined { read, write, .. } => {
                let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
                assert!(read.iter().any(|p| canon(p) == scratch_canon), "{read:?}");
                assert!(read.iter().any(|p| canon(p) == src_canon), "{read:?}");
                assert!(!read.iter().any(|p| canon(p) == wt_canon), "{read:?}");
                assert!(
                    !read
                        .iter()
                        .any(|p| canon(p) == repo.canonicalize().unwrap()),
                    "{read:?}"
                );
                assert!(
                    !write.iter().any(|p| canon(p) == scratch_canon),
                    "{write:?}"
                );
            }
            other => panic!("unexpected profile: {other:?}"),
        }
    }
}
