use std::cell::RefCell;
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use blyte_agent::approval::{Approval, Approver, LandDetails};

use crate::publish::{output_detail, run_gh, run_git};
use crate::requests::{
    check_request_ownership, load_published_record, write_published_record, RequestOwnership,
    RequestOwnershipError,
};
use crate::serve::Surface;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestInfo {
    pub number: u64,
    pub state: String,
    pub is_draft: bool,
    pub title: String,
    pub head_ref_name: String,
    pub head_ref_oid: String,
    pub base_ref_name: String,
    pub mergeable: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckReport {
    pub passed: bool,
    pub exit_code: Option<i32>,
    pub output_tail: String,
    pub output_log: PathBuf,
}

pub const CHECK_OUTPUT_TAIL_BYTES: usize = 4000;
const CHECK_OUTPUT_TAIL_BUFFER_BYTES: usize = 64 * 1024;
/// Environment variable overriding the `run_land_check` timeout in seconds.
pub const LAND_CHECK_TIMEOUT_ENV: &str = "BLYTE_LAND_CHECK_TIMEOUT_SECS";
/// Default timeout for `run_land_check` in seconds (20 minutes).
pub const DEFAULT_LAND_CHECK_TIMEOUT_SECS: u64 = 1200;
pub const LAND_TREE_VERIFIED_ENV: &str = "BLYTE_LAND_TREE_VERIFIED";
pub const WORKSPACE_PASSED_KEY: &str = "workspace";
/// Built-in default `[surface] land_check` command when `<repo_root>/scripts/land.sh` exists.
pub const DEFAULT_LAND_CHECK_SCRIPT: &str = "scripts/land.sh --check {pr}";
/// Built-in default `[surface] land_check` command when `<repo_root>/scripts/land.sh` is absent.
pub const DEFAULT_LAND_CHECK_GH: &str = "gh pr checks {pr} --watch";

/// Resolves the effective `[surface] land_check` command for `root`.
///
/// When `configured` is `None` (unset across all config layers), defaults to
/// `scripts/land.sh --check {pr}` if `<root>/scripts/land.sh` exists and is a file,
/// otherwise `gh pr checks {pr} --watch`.
/// When `configured` is `Some` and non-blank, returns it verbatim.
/// When `configured` is `Some` and empty or whitespace-only, refuses to land.
pub fn resolve_land_check(root: &Path, configured: Option<String>) -> Result<String, String> {
    match configured {
        Some(cmd) if cmd.trim().is_empty() => Err(
            "no landing check is set: add land_check to [surface] in blyte.toml, the command that must pass before a merge ({pr} is replaced by the pull request number)"
                .to_string(),
        ),
        Some(cmd) => Ok(cmd),
        None => {
            if root.join("scripts").join("land.sh").is_file() {
                Ok(DEFAULT_LAND_CHECK_SCRIPT.to_string())
            } else {
                Ok(DEFAULT_LAND_CHECK_GH.to_string())
            }
        }
    }
}

fn gate_command_segments(gate: &str) -> Vec<Vec<&str>> {
    let mut segments = Vec::new();
    for line in gate.lines() {
        for and_part in line.split("&&") {
            for part in and_part.split(';') {
                let mut tokens = part.split_whitespace().peekable();
                while let Some(tok) = tokens.peek() {
                    if let Some((name, _)) = tok.split_once('=') {
                        if !name.is_empty()
                            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                        {
                            tokens.next();
                            continue;
                        }
                    }
                    break;
                }
                let cmd: Vec<&str> = tokens.collect();
                if !cmd.is_empty() {
                    segments.push(cmd);
                }
            }
        }
    }
    segments
}

fn gate_has_fmt_check(gate: &str) -> bool {
    gate_command_segments(gate).into_iter().any(|tokens| {
        tokens.first() == Some(&"cargo")
            && tokens.get(1) == Some(&"fmt")
            && tokens.contains(&"--all")
            && tokens.contains(&"--check")
    })
}

fn gate_has_clippy_all_targets(gate: &str) -> bool {
    gate_command_segments(gate).into_iter().any(|tokens| {
        if tokens.first() != Some(&"cargo")
            || tokens.get(1) != Some(&"clippy")
            || !tokens.contains(&"--all-targets")
        {
            return false;
        }
        let Some(sep) = tokens.iter().position(|t| *t == "--") else {
            return false;
        };
        let cargo_args = &tokens[..sep];
        if cargo_args.iter().any(|t| {
            *t == "-p"
                || *t == "--package"
                || t.starts_with("--package=")
                || (t.starts_with("-p") && t.len() > 2)
        }) {
            return false;
        }
        let lint_args = &tokens[sep + 1..];
        lint_args.contains(&"-Dwarnings") || lint_args.windows(2).any(|w| w == ["-D", "warnings"])
    })
}

fn gate_has_workspace_tests(gate: &str) -> bool {
    gate_command_segments(gate).into_iter().any(|tokens| {
        if tokens.contains(&"--no-run")
            || tokens.contains(&"-p")
            || tokens.contains(&"--package")
            || tokens.contains(&"--list")
        {
            return false;
        }
        let is_cargo_test = tokens.first() == Some(&"cargo")
            && tokens.get(1) == Some(&"test")
            && !tokens.contains(&"--doc")
            && !tokens.contains(&"--lib")
            && !tokens.contains(&"--bins")
            && !tokens.contains(&"--tests")
            && !tokens.contains(&"--examples")
            && !tokens.contains(&"--benches");
        let is_test_parallel = match (tokens.first().copied(), tokens.get(1).copied()) {
            (Some(first), _) if first.ends_with("scripts/test-parallel.py") => true,
            (Some("python" | "python3"), Some(second))
                if second.ends_with("scripts/test-parallel.py") =>
            {
                true
            }
            _ => false,
        };
        (is_cargo_test || is_test_parallel)
            && tokens.contains(&"--workspace")
            && tokens.contains(&"--all-targets")
    })
}

pub fn gate_covers_fmt_and_clippy(gate: &str) -> bool {
    gate_has_fmt_check(gate) && gate_has_clippy_all_targets(gate)
}

pub fn gate_covers_workspace(gate: &str) -> bool {
    gate_covers_fmt_and_clippy(gate) && gate_has_workspace_tests(gate)
}

pub fn tree_verified_for_land(root: &Path, commit: &str) -> bool {
    let Ok(tree) = crate::passed_trees::tree_of(root, commit) else {
        return false;
    };
    let Ok(Some((cfg, _))) = crate::config::load_with_fallback(root) else {
        return false;
    };
    let Some(gate) = cfg.dispatch.gate.as_deref() else {
        return false;
    };
    if gate.trim().is_empty() || !gate_covers_fmt_and_clippy(gate) {
        return false;
    }
    let gate_key = crate::passed_trees::check_key(gate, &cfg.dispatch.env);
    let now = crate::passed_trees::now_secs();
    if !matches!(
        crate::passed_trees::has_passed(root, &tree, &gate_key, now),
        Ok(true)
    ) {
        return false;
    }
    gate_has_workspace_tests(gate)
        || matches!(
            crate::passed_trees::has_passed(root, &tree, WORKSPACE_PASSED_KEY, now),
            Ok(true)
        )
}

pub fn resolve_main_checkout(root: &Path) -> Result<PathBuf, String> {
    let out = Command::new("git")
        .args([
            "rev-parse",
            "--path-format=absolute",
            "--git-dir",
            "--git-common-dir",
        ])
        .current_dir(root)
        .output()
        .map_err(|e| {
            format!(
                "cannot resolve main checkout for {}: git rev-parse failed: {e}",
                root.display()
            )
        })?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!(
            "cannot resolve main checkout for {}: git rev-parse failed: {detail}",
            root.display()
        ));
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut lines = text.lines();
    let (Some(git_dir), Some(common_dir)) = (lines.next(), lines.next()) else {
        return Err(format!(
            "cannot resolve main checkout for {}: git rev-parse returned incomplete paths",
            root.display()
        ));
    };
    let git_dir_path = PathBuf::from(git_dir.trim());
    let common_dir_path = PathBuf::from(common_dir.trim());
    let git_dir_canon = git_dir_path.canonicalize().map_err(|e| {
        format!(
            "cannot resolve main checkout for {}: cannot canonicalize git dir {}: {e}",
            root.display(),
            git_dir_path.display()
        )
    })?;
    let common_dir_canon = common_dir_path.canonicalize().map_err(|e| {
        format!(
            "cannot resolve main checkout for {}: cannot canonicalize git common dir {}: {e}",
            root.display(),
            common_dir_path.display()
        )
    })?;
    if git_dir_canon == common_dir_canon {
        return root.canonicalize().map_err(|e| {
            format!(
                "cannot resolve main checkout for {}: cannot canonicalize {}: {e}",
                root.display(),
                root.display()
            )
        });
    }
    let main = crate::config::main_checkout(root).ok_or_else(|| {
        format!(
            "cannot resolve main checkout for {}: git common dir {} has no main checkout",
            root.display(),
            common_dir_canon.display()
        )
    })?;
    main.canonicalize().map_err(|e| {
        format!(
            "cannot resolve main checkout for {}: cannot canonicalize {}: {e}",
            root.display(),
            main.display()
        )
    })
}

