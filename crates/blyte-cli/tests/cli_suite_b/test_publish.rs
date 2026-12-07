use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use blyte_agent::tools::PublishTool;
use blyte_cli::publish::{
    edit_pull_request_with_gh, extract_pr_number_from_url, open_pull_request_with_gh,
    open_pull_request_with_gh_detailed, parse_superseded_pr_numbers, push_branch,
    CONVENTIONAL_COMMIT_TYPES,
};
use blyte_cli::requests::{
    list_requests, load_published_record, maybe_combine, Publisher, RequestsState,
    SurfacePublishTool,
};
use blyte_cli::serve::Surface;
use blyte_cli::session::{EntryBody, PromptRunner, Session};
use serde_json::json;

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

fn make_stub_gh_with_edit(
    dir: &Path,
    pr_url: &str,
    close_behavior: &str,
    edit_behavior: &str,
) -> (PathBuf, PathBuf) {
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
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"edit\" ]; then\n\
           {edit_behavior}\n\
         fi\n\
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"close\" ]; then\n\
           {close_behavior}\n\
         fi\n\
         exit 0\n",
        log = log_file.display(),
        url = pr_url,
        close_behavior = close_behavior,
        edit_behavior = edit_behavior
    );
    write_executable(&fake_gh, &script);
    (fake_gh, log_file)
}

struct NoopRunner;

impl PromptRunner for NoopRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        Ok(())
    }
}

struct StubGhPublisher {
    gh_bin: PathBuf,
    push_branches: Mutex<Vec<String>>,
}

impl StubGhPublisher {
    fn new(gh_bin: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            gh_bin,
            push_branches: Mutex::new(Vec::new()),
        })
    }

    fn push_count(&self) -> usize {
        self.push_branches.lock().unwrap().len()
    }
}

impl Publisher for StubGhPublisher {
    fn push_branch(
        &self,
        root: &Path,
        branch: &str,
        expected_remote_sha: Option<&str>,
    ) -> Result<(), String> {
        self.push_branches.lock().unwrap().push(branch.to_string());
        push_branch(root, branch, expected_remote_sha)
    }

    fn open_pull_request(
        &self,
        root: &Path,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        open_pull_request_with_gh(root, branch, title, body, self.gh_bin.as_os_str())
    }

    fn edit_pull_request(
        &self,
        root: &Path,
        pr_url: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        edit_pull_request_with_gh(root, pr_url, title, body, self.gh_bin.as_os_str())
    }
}

fn setup_publish_surface_repo() -> (tempfile::TempDir, PathBuf, String) {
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
    std::fs::write(work.join("README.md"), "init\n").unwrap();
    run_git(&work, &["add", "README.md"]);
    run_git(&work, &["commit", "--no-gpg-sign", "-m", "initial commit"]);
    std::fs::write(
        work.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"auto\"\n",
    )
    .unwrap();
    run_git(&work, &["push", "-u", "origin", "main"]);
    let head = run_git(&work, &["rev-parse", "HEAD"]);
    let origin_refs = work.join(".git/refs/remotes/origin");
    std::fs::create_dir_all(&origin_refs).unwrap();
    std::fs::write(origin_refs.join("HEAD"), "ref: refs/remotes/origin/main\n").unwrap();
    (tmp, work, head)
}

