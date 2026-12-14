use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use blyte_agent::approval::{Approval, Approver, LandDetails};
use blyte_agent::tools::{set_blyte_started_by, set_land_tool, LandTool};
use blyte_cli::http::{Request, Response};
use blyte_cli::land::{land_request, CheckReport, Lander, PullRequestInfo, SurfaceLandTool};
use blyte_cli::requests::{
    list_requests, load_published_record, write_published_record, PublishedRecord, Publisher,
    RequestsState,
};
use blyte_cli::serve::{route, Surface, TOKEN_HEADER};
use blyte_cli::session::{ApprovalAnswer, Entry, EntryBody, MessageSource, PromptRunner, Session};
use blyte_cli::surface_registry::SurfaceState;
use serde_json::json;

static GLOBAL_LAND_LOCK: Mutex<()> = Mutex::new(());

const WAIT: Duration = Duration::from_secs(30);
const PR_URL: &str = "https://github.com/example/blyte-test/pull/42";
const COMMIT_SHA: &str = "0123456789abcdef0123456789abcdef01234567";
const LAND_CHECK_CMD: &str = "scripts/land.sh --check {pr}";

struct ToolLockGuard {
    _lock: MutexGuard<'static, ()>,
    _xdg_dir: tempfile::TempDir,
    prev_xdg: Option<std::ffi::OsString>,
    prev_config: Option<std::ffi::OsString>,
}

impl ToolLockGuard {
    fn acquire() -> Self {
        let lock = GLOBAL_LAND_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let xdg_dir = tempfile::tempdir().unwrap();
        let prev_xdg = std::env::var_os("XDG_CONFIG_HOME");
        let prev_config = std::env::var_os("BLYTE_CONFIG");
        std::env::set_var("XDG_CONFIG_HOME", xdg_dir.path());
        std::env::remove_var("BLYTE_CONFIG");
        set_land_tool(None);
        set_blyte_started_by(None);
        Self {
            _lock: lock,
            _xdg_dir: xdg_dir,
            prev_xdg,
            prev_config,
        }
    }
}

