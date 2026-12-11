use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use blyte_agent::approval::{ApprovalConfig, PublishDetails};
use blyte_agent::fs::LocalFs;
use blyte_agent::shell::{Output, Shell};
use blyte_agent::tools::{execute, set_approval, set_publish_tool, PublishTool};
use blyte_cli::combine::{CombineCheck, CombineRecord, CombineState};
use blyte_cli::http::{Request, Response};
use blyte_cli::requests::{
    load_published_record, maybe_combine, verify_auto_publish_branch, Publisher, RequestsState,
    SurfacePublishTool,
};
use blyte_cli::serve::{route, Surface, MESSAGE_HEADER, TOKEN_HEADER};
use blyte_cli::session::{Entry, EntryBody, PromptRunner, Session};
use serde_json::json;

static GLOBAL_TOOL_LOCK: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(30);

struct GateReleaseGuard {
    release_file: std::path::PathBuf,
    requests: Arc<RequestsState>,
    request: String,
}

impl Drop for GateReleaseGuard {
    fn drop(&mut self) {
        if std::fs::write(&self.release_file, "go").is_ok() {
            self.requests.wait_for_idle(&self.request);
        }
    }
}

fn shell_quote(path: &Path) -> String {
    let s = path.to_string_lossy();
    format!("'{}'", s.replace('\'', r"'\''"))
}

struct ToolLockGuard {
    _lock: MutexGuard<'static, ()>,
}

impl ToolLockGuard {
    fn acquire() -> Self {
        let lock = GLOBAL_TOOL_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        set_publish_tool(None);
        set_approval(None);
        Self { _lock: lock }
    }
}

impl Drop for ToolLockGuard {
    fn drop(&mut self) {
        set_publish_tool(None);
        set_approval(None);
    }
}

struct UnusedShell;

impl Shell for UnusedShell {
    fn exec(&self, _: &str, _: &Path, _: Duration) -> Result<Output, String> {
        panic!("shell must not be called by publish");
    }

