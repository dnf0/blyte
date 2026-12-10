use std::ffi::OsStr;
use std::path::Path;
use std::process::{Command, Output};

pub(crate) fn run_git(root: &Path, args: &[&str]) -> Result<Output, String> {
    Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git {}: {e}", args.join(" ")))
}

pub(crate) fn output_detail(out: &Output) -> String {
    let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if !stdout.is_empty() {
        return stdout;
    }
    format!("exit status {}", out.status)
}

/// Conventional commit types allowed in pull request titles (matching `scripts/land.sh`).
pub const CONVENTIONAL_COMMIT_TYPES: &[&str] = &[
    "feat", "fix", "docs", "style", "refactor", "perf", "test", "build", "ci", "chore", "revert",
];

fn invalid_pr_title_error(title: &str) -> String {
    let allowed = CONVENTIONAL_COMMIT_TYPES.join(", ");
    format!(
        "invalid pull request title '{title}': must follow Conventional Commits (`<type>[(<scope>)][!]: <subject>`); allowed types: {allowed}"
    )
}

/// Validate that `title` matches the conventional-commit pull request title rule enforced by
/// `scripts/land.sh`: `^(feat|fix|docs|style|refactor|perf|test|build|ci|chore|revert)(\([^)]+\))?!?: .+`.
pub fn validate_pr_title(title: &str) -> Result<(), String> {
    if title.trim().is_empty() {
        let allowed = CONVENTIONAL_COMMIT_TYPES.join(", ");
        return Err(format!(
            "pull request title must not be empty; must follow Conventional Commits (`<type>[(<scope>)][!]: <subject>`); allowed types: {allowed}"
        ));
    }
    if title.contains('\n') || title.contains('\r') {
        return Err(invalid_pr_title_error(title));
    }

    let Some(sep_idx) = title.find(['(', '!', ':']) else {
        return Err(invalid_pr_title_error(title));
    };
    let commit_type = &title[..sep_idx];
    if !CONVENTIONAL_COMMIT_TYPES.contains(&commit_type) {
        return Err(invalid_pr_title_error(title));
    }

    let mut rest = &title[sep_idx..];
    if let Some(after_open) = rest.strip_prefix('(') {
        let Some(close_idx) = after_open.find(')') else {
            return Err(invalid_pr_title_error(title));
        };
        if after_open[..close_idx].trim().is_empty() {
            return Err(invalid_pr_title_error(title));
        }
        rest = &after_open[close_idx + 1..];
    }

    if let Some(after_bang) = rest.strip_prefix('!') {
        rest = after_bang;
    }

    let Some(subject) = rest.strip_prefix(": ") else {
        return Err(invalid_pr_title_error(title));
    };
    if subject.trim().is_empty() {
        return Err(invalid_pr_title_error(title));
    }

    Ok(())
}

fn validate_branch_name(branch: &str) -> Result<(), String> {
    if branch.trim().is_empty() {
        return Err("branch name must not be empty".to_string());
    }
    if branch != branch.trim()
        || branch.starts_with('-')
        || branch.starts_with('+')
        || branch.contains(':')
    {
        return Err(format!("invalid branch name '{branch}'"));
    }
    Ok(())
}

pub fn origin_remote_url(root: &Path) -> Result<String, String> {
    let out = run_git(root, &["remote", "get-url", "origin"])?;
    if out.status.success() {
        let url = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !url.is_empty() {
            return Ok(url);
        }
    }
    let detail = output_detail(&out);
    if detail.to_ascii_lowercase().contains("not a git repository") {
        return Err(format!("{}: not a git repository", root.display()));
    }
    Err(format!("repository has no 'origin' remote: {detail}"))
}

fn ensure_origin_remote(root: &Path) -> Result<(), String> {
    origin_remote_url(root).map(|_| ())
}

pub fn default_branch(root: &Path) -> Result<String, String> {
    default_branch_from_origin_head(root)
}