pub fn record_land_passed(root: &Path, rev: &str) -> Result<(), String> {
    let tree = crate::passed_trees::tree_of(root, rev)?;
    let main_checkout = resolve_main_checkout(root)?;
    let dot_git = main_checkout.join(".git");
    let common_dir = dot_git.is_dir().then_some(dot_git.as_path());
    crate::passed_trees::record_passed_in_main(
        &main_checkout,
        common_dir,
        &tree,
        WORKSPACE_PASSED_KEY,
    )?;
    if let Some((cfg, _)) = crate::config::load_with_fallback(root)? {
        if let Some(gate) = cfg.dispatch.gate.as_deref() {
            if !gate.trim().is_empty() {
                let gate_key = crate::passed_trees::check_key(gate, &cfg.dispatch.env);
                crate::passed_trees::record_passed_in_main(
                    &main_checkout,
                    common_dir,
                    &tree,
                    &gate_key,
                )?;
            }
        }
    }
    Ok(())
}

const PR_VIEW_JSON_FIELDS: &str =
    "number,state,isDraft,title,headRefName,headRefOid,baseRefName,mergeable";

pub fn view_pull_request(root: &Path, url: &str) -> Result<PullRequestInfo, String> {
    view_pull_request_with_gh(root, "gh", url)
}

pub fn view_pull_request_with_gh(
    root: &Path,
    gh: &str,
    url: &str,
) -> Result<PullRequestInfo, String> {
    let out = run_gh(
        root,
        OsStr::new(gh),
        &["pr", "view", url, "--json", PR_VIEW_JSON_FIELDS],
        "gh pr view",
    )?;

    let value: serde_json::Value = serde_json::from_slice(&out.stdout)
        .map_err(|e| format!("gh pr view returned invalid JSON: {e}"))?;
    let obj = value
        .as_object()
        .ok_or_else(|| "gh pr view did not return a JSON object".to_string())?;

    Ok(PullRequestInfo {
        number: required_u64(obj, "number")?,
        state: required_string(obj, "state")?,
        is_draft: required_bool(obj, "isDraft")?,
        title: required_string(obj, "title")?,
        head_ref_name: required_string(obj, "headRefName")?,
        head_ref_oid: required_string(obj, "headRefOid")?,
        base_ref_name: required_string(obj, "baseRefName")?,
        mergeable: required_string(obj, "mergeable")?,
    })
}