fn write_verified_run(root: &Path, run_id: &str, request: &str, surface_id: &str, base_sha: &str) {
    let branch = format!("wip/{run_id}");
    run_git(root, &["checkout", "-b", &branch, base_sha]);
    std::fs::write(root.join("one.txt"), "one\n").unwrap();
    run_git(root, &["add", "one.txt"]);
    run_git(
        root,
        &["commit", "--no-gpg-sign", "-m", "feat: first change"],
    );
    run_git(root, &["checkout", "main"]);

    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.start.json")),
        serde_json::to_string_pretty(&json!({
            "id": run_id,
            "base": "main",
            "base_sha": base_sha,
            "started_at": 1700000000u64,
            "task": format!("task {run_id}"),
            "research": false,
            "request": request,
            "surface": surface_id,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.json")),
        serde_json::to_string_pretty(&json!({
            "id": run_id,
            "outcome": "verified",
            "branch": branch,
            "finished_at": 1700000010u64,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.checks.json")),
        "{\"flags\":[],\"fallbacks\":[]}\n",
    )
    .unwrap();
}

fn make_publish_surface(
    root: &Path,
    surface_id: &str,
    publisher: Arc<dyn Publisher>,
) -> Arc<Surface> {
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    Arc::new(Surface {
        surface_id: surface_id.to_string(),
        surface_name: "main-surface".to_string(),
        root: root.to_path_buf(),
        repo: "example/blyte-test".to_string(),
        session,
        session_id: "sess-1".to_string(),
        started_at: 1700000000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 7,
        token: "surface-secret-token".to_string(),
        message_credential: "peer-msg-credential".to_string(),
        open_codes: blyte_cli::serve::OpenCodes::new(),
        requests: Arc::new(RequestsState::new()),
        publisher,
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    })
}

#[test]
fn edit_pull_request_updates_title_and_body_via_gh_pr_edit_and_returns_url() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/edit-existing");
    let pr_url = "https://github.com/example/repo/pull/520";
    let (fake_gh, log_file) = make_stub_gh_with_edit(
        bin_tmp.path(),
        pr_url,
        "exit 0",
        "printf '%s\\n' 'https://github.com/example/repo/pull/520'; exit 0",
    );

    let returned = edit_pull_request_with_gh(
        &work,
        pr_url,
        "fix(publish): update title",
        "Updated body\nwith details",
        fake_gh.as_os_str(),
    )
    .expect("editing existing PR should succeed");

    assert_eq!(returned, pr_url);
    let calls = read_recorded_invocations(&log_file);
    assert_eq!(
        calls,
        vec![vec![
            "pr",
            "edit",
            "520",
            "--title",
            "fix(publish): update title",
            "--body",
            "Updated body\nwith details",
        ]]
    );
}

#[test]
fn edit_pull_request_rejects_invalid_conventional_title_before_invoking_gh() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/edit-bad-title");
    let pr_url = "https://github.com/example/repo/pull/520";
    let (fake_gh, log_file) = make_stub_gh_with_edit(bin_tmp.path(), pr_url, "exit 0", "exit 0");

    let err = edit_pull_request_with_gh(
        &work,
        pr_url,
        "Update existing PR title",
        "Body",
        fake_gh.as_os_str(),
    )
    .unwrap_err();
    assert!(
        err.contains("Update existing PR title"),
        "error should name the invalid title: {err}"
    );
    for allowed in CONVENTIONAL_COMMIT_TYPES {
        assert!(
            err.contains(allowed),
            "error should list allowed type '{allowed}': {err}"
        );
    }
    assert!(
        read_recorded_invocations(&log_file).is_empty(),
        "gh pr edit must not be invoked when title validation fails"
    );
}

#[test]
fn edit_pull_request_returns_actionable_error_when_gh_pr_edit_fails() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work) = setup_repo("feat/edit-closed");
    let pr_url = "https://github.com/example/repo/pull/520";
    let (fake_gh, log_file) = make_stub_gh_with_edit(
        bin_tmp.path(),
        pr_url,
        "exit 0",
        "printf 'GraphQL: Pull request #520 is already merged\\n' >&2; exit 1",
    );

    let err = edit_pull_request_with_gh(
        &work,
        pr_url,
        "feat(publish): refine open pr",
        "Body",
        fake_gh.as_os_str(),
    )
    .unwrap_err();
    assert!(
        err.contains("#520"),
        "error should mention PR number: {err}"
    );
    assert!(err.contains(pr_url), "error should mention PR URL: {err}");
    assert!(
        err.contains("closed or merged"),
        "error should explain closed/merged state: {err}"
    );
    assert!(
        err.contains("archive/land"),
        "error should include actionable next step: {err}"
    );
    assert_eq!(read_recorded_invocations(&log_file).len(), 1);
}

#[test]
fn publish_again_on_open_pr_updates_title_and_body_via_gh_pr_edit_and_pushes_if_head_changed() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work, base_sha) = setup_publish_surface_repo();
    let pr_url = "https://github.com/example/repo/pull/520";
    let edit_fail_flag = bin_tmp.path().join("fail-edit");
    let edit_behavior = format!(
        "if [ -f '{flag}' ]; then printf 'Pull request #520 is already closed\\n' >&2; exit 1; fi; printf '%s\\n' '{url}'; exit 0",
        flag = edit_fail_flag.display(),
        url = pr_url
    );
    let (fake_gh, log_file) =
        make_stub_gh_with_edit(bin_tmp.path(), pr_url, "exit 0", &edit_behavior);

    write_verified_run(&work, "R1", "req-open-pr", "surf-a", &base_sha);

    let publisher = StubGhPublisher::new(fake_gh);
    let surface = make_publish_surface(&work, "surf-a", publisher.clone());
    assert!(maybe_combine(&surface, "req-open-pr").unwrap());
    surface.requests.wait_for_idle("req-open-pr");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let first_url = tool
        .publish(
            "req-open-pr",
            "feat(publish): initial pr",
            "Initial body\n\nSupersedes #515",
        )
        .expect("initial publish should create PR");
    assert_eq!(first_url, pr_url);
    assert_eq!(publisher.push_count(), 1);
    let first_commit = run_git(&work, &["rev-parse", "blyte/req-open-pr"]);
    let first_record = load_published_record(&work, "req-open-pr").unwrap();
    assert_eq!(
        first_record.pushed_commit.as_deref(),
        Some(first_commit.as_str())
    );
    assert_eq!(first_record.pull_request_url.as_deref(), Some(pr_url));

    let calls_after_create = read_recorded_invocations(&log_file);
    assert_eq!(calls_after_create.len(), 2);
    assert_eq!(calls_after_create[0][0], "pr");
    assert_eq!(calls_after_create[0][1], "create");
    assert_eq!(
        calls_after_create[1],
        vec!["pr", "close", "515", "--comment", "Superseded by #520."]
    );

    let invalid_err = tool
        .publish("req-open-pr", "Invalid title without type", "Body")
        .unwrap_err();
    assert!(
        invalid_err.contains("Invalid title without type"),
        "unexpected error: {invalid_err}"
    );
    assert_eq!(publisher.push_count(), 1);
    assert_eq!(
        read_recorded_invocations(&log_file).len(),
        2,
        "invalid title must be rejected before invoking gh pr edit"
    );

    let updated_url = tool
        .publish(
            "req-open-pr",
            "fix(publish): updated title",
            "Updated PR description",
        )
        .expect("re-publishing open PR should update title and body cleanly");
    assert_eq!(updated_url, pr_url);
    assert_eq!(
        publisher.push_count(),
        1,
        "unchanged branch head should not push again"
    );
    let calls_after_edit = read_recorded_invocations(&log_file);
    assert_eq!(calls_after_edit.len(), 3);
    assert_eq!(
        calls_after_edit[2],
        vec![
            "pr",
            "edit",
            "520",
            "--title",
            "fix(publish): updated title",
            "--body",
            "Updated PR description",
        ]
    );

    let combine_wt = work.join(".wt/combine-req-open-pr");
    std::fs::write(combine_wt.join("two.txt"), "two\n").unwrap();
    run_git(&combine_wt, &["add", "two.txt"]);
    run_git(
        &combine_wt,
        &["commit", "--no-gpg-sign", "-m", "feat: second change"],
    );
    let second_commit = run_git(&combine_wt, &["rev-parse", "HEAD"]);
    assert_ne!(second_commit, first_commit);
    run_git(&work, &["branch", "-f", "wip/R1", &second_commit]);

    let combine_path = work.join(".wt/combined/req-open-pr.json");
    let mut combine_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&combine_path).unwrap()).unwrap();
    combine_json["commits"] = json!([first_commit, second_commit]);
    combine_json["runs"][0]["tip"] = json!(second_commit);
    std::fs::write(
        &combine_path,
        serde_json::to_string_pretty(&combine_json).unwrap() + "\n",
    )
    .unwrap();

    let pushed_and_edited_url = tool
        .publish(
            "req-open-pr",
            "feat(publish): include second run",
            "Now includes second run",
        )
        .expect("re-publishing after head change should push and update PR");
    assert_eq!(pushed_and_edited_url, pr_url);
    assert_eq!(
        publisher.push_count(),
        2,
        "changed branch head must be pushed before editing PR"
    );
    let updated_record = load_published_record(&work, "req-open-pr").unwrap();
    assert_eq!(
        updated_record.pushed_commit.as_deref(),
        Some(second_commit.as_str())
    );
    assert_eq!(updated_record.pull_request_url.as_deref(), Some(pr_url));
    let calls_after_second_edit = read_recorded_invocations(&log_file);
    assert_eq!(calls_after_second_edit.len(), 4);
    assert_eq!(
        calls_after_second_edit[3],
        vec![
            "pr",
            "edit",
            "520",
            "--title",
            "feat(publish): include second run",
            "--body",
            "Now includes second run",
        ]
    );

    std::fs::write(&edit_fail_flag, "1").unwrap();
    let closed_err = tool
        .publish("req-open-pr", "feat(publish): fail closed", "Closed body")
        .unwrap_err();
    assert!(
        closed_err.contains("updating the pull request failed")
            && closed_err.contains("closed or merged"),
        "expected actionable error when gh pr edit fails: {closed_err}"
    );
}