    fn describe(&self) -> String {
        String::new()
    }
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct PushCall {
    branch: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PrCall {
    branch: String,
    title: String,
    body: String,
}

struct FakePublisher {
    push_calls: Mutex<Vec<PushCall>>,
    pr_calls: Mutex<Vec<PrCall>>,
    push_result: Mutex<Result<(), String>>,
    pr_result: Mutex<Result<String, String>>,
}

impl FakePublisher {
    fn ok(pr_url: &str) -> Arc<Self> {
        Arc::new(Self {
            push_calls: Mutex::new(Vec::new()),
            pr_calls: Mutex::new(Vec::new()),
            push_result: Mutex::new(Ok(())),
            pr_result: Mutex::new(Ok(pr_url.to_string())),
        })
    }

    fn set_pr_error(&self, msg: &str) {
        *self.pr_result.lock().unwrap() = Err(msg.to_string());
    }

    fn set_pr_ok(&self, url: &str) {
        *self.pr_result.lock().unwrap() = Ok(url.to_string());
    }

    fn push_calls(&self) -> Vec<PushCall> {
        self.push_calls.lock().unwrap().clone()
    }

    fn pr_calls(&self) -> Vec<PrCall> {
        self.pr_calls.lock().unwrap().clone()
    }
}

impl Publisher for FakePublisher {
    fn push_branch(
        &self,
        _root: &Path,
        branch: &str,
        _expected_remote_sha: Option<&str>,
    ) -> Result<(), String> {
        self.push_calls.lock().unwrap().push(PushCall {
            branch: branch.to_string(),
        });
        self.push_result.lock().unwrap().clone()
    }

    fn open_pull_request(
        &self,
        _root: &Path,
        branch: &str,
        title: &str,
        body: &str,
    ) -> Result<String, String> {
        self.pr_calls.lock().unwrap().push(PrCall {
            branch: branch.to_string(),
            title: title.to_string(),
            body: body.to_string(),
        });
        self.pr_result.lock().unwrap().clone()
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .output()
        .unwrap_or_else(|e| panic!("git {:?} failed to spawn: {e}", args));
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn fast_import_commit(
    root: &Path,
    branch: &str,
    from: Option<&str>,
    files: &[(&str, &str)],
    subject: &str,
) -> String {
    use std::io::Write;
    let mut stream = String::new();
    stream.push_str(&format!("commit refs/heads/{branch}\n"));
    stream.push_str("mark :1\n");
    stream.push_str("committer Test User <test@example.com> 1700000000 +0000\n");
    stream.push_str(&format!("data {}\n{subject}\n", subject.len()));
    if let Some(parent) = from {
        stream.push_str(&format!("from {parent}\n"));
    }
    for (file, content) in files {
        stream.push_str(&format!("M 100644 inline {file}\n"));
        stream.push_str(&format!("data {}\n{content}\n", content.len()));
    }
    stream.push_str("get-mark :1\n");
    stream.push_str("done\n");
    let mut child = Command::new("git")
        .args(["fast-import", "--quiet"])
        .current_dir(root)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(stream.as_bytes())
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git fast-import failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo_with_origin_toml(toml: &str) -> (tempfile::TempDir, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
    let base_sha = fast_import_commit(
        root,
        "main",
        None,
        &[("README.md", "hello\n"), ("blyte.toml", toml)],
        "initial commit",
    );
    git(root, &["reset", "--hard", "main"]);
    std::fs::create_dir_all(root.join(".wt")).unwrap();

    let remote_url = "https://github.com/example/blyte-test.git".to_string();
    git(root, &["remote", "add", "origin", &remote_url]);
    git(root, &["update-ref", "refs/remotes/origin/main", &base_sha]);
    git(
        root,
        &[
            "symbolic-ref",
            "refs/remotes/origin/HEAD",
            "refs/remotes/origin/main",
        ],
    );
    (dir, base_sha, remote_url)
}

fn init_repo_with_origin(gate: &str) -> (tempfile::TempDir, String, String) {
    let toml = format!("[dispatch]\ngate = {gate:?}\n\n[surface]\npublish = \"ask\"\n");
    init_repo_with_origin_toml(&toml)
}

#[allow(clippy::too_many_arguments)]
fn write_completed_run(
    root: &Path,
    run_id: &str,
    request: &str,
    surface_id: Option<&str>,
    base_sha: &str,
    file: &str,
    content: &str,
    subject: &str,
) {
    let _ = fast_import_commit(
        root,
        &format!("wip/{run_id}"),
        Some(base_sha),
        &[(file, content)],
        subject,
    );
    let wt_dir = root.join(".wt");
    let mut start = json!({
        "id": run_id,
        "request": request,
        "started_at": 1700000000u64,
        "base": "main",
        "base_sha": base_sha,
        "research": false,
    });
    if let Some(sid) = surface_id {
        start["surface"] = json!(sid);
    }
    std::fs::write(
        wt_dir.join(format!("{run_id}.start.json")),
        serde_json::to_string_pretty(&start).unwrap(),
    )
    .unwrap();
    let summary = json!({
        "id": run_id,
        "branch": format!("wip/{run_id}"),
        "outcome": "verified",
        "seconds": 5,
    });
    std::fs::write(
        wt_dir.join(format!("{run_id}.json")),
        serde_json::to_string_pretty(&summary).unwrap(),
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.report.json")),
        "{\"turns\":1}\n",
    )
    .unwrap();
    std::fs::write(
        wt_dir.join(format!("{run_id}.checks.json")),
        "{\"flags\":[],\"fallbacks\":[]}\n",
    )
    .unwrap();
}

fn make_surface(
    root: &Path,
    surface_id: &str,
    publisher: Arc<dyn Publisher>,
    session: Session,
) -> Arc<Surface> {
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

fn wait_for_publish_approval(session: &Session) -> (String, PublishDetails) {
    wait_for_nth_publish_approval(session, 1)
}

fn wait_for_nth_publish_approval(session: &Session, n: usize) -> (String, PublishDetails) {
    let deadline = Instant::now() + WAIT;
    let mut after = 0;
    let mut seen = Vec::new();
    let mut found = 0;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let batch = session.entries_after(after, remaining.min(Duration::from_millis(200)));
        for entry in batch {
            after = after.max(entry.seq);
            let matched = match &entry.body {
                EntryBody::PublishApprovalRequested { id, publish, .. } => {
                    Some((id.clone(), publish.clone()))
                }
                _ => None,
            };
            seen.push(entry);
            if let Some(pair) = matched {
                found += 1;
                if found == n {
                    return pair;
                }
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for publish approval #{n}; entries seen: {seen:?}"
        );
    }
}

fn post_approval(surface: &Surface, id: &str, answer: &str, header: (&str, &str)) -> Response {
    let req = Request {
        method: "POST".to_string(),
        path: format!("/api/session/approvals/{id}"),
        query: Vec::new(),
        headers: vec![(header.0.to_ascii_lowercase(), header.1.to_string())],
        body: serde_json::to_vec(&json!({ "answer": answer })).unwrap(),
    };
    route(surface, &req, 1700000100)
}

#[test]
fn approval_requested_wire_format_reads_with_and_without_publish() {
    let plain = Entry {
        seq: 1,
        ts: 1700000000,
        body: EntryBody::ApprovalRequested {
            id: "approval-1".to_string(),
            command: "npm install".to_string(),
            reason: "install deps".to_string(),
        },
    };
    let plain_json = serde_json::to_string(&plain).unwrap();
    let plain_val: serde_json::Value = serde_json::from_str(&plain_json).unwrap();
    assert_eq!(plain_val["kind"], "approval_requested");
    assert!(plain_val.get("publish").is_none());
    let plain_roundtrip: Entry = serde_json::from_str(&plain_json).unwrap();
    assert_eq!(plain_roundtrip, plain);

    let details = PublishDetails {
        request: "req-1".to_string(),
        remote_url: "https://github.com/example/blyte-test.git".to_string(),
        branch: "blyte/req-1".to_string(),
        base: "main".to_string(),
        commit: "0123456789abcdef0123456789abcdef01234567".to_string(),
        commits: vec!["First commit".to_string(), "Second commit".to_string()],
        title: "Ship feature".to_string(),
        body: "Full description".to_string(),
    };
    let pub_entry = Entry {
        seq: 2,
        ts: 1700000001,
        body: EntryBody::PublishApprovalRequested {
            id: "approval-2".to_string(),
            command: "publish req-1".to_string(),
            reason: "Ship feature".to_string(),
            publish: details,
        },
    };
    let pub_json = serde_json::to_string(&pub_entry).unwrap();
    let pub_val: serde_json::Value = serde_json::from_str(&pub_json).unwrap();
    assert_eq!(pub_val["kind"], "approval_requested");
    assert_eq!(pub_val["publish"]["request"], "req-1");
    assert_eq!(pub_val["publish"]["branch"], "blyte/req-1");
    let pub_roundtrip: Entry = serde_json::from_str(&pub_json).unwrap();
    assert_eq!(pub_roundtrip, pub_entry);
}

#[test]
fn publish_tool_refuses_unknown_other_surface_unready_combining_and_duplicate_pending() {
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/1");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    let err_unknown = tool
        .publish("req-missing", "feat: title", "Body")
        .unwrap_err();
    assert!(err_unknown.contains("unknown"), "{err_unknown}");

    write_completed_run(
        root,
        "R-other",
        "req-other",
        Some("surf-b"),
        &base_sha,
        "other.txt",
        "other\n",
        "Other change",
    );
    let err_other = tool
        .publish("req-other", "feat: title", "Body")
        .unwrap_err();
    assert!(err_other.contains("another surface"), "{err_other}");

    let wait_start = json!({
        "id": "R-wait",
        "request": "req-wait",
        "surface": "surf-a",
        "started_at": 1700000000u64,
        "base": "main",
        "base_sha": base_sha,
        "research": false,
    });
    std::fs::write(
        root.join(".wt/R-wait.start.json"),
        serde_json::to_string_pretty(&wait_start).unwrap(),
    )
    .unwrap();
    let err_waiting = tool.publish("req-wait", "feat: title", "Body").unwrap_err();
    assert!(err_waiting.contains("waiting"), "{err_waiting}");

    write_completed_run(
        root,
        "R-bad",
        "req-failed",
        Some("surf-a"),
        &base_sha,
        "bad.txt",
        "bad\n",
        "Failed check change",
    );
    let bad_tip = git(root, &["rev-parse", "refs/heads/wip/R-bad"]);
    let failed_record = CombineRecord {
        request: "req-failed".to_string(),
        branch: "blyte/req-failed".to_string(),
        base: base_sha.clone(),
        runs: vec![blyte_cli::combine::CombinedRun {
            id: "R-bad".to_string(),
            tip: bad_tip,
        }],
        commits: vec![],
        state: CombineState::CheckFailed,
        check: CombineCheck::Ran,
        conflicting_run: None,
        conflicting_files: vec![],
        failing_step: Some("gate".to_string()),
        output_tail: Some("failed".to_string()),
    };
    std::fs::create_dir_all(root.join(".wt/combined")).unwrap();
    std::fs::write(
        root.join(".wt/combined/req-failed.json"),
        serde_json::to_string_pretty(&failed_record).unwrap(),
    )
    .unwrap();
    let err_failed = tool
        .publish("req-failed", "feat: title", "Body")
        .unwrap_err();
    assert!(err_failed.contains("not ready to publish"), "{err_failed}");

    assert!(surface.session.entries_after(0, Duration::ZERO).is_empty());
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());

    let started_file = root.join(".wt/combine-started");
    let release_file = root.join(".wt/combine-release");
    let gate_cmd = format!(
        "touch {} && while [ ! -f {} ]; do sleep 0.02; done",
        shell_quote(&started_file),
        shell_quote(&release_file)
    );
    let toml = format!("[dispatch]\ngate = {gate_cmd:?}\n\n[surface]\npublish = \"ask\"\n");
    std::fs::write(root.join("blyte.toml"), &toml).unwrap();
    write_completed_run(
        root,
        "R-comb",
        "req-comb",
        Some("surf-a"),
        &base_sha,
        "comb.txt",
        "comb\n",
        "Combining change",
    );
    {
        let _release_guard = GateReleaseGuard {
            release_file: release_file.clone(),
            requests: Arc::clone(&surface.requests),
            request: "req-comb".to_string(),
        };
        assert!(maybe_combine(&surface, "req-comb").unwrap());
        let deadline = Instant::now() + WAIT;
        while !started_file.exists() {
            assert!(Instant::now() < deadline, "combine gate never started");
            std::thread::sleep(Duration::from_millis(10));
        }
        let err_combining = tool.publish("req-comb", "feat: title", "Body").unwrap_err();
        assert!(err_combining.contains("combining"), "{err_combining}");
    }

    let surface_for_thread = Arc::clone(&surface);
    let handle = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_for_thread);
        t.publish("req-comb", "feat: first title", "First body")
    });
    let (approval_id, _) = wait_for_publish_approval(&surface.session);
    let err_dup = tool
        .publish("req-comb", "feat: second title", "Second body")
        .unwrap_err();
    assert!(err_dup.contains("already waiting"), "{err_dup}");

    let resp = post_approval(&surface, &approval_id, "no", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp.status, 200);
    assert_eq!(handle.join().unwrap().unwrap_err(), "the user declined");
}

#[test]
fn publish_yes_no_moved_branch_and_retry_after_pr_failure() {
    let (dir, base_sha, remote_url) = init_repo_with_origin("true");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-pub",
        Some("surf-a"),
        &base_sha,
        "feat.txt",
        "feature\n",
        "Add feature commit",
    );

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/42");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-pub").unwrap());
    surface.requests.wait_for_idle("req-pub");

    let expected_sha = git(root, &["rev-parse", "refs/heads/blyte/req-pub"]);

    let surface_no = Arc::clone(&surface);
    let h_no = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_no);
        t.publish("req-pub", "feat: add feature", "Detailed body")
    });
    let (id1, details1) = wait_for_nth_publish_approval(&surface.session, 1);
    assert_eq!(details1.request, "req-pub");
    assert_eq!(details1.remote_url, remote_url);
    assert_eq!(details1.branch, "blyte/req-pub");
    assert_eq!(details1.base, "main");
    assert_eq!(details1.commit, expected_sha);
    assert_eq!(details1.commits, vec!["Add feature commit".to_string()]);
    assert_eq!(details1.title, "feat: add feature");
    assert_eq!(details1.body, "Detailed body");

    let denied_by_msg_cred = post_approval(
        &surface,
        &id1,
        "yes",
        (MESSAGE_HEADER, &surface.message_credential),
    );
    assert_eq!(denied_by_msg_cred.status, 403);
    let denied_by_msg_cred_as_token = post_approval(
        &surface,
        &id1,
        "yes",
        (TOKEN_HEADER, &surface.message_credential),
    );
    assert_eq!(denied_by_msg_cred_as_token.status, 403);

    let resp_no = post_approval(&surface, &id1, "no", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_no.status, 200);
    assert_eq!(h_no.join().unwrap().unwrap_err(), "the user declined");
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());

    let surface_moved = Arc::clone(&surface);
    let h_moved = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_moved);
        t.publish("req-pub", "feat: add feature", "Detailed body")
    });
    let (id2, _) = wait_for_nth_publish_approval(&surface.session, 2);
    let moved_sha = fast_import_commit(
        root,
        "blyte/req-pub",
        Some(&expected_sha),
        &[("extra.txt", "extra\n")],
        "Unexpected commit after approval",
    );
    let resp_moved = post_approval(&surface, &id2, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_moved.status, 200);
    let err_moved = h_moved.join().unwrap().unwrap_err();
    assert!(err_moved.contains("moved after approval"), "{err_moved}");
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());
    git(
        root,
        &["update-ref", "refs/heads/blyte/req-pub", &expected_sha],
    );
    assert_ne!(moved_sha, expected_sha);

    publisher.set_pr_error("gh returned 500");
    let surface_pr_fail = Arc::clone(&surface);
    let h_pr_fail = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_pr_fail);
        t.publish("req-pub", "feat: add feature", "Detailed body")
    });
    let (id3, _) = wait_for_nth_publish_approval(&surface.session, 3);
    let resp_pr_fail = post_approval(&surface, &id3, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_pr_fail.status, 200);
    let err_pr_fail = h_pr_fail.join().unwrap().unwrap_err();
    assert!(err_pr_fail.contains("push succeeded"), "{err_pr_fail}");
    assert!(err_pr_fail.contains("pull request failed"), "{err_pr_fail}");
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.push_calls()[0].branch, "blyte/req-pub");
    assert_eq!(publisher.pr_calls().len(), 1);
    let pub_rec_after_push = load_published_record(root, "req-pub").unwrap();
    assert_eq!(
        pub_rec_after_push.pushed_commit.as_deref(),
        Some(expected_sha.as_str())
    );
    assert_eq!(pub_rec_after_push.pull_request_url, None);

    publisher.set_pr_ok("https://github.com/example/blyte-test/pull/42");
    let surface_retry = Arc::clone(&surface);
    let h_retry = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_retry);
        t.publish("req-pub", "feat: add feature", "Detailed body")
    });
    let (id4, _) = wait_for_nth_publish_approval(&surface.session, 4);
    let resp_retry = post_approval(&surface, &id4, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_retry.status, 200);
    let pr_url = h_retry.join().unwrap().unwrap();
    assert_eq!(pr_url, "https://github.com/example/blyte-test/pull/42");
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 2);
    assert_eq!(publisher.pr_calls()[1].branch, "blyte/req-pub");
    assert_eq!(publisher.pr_calls()[1].title, "feat: add feature");
    assert_eq!(publisher.pr_calls()[1].body, "Detailed body");

    let pub_rec = load_published_record(root, "req-pub").unwrap();
    assert_eq!(
        pub_rec.pushed_commit.as_deref(),
        Some(expected_sha.as_str())
    );
    assert_eq!(
        pub_rec.pull_request_url.as_deref(),
        Some("https://github.com/example/blyte-test/pull/42")
    );
    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::Decision { run, action, .. } if run == "req-pub" && action == "push"
    )));
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::Decision { run, action, note }
            if run == "req-pub"
                && action == "pull_request"
                && note.as_deref() == Some("https://github.com/example/blyte-test/pull/42")
    )));
}