impl Drop for ToolLockGuard {
    fn drop(&mut self) {
        set_land_tool(None);
        set_blyte_started_by(None);
        match &self.prev_xdg {
            Some(v) => std::env::set_var("XDG_CONFIG_HOME", v),
            None => std::env::remove_var("XDG_CONFIG_HOME"),
        }
        match &self.prev_config {
            Some(v) => std::env::set_var("BLYTE_CONFIG", v),
            None => std::env::remove_var("BLYTE_CONFIG"),
        }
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

#[derive(Clone, Debug, PartialEq, Eq)]
enum LandCall {
    View {
        url: String,
    },
    Check {
        command: String,
        number: u64,
        commit: String,
    },
    Merge {
        url: String,
        commit: String,
    },
    Update {
        base: String,
    },
}

struct FakeLander {
    calls: Mutex<Vec<LandCall>>,
    view_result: Mutex<Result<PullRequestInfo, String>>,
    check_result: Mutex<Result<CheckReport, String>>,
    merge_result: Mutex<Result<(), String>>,
    update_result: Mutex<Result<String, String>>,
}

impl FakeLander {
    fn ready() -> Arc<Self> {
        Arc::new(Self {
            calls: Mutex::new(Vec::new()),
            view_result: Mutex::new(Ok(PullRequestInfo {
                number: 42,
                state: "OPEN".to_string(),
                is_draft: false,
                title: "feat: land me".to_string(),
                head_ref_name: "blyte/req-land".to_string(),
                head_ref_oid: COMMIT_SHA.to_string(),
                base_ref_name: "main".to_string(),
                mergeable: "MERGEABLE".to_string(),
            })),
            check_result: Mutex::new(Ok(CheckReport {
                passed: true,
                exit_code: Some(0),
                output_tail: "all checks green".to_string(),
                output_log: PathBuf::from(".wt/land-42.check.log"),
            })),
            merge_result: Mutex::new(Ok(())),
            update_result: Mutex::new(Ok("Updated main to deadbeef".to_string())),
        })
    }

    fn calls(&self) -> Vec<LandCall> {
        self.calls.lock().unwrap().clone()
    }

    fn set_view(&self, result: Result<PullRequestInfo, String>) {
        *self.view_result.lock().unwrap() = result;
    }

    fn set_check(&self, result: Result<CheckReport, String>) {
        *self.check_result.lock().unwrap() = result;
    }

    fn set_merge(&self, result: Result<(), String>) {
        *self.merge_result.lock().unwrap() = result;
    }

    fn set_update(&self, result: Result<String, String>) {
        *self.update_result.lock().unwrap() = result;
    }
}

impl Lander for FakeLander {
    fn view(&self, _root: &Path, url: &str) -> Result<PullRequestInfo, String> {
        self.calls.lock().unwrap().push(LandCall::View {
            url: url.to_string(),
        });
        self.view_result.lock().unwrap().clone()
    }

    fn check(
        &self,
        _root: &Path,
        command: &str,
        number: u64,
        commit: &str,
    ) -> Result<CheckReport, String> {
        self.calls.lock().unwrap().push(LandCall::Check {
            command: command.to_string(),
            number,
            commit: commit.to_string(),
        });
        self.check_result.lock().unwrap().clone()
    }

    fn merge(&self, _root: &Path, url: &str, commit: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(LandCall::Merge {
            url: url.to_string(),
            commit: commit.to_string(),
        });
        self.merge_result.lock().unwrap().clone()
    }

    fn update(&self, _root: &Path, base: &str) -> Result<String, String> {
        self.calls.lock().unwrap().push(LandCall::Update {
            base: base.to_string(),
        });
        self.update_result.lock().unwrap().clone()
    }
}

struct FakeApprover {
    answer: Mutex<Approval>,
    seen: Mutex<Vec<LandDetails>>,
}

impl FakeApprover {
    fn new(answer: Approval) -> Arc<Self> {
        Arc::new(Self {
            answer: Mutex::new(answer),
            seen: Mutex::new(Vec::new()),
        })
    }

    fn seen(&self) -> Vec<LandDetails> {
        self.seen.lock().unwrap().clone()
    }
}

impl Approver for FakeApprover {
    fn ask(&self, _command: &str, _reason: &str) -> Approval {
        panic!("generic ask must not be called by land");
    }

    fn ask_land(&self, details: &LandDetails) -> Approval {
        self.seen.lock().unwrap().push(details.clone());
        *self.answer.lock().unwrap()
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

fn init_repo_with_toml(toml: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    git(root, &["init", "-q", "-b", "main"]);
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
    std::fs::write(root.join("README.md"), "hello\n").unwrap();
    if let Some(content) = toml {
        std::fs::write(root.join("blyte.toml"), content).unwrap();
    }
    git(root, &["add", "."]);
    git(root, &["commit", "-q", "-m", "initial commit"]);
    std::fs::create_dir_all(root.join(".wt")).unwrap();
    dir
}

fn write_start_record(root: &Path, run_id: &str, request: &str, surface_id: Option<&str>) {
    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    let mut start = json!({
        "id": run_id,
        "request": request,
        "started_at": 1700000000u64,
        "base": "main",
        "base_sha": COMMIT_SHA,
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
}

fn seed_published_request(root: &Path, request: &str, surface_id: &str) {
    write_start_record(root, &format!("R-{request}"), request, Some(surface_id));
    let record = PublishedRecord {
        pushed_commit: Some(COMMIT_SHA.to_string()),
        pull_request_url: Some(PR_URL.to_string()),
        landed_head: None,
        archived_at: None,
    };
    write_published_record(root, request, &record).unwrap();
}

fn make_surface(root: &Path, surface_id: &str, session: Session) -> Arc<Surface> {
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
        publisher: Arc::new(UnusedPublisher),
        mcp: Arc::new(blyte_cli::mcp::McpManager::empty_in(root)),
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    })
}

fn wait_for_nth_land_approval(session: &Session, n: usize) -> (String, LandDetails) {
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
                EntryBody::LandApprovalRequested { id, land, .. } => {
                    Some((id.clone(), land.clone()))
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
            "timed out waiting for land approval #{n}; entries seen: {seen:?}"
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

fn harness_events(session: &Session) -> Vec<(Option<String>, String)> {
    session
        .entries_after(0, Duration::ZERO)
        .into_iter()
        .filter_map(|e| match e.body {
            EntryBody::UserMessage {
                text,
                source: Some(MessageSource::Harness),
                event_kind,
                ..
            } => Some((event_kind, text)),
            _ => None,
        })
        .collect()
}

fn error_entries(session: &Session) -> Vec<String> {
    session
        .entries_after(0, Duration::ZERO)
        .into_iter()
        .filter_map(|e| match e.body {
            EntryBody::Error { message } => Some(message),
            _ => None,
        })
        .collect()
}

#[test]
fn land_merges_after_check_and_approval() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);
    let tool = SurfaceLandTool::with_lander(Arc::clone(&surface), approver.clone(), lander.clone());

    let out = tool.land("req-land").unwrap();
    assert_eq!(
        out,
        format!(
            "Started landing pull request #42 ({PR_URL}) in the background (running: scripts/land.sh --check 42). You will be notified when it merges or fails."
        )
    );
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");

    let expected_notice = format!("Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}");

    assert_eq!(
        lander.calls(),
        vec![
            LandCall::View {
                url: PR_URL.to_string(),
            },
            LandCall::Check {
                command: LAND_CHECK_CMD.to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            },
            LandCall::Merge {
                url: PR_URL.to_string(),
                commit: COMMIT_SHA.to_string(),
            },
            LandCall::Update {
                base: "main".to_string(),
            },
        ]
    );

    let seen = approver.seen();
    assert_eq!(seen.len(), 1);
    assert_eq!(
        seen[0],
        LandDetails {
            request: "req-land".to_string(),
            pull_request_url: PR_URL.to_string(),
            number: 42,
            title: "feat: land me".to_string(),
            branch: "blyte/req-land".to_string(),
            base: "main".to_string(),
            commit: COMMIT_SHA.to_string(),
            check_command: "scripts/land.sh --check 42".to_string(),
        }
    );

    let published = load_published_record(root, "req-land").unwrap();
    assert_eq!(published.landed_head.as_deref(), Some(COMMIT_SHA));

    let entries = surface.session.entries_after(0, Duration::ZERO);
    let land_decisions: Vec<_> = entries
        .iter()
        .filter(|e| {
            matches!(
                &e.body,
                EntryBody::Decision { run, action, note }
                    if run == "req-land"
                        && action == "land"
                        && note.as_deref() == Some(expected_notice.as_str())
            )
        })
        .collect();
    assert_eq!(land_decisions.len(), 1, "entries: {entries:?}");

    let events = harness_events(&surface.session);
    assert_eq!(
        events,
        vec![(
            Some("land_ok".to_string()),
            format!("{expected_notice}\nUpdated main to deadbeef"),
        )]
    );
}

#[test]
fn land_refuses_explicitly_empty_land_check() {
    let _guard = ToolLockGuard::acquire();
    let expected = "no landing check is set: add land_check to [surface] in blyte.toml, the command that must pass before a merge ({pr} is replaced by the pull request number)";

    let dir_empty = init_repo_with_toml(Some("[surface]\nland_check = \"\"\n"));
    std::fs::create_dir_all(dir_empty.path().join("scripts")).unwrap();
    std::fs::write(dir_empty.path().join("scripts/land.sh"), "#!/bin/sh\n").unwrap();
    seed_published_request(dir_empty.path(), "req-land", "surf-a");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(dir_empty.path(), "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);
    let err = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap_err();
    assert_eq!(err, expected);
    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());

    let dir_whitespace = init_repo_with_toml(Some(
        "[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = \"   \"\n",
    ));
    seed_published_request(dir_whitespace.path(), "req-land", "surf-a");
    let session2 = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface2 = make_surface(dir_whitespace.path(), "surf-a", session2);
    let lander2 = FakeLander::ready();
    let approver2 = FakeApprover::new(Approval::Approved);
    let err2 = land_request(&surface2, approver2.clone(), lander2.clone(), "req-land").unwrap_err();
    assert_eq!(err2, expected);
    assert!(lander2.calls().is_empty());
    assert!(approver2.seen().is_empty());
}

#[test]
fn land_defaults_to_scripts_land_sh_when_unset() {
    let _guard = ToolLockGuard::acquire();

    for toml in [None, Some("[dispatch]\ngate = \"true\"\n")] {
        let dir = init_repo_with_toml(toml);
        let root = dir.path();
        std::fs::create_dir_all(root.join("scripts")).unwrap();
        std::fs::write(root.join("scripts/land.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        seed_published_request(root, "req-land", "surf-a");

        let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
        let surface = make_surface(root, "surf-a", session);
        let lander = FakeLander::ready();
        let approver = FakeApprover::new(Approval::Approved);

        land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
        surface
            .requests
            .wait_for_land_idle("req-land")
            .expect("wait for land idle");
        assert_eq!(
            lander.calls()[1],
            LandCall::Check {
                command: "scripts/land.sh --check {pr}".to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            }
        );
        assert_eq!(
            approver.seen()[0].check_command,
            "scripts/land.sh --check 42"
        );
    }
}

#[test]
fn land_defaults_to_gh_pr_checks_when_unset_without_land_script() {
    let _guard = ToolLockGuard::acquire();

    for (toml, make_dir) in [
        (None, false),
        (Some("[dispatch]\ngate = \"true\"\n"), false),
        (None, true),
    ] {
        let dir = init_repo_with_toml(toml);
        let root = dir.path();
        if make_dir {
            std::fs::create_dir_all(root.join("scripts/land.sh")).unwrap();
        }
        seed_published_request(root, "req-land", "surf-a");

        let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
        let surface = make_surface(root, "surf-a", session);
        let lander = FakeLander::ready();
        let approver = FakeApprover::new(Approval::Approved);

        land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
        surface
            .requests
            .wait_for_land_idle("req-land")
            .expect("wait for land idle");
        assert_eq!(
            lander.calls()[1],
            LandCall::Check {
                command: "gh pr checks {pr} --watch".to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            }
        );
        assert_eq!(approver.seen()[0].check_command, "gh pr checks 42 --watch");
    }
}

#[test]
fn land_uses_explicit_land_check_verbatim_over_default() {
    let _guard = ToolLockGuard::acquire();

    let dir = init_repo_with_toml(Some(
        "[surface]\nland_check = \"make custom-check PR={pr}\"\n",
    ));
    let root = dir.path();
    std::fs::create_dir_all(root.join("scripts")).unwrap();
    std::fs::write(root.join("scripts/land.sh"), "#!/bin/sh\nexit 0\n").unwrap();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    assert_eq!(
        lander.calls()[1],
        LandCall::Check {
            command: "make custom-check PR={pr}".to_string(),
            number: 42,
            commit: COMMIT_SHA.to_string(),
        }
    );
    assert_eq!(approver.seen()[0].check_command, "make custom-check PR=42");
}

#[test]
fn land_refuses_unpublished_and_already_landed() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();

    write_start_record(root, "R-unpub", "req-unpub", Some("surf-a"));
    write_start_record(root, "R-nopr", "req-nopr", Some("surf-a"));
    write_published_record(
        root,
        "req-nopr",
        &PublishedRecord {
            pushed_commit: Some(COMMIT_SHA.to_string()),
            pull_request_url: None,
            landed_head: None,
            archived_at: None,
        },
    )
    .unwrap();
    write_start_record(root, "R-done", "req-done", Some("surf-a"));
    write_published_record(
        root,
        "req-done",
        &PublishedRecord {
            pushed_commit: Some(COMMIT_SHA.to_string()),
            pull_request_url: Some(PR_URL.to_string()),
            landed_head: Some(COMMIT_SHA.to_string()),
            archived_at: None,
        },
    )
    .unwrap();

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    let err_unpub =
        land_request(&surface, approver.clone(), lander.clone(), "req-unpub").unwrap_err();
    assert_eq!(
        err_unpub,
        "request req-unpub has no pull request: publish it first"
    );

    let err_nopr =
        land_request(&surface, approver.clone(), lander.clone(), "req-nopr").unwrap_err();
    assert_eq!(
        err_nopr,
        "request req-nopr has no pull request: publish it first"
    );

    let err_done =
        land_request(&surface, approver.clone(), lander.clone(), "req-done").unwrap_err();
    assert_eq!(
        err_done,
        format!("request req-done is already landed ({PR_URL})")
    );

    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());
}

#[test]
fn land_refuses_unknown_and_other_surface_requests() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();

    seed_published_request(root, "req-other", "surf-b");
    write_start_record(root, "R-unowned", "req-unowned", None);
    write_start_record(root, "R-mixed-1", "req-mixed", Some("surf-a"));
    write_start_record(root, "R-mixed-2", "req-mixed", Some("surf-b"));

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    let err_unknown =
        land_request(&surface, approver.clone(), lander.clone(), "req-missing").unwrap_err();
    assert_eq!(err_unknown, "unknown request req-missing");

    let err_other =
        land_request(&surface, approver.clone(), lander.clone(), "req-other").unwrap_err();
    assert_eq!(err_other, "request req-other belongs to another surface");

    let err_unowned =
        land_request(&surface, approver.clone(), lander.clone(), "req-unowned").unwrap_err();
    assert_eq!(
        err_unowned,
        "request req-unowned was not started by this surface"
    );

    let err_mixed =
        land_request(&surface, approver.clone(), lander.clone(), "req-mixed").unwrap_err();
    assert_eq!(
        err_mixed,
        "request req-mixed has runs from more than one surface"
    );

    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());
}

#[test]
fn land_refuses_peer_turn() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    set_blyte_started_by(Some("peer-surface".to_string()));
    let err = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap_err();
    set_blyte_started_by(None);

    assert_eq!(
        err,
        "cannot land during a turn started by another surface (peer-surface)"
    );
    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());
}

