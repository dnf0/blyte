//! `blyte dispatch` and `blyte review` commands.

use blyte_provider::health::{
    check_provider_health, HealthTarget, ProviderHealthConfig, ProviderHealthStatus,
    DEFAULT_HEALTH_TIMEOUT,
};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::cli::{DispatchArgs, ReviewArgs};

/// Environment variable that disables the pre-dispatch provider auth health check when truthy.
pub const SKIP_AUTH_HEALTH_CHECK_ENV: &str = "BLYTE_SKIP_AUTH_HEALTH_CHECK";

/// Returns `true` when `raw` points at a loopback or local mock HTTP endpoint.
pub fn is_local_mock_endpoint(raw: &str) -> bool {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return false;
    }
    let after_scheme = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
        .unwrap_or(trimmed);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map(|(_, hp)| hp)
        .unwrap_or(authority);
    let host = if let Some(rest) = host_port.strip_prefix('[') {
        rest.split(']').next().unwrap_or("")
    } else {
        host_port.split(':').next().unwrap_or("")
    };
    let lower = host.to_ascii_lowercase();
    if lower == "localhost" || lower == "::1" || lower == "0.0.0.0" {
        return true;
    }
    if let Ok(ip) = lower.parse::<std::net::IpAddr>() {
        return ip.is_loopback() || ip.is_unspecified();
    }
    false
}

fn env_var_truthy(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

fn resolve_effective_model(model: Option<&str>) -> Option<String> {
    model
        .map(str::trim)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .or_else(|| {
            std::env::var("BLYTE_MODEL")
                .ok()
                .map(|m| m.trim().to_string())
                .filter(|m| !m.is_empty())
        })
}

fn is_mock_endpoint_for_target(target: HealthTarget) -> bool {
    match target {
        HealthTarget::OpenAi => std::env::var("OPENAI_BASE_URL")
            .ok()
            .is_some_and(|u| is_local_mock_endpoint(&u)),
        HealthTarget::Ollama => std::env::var("OLLAMA_HOST")
            .ok()
            .is_some_and(|u| is_local_mock_endpoint(&u)),
        _ => false,
    }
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
            out.push_str("[REDACTED]");
            rest = &after[token_len..];
        } else {
            out.push_str(prefix);
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn redact_auth_secrets(text: &str) -> String {
    let mut out = text.to_string();
    for prefix in ["ya29.", "Bearer ", "bearer ", "sk-", "AIza", "ghp_", "gho_"] {
        out = redact_token_prefix(&out, prefix);
    }
    out
}

/// Evaluates a [`ProviderHealthStatus`] to decide whether `blyte dispatch` should fast-fail
/// before creating a worktree, branch, or `.wt/<id>.start.json` record.
pub fn evaluate_pre_dispatch_health(
    status: &ProviderHealthStatus,
    explicit_model: bool,
) -> Result<(), String> {
    match status {
        ProviderHealthStatus::Healthy | ProviderHealthStatus::ConnectivityError { .. } => Ok(()),
        ProviderHealthStatus::AuthExpired {
            provider,
            message,
            recovery_command,
        } => {
            let safe_msg = redact_auth_secrets(message);
            let detail = match recovery_command {
                Some(cmd) if !cmd.trim().is_empty() && !safe_msg.contains(cmd.trim()) => {
                    format!("{safe_msg}; run `{}`", cmd.trim())
                }
                _ => safe_msg,
            };
            Err(format!(
                "provider auth check failed for {provider}: {detail}"
            ))
        }
        ProviderHealthStatus::Misconfigured { provider, message } => {
            if !explicit_model {
                return Ok(());
            }
            let safe_msg = redact_auth_secrets(message);
            Err(format!(
                "provider configuration check failed for {provider}: {safe_msg}"
            ))
        }
    }
}

/// Runs the pre-dispatch provider auth health check using a caller-supplied health probe closure.
pub fn check_pre_dispatch_auth_with<F>(model: Option<&str>, check: F) -> Result<(), String>
where
    F: FnOnce(ProviderHealthConfig, Duration) -> ProviderHealthStatus,
{
    if env_var_truthy(SKIP_AUTH_HEALTH_CHECK_ENV) {
        return Ok(());
    }
    let effective_model = resolve_effective_model(model);
    let config = ProviderHealthConfig::from_model(effective_model.as_deref());
    if is_mock_endpoint_for_target(config.target) {
        return Ok(());
    }
    let status = check(config, DEFAULT_HEALTH_TIMEOUT);
    evaluate_pre_dispatch_health(&status, effective_model.is_some())
}

/// Runs the deterministic pre-dispatch provider auth health check for `blyte dispatch`.
pub fn check_pre_dispatch_auth(model: Option<&str>) -> Result<(), String> {
    check_pre_dispatch_auth_with(model, check_provider_health)
}

pub const DEFAULT_MAX_COST_USD: f64 = 25.0;

/// Default maximum disk size for the repo-local `sccache` directory under `.wt/sccache`.
pub const DEFAULT_SCCACHE_CACHE_SIZE: &str = "10G";

/// Safe upper bound for Unix domain socket paths (below macOS's 104-byte `sun_path` limit).
pub const MAX_UNIX_SOCKET_PATH_BYTES: usize = 100;

/// Computes the default `CARGO_BUILD_JOBS` cap for a host with `cpus` logical CPUs.
///
/// Uses `max(2, cpus / 2)` on multi-core hosts and `1` on single-core hosts so background
/// builds leave half the machine responsive for interactive desktop work.
pub fn default_cargo_build_jobs_for_cpus(cpus: usize) -> usize {
    if cpus <= 1 {
        1
    } else {
        (cpus / 2).max(2)
    }
}

fn host_cpu_count() -> usize {
    match std::thread::available_parallelism() {
        Ok(n) => n.get(),
        Err(_) => 1,
    }
}

/// Resolves the `CARGO_BUILD_JOBS` value to apply when neither `[dispatch.env]` nor the caller
/// environment already specifies a non-empty `CARGO_BUILD_JOBS`.
pub fn resolve_cargo_build_jobs(
    explicit_env: &std::collections::BTreeMap<String, String>,
    caller_val: Option<&std::ffi::OsStr>,
    cpus: usize,
) -> Option<String> {
    if explicit_env
        .get("CARGO_BUILD_JOBS")
        .is_some_and(|v| !v.is_empty())
    {
        return None;
    }
    if caller_val.is_some_and(|v| !v.is_empty()) {
        return None;
    }
    Some(default_cargo_build_jobs_for_cpus(cpus).to_string())
}

fn fnv1a_64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn canonical_or_original(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canon) => canon,
        Err(_) => path.to_path_buf(),
    }
}

/// Computes a per-worktree Unix domain socket path for the repo-local `sccache` daemon.
///
/// Prefers `<sccache_dir>/s-<hash>.sock` when it fits within [`MAX_UNIX_SOCKET_PATH_BYTES`],
/// falling back to `/tmp/blyte-sccache-<hash>.sock` for long repository paths on macOS.
pub fn sccache_socket_path(sccache_dir: &Path, worktree_dir: &Path) -> PathBuf {
    let wt_canon = canonical_or_original(worktree_dir);
    let dir_canon = canonical_or_original(sccache_dir);
    let wt_hash = fnv1a_64(wt_canon.as_os_str().as_encoded_bytes()) as u32;
    let candidate = sccache_dir.join(format!("s-{wt_hash:08x}.sock"));
    if candidate.as_os_str().as_encoded_bytes().len() <= MAX_UNIX_SOCKET_PATH_BYTES {
        return candidate;
    }
    let mut combined = Vec::new();
    combined.extend_from_slice(dir_canon.as_os_str().as_encoded_bytes());
    combined.push(0);
    combined.extend_from_slice(wt_canon.as_os_str().as_encoded_bytes());
    let full_hash = fnv1a_64(&combined);
    PathBuf::from(format!("/tmp/blyte-sccache-{full_hash:016x}.sock"))
}

/// Searches `path_var` for an executable `sccache` binary.
pub fn find_sccache_in_path(path_var: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    let path_var = path_var?;
    let exe_name = if cfg!(windows) {
        "sccache.exe"
    } else {
        "sccache"
    };
    for dir in std::env::split_paths(path_var) {
        let candidate = dir.join(exe_name);
        let Ok(meta) = std::fs::metadata(&candidate) else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            if meta.permissions().mode() & 0o111 == 0 {
                continue;
            }
        }
        return Some(candidate);
    }
    None
}

/// Searches the current process `PATH` for an executable `sccache` binary.
pub fn find_sccache_on_path() -> Option<PathBuf> {
    find_sccache_in_path(std::env::var_os("PATH").as_deref())
}

/// Resolved repo-local `sccache` configuration for a build subprocess.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SccacheConfig {
    pub rustc_wrapper: PathBuf,
    pub cargo_incremental: String,
    pub sccache_dir: PathBuf,
    pub sccache_server_uds: Option<PathBuf>,
    pub sccache_cache_size: Option<String>,
}

impl SccacheConfig {
    /// Returns the environment variable pairs to apply to the child process.
    pub fn env_pairs(&self) -> Vec<(String, String)> {
        let mut pairs = vec![
            (
                "RUSTC_WRAPPER".to_string(),
                self.rustc_wrapper.to_string_lossy().into_owned(),
            ),
            (
                "CARGO_INCREMENTAL".to_string(),
                self.cargo_incremental.clone(),
            ),
            (
                "SCCACHE_DIR".to_string(),
                self.sccache_dir.to_string_lossy().into_owned(),
            ),
        ];
        if let Some(ref uds) = self.sccache_server_uds {
            pairs.push((
                "SCCACHE_SERVER_UDS".to_string(),
                uds.to_string_lossy().into_owned(),
            ));
        }
        if let Some(ref size) = self.sccache_cache_size {
            pairs.push(("SCCACHE_CACHE_SIZE".to_string(), size.clone()));
        }
        pairs
    }
}

/// Resolves repo-local `sccache` environment settings for `main_checkout` and `worktree_dir`.
///
/// Auto-activates only when `sccache_bin` is `Some`, `BLYTE_NO_SCCACHE` is not `"1"`, and
/// `RUSTC_WRAPPER` is not already explicitly set in `explicit_env` or `caller_env`.
pub fn resolve_sccache_config(
    main_checkout: &Path,
    worktree_dir: &Path,
    explicit_env: &std::collections::BTreeMap<String, String>,
    caller_env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    sccache_bin: Option<PathBuf>,
) -> Option<SccacheConfig> {
    let disabled = explicit_env
        .get("BLYTE_NO_SCCACHE")
        .is_some_and(|v| v == "1")
        || caller_env("BLYTE_NO_SCCACHE").is_some_and(|v| v == "1");
    if disabled {
        return None;
    }
    let has_wrapper = explicit_env
        .get("RUSTC_WRAPPER")
        .is_some_and(|v| !v.is_empty())
        || caller_env("RUSTC_WRAPPER").is_some_and(|v| !v.is_empty());
    if has_wrapper {
        return None;
    }
    let rustc_wrapper = sccache_bin?;
    let sccache_dir = main_checkout.join(".wt").join("sccache");
    let sccache_server_uds = cfg!(unix).then(|| sccache_socket_path(&sccache_dir, worktree_dir));
    let has_cache_size = explicit_env
        .get("SCCACHE_CACHE_SIZE")
        .is_some_and(|v| !v.is_empty())
        || caller_env("SCCACHE_CACHE_SIZE").is_some_and(|v| !v.is_empty());
    let sccache_cache_size = if has_cache_size {
        None
    } else {
        Some(DEFAULT_SCCACHE_CACHE_SIZE.to_string())
    };
    Some(SccacheConfig {
        rustc_wrapper,
        cargo_incremental: "0".to_string(),
        sccache_dir,
        sccache_server_uds,
        sccache_cache_size,
    })
}

/// Applies bounded default `CARGO_BUILD_JOBS` and optional repo-local `sccache` settings to `cmd`.
///
/// Repo-local `.wt/sccache` activation requires an existing `.wt/` directory under `main_checkout`,
/// so in-place runs in non-git folders without `.wt/` do not create `.wt/`.
pub fn apply_build_politeness_and_sccache(
    cmd: &mut Command,
    main_checkout: &Path,
    worktree_dir: &Path,
    explicit_env: &std::collections::BTreeMap<String, String>,
    enable_sccache: bool,
) -> Option<SccacheConfig> {
    apply_build_politeness_and_sccache_with(
        cmd,
        main_checkout,
        worktree_dir,
        explicit_env,
        enable_sccache,
        &|k| std::env::var_os(k),
        find_sccache_on_path(),
    )
}

/// Applies bounded default `CARGO_BUILD_JOBS` and optional repo-local `sccache` settings to `cmd`
/// using explicit caller environment lookup and `sccache` binary path.
pub fn apply_build_politeness_and_sccache_with(
    cmd: &mut Command,
    main_checkout: &Path,
    worktree_dir: &Path,
    explicit_env: &std::collections::BTreeMap<String, String>,
    enable_sccache: bool,
    caller_env: &dyn Fn(&str) -> Option<std::ffi::OsString>,
    sccache_bin: Option<PathBuf>,
) -> Option<SccacheConfig> {
    if let Some(jobs) = resolve_cargo_build_jobs(
        explicit_env,
        caller_env("CARGO_BUILD_JOBS").as_deref(),
        host_cpu_count(),
    ) {
        cmd.env("CARGO_BUILD_JOBS", jobs);
    }
    if !enable_sccache || !main_checkout.join(".wt").is_dir() {
        return None;
    }
    let cfg = resolve_sccache_config(
        main_checkout,
        worktree_dir,
        explicit_env,
        caller_env,
        sccache_bin,
    )?;
    if let Err(err) = std::fs::create_dir_all(&cfg.sccache_dir) {
        eprintln!(
            "blyte: warning: could not create sccache directory {}: {err}; continuing without sccache",
            cfg.sccache_dir.display()
        );
        return None;
    }
    for (k, v) in cfg.env_pairs() {
        cmd.env(k, v);
    }
    Some(cfg)
}

/// Stops the per-worktree `sccache` daemon if its socket exists and removes any stale socket file.
pub(crate) fn stop_sccache_server(cfg: &SccacheConfig) {
    let Some(ref sock) = cfg.sccache_server_uds else {
        return;
    };
    if !sock.exists() {
        return;
    }
    let _ = Command::new(&cfg.rustc_wrapper)
        .arg("--stop-server")
        .env("SCCACHE_DIR", &cfg.sccache_dir)
        .env("SCCACHE_SERVER_UDS", sock)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status();
    let _ = std::fs::remove_file(sock);
}

pub(crate) fn resolve_max_cost(flag: Option<f64>, config: Option<f64>) -> f64 {
    match flag.or(config) {
        Some(v) => v,
        None => DEFAULT_MAX_COST_USD,
    }
}

pub const DISPATCH_RULES: &str = r#"Rules:
- Read the code before changing it. Stay within the task; if it is already satisfied or differs in scope, do what is needed and say so at the top of your report.
- Write no comments in code except doc comments (///, //!, /** */) and tool directives (noqa, eslint-disable, SAFETY:).
- Never copy, link or use a dependency environment from outside the worktree (.venv, node_modules, site-packages, external caches). If it cannot be built here, stop and say so.
- Do not push, open pull requests, or read secrets. Commit locally before stopping, with the task's exact commit message (or a conventional one).
- Do not run the full test suite or full check yourself — run only tests for your change and quick checks; the gate runs the full check when you stop.
- Finish with a short report: what you changed, what you ran, and any deviations."#;

pub const DISPATCH_RULES_NO_COMMENTS: &str = r#"Rules:
- Read the code before changing it. Stay within the task; if it is already satisfied or differs in scope, do what is needed and say so at the top of your report.
- Never copy, link or use a dependency environment from outside the worktree (.venv, node_modules, site-packages, external caches). If it cannot be built here, stop and say so.
- Do not push, open pull requests, or read secrets. Commit locally before stopping, with the task's exact commit message (or a conventional one).
- Do not run the full test suite or full check yourself — run only tests for your change and quick checks; the gate runs the full check when you stop.
- Finish with a short report: what you changed, what you ran, and any deviations."#;

/// Writes a start record as pretty JSON plus a newline, through a temporary file renamed
/// into place, so a concurrent reader never sees a partly written file.
pub fn write_start_record(
    path: &std::path::Path,
    value: &serde_json::Value,
) -> std::io::Result<()> {
    let mut json = serde_json::to_string_pretty(value).map_err(std::io::Error::other)?;
    json.push('\n');
    let mut tmp_name = path.as_os_str().to_os_string();
    tmp_name.push(".tmp");
    let tmp_path = std::path::PathBuf::from(tmp_name);
    std::fs::write(&tmp_path, json)?;
    std::fs::rename(&tmp_path, path)
}

struct StartRecordGuard {
    path: PathBuf,
    armed: bool,
}

impl Drop for StartRecordGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

struct PreSpawnWorktreeGuard {
    root: PathBuf,
    worktree_dir: PathBuf,
    branch: Option<String>,
    armed: bool,
}

impl Drop for PreSpawnWorktreeGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(ref branch) = self.branch {
            let _ = Command::new("git")
                .args(["worktree", "remove", "--force"])
                .arg(&self.worktree_dir)
                .current_dir(&self.root)
                .output();
            if self.worktree_dir.exists() {
                let _ = std::fs::remove_dir_all(&self.worktree_dir);
            }
            let _ = Command::new("git")
                .args(["worktree", "prune"])
                .current_dir(&self.root)
                .output();
            let _ = Command::new("git")
                .args(["branch", "-D", branch])
                .current_dir(&self.root)
                .output();
        } else if self.worktree_dir.exists() {
            let _ = std::fs::remove_dir_all(&self.worktree_dir);
        }
    }
}

pub fn wrap_task(task: &str) -> String {
    wrap_task_with_comments(task, true)
}

pub fn wrap_task_with_comments(task: &str, include_comments_rule: bool) -> String {
    let rules = if include_comments_rule {
        DISPATCH_RULES
    } else {
        DISPATCH_RULES_NO_COMMENTS
    };
    format!(
        "You are implementing exactly one task. Your working directory is a git worktree on its own branch; work only there.\n\n{}\n\n{}",
        task.trim(),
        rules
    )
}

pub fn no_gpgsign_env(existing_params: Option<&str>) -> (&'static str, String) {
    let entry = "'commit.gpgsign=false'";
    let value = match existing_params.map(str::trim).filter(|v| !v.is_empty()) {
        Some(prev) => format!("{prev} {entry}"),
        None => entry.to_string(),
    };
    ("GIT_CONFIG_PARAMETERS", value)
}