fn required_u64(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<u64, String> {
    match obj.get(field) {
        None | Some(serde_json::Value::Null) => Err(format!("gh pr view returned no {field}")),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| format!("gh pr view returned invalid {field}")),
    }
}

fn required_bool(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<bool, String> {
    match obj.get(field) {
        None | Some(serde_json::Value::Null) => Err(format!("gh pr view returned no {field}")),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("gh pr view returned invalid {field}")),
    }
}

fn required_string(
    obj: &serde_json::Map<String, serde_json::Value>,
    field: &str,
) -> Result<String, String> {
    match obj.get(field) {
        None | Some(serde_json::Value::Null) => Err(format!("gh pr view returned no {field}")),
        Some(v) => v
            .as_str()
            .map(String::from)
            .ok_or_else(|| format!("gh pr view returned invalid {field}")),
    }
}

pub fn check_landable(info: &PullRequestInfo, published_commit: &str) -> Result<(), String> {
    if info.state != "OPEN" {
        return Err(format!(
            "pull request #{} is not open (state: {})",
            info.number, info.state
        ));
    }
    if info.is_draft {
        return Err(format!("pull request #{} is a draft", info.number));
    }
    if info.mergeable == "CONFLICTING" {
        return Err(format!(
            "pull request #{} conflicts with {}",
            info.number, info.base_ref_name
        ));
    }
    if info.head_ref_oid != published_commit {
        return Err(format!(
            "pull request #{} head {} is not the published commit {published_commit}",
            info.number, info.head_ref_oid
        ));
    }
    Ok(())
}

pub const LAND_CHECK_WORKTREE_NAME: &str = "land-check";

fn land_check_worktree_rel_path() -> PathBuf {
    Path::new(".wt").join(LAND_CHECK_WORKTREE_NAME)
}

pub fn land_check_worktree_path(root: &Path) -> PathBuf {
    root.join(land_check_worktree_rel_path())
}

pub fn land_check_lock_path(root: &Path) -> PathBuf {
    root.join(".wt")
        .join(format!("{LAND_CHECK_WORKTREE_NAME}.lock"))
}

const LAND_LOCK_INITIAL_POLL: Duration = Duration::from_millis(10);
const LAND_LOCK_MAX_POLL: Duration = Duration::from_millis(50);

thread_local! {
    static HELD_LAND_LOCKS: RefCell<HashSet<PathBuf>> = RefCell::new(HashSet::new());
}

struct LandLockGuard {
    held_key: Option<PathBuf>,
    _guard: Option<crate::clean::WorktreeLockGuard>,
}

impl Drop for LandLockGuard {
    fn drop(&mut self) {
        if let Some(key) = self.held_key.take() {
            HELD_LAND_LOCKS.with(|held| {
                held.borrow_mut().remove(&key);
            });
        }
        self._guard.take();
    }
}

fn canonical_lock_key(lock_path: &Path) -> PathBuf {
    if let Ok(canon) = lock_path.canonicalize() {
        return canon;
    }
    if let (Some(parent), Some(name)) = (lock_path.parent(), lock_path.file_name()) {
        if let Ok(canon_parent) = parent.canonicalize() {
            return canon_parent.join(name);
        }
    }
    lock_path.to_path_buf()
}

fn resolve_land_lock_path(root: &Path) -> PathBuf {
    match resolve_main_checkout(root) {
        Ok(main_checkout) => land_check_lock_path(&main_checkout),
        Err(_) => land_check_lock_path(root),
    }
}

fn acquire_land_lock_at(lock_path: &Path, timeout: Duration) -> Result<LandLockGuard, String> {
    let pre_key = canonical_lock_key(lock_path);
    let already_held = HELD_LAND_LOCKS.with(|held| held.borrow().contains(&pre_key));
    if already_held {
        return Ok(LandLockGuard {
            held_key: None,
            _guard: None,
        });
    }

    let deadline = Instant::now() + timeout;
    let mut poll = LAND_LOCK_INITIAL_POLL;
    loop {
        match crate::clean::try_acquire_worktree_lock(lock_path)? {
            Some(guard) => {
                let held_key = canonical_lock_key(lock_path);
                HELD_LAND_LOCKS.with(|held| {
                    held.borrow_mut().insert(held_key.clone());
                });
                return Ok(LandLockGuard {
                    held_key: Some(held_key),
                    _guard: Some(guard),
                });
            }
            None => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(format!(
                        "timed out after {} waiting for another landing operation to release {} (set {LAND_CHECK_TIMEOUT_ENV} to adjust)",
                        format_timeout(timeout),
                        lock_path.display()
                    ));
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(poll.min(remaining));
                poll = (poll * 2).min(LAND_LOCK_MAX_POLL);
            }
        }
    }
}

fn land_worktree_rel_path(number: u64) -> PathBuf {
    Path::new(".wt").join(format!("land-{number}"))
}

pub fn land_worktree_path(root: &Path, number: u64) -> PathBuf {
    root.join(land_worktree_rel_path(number))
}

pub fn land_check_log_path(root: &Path, number: u64) -> PathBuf {
    root.join(".wt").join(format!("land-{number}.check.log"))
}