fn write_verified_run_with_worktree(
    root: &Path,
    run_id: &str,
    request: &str,
    surface_id: &str,
    base_sha: &str,
    file: &str,
) {
    let branch = format!("wip/{run_id}");
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let run_wt = wt_dir.join(run_id);
    run_git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            run_wt.to_str().expect("utf8 path"),
            base_sha,
        ],
    );
    std::fs::write(run_wt.join(file), format!("from {run_id}\n")).unwrap();
    run_git(&run_wt, &["add", file]);
    let subject = format!("feat: {run_id} change");
    run_git(&run_wt, &["commit", "--no-gpg-sign", "-m", &subject]);

    std::fs::write(
        wt_dir.join(format!("{run_id}.start.json")),
        serde_json::to_string_pretty(&json!({
            "id": run_id,
            "base": "main",
            "base_sha": base_sha,
            "started_at": 1700000000u64,
            "task": format!("task {run_id}"),
            "research": false,
            "request": request,
            "surface": surface_id,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.json")),
        serde_json::to_string_pretty(&json!({
            "id": run_id,
            "outcome": "verified",
            "branch": branch,
            "finished_at": 1700000010u64,
        }))
        .unwrap()
            + "\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.checks.json")),
        "{\"flags\":[],\"fallbacks\":[]}\n",
    )
    .unwrap();
}