fn default_branch_from_origin_head(root: &Path) -> Result<String, String> {
    let out = run_git(root, &["symbolic-ref", "refs/remotes/origin/HEAD"])?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!(
            "could not read default branch from origin/HEAD: {detail}"
        ));
    }
    let full_ref = String::from_utf8_lossy(&out.stdout).trim().to_string();
    match full_ref.strip_prefix("refs/remotes/origin/") {
        Some(name) if !name.is_empty() => Ok(name.to_string()),
        _ => Err(format!("origin/HEAD points to unexpected ref '{full_ref}'")),
    }
}

fn ensure_local_branch(root: &Path, branch: &str) -> Result<(), String> {
    let full_ref = format!("refs/heads/{branch}");
    let out = run_git(root, &["show-ref", "--verify", "--quiet", &full_ref])?;
    if out.status.success() {
        return Ok(());
    }
    Err(format!("branch '{branch}' does not exist"))
}

pub fn branch_commit(root: &Path, branch: &str) -> Result<String, String> {
    validate_branch_name(branch)?;
    ensure_local_branch(root, branch)?;
    let spec = format!("refs/heads/{branch}^{{commit}}");
    let out = run_git(root, &["rev-parse", "--verify", &spec])?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!("could not read commit for '{branch}': {detail}"));
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if sha.is_empty() {
        return Err(format!("could not read commit for '{branch}'"));
    }
    Ok(sha)
}

pub fn verify_branch_commit(root: &Path, branch: &str, expected: &str) -> Result<(), String> {
    let current = branch_commit(root, branch)?;
    if current != expected {
        return Err(format!(
            "branch '{branch}' moved after approval (expected {expected}, now {current}); nothing was pushed"
        ));
    }
    Ok(())
}

pub fn branch_commit_subjects(
    root: &Path,
    branch: &str,
    base: &str,
) -> Result<Vec<String>, String> {
    validate_branch_name(branch)?;
    validate_branch_name(base)?;
    ensure_local_branch(root, branch)?;
    let origin_base = format!("refs/remotes/origin/{base}");
    let base_ref = if run_git(root, &["show-ref", "--verify", "--quiet", &origin_base])
        .map(|o| o.status.success())
        .unwrap_or(false)
    {
        origin_base
    } else {
        format!("refs/heads/{base}")
    };
    let range = format!("{base_ref}..refs/heads/{branch}");
    let out = run_git(root, &["log", "--format=%s", &range])?;
    if !out.status.success() {
        let detail = output_detail(&out);
        return Err(format!(
            "could not list commits on '{branch}' not on '{base}': {detail}"
        ));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    Ok(stdout
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(String::from)
        .collect())
}

pub(crate) fn is_gh_auth_error(out: &Output) -> bool {
    if out.status.code() == Some(4) {
        return true;
    }
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    )
    .to_ascii_lowercase();
    [
        "gh auth login",
        "not logged in",
        "not logged into",
        "not signed in",
        "authentication",
        "unauthorized",
        "http 401",
    ]
    .iter()
    .any(|needle| combined.contains(needle))
}

pub(crate) fn gh_token_env_is_set() -> bool {
    std::env::var_os("GH_TOKEN").is_some_and(|v| !v.is_empty())
}

/// Extracts the ASCII-lowercased repository owner from a git remote URL across
/// SSH SCP-style (`git@github.com:owner/repo.git`, `git@github-alias:owner/repo.git`),
/// SSH URL (`ssh://git@github.com/owner/repo.git`), and HTTP(S)/git URLs
/// (`https://github.com/owner/repo.git`, `https://github.com/owner/repo`).
pub fn parse_git_remote_owner(url: &str) -> Option<String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return None;
    }

    let path = if let Some((scheme, rest)) = trimmed.split_once("://") {
        if !matches!(
            scheme.to_ascii_lowercase().as_str(),
            "https" | "http" | "ssh" | "git"
        ) {
            return None;
        }
        let (authority, path_after_host) = rest.split_once('/')?;
        let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
        if host.is_empty() || host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return None;
        }
        path_after_host
    } else {
        let (host_part, path_after_colon) = trimmed.split_once(':')?;
        if host_part.is_empty()
            || host_part.contains('/')
            || host_part.contains('\\')
            || host_part
                .chars()
                .any(|c| c.is_whitespace() || c.is_control())
        {
            return None;
        }
        let host = host_part.rsplit_once('@').map_or(host_part, |(_, h)| h);
        if host.is_empty() {
            return None;
        }
        path_after_colon
    };

    let path = path.split(['?', '#']).next().unwrap_or(path);
    let path = path.trim_matches('/');
    let (owner, repo) = path.split_once('/')?;
    if repo.contains('/') {
        return None;
    }
    let repo_name = repo.strip_suffix(".git").unwrap_or(repo);
    if owner.is_empty()
        || repo_name.is_empty()
        || owner == "."
        || owner == ".."
        || repo_name == "."
        || repo_name == ".."
        || owner.chars().any(|c| c.is_whitespace() || c.is_control())
        || repo_name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control())
    {
        return None;
    }
    Some(owner.to_ascii_lowercase())
}