/// Returns the setup log path written when `[dispatch].setup` runs for a landing check.
pub fn land_check_setup_log_path(root: &Path, number: u64) -> PathBuf {
    root.join(".wt").join(format!("land-{number}.setup.log"))
}

/// Parses the `BLYTE_LAND_CHECK_TIMEOUT_SECS` value into a [`Duration`].
pub fn parse_land_check_timeout(raw: Option<&str>) -> Result<Duration, String> {
    match raw.map(str::trim) {
        None | Some("") => Ok(Duration::from_secs(DEFAULT_LAND_CHECK_TIMEOUT_SECS)),
        Some(value) => match value.parse::<u64>() {
            Ok(secs) if secs > 0 => Ok(Duration::from_secs(secs)),
            _ => Err(format!(
                "invalid {LAND_CHECK_TIMEOUT_ENV} value {value:?}: expected a positive integer number of seconds"
            )),
        },
    }
}

fn resolve_land_check_timeout() -> Result<Duration, String> {
    match std::env::var(LAND_CHECK_TIMEOUT_ENV) {
        Ok(val) => parse_land_check_timeout(Some(&val)),
        Err(std::env::VarError::NotPresent) => {
            Ok(Duration::from_secs(DEFAULT_LAND_CHECK_TIMEOUT_SECS))
        }
        Err(std::env::VarError::NotUnicode(_)) => Err(format!(
            "invalid {LAND_CHECK_TIMEOUT_ENV} value: expected valid UTF-8 positive integer seconds"
        )),
    }
}

pub fn expand_check_command(command: &str, number: u64) -> String {
    command.replace("{pr}", &number.to_string())
}

fn verify_commit_exists(root: &Path, commit: &str) -> Result<(), String> {
    let out = Command::new("git")
        .args(["rev-parse", "--verify", &format!("{commit}^{{commit}}")])
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git rev-parse: {e}"))?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!("unknown commit {commit}: {detail}"));
    }
    Ok(())
}