fn make_sequential_stub_gh(
    dir: &Path,
    first_url: &str,
    second_url: &str,
    close_behavior: &str,
) -> (PathBuf, PathBuf) {
    let log_file = dir.join("gh-calls.log");
    let count_file = dir.join("gh-create-count");
    let fake_gh = dir.join("gh");
    let script = format!(
        "#!/bin/sh\n\
         printf '%s\\0' '---CALL---' >> '{log}'\n\
         for arg in \"$@\"; do\n\
           printf '%s\\0' \"$arg\" >> '{log}'\n\
         done\n\
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"create\" ]; then\n\
           if [ ! -f '{count}' ]; then\n\
             printf '1' > '{count}'\n\
             printf '%s\\n' '{first_url}'\n\
           else\n\
             printf '%s\\n' '{second_url}'\n\
           fi\n\
           exit 0\n\
         fi\n\
         if [ \"$1\" = \"pr\" ] && [ \"$2\" = \"close\" ]; then\n\
           {close_behavior}\n\
         fi\n\
         exit 0\n",
        log = log_file.display(),
        count = count_file.display(),
        first_url = first_url,
        second_url = second_url,
        close_behavior = close_behavior
    );
    write_executable(&fake_gh, &script);
    (fake_gh, log_file)
}

fn branch_exists(root: &Path, branch: &str) -> bool {
    Command::new("git")
        .args([
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ])
        .current_dir(root)
        .status()
        .map(|s| s.success())
        .unwrap_or(false)
}