/// Resolves the effective GitHub CLI username for `root` from `[surface]` configuration.
///
/// Explicit `[surface] gh_user` always wins. Otherwise, when `[surface.gh_users]` is non-empty,
/// reads `origin`'s remote URL and looks up its lowercased owner. Spawns no subprocesses when
/// `gh_user` is unset and `gh_users` is empty.
pub fn resolve_gh_user_for_repo(
    root: &Path,
    surface: &crate::config::SurfaceConfig,
) -> Option<String> {
    if let Some(user) = surface.gh_user.as_deref().filter(|u| !u.is_empty()) {
        return Some(user.to_string());
    }
    if surface.gh_users.is_empty() {
        return None;
    }
    let url = origin_remote_url(root).ok()?;
    let owner = parse_git_remote_owner(&url)?;
    surface.gh_users.get(&owner).cloned()
}

pub(crate) fn redact_token(text: &str, token: Option<&str>) -> String {
    match token {
        Some(t) if !t.is_empty() => text.replace(t, "[redacted GH_TOKEN]"),
        _ => text.to_string(),
    }
}

fn spawn_gh_with_retry(
    root: &Path,
    gh_bin: &OsStr,
    args: &[&str],
    gh_token: Option<&str>,
    label: &str,
) -> Result<Output, String> {
    let mut attempts = 0;
    loop {
        let mut cmd = Command::new(gh_bin);
        cmd.args(args)
            .current_dir(root)
            .env("GH_PROMPT_DISABLED", "1");
        if let Some(token) = gh_token {
            cmd.env("GH_TOKEN", token);
        }
        match cmd.output() {
            Ok(out) => return Ok(out),
            Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempts < 5 => {
                attempts += 1;
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            Err(e) => {
                return Err(if e.kind() == std::io::ErrorKind::NotFound {
                    "gh CLI is not installed or not found on PATH".to_string()
                } else {
                    format!("failed to run {label}: {e}")
                });
            }
        }
    }
}

/// Resolves a GitHub token for `user` via `gh auth token --user <user>` unless `GH_TOKEN` is
/// already set in the process environment.
pub(crate) fn resolve_gh_token_if_unset(
    root: &Path,
    gh_bin: &OsStr,
    user: &str,
) -> Result<Option<String>, String> {
    if gh_token_env_is_set() {
        return Ok(None);
    }
    let label = format!("gh auth token --user {user}");
    let out = spawn_gh_with_retry(
        root,
        gh_bin,
        &["auth", "token", "--user", user],
        None,
        &label,
    )?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", out.status)
        } else {
            stderr
        };
        return Err(format!(
            "could not obtain GitHub token for GitHub account '{user}' (run `gh auth login` to authenticate '{user}'): {detail}"
        ));
    }
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if token.is_empty() {
        return Err(format!(
            "gh auth token returned an empty token for GitHub account '{user}' (run `gh auth login` to authenticate '{user}')"
        ));
    }
    if token.contains(['\0', '\n', '\r']) {
        return Err(format!(
            "gh auth token returned an invalid token for GitHub account '{user}' (run `gh auth login` to authenticate '{user}')"
        ));
    }
    Ok(Some(token))
}