#[test]
fn land_stops_at_a_failed_check_without_asking() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    lander.set_check(Ok(CheckReport {
        passed: false,
        exit_code: Some(3),
        output_tail: "ci check red on pr 42".to_string(),
        output_log: root.join(".wt/land-42.check.log"),
    }));
    let approver = FakeApprover::new(Approval::Approved);

    let started = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    assert!(
        started.contains("Started landing pull request #42"),
        "{started}"
    );
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");

    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1, "events: {events:?}");
    assert_eq!(events[0].0.as_deref(), Some("land_failed"));
    let err = &events[0].1;
    assert!(
        err.starts_with("the landing check failed (exit 3): scripts/land.sh --check 42\n"),
        "{err}"
    );
    assert!(err.contains("ci check red on pr 42"), "{err}");
    assert!(
        error_entries(&surface.session)
            .iter()
            .any(|m| m.contains("the landing check failed (exit 3)")),
        "expected error entry for check failure"
    );
    assert!(approver.seen().is_empty());
    assert_eq!(
        lander.calls(),
        vec![
            LandCall::View {
                url: PR_URL.to_string(),
            },
            LandCall::Check {
                command: LAND_CHECK_CMD.to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            },
        ]
    );
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );
}

#[test]
fn land_refuses_a_moved_head_closed_or_draft_pull_request() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let approver = FakeApprover::new(Approval::Approved);

    let base_info = PullRequestInfo {
        number: 42,
        state: "OPEN".to_string(),
        is_draft: false,
        title: "feat: land me".to_string(),
        head_ref_name: "blyte/req-land".to_string(),
        head_ref_oid: COMMIT_SHA.to_string(),
        base_ref_name: "main".to_string(),
        mergeable: "MERGEABLE".to_string(),
    };

    let lander_moved = FakeLander::ready();
    let mut moved = base_info.clone();
    moved.head_ref_oid = "ffffffffffffffffffffffffffffffffffffffff".to_string();
    lander_moved.set_view(Ok(moved));
    let err_moved =
        land_request(&surface, approver.clone(), lander_moved.clone(), "req-land").unwrap_err();
    assert!(
        err_moved.contains("is not the published commit"),
        "{err_moved}"
    );
    assert_eq!(
        lander_moved.calls(),
        vec![LandCall::View {
            url: PR_URL.to_string(),
        }]
    );

    let lander_closed = FakeLander::ready();
    let mut closed = base_info.clone();
    closed.state = "CLOSED".to_string();
    lander_closed.set_view(Ok(closed));
    let err_closed = land_request(
        &surface,
        approver.clone(),
        lander_closed.clone(),
        "req-land",
    )
    .unwrap_err();
    assert!(err_closed.contains("CLOSED"), "{err_closed}");
    assert_eq!(
        lander_closed.calls(),
        vec![LandCall::View {
            url: PR_URL.to_string(),
        }]
    );

    let lander_draft = FakeLander::ready();
    let mut draft = base_info;
    draft.is_draft = true;
    lander_draft.set_view(Ok(draft));
    let err_draft =
        land_request(&surface, approver.clone(), lander_draft.clone(), "req-land").unwrap_err();
    assert!(err_draft.contains("draft"), "{err_draft}");
    assert_eq!(
        lander_draft.calls(),
        vec![LandCall::View {
            url: PR_URL.to_string(),
        }]
    );

    assert!(approver.seen().is_empty());
}

#[test]
fn land_declined_and_unavailable_do_not_merge() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);

    let lander_denied = FakeLander::ready();
    let approver_denied = FakeApprover::new(Approval::Denied);
    land_request(
        &surface,
        approver_denied.clone(),
        lander_denied.clone(),
        "req-land",
    )
    .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events_after_deny = harness_events(&surface.session);
    assert_eq!(events_after_deny.len(), 1);
    assert_eq!(events_after_deny[0].0.as_deref(), Some("land_declined"));
    assert!(
        events_after_deny[0].1.contains("the user declined"),
        "{}",
        events_after_deny[0].1
    );
    assert_eq!(
        lander_denied.calls(),
        vec![
            LandCall::View {
                url: PR_URL.to_string(),
            },
            LandCall::Check {
                command: LAND_CHECK_CMD.to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            },
        ]
    );
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );

    let lander_unavail = FakeLander::ready();
    let approver_unavail = FakeApprover::new(Approval::Unavailable);
    land_request(
        &surface,
        approver_unavail.clone(),
        lander_unavail.clone(),
        "req-land",
    )
    .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events_after_unavail = harness_events(&surface.session);
    assert_eq!(events_after_unavail.len(), 2);
    assert_eq!(events_after_unavail[1].0.as_deref(), Some("land_failed"));
    assert!(
        events_after_unavail[1]
            .1
            .contains("merge approval is not available here"),
        "{}",
        events_after_unavail[1].1
    );
    assert_eq!(
        lander_unavail.calls(),
        vec![
            LandCall::View {
                url: PR_URL.to_string(),
            },
            LandCall::Check {
                command: LAND_CHECK_CMD.to_string(),
                number: 42,
                commit: COMMIT_SHA.to_string(),
            },
        ]
    );
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );
}