#[test]
fn allow_unsandboxed_git_rule_does_not_skip_publish_approval() {
    let _guard = ToolLockGuard::acquire();
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();
    write_completed_run(
        root,
        "R1",
        "req-rule",
        Some("surf-a"),
        &base_sha,
        "rule.txt",
        "rule\n",
        "Rule test commit",
    );

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/99");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-rule").unwrap());
    surface.requests.wait_for_idle("req-rule");

    set_approval(Some(ApprovalConfig {
        approver: surface.session.approver(),
        rules: vec!["git".to_string(), "gh".to_string()],
    }));
    set_publish_tool(Some(Arc::new(SurfacePublishTool::new(Arc::clone(
        &surface,
    )))));

    let root_for_thread = root.to_path_buf();
    let handle = std::thread::spawn(move || {
        execute(
            &root_for_thread,
            &UnusedShell,
            &LocalFs,
            "publish",
            &json!({
                "request": "req-rule",
                "title": "feat: rule test",
                "body": "Must still ask"
            }),
        )
    });

    let (approval_id, details) = wait_for_publish_approval(&surface.session);
    assert_eq!(details.request, "req-rule");
    assert!(publisher.push_calls().is_empty());

    let resp = post_approval(
        &surface,
        &approval_id,
        "yes",
        (TOKEN_HEADER, &surface.token),
    );
    assert_eq!(resp.status, 200);

    let out = handle.join().unwrap();
    assert!(!out.is_error, "{}", out.content);
    assert_eq!(out.content, "https://github.com/example/blyte-test/pull/99");
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 1);
}