fn resolve_gh_token(root: &Path, gh_bin: &OsStr) -> Result<Option<String>, String> {
    if gh_token_env_is_set() {
        return Ok(None);
    }
    let gh_user = crate::config::load_with_fallback(root)?
        .and_then(|(cfg, _)| resolve_gh_user_for_repo(root, &cfg.surface));
    match gh_user.as_deref() {
        Some(user) => resolve_gh_token_if_unset(root, gh_bin, user),
        None => Ok(None),
    }
}

pub(crate) fn run_gh(
    root: &Path,
    gh_bin: &OsStr,
    args: &[&str],
    label: &str,
) -> Result<Output, String> {
    let resolved_token = resolve_gh_token(root, gh_bin)?;
    let out = spawn_gh_with_retry(root, gh_bin, args, resolved_token.as_deref(), label)?;

    if !out.status.success() {
        let detail = redact_token(&output_detail(&out), resolved_token.as_deref());
        if is_gh_auth_error(&out) {
            return Err(format!(
                "gh is not signed in (run `gh auth login`): {detail}"
            ));
        }
        return Err(format!("{label} failed: {detail}"));
    }

    Ok(out)
}

/// Outcome of opening a pull request, including best-effort closure of superseded PRs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenPullRequestResult {
    pub url: String,
    pub pr_number: Option<u64>,
    pub closed_superseded: Vec<u64>,
    pub warnings: Vec<String>,
}

fn extract_pr_url(stdout: &str) -> Option<String> {
    stdout
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| line.starts_with("https://") || line.starts_with("http://"))
        .map(String::from)
}

/// Extract a pull request number from a GitHub pull request URL such as
/// `https://github.com/owner/repo/pull/520`.
pub fn extract_pr_number_from_url(url: &str) -> Option<u64> {
    let without_fragment = url.split('#').next().unwrap_or(url);
    let without_query = without_fragment
        .split('?')
        .next()
        .unwrap_or(without_fragment);
    let mut segments = without_query.trim_end_matches('/').split('/');
    while let Some(seg) = segments.next() {
        if seg == "pull" {
            let num_str = segments.next()?;
            if !num_str.is_empty() && num_str.bytes().all(|b| b.is_ascii_digit()) {
                let num: u64 = num_str.parse().ok()?;
                if num > 0 {
                    return Some(num);
                }
            }
            return None;
        }
    }
    None
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

/// Parse deduplicated superseded PR numbers from `Supersedes #<digits>` references in `body`,
/// matching case-insensitively and ignoring `new_pr` itself.
pub fn parse_superseded_pr_numbers(body: &str, new_pr: Option<u64>) -> Vec<u64> {
    let lower = body.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let needle = b"supersedes";
    let mut result = Vec::new();
    let mut pos = 0;

    while pos + needle.len() <= bytes.len() {
        let Some(rel) = lower[pos..].find("supersedes") else {
            break;
        };
        let start = pos + rel;
        let after_kw = start + needle.len();
        pos = after_kw;

        if start > 0 && is_word_byte(bytes[start - 1]) {
            continue;
        }

        let mut i = after_kw;
        let mut saw_separator = false;
        if i < bytes.len() && bytes[i] == b':' {
            saw_separator = true;
            i += 1;
        }
        while i < bytes.len() && matches!(bytes[i], b' ' | b'\t') {
            saw_separator = true;
            i += 1;
        }
        if !saw_separator || i >= bytes.len() || bytes[i] != b'#' {
            continue;
        }
        i += 1;

        let digits_start = i;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
        if i == digits_start {
            continue;
        }
        if i < bytes.len() && is_word_byte(bytes[i]) {
            continue;
        }

        let Ok(pr_num) = lower[digits_start..i].parse::<u64>() else {
            continue;
        };
        if pr_num == 0 || Some(pr_num) == new_pr {
            continue;
        }
        if !result.contains(&pr_num) {
            result.push(pr_num);
        }
        pos = i;
    }

    result
}

fn validate_commit_sha(sha: &str) -> Result<&str, String> {
    let trimmed = sha.trim();
    if trimmed.len() < 7 || trimmed.len() > 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid expected remote commit SHA '{sha}'"));
    }
    Ok(trimmed)
}

