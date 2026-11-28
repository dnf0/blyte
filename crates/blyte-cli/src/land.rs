use std::ffi::OsStr;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::publish::{output_detail, run_gh, run_git};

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
}

pub const CHECK_OUTPUT_TAIL_BYTES: usize = 4000;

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

fn land_worktree_rel_path(number: u64) -> PathBuf {
    Path::new(".wt").join(format!("land-{number}"))
}

pub fn land_worktree_path(root: &Path, number: u64) -> PathBuf {
    root.join(land_worktree_rel_path(number))
}

pub fn expand_check_command(command: &str, number: u64) -> String {
    command.replace("{pr}", &number.to_string())
}

pub fn run_land_check(
    root: &Path,
    command: &str,
    number: u64,
    commit: &str,
) -> Result<CheckReport, String> {
    let wt_rel = land_worktree_rel_path(number);
    let wt_path = root.join(&wt_rel);
    if wt_path.exists() || wt_path.symlink_metadata().is_ok() {
        let display = wt_path.display();
        return Err(format!(
            "{display} already exists: another landing check is running, or one was interrupted; remove it with git worktree remove --force {display}"
        ));
    }

    let add_out = Command::new("git")
        .args(["worktree", "add", "--detach"])
        .arg(&wt_rel)
        .arg(commit)
        .current_dir(root)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .map_err(|e| format!("failed to run git worktree add: {e}"))?;
    if !add_out.status.success() {
        let detail = output_detail(&add_out);
        return Err(format!("git worktree add failed: {detail}"));
    }

    let expanded = expand_check_command(command, number);
    let check_res = execute_check(&wt_path, &expanded);
    let remove_res = remove_land_worktree(root, &wt_rel, &wt_path);
    match (check_res, remove_res) {
        (Ok(report), Ok(())) => Ok(report),
        (Ok(_), Err(remove_err)) => Err(remove_err),
        (Err(check_err), Ok(())) => Err(check_err),
        (Err(check_err), Err(remove_err)) => Err(format!("{check_err}; {remove_err}")),
    }
}

fn execute_check(wt_path: &Path, expanded: &str) -> Result<CheckReport, String> {
    let (mut reader, writer) =
        std::io::pipe().map_err(|e| format!("could not run the land check: {e}"))?;
    let writer_err = writer
        .try_clone()
        .map_err(|e| format!("could not run the land check: {e}"))?;

    let mut child = Command::new("sh")
        .args(["-c", expanded])
        .current_dir(wt_path)
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err))
        .spawn()
        .map_err(|e| format!("could not run the land check: {e}"))?;

    let mut output_bytes = Vec::new();
    let read_res = reader.read_to_end(&mut output_bytes);
    let status = child
        .wait()
        .map_err(|e| format!("could not run the land check: {e}"))?;
    read_res.map_err(|e| format!("could not run the land check: {e}"))?;

    let exit_code = status.code();
    let passed = exit_code == Some(0);
    let output_tail = tail_utf8(&output_bytes, CHECK_OUTPUT_TAIL_BYTES);
    Ok(CheckReport {
        passed,
        exit_code,
        output_tail,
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
    Ok(format!(
        "fetched origin/{base} and fast-forwarded {base} in {}",
        root.display()
    ))
}