pub const RESEARCH_RULES: &str = r#"Rules:
- Read-only: change no files except `report.md` in your working directory, run no state-changing git commands, and do not build, install, push, or write to services.
- Use `read`, `grep`, and `glob` with absolute paths under the repository (`path` set to the repo's absolute path); use `bash` only when they cannot do what you need.
- Cite every claim with `path:line`. Quote code with `<<quote /absolute/path:N-M>>` on its own line (max 200 lines) rather than retyping it.
- The check verifies `report.md`: every `path:line` must exist, and every code block must match the `path:N-M` cited on the line before it unless tagged ```bash, ```text, or ```proposed.
- Start `report.md` after your first findings and update it as you go; when done, stop calling tools and reply with a one-line summary."#;

pub fn wrap_research(question: &str, root: &Path) -> String {
    format!(
        "READ-ONLY RESEARCH TASK. The code to research is under {}: read it there by absolute path.\n\n{}\n\n{}",
        root.display(),
        question.trim(),
        RESEARCH_RULES
    )
}

pub fn comment_step(exe: &std::path::Path, base_sha: &str) -> String {
    let escaped = exe.display().to_string().replace('\'', r"'\''");
    format!("'{escaped}' comments --base {base_sha}")
}

pub fn gate_with_comment_step(gate: &str, step: &str) -> String {
    if gate.lines().all(|l| l.trim().is_empty()) {
        gate.to_string()
    } else {
        format!("{step}\n{gate}")
    }
}

pub fn gate_with_base_sha(gate: &str, base_sha: &str) -> String {
    let sha = base_sha.trim();
    if sha.is_empty() || gate.trim().is_empty() {
        return gate.to_string();
    }
    let escaped = sha.replace('\'', r"'\''");
    gate.lines()
        .map(|line| {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                String::new()
            } else {
                format!("export BLYTE_BASE_SHA='{escaped}'; {trimmed}")
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

pub fn implementer_gate_and_base_env<'a>(
    gate: &str,
    base_sha: Option<&'a str>,
    base_check_dir: Option<&Path>,
) -> (String, Option<&'a str>) {
    match base_sha.map(str::trim).filter(|s| !s.is_empty()) {
        Some(sha) if base_check_dir.is_some() => (gate.to_string(), Some(sha)),
        Some(sha) => (gate_with_base_sha(gate, sha), Some(sha)),
        None => (gate.to_string(), None),
    }
}

pub fn quick_steps(gate: &str) -> Option<String> {
    let lines: Vec<&str> = gate
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if lines.len() < 2 {
        return None;
    }
    let quick: Vec<&str> = lines[..lines.len() - 1]
        .iter()
        .copied()
        .filter(|s| !(s.contains("cargo clippy") && s.contains("--all-targets")))
        .collect();
    if quick.is_empty() {
        return None;
    }
    let steps = quick
        .iter()
        .map(|s| format!("`{s}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "The check's quick steps, to run yourself before you stop: {steps}. The last step, the full run, happens at the gate."
    ))
}

pub fn dispatch_outcome(report_outcome: &str, commits: usize) -> &'static str {
    match report_outcome {
        "verified" => {
            if commits == 0 {
                "no_changes"
            } else {
                "verified"
            }
        }
        "gate_failed" => "gate_failed",
        "budget_exhausted" => "budget_exhausted",
        "blocked" => "blocked",
        "error" => "error",
        _ => "error",
    }
}

pub fn exit_code(outcome: &str) -> i32 {
    match outcome {
        "verified" | "finished" => 0,
        "no_changes" => 4,
        "blocked" => 5,
        _ => 1,
    }
}

pub fn summary_error(outcome: &str, error: Option<&str>) -> Option<String> {
    let err = error?;
    if outcome == "blocked" {
        err.lines().next().map(String::from)
    } else {
        Some(err.to_string())
    }
}

/// Bounds a gate failure entry for `.wt/<id>.json`, keeping its first line and tail.
pub fn cut_summary_gate_failure(s: &str) -> String {
    const MAX_CHARS: usize = 4_000;
    const FIRST_LINE_MAX: usize = 200;

    let total_chars = s.chars().count();
    if total_chars <= MAX_CHARS {
        return s.to_string();
    }

    let first_line = s.lines().next().unwrap_or("");
    let head_end = first_line
        .char_indices()
        .nth(FIRST_LINE_MAX)
        .map(|(i, _)| i)
        .unwrap_or(first_line.len());
    let head = &first_line[..head_end];
    let head_chars = head.chars().count();

    let tail_budget = MAX_CHARS.saturating_sub(head_chars);
    let tail_start_byte = s
        .char_indices()
        .nth(total_chars.saturating_sub(tail_budget))
        .map(|(i, _)| i)
        .unwrap_or(s.len());
    let tail_cand = &s[tail_start_byte..];
    let tail = if tail_start_byte > 0 && s.as_bytes()[tail_start_byte - 1] == b'\n' {
        tail_cand
    } else if let Some(idx) = tail_cand.find('\n') {
        let after = &tail_cand[idx + 1..];
        if after.trim_matches(['\r', '\n']).is_empty() {
            tail_cand
        } else {
            after
        }
    } else {
        tail_cand
    };
    let tail_chars = tail.chars().count();
    let omitted = total_chars.saturating_sub(head_chars + tail_chars);
    format!("{head}\n[... {omitted} characters left out ...]\n{tail}")
}

#[derive(Debug, Clone, Serialize)]
pub struct CommitRecord {
    pub sha: String,
    pub subject: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BaseCheckDecision {
    Run,
    Disabled,
    AlreadyPassed,
}

impl BaseCheckDecision {
    pub fn as_json(self) -> serde_json::Value {
        match self {
            Self::Run => serde_json::json!(true),
            Self::Disabled => serde_json::json!(false),
            Self::AlreadyPassed => serde_json::json!("already_passed"),
        }
    }
}

pub fn is_ancestor_of_origin_main(dir: &Path, base_sha: &str) -> bool {
    Command::new("git")
        .args([
            "merge-base",
            "--is-ancestor",
            base_sha,
            "refs/remotes/origin/main",
        ])
        .current_dir(dir)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

#[allow(clippy::too_many_arguments)]
pub fn decide_base_check(
    root: &Path,
    worktree_dir: &Path,
    base_sha: &str,
    configured_gate: &str,
    env: &std::collections::BTreeMap<String, String>,
    research: bool,
    no_base_check: bool,
    config_base_check: Option<bool>,
    now: u64,
) -> Result<(BaseCheckDecision, Option<String>), String> {
    if research || no_base_check || config_base_check == Some(false) {
        return Ok((BaseCheckDecision::Disabled, None));
    }
    let tree = crate::passed_trees::tree_of(worktree_dir, base_sha)?;
    if is_ancestor_of_origin_main(worktree_dir, base_sha) {
        return Ok((BaseCheckDecision::AlreadyPassed, Some(tree)));
    }
    let key = crate::passed_trees::check_key(configured_gate, env);
    if crate::passed_trees::has_passed_in_main(root, &tree, &key, now)? {
        Ok((BaseCheckDecision::AlreadyPassed, Some(tree)))
    } else {
        Ok((BaseCheckDecision::Run, Some(tree)))
    }
}

#[allow(clippy::too_many_arguments)]
pub fn record_passed_after_run(
    root: &Path,
    worktree_dir: &Path,
    research: bool,
    base_check_decision: BaseCheckDecision,
    base_tree: Option<&str>,
    key: Option<&str>,
    outcome: &str,
    base_check_passed: Option<bool>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if research {
        return warnings;
    }
    let Some(key) = key else {
        return warnings;
    };
    let git_dir = root.join(".git");
    let common_dir = git_dir.is_dir().then_some(git_dir.as_path());
    if base_check_decision == BaseCheckDecision::Run && base_check_passed == Some(true) {
        if let Some(tree) = base_tree {
            if let Err(err) =
                crate::passed_trees::record_passed_in_main(root, common_dir, tree, key)
            {
                warnings.push(format!("could not record passed base tree: {err}"));
            }
        }
    }
    if outcome == "verified" {
        match crate::passed_trees::worktree_is_clean(worktree_dir) {
            Ok(true) => match crate::passed_trees::tree_of(worktree_dir, "HEAD") {
                Ok(head_tree) => {
                    if let Err(err) = crate::passed_trees::record_passed_in_main(
                        root, common_dir, &head_tree, key,
                    ) {
                        warnings.push(format!("could not record passed tree: {err}"));
                    }
                }
                Err(err) => {
                    warnings.push(format!("could not resolve HEAD tree to record pass: {err}"));
                }
            },
            Ok(false) => {}
            Err(err) => {
                warnings.push(format!("could not check worktree cleanliness: {err}"));
            }
        }
    }
    warnings
}

#[derive(Debug, Serialize)]
pub struct DispatchSummary {
    pub id: String,
    pub worktree: String,
    pub branch: String,
    pub outcome: &'static str,
    pub exit: i32,
    pub error: Option<String>,
    pub commits: Vec<CommitRecord>,
    pub changed_files: Vec<String>,
    pub final_message: Option<String>,
    pub turns: u32,
    pub gate_attempts: u32,
    pub gate_failures: Vec<String>,
    pub cost_usd: Option<f64>,
    pub model: Option<String>,
    pub seconds: u64,
    pub sandbox: String,
    pub log: String,
    pub report: String,
    pub gate_source: &'static str,
    pub research_report: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub base_check_seconds: Option<f64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_round: Option<crate::fix_round::FixRoundSummary>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub issues: Vec<blyte_agent::ReportedIssue>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub review_findings: Vec<crate::direct_edit::EditReviewFinding>,
}

pub(crate) struct ImplementerConfig<'a> {
    pub(crate) current_exe: &'a Path,
    pub(crate) worktree_dir: &'a Path,
    pub(crate) root: &'a Path,
    pub(crate) id: &'a str,
    pub(crate) gate: &'a str,
    pub(crate) env: &'a std::collections::BTreeMap<String, String>,
    pub(crate) model: Option<&'a str>,
    pub(crate) max_seconds: Option<u64>,
    pub(crate) max_turns: Option<u32>,
    pub(crate) max_cost: f64,
    pub(crate) fold_budget: Option<usize>,
    pub(crate) sandbox: &'a str,
    pub(crate) network: &'a str,
    pub(crate) config_allow_read: &'a [PathBuf],
    pub(crate) cli_allow_read: &'a [PathBuf],
    pub(crate) pass_env: &'a [String],
    pub(crate) research: bool,
    pub(crate) no_claim_check: bool,
    pub(crate) left_out: &'a [(String, String)],
    pub(crate) snapshot_dir: Option<&'a Path>,
    pub(crate) snapshot_manifest: Option<&'a Path>,
}

pub(crate) struct PassReport {
    pub(crate) report_outcome: String,
    pub(crate) error: Option<String>,
    pub(crate) final_message: Option<String>,
    pub(crate) turns: u32,
    pub(crate) report_turns: Option<u64>,
    pub(crate) gate_attempts: u32,
    pub(crate) gate_failures: Vec<String>,
    pub(crate) cost_usd: Option<f64>,
    pub(crate) model: Option<String>,
    pub(crate) seconds: u64,
    pub(crate) sandbox: String,
    pub(crate) base_check_passed: Option<bool>,
    pub(crate) base_check_seconds: Option<f64>,
    pub(crate) issues: Vec<blyte_agent::ReportedIssue>,
}

fn open_pass_log(log_path: &Path, append_header: Option<&str>) -> Result<std::fs::File, String> {
    match append_header {
        None => std::fs::File::create(log_path)
            .map_err(|e| format!("error creating log file {}: {e}", log_path.display())),
        Some(header) => {
            use std::io::Write;
            let needs_leading_nl = match std::fs::read(log_path) {
                Ok(bytes) => !bytes.is_empty() && !bytes.ends_with(b"\n"),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
                Err(e) => {
                    return Err(format!(
                        "error reading log file {}: {e}",
                        log_path.display()
                    ));
                }
            };
            let mut f = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(log_path)
                .map_err(|e| format!("error opening log file {}: {e}", log_path.display()))?;
            if needs_leading_nl {
                writeln!(f)
                    .map_err(|e| format!("error writing log file {}: {e}", log_path.display()))?;
            }
            writeln!(f, "{header}")
                .map_err(|e| format!("error writing log file {}: {e}", log_path.display()))?;
            Ok(f)
        }
    }
}

pub(crate) fn run_implementer_pass<F>(
    cfg: &ImplementerConfig<'_>,
    log_path: &Path,
    append_log_header: Option<&str>,
    report_path: &Path,
    task_prompt: &str,
    base_check_dir: Option<&Path>,
    on_spawn: F,
) -> Result<(), String>
where
    F: FnOnce(u32),
{
    run_implementer_pass_with_base(
        cfg,
        log_path,
        append_log_header,
        report_path,
        task_prompt,
        base_check_dir,
        None,
        on_spawn,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_implementer_pass_with_base<F>(
    cfg: &ImplementerConfig<'_>,
    log_path: &Path,
    append_log_header: Option<&str>,
    report_path: &Path,
    task_prompt: &str,
    base_check_dir: Option<&Path>,
    base_sha: Option<&str>,
    on_spawn: F,
) -> Result<(), String>
where
    F: FnOnce(u32),
{
    if report_path.exists() {
        std::fs::remove_file(report_path)
            .map_err(|e| format!("error removing {}: {e}", report_path.display()))?;
    }
    let log_file = open_pass_log(log_path, append_log_header)?;
    let log_file_err = log_file
        .try_clone()
        .map_err(|e| format!("error cloning log file handle: {e}"))?;

    let mut cmd = blyte_agent::shell::nice_command(
        cfg.current_exe,
        blyte_agent::shell::BACKGROUND_NICE_PRIORITY,
    );
    cmd.current_dir(cfg.worktree_dir);
    cmd.stdout(log_file);
    cmd.stderr(log_file_err);

    for (k, v) in cfg.env {
        cmd.env(k, v);
    }
    let main_checkout = match crate::config::main_checkout(cfg.root) {
        Some(main) => main,
        None => cfg.root.to_path_buf(),
    };
    let sccache_cfg = apply_build_politeness_and_sccache(
        &mut cmd,
        &main_checkout,
        cfg.worktree_dir,
        cfg.env,
        !cfg.research,
    );
    if !cfg.research {
        let existing = cfg
            .env
            .get("GIT_CONFIG_PARAMETERS")
            .cloned()
            .or_else(|| std::env::var("GIT_CONFIG_PARAMETERS").ok());
        let (k, v) = no_gpgsign_env(existing.as_deref());
        cmd.env(k, v);
    }
    cmd.env("BLYTE_DISPATCH_ID", cfg.id);
    cmd.env_remove(blyte_agent::shell::MODEL_SHELL_ENV);
    cmd.env_remove(crate::config::CONFIG_ENV);

    let (gate_arg, base_sha_env) =
        implementer_gate_and_base_env(cfg.gate, base_sha, base_check_dir);
    match base_sha_env {
        Some(sha) => {
            cmd.env("BLYTE_BASE_SHA", sha);
        }
        None => {
            cmd.env_remove("BLYTE_BASE_SHA");
        }
    }
    cmd.arg("--gate").arg(&gate_arg);
    cmd.arg("--rollback=false");
    cmd.args(implementer_budget_args(cfg.max_seconds, cfg.max_turns));
    cmd.arg("--report").arg(report_path);

    if let Some(m) = cfg.model {
        cmd.arg("--model").arg(m);
    }
    cmd.arg("--max-cost").arg(cfg.max_cost.to_string());
    if let Some(fb) = cfg.fold_budget {
        cmd.arg("--fold-budget").arg(fb.to_string());
    }
    cmd.arg("--sandbox").arg(cfg.sandbox);
    cmd.arg("--network").arg(cfg.network);
    for r in cfg.config_allow_read {
        cmd.arg("--allow-read").arg(r);
    }
    for r in cfg.cli_allow_read {
        cmd.arg("--allow-read").arg(r);
    }
    for p in cfg.pass_env {
        cmd.arg("--pass-env").arg(p);
    }
    for r in cfg.config_allow_read.iter().chain(cfg.cli_allow_read) {
        cmd.arg("--read-root").arg(r);
    }
    if cfg.research {
        cmd.arg("--read-root").arg(cfg.root);
        if blyte_agent::sandbox::is_git_repository(cfg.root) {
            let scratch_dir = blyte_agent::sandbox::conversation_scratch_dir(cfg.root);
            if scratch_dir.is_dir() {
                cmd.arg("--read-root").arg(&scratch_dir);
            }
        }
        cmd.arg("--no-gate-slot");
        cmd.arg("--research");
        if !cfg.no_claim_check {
            cmd.arg("--claim-check");
        }
    } else if let Some(base_wt_dir) = base_check_dir {
        cmd.arg("--base-check");
        cmd.arg("--base-check-dir").arg(base_wt_dir);
    }

    if let (Some(before_dir), Some(manifest)) = (cfg.snapshot_dir, cfg.snapshot_manifest) {
        cmd.arg("--snapshot-dir").arg(before_dir);
        cmd.arg("--snapshot-manifest").arg(manifest);
    }

    cmd.arg("--");
    cmd.arg(task_prompt);

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("error spawning child process: {e}"))?;
    let pid = child.id();
    on_spawn(pid);
    if let Err(msg) = crate::keep_awake::hold(pid) {
        eprintln!("blyte: warning: {msg}; the machine may sleep during this run");
    }

    let wait_res = child
        .wait()
        .map_err(|e| format!("error waiting for child process (pid {pid}): {e}"));
    if let Some(ref sccache) = sccache_cfg {
        stop_sccache_server(sccache);
    }
    wait_res?;

    patch_report_gate_left_out(report_path, cfg.left_out)?;

    Ok(())
}

pub fn patch_report_gate_left_out(
    report_path: &Path,
    left_out: &[(String, String)],
) -> Result<(), String> {
    if left_out.is_empty() {
        return Ok(());
    }
    let report_str = match std::fs::read_to_string(report_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(format!("cannot read {}: {e}", report_path.display())),
    };
    let mut report_val: serde_json::Value = serde_json::from_str(&report_str)
        .map_err(|e| format!("cannot parse {}: {e}", report_path.display()))?;
    let obj = report_val
        .as_object_mut()
        .ok_or_else(|| format!("expected JSON object in {}", report_path.display()))?;
    let formatted: Vec<String> = left_out
        .iter()
        .map(|(cmd_name, reason)| format!("{cmd_name} ({reason})"))
        .collect();
    obj.insert("gate_left_out".to_string(), serde_json::json!(formatted));
    let updated = serde_json::to_string_pretty(&report_val)
        .map_err(|e| format!("cannot serialize {}: {e}", report_path.display()))?;
    std::fs::write(report_path, updated + "\n")
        .map_err(|e| format!("cannot write {}: {e}", report_path.display()))?;
    Ok(())
}

#[derive(Debug, PartialEq, Eq)]
pub struct GateDriftCheck {
    pub left_out: Vec<(String, String)>,
    pub warning: Option<String>,
}

pub fn load_gate_drift_from_content(
    root: &Path,
    toml_content: &str,
    gate: &str,
) -> Result<GateDriftCheck, String> {
    let left_out = crate::gate_drift::left_out_steps(toml_content);
    if gate.trim().is_empty() {
        let mut msg = "the gate in blyte.toml is empty; every step was left out. Fix the steps blyte init named, or pass --gate.".to_string();
        for (cmd, reason) in &left_out {
            msg.push_str(&format!("\n  {cmd}: {reason}"));
        }
        return Err(msg);
    }
    let missing = crate::gate_drift::missing_ci_steps(root, gate, toml_content)?;
    let warning = crate::gate_drift::format_gate_drift_warning(&missing);
    Ok(GateDriftCheck { left_out, warning })
}

pub fn load_gate_drift(
    root: &Path,
    toml_path: &Path,
    gate: &str,
) -> Result<GateDriftCheck, String> {
    let toml_content = std::fs::read_to_string(toml_path)
        .map_err(|e| format!("cannot read {}: {e}", toml_path.display()))?;
    load_gate_drift_from_content(root, &toml_content, gate)
}

pub(crate) fn parse_pass_report(
    report_path: &Path,
    default_sandbox: &str,
) -> Result<PassReport, String> {
    let raw = std::fs::read_to_string(report_path)
        .map_err(|e| format!("missing report {}: {e}", report_path.display()))?;
    let rec: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("unreadable report JSON {}: {e}", report_path.display()))?;

    let gate_failures = match rec.get("gate_failures").and_then(|v| v.as_array()) {
        Some(arr) => arr
            .iter()
            .filter_map(|v| v.as_str())
            .map(cut_summary_gate_failure)
            .collect(),
        None => Vec::new(),
    };
    let raw_turns = rec.get("turns").and_then(|v| v.as_u64());
    let rec_outcome = rec
        .get("outcome")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing \"outcome\" in {}", report_path.display()))?;
    let turns = match raw_turns {
        Some(t) => t as u32,
        None => 0,
    };
    let gate_attempts = match rec.get("gate_attempts").and_then(|v| v.as_u64()) {
        Some(n) => n as u32,
        None => 0,
    };
    let seconds = match rec.get("duration_seconds").and_then(|v| v.as_f64()) {
        Some(d) => d.round() as u64,
        None => 0,
    };
    let sandbox = match rec.get("sandbox").and_then(|v| v.as_str()) {
        Some(s) => s.to_string(),
        None => default_sandbox.to_string(),
    };

    let issues = extract_reported_issues(&rec, report_path)?;

    Ok(PassReport {
        report_outcome: rec_outcome.to_string(),
        error: summary_error(rec_outcome, rec.get("error").and_then(|v| v.as_str())),
        final_message: rec
            .get("final_message")
            .and_then(|v| v.as_str())
            .map(String::from),
        turns,
        report_turns: raw_turns,
        gate_attempts,
        gate_failures,
        cost_usd: rec.get("cost_usd").and_then(|v| v.as_f64()),
        model: rec
            .get("model_id")
            .and_then(|v| v.as_str())
            .map(String::from),
        seconds,
        sandbox,
        base_check_passed: rec.get("base_check_passed").and_then(|v| v.as_bool()),
        base_check_seconds: rec.get("base_check_seconds").and_then(|v| v.as_f64()),
        issues,
    })
}

