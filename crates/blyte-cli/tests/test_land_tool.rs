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
    load_published_record, write_published_record, PublishedRecord, Publisher, RequestsState,
};
use blyte_cli::serve::{route, Surface, TOKEN_HEADER};
use blyte_cli::session::{Entry, EntryBody, PromptRunner, Session};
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
    let expected_notice = format!("Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}");
    assert_eq!(out, format!("{expected_notice}\nUpdated main to deadbeef"));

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
    let err = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap_err();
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
    let err2 =
        land_request(&surface2, approver2.as_ref(), lander2.as_ref(), "req-land").unwrap_err();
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

        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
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

        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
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

    land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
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
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-unpub").unwrap_err();
    assert_eq!(
        err_unpub,
        "request req-unpub has no pull request: publish it first"
    );

    let err_nopr =
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-nopr").unwrap_err();
    assert_eq!(
        err_nopr,
        "request req-nopr has no pull request: publish it first"
    );

    let err_done =
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-done").unwrap_err();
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
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-missing").unwrap_err();
    assert_eq!(err_unknown, "unknown request req-missing");

    let err_other =
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-other").unwrap_err();
    assert_eq!(err_other, "request req-other belongs to another surface");

    let err_unowned =
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-unowned").unwrap_err();
    assert_eq!(
        err_unowned,
        "request req-unowned was not started by this surface"
    );

    let err_mixed =
        land_request(&surface, approver.as_ref(), lander.as_ref(), "req-mixed").unwrap_err();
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
    let err = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap_err();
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

    let err = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap_err();
    assert!(
        err.starts_with("the landing check failed (exit 3): scripts/land.sh --check 42\n"),
        "{err}"
    );
    assert!(err.contains("ci check red on pr 42"), "{err}");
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
    let err_moved = land_request(
        &surface,
        approver.as_ref(),
        lander_moved.as_ref(),
        "req-land",
    )
    .unwrap_err();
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
        approver.as_ref(),
        lander_closed.as_ref(),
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
    let err_draft = land_request(
        &surface,
        approver.as_ref(),
        lander_draft.as_ref(),
        "req-land",
    )
    .unwrap_err();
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
    let err_denied = land_request(
        &surface,
        approver_denied.as_ref(),
        lander_denied.as_ref(),
        "req-land",
    )
    .unwrap_err();
    assert_eq!(err_denied, "the user declined");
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
    let err_unavail = land_request(
        &surface,
        approver_unavail.as_ref(),
        lander_unavail.as_ref(),
        "req-land",
    )
    .unwrap_err();
    assert_eq!(err_unavail, "merge approval is not available here");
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

    let err = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap_err();
    assert_eq!(err, "gh pr merge failed: 502 Bad Gateway");
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );

    lander.set_merge(Ok(()));
    let out = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
    assert!(
        out.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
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

    let out = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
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
    let err = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap_err();
    assert_eq!(err, "request req-land is already being published or landed");
    assert!(lander.calls().is_empty());
    assert!(approver.seen().is_empty());

    drop(in_flight);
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

    let surface_no = Arc::clone(&surface);
    let lander_no = Arc::clone(&lander);
    let h_no = std::thread::spawn(move || {
        let approver = surface_no.session.approver();
        let tool = SurfaceLandTool::with_lander(surface_no, approver, lander_no);
        tool.land("req-land")
    });
    let (id1, details1) = wait_for_nth_land_approval(&surface.session, 1);
    assert_eq!(details1.request, "req-land");
    assert_eq!(details1.number, 42);
    assert_eq!(details1.check_command, "scripts/land.sh --check 42");
    let resp_no = post_approval(&surface, &id1, "no", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_no.status, 200);
    assert_eq!(h_no.join().unwrap().unwrap_err(), "the user declined");
    assert_eq!(
        load_published_record(root, "req-land").unwrap().landed_head,
        None
    );

    let surface_yes = Arc::clone(&surface);
    let lander_yes = Arc::clone(&lander);
    let h_yes = std::thread::spawn(move || {
        let approver = surface_yes.session.approver();
        let tool = SurfaceLandTool::with_lander(surface_yes, approver, lander_yes);
        tool.land("req-land")
    });
    let (id2, _) = wait_for_nth_land_approval(&surface.session, 2);
    let resp_yes = post_approval(&surface, &id2, "yes", (TOKEN_HEADER, &surface.token));
    assert_eq!(resp_yes.status, 200);
    let out = h_yes.join().unwrap().unwrap();
    assert!(
        out.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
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

    let out = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();
    assert!(out.contains("Merged pull request #42"), "{out}");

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
    blyte_agent::tools::set_blyte_request_with_minter(
        "req-land".to_string(),
        Arc::new(move || {
            let n = counter_clone.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            format!("req-land-{n}")
        }),
    );

    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch(root)
            .unwrap()
            .as_deref(),
        Some("req-land"),
        "before land, dispatches stay on the active request ID"
    );

    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let surface = make_surface(root, "surf-a", session);
    let lander = FakeLander::ready();
    let approver = FakeApprover::new(Approval::Approved);
    let _ = land_request(&surface, approver.as_ref(), lander.as_ref(), "req-land").unwrap();

    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch(root)
            .unwrap()
            .as_deref(),
        Some("req-land-2"),
        "after land in the same turn, dispatch must mint a fresh request ID"
    );
    assert_eq!(
        blyte_agent::tools::resolve_blyte_request_for_dispatch(root)
            .unwrap()
            .as_deref(),
        Some("req-land-2"),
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
    let err = tool.land("req-land").unwrap_err();
    assert!(
        err.contains("landing check failed"),
        "expected landing check failure error even with yolo on, got: {err}"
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
    let out = tool.land("req-land").unwrap();
    assert!(
        out.contains(&format!(
            "Merged pull request #42 ({PR_URL}) into main at {COMMIT_SHA}"
        )),
        "{out}"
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
    use blyte_cli::session::ApprovalAnswer;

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

    let tool_bg = Arc::clone(&tool);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = done_tx.send(tool_bg.land("req-trusted"));
    });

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
    let err = done_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap_err();
    handle.join().unwrap();
    assert!(err.contains("declined"), "{err}");
    assert!(!lander
        .calls()
        .iter()
        .any(|c| matches!(c, LandCall::Merge { .. })));

    let tool_bg = Arc::clone(&tool);
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    let handle = std::thread::spawn(move || {
        let _ = done_tx.send(tool_bg.land("req-trusted"));
    });
    let (approval_id_2, _) = wait_for_nth_land_approval(&surface.session, 2);
    surface
        .session
        .answer_approval(&approval_id_2, ApprovalAnswer::Yes)
        .unwrap();
    let out = done_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap()
        .unwrap();
    handle.join().unwrap();
    assert!(out.contains("Merged pull request #42"), "{out}");

    seed_published_request(root, "req-trusted-tell", "surf-a");
    set_blyte_started_by(Some("peer-surface".to_string()));
    let tell_err = tool.land("req-trusted-tell").unwrap_err();
    set_blyte_started_by(None);
    assert!(tell_err.contains("another surface"), "{tell_err}");
}