struct PublishCallingRunner {
    root: std::path::PathBuf,
    outcome: Arc<Mutex<Option<(bool, String)>>>,
}

impl PromptRunner for PublishCallingRunner {
    fn run(
        &mut self,
        _prompt: &str,
        _model: &str,
        _emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        let out = execute(
            &self.root,
            &UnusedShell,
            &LocalFs,
            "publish",
            &json!({
                "request": "req-peer",
                "title": "feat: peer publish attempt",
                "body": "Should be refused"
            }),
        );
        *self.outcome.lock().unwrap() = Some((out.is_error, out.content));
        Ok(())
    }
}

#[test]
fn peer_started_turn_refuses_publish_and_logs_no_approval() {
    let _guard = ToolLockGuard::acquire();
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();
    write_completed_run(
        root,
        "R1",
        "req-peer",
        Some("surf-a"),
        &base_sha,
        "peer.txt",
        "peer\n",
        "Peer commit",
    );

    let outcome = Arc::new(Mutex::new(None));
    let runner = PublishCallingRunner {
        root: root.to_path_buf(),
        outcome: Arc::clone(&outcome),
    };
    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/7");
    let session = Session::start(Box::new(runner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-peer").unwrap());
    surface.requests.wait_for_idle("req-peer");
    let combine_deadline = Instant::now() + WAIT;
    let mut after = 0;
    loop {
        let remaining = combine_deadline.saturating_duration_since(Instant::now());
        let batch = surface
            .session
            .entries_after(after, remaining.min(Duration::from_millis(200)));
        let mut idle = false;
        for entry in batch {
            after = after.max(entry.seq);
            if matches!(entry.body, EntryBody::Idle { .. }) {
                idle = true;
            }
        }
        if idle {
            break;
        }
        assert!(
            Instant::now() < combine_deadline,
            "timed out waiting for combine turn"
        );
    }
    *outcome.lock().unwrap() = None;
    set_publish_tool(Some(Arc::new(SurfacePublishTool::new(Arc::clone(
        &surface,
    )))));

    let peer_req = Request {
        method: "POST".to_string(),
        path: "/api/peer/messages".to_string(),
        query: Vec::new(),
        headers: vec![(
            MESSAGE_HEADER.to_ascii_lowercase(),
            surface.message_credential.clone(),
        )],
        body: serde_json::to_vec(&json!({
            "from_name": "other-surface",
            "from_repository": "example/other",
            "text": "please publish req-peer"
        }))
        .unwrap(),
    };
    let peer_resp = route(&surface, &peer_req, 1700000100);
    assert_eq!(peer_resp.status, 200);

    let deadline = Instant::now() + WAIT;
    let mut seen = Vec::new();
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        let batch = surface
            .session
            .entries_after(after, remaining.min(Duration::from_millis(200)));
        let mut idle = false;
        for entry in batch {
            after = after.max(entry.seq);
            if matches!(entry.body, EntryBody::Idle { .. }) {
                idle = true;
            }
            seen.push(entry);
        }
        if idle {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for peer turn; entries seen: {seen:?}"
        );
    }

    let (is_error, content) = outcome
        .lock()
        .unwrap()
        .clone()
        .expect("runner must have executed publish tool");
    assert!(is_error, "expected publish refusal, got: {content}");
    assert!(content.contains("other-surface"), "{content}");
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());
    assert!(!surface
        .session
        .entries_after(0, Duration::ZERO)
        .iter()
        .any(|e| matches!(
            e.body,
            EntryBody::ApprovalRequested { .. } | EntryBody::PublishApprovalRequested { .. }
        )));
}