#[test]
fn publish_with_supersedes_archives_old_request_and_cleans_worktrees_and_branches() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work, base_sha) = setup_publish_surface_repo();
    let pr_a_url = "https://github.com/example/repo/pull/10";
    let pr_b_url = "https://github.com/example/repo/pull/11";
    let (fake_gh, log_file) = make_sequential_stub_gh(bin_tmp.path(), pr_a_url, pr_b_url, "exit 0");

    write_verified_run_with_worktree(&work, "RA1", "req-a", "surf-a", &base_sha, "a.txt");

    let publisher = StubGhPublisher::new(fake_gh);
    let surface = make_publish_surface(&work, "surf-a", publisher.clone());
    assert!(maybe_combine(&surface, "req-a").unwrap());
    surface.requests.wait_for_idle("req-a");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let url_a = tool
        .publish("req-a", "feat: request A", "Initial attempt")
        .expect("Request A publish should succeed");
    assert_eq!(url_a, pr_a_url);
    assert!(work.join(".wt/combine-req-a").exists());
    assert!(branch_exists(&work, "blyte/req-a"));
    assert!(work.join(".wt/RA1").exists());
    assert!(branch_exists(&work, "wip/RA1"));

    let before_reqs = list_requests(&surface).expect("list_requests before supersede");
    let req_a_before = before_reqs
        .iter()
        .find(|r| r.request == "req-a")
        .expect("req-a must be listed");
    assert_eq!(req_a_before.state, "combined");
    assert_eq!(req_a_before.archived_at, None);

    write_verified_run_with_worktree(&work, "RB1", "req-b", "surf-a", &base_sha, "b.txt");
    assert!(maybe_combine(&surface, "req-b").unwrap());
    surface.requests.wait_for_idle("req-b");

    let url_b = tool
        .publish(
            "req-b",
            "feat: request B",
            "Reworked implementation.\n\nSupersedes #10\n",
        )
        .expect("Request B publish should succeed");
    assert_eq!(url_b, pr_b_url);

    let calls = read_recorded_invocations(&log_file);
    assert_eq!(calls.len(), 3);
    assert_eq!(
        calls[2],
        vec!["pr", "close", "10", "--comment", "Superseded by #11."]
    );

    let pub_a = load_published_record(&work, "req-a").expect("load req-a published record");
    assert!(
        pub_a.archived_at.is_some(),
        "superseded Request A must have archived_at set: {pub_a:?}"
    );
    assert_eq!(pub_a.pull_request_url.as_deref(), Some(pr_a_url));

    let pub_b = load_published_record(&work, "req-b").expect("load req-b published record");
    assert_eq!(pub_b.archived_at, None);
    assert_eq!(pub_b.pull_request_url.as_deref(), Some(pr_b_url));

    let after_reqs = list_requests(&surface).expect("list_requests after supersede");
    let active_req_ids: Vec<&str> = after_reqs
        .iter()
        .filter(|r| !matches!(r.state.as_str(), "archived" | "landed" | "done" | "redone"))
        .map(|r| r.request.as_str())
        .collect();
    assert_eq!(
        active_req_ids,
        vec!["req-b"],
        "Request A must no longer appear as active in list_requests: {after_reqs:?}"
    );
    let req_a_after = after_reqs
        .iter()
        .find(|r| r.request == "req-a")
        .expect("req-a archived entry");
    assert_eq!(req_a_after.state, "archived");
    assert!(req_a_after.archived_at.is_some());

    assert!(
        !work.join(".wt/combine-req-a").exists(),
        ".wt/combine-req-a must be removed"
    );
    assert!(
        !branch_exists(&work, "blyte/req-a"),
        "blyte/req-a branch must be deleted"
    );
    assert!(
        !work.join(".wt/RA1").exists(),
        "superseded constituent worktree .wt/RA1 must be removed"
    );
    assert!(
        !branch_exists(&work, "wip/RA1"),
        "superseded constituent branch wip/RA1 must be deleted"
    );

    assert!(
        work.join(".wt/combine-req-b").exists(),
        "current request combine worktree must remain intact"
    );
    assert!(branch_exists(&work, "blyte/req-b"));
    assert!(work.join(".wt/RB1").exists());
    assert!(branch_exists(&work, "wip/RB1"));
}