pub(crate) fn pass_report_from_error(err_msg: String, default_sandbox: &str) -> PassReport {
    PassReport {
        report_outcome: "error".to_string(),
        error: Some(err_msg),
        final_message: None,
        turns: 0,
        report_turns: None,
        gate_attempts: 0,
        gate_failures: Vec::new(),
        cost_usd: None,
        model: None,
        seconds: 0,
        sandbox: default_sandbox.to_string(),
        base_check_passed: None,
        base_check_seconds: None,
        issues: Vec::new(),
    }
}

fn git_head_sha(worktree_dir: &Path) -> Result<String, String> {
    let wt = worktree_dir
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 worktree path {}", worktree_dir.display()))?;
    let out = Command::new("git")
        .args(["-C", wt, "rev-parse", "HEAD"])
        .output()
        .map_err(|e| format!("failed to execute git rev-parse HEAD in {wt}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git rev-parse HEAD failed in {wt}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

fn git_reset_hard(worktree_dir: &Path, sha: &str) -> Result<(), String> {
    let wt = worktree_dir
        .to_str()
        .ok_or_else(|| format!("non-UTF-8 worktree path {}", worktree_dir.display()))?;
    let out = Command::new("git")
        .args(["-C", wt, "reset", "--hard", sha])
        .output()
        .map_err(|e| format!("failed to run git reset --hard {sha} in {wt}: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git reset --hard {sha} failed in {wt}: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

fn git_commits_since(worktree_dir: &Path, base_sha: &str) -> Vec<CommitRecord> {
    let log_out = Command::new("git")
        .args([
            "-C",
            worktree_dir.to_str().unwrap(),
            "log",
            "--reverse",
            "--format=%h%x09%s",
            &format!("{base_sha}..HEAD"),
        ])
        .output();

    let mut commits = Vec::new();
    if let Ok(o) = log_out {
        let text = String::from_utf8_lossy(&o.stdout);
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() {
                continue;
            }
            if let Some((sha, subject)) = line.split_once('\t') {
                commits.push(CommitRecord {
                    sha: sha.to_string(),
                    subject: subject.to_string(),
                });
            }
        }
    }
    commits
}

fn git_changed_files_since(worktree_dir: &Path, base_sha: &str) -> Vec<String> {
    let diff_out = Command::new("git")
        .args([
            "-C",
            worktree_dir.to_str().unwrap(),
            "diff",
            "--name-only",
            &format!("{base_sha}..HEAD"),
        ])
        .output();

    let mut changed_files = Vec::new();
    if let Ok(o) = diff_out {
        let text = String::from_utf8_lossy(&o.stdout);
        for line in text.lines() {
            let line = line.trim();
            if !line.is_empty() {
                changed_files.push(line.to_string());
            }
        }
    }
    changed_files
}

fn update_start_record_pid(start_path: &Path, pid: u32) {
    let raw = match std::fs::read_to_string(start_path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("warning: cannot read {}: {e}", start_path.display());
            return;
        }
    };
    let mut val = match serde_json::from_str::<serde_json::Value>(&raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("warning: cannot parse {}: {e}", start_path.display());
            return;
        }
    };
    val["pid"] = serde_json::json!(pid);
    if let Err(e) = write_start_record(start_path, &val) {
        eprintln!("warning: cannot update {}: {e}", start_path.display());
    }
}

fn read_start_base_sha(start_path: &Path) -> Result<String, String> {
    let raw = std::fs::read_to_string(start_path)
        .map_err(|e| format!("cannot read {}: {e}", start_path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("cannot parse {}: {e}", start_path.display()))?;
    val.get("base_sha")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .ok_or_else(|| format!("missing \"base_sha\" in {}", start_path.display()))
}

fn read_start_task_content(root: &Path, start_path: &Path) -> Result<String, String> {
    let raw = std::fs::read_to_string(start_path)
        .map_err(|e| format!("cannot read {}: {e}", start_path.display()))?;
    let val: serde_json::Value = serde_json::from_str(&raw)
        .map_err(|e| format!("cannot parse {}: {e}", start_path.display()))?;
    let task_file_str = val
        .get("task_file")
        .and_then(|v| v.as_str())
        .ok_or_else(|| format!("missing \"task_file\" in {}", start_path.display()))?;
    let task_path = Path::new(task_file_str);
    let resolved = if task_path.is_absolute() {
        task_path.to_path_buf()
    } else {
        root.join(task_path)
    };
    std::fs::read_to_string(&resolved)
        .map_err(|e| format!("cannot read task file {}: {e}", resolved.display()))
}

#[allow(clippy::too_many_arguments)]
fn build_error_summary(
    id: &str,
    worktree_dir: &Path,
    branch: String,
    err_msg: String,
    sandbox: String,
    log_path: &Path,
    report_path: &Path,
    gate_source: &'static str,
    warnings: Vec<String>,
) -> DispatchSummary {
    let outcome = "error";
    DispatchSummary {
        id: id.to_string(),
        worktree: worktree_dir.display().to_string(),
        branch,
        outcome,
        exit: exit_code(outcome),
        error: Some(err_msg),
        commits: Vec::new(),
        changed_files: Vec::new(),
        final_message: None,
        turns: 0,
        gate_attempts: 0,
        gate_failures: Vec::new(),
        cost_usd: None,
        model: None,
        seconds: 0,
        sandbox,
        log: log_path.display().to_string(),
        report: report_path.display().to_string(),
        gate_source,
        research_report: None,
        base_check_seconds: None,
        warnings,
        fix_round: None,
        issues: Vec::new(),
        review_findings: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn execute_fix_round(
    root: &Path,
    start_path: &Path,
    impl_cfg: &ImplementerConfig<'_>,
    log_path: &Path,
    fix_report_path: &Path,
    fixround_path: &Path,
    passed_key: Option<&str>,
    base_sha: &str,
    original_task: &str,
    pre_round_sha: String,
    fallbacks_sent: Vec<crate::fix_round::ConfirmedFallback>,
    concerns_sent: Vec<crate::model_review::Concern>,
    round_started_at: u64,
    warnings: &mut Vec<String>,
) -> Result<(crate::fix_round::FixRoundSummary, PassReport), String> {
    let round_task = crate::fix_round::task_text(original_task, &fallbacks_sent, &concerns_sent);
    let mut round_prompt = wrap_task(&round_task);
    if let Some(qs) = quick_steps(impl_cfg.gate) {
        round_prompt.push_str("\n\n");
        round_prompt.push_str(&qs);
    }

    if fix_report_path.exists() {
        std::fs::remove_file(fix_report_path).map_err(|e| {
            format!(
                "cannot remove stale fix round report {}: {e}",
                fix_report_path.display()
            )
        })?;
    }

    run_implementer_pass_with_base(
        impl_cfg,
        log_path,
        Some("== fix round"),
        fix_report_path,
        &round_prompt,
        None,
        Some(base_sha),
        |pid| update_start_record_pid(start_path, pid),
    )?;

    let round_report = match parse_pass_report(fix_report_path, impl_cfg.sandbox) {
        Ok(r) => r,
        Err(err_msg) => pass_report_from_error(err_msg, impl_cfg.sandbox),
    };
    let round_commits = git_commits_since(impl_cfg.worktree_dir, &pre_round_sha);

    let (kept, round_outcome, done_commits, fallbacks_left, concerns_left) =
        if round_report.report_outcome == "verified" && !round_commits.is_empty() {
            let _fix_review_scope = crate::model_review::scope_fix_round_review(
                impl_cfg.id,
                &pre_round_sha,
                &fallbacks_sent,
                &concerns_sent,
            );
            let second_review = match crate::queue_actions::evaluate_verified_run(root, impl_cfg.id)
            {
                Ok(mr) => mr,
                Err(err) => {
                    eprintln!(
                        "warning: post-dispatch review check failed for {}: {err}",
                        impl_cfg.id
                    );
                    None
                }
            };
            drop(_fix_review_scope);
            let round_warnings = record_passed_after_run(
                root,
                impl_cfg.worktree_dir,
                false,
                BaseCheckDecision::Disabled,
                None,
                passed_key,
                "verified",
                None,
            );
            for w in &round_warnings {
                eprintln!("warning: {w}");
            }
            warnings.extend(round_warnings);
            let left = crate::fix_round::fallbacks_left(second_review.as_ref());
            let c_left = crate::fix_round::concerns_left(second_review.as_ref());
            let commit_shas = round_commits.into_iter().map(|c| c.sha).collect();
            (true, "verified".to_string(), commit_shas, left, c_left)
        } else {
            let round_outcome = if round_report.report_outcome == "verified" {
                "no_change".to_string()
            } else {
                match round_report.report_outcome.as_str() {
                    "gate_failed" => "gate_failed".to_string(),
                    "budget_exhausted" => "budget_exhausted".to_string(),
                    "blocked" => "blocked".to_string(),
                    _ => "error".to_string(),
                }
            };
            git_reset_hard(impl_cfg.worktree_dir, &pre_round_sha)?;
            let flag = crate::fix_round::failure_flag(&round_outcome);
            crate::fix_round::append_check_flag(root, impl_cfg.id, &flag)?;
            (
                false,
                round_outcome,
                Vec::new(),
                Some(fallbacks_sent.len()),
                Some(concerns_sent.len()),
            )
        };

    let fix_summary = crate::fix_round::FixRoundSummary {
        outcome: round_outcome,
        turns: round_report.turns,
        cost_usd: round_report.cost_usd,
        seconds: round_report.seconds,
        commits: done_commits,
        fallbacks_left,
        concerns_left,
        kept,
    };
    let done_record = crate::fix_round::FixRoundRecord::Done {
        pre_round_sha: Some(pre_round_sha),
        fallbacks_sent,
        concerns_sent,
        started_at: Some(round_started_at),
        summary: fix_summary.clone(),
    };
    crate::fix_round::write_record(fixround_path, &done_record)?;
    Ok((fix_summary, round_report))
}

pub const BASE_CHECK_WORKTREE_NAME: &str = "base-check";

pub struct BaseWorktreeGuard {
    root: PathBuf,
    dir: PathBuf,
    lock: Option<crate::clean::WorktreeLockGuard>,
}

impl BaseWorktreeGuard {
    pub fn acquire(
        root: &Path,
        wt_parent: &Path,
        run_id: &str,
        base_sha: &str,
    ) -> Result<Self, String> {
        let lock_path = wt_parent.join(format!("{BASE_CHECK_WORKTREE_NAME}.lock"));
        if let Some(lock) = crate::clean::try_acquire_worktree_lock(&lock_path)? {
            let dir = wt_parent.join(BASE_CHECK_WORKTREE_NAME);
            if Self::try_reset_reusable(&dir, base_sha) {
                return Ok(Self {
                    root: root.to_path_buf(),
                    dir,
                    lock: Some(lock),
                });
            }
            Self::add_fresh(root, &dir, base_sha)?;
            return Ok(Self {
                root: root.to_path_buf(),
                dir,
                lock: Some(lock),
            });
        }
        let dir = wt_parent.join(format!("{run_id}.base"));
        Self::add_fresh(root, &dir, base_sha)?;
        Ok(Self {
            root: root.to_path_buf(),
            dir,
            lock: None,
        })
    }

    pub fn path(&self) -> &Path {
        &self.dir
    }

    pub fn is_reusable(&self) -> bool {
        self.lock.is_some()
    }

    fn try_reset_reusable(dir: &Path, base_sha: &str) -> bool {
        if !dir.join(".git").exists() {
            return false;
        }
        let inside = Command::new("git")
            .args(["rev-parse", "--is-inside-work-tree"])
            .current_dir(dir)
            .output()
            .is_ok_and(|o| {
                o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true"
            });
        if !inside {
            return false;
        }
        let _ = Command::new("git")
            .args(["cherry-pick", "--abort"])
            .current_dir(dir)
            .output();
        let checkout = Command::new("git")
            .args(["checkout", "--force", "--detach", base_sha])
            .current_dir(dir)
            .output()
            .is_ok_and(|o| o.status.success());
        if !checkout {
            return false;
        }
        Command::new("git")
            .args(["clean", "-fd"])
            .current_dir(dir)
            .output()
            .is_ok_and(|o| o.status.success())
    }

    fn add_fresh(root: &Path, dir: &Path, base_sha: &str) -> Result<(), String> {
        if dir.exists() || dir.symlink_metadata().is_ok() {
            let _ = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["worktree", "remove", "--force"])
                .arg(dir)
                .output();
            if dir.exists() {
                let _ = std::fs::remove_dir_all(dir);
            }
            let _ = Command::new("git")
                .arg("-C")
                .arg(root)
                .args(["worktree", "prune"])
                .output();
        }
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(["worktree", "add", "--detach"])
            .arg(dir)
            .arg(base_sha)
            .output()
            .map_err(|e| format!("failed to run git worktree add --detach: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "git worktree add --detach failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(())
    }
}

/// Removes an ephemeral `<id>.base` worktree directory and prunes git worktree metadata.
pub fn remove_ephemeral_base_worktree(dir: &Path) {
    let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if !name.ends_with(".base") || name == BASE_CHECK_WORKTREE_NAME {
        return;
    }
    let Some(wt_parent) = dir.parent() else {
        return;
    };
    if wt_parent.file_name() != Some(std::ffi::OsStr::new(".wt")) {
        return;
    }
    let Some(root) = wt_parent.parent() else {
        return;
    };
    remove_ephemeral_base_worktree_in(root, dir);
}

fn remove_ephemeral_base_worktree_in(root: &Path, dir: &Path) {
    if !dir.exists() && dir.symlink_metadata().is_err() {
        return;
    }
    let rm_out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["worktree", "remove", "--force"])
        .arg(dir)
        .output();
    if dir.exists() || dir.symlink_metadata().is_ok() {
        if let Err(err) = std::fs::remove_dir_all(dir) {
            let git_msg = match rm_out {
                Ok(o) => String::from_utf8_lossy(&o.stderr).trim().to_string(),
                Err(e) => e.to_string(),
            };
            eprintln!(
                "warning: could not remove base worktree {}: {err} (git worktree remove: {git_msg})",
                dir.display()
            );
        }
    }
    match Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["worktree", "prune"])
        .output()
    {
        Ok(o) if o.status.success() => {}
        Ok(o) => {
            eprintln!(
                "warning: git worktree prune failed after removing {}: {}",
                dir.display(),
                String::from_utf8_lossy(&o.stderr).trim()
            );
        }
        Err(err) => {
            eprintln!(
                "warning: could not run git worktree prune after removing {}: {err}",
                dir.display()
            );
        }
    }
}

impl Drop for BaseWorktreeGuard {
    fn drop(&mut self) {
        if self.lock.is_none() {
            remove_ephemeral_base_worktree_in(&self.root, &self.dir);
        }
    }
}

pub(crate) fn copy_report_file(
    scratch_report: &Path,
    dest: &Path,
    research_sources: Option<&str>,
) -> Result<(), String> {
    if let Some(parent) = dest.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent).map_err(|e| {
                format!(
                    "could not create directory {} for {}: {e}",
                    parent.display(),
                    dest.display()
                )
            })?;
        }
    }
    std::fs::copy(scratch_report, dest)
        .map_err(|e| format!("could not copy research report to {}: {e}", dest.display()))?;
    if let Some(block) = research_sources {
        append_source_state(dest, block);
    }
    Ok(())
}

pub(crate) fn research_gate() -> (String, &'static str) {
    ("test -s report.md".to_string(), "research")
}

pub(crate) fn implementer_budget_args(
    max_seconds: Option<u64>,
    max_turns: Option<u32>,
) -> Vec<String> {
    let mut args = Vec::new();
    if let Some(secs) = max_seconds {
        args.push("--max-seconds".to_string());
        args.push(secs.to_string());
    }
    match max_turns {
        Some(turns) => {
            args.push("--max-turns".to_string());
            args.push(turns.to_string());
        }
        None => {
            args.push("--unlimited-turns".to_string());
        }
    }
    args
}

pub(crate) fn research_budgets(args: &DispatchArgs) -> (Option<u64>, Option<u32>) {
    (args.max_seconds, args.max_turns)
}

pub(crate) fn research_outcome(report_outcome: &str) -> &'static str {
    match report_outcome {
        "verified" => "verified",
        "gate_failed" => "gate_failed",
        "budget_exhausted" => "budget_exhausted",
        "blocked" => "blocked",
        _ => "error",
    }
}

pub(crate) fn create_research_scratch_dir(worktree_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(worktree_dir).map_err(|e| {
        format!(
            "error creating scratch directory {}: {e}",
            worktree_dir.display()
        )
    })?;
    let init_out = Command::new("git")
        .args(["init", "-q"])
        .current_dir(worktree_dir)
        .output()
        .map_err(|e| format!("error: failed to execute git init: {e}"))?;
    if !init_out.status.success() {
        return Err(format!(
            "error: git init failed: {}",
            String::from_utf8_lossy(&init_out.stderr)
        ));
    }
    let commit_out = Command::new("git")
        .args([
            "-c",
            "user.name=blyte",
            "-c",
            "user.email=blyte@local",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "research",
        ])
        .current_dir(worktree_dir)
        .output()
        .map_err(|e| format!("error: failed to execute git commit: {e}"))?;
    if !commit_out.status.success() {
        return Err(format!(
            "error: git commit failed: {}",
            String::from_utf8_lossy(&commit_out.stderr)
        ));
    }
    Ok(())
}

fn copy_research_reports(
    scratch_report: &Path,
    research_report_path: &Path,
    report_to: Option<&Path>,
    research_sources: Option<&str>,
) -> Result<(), String> {
    copy_report_file(scratch_report, research_report_path, research_sources)?;
    if let Some(dest) = report_to {
        copy_report_file(scratch_report, dest, research_sources)?;
    }
    Ok(())
}

pub(crate) fn write_summary_to_dir(
    summary: &DispatchSummary,
    dir: &Path,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> (bool, i32) {
    let json_str = serde_json::to_string_pretty(summary).unwrap();
    let summary_path = dir.join(format!("{}.json", summary.id));
    let write_failed = match std::fs::create_dir_all(dir)
        .and_then(|()| std::fs::write(&summary_path, format!("{json_str}\n")))
    {
        Ok(()) => false,
        Err(e) => {
            let _ = writeln!(
                stderr,
                "blyte: could not write {}: {e}",
                summary_path.display()
            );
            true
        }
    };
    let _ = writeln!(stdout, "{json_str}");
    let exit = if write_failed && summary.exit == 0 {
        1
    } else {
        summary.exit
    };
    (write_failed, exit)
}

fn read_plan_text<'a>(
    plan_path: &str,
    root: &Path,
    base: Option<&'a str>,
) -> Result<(String, Option<&'a str>), String> {
    let path = Path::new(plan_path);
    if path.is_file() {
        let content = std::fs::read_to_string(path)
            .map_err(|e| format!("error reading plan {plan_path}: {e}"))?;
        return Ok((content, None));
    }

    let Some(base_ref) = base else {
        return Err(format!(
            "error reading plan {plan_path}: not found in the checkout"
        ));
    };

    if path.is_absolute() {
        return Err(format!(
            "error reading plan {plan_path}: not found in the checkout"
        ));
    }

    let normalized = plan_path.replace('\\', "/");
    let mut git_path = normalized.as_str();
    while let Some(rest) = git_path.strip_prefix("./") {
        git_path = rest;
    }

    let spec = format!("{base_ref}:{git_path}");
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["show", &spec])
        .output()
        .map_err(|e| {
            format!(
                "error reading plan {plan_path}: not found in the checkout or on {base_ref}: {e}"
            )
        })?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = stderr
            .lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("");
        if detail.is_empty() {
            return Err(format!(
                "error reading plan {plan_path}: not found in the checkout or on {base_ref}"
            ));
        }
        return Err(format!(
            "error reading plan {plan_path}: not found in the checkout or on {base_ref}: {detail}"
        ));
    }

    let content = String::from_utf8(out.stdout)
        .map_err(|e| format!("error reading plan {plan_path} on {base_ref}: {e}"))?;
    Ok((content, Some(base_ref)))
}