#[test]
fn land_reports_merge_failure_and_stays_unlanded() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    lander.set_merge(Err("gh pr merge failed: 502 Bad Gateway".to_string()));
    let approver = FakeApprover::new(Approval::Approved);

    land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0.as_deref(), Some("land_failed"));
    assert!(
        events[0].1.contains("gh pr merge failed: 502 Bad Gateway"),
        "{}",
        events[0].1
    );
    assert!(error_entries(&surface.session)
        .iter()
        .any(|m| m.contains("gh pr merge failed: 502 Bad Gateway")));
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );

    lander.set_merge(Ok(()));
    land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].0.as_deref(), Some("land_ok"));
    assert!(
        events[1].1.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
        )),
        "{}",
        events[1].1
    );
    assert_eq!(
        load_published_record(root, "req-land")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(COMMIT_SHA)
    );
}

#[test]
fn land_merge_succeeds_when_update_fails() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    lander.set_update(Err("local worktree has uncommitted changes".to_string()));
    let approver = FakeApprover::new(Approval::Approved);

    land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0.as_deref(), Some("land_ok"));
    let out = &events[0].1;
    let expected_notice = format!("Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}");
    assert!(out.starts_with(&format!("{expected_notice}\n")), "{out}");
    assert!(
        out.contains(&format!(
            "could not update {}: local worktree has uncommitted changes",
            root.display()
        )),
        "{out}"
    );
    assert_eq!(
        load_published_record(root, "req-land")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(COMMIT_SHA)
    );
}

#[test]
fn land_refuses_while_a_publish_or_land_is_in_flight() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    let in_flight = surface
        .requests
        .try_begin_publish("req-land")
        .expect("guard should be acquired");
    let err = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap_err();
    assert_eq!(err, "request req-land is already being published or landed");
    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());
    drop(in_flight);

    let land_guard = surface
        .requests
        .try_begin_land("req-land")
        .expect("land guard should be acquired");
    assert!(surface.requests.try_begin_publish("req-land").is_none());
    let err2 = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap_err();
    assert_eq!(
        err2,
        "request req-land is already being published or landed"
    );
    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());
    drop(land_guard);
}

#[test]
fn land_approval_wire_format_reads_with_and_without_land() {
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
    assert!(plain_val.get("land").is_none());
    assert!(plain_val.get("publish").is_none());
    let plain_roundtrip: Entry = serde_json::from_str(&plain_json).unwrap();
    assert_eq!(plain_roundtrip, plain);

    let legacy_line = r#"{"seq":3,"ts":1700000002,"kind":"approval_requested","id":"approval-old","command":"git status","reason":"check status"}"#;
    let legacy_parsed: Entry = serde_json::from_str(legacy_line).unwrap();
    assert_eq!(
        legacy_parsed,
        Entry {
            seq: 3,
            ts: 1700000002,
            body: EntryBody::ApprovalRequested {
                id: "approval-old".to_string(),
                command: "git status".to_string(),
                reason: "check status".to_string(),
            },
        }
    );

    let details = LandDetails {
        request: "req-land".to_string(),
        pull_request_url: PR_URL.to_string(),
        number: 42,
        title: "feat: land me".to_string(),
        branch: "blyte/req-land".to_string(),
        base: "main".to_string(),
        commit: COMMIT_SHA.to_string(),
        check_command: "scripts/land.sh --check 42".to_string(),
    };
    let land_entry = Entry {
        seq: 2,
        ts: 1700000001,
        body: EntryBody::LandApprovalRequested {
            id: "approval-2".to_string(),
            command: "land req-land".to_string(),
            reason: "feat: land me".to_string(),
            land: details,
        },
    };
    let land_json = serde_json::to_string(&land_entry).unwrap();
    let land_val: serde_json::Value = serde_json::from_str(&land_json).unwrap();
    assert_eq!(land_val["kind"], "approval_requested");
    assert!(land_val.get("publish").is_none());
    assert_eq!(land_val["land"]["request"], "req-land");
    assert_eq!(land_val["land"]["number"], 42);
    assert_eq!(
        land_val["land"]["check_command"],
        "scripts/land.sh --check 42"
    );
    let land_roundtrip: Entry = serde_json::from_str(&land_json).unwrap();
    assert_eq!(land_roundtrip, land_entry);
}

#[test]
fn land_approval_is_answered_through_the_approvals_endpoint() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let tool = SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        surface.session.approver(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    );

    let started1 = tool.land("req-land").unwrap();
    assert!(
        started1.contains("Started landing pull request #42"),
        "{started1}"
    );
    let (id1, details1) = wait_for_nth_land_approval(&surface.session, 1);
    assert_eq!(details1.request, "req-land");
    assert_eq!(details1.number, 42);
    assert_eq!(details1.check_command, "scripts/land.sh --check 42");
    let resp_no = post_approval(&surface, &id1, "no", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_no.status, 200);
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events1 = harness_events(&surface.session);
    assert_eq!(events1.len(), 1);
    assert_eq!(events1[0].0.as_deref(), Some("land_declined"));
    assert!(
        events1[0].1.contains("the user declined"),
        "{}",
        events1[0].1
    );
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );

    let started2 = tool.land("req-land").unwrap();
    assert!(
        started2.contains("Started landing pull request #42"),
        "{started2}"
    );
    let (id2, _) = wait_for_nth_land_approval(&surface.session, 2);
    let resp_yes = post_approval(&surface, &id2, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_yes.status, 200);
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events2 = harness_events(&surface.session);
    assert_eq!(events2.len(), 2);
    assert_eq!(events2[1].0.as_deref(), Some("land_ok"));
    assert!(
        events2[1].1.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
        )),
        "{}",
        events2[1].1
    );
    assert_eq!(
        load_published_record(root, "req-land")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(COMMIT_SHA)
    );
}

#[test]
fn land_immediately_cleans_combine_and_merged_constituent_worktrees() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();

    let run_wt = root.join(".wt/R1");
    git(
        root,
        &["worktree", "add", "-b", "wip/R1", run_wt.to_str().unwrap()],
    );
    std::fs::write(run_wt.join("feature.txt"), "hello\n").unwrap();
    git(&run_wt, &["add", "feature.txt"]);
    git(&run_wt, &["commit", "-qm", "feat: R1", "--no-gpg-sign"]);

    let combine_wt = root.join(".wt/combine-req-land");
    git(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "blyte/req-land",
            combine_wt.to_str().unwrap(),
            "wip/R1",
        ],
    );

    git(root, &["merge", "--ff-only", "wip/R1"]);

    write_start_record(root, "R1", "req-land", Some("surf-a"));
    seed_published_request(root, "req-land", "surf-a");
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    let started = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();
    assert!(
        started.contains("Started landing pull request #42"),
        "{started}"
    );
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1);
    assert!(
        events[0].1.contains("Merged pull request #42"),
        "{}",
        events[0].1
    );

    assert!(
        !combine_wt.exists(),
        ".wt/combine-req-land must be removed immediately on land"
    );
    assert!(
        !run_wt.exists(),
        "merged constituent worktree .wt/R1 must be removed immediately on land"
    );
    let combine_branch = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/blyte/req-land"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        !combine_branch.status.success(),
        "blyte/req-land branch must be deleted immediately on land"
    );
    let run_branch = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/wip/R1"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(
        !run_branch.status.success(),
        "merged wip/R1 branch must be deleted immediately on land"
    );
}