#[test]
fn publish_with_supersedes_archives_even_when_pr_already_closed_and_respects_locks_and_shared_runs()
{
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work, base_sha) = setup_publish_surface_repo();
    let pr_a_url = "https://github.com/example/repo/pull/10";
    let pr_b_url = "https://github.com/example/repo/pull/11";
    let (fake_gh, _log_file) = make_sequential_stub_gh(
        bin_tmp.path(),
        pr_a_url,
        pr_b_url,
        "printf 'Pull request #10 is already closed\\n' >&2; exit 1",
    );

    write_verified_run_with_worktree(
        &work,
        "RA_LOCKED",
        "req-a",
        "surf-a",
        &base_sha,
        "locked.txt",
    );
    write_verified_run_with_worktree(&work, "RA_CLEAN", "req-a", "surf-a", &base_sha, "clean.txt");
    write_verified_run_with_worktree(
        &work,
        "R_SHARED",
        "req-b",
        "surf-a",
        &base_sha,
        "shared.txt",
    );

    let publisher = StubGhPublisher::new(fake_gh);
    let surface = make_publish_surface(&work, "surf-a", publisher.clone());
    assert!(maybe_combine(&surface, "req-a").unwrap());
    surface.requests.wait_for_idle("req-a");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    assert_eq!(
        tool.publish("req-a", "feat: request A", "Old PR").unwrap(),
        pr_a_url
    );

    let req_a_combine_path = work.join(".wt/combined/req-a.json");
    let mut req_a_combine: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&req_a_combine_path).unwrap()).unwrap();
    let shared_tip = run_git(&work, &["rev-parse", "wip/R_SHARED"]);
    req_a_combine["runs"]
        .as_array_mut()
        .unwrap()
        .push(json!({ "id": "R_SHARED", "tip": shared_tip }));
    std::fs::write(
        &req_a_combine_path,
        serde_json::to_string_pretty(&req_a_combine).unwrap() + "\n",
    )
    .unwrap();

    run_git(
        &work,
        &[
            "worktree",
            "lock",
            work.join(".wt/combine-req-a").to_str().unwrap(),
        ],
    );
    run_git(
        &work,
        &[
            "worktree",
            "lock",
            work.join(".wt/RA_LOCKED").to_str().unwrap(),
        ],
    );

    assert!(maybe_combine(&surface, "req-b").unwrap());
    surface.requests.wait_for_idle("req-b");

    let url_b = tool
        .publish("req-b", "feat: request B", "Supersedes #10")
        .expect("publish must succeed even when gh pr close fails and old worktrees are locked");
    assert_eq!(url_b, pr_b_url);

    let pub_a = load_published_record(&work, "req-a").unwrap();
    assert!(
        pub_a.archived_at.is_some(),
        "Request A must still be archived even when PR #10 was already closed"
    );

    assert!(
        work.join(".wt/combine-req-a").exists(),
        "git-locked combine worktree must be kept"
    );
    assert!(
        branch_exists(&work, "blyte/req-a"),
        "branch of locked combine worktree must be kept"
    );
    assert!(
        work.join(".wt/RA_LOCKED").exists(),
        "git-locked constituent worktree must be kept"
    );
    assert!(
        branch_exists(&work, "wip/RA_LOCKED"),
        "branch of git-locked constituent worktree must be kept"
    );

    assert!(
        !work.join(".wt/RA_CLEAN").exists(),
        "unlocked constituent worktree .wt/RA_CLEAN must be removed"
    );
    assert!(
        !branch_exists(&work, "wip/RA_CLEAN"),
        "unlocked constituent branch wip/RA_CLEAN must be deleted"
    );

    assert!(
        work.join(".wt/R_SHARED").exists(),
        "constituent worktree belonging to current request must be kept"
    );
    assert!(
        branch_exists(&work, "wip/R_SHARED"),
        "constituent branch belonging to current request must be kept"
    );

    run_git(
        &work,
        &[
            "worktree",
            "unlock",
            work.join(".wt/combine-req-a").to_str().unwrap(),
        ],
    );
    run_git(
        &work,
        &[
            "worktree",
            "unlock",
            work.join(".wt/RA_LOCKED").to_str().unwrap(),
        ],
    );
}