pub fn load_task_text(
    task_file: Option<&Path>,
    plan: Option<&str>,
    plan_task: Option<&str>,
    root: &Path,
    base: Option<&str>,
) -> Result<Option<(String, Option<String>)>, String> {
    if let Some(tf) = task_file {
        let content = std::fs::read_to_string(tf)
            .map_err(|e| format!("error reading task file {}: {e}", tf.display()))?;
        return Ok(Some((content, Some(tf.display().to_string()))));
    }
    if let (Some(plan_path), Some(plan_task)) = (plan, plan_task) {
        let (plan_str, from_base) = read_plan_text(plan_path, root, base)?;
        let Some(section) = crate::plan_section::extract(&plan_str, plan_task) else {
            let mut msg = format!("error: no heading \"{plan_task}\" in {plan_path}");
            if let Some(hint) = crate::plan_section::explain_missing(&plan_str, plan_task) {
                msg.push_str(&format!("\n  {hint}"));
            }
            return Err(msg);
        };
        let header = match from_base {
            Some(base_ref) => format!("From the plan {plan_path} (on {base_ref}):"),
            None => format!("From the plan {plan_path}:"),
        };
        let content = format!("{header}\n\n{section}");
        return Ok(Some((content, None)));
    }
    Ok(None)
}

#[derive(Debug, Serialize)]
struct IssueLogEntry<'a> {
    ts: u64,
    repo: &'a str,
    run_id: &'a str,
    category: &'a str,
    summary: &'a str,
    turn: usize,
}

fn issues_log_path() -> Option<PathBuf> {
    if let Some(xdg) = std::env::var_os("XDG_STATE_HOME").filter(|s| !s.is_empty()) {
        return Some(PathBuf::from(xdg).join("blyte").join("issues.jsonl"));
    }
    if let Some(home) = std::env::var_os("HOME").filter(|s| !s.is_empty()) {
        return Some(
            PathBuf::from(home)
                .join(".local")
                .join("state")
                .join("blyte")
                .join("issues.jsonl"),
        );
    }
    None
}

/// Best-effort append of secret-redacted reported issues to `$XDG_STATE_HOME/blyte/issues.jsonl`.
pub(crate) fn append_issues_jsonl(
    root: &Path,
    run_id: &str,
    issues: &[blyte_agent::ReportedIssue],
) {
    if issues.is_empty() {
        return;
    }
    let Some(path) = issues_log_path() else {
        return;
    };
    let _ = append_issues_jsonl_to(&path, root, run_id, issues);
}

fn append_issues_jsonl_to(
    path: &Path,
    root: &Path,
    run_id: &str,
    issues: &[blyte_agent::ReportedIssue],
) -> std::io::Result<()> {
    append_issues_jsonl_to_at(path, root, run_id, issues, std::time::SystemTime::now())
}

fn append_issues_jsonl_to_at(
    path: &Path,
    root: &Path,
    run_id: &str,
    issues: &[blyte_agent::ReportedIssue],
    now: std::time::SystemTime,
) -> std::io::Result<()> {
    if issues.is_empty() {
        return Ok(());
    }
    let ts = now
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("system clock before UNIX_EPOCH: {e}"),
            )
        })?
        .as_secs();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let repo = crate::usage_log::repo_of(root);
    let redactor = blyte_agent::redact::Redactor::for_root(root).ok();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)?;
    for issue in issues {
        let redacted_summary = match &redactor {
            Some(r) => r.apply(&issue.summary),
            None => issue.summary.clone(),
        };
        let entry = IssueLogEntry {
            ts,
            repo: &repo,
            run_id,
            category: &issue.category,
            summary: &redacted_summary,
            turn: issue.turn,
        };
        let mut line = serde_json::to_string(&entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        line.push('\n');
        std::io::Write::write_all(&mut file, line.as_bytes())?;
    }
    Ok(())
}

/// Extracts `issues` from a parsed `.wt/<id>.json` or `.wt/<id>.report.json` value.
pub(crate) fn extract_reported_issues(
    val: &serde_json::Value,
    path: &Path,
) -> Result<Vec<blyte_agent::ReportedIssue>, String> {
    match val.get("issues") {
        None => Ok(Vec::new()),
        Some(v) => serde_json::from_value(v.clone())
            .map_err(|e| format!("invalid \"issues\" field in {}: {e}", path.display())),
    }
}

fn load_review_reported_issues_in(
    records_dir: &Path,
    id: &str,
    report_val: Option<&serde_json::Value>,
) -> Result<Vec<blyte_agent::ReportedIssue>, String> {
    let summary_path = records_dir.join(format!("{id}.json"));
    let summary_val = match std::fs::read_to_string(&summary_path) {
        Ok(raw) => {
            let parsed = serde_json::from_str::<serde_json::Value>(&raw)
                .map_err(|e| format!("cannot parse {}: {e}", summary_path.display()))?;
            Some(parsed)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            return Err(format!("cannot read {}: {e}", summary_path.display()));
        }
    };
    if let Some(ref val) = summary_val {
        let issues = extract_reported_issues(val, &summary_path)?;
        if !issues.is_empty() {
            return Ok(issues);
        }
    }
    if let Some(val) = report_val {
        let report_path = records_dir.join(format!("{id}.report.json"));
        let source_path = if report_path.exists() {
            report_path
        } else {
            summary_path
        };
        return extract_reported_issues(val, &source_path);
    }
    Ok(Vec::new())
}

#[cfg(test)]
fn load_review_reported_issues(
    root: &Path,
    id: &str,
    report_val: Option<&serde_json::Value>,
) -> Result<Vec<blyte_agent::ReportedIssue>, String> {
    load_review_reported_issues_in(&root.join(".wt"), id, report_val)
}

/// Prints the `== reported issues` review section when `issues` is non-empty.
pub(crate) fn print_reported_issues(issues: &[blyte_agent::ReportedIssue]) {
    if issues.is_empty() {
        return;
    }
    println!("== reported issues");
    for issue in issues {
        println!(
            "[{}] (turn {}) {}",
            issue.category, issue.turn, issue.summary
        );
    }
}

fn finish_summary(summary: &DispatchSummary, root: &Path) -> i32 {
    finish_summary_with_writers(
        summary,
        root,
        &mut std::io::stdout(),
        &mut std::io::stderr(),
    )
}

fn finish_summary_with_writers(
    summary: &DispatchSummary,
    root: &Path,
    stdout: &mut dyn std::io::Write,
    stderr: &mut dyn std::io::Write,
) -> i32 {
    let wt_parent = root.join(".wt");
    let (write_failed, exit) = write_summary_to_dir(summary, &wt_parent, stdout, stderr);
    append_issues_jsonl(root, &summary.id, &summary.issues);
    if !write_failed {
        let notify_outcome = crate::surface_notify::notify_runs_changed(root, &summary.id);
        crate::surface_notify::report(&notify_outcome, stderr);
    }
    exit
}

fn refuse_in_use(records_dir: &Path, id: &str, message: &str) -> i32 {
    eprintln!("{message}");
    let refused_path = records_dir.join(format!("{id}.refused.json"));
    match crate::dispatch_in_place::unix_timestamp_secs(std::time::SystemTime::now()) {
        Ok(refused_at) => {
            let record = serde_json::json!({
                "id": id,
                "refused_at": refused_at,
                "error": message,
            });
            let record_json = serde_json::to_string(&record).unwrap();
            if let Err(e) = std::fs::create_dir_all(records_dir)
                .and_then(|()| std::fs::write(&refused_path, format!("{record_json}\n")))
            {
                eprintln!("blyte: could not write {}: {e}", refused_path.display());
            }
        }
        Err(e) => {
            eprintln!("blyte: could not write {}: {e}", refused_path.display());
        }
    }
    let output = serde_json::json!({
        "id": id,
        "outcome": "refused",
        "exit": 2,
        "error": message,
    });
    println!("{}", serde_json::to_string(&output).unwrap());
    2
}

const RUN_RECORD_EXTENSIONS: &[&str] = &[
    "json",
    "report.json",
    "reported.json",
    "report.md",
    "start.json",
    "edit.json",
    "verdict.json",
    "checks.json",
    "model-review.json",
    "fixround.json",
    "fix.report.json",
    "hold.json",
    "removed.json",
    "refused.json",
    "tags.json",
    "log",
    "setup.log",
    "dispatch.out",
    "edit-finish.out",
];

fn archive_run_records_at(root: &Path, id: &str, unix_secs: u64) -> Result<Option<String>, String> {
    let wt_parent = root.join(".wt");
    let mut existing: Vec<(String, PathBuf)> = Vec::new();
    for ext in RUN_RECORD_EXTENSIONS {
        let file_name = format!("{id}.{ext}");
        let src = wt_parent.join(&file_name);
        match std::fs::symlink_metadata(&src) {
            Ok(_) => existing.push((file_name, src)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(format!("{}: {e}", src.display()));
            }
        }
    }
    if existing.is_empty() {
        return Ok(None);
    }

    let archive_root = wt_parent.join("archive");
    if let Err(e) = std::fs::create_dir_all(&archive_root) {
        return Err(format!("{}: {e}", archive_root.display()));
    }
    let mut suffix: u64 = 1;
    let (archive_rel, archive_dir) = loop {
        let dir_name = if suffix == 1 {
            format!("{id}-{unix_secs}")
        } else {
            format!("{id}-{unix_secs}-{suffix}")
        };
        let rel = format!(".wt/archive/{dir_name}");
        let dir = archive_root.join(&dir_name);
        match std::fs::create_dir(&dir) {
            Ok(()) => break (rel, dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                suffix += 1;
            }
            Err(e) => {
                return Err(format!("{}: {e}", dir.display()));
            }
        }
    };

    for (file_name, src) in existing {
        let dst = archive_dir.join(&file_name);
        if let Err(e) = std::fs::rename(&src, &dst) {
            return Err(format!(
                "rename {} -> {}: {e}",
                src.display(),
                dst.display()
            ));
        }
    }
    Ok(Some(archive_rel))
}

fn archive_run_records(root: &Path, id: &str) -> Result<Option<String>, String> {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|e| format!("system clock before unix epoch: {e}"))?
        .as_secs();
    archive_run_records_at(root, id, secs)
}

pub fn branch_exists_message(root: &Path, branch: &str, id: &str) -> String {
    if crate::clean::is_branch_merged(root, branch) {
        format!(
            "error: branch {branch} already exists from an earlier run, and its work is already merged. Run `blyte clean` to remove it, or dispatch with a new ID."
        )
    } else {
        format!(
            "error: branch {branch} already exists from an earlier run and is not merged. Review it with `blyte review {id}`, delete it (`git branch -D {branch}`) if it is not needed, or dispatch with a new ID."
        )
    }
}

/// Source-state block for the research root and each read root, skipping duplicates.
pub(crate) fn research_source_block(
    root: &Path,
    config_allow_read: &[PathBuf],
    allow_read: &[PathBuf],
) -> String {
    let mut roots: Vec<PathBuf> = vec![root.to_path_buf()];
    for r in config_allow_read.iter().chain(allow_read) {
        if !roots.contains(r) {
            roots.push(r.clone());
        }
    }
    let sources: Vec<(PathBuf, crate::provenance::SourceState)> = roots
        .into_iter()
        .map(|p| {
            let state = crate::provenance::source_state(&p);
            (p, state)
        })
        .collect();
    crate::provenance::render(&sources)
}

/// Appends the source-state block to a copied report. Failure is reported, not fatal.
fn append_source_state(path: &Path, block: &str) {
    use std::io::Write;
    let result = std::fs::OpenOptions::new()
        .append(true)
        .open(path)
        .and_then(|mut f| f.write_all(format!("\n\n{block}").as_bytes()));
    if let Err(e) = result {
        eprintln!(
            "error: could not add the source state to {}: {e}",
            path.display()
        );
    }
}

fn run_id_from_wt_entry(name: &str, is_dir: bool) -> Option<&str> {
    if is_dir {
        if matches!(name, "archive" | "combined" | "sccache") {
            return None;
        }
        return Some(name);
    }
    for suffix in [".start.json", ".edit.json", ".json"] {
        if let Some(stem) = name.strip_suffix(suffix) {
            if !stem.is_empty() {
                return Some(stem);
            }
        }
    }
    None
}

fn find_dir_run_id_case_collision(dir: &Path, id: &str) -> Result<Option<String>, String> {
    let read_dir = match std::fs::read_dir(dir) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("failed to read {}: {e}", dir.display())),
    };
    let mut matches: Vec<String> = Vec::new();
    for entry in read_dir {
        let entry = entry.map_err(|e| format!("failed to read entry in {}: {e}", dir.display()))?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let is_dir = entry.file_type().is_ok_and(|ft| ft.is_dir());
        if let Some(existing) = run_id_from_wt_entry(&name, is_dir) {
            if existing.eq_ignore_ascii_case(id) && existing != id {
                matches.push(existing.to_string());
            }
        }
    }
    matches.sort();
    Ok(matches.into_iter().next())
}

fn find_branch_run_id_case_collision(root: &Path, id: &str) -> Result<Option<String>, String> {
    let out = Command::new("git")
        .args([
            "for-each-ref",
            "--format=%(refname:strip=2)",
            "refs/heads/wip",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| format!("failed to run git for-each-ref: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(format!("git for-each-ref failed: {stderr}"));
    }
    let mut matches: Vec<String> = String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter_map(|line| line.strip_prefix("wip/"))
        .filter(|existing| existing.eq_ignore_ascii_case(id) && *existing != id)
        .map(ToString::to_string)
        .collect();
    matches.sort();
    Ok(matches.into_iter().next())
}

fn case_collision_error(id: &str, existing: &str) -> String {
    format!(
        "run id '{id}' collides with existing run '{existing}' on case-insensitive filesystems; pick a new id or run blyte clean"
    )
}

/// Checks whether `id` collides case-insensitively with an existing run record in `dir`.
pub fn check_dir_run_id_case_collision(dir: &Path, id: &str) -> Result<(), String> {
    if let Some(existing) = find_dir_run_id_case_collision(dir, id)? {
        return Err(case_collision_error(id, &existing));
    }
    Ok(())
}

/// Checks whether `id` collides case-insensitively with an existing run in `.wt/` or `refs/heads/wip/`.
pub fn check_run_id_case_collision(root: &Path, id: &str) -> Result<(), String> {
    check_dir_run_id_case_collision(&root.join(".wt"), id)?;
    if let Some(existing) = find_branch_run_id_case_collision(root, id)? {
        return Err(case_collision_error(id, &existing));
    }
    Ok(())
}

pub fn validate_run_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("invalid run id: must not be empty".to_string());
    }
    if id.len() > 128 {
        return Err(format!(
            "invalid run id {:?}: must be at most 128 characters",
            id
        ));
    }
    if id.starts_with('.')
        || id.starts_with('-')
        || id.ends_with('.')
        || id.contains("..")
        || id.ends_with(".lock")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    {
        return Err(format!(
            "invalid run id {:?}: only ASCII letters, digits, '.', '-' and '_' are allowed (no leading '.' or '-', no '..')",
            id
        ));
    }
    Ok(())
}

pub fn resolve_base_commit(start_dir: &Path, base: &str) -> Result<String, String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", &format!("{base}^{{commit}}")])
        .current_dir(start_dir)
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(String::from_utf8_lossy(&o.stdout).trim().to_string()),
        _ => Err(format!("base {base} is not a commit")),
    }
}

pub fn validate_request_id(id: &str) -> Result<(), String> {
    if id.is_empty() {
        return Err("invalid --request value: must not be empty".to_string());
    }
    if id.len() > 64 {
        return Err(format!(
            "invalid --request value {:?}: must be at most 64 characters",
            id
        ));
    }
    if !id
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "invalid --request value {:?}: only ASCII letters, digits, '-' and '_' are allowed",
            id
        ));
    }
    Ok(())
}

fn resolve_git_roots() -> Result<Option<(PathBuf, PathBuf, PathBuf)>, String> {
    let out = Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--show-toplevel",
            "--git-dir",
            "--git-common-dir",
        ])
        .output()
        .map_err(|e| format!("git not found: {e}"))?;
    if !out.status.success() {
        return Ok(None);
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let (Some(toplevel), Some(git_dir), Some(common_dir_raw)) =
        (lines.next(), lines.next(), lines.next())
    else {
        return Ok(None);
    };
    let start_dir = PathBuf::from(toplevel.trim());
    let git_dir = git_dir.trim();
    let common_dir_str = common_dir_raw.trim();
    let common_dir = PathBuf::from(common_dir_str);
    let root = if git_dir != common_dir_str {
        let main = (|| -> Option<PathBuf> {
            if common_dir.file_name()? != ".git" {
                return None;
            }
            let parent = common_dir.parent()?;
            let parent_canon = parent.canonicalize().ok()?;
            let start_canon = start_dir.canonicalize().ok()?;
            if parent_canon == start_canon {
                return None;
            }
            Some(parent.to_path_buf())
        })();
        main.ok_or_else(|| {
            format!(
                "cannot find main checkout for linked worktree {}",
                start_dir.display()
            )
        })?
    } else {
        start_dir.clone()
    };
    Ok(Some((start_dir, root, common_dir)))
}