#[test]
fn dispatch_after_land_mints_fresh_request_id() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let counter = Arc::new(std::sync::atomic::AtomicU64::new(2));
    let counter_clone = Arc::clone(&counter);
    let minter: blyte_agent::tools::RequestIdMinter = Arc::new(move || {
        let n = counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        format!("req-land-{n}")
    });
    blyte_agent::tools::set_blyte_request_with_minter("req-land".to_string(), Arc::clone(&minter));

    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch_with_base(
            root,
            Some("blyte/req-land"),
        )
        .unwrap()
        .as_deref(),
        Some("req-land"),
        "before land, explicit --base blyte/<req> follow-up stays on the published request ID"
    );

    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch(root)
            .unwrap()
            .as_deref(),
        Some("req-land-2"),
        "before land, a new dispatch without --base blyte/<req> must not attach to a published request"
    );

    blyte_agent::tools::set_blyte_request_with_minter("req-land".to_string(), Arc::clone(&minter));
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);
    let _ = land_request(&surface, approver.clone(), lander.clone(), "req-land").unwrap();

    assert_eq!(
        blyte_agent::tools::blyte_request().as_deref(),
        Some("req-land-3"),
        "starting land must immediately rotate the active request ID"
    );

    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");

    blyte_agent::tools::set_blyte_request_with_minter("req-land".to_string(), Arc::clone(&minter));
    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch_with_base(
            root,
            Some("blyte/req-land"),
        )
        .unwrap()
        .as_deref(),
        Some("req-land-4"),
        "after land, even --base blyte/<req> must mint a fresh request ID"
    );
    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch(root)
            .unwrap()
            .as_deref(),
        Some("req-land-4"),
        "subsequent dispatches in the same turn reuse the newly minted request ID"
    );

    blyte_agent::tools::set_blyte_request(None);
}

#[test]
fn land_with_yolo_still_runs_and_aborts_on_failed_check_then_auto_approves_on_pass() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    session.set_yolo(true);
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    lander.set_check(Ok(CheckReport {
        passed: false,
        exit_code: Some(1),
        output_tail: "unit test failed".to_string(),
        output_log: root.join("land-check.log"),
    }));

    let tool = SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        surface.session.approver(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    );
    let started_fail = tool.land("req-land").unwrap();
    assert!(
        started_fail.contains("Started landing pull request #42"),
        "{started_fail}"
    );
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events_fail = harness_events(&surface.session);
    assert_eq!(events_fail.len(), 1);
    assert_eq!(events_fail[0].0.as_deref(), Some("land_failed"));
    assert!(
        events_fail[0].1.contains("landing check failed"),
        "expected landing check failure error even with yolo on, got: {}",
        events_fail[0].1
    );
    assert!(
        !lander
            .calls()
            .iter()
            .any(|c| matches!(c, LandCall::Merge { .. })),
        "merge must not run when landing check fails under yolo"
    );

    lander.set_check(Ok(CheckReport {
        passed: true,
        exit_code: Some(0),
        output_tail: "all checks green".to_string(),
        output_log: root.join("land-check.log"),
    }));
    let started_ok = tool.land("req-land").unwrap();
    assert!(
        started_ok.contains("Started landing pull request #42"),
        "{started_ok}"
    );
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land idle");
    let events_ok = harness_events(&surface.session);
    assert_eq!(events_ok.len(), 2);
    assert_eq!(events_ok[1].0.as_deref(), Some("land_ok"));
    assert!(
        events_ok[1].1.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
        )),
        "{}",
        events_ok[1].1
    );
    assert!(
        lander
            .calls()
            .iter()
            .any(|c| matches!(c, LandCall::Check { .. })),
        "landing check must have run before yolo auto-approved merge"
    );
    assert!(
        lander
            .calls()
            .iter()
            .any(|c| matches!(c, LandCall::Merge { .. })),
        "merge must proceed automatically after passing landing check under yolo"
    );
    let entries = surface.session.entries_after(0, Duration::ZERO);
    assert!(
        !entries
            .iter()
            .any(|e| matches!(e.body, EntryBody::LandApprovalRequested { .. })),
        "yolo land must not block on a LandApprovalRequested card"
    );

    seed_published_request(root, "req-tell", "surf-a");
    set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_err = tool.land("req-tell").unwrap_err();
    set_blyte_started_by(None);
    assert!(
        tell_err.contains("another surface"),
        "inter-surface tell turn must still refuse land even with yolo on, got: {tell_err}"
    );
}

#[test]
fn land_in_trusted_mode_still_prompts_for_approval_while_auto_approves_after_check() {
    use blyte_cli::config::PermissionMode;

    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-trusted", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    session.set_permission_mode(PermissionMode::Trusted);
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();

    let tool = Arc::new(SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        surface.session.approver(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    ));

    tool.land("req-trusted").unwrap();
    let (approval_id, _) = wait_for_nth_land_approval(&surface.session, 1);
    assert!(
        !lander
            .calls()
            .iter()
            .any(|c| matches!(c, LandCall::Merge { .. })),
        "Trusted mode must wait for explicit approval before merging"
    );
    surface
        .session
        .answer_approval(&approval_id, ApprovalAnswer::No)
        .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-trusted")
        .expect("wait for land idle");
    let events_no = harness_events(&surface.session);
    assert_eq!(events_no.len(), 1);
    assert_eq!(events_no[0].0.as_deref(), Some("land_declined"));
    assert!(events_no[0].1.contains("declined"), "{}", events_no[0].1);
    assert!(!lander
        .calls()
        .iter()
        .any(|c| matches!(c, LandCall::Merge { .. })));

    tool.land("req-trusted").unwrap();
    let (approval_id_2, _) = wait_for_nth_land_approval(&surface.session, 2);
    surface
        .session
        .answer_approval(&approval_id_2, ApprovalAnswer::Yes)
        .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-trusted")
        .expect("wait for land idle");
    let events_yes = harness_events(&surface.session);
    assert_eq!(events_yes.len(), 2);
    assert_eq!(events_yes[1].0.as_deref(), Some("land_ok"));
    assert!(
        events_yes[1].1.contains("Merged pull request #42"),
        "{}",
        events_yes[1].1
    );

    seed_published_request(root, "req-trusted-tell", "surf-a");
    set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_err = tool.land("req-trusted-tell").unwrap_err();
    set_blyte_started_by(None);
    assert!(tell_err.contains("another surface"), "{tell_err}");
}

struct BlockingCheckLander {
    entered_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    release_rx: Mutex<Option<std::sync::mpsc::Receiver<Result<CheckReport, String>>>>,
    calls: Mutex<Vec<LandCall>>,
}

impl BlockingCheckLander {
    fn new() -> (
        Arc<Self>,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::Sender<Result<CheckReport, String>>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let lander = Arc::new(Self {
            entered_tx: Mutex::new(Some(entered_tx)),
            release_rx: Mutex::new(Some(release_rx)),
            calls: Mutex::new(Vec::new()),
        });
        (lander, entered_rx, release_tx)
    }

    fn calls(&self) -> Vec<LandCall> {
        self.calls.lock().unwrap().clone()
    }
}

impl Lander for BlockingCheckLander {
    fn view(&self, _root: &Path, url: &str) -> Result<PullRequestInfo, String> {
        self.calls.lock().unwrap().push(LandCall::View {
            url: url.to_string(),
        });
        Ok(PullRequestInfo {
            number: 42,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: background land".to_string(),
            head_ref_name: "blyte/req-bg".to_string(),
            head_ref_oid: COMMIT_SHA.to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        })
    }

    fn check(
        &self,
        _root: &Path,
        command: &str,
        number: u64,
        commit: &str,
    ) -> Result<CheckReport, String> {
        self.calls.lock().unwrap().push(LandCall::Check {
            command: command.to_string(),
            number,
            commit: commit.to_string(),
        });
        if let Some(tx) = self.entered_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let rx = self
            .release_rx
            .lock()
            .unwrap()
            .take()
            .expect("release channel available");
        rx.recv().expect("test must release blocking check")
    }

    fn merge(&self, _root: &Path, url: &str, commit: &str) -> Result<(), String> {
        self.calls.lock().unwrap().push(LandCall::Merge {
            url: url.to_string(),
            commit: commit.to_string(),
        });
        Ok(())
    }

    fn update(&self, _root: &Path, base: &str) -> Result<String, String> {
        self.calls.lock().unwrap().push(LandCall::Update {
            base: base.to_string(),
        });
        Ok(format!("Updated {base} to deadbeef"))
    }
}