pub fn push_branch(
    root: &Path,
    branch: &str,
    expected_remote_sha: Option<&str>,
) -> Result<(), String> {
    validate_branch_name(branch)?;
    ensure_origin_remote(root)?;
    let default_branch = default_branch_from_origin_head(root)?;
    if branch == default_branch {
        return Err(format!(
            "refusing to push default branch '{default_branch}'"
        ));
    }
    ensure_local_branch(root, branch)?;

    let lease_arg = match expected_remote_sha {
        Some(sha) => {
            let sha = validate_commit_sha(sha)?;
            Some(format!("--force-with-lease=refs/heads/{branch}:{sha}"))
        }
        None => None,
    };
    let out = match lease_arg.as_deref() {
        Some(lease) => run_git(root, &["push", "-u", lease, "origin", branch])?,
        None => run_git(root, &["push", "-u", "origin", branch])?,
    };
    if !out.status.success() {
        let detail = output_detail(&out);
        return match lease_arg.as_deref() {
            Some(lease) => Err(format!(
                "git push -u {lease} origin {branch} failed: {detail}"
            )),
            None => Err(format!("git push -u origin {branch} failed: {detail}")),
        };
    }
    Ok(())
}

pub fn open_pull_request(
    root: &Path,
    branch: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    open_pull_request_with_gh(root, branch, title, body, OsStr::new("gh"))
}

pub fn open_pull_request_with_gh(
    root: &Path,
    branch: &str,
    title: &str,
    body: &str,
    gh_bin: &OsStr,
) -> Result<String, String> {
    open_pull_request_with_gh_detailed(root, branch, title, body, gh_bin).map(|res| res.url)
}

fn current_unix_secs() -> Result<u64, String> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .map_err(|e| format!("system clock is before UNIX_EPOCH: {e}"))
}

fn archive_and_clean_superseded_prs(
    root: &Path,
    current_branch: &str,
    superseded_prs: &[u64],
    warnings: &mut Vec<String>,
) {
    if superseded_prs.is_empty() {
        return;
    }
    let combined_dir = root.join(".wt").join("combined");
    let entries = match std::fs::read_dir(&combined_dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
        Err(e) => {
            let warning = format!(
                "could not scan {} for superseded requests: {e}",
                combined_dir.display()
            );
            eprintln!("blyte: warning: {warning}");
            warnings.push(warning);
            return;
        }
    };

    let current_request = current_branch.strip_prefix("blyte/");
    let mut matches: Vec<(String, crate::requests::PublishedRecord)> = Vec::new();

    for entry_res in entries {
        let entry = match entry_res {
            Ok(e) => e,
            Err(e) => {
                let warning = format!(
                    "could not read directory entry in {}: {e}",
                    combined_dir.display()
                );
                eprintln!("blyte: warning: {warning}");
                warnings.push(warning);
                continue;
            }
        };
        let file_name = entry.file_name();
        let Some(name_str) = file_name.to_str() else {
            continue;
        };
        let Some(old_request) = name_str.strip_suffix(".published.json") else {
            continue;
        };
        if old_request.is_empty() || current_request == Some(old_request) {
            continue;
        }
        if crate::dispatch::validate_request_id(old_request).is_err() {
            continue;
        }
        let published = match crate::requests::load_published_record(root, old_request) {
            Ok(p) => p,
            Err(e) => {
                let warning = format!(
                    "could not load published record for '{old_request}' while checking superseded PRs: {e}"
                );
                eprintln!("blyte: warning: {warning}");
                warnings.push(warning);
                continue;
            }
        };
        let Some(recorded_pr) = published
            .pull_request_url
            .as_deref()
            .and_then(extract_pr_number_from_url)
        else {
            continue;
        };
        if !superseded_prs.contains(&recorded_pr) {
            continue;
        }
        if current_request.is_none() {
            match crate::requests::load_combine_record(root, old_request) {
                Ok(Some(rec)) if rec.branch == current_branch => continue,
                Ok(_) => {}
                Err(e) => {
                    let warning = format!(
                        "could not load combine record for '{old_request}' while checking superseded PRs: {e}"
                    );
                    eprintln!("blyte: warning: {warning}");
                    warnings.push(warning);
                }
            }
        }
        matches.push((old_request.to_string(), published));
    }

    matches.sort_by(|a, b| a.0.cmp(&b.0));

    for (old_request, published) in matches {
        if published.archived_at.is_none() {
            match current_unix_secs()
                .and_then(|now| crate::requests::archive_published_record(root, &old_request, now))
            {
                Ok(_) => {}
                Err(e) => {
                    let warning =
                        format!("could not archive superseded request '{old_request}': {e}");
                    eprintln!("blyte: warning: {warning}");
                    warnings.push(warning);
                }
            }
        }
        let clean_warnings =
            crate::clean::clean_superseded_request(root, &old_request, current_request);
        warnings.extend(clean_warnings);
    }
}