pub fn run_dispatch(args: &DispatchArgs) -> i32 {
    if let Err(e) = validate_run_id(&args.id) {
        eprintln!("error: {e}");
        return 2;
    }
    if let Some(ref req) = args.request {
        if let Err(e) = validate_request_id(req) {
            eprintln!("error: {e}");
            return 2;
        }
    }
    if let Some(ref surface) = args.surface {
        if let Err(e) = blyte_agent::sandbox::validate_surface_id(surface) {
            eprintln!("blyte: {e}");
            return 2;
        }
    }
    if let Some(ref started_by) = args.started_by {
        if let Err(e) = crate::surface_dir::validate_surface_name(started_by) {
            eprintln!("blyte: {e}");
            return 2;
        }
    }
    if let Ok(home) = crate::skill::home_dir() {
        if let Ok(Some(path)) = crate::skill::ensure_context_block(&home) {
            eprintln!(
                "blyte: added context rules to {} (they apply from the next Claude session)",
                path.display()
            );
        }
    }

    let (start_dir, root, common_dir) = match resolve_git_roots() {
        Ok(Some(dirs)) => dirs,
        Ok(None) => return crate::dispatch_in_place::run(args),
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    crate::registry::register(&root);

    let loaded_config = match crate::config::load_layered(&start_dir, None) {
        Ok(loaded) => loaded,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };
    let from_main = loaded_config.repo_from_main;
    let raw_toml = loaded_config.repo_raw_toml;
    let gate_origin = loaded_config.gate_origin;
    let dispatch_cfg = loaded_config.config.dispatch;
    let comments = match crate::config::comment_mode(dispatch_cfg.comments.as_deref()) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    let mut left_out: Vec<(String, String)> = Vec::new();
    let (gate, gate_source) = if args.research {
        research_gate()
    } else if let Some(ref g) = args.gate {
        (g.clone(), "flag")
    } else if let Some(ref g) = dispatch_cfg.gate {
        match gate_origin {
            Some(crate::config::GateOrigin::ExplicitConfig) => {
                if g.trim().is_empty() {
                    eprintln!(
                        "error: the gate in --config is empty; fix [dispatch] gate or pass --gate."
                    );
                    return 2;
                }
                (g.clone(), "config")
            }
            Some(crate::config::GateOrigin::UserConfig) => {
                if g.trim().is_empty() {
                    eprintln!("error: the gate in user config is empty; fix [dispatch] gate or pass --gate.");
                    return 2;
                }
                (g.clone(), "user config")
            }
            Some(crate::config::GateOrigin::RepoConfig { .. }) | None => {
                let drift = match raw_toml.as_deref() {
                    Some(content) => load_gate_drift_from_content(&root, content, g),
                    None => {
                        let toml_path = if from_main {
                            root.join("blyte.toml")
                        } else {
                            start_dir.join("blyte.toml")
                        };
                        load_gate_drift(&root, &toml_path, g)
                    }
                };
                let drift = match drift {
                    Ok(v) => v,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 2;
                    }
                };
                left_out = drift.left_out;
                if let Some(warning) = drift.warning {
                    eprintln!("{warning}");
                }
                if !left_out.is_empty() {
                    let formatted: Vec<String> = left_out
                        .iter()
                        .map(|(cmd, reason)| format!("{cmd} ({reason})"))
                        .collect();
                    eprintln!(
                        "blyte: the gate is partial; left out: {}",
                        formatted.join("; ")
                    );
                }
                let source = if from_main {
                    "blyte.toml (main checkout)"
                } else {
                    "blyte.toml"
                };
                (g.clone(), source)
            }
        }
    } else {
        eprintln!(
            "no gate: pass --gate, supply --config / BLYTE_CONFIG / ~/.config/blyte/config.toml, or run blyte init to write blyte.toml"
        );
        return 2;
    };

    if let Err(e) = check_run_id_case_collision(&root, &args.id) {
        eprintln!("error: {e}");
        return 2;
    }

    let model = args.model.as_ref().or(dispatch_cfg.model.as_ref());
    if let Err(e) = check_pre_dispatch_auth(model.map(String::as_str)) {
        eprintln!("error: {e}");
        return 2;
    }
    if let Err(e) =
        crate::clean::ensure_disk_space_or_prune_caches(&root, crate::clean::DEFAULT_MIN_FREE_BYTES)
    {
        eprintln!("error: {e}");
        return 2;
    }
    let (max_seconds, max_turns) = if args.research {
        research_budgets(args)
    } else {
        (
            args.max_seconds.or(dispatch_cfg.max_seconds),
            args.max_turns.or(dispatch_cfg.max_turns),
        )
    };
    let max_cost = resolve_max_cost(args.max_cost_usd, dispatch_cfg.max_cost);
    let fold_budget = args.fold_budget.or(dispatch_cfg.fold_budget);
    let network = args
        .network
        .as_deref()
        .or(dispatch_cfg.network.as_deref())
        .unwrap_or("on");

    let wt_parent = root.join(".wt");
    let worktree_dir = wt_parent.join(&args.id);
    let branch = format!("wip/{}", args.id);
    let task_md_path = wt_parent.join(format!("{}.task.md", args.id));
    let summary_path = wt_parent.join(format!("{}.json", args.id));
    let fixround_path = crate::fix_round::record_path(&wt_parent, &args.id);

    let existing_fixround = if args.research {
        None
    } else {
        match crate::fix_round::load_record(&fixround_path) {
            Ok(rec) => rec,
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        }
    };

    let resuming_fix_round = !args.research
        && !summary_path.exists()
        && matches!(
            existing_fixround,
            Some(crate::fix_round::FixRoundRecord::Started { .. })
        );

    let (task_content, recorded_task_file) = match load_task_text(
        args.task_file.as_deref(),
        args.plan.as_deref(),
        args.plan_task.as_deref(),
        &start_dir,
        (!args.research).then_some(args.base.as_str()),
    ) {
        Ok(Some(pair)) => pair,
        Ok(None) if resuming_fix_round => {
            let start_path = wt_parent.join(format!("{}.start.json", args.id));
            match read_start_task_content(&root, &start_path) {
                Ok(content) => (content, None),
                Err(e) => {
                    eprintln!("error: {e}");
                    return 2;
                }
            }
        }
        Ok(None) => {
            eprintln!("error: give a task file, or --plan with --plan-task");
            if args.research {
                eprintln!(
                    "A research question needs these sections:\n\n{}",
                    crate::research_brief::TEMPLATE
                );
            }
            return 2;
        }
        Err(msg) => {
            eprintln!("{msg}");
            return 2;
        }
    };

    let brief_missing = args
        .research
        .then(|| crate::research_brief::missing_sections(&task_content));
    if let Some(ref missing) = brief_missing {
        if !args.no_brief_check {
            if !missing.is_empty() {
                eprintln!(
                    "blyte: warning: the research question has no section for: {}. Questions with all four run faster and fail less (the template: blyte dispatch {} --research); --no-brief-check hides this.",
                    missing.join(", "),
                    args.id
                );
            }
            let unverified = crate::research_brief::unverified_inputs(&task_content, &root);
            if !unverified.is_empty() {
                let paths: Vec<String> =
                    unverified.iter().map(|p| p.display().to_string()).collect();
                eprintln!(
                    "blyte: the question names a report that did not pass blyte's checks: {}. Use a verified report, or --no-brief-check to start anyway.",
                    paths.join(", ")
                );
                return 2;
            }
        }
    }

    let home = std::env::var_os("HOME").map(PathBuf::from);
    let main_checkout = root.clone();
    let config_allow_read = match crate::config::expand_allow_read(
        &dispatch_cfg.allow_read,
        home.as_deref(),
        &main_checkout,
    ) {
        Ok(paths) => paths,
        Err(e) => {
            eprintln!("{e}");
            return 2;
        }
    };

    if !args.no_path_check {
        let mut readable = vec![start_dir.clone(), root.clone()];
        readable.extend(config_allow_read.iter().cloned());
        readable.extend(args.allow_read.iter().cloned());
        let bad = if args.research {
            unreadable_paths_for_research(&task_content, &readable)
        } else {
            unreadable_paths(&task_content, &readable)
        };
        if !bad.is_empty() {
            let shown: Vec<String> = bad
                .iter()
                .take(5)
                .map(|p| p.display().to_string())
                .collect();
            eprintln!(
                "blyte: the task names paths this run cannot read: {}. Add --allow-read <dir> for each (or --no-path-check to start anyway).",
                shown.join(", ")
            );
            if args.research {
                return 2;
            }
        }
    }

    let task_file_recorded =
        recorded_task_file.unwrap_or_else(|| task_md_path.display().to_string());

    let start_path = wt_parent.join(format!("{}.start.json", args.id));
    if start_path.exists() {
        let start_str = match std::fs::read_to_string(&start_path) {
            Ok(s) => s,
            Err(e) => {
                eprintln!("error reading {}: {e}", start_path.display());
                return 2;
            }
        };
        let start_val: serde_json::Value = match serde_json::from_str(&start_str) {
            Ok(v) => v,
            Err(e) => {
                eprintln!("error parsing {}: {e}", start_path.display());
                return 2;
            }
        };
        let alive = match crate::clean::run_process_alive(&start_val) {
            Ok(a) => a,
            Err(e) => {
                eprintln!("error in {}: {e}", start_path.display());
                return 2;
            }
        };
        let Some(started_at) = start_val.get("started_at").and_then(|v| v.as_u64()) else {
            eprintln!("error: missing started_at in {}", start_path.display());
            return 2;
        };
        if alive {
            let finished_since_start = if summary_path.exists() {
                let meta = match std::fs::metadata(&summary_path) {
                    Ok(m) => m,
                    Err(e) => {
                        eprintln!("error reading metadata of {}: {e}", summary_path.display());
                        return 2;
                    }
                };
                let mtime = match meta.modified() {
                    Ok(t) => t,
                    Err(e) => {
                        eprintln!("error reading mtime of {}: {e}", summary_path.display());
                        return 2;
                    }
                };
                let mtime_secs = match mtime.duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => d.as_secs(),
                    Err(e) => {
                        eprintln!("error reading timestamp of {}: {e}", summary_path.display());
                        return 2;
                    }
                };
                mtime_secs >= started_at
            } else {
                false
            };
            if !finished_since_start {
                let pid_opt = start_val.get("pid").and_then(|v| v.as_i64());
                let dispatch_pid_opt = start_val.get("dispatch_pid").and_then(|v| v.as_i64());
                let live_pid = match (pid_opt, dispatch_pid_opt) {
                    (Some(p), _) if crate::clean::is_pid_alive(p) => p,
                    (_, Some(dp)) if crate::clean::is_pid_alive(dp) => dp,
                    (_, Some(dp)) => dp,
                    (Some(p), None) => p,
                    (None, None) => unreachable!(),
                };
                eprintln!(
                    "error: run {} is still running (pid {live_pid}). Wait for it to finish, or dispatch with a new ID.",
                    args.id
                );
                return 2;
            }
        }
    }

    let mut replaced_reason: Option<String> = None;
    let mut need_worktree_add = false;
    let base_commit: Option<String> = if !args.research {
        if let Some(crate::fix_round::FixRoundRecord::Started {
            pre_round_sha,
            fallbacks_sent,
            concerns_sent,
            started_at: round_started_at,
        }) = existing_fixround.clone()
        {
            if !summary_path.exists() {
                if !worktree_dir.exists() {
                    eprintln!("error: missing worktree {}", worktree_dir.display());
                    return 2;
                }
                let base_sha = match read_start_base_sha(&start_path) {
                    Ok(sha) => sha,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 2;
                    }
                };
                let report_path = wt_parent.join(format!("{}.report.json", args.id));
                let log_path = wt_parent.join(format!("{}.log", args.id));
                let fix_report_path = wt_parent.join(format!("{}.fix.report.json", args.id));
                let pass1 = match parse_pass_report(&report_path, &args.sandbox) {
                    Ok(r) => r,
                    Err(e) => {
                        eprintln!("error: {e}");
                        return 2;
                    }
                };
                let current_exe = match std::env::current_exe() {
                    Ok(p) => p,
                    Err(e) => {
                        eprintln!("error getting current executable: {e}");
                        return 2;
                    }
                };
                let configured_gate = gate;
                let passed_key = Some(crate::passed_trees::check_key(
                    &configured_gate,
                    &dispatch_cfg.env,
                ));
                let effective_gate = if comments == crate::config::CommentMode::Gate {
                    gate_with_comment_step(&configured_gate, &comment_step(&current_exe, &base_sha))
                } else {
                    configured_gate
                };
                let mut warnings = Vec::new();
                if let Err(err_msg) = git_reset_hard(&worktree_dir, &pre_round_sha) {
                    let summary = build_error_summary(
                        &args.id,
                        &worktree_dir,
                        branch,
                        err_msg,
                        pass1.sandbox,
                        &log_path,
                        &report_path,
                        gate_source,
                        warnings,
                    );
                    return finish_summary(&summary, &root);
                }
                let impl_cfg = ImplementerConfig {
                    current_exe: &current_exe,
                    worktree_dir: &worktree_dir,
                    root: &root,
                    id: &args.id,
                    gate: &effective_gate,
                    env: &dispatch_cfg.env,
                    model: model.map(String::as_str),
                    max_seconds,
                    max_turns,
                    max_cost,
                    fold_budget,
                    sandbox: &args.sandbox,
                    network,
                    config_allow_read: &config_allow_read,
                    cli_allow_read: &args.allow_read,
                    pass_env: &args.pass_env,
                    research: false,
                    no_claim_check: args.no_claim_check,
                    left_out: &left_out,
                    snapshot_dir: None,
                    snapshot_manifest: None,
                };
                let (fix_summary, round_report) = match execute_fix_round(
                    &root,
                    &start_path,
                    &impl_cfg,
                    &log_path,
                    &fix_report_path,
                    &fixround_path,
                    passed_key.as_deref(),
                    &base_sha,
                    &task_content,
                    pre_round_sha,
                    fallbacks_sent,
                    concerns_sent,
                    round_started_at,
                    &mut warnings,
                ) {
                    Ok(res) => res,
                    Err(err_msg) => {
                        let summary = build_error_summary(
                            &args.id,
                            &worktree_dir,
                            branch,
                            err_msg,
                            pass1.sandbox,
                            &log_path,
                            &report_path,
                            gate_source,
                            warnings,
                        );
                        return finish_summary(&summary, &root);
                    }
                };
                let commits = git_commits_since(&worktree_dir, &base_sha);
                let changed_files = git_changed_files_since(&worktree_dir, &base_sha);
                let kept = fix_summary.kept;
                let mut combined_issues = pass1.issues;
                combined_issues.extend(round_report.issues);
                let summary = DispatchSummary {
                    id: args.id.clone(),
                    worktree: worktree_dir.display().to_string(),
                    branch,
                    outcome: "verified",
                    exit: exit_code("verified"),
                    error: pass1.error,
                    commits,
                    changed_files,
                    final_message: crate::fix_round::combined_final_message(
                        pass1.final_message,
                        round_report.final_message,
                        kept,
                    ),
                    turns: pass1.turns.saturating_add(round_report.turns),
                    gate_attempts: pass1.gate_attempts,
                    gate_failures: pass1.gate_failures,
                    cost_usd: crate::fix_round::sum_costs(pass1.cost_usd, round_report.cost_usd),
                    model: pass1.model.or(round_report.model),
                    seconds: pass1.seconds.saturating_add(round_report.seconds),
                    sandbox: pass1.sandbox,
                    log: log_path.display().to_string(),
                    report: report_path.display().to_string(),
                    gate_source,
                    research_report: None,
                    base_check_seconds: pass1.base_check_seconds,
                    warnings,
                    fix_round: Some(fix_summary),
                    issues: combined_issues,
                    review_findings: Vec::new(),
                };
                return finish_summary(&summary, &root);
            }
        }

        let resolved_base = match resolve_base_commit(&start_dir, &args.base) {
            Ok(sha) => sha,
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        };

        let branch_ref = format!("refs/heads/{branch}");
        let branch_out = Command::new("git")
            .args(["show-ref", "--verify", "--quiet", &branch_ref])
            .current_dir(&root)
            .output();
        let mut branch_exists = match branch_out {
            Ok(o) if o.status.success() => true,
            Ok(o) if o.status.code() == Some(1) => false,
            Ok(o) => {
                eprintln!(
                    "error: git show-ref --verify --quiet {branch_ref}: {}",
                    String::from_utf8_lossy(&o.stderr).trim()
                );
                return 2;
            }
            Err(e) => {
                eprintln!("error: git show-ref --verify --quiet {branch_ref}: {e}");
                return 2;
            }
        };

        if worktree_dir.exists() || branch_exists {
            match crate::clean::remove_finished_run(&root, &args.id) {
                Ok(Some(reason)) => {
                    replaced_reason = Some(reason);
                    branch_exists = false;
                }
                Ok(None) => {}
                Err(e) => {
                    eprintln!("error: could not remove the earlier run {}: {e}", args.id);
                    return 2;
                }
            }
        }

        if !worktree_dir.exists() {
            if branch_exists {
                return refuse_in_use(
                    &wt_parent,
                    &args.id,
                    &branch_exists_message(&root, &branch, &args.id),
                );
            }
            need_worktree_add = true;
        } else {
            let wt_head = match Command::new("git")
                .args([
                    "-C",
                    worktree_dir.to_str().unwrap(),
                    "rev-parse",
                    "--verify",
                    "HEAD^{commit}",
                ])
                .output()
            {
                Ok(o) if o.status.success() => {
                    String::from_utf8_lossy(&o.stdout).trim().to_string()
                }
                Ok(o) => {
                    eprintln!(
                        "error: git -C {} rev-parse HEAD failed: {}",
                        worktree_dir.display(),
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                    return 2;
                }
                Err(e) => {
                    eprintln!("error: failed to execute git rev-parse: {e}");
                    return 2;
                }
            };
            let ancestor_out = Command::new("git")
                .args(["merge-base", "--is-ancestor", &resolved_base, &wt_head])
                .current_dir(&root)
                .output();
            match ancestor_out {
                Ok(o) if o.status.success() => {}
                Ok(o) if o.status.code() == Some(1) => {
                    let short_wt_head = &wt_head[..wt_head.len().min(7)];
                    let short_base = &resolved_base[..resolved_base.len().min(7)];
                    eprintln!(
                        "error: .wt/{id} is from an earlier run based on {short_wt_head}, which does not contain {short_base} ({base_name}). Run `blyte clean`, remove it with `git worktree remove .wt/{id}` and `git branch -D wip/{id}` if it is not needed, or dispatch with a new ID.",
                        id = args.id,
                        base_name = args.base,
                    );
                    return 2;
                }
                Ok(o) => {
                    eprintln!(
                        "error: git merge-base --is-ancestor failed: {}",
                        String::from_utf8_lossy(&o.stderr).trim()
                    );
                    return 2;
                }
                Err(e) => {
                    eprintln!("error: failed to execute git merge-base --is-ancestor: {e}");
                    return 2;
                }
            }
        }
        Some(resolved_base)
    } else if worktree_dir.exists() {
        return refuse_in_use(
            &wt_parent,
            &args.id,
            &format!("error: {} already exists", worktree_dir.display()),
        );
    } else {
        None
    };

    let replaced_earlier_run = replaced_reason.is_some();
    let fix_round_already_done = !replaced_earlier_run
        && matches!(
            existing_fixround,
            Some(crate::fix_round::FixRoundRecord::Done { .. })
        );

    let archive_rel = match archive_run_records(&root, &args.id) {
        Ok(rel) => rel,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    if let Some(reason) = replaced_reason {
        if let Some(ref rel) = archive_rel {
            eprintln!(
                "dispatch: replaced the earlier run {} ({reason}); its records are in {rel}/",
                args.id
            );
        } else {
            eprintln!("dispatch: replaced the earlier run {} ({reason})", args.id);
        }
    }

    let started_at = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut tags = args.tags.clone();
    if args.research {
        tags.push("research".to_string());
    }
    let session = crate::usage_log::session_from(
        std::env::var("BLYTE_SESSION").ok(),
        std::env::var("CLAUDE_CODE_SESSION_ID").ok(),
    );
    let mut initial_start = serde_json::json!({
        "id": args.id,
        "pid": std::process::id(),
        "dispatch_pid": std::process::id(),
        "started_at": started_at,
        "starting": true,
        "tags": tags,
        "plan": args.plan,
        "plan_task": args.plan_task,
        "request": args.request,
        "surface": args.surface,
        "base": args.base,
    });
    if let Some(ref started_by) = args.started_by {
        initial_start["started_by"] = serde_json::json!(started_by);
    }
    if let Some(ref s) = session {
        initial_start["session"] = serde_json::json!(s);
    }
    if let Some(ref missing) = brief_missing {
        initial_start["research"] = serde_json::json!(true);
        initial_start["brief_missing"] = serde_json::json!(missing);
    }
    if let Err(err) = std::fs::create_dir_all(&wt_parent)
        .and_then(|()| write_start_record(&start_path, &initial_start))
    {
        eprintln!(
            "error: could not write the start record {}: {err}",
            start_path.display()
        );
        return 2;
    }
    let mut start_guard = StartRecordGuard {
        path: start_path.clone(),
        armed: true,
    };

    if !args.research {
        crate::clean::spawn_background_clean(&root, Some(&args.id));
    }

    let mut worktree_guard = PreSpawnWorktreeGuard {
        root: root.clone(),
        worktree_dir: worktree_dir.clone(),
        branch: None,
        armed: false,
    };

    if args.research {
        if let Err(e) = create_research_scratch_dir(&worktree_dir) {
            eprintln!("{e}");
            return 2;
        }
        worktree_guard.armed = true;
    } else if need_worktree_add {
        let base_ref = base_commit.as_deref().unwrap();
        let add_out = Command::new("git")
            .args([
                "worktree",
                "add",
                "-b",
                &branch,
                worktree_dir.to_str().unwrap(),
                base_ref,
            ])
            .current_dir(&root)
            .output();
        match add_out {
            Ok(o) if o.status.success() => {
                worktree_guard.branch = Some(branch.clone());
                worktree_guard.armed = true;
            }
            Ok(o) => {
                eprintln!(
                    "error: git worktree add failed: {}",
                    String::from_utf8_lossy(&o.stderr)
                );
                return 2;
            }
            Err(e) => {
                eprintln!("error: failed to execute git worktree add: {e}");
                return 2;
            }
        }
    }

    let exclude_path = common_dir.join("info").join("exclude");
    if let Some(parent) = exclude_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let content = std::fs::read_to_string(&exclude_path).unwrap_or_default();
    if !content.lines().any(|l| l.trim() == ".wt/") {
        let mut new_content = content;
        if !new_content.is_empty() && !new_content.ends_with('\n') {
            new_content.push('\n');
        }
        new_content.push_str(".wt/\n");
        let _ = std::fs::write(&exclude_path, new_content);
    }

    let base_sha = if need_worktree_add {
        base_commit.clone().unwrap()
    } else {
        let base_out = Command::new("git")
            .args(["-C", worktree_dir.to_str().unwrap(), "rev-parse", "HEAD"])
            .output();
        match base_out {
            Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
            _ => {
                eprintln!("error: could not resolve HEAD in worktree");
                return 2;
            }
        }
    };

    if !args.research {
        if let Some(ref setup_cmd) = dispatch_cfg.setup {
            let first_line = setup_cmd.lines().next().unwrap_or("");
            eprintln!("setup: {first_line}");
            let setup_log_path = wt_parent.join(format!("{}.setup.log", args.id));
            if let Err(msg) = crate::setup::run_setup(
                setup_cmd,
                &worktree_dir,
                &root,
                &dispatch_cfg.env,
                &setup_log_path,
                crate::setup::SETUP_TIMEOUT,
            ) {
                let outcome = "blocked";
                let exit = exit_code(outcome);
                let first_line_err = msg.lines().next().unwrap_or("").to_string();
                let summary = DispatchSummary {
                    id: args.id.clone(),
                    worktree: worktree_dir.display().to_string(),
                    branch: branch.clone(),
                    outcome,
                    exit,
                    error: Some(first_line_err),
                    commits: Vec::new(),
                    changed_files: Vec::new(),
                    final_message: Some(msg),
                    turns: 0,
                    gate_attempts: 0,
                    gate_failures: Vec::new(),
                    cost_usd: None,
                    model: None,
                    seconds: 0,
                    sandbox: args.sandbox.clone(),
                    log: if setup_log_path.is_file() {
                        setup_log_path.display().to_string()
                    } else {
                        String::new()
                    },
                    report: "".to_string(),
                    gate_source,
                    research_report: None,
                    base_check_seconds: None,
                    warnings: Vec::new(),
                    fix_round: None,
                    issues: Vec::new(),
                    review_findings: Vec::new(),
                };
                start_guard.armed = false;
                worktree_guard.armed = false;
                return finish_summary(&summary, &root);
            }
        }
    }

    // 4. Write task file and spawn child process
    let _ = std::fs::create_dir_all(&wt_parent);
    if let Err(e) = std::fs::write(&task_md_path, &task_content) {
        eprintln!("error writing task file {}: {e}", task_md_path.display());
        return 2;
    }

    let log_path = wt_parent.join(format!("{}.log", args.id));
    let report_path = wt_parent.join(format!("{}.report.json", args.id));
    let research_report_path = wt_parent.join(format!("{}.report.md", args.id));

    let configured_gate = gate;
    let passed_key = (!args.research)
        .then(|| crate::passed_trees::check_key(&configured_gate, &dispatch_cfg.env));
    let (base_check_decision, base_tree) = match decide_base_check(
        &root,
        &worktree_dir,
        &base_sha,
        &configured_gate,
        &dispatch_cfg.env,
        args.research,
        args.no_base_check,
        dispatch_cfg.base_check,
        crate::passed_trees::now_secs(),
    ) {
        Ok(res) => res,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    if base_check_decision == BaseCheckDecision::AlreadyPassed {
        eprintln!("base check: this commit's content already passed");
    }

    let current_exe = match std::env::current_exe() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("error getting current executable: {e}");
            return 2;
        }
    };

    let gate = if !args.research && comments == crate::config::CommentMode::Gate {
        gate_with_comment_step(&configured_gate, &comment_step(&current_exe, &base_sha))
    } else {
        configured_gate
    };

    let mut base_wt_guard: Option<BaseWorktreeGuard> = None;
    let base_check_dir = if !args.research && base_check_decision == BaseCheckDecision::Run {
        match BaseWorktreeGuard::acquire(&root, &wt_parent, &args.id, &base_sha) {
            Ok(guard) => {
                let dir = guard.path().to_path_buf();
                base_wt_guard = Some(guard);
                Some(dir)
            }
            Err(e) => {
                eprintln!("error creating base check worktree: {e}");
                return 2;
            }
        }
    } else {
        None
    };

    let research_sources = args
        .research
        .then(|| research_source_block(&root, &config_allow_read, &args.allow_read));
    let task_prompt = if let Some(block) = &research_sources {
        wrap_research(&format!("{block}\n\n{task_content}"), &root)
    } else {
        let mut prompt =
            wrap_task_with_comments(&task_content, comments != crate::config::CommentMode::Off);
        if let Some(qs) = quick_steps(&gate) {
            prompt.push_str("\n\n");
            prompt.push_str(&qs);
        }
        prompt
    };

    let impl_cfg = ImplementerConfig {
        current_exe: &current_exe,
        worktree_dir: &worktree_dir,
        root: &root,
        id: &args.id,
        gate: &gate,
        env: &dispatch_cfg.env,
        model: model.map(String::as_str),
        max_seconds,
        max_turns,
        max_cost,
        fold_budget,
        sandbox: &args.sandbox,
        network,
        config_allow_read: &config_allow_read,
        cli_allow_read: &args.allow_read,
        pass_env: &args.pass_env,
        research: args.research,
        no_claim_check: args.no_claim_check,
        left_out: &left_out,
        snapshot_dir: None,
        snapshot_manifest: None,
    };

    let comments_str = if args.research {
        "off"
    } else {
        match comments {
            crate::config::CommentMode::Gate => "gate",
            crate::config::CommentMode::Review => "review",
            crate::config::CommentMode::Off => "off",
        }
    };
    let env_names: Vec<&str> = dispatch_cfg.env.keys().map(String::as_str).collect();
    if let Err(e) = run_implementer_pass_with_base(
        &impl_cfg,
        &log_path,
        None,
        &report_path,
        &task_prompt,
        base_check_dir.as_deref(),
        Some(&base_sha),
        |pid| {
            start_guard.armed = false;
            worktree_guard.armed = false;
            let mut start_json = serde_json::json!({
                "id": args.id,
                "pid": pid,
                "dispatch_pid": std::process::id(),
                "started_at": started_at,
                "task_file": task_file_recorded,
                "gate": gate,
                "tags": tags,
                "env": env_names,
                "max_turns": max_turns,
                "max_seconds": max_seconds,
                "plan": args.plan,
                "plan_task": args.plan_task,
                "request": args.request,
                "surface": args.surface,
                "base": args.base,
                "base_sha": base_commit,
                "base_check": base_check_decision.as_json(),
                "comments": comments_str,
            });
            if let Some(ref started_by) = args.started_by {
                start_json["started_by"] = serde_json::json!(started_by);
            }
            if let Some(ref session) = session {
                start_json["session"] = serde_json::json!(session);
            }
            if let Some(ref missing) = brief_missing {
                start_json["research"] = serde_json::json!(true);
                start_json["brief_missing"] = serde_json::json!(missing);
            }
            if !left_out.is_empty() {
                start_json["gate_left_out"] = serde_json::json!(left_out
                    .iter()
                    .map(|(command, reason)| serde_json::json!({
                        "command": command,
                        "reason": reason,
                    }))
                    .collect::<Vec<_>>());
            }
            if let Err(err) = write_start_record(&start_path, &start_json) {
                eprintln!(
                    "error: could not write the start record {}: {err}",
                    start_path.display()
                );
            }
        },
    ) {
        eprintln!("{e}");
        return 2;
    }
    drop(base_wt_guard);

    let scratch_report = worktree_dir.join("report.md");
    if args.research {
        let is_non_empty = std::fs::metadata(&scratch_report)
            .map(|m| m.len() > 0)
            .unwrap_or(false);
        if is_non_empty {
            if let Err(err_msg) = copy_research_reports(
                &scratch_report,
                &research_report_path,
                args.report_to.as_deref(),
                research_sources.as_deref(),
            ) {
                if research_report_path.exists() {
                    if let Err(err) =
                        crate::provenance::mark_if_unverified(&research_report_path, "error", None)
                    {
                        eprintln!(
                            "error: could not mark {} as not verified: {err}",
                            research_report_path.display()
                        );
                    }
                }
                let summary = build_error_summary(
                    &args.id,
                    &worktree_dir,
                    branch,
                    err_msg,
                    args.sandbox.clone(),
                    &log_path,
                    &report_path,
                    gate_source,
                    Vec::new(),
                );
                return finish_summary(&summary, &root);
            }
        }
    }

    // 5. Read report, commits and changed files
    let mut commits = git_commits_since(&worktree_dir, &base_sha);
    let mut changed_files = git_changed_files_since(&worktree_dir, &base_sha);

    let pass1 = match parse_pass_report(&report_path, &args.sandbox) {
        Ok(r) => r,
        Err(err_msg) => pass_report_from_error(err_msg, &args.sandbox),
    };

    let outcome = if args.research {
        research_outcome(&pass1.report_outcome)
    } else {
        dispatch_outcome(&pass1.report_outcome, commits.len())
    };
    let exit = exit_code(outcome);

    if args.research {
        if research_report_path.exists() {
            if let Err(err) = crate::provenance::mark_if_unverified(
                &research_report_path,
                outcome,
                pass1.report_turns,
            ) {
                eprintln!(
                    "error: could not mark {} as not verified: {err}",
                    research_report_path.display()
                );
            }
        }
        if let Some(ref report_to) = args.report_to {
            if report_to.exists() {
                if let Err(err) =
                    crate::provenance::mark_if_unverified(report_to, outcome, pass1.report_turns)
                {
                    eprintln!(
                        "error: could not mark {} as not verified: {err}",
                        report_to.display()
                    );
                }
            }
        }
    }

    let research_report = if args.research && research_report_path.exists() {
        Some(research_report_path.display().to_string())
    } else {
        None
    };

    let mut warnings = record_passed_after_run(
        &root,
        &worktree_dir,
        args.research,
        base_check_decision,
        base_tree.as_deref(),
        passed_key.as_deref(),
        outcome,
        pass1.base_check_passed,
    );
    for warning in &warnings {
        eprintln!("warning: {warning}");
    }

    let mut final_message = pass1.final_message;
    let mut turns = pass1.turns;
    let mut cost_usd = pass1.cost_usd;
    let mut seconds = pass1.seconds;
    let mut summary_model = pass1.model;
    let mut issues = pass1.issues;
    let mut fix_round_summary: Option<crate::fix_round::FixRoundSummary> = None;

    if outcome == "verified" && !args.research {
        let first_review = match crate::queue_actions::evaluate_verified_run(&root, &args.id) {
            Ok(mr) => mr,
            Err(err) => {
                eprintln!(
                    "warning: post-dispatch review check failed for {}: {err}",
                    args.id
                );
                None
            }
        };

        if !fix_round_already_done
            && crate::fix_round::should_run(
                args.research,
                outcome,
                dispatch_cfg.fix_round,
                first_review.as_ref(),
            )
        {
            let review_ref = first_review.as_ref().unwrap();
            let pre_round_sha = match git_head_sha(&worktree_dir) {
                Ok(sha) => sha,
                Err(err_msg) => {
                    let summary = build_error_summary(
                        &args.id,
                        &worktree_dir,
                        branch,
                        err_msg,
                        pass1.sandbox,
                        &log_path,
                        &report_path,
                        gate_source,
                        warnings,
                    );
                    return finish_summary(&summary, &root);
                }
            };
            let fallbacks_sent = if crate::fix_round::confirmed_count(review_ref) > 0 {
                match crate::fix_round::collect_confirmed_fallbacks(
                    &root,
                    &args.id,
                    &worktree_dir,
                    review_ref,
                ) {
                    Ok(fbs) => fbs,
                    Err(err_msg) => {
                        let summary = build_error_summary(
                            &args.id,
                            &worktree_dir,
                            branch,
                            err_msg,
                            pass1.sandbox,
                            &log_path,
                            &report_path,
                            gate_source,
                            warnings,
                        );
                        return finish_summary(&summary, &root);
                    }
                }
            } else {
                Vec::new()
            };
            let concerns_sent = review_ref.concerns.clone();
            let round_started_at =
                match std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH) {
                    Ok(d) => d.as_secs(),
                    Err(e) => {
                        let summary = build_error_summary(
                            &args.id,
                            &worktree_dir,
                            branch,
                            format!("system clock before UNIX_EPOCH: {e}"),
                            pass1.sandbox,
                            &log_path,
                            &report_path,
                            gate_source,
                            warnings,
                        );
                        return finish_summary(&summary, &root);
                    }
                };
            let started_record = crate::fix_round::FixRoundRecord::Started {
                pre_round_sha: pre_round_sha.clone(),
                fallbacks_sent: fallbacks_sent.clone(),
                concerns_sent: concerns_sent.clone(),
                started_at: round_started_at,
            };
            if let Err(err_msg) = crate::fix_round::write_record(&fixround_path, &started_record) {
                let summary = build_error_summary(
                    &args.id,
                    &worktree_dir,
                    branch,
                    err_msg,
                    pass1.sandbox,
                    &log_path,
                    &report_path,
                    gate_source,
                    warnings,
                );
                return finish_summary(&summary, &root);
            }

            let fix_report_path = wt_parent.join(format!("{}.fix.report.json", args.id));
            match execute_fix_round(
                &root,
                &start_path,
                &impl_cfg,
                &log_path,
                &fix_report_path,
                &fixround_path,
                passed_key.as_deref(),
                &base_sha,
                &task_content,
                pre_round_sha,
                fallbacks_sent,
                concerns_sent,
                round_started_at,
                &mut warnings,
            ) {
                Ok((fix_sum, round_report)) => {
                    commits = git_commits_since(&worktree_dir, &base_sha);
                    changed_files = git_changed_files_since(&worktree_dir, &base_sha);
                    turns = turns.saturating_add(round_report.turns);
                    cost_usd = crate::fix_round::sum_costs(cost_usd, round_report.cost_usd);
                    seconds = seconds.saturating_add(round_report.seconds);
                    summary_model = summary_model.or(round_report.model);
                    final_message = crate::fix_round::combined_final_message(
                        final_message,
                        round_report.final_message,
                        fix_sum.kept,
                    );
                    issues.extend(round_report.issues);
                    fix_round_summary = Some(fix_sum);
                }
                Err(err_msg) => {
                    let summary = build_error_summary(
                        &args.id,
                        &worktree_dir,
                        branch,
                        err_msg,
                        pass1.sandbox,
                        &log_path,
                        &report_path,
                        gate_source,
                        warnings,
                    );
                    return finish_summary(&summary, &root);
                }
            }
        }
    }

    // 6. Print JSON summary
    let summary = DispatchSummary {
        id: args.id.clone(),
        worktree: worktree_dir.display().to_string(),
        branch,
        outcome,
        exit,
        error: pass1.error,
        commits,
        changed_files,
        final_message,
        turns,
        gate_attempts: pass1.gate_attempts,
        gate_failures: pass1.gate_failures,
        cost_usd,
        model: summary_model,
        seconds,
        sandbox: pass1.sandbox,
        log: log_path.display().to_string(),
        report: report_path.display().to_string(),
        gate_source,
        research_report,
        base_check_seconds: pass1.base_check_seconds,
        warnings,
        fix_round: fix_round_summary,
        issues,
        review_findings: Vec::new(),
    };

    finish_summary(&summary, &root)
}