fn is_valid_git_worktree(wt_path: &Path) -> bool {
    if !wt_path.join(".git").exists() {
        return false;
    }
    Command::new("git")
        .args(["rev-parse", "--is-inside-work-tree"])
        .current_dir(wt_path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .is_ok_and(|o| o.status.success() && String::from_utf8_lossy(&o.stdout).trim() == "true")
}

fn reset_reusable_worktree(wt_path: &Path, commit: &str) -> Result<(), String> {
    let _ = Command::new("git")
        .args(["cherry-pick", "--abort"])
        .current_dir(wt_path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output();
    let checkout = Command::new("git")
        .args(["checkout", "--force", "--detach", commit])
        .current_dir(wt_path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git checkout: {e}"))?;
    if !checkout.status.success() {
        return Err(format!(
            "git checkout --force --detach failed: {}",
            output_detail(&checkout)
        ));
    }
    let clean = Command::new("git")
        .args(["clean", "-fd"])
        .current_dir(wt_path)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git clean: {e}"))?;
    if !clean.status.success() {
        return Err(format!("git clean -fd failed: {}", output_detail(&clean)));
    }
    Ok(())
}

fn add_detached_worktree(root: &Path, wt_rel: &Path, commit: &str) -> Result<(), String> {
    let add_out = Command::new("git")
        .args(["worktree", "add", "--detach"])
        .arg(wt_rel)
        .arg(commit)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git worktree add: {e}"))?;
    if !add_out.status.success() {
        let detail = output_detail(&add_out);
        return Err(format!("git worktree add failed: {detail}"));
    }
    Ok(())
}

fn prepare_reusable_land_worktree(
    root: &Path,
    wt_rel: &Path,
    wt_path: &Path,
    commit: &str,
) -> Result<(), String> {
    if wt_path.exists() || wt_path.symlink_metadata().is_ok() {
        if !is_valid_git_worktree(wt_path) {
            let display = wt_path.display();
            return Err(format!(
                "{display} already exists and is not a git worktree: remove it before running the landing check"
            ));
        }
        if reset_reusable_worktree(wt_path, commit).is_ok() {
            return Ok(());
        }
        let _ = remove_land_worktree(root, wt_rel, wt_path);
        let _ = Command::new("git")
            .args(["worktree", "prune"])
            .current_dir(root)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output();
    }
    add_detached_worktree(root, wt_rel, commit)
}

pub fn run_land_check(
    root: &Path,
    command: &str,
    number: u64,
    commit: &str,
) -> Result<CheckReport, String> {
    let timeout = resolve_land_check_timeout()?;
    run_land_check_with_timeout(root, command, number, commit, timeout)
}

/// Runs the landing check command for `commit` with an explicit process-group `timeout`.
pub fn run_land_check_with_timeout(
    root: &Path,
    command: &str,
    number: u64,
    commit: &str,
    timeout: Duration,
) -> Result<CheckReport, String> {
    verify_commit_exists(root, commit)?;
    let disk_root = resolve_main_checkout(root)?;
    crate::clean::ensure_disk_space_or_prune_caches(
        &disk_root,
        crate::clean::DEFAULT_MIN_FREE_BYTES,
    )?;
    let (dispatch_cfg, surface_cfg) = crate::config::load_with_fallback(root)?
        .map(|(cfg, _)| (cfg.dispatch, cfg.surface))
        .unwrap_or_default();
    let gh_token = if crate::publish::gh_token_env_is_set() {
        None
    } else {
        match crate::publish::resolve_gh_user_for_repo(root, &surface_cfg) {
            Some(user) => crate::publish::resolve_gh_token_if_unset(root, OsStr::new("gh"), &user)?,
            None => None,
        }
    };

    let lock_path = land_check_lock_path(&disk_root);
    let _land_lock = acquire_land_lock_at(&lock_path, timeout)?;

    let wt_rel = land_check_worktree_rel_path();
    let wt_path = root.join(&wt_rel);
    prepare_reusable_land_worktree(root, &wt_rel, &wt_path, commit)?;

    let main_checkout = resolve_main_checkout(&wt_path)?;
    if let Some(setup_cmd) = dispatch_cfg.setup.as_deref() {
        if !setup_cmd.trim().is_empty() {
            let setup_log_path = land_check_setup_log_path(root, number);
            crate::setup::run_setup(
                setup_cmd,
                &wt_path,
                &main_checkout,
                &dispatch_cfg.env,
                &setup_log_path,
                crate::setup::SETUP_TIMEOUT,
            )?;
        }
    }
    let expanded = expand_check_command(command, number);
    let output_log = land_check_log_path(root, number);
    let tree_verified = tree_verified_for_land(root, commit);
    let report = execute_check(CheckExecOptions {
        wt_path: &wt_path,
        main_checkout: &main_checkout,
        expanded: &expanded,
        output_log,
        tree_verified,
        dispatch_env: &dispatch_cfg.env,
        gh_token: gh_token.as_deref(),
        timeout,
    })?;
    if report.passed {
        record_land_passed(root, commit)?;
    }
    Ok(report)
}

#[cfg(unix)]
fn kill_process_group_signal(pid: u32, signal: libc::c_int) {
    if let Ok(pgid) = libc::pid_t::try_from(pid) {
        if pgid > 0 {
            // SAFETY: `pid` is the leader of the child process group created via `process_group(0)`.
            unsafe {
                libc::killpg(pgid, signal);
            }
        }
    }
}

#[cfg(not(unix))]
fn kill_process_group_signal(_pid: u32, _signal: i32) {}

fn terminate_process_group(child: &mut std::process::Child, pid: u32) {
    #[cfg(unix)]
    {
        kill_process_group_signal(pid, libc::SIGTERM);
        let grace_deadline = Instant::now() + Duration::from_millis(200);
        let mut reaped = false;
        while Instant::now() < grace_deadline {
            match child.try_wait() {
                Ok(Some(_)) => {
                    reaped = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(_) => break,
            }
        }
        kill_process_group_signal(pid, libc::SIGKILL);
        if !reaped {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    #[cfg(not(unix))]
    {
        let _ = pid;
        let _ = child.kill();
        let _ = child.wait();
    }
}

fn push_bounded_tail(tail: &mut VecDeque<u8>, chunk: &[u8], max_bytes: usize) {
    if max_bytes == 0 || chunk.is_empty() {
        return;
    }
    if chunk.len() >= max_bytes {
        tail.clear();
        tail.extend(&chunk[chunk.len() - max_bytes..]);
        return;
    }
    let overflow = (tail.len() + chunk.len()).saturating_sub(max_bytes);
    if overflow > 0 {
        tail.drain(..overflow);
    }
    tail.extend(chunk);
}

struct StreamedOutput {
    tail: VecDeque<u8>,
    read_err: Option<std::io::Error>,
    write_err: Option<std::io::Error>,
}

fn format_timeout(duration: Duration) -> String {
    if duration.as_secs() > 0 && duration.subsec_millis() == 0 {
        format!("{}s", duration.as_secs())
    } else if duration.as_secs() > 0 {
        format!("{:.1}s", duration.as_secs_f64())
    } else {
        format!("{}ms", duration.as_millis())
    }
}

struct CheckExecOptions<'a> {
    wt_path: &'a Path,
    main_checkout: &'a Path,
    expanded: &'a str,
    output_log: PathBuf,
    tree_verified: bool,
    dispatch_env: &'a BTreeMap<String, String>,
    gh_token: Option<&'a str>,
    timeout: Duration,
}

fn execute_check(opts: CheckExecOptions<'_>) -> Result<CheckReport, String> {
    let CheckExecOptions {
        wt_path,
        main_checkout,
        expanded,
        output_log,
        tree_verified,
        dispatch_env,
        gh_token,
        timeout,
    } = opts;
    blyte_agent::gate_slots::enable();
    let _slot_guard = if blyte_agent::gate_slots::nested() {
        None
    } else {
        let max_slots = blyte_agent::gate_slots::try_slots()
            .map_err(|e| format!("could not acquire a gate slot for the land check: {e}"))?;
        let (guard, _waited) = blyte_agent::gate_slots::acquire(
            max_slots,
            &blyte_agent::gate_slots::slot_dir(),
            Duration::from_millis(200),
        )
        .map_err(|e| format!("could not acquire a gate slot for the land check: {e}"))?;
        Some(guard)
    };

    if let Some(parent) = output_log.parent() {
        std::fs::create_dir_all(parent).map_err(|e| {
            format!(
                "could not write the land check output to {}: {e}",
                output_log.display()
            )
        })?;
    }
    let mut log_file = std::fs::File::create(&output_log).map_err(|e| {
        format!(
            "could not write the land check output to {}: {e}",
            output_log.display()
        )
    })?;

    let (mut reader, writer) =
        std::io::pipe().map_err(|e| format!("could not run the land check: {e}"))?;
    let writer_err = writer
        .try_clone()
        .map_err(|e| format!("could not run the land check: {e}"))?;

    let mut command =
        blyte_agent::shell::nice_command("sh", blyte_agent::shell::BACKGROUND_NICE_PRIORITY);
    command
        .args(["-c", expanded])
        .current_dir(wt_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    blyte_agent::shell::scrub_harness(&mut command);
    if let Some(no_sccache) = std::env::var_os("BLYTE_NO_SCCACHE").filter(|v| !v.is_empty()) {
        command.env("BLYTE_NO_SCCACHE", no_sccache);
    }
    for (k, v) in dispatch_env {
        command.env(k, v);
    }
    if let Some(token) = gh_token {
        command.env("GH_TOKEN", token);
    }
    let sccache_cfg = crate::dispatch::apply_build_politeness_and_sccache(
        &mut command,
        main_checkout,
        wt_path,
        dispatch_env,
        true,
    );
    command.env(blyte_agent::gate_slots::IN_GATE_ENV, "1");
    if tree_verified {
        command.env(LAND_TREE_VERIFIED_ENV, "1");
    } else {
        command.env_remove(LAND_TREE_VERIFIED_ENV);
    }

    let spawn_res = command.spawn();
    drop(command);
    let mut child = match spawn_res {
        Ok(child) => child,
        Err(e) => {
            if let Some(ref sccache) = sccache_cfg {
                crate::dispatch::stop_sccache_server(sccache);
            }
            return Err(format!("could not run the land check: {e}"));
        }
    };
    let pid = child.id();

    let reader_handle = std::thread::spawn(move || {
        let mut tail = VecDeque::with_capacity(CHECK_OUTPUT_TAIL_BUFFER_BYTES.min(8192));
        let mut buf = [0u8; 8192];
        let mut read_err = None;
        let mut write_err = None;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let chunk = &buf[..n];
                    push_bounded_tail(&mut tail, chunk, CHECK_OUTPUT_TAIL_BUFFER_BYTES);
                    if write_err.is_none() {
                        if let Err(err) = log_file.write_all(chunk) {
                            write_err = Some(err);
                        }
                    }
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    read_err = Some(e);
                    break;
                }
            }
        }
        if write_err.is_none() {
            if let Err(err) = log_file.flush() {
                write_err = Some(err);
            }
        }
        StreamedOutput {
            tail,
            read_err,
            write_err,
        }
    });

    let deadline = Instant::now() + timeout;
    let mut poll = Duration::from_millis(5);
    let mut timed_out = false;
    let wait_res = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) => {
                let now = Instant::now();
                if now >= deadline {
                    timed_out = true;
                    terminate_process_group(&mut child, pid);
                    break Err(String::new());
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(poll.min(remaining));
                poll = (poll * 2).min(Duration::from_millis(50));
            }
            Err(e) => {
                terminate_process_group(&mut child, pid);
                break Err(format!("could not run the land check: {e}"));
            }
        }
    };

    let mut streamed = match reader_handle.join() {
        Ok(output) => output,
        Err(_) => {
            if let Some(ref sccache) = sccache_cfg {
                crate::dispatch::stop_sccache_server(sccache);
            }
            return Err("could not run the land check: output reader thread panicked".to_string());
        }
    };

    if let Some(ref sccache) = sccache_cfg {
        crate::dispatch::stop_sccache_server(sccache);
    }

    let raw_output_tail = tail_utf8(streamed.tail.make_contiguous(), CHECK_OUTPUT_TAIL_BYTES);
    let output_tail = crate::publish::redact_token(&raw_output_tail, gh_token);

    if timed_out {
        let mut msg = format!(
            "the landing check timed out after {} (set {LAND_CHECK_TIMEOUT_ENV} to adjust): {expanded}\nfull output: {}",
            format_timeout(timeout),
            output_log.display()
        );
        if !output_tail.is_empty() {
            msg.push('\n');
            msg.push_str(&output_tail);
        }
        return Err(msg);
    }

    let status = wait_res?;
    if let Some(err) = streamed.read_err {
        return Err(format!("could not run the land check: {err}"));
    }
    if let Some(err) = streamed.write_err {
        return Err(format!(
            "could not write the land check output to {}: {err}",
            output_log.display()
        ));
    }

    let exit_code = status.code();
    let passed = exit_code == Some(0);
    Ok(CheckReport {
        passed,
        exit_code,
        output_tail,
        output_log,
    })
}

fn remove_land_worktree(root: &Path, wt_rel: &Path, wt_path: &Path) -> Result<(), String> {
    let out = Command::new("git")
        .args(["worktree", "remove", "--force"])
        .arg(wt_rel)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to remove worktree {}: {e}", wt_path.display()))?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!(
            "failed to remove worktree {}: {detail}",
            wt_path.display()
        ));
    }
    Ok(())
}