/// Open a pull request with an explicit `gh` binary path and best-effort close any superseded PRs.
pub fn open_pull_request_with_gh_detailed(
    root: &Path,
    branch: &str,
    title: &str,
    body: &str,
    gh_bin: &OsStr,
) -> Result<OpenPullRequestResult, String> {
    let title = title.trim();
    validate_pr_title(title)?;
    validate_branch_name(branch)?;
    ensure_origin_remote(root)?;
    let default_branch = default_branch_from_origin_head(root)?;
    if branch == default_branch {
        return Err(format!(
            "refusing to open a pull request from default branch '{default_branch}'"
        ));
    }
    ensure_local_branch(root, branch)?;

    let out = run_gh(
        root,
        gh_bin,
        &[
            "pr",
            "create",
            "--base",
            &default_branch,
            "--head",
            branch,
            "--title",
            title,
            "--body",
            body,
        ],
        "gh pr create",
    )?;

    let stdout = String::from_utf8_lossy(&out.stdout);
    let url = extract_pr_url(&stdout).ok_or_else(|| {
        let trimmed = stdout.trim();
        if trimmed.is_empty() {
            "gh pr create succeeded but returned no pull request URL".to_string()
        } else {
            format!("gh pr create did not return a pull request URL: {trimmed}")
        }
    })?;

    let pr_number = extract_pr_number_from_url(&url);
    let superseded = parse_superseded_pr_numbers(body, pr_number);
    let mut closed_superseded = Vec::new();
    let mut warnings = Vec::new();

    if !superseded.is_empty() {
        if let Some(new_pr) = pr_number {
            let comment = format!("Superseded by #{new_pr}.");
            for &old_pr in &superseded {
                let old_pr_str = old_pr.to_string();
                let label = format!("gh pr close {old_pr}");
                match run_gh(
                    root,
                    gh_bin,
                    &["pr", "close", &old_pr_str, "--comment", &comment],
                    &label,
                ) {
                    Ok(_) => closed_superseded.push(old_pr),
                    Err(e) => {
                        let warning = format!(
                            "could not close superseded PR #{old_pr} (superseded by #{new_pr}): {e}"
                        );
                        eprintln!("blyte: warning: {warning}");
                        warnings.push(warning);
                    }
                }
            }
        } else {
            let warning = format!(
                "could not determine new PR number from '{url}' to auto-close superseded PR(s)"
            );
            eprintln!("blyte: warning: {warning}");
            warnings.push(warning);
        }
        archive_and_clean_superseded_prs(root, branch, &superseded, &mut warnings);
    }

    Ok(OpenPullRequestResult {
        url,
        pr_number,
        closed_superseded,
        warnings,
    })
}

/// Update an already-open pull request's title and body via `gh pr edit`.
pub fn edit_pull_request(
    root: &Path,
    pr_url: &str,
    title: &str,
    body: &str,
) -> Result<String, String> {
    edit_pull_request_with_gh(root, pr_url, title, body, OsStr::new("gh"))
}

