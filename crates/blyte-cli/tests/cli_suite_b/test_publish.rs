use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;

use blyte_cli::publish::{
    extract_pr_number_from_url, open_pull_request_with_gh, open_pull_request_with_gh_detailed,
    parse_superseded_pr_numbers,
};

fn run_git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap_or_else(|e| panic!("failed to run git {}: {e}", args.join(" ")));
    assert!(
        out.status.success(),
        "git {} failed in {}: stdout={} stderr={}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn setup_repo(branch: &str) -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let bare = tmp.path().join("origin.git");
    let work = tmp.path().join("work");
    std::fs::create_dir_all(&work).unwrap();
    std::fs::create_dir_all(&bare).unwrap();

    run_git(&bare, &["init", "--bare", "-b", "main"]);
    run_git(&work, &["init", "-b", "main"]);
    run_git(&work, &["config", "user.email", "test@example.com"]);
    run_git(&work, &["config", "user.name", "Test User"]);
    run_git(
        &work,
        &["remote", "add", "origin", bare.to_str().expect("utf8 path")],
    );
    run_git(
        &work,
        &[
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-m",
            "initial commit",
        ],
    );
    let head = run_git(&work, &["rev-parse", "HEAD"]);
    let origin_refs = work.join(".git/refs/remotes/origin");
    std::fs::create_dir_all(&origin_refs).unwrap();
    std::fs::write(origin_refs.join("main"), format!("{head}\n")).unwrap();
    std::fs::write(origin_refs.join("HEAD"), "ref: refs/remotes/origin/main\n").unwrap();

    run_git(&work, &["checkout", "-b", branch]);
    (tmp, work)
}

fn write_executable(path: &Path, contents: &str) {
    std::fs::write(path, contents).unwrap();
    let mut perms = std::fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(path, perms).unwrap();
}

fn read_recorded_invocations(log_path: &Path) -> Vec<Vec<String>> {
    let raw = std::fs::read(log_path).unwrap_or_default();
    let mut invocations = Vec::new();
    let mut current: Option<Vec<String>> = None;
    for chunk in raw.split(|&b| b == 0) {
        if chunk == b"---CALL---" {
            if let Some(prev) = current.take() {
                invocations.push(prev);
            }
            current = Some(Vec::new());
        } else if let Some(ref mut args) = current {
            args.push(String::from_utf8_lossy(chunk).into_owned());
        }
    }
    if let Some(mut last) = current {
        if last.last().is_some_and(String::is_empty) {
            last.pop();
        }
        invocations.push(last);
    }
    invocations
}

fn make_stub_gh(dir: &Path, pr_url: &str, close_behavior: &str) -> (PathBuf, PathBuf) {
    let log_file = dir.join("gh-calls.log");
    let fake_gh = dir.join("gh");
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\0' '---CALL---' >> '{log}'\n\
         for arg in \"$@\"; do\n\
           printf '%s\\0' \"$arg\" >> '{log}'\n\
         done\n\
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"create\" ]; then\n\
           printf '%s\\n' '{url}'\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"close\" ]; then\n\
           {close_behavior}\n\
         fi\n\
         exit 0\n",
        log = log_file.display(),
        url = pr_url,
        close_behavior = close_behavior
    );
    write_executable(&fake_gh, &script);
    (fake_gh, log_file)
}

#[test]
fn parse_superseded_pr_numbers_handles_case_dedup_self_and_boundaries() {
    assert_eq!(
        parse_superseded_pr_numbers("Supersedes #515", Some(520)),
        vec![515]
    );
    assert_eq!(
        parse_superseded_pr_numbers(
            "This change supersedes #515, SUPERSEDES #516, supersedes: #515, and supersedes #520.",
            Some(520)
        ),
        vec![515, 516]
    );
    assert_eq!(
        parse_superseded_pr_numbers(
            "unsupersedes #10\nCloses #11\nSupersedes #12abc\nSupersedes\n#13\nSupersedes #0",
            Some(99)
        ),
        Vec::<u64>::new()
    );
    assert_eq!(
        parse_superseded_pr_numbers("(Supersedes #77)", Some(80)),
        vec![77]
    );
}

#[test]
fn extract_pr_number_from_url_parses_standard_and_enterprise_urls() {
    assert_eq!(
        extract_pr_number_from_url("https://github.com/owner/repo/pull/520"),
        Some(520)
    );
    assert_eq!(
        extract_pr_number_from_url("https://github.com/owner/repo/pull/520/files?w=1#diff"),
        Some(520)
    );
    assert_eq!(
        extract_pr_number_from_url("https://github.com/owner/repo/issues/520"),
        None
    );
}