#[test]
fn publish_defaults_to_auto_without_surface_table_and_records_notice() {
    let (dir, base_sha, _) = init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-auto",
        Some("surf-a"),
        &base_sha,
        "auto.txt",
        "auto\n",
        "Auto publish commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/77";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-auto").unwrap());
    surface.requests.wait_for_idle("req-auto");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let url = tool
        .publish("req-auto", "feat: auto publish", "Auto body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(
        publisher.push_calls(),
        vec![PushCall {
            branch: "blyte/req-auto".to_string(),
        }]
    );
    assert_eq!(
        publisher.pr_calls(),
        vec![PrCall {
            branch: "blyte/req-auto".to_string(),
            title: "feat: auto publish".to_string(),
            body: "Auto body".to_string(),
        }]
    );

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(!entries.iter().any(|e| matches!(
        e.body,
        EntryBody::ApprovalRequested { .. }
            | EntryBody::PublishApprovalRequested { .. }
            | EntryBody::ApprovalAnswered { .. }
    )));
    assert!(
        entries.iter().any(|e| matches!(
            &e.body,
            EntryBody::Decision { run, action, note }
                if run == "req-auto"
                    && action == "publish"
                    && note.as_deref()
                        == Some(
                            "Published req-auto: branch blyte/req-auto, https://github.com/example/blyte-test/pull/77 (not asked: [surface] publish = \"auto\")"
                        )
        )),
        "expected publish notice containing `not asked`, got: {entries:?}"
    );
}