#[test]
fn land_returns_immediately_blocks_duplicates_reports_landing_status_and_notifies_on_success() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-bg", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let (lander, check_entered_rx, check_release_tx) = BlockingCheckLander::new();
    let approver = FakeApprover::new(Approval::Approved);
    let tool = SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        approver.clone(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    );

    let started = tool.land("req-bg").unwrap();
    assert_eq!(
        started,
        format!(
            "Started landing pull request #42 ({PR_URL}) in the background (running: scripts/land.sh --check 42). You will be notified when it merges or fails."
        )
    );
    check_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("background land check must start running");

    assert!(surface.requests.is_landing("req-bg"));
    let statuses = list_requests(&surface).unwrap();
    let status = statuses
        .iter()
        .find(|s| s.request == "req-bg")
        .expect("req-bg must appear in request status");
    assert!(status.landing, "expected landing=true while check runs");
    assert!(!status.landed, "expected landed=false before merge");

    let dup_err = tool.land("req-bg").unwrap_err();
    assert_eq!(
        dup_err,
        "request req-bg is already being published or landed"
    );
    assert!(
        surface.requests.try_begin_publish("req-bg").is_none(),
        "publish must be blocked while landing is in flight"
    );

    check_release_tx
        .send(Ok(CheckReport {
            passed: true,
            exit_code: Some(0),
            output_tail: "green".to_string(),
            output_log: root.join(".wt/land-42.check.log"),
        }))
        .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-bg")
        .expect("wait for land idle");

    assert!(!surface.requests.is_landing("req-bg"));
    let statuses_after = list_requests(&surface).unwrap();
    let status_after = statuses_after
        .iter()
        .find(|s| s.request == "req-bg")
        .expect("req-bg must still appear after land");
    assert!(!status_after.landing);
    assert!(status_after.landed);
    assert_eq!(status_after.state, "landed");

    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0.as_deref(), Some("land_ok"));
    assert!(
        events[0].1.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
        )),
        "{}",
        events[0].1
    );
    assert!(events[0].1.contains("Updated main to deadbeef"));
    assert_eq!(lander.calls().len(), 4);
}

#[test]
fn land_background_check_failure_delivers_harness_notification_and_allows_retry() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-bg", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let (lander, check_entered_rx, check_release_tx) = BlockingCheckLander::new();
    let approver = FakeApprover::new(Approval::Approved);

    land_request(&surface, approver.clone(), lander.clone(), "req-bg").unwrap();
    check_entered_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("background land check must start");
    assert!(surface.requests.is_landing("req-bg"));

    let log_path = root.join(".wt/land-42.check.log");
    check_release_tx
        .send(Ok(CheckReport {
            passed: false,
            exit_code: Some(7),
            output_tail: "failing test output tail".to_string(),
            output_log: log_path.clone(),
        }))
        .unwrap();
    surface
        .requests
        .wait_for_land_idle("req-bg")
        .expect("wait for land idle");

    assert!(!surface.requests.is_landing("req-bg"));
    assert!(approver.seen().is_empty());
    assert_eq!(
        load_published_record(root, "req-bg").unwrap().landed_head,
        None
    );

    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].0.as_deref(), Some("land_failed"));
    assert!(
        events[0]
            .1
            .contains("the landing check failed (exit 7): scripts/land.sh --check 42"),
        "{}",
        events[0].1
    );
    assert!(
        events[0].1.contains(&log_path.display().to_string()),
        "{}",
        events[0].1
    );
    assert!(
        events[0].1.contains("failing test output tail"),
        "{}",
        events[0].1
    );

    let retry_lander = FakeLander::ready();
    land_request(&surface, approver.clone(), retry_lander.clone(), "req-bg").unwrap();
    surface
        .requests
        .wait_for_land_idle("req-bg")
        .expect("wait for land idle");
    assert_eq!(
        load_published_record(root, "req-bg")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(COMMIT_SHA)
    );
}