fn tail_utf8(bytes: &[u8], max_bytes: usize) -> String {
    let text = String::from_utf8_lossy(bytes);
    if text.len() <= max_bytes {
        return text.into_owned();
    }
    let mut start = text.len() - max_bytes;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    text[start..].to_string()
}

pub fn merge_pull_request(root: &Path, url: &str, commit: &str) -> Result<(), String> {
    merge_pull_request_with_gh(root, "gh", url, commit)
}

pub fn merge_pull_request_with_gh(
    root: &Path,
    gh: &str,
    url: &str,
    commit: &str,
) -> Result<(), String> {
    run_gh(
        root,
        OsStr::new(gh),
        &[
            "pr",
            "merge",
            url,
            "--squash",
            "--match-head-commit",
            commit,
        ],
        "gh pr merge",
    )?;
    Ok(())
}

pub fn update_default_branch(root: &Path, base: &str) -> Result<String, String> {
    let fetch = run_git(root, &["fetch", "--quiet", "origin", base])?;
    if !fetch.status.success() {
        let detail = output_detail(&fetch);
        return Err(format!("git fetch origin {base} failed: {detail}"));
    }

    let head = run_git(root, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    if !head.status.success() {
        let detail = output_detail(&head);
        return Err(format!(
            "could not read current branch in {}: {detail}",
            root.display()
        ));
    }
    let branch = String::from_utf8_lossy(&head.stdout).trim().to_string();
    if branch != base {
        return Ok(format!(
            "fetched origin/{base}; {} is on {branch}, left as it was",
            root.display()
        ));
    }

    let status = run_git(root, &["status", "--porcelain"])?;
    if !status.status.success() {
        let detail = output_detail(&status);
        return Err(format!(
            "could not read git status in {}: {detail}",
            root.display()
        ));
    }
    if !String::from_utf8_lossy(&status.stdout).trim().is_empty() {
        return Ok(format!(
            "fetched origin/{base}; {} has uncommitted changes, left as it was",
            root.display()
        ));
    }

    let remote_ref = format!("origin/{base}");
    let merge = run_git(root, &["merge", "--ff-only", &remote_ref])?;
    if !merge.status.success() {
        let detail = output_detail(&merge);
        return Err(format!("git merge --ff-only {remote_ref} failed: {detail}"));
    }
    record_land_passed(root, "HEAD")?;
    Ok(format!(
        "fetched origin/{base} and fast-forwarded {base} in {}",
        root.display()
    ))
}

pub trait Lander: Send + Sync {
    fn view(&self, root: &Path, url: &str) -> Result<PullRequestInfo, String>;
    fn check(
        &self,
        root: &Path,
        command: &str,
        number: u64,
        commit: &str,
    ) -> Result<CheckReport, String>;
    fn merge(&self, root: &Path, url: &str, commit: &str) -> Result<(), String>;
    fn update(&self, root: &Path, base: &str) -> Result<String, String>;
}

pub struct RealLander;

impl Lander for RealLander {
    fn view(&self, root: &Path, url: &str) -> Result<PullRequestInfo, String> {
        view_pull_request(root, url)
    }

    fn check(
        &self,
        root: &Path,
        command: &str,
        number: u64,
        commit: &str,
    ) -> Result<CheckReport, String> {
        run_land_check(root, command, number, commit)
    }

    fn merge(&self, root: &Path, url: &str, commit: &str) -> Result<(), String> {
        merge_pull_request(root, url, commit)
    }

    fn update(&self, root: &Path, base: &str) -> Result<String, String> {
        update_default_branch(root, base)
    }
}

pub struct SurfaceLandTool {
    surface: Arc<Surface>,
    approver: Arc<dyn Approver>,
    lander: Arc<dyn Lander>,
}

impl SurfaceLandTool {
    pub fn new(surface: Arc<Surface>) -> Self {
        let approver: Arc<dyn Approver> = surface.session.approver();
        Self {
            surface,
            approver,
            lander: Arc::new(RealLander),
        }
    }

    pub fn with_lander(
        surface: Arc<Surface>,
        approver: Arc<dyn Approver>,
        lander: Arc<dyn Lander>,
    ) -> Self {
        Self {
            surface,
            approver,
            lander,
        }
    }
}

impl blyte_agent::tools::LandTool for SurfaceLandTool {
    fn land(&self, request: &str) -> Result<String, String> {
        land_request(
            &self.surface,
            Arc::clone(&self.approver),
            Arc::clone(&self.lander),
            request,
        )
    }

    fn is_landing(&self, request: &str) -> bool {
        self.surface.requests.is_landing(request)
    }
}

fn report_land_failure(session: &crate::session::Session, request: &str, msg: &str) {
    session.record_error(msg);
    if let Err(e) = session.queue_harness_event(request, msg, Some("land_failed")) {
        session.record_error(&format!("failed to queue land failure for {request}: {e}"));
    }
}

/// Validates a pull request and starts its landing check, approval, and merge in the background.
pub fn land_request(
    surface: &Surface,
    approver: Arc<dyn Approver>,
    lander: Arc<dyn Lander>,
    request: &str,
) -> Result<String, String> {
    if let Some(started_by) = blyte_agent::tools::blyte_started_by() {
        return Err(format!(
            "cannot land during a turn started by another surface ({started_by})"
        ));
    }

    crate::dispatch::validate_request_id(request)?;
    match check_request_ownership(surface, request) {
        Ok(RequestOwnership::Owned) => {}
        Ok(RequestOwnership::OtherSurface) => {
            return Err(format!("request {request} belongs to another surface"));
        }
        Ok(RequestOwnership::Unowned) => {
            return Err(format!("request {request} was not started by this surface"));
        }
        Ok(RequestOwnership::NotFound) => {
            return Err(format!("unknown request {request}"));
        }
        Err(RequestOwnershipError::Mixed(msg)) | Err(RequestOwnershipError::IoOrParse(msg)) => {
            return Err(msg);
        }
    }

    let mut published = load_published_record(&surface.root, request)?;
    let (Some(url), Some(pushed_commit)) = (
        published.pull_request_url.clone(),
        published.pushed_commit.clone(),
    ) else {
        return Err(format!(
            "request {request} has no pull request: publish it first"
        ));
    };
    if published.landed_head.is_some() {
        return Err(format!("request {request} is already landed ({url})"));
    }

    let configured_land_check = crate::config::load_with_fallback(&surface.root)?
        .and_then(|(cfg, _)| cfg.surface.land_check);
    let land_check = resolve_land_check(&surface.root, configured_land_check)?;

    let in_flight = surface
        .requests
        .try_begin_land(request)
        .ok_or_else(|| format!("request {request} is already being published or landed"))?;

    let info = lander.view(&surface.root, &url)?;
    check_landable(&info, &pushed_commit)?;

    let expanded = expand_check_command(&land_check, info.number);
    let auto_land = surface.session.permission_mode() == crate::config::PermissionMode::Auto
        && blyte_agent::tools::blyte_started_by().is_none();

    let root = surface.root.clone();
    let session = surface.session.clone();
    let request_owned = request.to_string();
    let url_owned = url.clone();
    let expanded_owned = expanded.clone();
    let pr_number = info.number;

    std::thread::Builder::new()
        .name(format!("blyte-land-{request}"))
        .spawn(move || {
            let _in_flight = in_flight;
            let lock_wait_timeout = match resolve_land_check_timeout() {
                Ok(timeout) => timeout,
                Err(err) => {
                    let msg = format!(
                        "Landing pull request #{} ({url_owned}) for request {request_owned} failed: {err}",
                        info.number
                    );
                    report_land_failure(&session, &request_owned, &msg);
                    return;
                }
            };
            let lock_path = resolve_land_lock_path(&root);
            let mut land_lock = match acquire_land_lock_at(&lock_path, lock_wait_timeout) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    let msg = format!(
                        "Landing pull request #{} ({url_owned}) for request {request_owned} failed: {err}",
                        info.number
                    );
                    report_land_failure(&session, &request_owned, &msg);
                    return;
                }
            };
            let report = match lander.check(&root, &land_check, info.number, &pushed_commit) {
                Ok(report) => report,
                Err(err) => {
                    drop(land_lock);
                    let msg = format!(
                        "Landing pull request #{} ({url_owned}) for request {request_owned} failed: {err}",
                        info.number
                    );
                    report_land_failure(&session, &request_owned, &msg);
                    return;
                }
            };
            if !report.passed {
                drop(land_lock);
                let code = match report.exit_code {
                    Some(c) => c.to_string(),
                    None => "signal".to_string(),
                };
                let msg = format!(
                    "the landing check failed (exit {code}): {expanded_owned}\nfull output: {}\n{}",
                    report.output_log.display(),
                    report.output_tail
                );
                report_land_failure(&session, &request_owned, &msg);
                return;
            }

            if !auto_land {
                drop(land_lock.take());
                let details = LandDetails {
                    request: request_owned.clone(),
                    pull_request_url: url_owned.clone(),
                    number: info.number,
                    title: info.title.clone(),
                    branch: info.head_ref_name.clone(),
                    base: info.base_ref_name.clone(),
                    commit: pushed_commit.clone(),
                    check_command: expanded_owned,
                };
                match approver.ask_land(&details) {
                    Approval::Approved => {}
                    Approval::Denied => {
                        let msg = format!(
                            "Landing pull request #{} ({url_owned}) for request {request_owned} was cancelled: the user declined",
                            info.number
                        );
                        if let Err(e) = session.queue_harness_event(
                            &request_owned,
                            &msg,
                            Some("land_declined"),
                        ) {
                            session.record_error(&format!(
                                "failed to queue land cancellation for {request_owned}: {e}"
                            ));
                        }
                        return;
                    }
                    Approval::Unavailable => {
                        let msg = format!(
                            "Landing pull request #{} ({url_owned}) for request {request_owned} failed: merge approval is not available here",
                            info.number
                        );
                        report_land_failure(&session, &request_owned, &msg);
                        return;
                    }
                }
                land_lock = match acquire_land_lock_at(&lock_path, lock_wait_timeout) {
                    Ok(guard) => Some(guard),
                    Err(err) => {
                        let msg = format!(
                            "Landing pull request #{} ({url_owned}) for request {request_owned} failed: {err}",
                            info.number
                        );
                        report_land_failure(&session, &request_owned, &msg);
                        return;
                    }
                };
            }

            if let Err(err) = lander.merge(&root, &url_owned, &pushed_commit) {
                drop(land_lock);
                let msg = format!(
                    "Landing pull request #{} ({url_owned}) for request {request_owned} failed: {err}",
                    info.number
                );
                report_land_failure(&session, &request_owned, &msg);
                return;
            }

            published.landed_head = Some(pushed_commit.clone());
            if let Err(err) = write_published_record(&root, &request_owned, &published) {
                drop(land_lock);
                let msg = format!(
                    "Merged pull request #{} ({url_owned}), but failed to write landed record for request {request_owned}: {err}",
                    info.number
                );
                report_land_failure(&session, &request_owned, &msg);
                return;
            }

            let notice = format!(
                "Merged pull request #{} ({url_owned}) into {} at {pushed_commit}",
                info.number, info.base_ref_name
            );
            if let Err(e) = session.record_decision(&request_owned, "land", Some(&notice), None) {
                session.record_error(&format!(
                    "failed to record land decision for {request_owned}: {e}"
                ));
            }

            let update_line = match lander.update(&root, &info.base_ref_name) {
                Ok(msg) => msg,
                Err(err) => format!("could not update {}: {err}", root.display()),
            };

            crate::clean::clean_after_land(&root, &request_owned);
            drop(land_lock);

            let completion_msg = format!("{notice}\n{update_line}");
            if let Err(e) = session.queue_harness_event_fresh(&completion_msg, Some("land_ok")) {
                session.record_error(&format!(
                    "failed to queue land result for {request_owned}: {e}"
                ));
            }
        })
        .map_err(|e| format!("failed to start background land thread: {e}"))?;

    if let Err(err) = blyte_agent::tools::rotate_blyte_request_if_matching(request) {
        surface.session.record_error(&format!(
            "failed to rotate active request after starting land for {request}: {err}"
        ));
    }

    Ok(format!(
        "Started landing pull request #{pr_number} ({url}) in the background (running: {expanded}). You will be notified when it merges or fails."
    ))
}