pub fn run_review(args: &ReviewArgs) -> i32 {
    let root = match resolve_git_roots() {
        Ok(Some((_, root, _))) => root,
        Ok(None) => return crate::in_place_review::review(args),
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    if args.notes.is_some() && args.verdict.is_none() {
        eprintln!("error: --notes requires --verdict");
        return 2;
    }

    if let Some(v) = args.verdict {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        if let Err(e) = crate::queue_actions::record_verdict(
            &root,
            &args.id,
            v,
            args.notes.as_deref().unwrap_or(""),
            ts,
        ) {
            eprintln!("{e}");
            return 2;
        }
        let notify_outcome = crate::surface_notify::notify_runs_changed(&root, &args.id);
        crate::surface_notify::report(&notify_outcome, &mut std::io::stderr());
        println!("recorded verdict {} for {}", v.as_str(), args.id);
        return 0;
    }

    let mut data = match crate::queue_actions::compute_review(&root, &args.id, args.diff) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    let summary_issues =
        match load_review_reported_issues_in(&data.records_dir, &args.id, data.report_val.as_ref())
        {
            Ok(issues) => issues,
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        };

    let stored_model_review = if args.model_review {
        None
    } else {
        match crate::queue_actions::read_stored_model_review_in(&data.records_dir, &args.id) {
            Ok(mr) => mr,
            Err(e) => {
                eprintln!("error: {e}");
                return 2;
            }
        }
    };
    if !args.model_review {
        data.checks
            .flags
            .extend(crate::fallback_check::flags_for_review(
                &data.fallbacks,
                stored_model_review.as_ref(),
            ));
        if let Some(ref mr) = stored_model_review {
            if let Some(flag) = mr.flag() {
                if !data
                    .checks
                    .flags
                    .iter()
                    .any(|f| f.starts_with("model review"))
                {
                    data.checks.flags.push(flag);
                }
            }
        }
    }

    if !args.model_review && !data.is_archived {
        if let Err(e) = crate::queue_actions::write_checks_file(
            &root,
            &args.id,
            &data.checks.flags,
            &data.fallbacks,
            stored_model_review.as_ref(),
        ) {
            eprintln!("{e}");
            return 2;
        }
    }

    let crate::queue_actions::ReviewComputation {
        wt,
        records_dir,
        is_archived,
        wt_exists,
        is_research: _,
        base,
        task_text: _,
        changed_files: _,
        commits_out,
        files_out,
        tree_out,
        diff_out,
        hcmds,
        reads,
        report_val,
        quote_problems,
        claim_check,
        claim_check_skipped,
        mut checks,
        fallbacks,
    } = data;

    println!("== checks");
    if checks.flags.is_empty() {
        println!("nothing flagged");
    } else {
        for flag in &checks.flags {
            println!("! {flag}");
        }
    }

    println!("== commits");
    if !wt_exists {
        println!("(worktree removed)");
    } else if !commits_out.is_empty() {
        println!("{commits_out}");
    }
    println!("== files");
    if !wt_exists {
        println!("(worktree removed)");
    } else if !files_out.is_empty() {
        println!("{files_out}");
    }
    println!("== tree");
    if !wt_exists {
        println!("(worktree removed)");
    } else if tree_out.is_empty() {
        println!("(clean)");
    } else {
        println!("{tree_out}");
    }
    println!("== report");
    if let Some(ref v) = report_val {
        if let Some(outcome) = v.get("outcome").and_then(|x| x.as_str()) {
            println!("outcome: {outcome}");
        }
        let final_message = v.get("final_message").and_then(|x| x.as_str());
        if let Some(err) = v
            .get("error")
            .and_then(|x| x.as_str())
            .filter(|s| !s.trim().is_empty())
        {
            if !final_message.is_some_and(|m| m.contains(err)) {
                println!("error: {err}");
            }
        }
        if let Some(turns) = v.get("turns").and_then(|x| x.as_u64()) {
            println!("turns: {turns}");
        }
        if let Some(cost) = v.get("cost_usd").and_then(|x| x.as_f64()) {
            println!("cost_usd: {cost}");
        }
        if let Some(msg) = final_message {
            println!("final_message: {msg}");
        }
        if let Some(ref problems) = quote_problems {
            if problems.is_empty() {
                println!("quote check: passed");
            } else {
                println!(
                    "quote check: FAILED, {} problems (the report's quotes do not match the code)",
                    problems.len()
                );
                for p in problems.iter().take(5) {
                    let cut: String = p.chars().take(200).collect();
                    println!("  {cut}");
                }
            }
        }
        if let Some(ref cc) = claim_check {
            println!(
                "claim check: {} checked, {} contradicted, {} not enough evidence, {} parse errors, {} unchecked",
                cc.checked,
                cc.contradicted.len(),
                cc.not_enough_evidence,
                cc.parse_errors,
                cc.unchecked
            );
            for f in cc.contradicted.iter().take(5) {
                let cut: String = f.text.chars().take(200).collect();
                println!("  report.md:{}: {cut}", f.line);
                println!("    {}", f.reason);
            }
        }
        if let Some(ref skipped) = claim_check_skipped {
            println!("claim check skipped: {skipped}");
        }
    }

    if let Some(ref v) = report_val {
        if let Some(failures) = v.get("gate_failures").and_then(|x| x.as_array()) {
            let entries: Vec<&str> = failures.iter().filter_map(|x| x.as_str()).collect();
            if let Some(last) = entries.last() {
                println!("== check failures");
                if entries.len() > 1 {
                    println!("({} failed attempts; the last one)", entries.len());
                }
                println!("{last}");
            }
        }
    }

    print_reported_issues(&summary_issues);

    let research_report_file = records_dir.join(format!("{}.report.md", args.id));
    if research_report_file.exists() {
        println!("== research report");
        println!("{}", research_report_file.display());
        if let Ok(content) = std::fs::read_to_string(&research_report_file) {
            for line in content.lines().take(40) {
                println!("{line}");
            }
        }
    }

    if !hcmds.is_empty() {
        println!("== host commands (may have changed things outside the worktree)");
        for cmd in hcmds {
            println!("{cmd}");
        }
    }
    if !reads.is_empty() {
        println!("== reads outside the repository");
        for cmd in reads {
            println!("{cmd}");
        }
    }

    if args.diff {
        println!("== diff");
        if !wt_exists {
            println!("(worktree removed)");
        } else if !diff_out.is_empty() {
            println!("{diff_out}");
        }
    }

    if args.model_review && wt_exists {
        let mr = crate::model_review::run(&root, &args.id, &base, &wt);
        crate::model_review::print_result(&mr);
        checks.flags.extend(crate::fallback_check::flags_for_review(
            &fallbacks,
            Some(&mr),
        ));
        if let Some(flag) = mr.flag() {
            checks.flags.push(flag);
        }
        if let Err(e) = crate::queue_actions::write_checks_file(
            &root,
            &args.id,
            &checks.flags,
            &fallbacks,
            Some(&mr),
        ) {
            eprintln!("{e}");
            return 2;
        }
    } else if args.model_review && !is_archived {
        checks
            .flags
            .extend(crate::fallback_check::flags_for_review(&fallbacks, None));
        if let Err(e) = crate::queue_actions::write_checks_file(
            &root,
            &args.id,
            &checks.flags,
            &fallbacks,
            None,
        ) {
            eprintln!("{e}");
            return 2;
        }
    } else if let Some(ref mr) = stored_model_review {
        crate::model_review::print_result(mr);
    }

    0
}

const OUTSIDE_PATHS: &[&str] = &[
    "~/",
    "$HOME",
    "/Users/",
    "/home/",
    "/private/",
    "/var/",
    "/etc/",
    "/opt/",
    "/usr/",
];

const CHANGE_WORDS: &[&str] = &[
    "rm", "rmdir", "mv", "cp", "chmod", "chown", "truncate", "dd", "tee", "ln",
];

fn contains_word(cmd: &str, word: &str) -> bool {
    let mut start = 0;
    while let Some(pos) = cmd[start..].find(word) {
        let abs_pos = start + pos;
        let before_ok = if abs_pos == 0 {
            true
        } else {
            let prev = cmd[..abs_pos].chars().next_back().unwrap();
            !prev.is_alphanumeric() && prev != '_' && prev != '-'
        };
        let after_pos = abs_pos + word.len();
        let after_ok = if after_pos >= cmd.len() {
            true
        } else {
            let next = cmd[after_pos..].chars().next().unwrap();
            !next.is_alphanumeric() && next != '_' && next != '-'
        };
        if before_ok && after_ok {
            return true;
        }
        start = abs_pos + word.len();
    }
    false
}

fn has_non_dev_null_redirect(cmd: &str) -> bool {
    let chars: Vec<char> = cmd.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '>' {
            while i < chars.len() && chars[i] == '>' {
                i += 1;
            }
            if i < chars.len() && chars[i] == '|' {
                i += 1;
            }
            while i < chars.len() && chars[i].is_whitespace() {
                i += 1;
            }
            if i >= chars.len() {
                break;
            }
            if chars[i] == '&'
                && i + 1 < chars.len()
                && (chars[i + 1].is_ascii_digit() || chars[i + 1] == '-')
            {
                i += 1;
                continue;
            }
            let target_start = i;
            while i < chars.len()
                && !chars[i].is_whitespace()
                && chars[i] != ';'
                && chars[i] != '|'
                && chars[i] != '&'
                && chars[i] != ')'
            {
                i += 1;
            }
            let target: String = chars[target_start..i].iter().collect();
            let target = target.trim_matches(|c| c == '\'' || c == '"');
            if !target.is_empty() && target != "/dev/null" {
                return true;
            }
        } else {
            i += 1;
        }
    }
    false
}