#[test]
fn background_land_approval_preserves_surface_state_when_idle_and_busy() {
    let _guard = ToolLockGuard::acquire();

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    assert_eq!(session.info().state, SurfaceState::Idle);

    let approver = session.approver();
    let details = LandDetails {
        request: "req-idle-approval".to_string(),
        pull_request_url: PR_URL.to_string(),
        number: 42,
        title: "feat: idle approval".to_string(),
        branch: "blyte/req-idle-approval".to_string(),
        base: "main".to_string(),
        commit: COMMIT_SHA.to_string(),
        check_command: "scripts/land.sh --check 42".to_string(),
    };
    let h = std::thread::spawn(move || approver.ask_land(&details));

    let (approval_id, _) = wait_for_nth_land_approval(&session, 1);
    assert_eq!(session.info().state, SurfaceState::Approval);

    session
        .answer_approval(&approval_id, ApprovalAnswer::No)
        .unwrap();
    assert_eq!(h.join().unwrap(), Approval::Denied);
    assert_eq!(
        session.info().state,
        SurfaceState::Idle,
        "answering a background approval while idle must return to Idle, not Working"
    );

    let approver2 = session.approver();
    let details2 = LandDetails {
        request: "req-turn-approval".to_string(),
        pull_request_url: PR_URL.to_string(),
        number: 43,
        title: "feat: turn approval".to_string(),
        branch: "blyte/req-turn-approval".to_string(),
        base: "main".to_string(),
        commit: COMMIT_SHA.to_string(),
        check_command: "scripts/land.sh --check 43".to_string(),
    };
    let h2 = std::thread::spawn(move || approver2.ask_land(&details2));

    let (approval_id_2, _) = wait_for_nth_land_approval(&session, 2);
    assert_eq!(session.info().state, SurfaceState::Approval);

    session.submit("ping", Vec::new()).unwrap();
    let deadline = Instant::now() + WAIT;
    loop {
        if !session.info().busy && session.info().queued == 0 {
            break;
        }
        assert!(Instant::now() < deadline, "timed out waiting for turn");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(
        session.info().state,
        SurfaceState::Approval,
        "finishing a turn must not clobber a pending background land approval"
    );

    session
        .answer_approval(&approval_id_2, ApprovalAnswer::Yes)
        .unwrap();
    assert_eq!(h2.join().unwrap(), Approval::Approved);
    assert_eq!(
        session.info().state,
        SurfaceState::Replied,
        "after answering the pending approval, unread reply state must be restored"
    );
}

struct SerializingConcurrencyLander {
    prs: std::collections::BTreeMap<String, PullRequestInfo>,
    active_checks: std::sync::atomic::AtomicUsize,
    max_concurrent_checks: std::sync::atomic::AtomicUsize,
    active_critical: std::sync::atomic::AtomicUsize,
    max_concurrent_critical: std::sync::atomic::AtomicUsize,
    events: Mutex<Vec<String>>,
    pause_check_pr: Option<u64>,
    check_entered_tx: Mutex<Option<std::sync::mpsc::Sender<u64>>>,
    check_release_rx: Mutex<Option<std::sync::mpsc::Receiver<()>>>,
    merge_delay: Duration,
}

impl SerializingConcurrencyLander {
    fn enter_critical(&self) {
        let prev = self
            .active_critical
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let current = prev + 1;
        self.max_concurrent_critical
            .fetch_max(current, std::sync::atomic::Ordering::SeqCst);
    }

    fn leave_critical(&self) {
        self.active_critical
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }

    fn events(&self) -> Vec<String> {
        self.events.lock().unwrap().clone()
    }
}

impl Lander for SerializingConcurrencyLander {
    fn view(&self, _root: &Path, url: &str) -> Result<PullRequestInfo, String> {
        self.prs
            .get(url)
            .cloned()
            .ok_or_else(|| format!("unexpected PR url: {url}"))
    }

    fn check(
        &self,
        root: &Path,
        _command: &str,
        number: u64,
        _commit: &str,
    ) -> Result<CheckReport, String> {
        self.enter_critical();
        let prev = self
            .active_checks
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.max_concurrent_checks
            .fetch_max(prev + 1, std::sync::atomic::Ordering::SeqCst);
        self.events
            .lock()
            .unwrap()
            .push(format!("check-start:{number}"));

        if self.pause_check_pr == Some(number) {
            if let Some(tx) = self.check_entered_tx.lock().unwrap().take() {
                let _ = tx.send(number);
            }
            if let Some(rx) = self.check_release_rx.lock().unwrap().take() {
                rx.recv().expect("test must release paused check");
            }
        }

        self.events
            .lock()
            .unwrap()
            .push(format!("check-end:{number}"));
        self.active_checks
            .fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        self.leave_critical();

        Ok(CheckReport {
            passed: true,
            exit_code: Some(0),
            output_tail: format!("ok #{number}"),
            output_log: root.join(format!(".wt/land-{number}.check.log")),
        })
    }

    fn merge(&self, _root: &Path, url: &str, _commit: &str) -> Result<(), String> {
        let number = self.prs.get(url).map(|p| p.number).unwrap_or(0);
        self.enter_critical();
        self.events
            .lock()
            .unwrap()
            .push(format!("merge-start:{number}"));
        if !self.merge_delay.is_zero() {
            std::thread::sleep(self.merge_delay);
        }
        self.events
            .lock()
            .unwrap()
            .push(format!("merge-end:{number}"));
        self.leave_critical();
        Ok(())
    }

    fn update(&self, _root: &Path, base: &str) -> Result<String, String> {
        self.enter_critical();
        self.events.lock().unwrap().push(format!("update:{base}"));
        self.leave_critical();
        Ok(format!("Updated {base}"))
    }
}

fn seed_published_pr(root: &Path, request: &str, surface_id: &str, url: &str, commit: &str) {
    write_start_record(root, &format!("R-{request}"), request, Some(surface_id));
    let record = PublishedRecord {
        pushed_commit: Some(commit.to_string()),
        pull_request_url: Some(url.to_string()),
        landed_head: None,
        archived_at: None,
    };
    write_published_record(root, request, &record).unwrap();
}

#[test]
fn concurrent_land_requests_on_same_repo_serialize_checks_and_merges() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();

    let url1 = "https://github.com/example/blyte-test/pull/101";
    let url2 = "https://github.com/example/blyte-test/pull/102";
    let sha1 = "1111111111111111111111111111111111111111";
    let sha2 = "2222222222222222222222222222222222222222";
    seed_published_pr(root, "req-one", "surf-a", url1, sha1);
    seed_published_pr(root, "req-two", "surf-a", url2, sha2);

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    session.set_permission_mode(blyte_cli::config::PermissionMode::Auto);
    let surface = make_surface(root, "surf-a", session);

    let mut prs = std::collections::BTreeMap::new();
    prs.insert(
        url1.to_string(),
        PullRequestInfo {
            number: 101,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: first".to_string(),
            head_ref_name: "blyte/req-one".to_string(),
            head_ref_oid: sha1.to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        },
    );
    prs.insert(
        url2.to_string(),
        PullRequestInfo {
            number: 102,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: second".to_string(),
            head_ref_name: "blyte/req-two".to_string(),
            head_ref_oid: sha2.to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        },
    );

    let (entered_tx, entered_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let lander = Arc::new(SerializingConcurrencyLander {
        prs,
        active_checks: AtomicUsize::new(0),
        max_concurrent_checks: AtomicUsize::new(0),
        active_critical: AtomicUsize::new(0),
        max_concurrent_critical: AtomicUsize::new(0),
        events: Mutex::new(Vec::new()),
        pause_check_pr: Some(101),
        check_entered_tx: Mutex::new(Some(entered_tx)),
        check_release_rx: Mutex::new(Some(release_rx)),
        merge_delay: Duration::from_millis(20),
    });

    let approver = FakeApprover::new(Approval::Approved);
    let tool = SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        approver,
        Arc::clone(&lander) as Arc<dyn Lander>,
    );

    let started1 = tool.land("req-one").unwrap();
    assert!(started1.contains("pull request #101"), "{started1}");
    assert_eq!(
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("first land must enter check"),
        101
    );

    let started2 = tool.land("req-two").unwrap();
    assert!(started2.contains("pull request #102"), "{started2}");
    assert!(surface.requests.is_landing("req-one"));
    assert!(surface.requests.is_landing("req-two"));

    std::thread::sleep(Duration::from_millis(120));
    assert_eq!(lander.active_checks.load(Ordering::SeqCst), 1);
    assert_eq!(lander.max_concurrent_checks.load(Ordering::SeqCst), 1);
    assert_eq!(lander.events(), vec!["check-start:101".to_string()]);

    release_tx.send(()).unwrap();

    surface
        .requests
        .wait_for_land_idle("req-one")
        .expect("wait for req-one");
    surface
        .requests
        .wait_for_land_idle("req-two")
        .expect("wait for req-two");

    assert_eq!(
        lander.max_concurrent_checks.load(Ordering::SeqCst),
        1,
        "concurrent lands must never overlap inside lander.check"
    );
    assert_eq!(
        lander.max_concurrent_critical.load(Ordering::SeqCst),
        1,
        "concurrent lands must never overlap across check, merge, and update"
    );
    assert_eq!(
        lander.events(),
        vec![
            "check-start:101",
            "check-end:101",
            "merge-start:101",
            "merge-end:101",
            "update:main",
            "check-start:102",
            "check-end:102",
            "merge-start:102",
            "merge-end:102",
            "update:main",
        ]
    );
    assert_eq!(
        load_published_record(root, "req-one")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(sha1)
    );
    assert_eq!(
        load_published_record(root, "req-two")
            .unwrap()
            .landed_head
            .as_deref(),
        Some(sha2)
    );
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 2, "events: {events:?}");
    assert!(events
        .iter()
        .all(|(kind, _)| kind.as_deref() == Some("land_ok")));
}

#[test]
fn concurrent_land_requests_in_ask_mode_release_lock_during_approval_and_serialize_merges() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();

    let url1 = "https://github.com/example/blyte-test/pull/201";
    let url2 = "https://github.com/example/blyte-test/pull/202";
    let sha1 = "3333333333333333333333333333333333333333";
    let sha2 = "4444444444444444444444444444444444444444";
    seed_published_pr(root, "req-ask-one", "surf-a", url1, sha1);
    seed_published_pr(root, "req-ask-two", "surf-a", url2, sha2);

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);

    let mut prs = std::collections::BTreeMap::new();
    prs.insert(
        url1.to_string(),
        PullRequestInfo {
            number: 201,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: ask first".to_string(),
            head_ref_name: "blyte/req-ask-one".to_string(),
            head_ref_oid: sha1.to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        },
    );
    prs.insert(
        url2.to_string(),
        PullRequestInfo {
            number: 202,
            state: "OPEN".to_string(),
            is_draft: false,
            title: "feat: ask second".to_string(),
            head_ref_name: "blyte/req-ask-two".to_string(),
            head_ref_oid: sha2.to_string(),
            base_ref_name: "main".to_string(),
            mergeable: "MERGEABLE".to_string(),
        },
    );

    let lander = Arc::new(SerializingConcurrencyLander {
        prs,
        active_checks: AtomicUsize::new(0),
        max_concurrent_checks: AtomicUsize::new(0),
        active_critical: AtomicUsize::new(0),
        max_concurrent_critical: AtomicUsize::new(0),
        events: Mutex::new(Vec::new()),
        pause_check_pr: None,
        check_entered_tx: Mutex::new(None),
        check_release_rx: Mutex::new(None),
        merge_delay: Duration::from_millis(50),
    });

    let tool = SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        surface.session.approver(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    );

    tool.land("req-ask-one").unwrap();
    let (approval_id_1, _) = wait_for_nth_land_approval(&surface.session, 1);

    tool.land("req-ask-two").unwrap();
    let (approval_id_2, _) = wait_for_nth_land_approval(&surface.session, 2);

    surface
        .session
        .answer_approval(&approval_id_1, ApprovalAnswer::Yes)
        .unwrap();
    surface
        .session
        .answer_approval(&approval_id_2, ApprovalAnswer::Yes)
        .unwrap();

    surface
        .requests
        .wait_for_land_idle("req-ask-one")
        .expect("wait for req-ask-one");
    surface
        .requests
        .wait_for_land_idle("req-ask-two")
        .expect("wait for req-ask-two");

    assert_eq!(lander.max_concurrent_checks.load(Ordering::SeqCst), 1);
    assert_eq!(
        lander.max_concurrent_critical.load(Ordering::SeqCst),
        1,
        "merges and updates must serialize after simultaneous approval"
    );
    let events = harness_events(&surface.session);
    assert_eq!(events.len(), 2, "events: {events:?}");
    assert!(events
        .iter()
        .all(|(kind, _)| kind.as_deref() == Some("land_ok")));
}