#[test]
fn supersedes_reference_triggers_gh_pr_close_with_comment_after_create() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/supersede-one");
    let (fake_gh, log_file) = make_stub_gh(
        bin_tmp.path(),
        "https://github.com/example/repo/pull/520",
        "exit 0",
    );

    let body = "Reworks workflow.\n\nSupersedes #515\n";
    let result = open_pull_request_with_gh_detailed(
        &work,
        "feat/supersede-one",
        "feat: improve workflow",
        body,
        fake_gh.as_os_str(),
    )
    .expect("publish should succeed");

    assert_eq!(result.url, "https://github.com/example/repo/pull/520");
    assert_eq!(result.pr_number, Some(520));
    assert_eq!(result.closed_superseded, vec![515]);
    assert!(result.warnings.is_empty());

    let calls = read_recorded_invocations(&log_file);
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0][0], "pr");
    assert_eq!(calls[0][1], "create");
    assert_eq!(
        calls[1],
        vec!["pr", "close", "515", "--comment", "Superseded by #520.",]
    );
}

#[test]
fn multiple_superseded_refs_are_case_insensitive_deduplicated_and_ignore_self() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/supersede-multi");
    let (fake_gh, log_file) = make_stub_gh(
        bin_tmp.path(),
        "https://github.com/example/repo/pull/600",
        "exit 0",
    );

    let body = "supersedes #510\nSUPERSEDES #511\nSupersedes #510\nSupersedes #600\n";
    let url = open_pull_request_with_gh(
        &work,
        "feat/supersede-multi",
        "feat: multi supersede",
        body,
        fake_gh.as_os_str(),
    )
    .expect("publish should succeed");

    assert_eq!(url, "https://github.com/example/repo/pull/600");

    let calls = read_recorded_invocations(&log_file);
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0][1], "create");
    assert_eq!(
        calls[1],
        vec!["pr", "close", "510", "--comment", "Superseded by #600."]
    );
    assert_eq!(
        calls[2],
        vec!["pr", "close", "511", "--comment", "Superseded by #600."]
    );
}

#[test]
fn nonzero_gh_pr_close_does_not_fail_publish_and_records_warning() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/supersede-already-closed");
    let close_behavior =
        "if [ \"$3\" = \"515\" ]; then printf 'Pull request #515 is already closed\\n' >&2; exit 1; fi; exit 0";
    let (fake_gh, log_file) = make_stub_gh(
        bin_tmp.path(),
        "https://github.com/example/repo/pull/521",
        close_behavior,
    );

    let body = "Supersedes #515 and supersedes #516";
    let result = open_pull_request_with_gh_detailed(
        &work,
        "feat/supersede-already-closed",
        "fix: keep going after close failure",
        body,
        fake_gh.as_os_str(),
    )
    .expect("publish must still succeed even when gh pr close fails");

    assert_eq!(result.url, "https://github.com/example/repo/pull/521");
    assert_eq!(result.closed_superseded, vec![516]);
    assert_eq!(result.warnings.len(), 1);
    assert!(
        result.warnings[0].contains("#515") && result.warnings[0].contains("already closed"),
        "unexpected warning: {:?}",
        result.warnings
    );

    let calls = read_recorded_invocations(&log_file);
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[1],
        vec!["pr", "close", "515", "--comment", "Superseded by #521."]
    );
    assert_eq!(
        calls[2],
        vec!["pr", "close", "516", "--comment", "Superseded by #521."]
    );
}

#[test]
fn body_without_supersedes_does_not_invoke_gh_pr_close() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/no-supersede");
    let (fake_gh, log_file) = make_stub_gh(
        bin_tmp.path(),
        "https://github.com/example/repo/pull/522",
        "exit 1",
    );

    let body = "Fixes #515 and references #516.";
    let result = open_pull_request_with_gh_detailed(
        &work,
        "feat/no-supersede",
        "chore: regular PR",
        body,
        fake_gh.as_os_str(),
    )
    .expect("publish should succeed");

    assert_eq!(result.url, "https://github.com/example/repo/pull/522");
    assert!(result.closed_superseded.is_empty());
    assert!(result.warnings.is_empty());

    let calls = read_recorded_invocations(&log_file);
    assert_eq!(calls.len(), 1);
    assert_eq!(calls[0][0], "pr");
    assert_eq!(calls[0][1], "create");
}