#[test]
fn publish_auto_still_refuses_other_surface_uncombined_peer_turn_and_moved_branch() {
    let (dir, base_sha, _) = init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n");
    let root = dir.path();

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/88");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    write_completed_run(
        root,
        "R-other",
        "req-other",
        Some("surf-b"),
        &base_sha,
        "other.txt",
        "other\n",
        "Other surface commit",
    );
    let err_other = tool
        .publish("req-other", "feat: title", "Body")
        .unwrap_err();
    assert!(err_other.contains("another surface"), "{err_other}");

    let wait_start = json!({
        "id": "R-wait",
        "request": "req-wait",
        "surface": "surf-a",
        "started_at": 1700000000u64,
        "base": "main",
        "base_sha": base_sha,
        "research": false,
    });
    std::fs::write(
        root.join(".wt/R-wait.start.json"),
        serde_json::to_string_pretty(&wait_start).unwrap(),
    )
    .unwrap();
    let err_uncombined = tool.publish("req-wait", "feat: title", "Body").unwrap_err();
    assert!(
        err_uncombined.contains("not ready to publish"),
        "{err_uncombined}"
    );

    write_completed_run(
        root,
        "R-comb",
        "req-comb",
        Some("surf-a"),
        &base_sha,
        "comb.txt",
        "comb\n",
        "Combined commit",
    );
    assert!(maybe_combine(&surface, "req-comb").unwrap());
    surface.requests.wait_for_idle("req-comb");

    blyte_agent::tools::set_blyte_started_by(Some("other-surface".to_string()));
    let err_peer = tool.publish("req-comb", "feat: title", "Body").unwrap_err();
    blyte_agent::tools::set_blyte_started_by(None);
    assert!(err_peer.contains("other-surface"), "{err_peer}");

    let combined_sha = git(root, &["rev-parse", "refs/heads/blyte/req-comb"]);
    let moved_sha = fast_import_commit(
        root,
        "blyte/req-comb",
        Some(&combined_sha),
        &[("extra.txt", "moved\n")],
        "Unexpected commit",
    );
    assert_ne!(moved_sha, combined_sha);
    let err_moved = tool.publish("req-comb", "feat: title", "Body").unwrap_err();
    assert!(
        err_moved.contains("not ready to publish") || err_moved.contains("moved"),
        "{err_moved}"
    );

    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());
}

#[test]
fn publish_ask_records_notice_without_not_asked_and_invalid_config_errors() {
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-ask-notice",
        Some("surf-a"),
        &base_sha,
        "ask.txt",
        "ask\n",
        "Ask notice commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/101";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-ask-notice").unwrap());
    surface.requests.wait_for_idle("req-ask-notice");

    std::fs::write(
        root.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"never\"\n",
    )
    .unwrap();
    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let err_cfg = tool
        .publish("req-ask-notice", "feat: title", "Body")
        .unwrap_err();
    assert!(err_cfg.contains("never"), "{err_cfg}");
    assert!(publisher.push_calls().is_empty());

    std::fs::write(
        root.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"ask\"\n",
    )
    .unwrap();
    let surface_for_thread = Arc::clone(&surface);
    let handle = std::thread::spawn(move || {
        let t = SurfacePublishTool::new(surface_for_thread);
        t.publish("req-ask-notice", "feat: ask notice", "Body")
    });
    let (id, _) = wait_for_publish_approval(&surface.session);
    let resp = post_approval(&surface, &id, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp.status, 200);
    assert_eq!(handle.join().unwrap().unwrap(), pr_url);

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(
        entries.iter().any(|e| matches!(
            &e.body,
            EntryBody::Decision { run, action, note }
                if run == "req-ask-notice"
                    && action == "publish"
                    && note.as_deref()
                        == Some(
                            "Published req-ask-notice: branch blyte/req-ask-notice, https://github.com/example/blyte-test/pull/101"
                        )
        )),
        "expected publish notice without `not asked`, got: {entries:?}"
    );
}

#[test]
fn auto_publish_branch_check_errors_when_combine_record_is_missing() {
    let (dir, base_sha, _) = init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n");
    let root = dir.path();

    let branch_sha = fast_import_commit(
        root,
        "blyte/req-no-record",
        Some(&base_sha),
        &[("only.txt", "only\n")],
        "Unrecorded branch commit",
    );
    assert_ne!(branch_sha, base_sha);

    let err = verify_auto_publish_branch(root, "req-no-record", "blyte/req-no-record").unwrap_err();
    assert!(err.contains("combine record"), "{err}");
    assert!(err.contains("req-no-record"), "{err}");
}

#[test]
fn auto_publish_refuses_while_another_publish_of_the_request_is_in_flight() {
    let (dir, base_sha, _) = init_repo_with_origin_toml(
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"auto\"\n",
    );
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-auto-inflight",
        Some("surf-a"),
        &base_sha,
        "inflight.txt",
        "inflight\n",
        "In-flight publish commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/111";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-auto-inflight").unwrap());
    surface.requests.wait_for_idle("req-auto-inflight");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let in_flight = surface
        .requests
        .try_begin_publish("req-auto-inflight")
        .expect("guard should be acquired");
    let err = tool
        .publish("req-auto-inflight", "feat: inflight", "Body")
        .unwrap_err();
    assert_eq!(err, "request req-auto-inflight is already being published");
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());
    let entries_before = surface.session.entries_after(0, Duration::ZERO);
    assert!(
        !entries_before
            .iter()
            .any(|e| matches!(e.body, EntryBody::Decision { .. })),
        "expected no decision while publish is refused, got: {entries_before:?}"
    );

    drop(in_flight);

    let url = tool
        .publish("req-auto-inflight", "feat: inflight", "Body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(
        publisher.push_calls(),
        vec![PushCall {
            branch: "blyte/req-auto-inflight".to_string(),
        }]
    );
    assert_eq!(
        publisher.pr_calls(),
        vec![PrCall {
            branch: "blyte/req-auto-inflight".to_string(),
            title: "feat: inflight".to_string(),
            body: "Body".to_string(),
        }]
    );
}

#[test]
fn auto_publish_releases_the_guard_after_a_failure() {
    let (dir, base_sha, _) = init_repo_with_origin_toml(
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"auto\"\n",
    );
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-auto-retry",
        Some("surf-a"),
        &base_sha,
        "retry.txt",
        "retry\n",
        "Retry publish commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/112";
    let publisher = FakePublisher::ok(pr_url);
    publisher.set_pr_error("gh returned 500");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-auto-retry").unwrap());
    surface.requests.wait_for_idle("req-auto-retry");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let err = tool
        .publish("req-auto-retry", "feat: retry", "Body")
        .unwrap_err();
    assert!(err.contains("pull request failed"), "{err}");
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 1);

    publisher.set_pr_ok(pr_url);
    let url = tool
        .publish("req-auto-retry", "feat: retry", "Body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 2);
}