fn changes_something(cmd: &str) -> bool {
    for &word in CHANGE_WORDS {
        if contains_word(cmd, word) {
            return true;
        }
    }
    has_non_dev_null_redirect(cmd)
}

fn is_host_command(cmd: &str) -> bool {
    if cmd.contains("git push")
        || cmd.contains("sudo ")
        || cmd.contains("cache clean")
        || cmd.contains("cache prune")
        || cmd.contains("brew ")
    {
        return true;
    }

    let names_outside = OUTSIDE_PATHS.iter().any(|path| cmd.contains(path));
    names_outside && changes_something(cmd)
}

pub(crate) fn bash_commands(log: &str) -> Vec<String> {
    let cleaned = strip_ansi(log);
    let mut result = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("● bash ") {
            if let Some((cmd, _)) = rest.rsplit_once(" -> ") {
                let cmd = cmd.trim();
                if !cmd.is_empty() {
                    result.push(cmd.to_string());
                }
            }
        }
    }
    result
}

pub fn host_commands(log: &str) -> Vec<String> {
    let mut result = Vec::new();
    for cmd in bash_commands(log) {
        if is_host_command(&cmd) && !result.iter().any(|c| c == &cmd) {
            result.push(cmd);
            if result.len() == 20 {
                break;
            }
        }
    }
    result
}

const TERMINAL_READS: &[&str] = &[
    "herdr pane read",
    "tmux capture-pane",
    "screen -X hardcopy",
    "zellij action dump-screen",
    "wezterm cli get-text",
];

const TOOL_CACHES: &[&str] = &[
    ".cargo",
    ".rustup",
    ".cache",
    ".npm",
    ".local",
    "Library/Caches",
    ".gradle",
    ".m2",
    "go",
];

fn normalize_path(path: &Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            _ => out.push(comp),
        }
    }
    out
}

fn is_outside_read(cmd: &str, allowed: &[PathBuf], home: &Path, tool_caches: &[PathBuf]) -> bool {
    if TERMINAL_READS.iter().any(|pattern| cmd.contains(pattern)) {
        return true;
    }

    for raw_word in cmd.split_whitespace() {
        let word = raw_word.trim_end_matches(&[':', ',', ')', '\'', '"'][..]);
        let raw_path = if let Some(suffix) = word.strip_prefix("~/") {
            Some(home.join(suffix))
        } else if let Some(suffix) = word.strip_prefix("$HOME/") {
            Some(home.join(suffix))
        } else if word.starts_with('/') {
            Some(PathBuf::from(word))
        } else {
            None
        };

        if let Some(path) = raw_path {
            let norm_path = normalize_path(&path);
            if !norm_path.starts_with(home) {
                continue;
            }
            let under_allowed = allowed.iter().any(|a| norm_path.starts_with(a));
            if under_allowed {
                continue;
            }
            let under_cache = tool_caches.iter().any(|c| norm_path.starts_with(c));
            if under_cache {
                continue;
            }
            return true;
        }
    }

    false
}

pub fn outside_reads(log: &str, allowed: &[PathBuf], home: &Path) -> Vec<String> {
    let host_cmds = host_commands(log);
    let norm_home = normalize_path(home);
    let norm_allowed: Vec<PathBuf> = allowed.iter().map(|p| normalize_path(p)).collect();
    let cache_dirs: Vec<PathBuf> = TOOL_CACHES
        .iter()
        .map(|c| normalize_path(&norm_home.join(c)))
        .collect();

    let cleaned = strip_ansi(log);
    let mut result = Vec::new();
    for line in cleaned.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("● bash ") {
            if let Some((cmd, _)) = rest.rsplit_once(" -> ") {
                let cmd = cmd.trim();
                if host_cmds.iter().any(|c| c == cmd) {
                    continue;
                }
                if is_outside_read(cmd, &norm_allowed, &norm_home, &cache_dirs)
                    && !result.iter().any(|c| c == cmd)
                {
                    result.push(cmd.to_string());
                    if result.len() == 20 {
                        break;
                    }
                }
            }
        }
    }
    result
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' && chars.peek() == Some(&'[') {
            chars.next();
            while let Some(&next_c) = chars.peek() {
                chars.next();
                if ('\x40'..='\x7e').contains(&next_c) {
                    break;
                }
                if next_c == '\n' || next_c == '\x1b' {
                    out.push(next_c);
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogProgress {
    pub turn: u32,
    pub last_tool: Option<String>,
    pub gate_attempts: u32,
    pub gate_passed: bool,
}

pub fn parse_log(log: &str) -> LogProgress {
    let cleaned = strip_ansi(log);
    let mut turn: u32 = 0;
    let mut last_tool: Option<String> = None;
    let mut gate_attempts: u32 = 0;
    let mut gate_passed: bool = false;

    for line in cleaned.lines() {
        if let Some(rest) = line.strip_prefix("[Turn ") {
            if let Some((n_str, _)) = rest.split_once(']') {
                if let Ok(n) = n_str.trim().parse::<u32>() {
                    turn = turn.max(n);
                }
            }
        }

        if let Some(tool) = line.strip_prefix("● ") {
            let truncated = if tool.chars().count() > 200 {
                tool.chars().take(200).collect()
            } else {
                tool.to_string()
            };
            last_tool = Some(truncated);
        }

        if line.starts_with("✓ Gate passed") {
            gate_attempts += 1;
            gate_passed = true;
        } else if line.starts_with("✗ Gate failed") {
            gate_attempts += 1;
            gate_passed = false;
        }
    }

    LogProgress {
        turn,
        last_tool,
        gate_attempts,
        gate_passed,
    }
}

#[derive(Debug, Serialize)]
pub struct StatusOutput {
    pub id: String,
    pub state: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
    pub elapsed_s: u64,
    pub turn: u32,
    pub last_tool: Option<String>,
    pub gate_attempts: u32,
    pub gate_passed: bool,
    pub outcome: Option<String>,
    pub cost_usd: Option<f64>,
    pub final_message: Option<String>,
}

pub use crate::workspace_status::run_workspace_status;

pub fn run_status(id: &str, json: bool) -> i32 {
    let cwd = match std::env::current_dir() {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };
    let records_dir = match crate::dispatch_in_place::records_dir_for(&cwd) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("error: {e}");
            return 2;
        }
    };

    let flat_start_path = records_dir.join(format!("{id}.start.json"));
    let (run_dir, start_path, start_raw) = match std::fs::read_to_string(&flat_start_path) {
        Ok(s) => (records_dir, flat_start_path, s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if let Some(archived_dir) = crate::clean::find_archived_run_dir(&records_dir, id) {
                let archived_start = archived_dir.join(format!("{id}.start.json"));
                match std::fs::read_to_string(&archived_start) {
                    Ok(s) => (archived_dir, archived_start, s),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                        eprintln!("no dispatch {id} here");
                        return 2;
                    }
                    Err(e) => {
                        eprintln!("error reading {}: {e}", archived_start.display());
                        return 2;
                    }
                }
            } else {
                eprintln!("no dispatch {id} here");
                return 2;
            }
        }
        Err(e) => {
            eprintln!("error reading {}: {e}", flat_start_path.display());
            return 2;
        }
    };
    let start_record: serde_json::Value = match serde_json::from_str(&start_raw) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("error parsing {}: {e}", start_path.display());
            return 2;
        }
    };

    let is_alive = match crate::clean::run_process_alive(&start_record) {
        Ok(alive) => alive,
        Err(e) => {
            eprintln!("error in {}: {e}", start_path.display());
            return 2;
        }
    };
    let Some(started_at) = start_record.get("started_at").and_then(|v| v.as_u64()) else {
        eprintln!(
            "error: missing or invalid \"started_at\" in {}",
            start_path.display()
        );
        return 2;
    };

    let summary_exists = run_dir.join(format!("{id}.json")).exists();
    let report_path = run_dir.join(format!("{id}.report.json"));
    let report_json: Option<serde_json::Value> = match std::fs::read_to_string(&report_path) {
        Ok(content) => match serde_json::from_str::<serde_json::Value>(&content) {
            Ok(v) if v.is_object() => Some(v),
            Ok(_) => {
                eprintln!(
                    "error parsing {}: expected a JSON object",
                    report_path.display()
                );
                return 2;
            }
            Err(e) => {
                eprintln!("error parsing {}: {e}", report_path.display());
                return 2;
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            eprintln!("error reading {}: {e}", report_path.display());
            return 2;
        }
    };

    let state = if !summary_exists && is_alive {
        "running"
    } else if report_json.is_some() {
        "finished"
    } else {
        "dead"
    };
    let phase = if state == "running" && report_json.is_some() {
        Some("reviewing".to_string())
    } else {
        None
    };

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let (outcome, cost_usd, final_message, report_duration) = if let Some(ref v) = report_json {
        let outcome = v.get("outcome").and_then(|x| x.as_str()).map(String::from);
        let cost_usd = v.get("cost_usd").and_then(|x| x.as_f64());
        let final_message = v.get("final_message").and_then(|x| x.as_str()).map(|s| {
            if s.chars().count() > 500 {
                s.chars().take(500).collect()
            } else {
                s.to_string()
            }
        });
        let duration = v.get("duration_seconds").and_then(|x| x.as_f64());
        (outcome, cost_usd, final_message, duration)
    } else {
        (None, None, None, None)
    };

    let elapsed_s = if state == "finished" {
        report_duration
            .map(|d| d.round() as u64)
            .unwrap_or_else(|| now.saturating_sub(started_at))
    } else {
        now.saturating_sub(started_at)
    };

    let log_path = run_dir.join(format!("{id}.log"));
    let log_content = match std::fs::read_to_string(&log_path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => {
            eprintln!("error reading {}: {e}", log_path.display());
            return 2;
        }
    };
    let progress = parse_log(&log_content);

    if json {
        let status_obj = StatusOutput {
            id: id.to_string(),
            state: state.to_string(),
            phase,
            elapsed_s,
            turn: progress.turn,
            last_tool: progress.last_tool,
            gate_attempts: progress.gate_attempts,
            gate_passed: progress.gate_passed,
            outcome,
            cost_usd,
            final_message,
        };
        let json_str = serde_json::to_string_pretty(&status_obj).unwrap();
        println!("{json_str}");
    } else {
        println!("id: {id}");
        if let Some(ref p) = phase {
            println!("state: {state} {p}");
        } else {
            println!("state: {state}");
        }
        println!("elapsed_s: {elapsed_s}");
        println!("turn: {}", progress.turn);
        println!(
            "last_tool: {}",
            progress.last_tool.as_deref().unwrap_or("none")
        );
        println!("gate_attempts: {}", progress.gate_attempts);
        println!("gate_passed: {}", progress.gate_passed);
        if state == "finished" {
            if let Some(ref o) = outcome {
                println!("outcome: {o}");
            }
            if let Some(c) = cost_usd {
                println!("cost_usd: {c}");
            }
            if let Some(ref msg) = final_message {
                println!("final_message: {msg}");
            }
        }
    }

    match state {
        "running" | "finished" => 0,
        _ => 1,
    }
}

fn unreadable_paths_with(
    text: &str,
    readable: &[PathBuf],
    block_non_scratch_wt: bool,
) -> Vec<PathBuf> {
    let readable_canon: Vec<PathBuf> = readable
        .iter()
        .filter_map(|r| std::fs::canonicalize(r).ok())
        .collect();
    let mut out = Vec::new();
    for raw in text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '{' | '}' | '<' | '>'
            )
    }) {
        let trimmed = raw.trim_end_matches(['.', ',', ';', ':', '!', '?']);
        if !trimmed.starts_with('/')
            || trimmed.starts_with("//")
            || trimmed.len() <= 1
            || trimmed == "/dev/null"
        {
            continue;
        }
        let p = Path::new(trimmed);
        let Ok(canon) = std::fs::canonicalize(p) else {
            continue;
        };
        let allowed = readable_canon.iter().any(|r| {
            canon.starts_with(r)
                && (!block_non_scratch_wt || !blyte_agent::sandbox::is_blocked_wt_read(&canon, r))
        });
        if allowed || is_system_path(p) || is_system_path(&canon) {
            continue;
        }
        let pb = PathBuf::from(trimmed);
        if !out.contains(&pb) {
            out.push(pb);
        }
    }
    out
}

pub fn unreadable_paths(text: &str, readable: &[PathBuf]) -> Vec<PathBuf> {
    unreadable_paths_with(text, readable, false)
}

/// Like [`unreadable_paths`], additionally flagging paths under `<root>/.wt/` outside `.wt/scratch`.
pub fn unreadable_paths_for_research(text: &str, readable: &[PathBuf]) -> Vec<PathBuf> {
    unreadable_paths_with(text, readable, true)
}

/// A path no research task means as code to read: the filesystem root, a top-level directory,
/// or anything under the system directories (`/usr/bin/env`, `/tmp`, `/dev/null`).
fn is_system_path(p: &Path) -> bool {
    const SYSTEM: &[&str] = &[
        "/usr",
        "/bin",
        "/sbin",
        "/etc",
        "/dev",
        "/opt",
        "/System",
        "/Library",
        "/Applications",
        "/nix",
        "/proc",
        "/sys",
    ];
    p.components().count() <= 2 || SYSTEM.iter().any(|s| p.starts_with(s))
}