#[test]
fn republish_after_recombine_with_new_shas_uses_force_with_lease_and_refuses_external_move() {
    let bin_tmp = tempfile::tempdir().unwrap();
    let (_repo_tmp, work, base_sha) = setup_publish_surface_repo();
    let pr_url = "https://github.com/example/repo/pull/612";
    let edit_behavior = format!("printf '%s\\n' '{pr_url}'; exit 0");
    let (fake_gh, _log_file) =
        make_stub_gh_with_edit(bin_tmp.path(), pr_url, "exit 0", &edit_behavior);

    write_verified_run(&work, "R1", "req-recomb", "surf-a", &base_sha);
    let publisher = StubGhPublisher::new(fake_gh);
    let surface = make_publish_surface(&work, "surf-a", publisher.clone());
    assert!(maybe_combine(&surface, "req-recomb").unwrap());
    surface.requests.wait_for_idle("req-recomb");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    assert_eq!(
        tool.publish("req-recomb", "feat(publish): first", "Body 1")
            .unwrap(),
        pr_url
    );
    let first_sha = run_git(&work, &["rev-parse", "blyte/req-recomb"]);

    run_git(&work, &["checkout", "wip/R1"]);
    std::fs::write(work.join("one.txt"), "rewritten\n").unwrap();
    run_git(&work, &["add", "one.txt"]);
    run_git(
        &work,
        &[
            "commit",
            "--amend",
            "--no-gpg-sign",
            "-m",
            "feat: amended change",
        ],
    );
    run_git(&work, &["checkout", "main"]);
    let amended_wip = run_git(&work, &["rev-parse", "wip/R1"]);
    assert_ne!(amended_wip, first_sha);

    assert!(maybe_combine(&surface, "req-recomb").unwrap());
    surface.requests.wait_for_idle("req-recomb");
    let second_sha = run_git(&work, &["rev-parse", "blyte/req-recomb"]);
    assert_ne!(second_sha, first_sha);

    assert_eq!(
        tool.publish("req-recomb", "feat(publish): second", "Body 2")
            .unwrap(),
        pr_url
    );
    assert_eq!(
        run_git(&work, &["rev-parse", "origin/blyte/req-recomb"]),
        second_sha
    );

    let external_clone = bin_tmp.path().join("external");
    let bare = work.parent().unwrap().join("origin.git");
    run_git(
        bin_tmp.path(),
        &[
            "clone",
            bare.to_str().unwrap(),
            external_clone.to_str().unwrap(),
        ],
    );
    run_git(
        &external_clone,
        &["config", "user.email", "ext@example.com"],
    );
    run_git(&external_clone, &["config", "user.name", "External"]);
    run_git(&external_clone, &["checkout", "blyte/req-recomb"]);
    std::fs::write(external_clone.join("ext.txt"), "external\n").unwrap();
    run_git(&external_clone, &["add", "ext.txt"]);
    run_git(
        &external_clone,
        &["commit", "--no-gpg-sign", "-m", "chore: external push"],
    );
    run_git(&external_clone, &["push", "origin", "blyte/req-recomb"]);
    let external_sha = run_git(&external_clone, &["rev-parse", "HEAD"]);

    run_git(&work, &["checkout", "wip/R1"]);
    std::fs::write(work.join("one.txt"), "rewritten again\n").unwrap();
    run_git(&work, &["add", "one.txt"]);
    run_git(
        &work,
        &[
            "commit",
            "--amend",
            "--no-gpg-sign",
            "-m",
            "feat: third change",
        ],
    );
    run_git(&work, &["checkout", "main"]);
    assert!(maybe_combine(&surface, "req-recomb").unwrap());
    surface.requests.wait_for_idle("req-recomb");

    let err = tool
        .publish("req-recomb", "feat(publish): third", "Body 3")
        .unwrap_err();
    assert!(
        err.contains("--force-with-lease"),
        "expected force-with-lease refusal on externally moved remote, got: {err}"
    );
    assert_eq!(
        run_git(&bare, &["rev-parse", "refs/heads/blyte/req-recomb"]),
        external_sha
    );
}