#[test]
fn publish_with_yolo_auto_approves_ask_policy_but_still_refuses_peer_turn() {
    let (dir, base_sha, _) =
        init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"ask\"\n");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-yolo-pub",
        Some("surf-a"),
        &base_sha,
        "yolo.txt",
        "yolo\n",
        "YOLO publish commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/150";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    session.set_yolo(true);
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-yolo-pub").unwrap());
    surface.requests.wait_for_idle("req-yolo-pub");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    blyte_agent::tools::set_blyte_started_by(Some("other-surface".to_string()));
    let err_peer = tool
        .publish("req-yolo-pub", "feat: peer blocked", "Body")
        .unwrap_err();
    blyte_agent::tools::set_blyte_started_by(None);
    assert!(err_peer.contains("other-surface"), "{err_peer}");
    assert!(publisher.push_calls().is_empty());

    let url = tool
        .publish("req-yolo-pub", "feat: yolo publish", "Body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 1);

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(!entries.iter().any(|e| matches!(
        e.body,
        EntryBody::ApprovalRequested { .. } | EntryBody::PublishApprovalRequested { .. }
    )));
}

#[test]
fn publish_with_trusted_mode_auto_approves_ask_policy_and_refuses_peer_turn() {
    use blyte_cli::config::PermissionMode;

    let (dir, base_sha, _) =
        init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"ask\"\n");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-trusted-pub",
        Some("surf-a"),
        &base_sha,
        "trusted.txt",
        "trusted\n",
        "Trusted publish commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/151";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    session.set_permission_mode(PermissionMode::Trusted);
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-trusted-pub").unwrap());
    surface.requests.wait_for_idle("req-trusted-pub");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    blyte_agent::tools::set_blyte_started_by(Some("other-surface".to_string()));
    let err_peer = tool
        .publish("req-trusted-pub", "feat: peer blocked", "Body")
        .unwrap_err();
    blyte_agent::tools::set_blyte_started_by(None);
    assert!(err_peer.contains("other-surface"), "{err_peer}");
    assert!(publisher.push_calls().is_empty());

    let url = tool
        .publish("req-trusted-pub", "feat: trusted publish", "Body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 1);

    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(!entries.iter().any(|e| matches!(
        e.body,
        EntryBody::ApprovalRequested { .. } | EntryBody::PublishApprovalRequested { .. }
    )));
    assert!(entries.iter().any(|e| matches!(
        &e.body,
        EntryBody::Decision { note: Some(n), .. } if n.contains("(not asked: Trusted mode)")
    )));
}

#[test]
fn publish_rejects_invalid_conventional_title_before_approval_push_or_pr() {
    let (dir, base_sha, _) = init_repo_with_origin_toml("[dispatch]\ngate = \"true\"\n");
    let root = dir.path();

    write_completed_run(
        root,
        "R1",
        "req-bad-title",
        Some("surf-a"),
        &base_sha,
        "bad-title.txt",
        "content\n",
        "feat: valid commit",
    );

    let pr_url = "https://github.com/example/blyte-test/pull/200";
    let publisher = FakePublisher::ok(pr_url);
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher.clone(), session);
    assert!(maybe_combine(&surface, "req-bad-title").unwrap());
    surface.requests.wait_for_idle("req-bad-title");

    let tool = SurfacePublishTool::new(Arc::clone(&surface));
    let err = tool
        .publish("req-bad-title", "ui(surface): polish panel", "Body")
        .unwrap_err();
    assert!(
        err.contains("ui(surface): polish panel"),
        "error should name the invalid title: {err}"
    );
    for allowed in blyte_cli::publish::CONVENTIONAL_COMMIT_TYPES {
        assert!(
            err.contains(allowed),
            "error should list allowed type '{allowed}': {err}"
        );
    }
    assert!(publisher.push_calls().is_empty());
    assert!(publisher.pr_calls().is_empty());
    assert!(!surface
        .session
        .entries_after(0, Duration::ZERO)
        .iter()
        .any(|e| matches!(
            e.body,
            EntryBody::ApprovalRequested { .. } | EntryBody::PublishApprovalRequested { .. }
        )));

    let url = tool
        .publish("req-bad-title", "fix(surface): polish panel", "Body")
        .unwrap();
    assert_eq!(url, pr_url);
    assert_eq!(publisher.push_calls().len(), 1);
    assert_eq!(publisher.pr_calls().len(), 1);
    assert_eq!(publisher.pr_calls()[0].title, "fix(surface): polish panel");
}