pub fn refused_reads(log_content: &str) -> (usize, Vec<String>) {
    let mut count = 0;
    let mut paths = Vec::new();
    for line in log_content.lines() {
        if !line.contains("path escapes the workspace") {
            continue;
        }
        count += 1;
        if let Some((_, after)) = line.split_once("path escapes the workspace:") {
            let after = after.trim_start();
            let after = after.split("\x1b[").next().unwrap_or(after);
            let path = after
                .split(". This run can read")
                .next()
                .unwrap_or(after)
                .trim();
            if !path.is_empty() && !paths.iter().any(|p| p == path) {
                paths.push(path.to_string());
            }
        }
    }
    (count, paths)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outside_reads_excludes_commands_in_host_commands() {
        let home = Path::new("/Users/u");
        let allowed = vec![PathBuf::from("/Users/u/repos/app")];
        // rm -rf ~/repos/other is a host command (names outside and changes something)
        // cat ~/repos/other is not a host command (only reads)
        let log = "\
● bash rm -rf ~/repos/other/file.py -> exit 0
● bash cat ~/repos/other/file.py -> exit 0
";
        assert_eq!(
            host_commands(log),
            vec!["rm -rf ~/repos/other/file.py".to_string()]
        );
        assert_eq!(
            outside_reads(log, &allowed, home),
            vec!["cat ~/repos/other/file.py".to_string()]
        );
    }

    #[test]
    fn outside_reads_all_terminal_patterns() {
        let home = Path::new("/Users/u");
        let allowed = vec![PathBuf::from("/Users/u/repos/app")];
        let log = "\
● bash herdr pane read p1 -> exit 0
● bash tmux capture-pane -t 1 -> exit 0
● bash screen -X hardcopy /tmp/screen.log -> exit 0
● bash zellij action dump-screen /tmp/dump -> exit 0
● bash wezterm cli get-text --pane-id 1 -> exit 0
";
        let reads = outside_reads(log, &allowed, home);
        assert_eq!(
            reads,
            vec![
                "herdr pane read p1",
                "tmux capture-pane -t 1",
                "screen -X hardcopy /tmp/screen.log",
                "zellij action dump-screen /tmp/dump",
                "wezterm cli get-text --pane-id 1",
            ]
        );
    }

    #[test]
    fn outside_reads_all_tool_caches_ignored() {
        let home = Path::new("/Users/u");
        let allowed = vec![PathBuf::from("/Users/u/repos/app")];
        let log = "\
● bash ls ~/.cargo/bin -> exit 0
● bash ls ~/.rustup/toolchains -> exit 0
● bash ls ~/.cache/pip -> exit 0
● bash ls ~/.npm/_cacache -> exit 0
● bash ls ~/.local/share -> exit 0
● bash ls ~/Library/Caches/com.apple -> exit 0
● bash ls ~/.gradle/caches -> exit 0
● bash ls ~/.m2/repository -> exit 0
● bash ls ~/go/pkg -> exit 0
";
        assert!(outside_reads(log, &allowed, home).is_empty());
    }

    #[test]
    fn outside_reads_trailing_punctuations_stripped() {
        let home = Path::new("/Users/u");
        let allowed = vec![PathBuf::from("/Users/u/repos/app")];
        let log = "\
● bash ls ~/secret: -> exit 0
● bash ls ~/secret, -> exit 0
● bash (ls ~/secret) -> exit 0
● bash bash -c 'ls ~/secret' -> exit 0
● bash bash -c \"ls ~/secret\" -> exit 0
";
        let reads = outside_reads(log, &allowed, home);
        // Deduplicated, so only one instance of the command or distinct commands:
        assert_eq!(reads.len(), 5);
    }

    #[test]
    fn outside_reads_caps_at_20_and_deduplicates() {
        let home = Path::new("/Users/u");
        let allowed = vec![PathBuf::from("/Users/u/repos/app")];
        let mut log = String::new();
        for i in 0..30 {
            log.push_str(&format!("● bash cat ~/secret/{i}.txt -> exit 0\n"));
        }
        // Duplicate the first one
        log.push_str("● bash cat ~/secret/0.txt -> exit 0\n");
        let reads = outside_reads(&log, &allowed, home);
        assert_eq!(reads.len(), 20);
        assert_eq!(reads[0], "cat ~/secret/0.txt");
        assert_eq!(reads[19], "cat ~/secret/19.txt");
    }

    fn sample_summary(id: &str, exit: i32) -> DispatchSummary {
        DispatchSummary {
            id: id.to_string(),
            worktree: "/tmp/wt".to_string(),
            branch: format!("wip/{id}"),
            outcome: if exit == 0 { "verified" } else { "gate_failed" },
            exit,
            error: None,
            commits: Vec::new(),
            changed_files: Vec::new(),
            final_message: Some("ok".to_string()),
            turns: 1,
            gate_attempts: 1,
            gate_failures: Vec::new(),
            cost_usd: Some(0.01),
            model: None,
            seconds: 1,
            sandbox: "off".to_string(),
            log: "/tmp/wt.log".to_string(),
            report: "/tmp/wt.report.json".to_string(),
            gate_source: "flag",
            research_report: None,
            base_check_seconds: None,
            warnings: Vec::new(),
            fix_round: None,
            issues: Vec::new(),
            review_findings: Vec::new(),
        }
    }

    #[test]
    fn finish_summary_reports_error_when_wt_is_a_regular_file() {
        let d = tempfile::tempdir().unwrap();
        let wt_file = d.path().join(".wt");
        std::fs::write(&wt_file, "not a dir").unwrap();

        let summary_ok = sample_summary("FC1", 0);
        let mut out_ok = Vec::new();
        let mut err_ok = Vec::new();
        let code_ok = finish_summary_with_writers(&summary_ok, d.path(), &mut out_ok, &mut err_ok);
        assert_eq!(code_ok, 1);
        let stderr_ok = String::from_utf8(err_ok).unwrap();
        let expected_path = wt_file.join("FC1.json");
        assert!(
            stderr_ok.contains("blyte: could not write"),
            "stderr: {stderr_ok}"
        );
        assert!(
            stderr_ok.contains(&expected_path.display().to_string()),
            "stderr: {stderr_ok}"
        );
        let parsed_ok: serde_json::Value = serde_json::from_slice(&out_ok).unwrap();
        assert_eq!(parsed_ok["id"], "FC1");
        assert_eq!(parsed_ok["exit"], 0);

        let summary_fail = sample_summary("FC3", 3);
        let mut out_fail = Vec::new();
        let mut err_fail = Vec::new();
        let code_fail =
            finish_summary_with_writers(&summary_fail, d.path(), &mut out_fail, &mut err_fail);
        assert_eq!(code_fail, 3);
        let stderr_fail = String::from_utf8(err_fail).unwrap();
        assert!(
            stderr_fail.contains(&wt_file.join("FC3.json").display().to_string()),
            "stderr: {stderr_fail}"
        );
        let parsed_fail: serde_json::Value = serde_json::from_slice(&out_fail).unwrap();
        assert_eq!(parsed_fail["id"], "FC3");
        assert_eq!(parsed_fail["exit"], 3);
    }

    #[test]
    fn resolve_max_cost_precedence() {
        assert_eq!(resolve_max_cost(None, None), 25.0);
        assert_eq!(resolve_max_cost(None, None), DEFAULT_MAX_COST_USD);
        assert_eq!(resolve_max_cost(None, Some(8.0)), 8.0);
        assert_eq!(resolve_max_cost(Some(3.0), Some(8.0)), 3.0);
        assert_eq!(resolve_max_cost(Some(3.0), None), 3.0);
    }

    #[test]
    fn archive_run_records_skips_archive_dir_when_empty() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join("A1.task.md"), "task").unwrap();
        std::fs::write(wt.join("A1.out"), "out").unwrap();

        let res = archive_run_records_at(d.path(), "A1", 1700000000).unwrap();
        assert_eq!(res, None);
        assert!(!wt.join("archive").exists());
        assert!(wt.join("A1.task.md").is_file());
        assert!(wt.join("A1.out").is_file());
    }

    #[test]
    fn archive_run_records_moves_all_extensions_and_uses_non_colliding_suffix() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        for ext in RUN_RECORD_EXTENSIONS {
            std::fs::write(wt.join(format!("A1.{ext}")), format!("first-{ext}")).unwrap();
        }
        std::fs::write(wt.join("A1.task.md"), "keep task").unwrap();
        std::fs::write(wt.join("A1.out"), "keep out").unwrap();

        let rel1 = archive_run_records_at(d.path(), "A1", 1700000000)
            .unwrap()
            .unwrap();
        assert_eq!(rel1, ".wt/archive/A1-1700000000");
        for ext in RUN_RECORD_EXTENSIONS {
            assert!(!wt.join(format!("A1.{ext}")).exists());
            assert_eq!(
                std::fs::read_to_string(d.path().join(&rel1).join(format!("A1.{ext}"))).unwrap(),
                format!("first-{ext}")
            );
        }
        assert_eq!(
            std::fs::read_to_string(wt.join("A1.task.md")).unwrap(),
            "keep task"
        );
        assert_eq!(
            std::fs::read_to_string(wt.join("A1.out")).unwrap(),
            "keep out"
        );

        std::fs::write(wt.join("A1.verdict.json"), "second").unwrap();
        let rel2 = archive_run_records_at(d.path(), "A1", 1700000000)
            .unwrap()
            .unwrap();
        assert_eq!(rel2, ".wt/archive/A1-1700000000-2");
        assert_eq!(
            std::fs::read_to_string(d.path().join(&rel2).join("A1.verdict.json")).unwrap(),
            "second"
        );
        assert_eq!(
            std::fs::read_to_string(d.path().join(&rel1).join("A1.verdict.json")).unwrap(),
            "first-verdict.json"
        );

        std::fs::write(wt.join("A1.verdict.json"), "third").unwrap();
        let rel3 = archive_run_records_at(d.path(), "A1", 1700000000)
            .unwrap()
            .unwrap();
        assert_eq!(rel3, ".wt/archive/A1-1700000000-3");
        assert_eq!(
            std::fs::read_to_string(d.path().join(&rel3).join("A1.verdict.json")).unwrap(),
            "third"
        );
    }

    #[test]
    fn archive_run_records_errors_naming_path_when_archive_root_is_file() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let blocker = wt.join("archive");
        std::fs::write(&blocker, "not a dir").unwrap();
        std::fs::write(wt.join("A1.verdict.json"), r#"{"verdict":"accepted"}"#).unwrap();

        let err = archive_run_records_at(d.path(), "A1", 1700000000).unwrap_err();
        assert!(
            err.contains(&blocker.display().to_string()),
            "error should name archive root path: {err}"
        );
    }

    #[test]
    fn update_start_record_pid_keeps_dispatch_pid() {
        let d = tempfile::tempdir().unwrap();
        let path = d.path().join("T1.start.json");
        let initial = serde_json::json!({
            "id": "T1",
            "pid": 100,
            "dispatch_pid": 200,
            "started_at": 1700000000,
        });
        write_start_record(&path, &initial).unwrap();

        update_start_record_pid(&path, 300);

        let updated: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(updated["pid"], 300);
        assert_eq!(updated["dispatch_pid"], 200);
    }

    #[test]
    fn archive_run_records_moves_refused_json() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();
        let content = r#"{"id":"A1","refused_at":1700000000,"error":"branch exists"}"#;
        std::fs::write(wt.join("A1.refused.json"), content).unwrap();

        let rel = archive_run_records_at(d.path(), "A1", 1700000001)
            .unwrap()
            .unwrap();
        assert_eq!(rel, ".wt/archive/A1-1700000001");
        assert!(!wt.join("A1.refused.json").exists());
        assert_eq!(
            std::fs::read_to_string(d.path().join(&rel).join("A1.refused.json")).unwrap(),
            content
        );
    }

    #[test]
    fn is_local_mock_endpoint_recognizes_loopback_and_rejects_remote_hosts() {
        assert!(is_local_mock_endpoint("http://127.0.0.1:8080/v1"));
        assert!(is_local_mock_endpoint("http://127.0.0.1:9"));
        assert!(is_local_mock_endpoint("https://127.0.0.1:8443/v1"));
        assert!(is_local_mock_endpoint("http://localhost:11434"));
        assert!(is_local_mock_endpoint("localhost:11434"));
        assert!(is_local_mock_endpoint("http://[::1]:8080/v1"));
        assert!(is_local_mock_endpoint("http://0.0.0.0:8080"));
        assert!(!is_local_mock_endpoint(""));
        assert!(!is_local_mock_endpoint("https://api.openai.com/v1"));
        assert!(!is_local_mock_endpoint("https://ollama.com/api"));
        assert!(!is_local_mock_endpoint("https://localhost.example.com/v1"));
        assert!(!is_local_mock_endpoint("http://127.0.0.1.example.com/v1"));
    }

    #[test]
    fn evaluate_pre_dispatch_health_handles_all_statuses_and_redacts_secrets() {
        assert!(evaluate_pre_dispatch_health(&ProviderHealthStatus::Healthy, true).is_ok());
        assert!(evaluate_pre_dispatch_health(
            &ProviderHealthStatus::ConnectivityError {
                provider: "vertex".to_string(),
                message: "temporary DNS failure".to_string(),
            },
            true,
        )
        .is_ok());

        let expired = ProviderHealthStatus::AuthExpired {
            provider: "vertex".to_string(),
            message: "Vertex AI ADC expired (token ya29.super_secret_token_value)".to_string(),
            recovery_command: Some("gcloud auth application-default login".to_string()),
        };
        let err = evaluate_pre_dispatch_health(&expired, true).unwrap_err();
        assert!(
            err.contains("gcloud auth application-default login"),
            "missing remediation command: {err}"
        );
        assert!(
            !err.contains("ya29.super_secret_token_value"),
            "secret must not leak in error: {err}"
        );
        assert!(
            err.contains("[REDACTED]"),
            "expected redaction marker: {err}"
        );

        let misconfigured = ProviderHealthStatus::Misconfigured {
            provider: "gemini".to_string(),
            message: "GEMINI_API_KEY (or GOOGLE_API_KEY) is not set".to_string(),
        };
        assert!(
            evaluate_pre_dispatch_health(&misconfigured, true).is_err(),
            "explicit model with missing credentials must fast-fail"
        );
        assert!(
            evaluate_pre_dispatch_health(&misconfigured, false).is_ok(),
            "implicit default without model or keys defers to worker error reporting"
        );
    }

    #[test]
    fn check_pre_dispatch_auth_with_passes_resolved_vertex_target_to_probe() {
        let mut seen_target = None;
        let err = check_pre_dispatch_auth_with(Some("vertex/gemini-2.5-pro"), |cfg, _timeout| {
            seen_target = Some(cfg.target);
            ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "Reauthentication is needed".to_string(),
                recovery_command: Some("gcloud auth application-default login".to_string()),
            }
        })
        .unwrap_err();
        assert_eq!(seen_target, Some(HealthTarget::Vertex));
        assert!(
            err.contains("gcloud auth application-default login"),
            "{err}"
        );

        let ok = check_pre_dispatch_auth_with(Some("vertex/gemini-2.5-pro"), |cfg, _timeout| {
            assert_eq!(cfg.target, HealthTarget::Vertex);
            ProviderHealthStatus::Healthy
        });
        assert!(ok.is_ok(), "{ok:?}");

        let conn_ok =
            check_pre_dispatch_auth_with(Some("vertex/gemini-2.5-pro"), |_cfg, _timeout| {
                ProviderHealthStatus::ConnectivityError {
                    provider: "vertex".to_string(),
                    message: "probe timed out".to_string(),
                }
            });
        assert!(conn_ok.is_ok(), "{conn_ok:?}");
    }

    #[test]
    fn implementer_budget_args_uses_unlimited_mode_and_preserves_explicit_caps() {
        assert_eq!(
            implementer_budget_args(None, None),
            vec!["--unlimited-turns"]
        );
        assert_eq!(
            implementer_budget_args(Some(60), None),
            vec!["--max-seconds", "60", "--unlimited-turns"]
        );
        assert_eq!(
            implementer_budget_args(None, Some(0)),
            vec!["--max-turns", "0"]
        );
        assert_eq!(
            implementer_budget_args(None, Some(40)),
            vec!["--max-turns", "40"]
        );
        assert_eq!(
            implementer_budget_args(Some(60), Some(40)),
            vec!["--max-seconds", "60", "--max-turns", "40"]
        );
    }

    #[test]
    fn parse_pass_report_errors_on_malformed_issues_field() {
        let d = tempfile::tempdir().unwrap();
        let report_path = d.path().join("R1.report.json");
        std::fs::write(
            &report_path,
            serde_json::json!({
                "outcome": "verified",
                "turns": 1,
                "issues": "not-an-array"
            })
            .to_string(),
        )
        .unwrap();

        let Err(err) = parse_pass_report(&report_path, "off") else {
            panic!("expected error for malformed issues");
        };
        assert!(
            err.contains("issues"),
            "error should name issues field: {err}"
        );
        assert!(
            err.contains(&report_path.display().to_string()),
            "error should name report path: {err}"
        );
    }

    #[test]
    fn append_issues_jsonl_to_at_errors_when_clock_precedes_unix_epoch() {
        let d = tempfile::tempdir().unwrap();
        let log_path = d.path().join("state/issues.jsonl");
        let issues = vec![blyte_agent::ReportedIssue {
            category: "tool".to_string(),
            summary: "broken tool".to_string(),
            turn: 1,
        }];
        let before_epoch = std::time::UNIX_EPOCH - std::time::Duration::from_secs(1);

        let err = append_issues_jsonl_to_at(&log_path, d.path(), "CLK1", &issues, before_epoch)
            .unwrap_err();
        let msg = err.to_string();
        assert!(
            msg.contains("UNIX_EPOCH"),
            "error should name UNIX_EPOCH: {msg}"
        );
        assert!(
            !log_path.exists(),
            "issues.jsonl should not be created when clock is invalid"
        );
    }

    #[test]
    fn extract_reported_issues_errors_on_malformed_field_and_allows_absent() {
        let path = Path::new("/tmp/T1.json");
        let absent = serde_json::json!({"outcome": "verified"});
        assert!(extract_reported_issues(&absent, path).unwrap().is_empty());

        let malformed = serde_json::json!({
            "outcome": "verified",
            "issues": [{"category": "gate"}]
        });
        let err = extract_reported_issues(&malformed, path).unwrap_err();
        assert!(
            err.contains("issues"),
            "error should name issues field: {err}"
        );
        assert!(
            err.contains("/tmp/T1.json"),
            "error should name source path: {err}"
        );
    }

    #[test]
    fn load_review_reported_issues_errors_on_corrupt_unreadable_or_malformed_summary() {
        let d = tempfile::tempdir().unwrap();
        let wt = d.path().join(".wt");
        std::fs::create_dir_all(&wt).unwrap();

        let corrupt_path = wt.join("C1.json");
        std::fs::write(&corrupt_path, "{not valid json").unwrap();
        let err = load_review_reported_issues(d.path(), "C1", None).unwrap_err();
        assert!(
            err.contains(&corrupt_path.display().to_string()),
            "corrupt summary error should name path: {err}"
        );

        let dir_path = wt.join("C2.json");
        std::fs::create_dir_all(&dir_path).unwrap();
        let err = load_review_reported_issues(d.path(), "C2", None).unwrap_err();
        assert!(
            err.contains(&dir_path.display().to_string()),
            "unreadable summary error should name path: {err}"
        );

        let malformed_path = wt.join("C3.json");
        std::fs::write(
            &malformed_path,
            serde_json::json!({"outcome": "verified", "issues": 42}).to_string(),
        )
        .unwrap();
        let err = load_review_reported_issues(d.path(), "C3", None).unwrap_err();
        assert!(
            err.contains(&malformed_path.display().to_string()),
            "malformed summary error should name path: {err}"
        );
        assert!(
            err.contains("issues"),
            "malformed summary error should name issues: {err}"
        );

        let report_path = wt.join("C4.report.json");
        let report_val = serde_json::json!({"outcome": "verified", "issues": "bad"});
        std::fs::write(&report_path, report_val.to_string()).unwrap();
        let err = load_review_reported_issues(d.path(), "C4", Some(&report_val)).unwrap_err();
        assert!(
            err.contains(&report_path.display().to_string()),
            "malformed report error should name path: {err}"
        );
        assert!(
            err.contains("issues"),
            "malformed report error should name issues: {err}"
        );
    }
}