#[test]
fn dispatch_and_edit_while_landing_receive_fresh_request_and_combine_cleanly() {
    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    let main_sha = git(root, &["rev-parse", "main"]);
    seed_published_request(root, "req-bg", "surf-a");

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let (lander, entered_rx, release_tx) = BlockingCheckLander::new();
    let approver = FakeApprover::new(Approval::Approved);

    let land_tool = Arc::new(SurfaceLandTool::with_lander(
        Arc::clone(&surface),
        approver.clone(),
        Arc::clone(&lander) as Arc<dyn Lander>,
    ));
    set_land_tool(Some(Arc::clone(&land_tool) as Arc<dyn LandTool>));

    let counter = Arc::new(std::sync::atomic::AtomicU64::new(1));
    let minter: blyte_agent::tools::RequestIdMinter = {
        let counter = Arc::clone(&counter);
        Arc::new(move || {
            let n = counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            format!("req-bg-fresh-{n}")
        })
    };
    blyte_agent::tools::set_blyte_request_with_minter("req-bg".to_string(), Arc::clone(&minter));

    let _ = land_tool.land("req-bg").expect("start background land");
    entered_rx
        .recv_timeout(WAIT)
        .expect("background land check must start");

    assert!(
        surface.requests.is_landing("req-bg"),
        "req-bg must be in flight"
    );
    assert!(
        load_published_record(root, "req-bg")
            .unwrap()
            .landed_head
            .is_none(),
        "landed_head must not be set yet while land check is running"
    );
    assert_eq!(
        blyte_agent::tools::blyte_request().as_deref(),
        Some("req-bg-fresh-1"),
        "starting land must rotate the current turn away from req-bg"
    );

    blyte_agent::tools::set_blyte_request_with_minter("req-bg".to_string(), Arc::clone(&minter));
    let fresh_req = blyte_agent::tools::resolve_blyte_request_for_dispatch_with_base(
        root,
        Some("blyte/req-bg"),
    )
    .expect("resolve while landing")
    .expect("fresh request id");
    assert_eq!(
        fresh_req, "req-bg-fresh-2",
        "even a turn carrying req-bg with --base blyte/req-bg must mint a fresh request while landing"
    );

    release_tx
        .send(Ok(CheckReport {
            passed: true,
            exit_code: Some(0),
            output_tail: String::new(),
            output_log: root.join("land-check.log"),
        }))
        .expect("release land check");
    surface
        .requests
        .wait_for_land_idle("req-bg")
        .expect("wait for background land");
    assert!(
        load_published_record(root, "req-bg")
            .unwrap()
            .landed_head
            .is_some(),
        "req-bg must now be landed"
    );

    git(root, &["checkout", "-q", "-b", "wip/V05", "main"]);
    std::fs::write(root.join("v05.txt"), "new work\n").unwrap();
    git(root, &["add", "v05.txt"]);
    git(root, &["commit", "-q", "-m", "feat: v05"]);
    git(root, &["checkout", "-q", "main"]);

    let wt_dir = root.join(".wt");
    std::fs::write(
        wt_dir.join("V05.start.json"),
        serde_json::to_string_pretty(&json!({
            "id": "V05",
            "request": fresh_req,
            "surface": "surf-a",
            "base": "main",
            "base_sha": main_sha,
            "started_at": 1700000100u64,
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        wt_dir.join("V05.json"),
        serde_json::to_string_pretty(&json!({
            "id": "V05",
            "outcome": "verified",
            "branch": "wip/V05",
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        wt_dir.join("V05.checks.json"),
        serde_json::to_string_pretty(&json!({
            "flags": [],
            "fallbacks": [],
        }))
        .unwrap(),
    )
    .unwrap();

    let deadline = Instant::now() + WAIT;
    while surface.session.info().busy || surface.session.info().queued > 0 {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for session idle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    let started = blyte_cli::requests::maybe_combine(&surface, &fresh_req).expect("maybe_combine");
    assert!(started, "new run in fresh request must combine");
    surface.requests.wait_all_idle();

    let combined = blyte_cli::requests::load_combine_record(root, &fresh_req)
        .expect("load combine record")
        .expect("combine record written");
    assert_eq!(combined.state, blyte_cli::combine::CombineState::Combined);
    assert_eq!(combined.runs.len(), 1);
    assert_eq!(combined.runs[0].id, "V05");

    let events = harness_events(&surface.session);
    assert!(
        events.iter().any(|(kind, text)| {
            kind.as_deref() == Some("combine_ok") && text.contains(&fresh_req)
        }),
        "fresh request must emit combine_ok notification; events: {events:?}"
    );

    blyte_agent::tools::set_blyte_request(None);
}

#[test]
fn land_ok_turn_receives_fresh_request_id() {
    type SeenTurns = Arc<Mutex<Vec<(String, Option<String>)>>>;
    struct CaptureRequestRunner {
        seen: SeenTurns,
        done_tx: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }
    impl PromptRunner for CaptureRequestRunner {
        fn run(
            &mut self,
            prompt: &str,
            _model: &str,
            _emit: &(dyn Fn(EntryBody) + Sync),
        ) -> Result<(), String> {
            self.seen
                .lock()
                .unwrap()
                .push((prompt.to_string(), blyte_agent::tools::blyte_request()));
            if let Some(tx) = self.done_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            Ok(())
        }
    }

    let _guard = ToolLockGuard::acquire();
    let toml =
        format!("[dispatch]\ngate = \"true\"\n\n[surface]\nland_check = {LAND_CHECK_CMD:?}\n");
    let dir = init_repo_with_toml(Some(&toml));
    let root = dir.path();
    seed_published_request(root, "req-land", "surf-a");

    let seen = Arc::new(Mutex::new(Vec::new()));
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let session = Session::start(
        Box::new(CaptureRequestRunner {
            seen: Arc::clone(&seen),
            done_tx: Mutex::new(Some(done_tx)),
        }),
        "test-model".to_string(),
    );
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);

    let _ = land_request(&surface, approver, lander, "req-land").expect("start land");
    surface
        .requests
        .wait_for_land_idle("req-land")
        .expect("wait for land");
    done_rx
        .recv_timeout(WAIT)
        .expect("land_ok turn must execute");

    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "expected one land_ok turn: {seen:?}");
    assert!(
        seen[0].0.contains("Merged pull request #42"),
        "unexpected prompt: {:?}",
        seen[0]
    );
    assert!(
        seen[0].1.is_some(),
        "land_ok turn must have an active request ID"
    );
    assert_ne!(
        seen[0].1.as_deref(),
        Some("req-land"),
        "land_ok turn must receive a fresh request ID rather than the landed request ID"
    );
}