/// Update an already-open pull request's title and body with an explicit `gh` binary path.
pub fn edit_pull_request_with_gh(
    root: &Path,
    pr_url: &str,
    title: &str,
    body: &str,
    gh_bin: &OsStr,
) -> Result<String, String> {
    let title = title.trim();
    validate_pr_title(title)?;
    let pr_url = pr_url.trim();
    let pr_number = extract_pr_number_from_url(pr_url).ok_or_else(|| {
        format!(
            "cannot update existing pull request '{pr_url}': could not parse pull request number from URL"
        )
    })?;
    ensure_origin_remote(root)?;

    let pr_number_str = pr_number.to_string();
    let label = format!("gh pr edit {pr_number}");
    match run_gh(
        root,
        gh_bin,
        &[
            "pr",
            "edit",
            &pr_number_str,
            "--title",
            title,
            "--body",
            body,
        ],
        &label,
    ) {
        Ok(_) => Ok(pr_url.to_string()),
        Err(e) => {
            if e.starts_with("gh CLI is not installed")
                || e.starts_with("gh is not signed in")
                || e.starts_with("gh auth token")
                || e.starts_with("could not obtain GitHub token")
            {
                return Err(e);
            }
            let lower = e.to_ascii_lowercase();
            if lower.contains("closed") || lower.contains("merged") {
                Err(format!(
                    "cannot update pull request #{pr_number} ({pr_url}): the pull request appears to be closed or merged on GitHub ({e}); check its status on GitHub or archive/land the request"
                ))
            } else {
                Err(format!(
                    "cannot update pull request #{pr_number} ({pr_url}): {e}; verify the pull request is still open on GitHub"
                ))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::parse_git_remote_owner;

    #[test]
    fn parse_git_remote_owner_handles_scp_ssh_urls() {
        assert_eq!(
            parse_git_remote_owner("git@github.com:owner/repo.git"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("git@github.com:owner/repo"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("git@github-dnf0:dnf0/verve.git"),
            Some("dnf0".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("github.com:acme-corp/service.git"),
            Some("acme-corp".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("git@github.com:/owner/repo.git"),
            Some("owner".to_string())
        );
    }

    #[test]
    fn parse_git_remote_owner_handles_ssh_and_https_urls() {
        assert_eq!(
            parse_git_remote_owner("ssh://git@github.com/owner/repo.git"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("ssh://git@github.com:22/acme-corp/repo.git"),
            Some("acme-corp".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("https://github.com/owner/repo.git"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("https://github.com/owner/repo"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("https://github.com/owner/repo/"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("https://token@github.com/owner/repo.git"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("http://github.com/owner/repo"),
            Some("owner".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("git://github.com/owner/repo.git"),
            Some("owner".to_string())
        );
    }

    #[test]
    fn parse_git_remote_owner_lowercases_owner_and_strips_git_suffix() {
        assert_eq!(
            parse_git_remote_owner("git@github-dnf0:DNF0/Verve.git"),
            Some("dnf0".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("https://github.com/Acme-Corp/Platform.git"),
            Some("acme-corp".to_string())
        );
        assert_eq!(
            parse_git_remote_owner("ssh://git@github.com/MyOrg/MyRepo\n"),
            Some("myorg".to_string())
        );
    }

    #[test]
    fn parse_git_remote_owner_rejects_local_paths_and_malformed_urls() {
        assert_eq!(parse_git_remote_owner(""), None);
        assert_eq!(parse_git_remote_owner("   "), None);
        assert_eq!(parse_git_remote_owner("/tmp/origin.git"), None);
        assert_eq!(parse_git_remote_owner("./origin.git"), None);
        assert_eq!(parse_git_remote_owner("file:///tmp/owner/repo.git"), None);
        assert_eq!(
            parse_git_remote_owner("https://github.com/only-owner"),
            None
        );
        assert_eq!(
            parse_git_remote_owner("https://github.com/owner/.git"),
            None
        );
        assert_eq!(parse_git_remote_owner("https://github.com/owner/"), None);
        assert_eq!(
            parse_git_remote_owner("https://github.com/owner/repo/extra"),
            None
        );
        assert_eq!(parse_git_remote_owner("git@github.com:only-one.git"), None);
        assert_eq!(parse_git_remote_owner("git@:owner/repo.git"), None);
        assert_eq!(parse_git_remote_owner("git@github.com:../repo.git"), None);
    }
}
