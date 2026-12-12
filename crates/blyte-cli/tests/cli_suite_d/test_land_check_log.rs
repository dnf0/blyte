use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use blyte_agent::approval::{Approval, Approver, LandDetails};
use blyte_cli::land::{
    land_request, land_worktree_path, run_land_check, CheckReport, Lander, PullRequestInfo,
};
use blyte_cli::requests::{write_published_record, PublishedRecord, Publisher, RequestsState};
use blyte_cli::serve::{OpenCodes, Surface};
use blyte_cli::session::{EntryBody, MessageSource, PromptRunner, Session};
use serde_json::json;

fn git(dir: &Path, args: &[&str]) -> String {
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

fn setup_repo(toml: Option<&str>) -> (tempfile::TempDir, PathBuf, String) {
    let tmp = tempfile::tempdir().unwrap();
    let work = tmp.path().canonicalize().unwrap().join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-b", "main"]);
    git(&work, &["config", "user.email", "test@example.com"]);
    git(&work, &["config", "user.name", "Test User"]);
    std::fs::write(work.join("README.md"), "hello\n").unwrap();
    if let Some(content) = toml {
        std::fs::write(work.join("blyte.toml"), content).unwrap();
    }
    git(&work, &["add", "."]);
    git(&work, &["commit", "--no-gpg-sign", "-m", "initial commit"]);
    let commit = git(&work, &["rev-parse", "HEAD"]);
    (tmp, work, commit)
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

struct UnusedPublisher;

impl Publisher for UnusedPublisher {
    fn push_branch(
        &self,
        _root: &Path,
        _branch: &str,
        _expected_remote_sha: Option<&str>,
    ) -> Result<(), String> {
        panic!("publisher must not be called by land");
    }

    fn open_pull_request(
        &self,
        _root: &Path,
        _branch: &str,
        _title: &str,
        _body: &str,
    ) -> Result<String, String> {
        panic!("publisher must not be called by land");
    }
}

struct UnusedApprover;

impl Approver for UnusedApprover {
    fn ask(&self, _command: &str, _reason: &str) -> Approval {
        panic!("approver must not be called when check fails");
    }

    fn ask_land(&self, _details: &LandDetails) -> Approval {
        panic!("approver must not be called when check fails");
    }
}

struct CheckOnlyLander {
    pr: PullRequestInfo,
}

impl Lander for CheckOnlyLander {
    fn view(&self, _root: &Path, _url: &str) -> Result<PullRequestInfo, String> {
        Ok(self.pr.clone())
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

    fn merge(&self, _root: &Path, _url: &str, _commit: &str) -> Result<(), String> {
        panic!("merge must not be called when check fails");
    }

    fn update(&self, _root: &Path, _base: &str) -> Result<String, String> {
        panic!("update must not be called when check fails");
    }
}

#[test]
fn failed_check_log_holds_the_whole_output() {
    let (_tmp, work, commit) = setup_repo(None);
    let cmd = "python3 -c 'import sys; sys.stdout.write(\"FIRST-LINE-MARKER\\n\" + \"a\" * 9000 + \"\\nTAIL-MARKER\\n\"); sys.stderr.write(\"STDERR-MARKER\\n\"); sys.exit(1)'";
    let report = run_land_check(&work, cmd, 42, &commit).unwrap();

    assert!(!report.passed);
    assert_eq!(report.exit_code, Some(1));
    assert!(
        !report.output_tail.contains("FIRST-LINE-MARKER"),
        "expected FIRST-LINE-MARKER to be truncated from tail"
    );
    assert!(
        report.output_tail.contains("TAIL-MARKER"),
        "expected TAIL-MARKER in tail, got: {}",
        report.output_tail
    );
    assert!(
        report
            .output_log
            .ends_with(Path::new(".wt").join("land-42.check.log")),
        "unexpected log path: {}",
        report.output_log.display()
    );
    assert_eq!(report.output_log, work.join(".wt/land-42.check.log"));

    let full = std::fs::read_to_string(&report.output_log).unwrap();
    assert!(
        full.contains("FIRST-LINE-MARKER\n"),
        "expected FIRST-LINE-MARKER in full log"
    );
    assert!(
        full.contains("TAIL-MARKER\n"),
        "expected TAIL-MARKER in full log"
    );
    assert!(
        full.contains("STDERR-MARKER\n"),
        "expected STDERR-MARKER in full log"
    );
    assert!(
        full.len() > 8000,
        "expected full log > 8000 bytes, got {}",
        full.len()
    );
}

#[test]
fn passed_check_also_writes_the_log() {
    let (_tmp, work, commit) = setup_repo(None);
    let report =
        run_land_check(&work, "echo passed-out; echo passed-err >&2", 19, &commit).unwrap();

    assert!(report.passed);
    assert_eq!(report.exit_code, Some(0));
    assert_eq!(report.output_log, work.join(".wt/land-19.check.log"));

    let full = std::fs::read_to_string(&report.output_log).unwrap();
    assert_eq!(full, "passed-out\npassed-err\n");
}

#[test]
fn second_check_replaces_the_log() {
    let (_tmp, work, commit) = setup_repo(None);

    let first = run_land_check(
        &work,
        "echo FIRST-RUN-MARKER-WITH-EXTRA-TRAILING-TEXT",
        55,
        &commit,
    )
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(&first.output_log).unwrap(),
        "FIRST-RUN-MARKER-WITH-EXTRA-TRAILING-TEXT\n"
    );

    let second = run_land_check(&work, "echo SECOND-RUN-ONLY", 55, &commit).unwrap();
    assert_eq!(first.output_log, second.output_log);
    assert_eq!(
        std::fs::read_to_string(&second.output_log).unwrap(),
        "SECOND-RUN-ONLY\n"
    );
}

#[test]
fn failed_check_error_names_the_log() {
    let check_cmd = "python3 -c 'import sys; sys.stdout.write(\"FIRST-LINE-MARKER\\n\" + \"b\" * 9000 + \"\\nFINAL-TAIL-LINE\\n\"); sys.exit(2)'";
    let toml = format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {check_cmd:?}\n");
    let (_tmp, work, commit) = setup_repo(Some(&toml));

    let wt_dir = work.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let start = json!({
        "id": "R-req-log",
        "request": "req-log",
        "started_at": 1700000000u64,
        "base": "main",
        "base_sha": commit,
        "research": false,
        "surface": "surf-log",
    });
    std::fs::write(
        wt_dir.join("R-req-log.start.json"),
        serde_json::to_string_pretty(&start).unwrap(),
    )
    .unwrap();

    let pr_url = "https://github.com/example/blyte-test/pull/73";
    write_published_record(
        &work,
        "req-log",
        &PublishedRecord {
            pushed_commit: Some(commit.clone()),
            pull_request_url: Some(pr_url.to_string()),
            landed_head: None,
            archived_at: None,
        },
    )
    .unwrap();

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = Surface {
        surface_id: "surf-log".to_string(),
        surface_name: "main-surface".to_string(),
        root: work.clone(),
        repo: "example/blyte-test".to_string(),
        session,
        session_id: "sess-log".to_string(),
        started_at: 1700000000,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
        days: 7,
        token: "surface-secret-token".to_string(),
        message_credential: "peer-msg-credential".to_string(),
        open_codes: OpenCodes::new(),
        requests: Arc::new(RequestsState::new()),
        publisher: Arc::new(UnusedPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(&work)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    };

    let lander = CheckOnlyLander {
        pr: PullRequestInfo {
            number: 73,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: check log".to_string(),
            head_ref_name: "blyte/req-log".to_string(),
            head_ref_oid: commit,
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        },
    };

    let started = land_request(
        &surface,
        Arc::new(UnusedApprover),
        Arc::new(lander),
        "req-log",
    )
    .unwrap();
    assert!(
        started.contains("Started landing pull request #73"),
        "{started}"
    );
    surface
        .requests
        .wait_for_land_idle("req-log")
        .expect("wait for land idle");
    let entries = surface.session.entries_after(0, std::time::Duration::ZERO);
    let err = entries
        .iter()
        .find_map(|e| match &e.body {
            EntryBody::UserMessage {
                text,
                source: Some(MessageSource::Harness),
                event_kind,
                ..
            } if event_kind.as_deref() == Some("land_failed") => Some(text.clone()),
            _ => None,
        })
        .unwrap_or_else(|| panic!("expected land_failed harness event; entries: {entries:?}"));
    let expected_log = work.join(".wt/land-73.check.log");
    let expected_prefix = format!(
        "the landing check failed (exit 2): {check_cmd}\nfull output: {}\n",
        expected_log.display()
    );
    assert!(
        err.starts_with(&expected_prefix),
        "expected error to start with {expected_prefix:?}, got: {err:?}"
    );
    let tail = &err[expected_prefix.len()..];
    assert!(
        tail.contains("FINAL-TAIL-LINE"),
        "expected tail in error, got: {tail}"
    );
    assert!(
        !tail.contains("FIRST-LINE-MARKER"),
        "expected first line to be absent from error tail"
    );
    let full = std::fs::read_to_string(&expected_log).unwrap();
    assert!(full.contains("FIRST-LINE-MARKER\n"));
}

#[test]
fn write_failure_reports_error_and_removes_worktree() {
    let (_tmp, work, commit) = setup_repo(None);
    let log_path = work.join(".wt/land-99.check.log");
    std::fs::create_dir_all(&log_path).unwrap();
    let wt_path = land_worktree_path(&work, 99);

    let err = run_land_check(&work, "echo hi", 99, &commit).unwrap_err();
    let expected_prefix = format!(
        "could not write the land check output to {}: ",
        log_path.display()
    );
    assert!(
        err.starts_with(&expected_prefix),
        "expected error starting with {expected_prefix:?}, got: {err:?}"
    );
    assert!(
        !wt_path.exists(),
        "expected {} to be removed after write error",
        wt_path.display()
    );
}