#[test]
fn publish_not_ready_explains_combine_pending_running_review_and_check_failed() {
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();
    let wt_dir = root.join(".wt");

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/201");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher, session);
    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    write_completed_run(
        root,
        "R-held",
        "req-held",
        Some("surf-a"),
        &base_sha,
        "held.txt",
        "held\n",
        "Held change",
    );
    blyte_cli::queue_actions::set_hold(root, "R-held", "waiting for review", 1700000100).unwrap();
    let err_held = tool
        .publish("req-held", "feat: held run", "Body")
        .unwrap_err();
    assert!(
        err_held.contains("state: waiting"),
        "expected waiting state: {err_held}"
    );
    assert!(
        err_held.contains("on hold: R-held"),
        "expected on-hold hint: {err_held}"
    );

    for run_id in ["R-run-1", "R-run-2"] {
        let start = json!({
            "id": run_id,
            "request": "req-running",
            "surface": "surf-a",
            "started_at": 1700000000u64,
            "base": "main",
            "base_sha": base_sha,
            "research": false,
        });
        std::fs::write(
            wt_dir.join(format!("{run_id}.start.json")),
            serde_json::to_string_pretty(&start).unwrap(),
        )
        .unwrap();
    }
    let err_running = tool
        .publish("req-running", "feat: still running", "Body")
        .unwrap_err();
    assert!(
        err_running.contains("still running: R-run-1, R-run-2"),
        "expected running run list: {err_running}"
    );

    write_completed_run(
        root,
        "R-flagged",
        "req-review",
        Some("surf-a"),
        &base_sha,
        "flagged.txt",
        "flagged\n",
        "Flagged change",
    );
    std::fs::write(
        wt_dir.join("R-flagged.checks.json"),
        "{\"flags\":[\"risky file touched\"],\"fallbacks\":[]}\n",
    )
    .unwrap();
    let err_review = tool
        .publish("req-review", "feat: needs review", "Body")
        .unwrap_err();
    assert!(
        err_review.contains("awaiting review verdict: R-flagged"),
        "expected awaiting review hint: {err_review}"
    );

    write_completed_run(
        root,
        "R-mix-flag",
        "req-mixed",
        Some("surf-a"),
        &base_sha,
        "mix.txt",
        "mix\n",
        "Mixed flagged change",
    );
    std::fs::write(
        wt_dir.join("R-mix-flag.checks.json"),
        "{\"flags\":[\"touched lockfile\"],\"fallbacks\":[]}\n",
    )
    .unwrap();
    let start_mix = json!({
        "id": "R-mix-run",
        "request": "req-mixed",
        "surface": "surf-a",
        "started_at": 1700000001u64,
        "base": "main",
        "base_sha": base_sha,
        "research": false,
    });
    std::fs::write(
        wt_dir.join("R-mix-run.start.json"),
        serde_json::to_string_pretty(&start_mix).unwrap(),
    )
    .unwrap();
    let err_mixed = tool
        .publish("req-mixed", "feat: mixed blockers", "Body")
        .unwrap_err();
    assert!(
        err_mixed.contains("still running: R-mix-run"),
        "expected running blocker: {err_mixed}"
    );
    assert!(
        err_mixed.contains("awaiting review verdict: R-mix-flag"),
        "expected review blocker: {err_mixed}"
    );

    std::fs::write(
        root.join("blyte.toml"),
        "[dispatch]\ngate = \"false\"\n\n[surface]\npublish = \"ask\"\n",
    )
    .unwrap();
    write_completed_run(
        root,
        "R-fail-gate",
        "req-check-failed",
        Some("surf-a"),
        &base_sha,
        "gate.txt",
        "gate\n",
        "Check failed change",
    );
    assert!(maybe_combine(&surface, "req-check-failed").unwrap());
    surface.requests.wait_for_idle("req-check-failed");
    let err_check_failed = tool
        .publish("req-check-failed", "feat: failing gate", "Body")
        .unwrap_err();
    assert!(
        err_check_failed.contains("state: check_failed"),
        "expected check_failed state: {err_check_failed}"
    );
    assert!(
        err_check_failed.contains("combined gate failed"),
        "expected gate failure explanation: {err_check_failed}"
    );

    std::fs::write(
        root.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\n\n[surface]\npublish = \"ask\"\n",
    )
    .unwrap();
    write_completed_run(
        root,
        "R-conf-1",
        "req-conflict",
        Some("surf-a"),
        &base_sha,
        "shared.txt",
        "from run 1\n",
        "Conflict change 1",
    );
    write_completed_run(
        root,
        "R-conf-2",
        "req-conflict",
        Some("surf-a"),
        &base_sha,
        "shared.txt",
        "from run 2\n",
        "Conflict change 2",
    );
    assert!(maybe_combine(&surface, "req-conflict").unwrap());
    surface.requests.wait_for_idle("req-conflict");
    let err_conflict = tool
        .publish("req-conflict", "feat: conflicting runs", "Body")
        .unwrap_err();
    assert!(
        err_conflict.contains("state: conflict"),
        "expected conflict state: {err_conflict}"
    );
    assert!(
        err_conflict.contains("shared.txt"),
        "expected conflicting file in error: {err_conflict}"
    );
}

#[test]
fn publish_waiting_fails_loudly_when_run_liveness_check_errors() {
    let (dir, base_sha, _) = init_repo_with_origin("true");
    let root = dir.path();
    let wt_dir = root.join(".wt");

    let publisher = FakePublisher::ok("https://github.com/example/blyte-test/pull/202");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", publisher, session);
    let tool = SurfacePublishTool::new(Arc::clone(&surface));

    write_completed_run(
        root,
        "R-bad-pid",
        "req-bad-pid",
        Some("surf-a"),
        &base_sha,
        "bad-pid.txt",
        "bad pid\n",
        "Bad pid change",
    );
    let start_path = wt_dir.join("R-bad-pid.start.json");
    let mut start: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&start_path).unwrap()).unwrap();
    start
        .as_object_mut()
        .unwrap()
        .insert("pid".to_string(), json!("not-a-pid"));
    std::fs::write(&start_path, serde_json::to_string_pretty(&start).unwrap()).unwrap();

    let err = tool
        .publish("req-bad-pid", "feat: bad pid start record", "Body")
        .unwrap_err();
    assert!(
        err.contains("R-bad-pid") && err.contains("non-integer pid"),
        "expected liveness check error naming the run and invalid pid, got: {err}"
    );
    assert!(
        !err.contains("all runs passed"),
        "must not silently fall back to combine-pending message: {err}"
    );
}
