use std::io::Write;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::sandbox::surface_message_path_for_id;
use blyte_agent::tools::PeerTools;
use blyte_cli::cli::SurfaceArgs;
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::run_with_runner;
use blyte_cli::session::{peer_prompt, EntryBody, PromptRunner};
use blyte_cli::surface_dir::{list_records_in, surfaces_dir};
use blyte_cli::surface_registry::{
    entry_path, registry_dir, write_entry, RegistryEntry, SurfaceState,
};
use blyte_cli::tell::{run_tell, tell, SurfacePeerTools, TellOutcome};

const WAIT: Duration = Duration::from_secs(30);

struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

struct RecordingRunner {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl PromptRunner for RecordingRunner {
    fn run(
        &mut self,
        prompt: &str,
        _model: &str,
        emit: &(dyn Fn(EntryBody) + Sync),
    ) -> Result<(), String> {
        self.prompts.lock().unwrap().push(prompt.to_string());
        emit(EntryBody::Turn {
            n: 1,
            text: "ok".to_string(),
            input_tokens: 1,
            output_tokens: 1,
            cost_usd: None,
            cached_tokens: None,
            thinking_tokens: None,
            first_event_ms: None,
            first_output_ms: None,
            total_ms: None,
            retries: None,
            retry_wait_ms: None,
        });
        Ok(())
    }
}

struct RunningSurface {
    id: String,
    name: String,
    prompts: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    handle: std::thread::JoinHandle<i32>,
}

impl RunningSurface {
    fn stop(self) {
        self.stop.store(true, Ordering::Relaxed);
        assert_eq!(self.handle.join().unwrap(), 0);
    }
}

struct TestRegistryDir {
    _dir: tempfile::TempDir,
    _env: crate::EnvGuard,
    path: PathBuf,
}

impl std::ops::Deref for TestRegistryDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.path
    }
}

fn test_registry_dir() -> TestRegistryDir {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(base).unwrap();
    let dir = tempfile::tempdir_in(base).unwrap();
    let blyte_state = dir.path().join("blyte");
    let env = crate::EnvGuard::new(&[
        ("XDG_STATE_HOME", Some(dir.path().as_os_str())),
        ("BLYTE_STATE_DIR", Some(blyte_state.as_os_str())),
    ]);
    let path = registry_dir().unwrap();
    TestRegistryDir {
        _dir: dir,
        _env: env,
        path,
    }
}

fn init_git_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    let out = Command::new("git")
        .args(["init", "-q"])
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

fn default_repl_config(repo_root: PathBuf) -> ReplConfig {
    ReplConfig {
        repo_root,
        gate: None,
        context_strategy: "folded".to_string(),
        max_turns: 25,
        max_gates: 5,
        rollback: true,
        model: Some("gemini-4-neon".to_string()),
        container: None,
        converse: false,
        fold_budget: None,
        dispatch_cmd: None,
        sandbox: "on".to_string(),
        network: None,
        allow_read: Vec::new(),
        pass_env: Vec::new(),
    }
}

fn parse_surface_ready_line(line: &str) -> Option<String> {
    let rest = line.trim().strip_prefix("blyte: surface ")?;
    let (name, url) = rest.split_once(" at ")?;
    let after_scheme = url.trim().strip_prefix("http://127.0.0.1:")?;
    let _ = after_scheme.split_once("/#token=")?;
    Some(name.to_string())
}

fn start_surface(repo: &Path, name: &str) -> RunningSurface {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let runner = RecordingRunner {
        prompts: Arc::clone(&prompts),
    };
    let out_buf = Arc::new(Mutex::new(Vec::new()));
    let err_buf = Arc::new(Mutex::new(Vec::new()));
    let stop = Arc::new(AtomicBool::new(false));
    let repo_bg = repo.to_path_buf();
    let out_bg = Arc::clone(&out_buf);
    let err_bg = Arc::clone(&err_buf);
    let stop_bg = Arc::clone(&stop);
    let args = SurfaceArgs {
        no_open: true,
        name: Some(name.to_string()),
        ..SurfaceArgs::default()
    };
    let handle = std::thread::spawn(move || {
        let cfg = default_repl_config(repo_bg);
        let mut out = SharedBuf(out_bg);
        let mut err = SharedBuf(err_bg);
        let mut opener = |_: &str| {};
        run_with_runner(
            &args,
            cfg,
            &mut out,
            &mut err,
            &mut opener,
            stop_bg,
            Box::new(runner),
        )
    });

    let deadline = Instant::now() + WAIT;
    let ready_name = loop {
        let stdout = String::from_utf8(out_buf.lock().unwrap().clone()).unwrap();
        if let Some(parsed) = stdout.lines().find_map(parse_surface_ready_line) {
            break parsed;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for printed surface URL for {name}; stdout={stdout:?} stderr={:?}",
            String::from_utf8_lossy(&err_buf.lock().unwrap())
        );
        std::thread::sleep(Duration::from_millis(5));
    };

    let records = list_records_in(&surfaces_dir(repo)).unwrap().records;
    assert_eq!(records.len(), 1);
    let id = records[0].record.id.clone();

    RunningSurface {
        id,
        name: ready_name,
        prompts,
        stop,
        handle,
    }
}

fn wait_for_prompt_count(prompts: &Arc<Mutex<Vec<String>>>, expected: usize) -> Vec<String> {
    let deadline = Instant::now() + WAIT;
    loop {
        let current = prompts.lock().unwrap().clone();
        if current.len() >= expected {
            return current;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {expected} prompts, got {} ({current:?})",
            current.len()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn tell_delivers_between_two_surfaces() {
    let reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("repo-one");
    let repo2 = d2.path().join("repo-two");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let s1 = start_surface(&repo1, "one");
    let s2 = start_surface(&repo2, "two");

    let outcome = tell(&reg_dir, "one", "repo-one", "two", "hello").unwrap();
    assert_eq!(outcome, TellOutcome::Delivered);

    let seen = wait_for_prompt_count(&s2.prompts, 1);
    assert_eq!(seen[0], peer_prompt("one", "repo-one", "hello"));
    assert!(seen[0].contains("one (repo-one)"));

    s2.stop();
    s1.stop();
}

#[test]
fn tell_reports_held() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("held-repo");
    init_git_repo(&repo);

    let target = start_surface(&repo, "tell-held-target");
    for i in 1..=5 {
        let outcome = tell(
            &reg_dir,
            "sender",
            "repo-a",
            "tell-held-target",
            &format!("msg {i}"),
        )
        .unwrap();
        assert_eq!(outcome, TellOutcome::Delivered);
    }
    let sixth = tell(&reg_dir, "sender", "repo-a", "tell-held-target", "msg 6").unwrap();
    assert_eq!(sixth, TellOutcome::Held);

    target.stop();
}

#[test]
fn tell_an_unknown_name_is_an_error() {
    let reg_dir = test_registry_dir();
    let err = tell(&reg_dir, "sender", "repo-a", "nosuch", "hello").unwrap_err();
    assert_eq!(err, "no running surface named nosuch");
}

#[test]
fn tell_a_stale_entry_is_an_error() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let dead_port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let stale_id = "s00000000000000e1";
    let entry = RegistryEntry {
        id: stale_id.to_string(),
        name: "stale-tell-target".to_string(),
        root: d.path().join("ghost"),
        branch: Some("main".to_string()),
        pid: 999_999,
        port: dead_port,
        started_at: 1_700_000_000,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    };
    write_entry(&reg_dir, &entry).unwrap();
    assert!(entry_path(&reg_dir, stale_id).exists());

    let err = tell(&reg_dir, "sender", "repo-a", "stale-tell-target", "hello").unwrap_err();
    assert_eq!(err, "no running surface named stale-tell-target");
    assert!(!entry_path(&reg_dir, stale_id).exists());
}

#[test]
fn tell_without_a_credential_file_is_an_error() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("no-cred-repo");
    init_git_repo(&repo);

    let target = start_surface(&repo, "tell-no-cred");
    let cred_path = surface_message_path_for_id(&target.id).unwrap();
    std::fs::remove_file(&cred_path).unwrap();

    let err = tell(&reg_dir, "sender", "repo-a", "tell-no-cred", "hello").unwrap_err();
    assert!(
        err.contains(&cred_path.display().to_string()),
        "expected path {} in error: {err}",
        cred_path.display()
    );
    assert!(
        err.contains("surface tell-no-cred has no usable message credential at"),
        "unexpected error: {err}"
    );

    target.stop();
}

#[test]
fn run_tell_prints_the_outcome_and_exit_code() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("run-tell-repo");
    init_git_repo(&repo);

    let target = start_surface(&repo, "run-tell-target");

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_tell(
        &reg_dir,
        "run-tell-target",
        "msg 1",
        "terminal",
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "delivered to run-tell-target\n"
    );
    assert!(err.is_empty());

    for i in 2..=5 {
        let mut o = Vec::new();
        let mut e = Vec::new();
        assert_eq!(
            run_tell(
                &reg_dir,
                "run-tell-target",
                &format!("msg {i}"),
                "terminal",
                &mut o,
                &mut e,
            ),
            0
        );
    }

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_tell(
        &reg_dir,
        "run-tell-target",
        "msg 6",
        "terminal",
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0);
    assert_eq!(
        String::from_utf8(out).unwrap(),
        "held by run-tell-target: it has run five turns from other surfaces since its user last wrote; the message waits for its user's next message\n"
    );
    assert!(err.is_empty());

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_tell(
        &reg_dir,
        "missing-target",
        "hi",
        "terminal",
        &mut out,
        &mut err,
    );
    assert_eq!(code, 1);
    assert!(out.is_empty());
    assert_eq!(
        String::from_utf8(err).unwrap(),
        "blyte: no running surface named missing-target\n"
    );

    target.stop();
}

#[test]
fn a_surface_cannot_tell_itself() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("self-repo");
    init_git_repo(&repo);

    let s = start_surface(&repo, "self-surface");
    let tools = SurfacePeerTools {
        registry_dir: reg_dir.to_path_buf(),
        state_dir: None,
        surface_id: s.id.clone(),
        surface_name: s.name.clone(),
        repository: "self-repo".to_string(),
        root: None,
        approver: None,
        exe: None,
    };

    assert_eq!(
        tools.tell("self-surface", "hello"),
        Err("a surface cannot tell itself".to_string())
    );
    assert_eq!(
        tools.tell(&s.id, "hello"),
        Err("a surface cannot tell itself".to_string())
    );

    s.stop();
}

#[test]
fn the_surfaces_tool_marks_this_surface() {
    let reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("mark-repo-a");
    let repo2 = d2.path().join("mark-repo-b");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let s1 = start_surface(&repo1, "mark-alpha");
    let s2 = start_surface(&repo2, "mark-beta");

    let tools = SurfacePeerTools {
        registry_dir: reg_dir.to_path_buf(),
        state_dir: None,
        surface_id: s1.id.clone(),
        surface_name: s1.name.clone(),
        repository: "mark-repo-a".to_string(),
        root: None,
        approver: None,
        exe: None,
    };
    let table = tools.surfaces().unwrap();
    assert!(
        table.contains("mark-alpha (this surface)"),
        "expected marked self in table:\n{table}"
    );
    assert!(
        table.contains("mark-beta"),
        "expected peer in table:\n{table}"
    );
    assert!(
        !table.contains("mark-beta (this surface)"),
        "peer must not be marked as this surface:\n{table}"
    );

    s2.stop();
    s1.stop();
}

#[test]
fn tell_never_prints_the_credential() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("secret-repo");
    init_git_repo(&repo);

    let target = start_surface(&repo, "secret-target");
    let cred_path = surface_message_path_for_id(&target.id).unwrap();
    let cred = std::fs::read_to_string(&cred_path)
        .unwrap()
        .trim()
        .to_string();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_tell(
        &reg_dir,
        "secret-target",
        "hello",
        "terminal",
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0);
    let out_s = String::from_utf8(out).unwrap();
    let err_s = String::from_utf8(err).unwrap();
    assert!(!out_s.contains(&cred));
    assert!(!err_s.contains(&cred));

    let err_blank = tell(&reg_dir, "sender", "repo-a", "secret-target", "   ").unwrap_err();
    assert!(!err_blank.contains(&cred));

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_tell(
        &reg_dir,
        "secret-target",
        "   ",
        "terminal",
        &mut out,
        &mut err,
    );
    assert_eq!(code, 1);
    let out_s = String::from_utf8(out).unwrap();
    let err_s = String::from_utf8(err).unwrap();
    assert!(!out_s.contains(&cred));
    assert!(!err_s.contains(&cred));

    std::fs::write(&cred_path, format!("{cred}\nextra\n")).unwrap();
    let err_bad_cred = tell(&reg_dir, "sender", "repo-a", "secret-target", "hello").unwrap_err();
    assert!(!err_bad_cred.contains(&cred));

    target.stop();
}

type ApprovalCalls = Arc<Mutex<Vec<(String, String)>>>;

struct RecordingApprover {
    decision: blyte_agent::approval::Approval,
    calls: ApprovalCalls,
}

impl RecordingApprover {
    fn new(decision: blyte_agent::approval::Approval) -> (Arc<Self>, ApprovalCalls) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        (
            Arc::new(Self {
                decision,
                calls: Arc::clone(&calls),
            }),
            calls,
        )
    }
}

impl blyte_agent::approval::Approver for RecordingApprover {
    fn ask(&self, command: &str, reason: &str) -> blyte_agent::approval::Approval {
        self.calls
            .lock()
            .unwrap()
            .push((command.to_string(), reason.to_string()));
        self.decision
    }
}

struct ResetStartedBy;

impl Drop for ResetStartedBy {
    fn drop(&mut self) {
        blyte_agent::tools::set_blyte_started_by(None);
    }
}

struct FakeOpenAiServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

impl FakeOpenAiServer {
    fn start() -> Self {
        use std::io::Read;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        listener.set_nonblocking(true).unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                        let mut buf = [0u8; 4096];
                        let n = stream.read(&mut buf).unwrap_or(0);
                        let req = String::from_utf8_lossy(&buf[..n]);
                        let body = if req.contains("POST ") {
                            r#"{"id":"chatcmpl-test","object":"chat.completion","choices":[{"index":0,"message":{"role":"assistant","content":"ack"},"finish_reason":"stop"}],"usage":{"prompt_tokens":1,"completion_tokens":1,"total_tokens":2}}"#
                        } else {
                            r#"{"data":[{"id":"gpt-test"}]}"#
                        };
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}/v1", self.port)
    }
}

impl Drop for FakeOpenAiServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

struct StopAllSurfacesGuard {
    reg_dir: PathBuf,
    cwd: PathBuf,
}

impl Drop for StopAllSurfacesGuard {
    fn drop(&mut self) {
        let mut out = Vec::new();
        let mut err = Vec::new();
        let _ = blyte_cli::surfaces_cmd::run_stop(
            &self.reg_dir,
            &self.cwd,
            None,
            true,
            true,
            &mut out,
            &mut err,
        );
    }
}

fn init_committed_git_repo(dir: &Path) {
    init_git_repo(dir);
    let cfg_path = dir.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
    std::fs::write(dir.join("README.md"), "hello\n").unwrap();
    assert!(Command::new("git")
        .args(["add", "README.md"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
    assert!(Command::new("git")
        .args(["commit", "-q", "-m", "init", "--no-gpg-sign"])
        .current_dir(dir)
        .status()
        .unwrap()
        .success());
}

#[test]
fn tell_folder_matches_running_surface_without_spawning_or_prompting() {
    let reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let repo1 = d1.path().join("sender-repo");
    let repo2 = d2.path().join("target-repo");
    init_git_repo(&repo1);
    init_git_repo(&repo2);

    let s1 = start_surface(&repo1, "sender-surf");
    let s2 = start_surface(&repo2, "target-surf");

    let (approver, approval_calls) =
        RecordingApprover::new(blyte_agent::approval::Approval::Denied);
    let tools = SurfacePeerTools {
        registry_dir: reg_dir.to_path_buf(),
        state_dir: Some(reg_dir.parent().unwrap().to_path_buf()),
        surface_id: s1.id.clone(),
        surface_name: s1.name.clone(),
        repository: "sender-repo".to_string(),
        root: Some(repo1.clone()),
        approver: Some(approver),
        exe: Some(PathBuf::from("/nonexistent/should-not-spawn")),
    };

    let res = tools
        .tell_target(None, Some(&repo2.to_string_lossy()), "hello by folder")
        .expect("deliver to running surface by folder");
    assert_eq!(res, "delivered to target-surf");
    assert!(
        approval_calls.lock().unwrap().is_empty(),
        "already-running surface must not prompt for approval"
    );

    let seen = wait_for_prompt_count(&s2.prompts, 1);
    assert_eq!(
        seen[0],
        peer_prompt("sender-surf", "sender-repo", "hello by folder")
    );

    let live = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live.entries.len(), 2);

    let mismatch = tools
        .tell_target(
            Some("target-surf"),
            Some(&repo1.to_string_lossy()),
            "wrong folder",
        )
        .unwrap_err();
    assert!(
        mismatch.contains("target-surf") && mismatch.contains("not"),
        "expected folder consistency error, got: {mismatch}"
    );

    s2.stop();
    s1.stop();
}

#[test]
fn tell_folder_refuses_to_spawn_during_peer_turn_even_with_yolo() {
    let reg_dir = test_registry_dir();
    let d1 = tempfile::tempdir().unwrap();
    let d2 = tempfile::tempdir().unwrap();
    let running_repo = d1.path().join("running-repo");
    let unopened_repo = d2.path().join("unopened-repo");
    init_git_repo(&running_repo);
    init_git_repo(&unopened_repo);

    let running = start_surface(&running_repo, "already-open");

    let dummy_prompts = Arc::new(Mutex::new(Vec::new()));
    let session = blyte_cli::session::Session::start(
        Box::new(RecordingRunner {
            prompts: dummy_prompts,
        }),
        "test-model".to_string(),
    );
    session.set_yolo(true);

    let tools = SurfacePeerTools {
        registry_dir: reg_dir.to_path_buf(),
        state_dir: Some(reg_dir.parent().unwrap().to_path_buf()),
        surface_id: "s0000000000000099".to_string(),
        surface_name: "caller-surf".to_string(),
        repository: "caller-repo".to_string(),
        root: None,
        approver: Some(session.approver()),
        exe: Some(PathBuf::from(env!("CARGO_BIN_EXE_blyte"))),
    };

    let _reset = ResetStartedBy;
    blyte_agent::tools::set_blyte_started_by(Some("origin-peer".to_string()));

    let err = tools
        .tell_target(
            None,
            Some(&unopened_repo.to_string_lossy()),
            "spawn forbidden",
        )
        .unwrap_err();
    assert!(
        err.contains("cannot start a new surface") && err.contains("origin-peer"),
        "expected peer-turn refusal, got: {err}"
    );

    let live_after_refusal = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live_after_refusal.entries.len(), 1);
    assert_eq!(live_after_refusal.entries[0].id, running.id);

    let ok = tools
        .tell_target(
            None,
            Some(&running_repo.to_string_lossy()),
            "already open works in peer turn",
        )
        .expect("peer turn can still message an already-running surface by folder");
    assert_eq!(ok, "delivered to already-open");

    running.stop();
}

#[test]
fn tell_folder_refuses_spawn_when_approval_is_denied() {
    let reg_dir = test_registry_dir();
    let d = tempfile::tempdir().unwrap();
    let unopened_repo = d.path().join("denied-repo");
    init_git_repo(&unopened_repo);
    let canonical = unopened_repo.canonicalize().unwrap();

    let (approver, approval_calls) =
        RecordingApprover::new(blyte_agent::approval::Approval::Denied);
    let tools = SurfacePeerTools {
        registry_dir: reg_dir.to_path_buf(),
        state_dir: Some(reg_dir.parent().unwrap().to_path_buf()),
        surface_id: "s0000000000000098".to_string(),
        surface_name: "caller-surf".to_string(),
        repository: "caller-repo".to_string(),
        root: None,
        approver: Some(approver),
        exe: Some(PathBuf::from("/nonexistent/should-not-spawn")),
    };

    let err = tools
        .tell_target(None, Some(&unopened_repo.to_string_lossy()), "hello")
        .unwrap_err();
    assert!(
        err.contains("declined"),
        "expected declined error, got: {err}"
    );

    let calls = approval_calls.lock().unwrap();
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0].1,
        format!(
            "Start a detached blyte surface in {} and deliver a message to it",
            canonical.display()
        )
    );

    let live = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert!(live.entries.is_empty());
}

#[test]
fn tell_folder_spawns_detached_surface_on_yolo_delivers_and_resumes_latest() {
    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(base).unwrap();
    let dir = tempfile::tempdir_in(base).unwrap();
    let xdg_state = dir.path().join("state");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).unwrap();
    let target_repo = dir.path().join("auto-target");
    init_committed_git_repo(&target_repo);
    let canonical_target = target_repo.canonicalize().unwrap();

    let fake_model = FakeOpenAiServer::start();
    let model_url = fake_model.base_url();
    let _env = crate::EnvGuard::new(&[
        ("HOME", Some(home_dir.as_os_str())),
        (
            "XDG_CONFIG_HOME",
            Some(home_dir.join(".config").as_os_str()),
        ),
        ("XDG_STATE_HOME", Some(xdg_state.as_os_str())),
        ("BLYTE_STATE_DIR", None),
        ("BLYTE_ENV_FILE", Some(std::ffi::OsStr::new(""))),
        ("OPENAI_BASE_URL", Some(std::ffi::OsStr::new(&model_url))),
        ("OPENAI_API_KEY", Some(std::ffi::OsStr::new("test-key"))),
        ("BLYTE_MODEL", Some(std::ffi::OsStr::new("openai/gpt-test"))),
        ("GEMINI_API_KEY", None),
        ("GOOGLE_API_KEY", None),
        ("ANTHROPIC_API_KEY", None),
        ("OPENROUTER_API_KEY", None),
        ("OLLAMA_HOST", None),
        ("OLLAMA_API_KEY", None),
        ("BLYTE_USAGE_LOG", Some(std::ffi::OsStr::new("off"))),
        ("BLYTE_NO_UPDATE_CHECK", Some(std::ffi::OsStr::new("1"))),
        ("BLYTE_NO_KEEP_AWAKE", Some(std::ffi::OsStr::new("1"))),
    ]);

    let reg_dir = registry_dir().unwrap();
    let state_dir = blyte_cli::surface_registry::state_dir().unwrap();
    let _stop_guard = StopAllSurfacesGuard {
        reg_dir: reg_dir.clone(),
        cwd: canonical_target.clone(),
    };

    let dummy_prompts = Arc::new(Mutex::new(Vec::new()));
    let session = blyte_cli::session::Session::start(
        Box::new(RecordingRunner {
            prompts: dummy_prompts,
        }),
        "test-model".to_string(),
    );
    session.set_yolo(true);

    let tools = SurfacePeerTools {
        registry_dir: reg_dir.clone(),
        state_dir: Some(state_dir.clone()),
        surface_id: "s0000000000000097".to_string(),
        surface_name: "origin-surf".to_string(),
        repository: "origin-repo".to_string(),
        root: None,
        approver: Some(session.approver()),
        exe: Some(PathBuf::from(env!("CARGO_BIN_EXE_blyte"))),
    };

    let first_msg = tools
        .tell_target(
            None,
            Some(&target_repo.to_string_lossy()),
            "hello auto-started surface",
        )
        .expect("auto-start and deliver");
    assert_eq!(
        first_msg,
        format!(
            "started surface auto-target in {} and delivered message",
            canonical_target.display()
        )
    );

    let live_after_first = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live_after_first.entries.len(), 1);
    let first_id = live_after_first.entries[0].id.clone();
    assert_eq!(live_after_first.entries[0].root, canonical_target);

    let entries_path =
        blyte_cli::surface_dir::surface_dir(&canonical_target, &first_id).join("entries.jsonl");
    let entries_raw = std::fs::read_to_string(&entries_path).expect("read target entries.jsonl");
    assert!(
        entries_raw.contains("hello auto-started surface"),
        "expected peer message in entries.jsonl, got:\n{entries_raw}"
    );

    let second_msg = tools
        .tell_target(
            None,
            Some(&target_repo.to_string_lossy()),
            "second message reuses surface",
        )
        .expect("deliver to already-running surface");
    assert_eq!(second_msg, "delivered to auto-target");
    let live_after_second = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live_after_second.entries.len(), 1);
    assert_eq!(live_after_second.entries[0].id, first_id);

    let mut stop_out = Vec::new();
    let mut stop_err = Vec::new();
    let stop_code = blyte_cli::surfaces_cmd::run_stop(
        &reg_dir,
        &canonical_target,
        Some(&first_id),
        false,
        true,
        &mut stop_out,
        &mut stop_err,
    );
    assert_eq!(
        stop_code,
        0,
        "stop failed: {}",
        String::from_utf8_lossy(&stop_err)
    );

    let resumed_msg = tools
        .tell_target(
            None,
            Some(&target_repo.to_string_lossy()),
            "resumed latest session",
        )
        .expect("resume stopped surface and deliver");
    assert_eq!(
        resumed_msg,
        format!(
            "started surface auto-target in {} and delivered message",
            canonical_target.display()
        )
    );
    let live_after_resume = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live_after_resume.entries.len(), 1);
    assert_eq!(
        live_after_resume.entries[0].id, first_id,
        "expected auto-start to resume latest stopped surface"
    );
}

#[test]
fn cli_tell_folder_parses_and_delivers_end_to_end() {
    use clap::Parser;

    let cli_by_name = blyte_cli::cli::Cli::try_parse_from(["blyte", "tell", "api", "hi"]).unwrap();
    let Some(blyte_cli::cli::Command::Tell(args)) = cli_by_name.command else {
        panic!("expected Tell command");
    };
    assert_eq!(args.resolve().unwrap(), (Some("api"), None, "hi"));

    let cli_by_folder = blyte_cli::cli::Cli::try_parse_from([
        "blyte",
        "tell",
        "--folder",
        "/tmp/some-repo",
        "hello folder",
    ])
    .unwrap();
    let Some(blyte_cli::cli::Command::Tell(args)) = cli_by_folder.command else {
        panic!("expected Tell command");
    };
    assert_eq!(
        args.resolve().unwrap(),
        (None, Some(Path::new("/tmp/some-repo")), "hello folder")
    );

    let cli_both = blyte_cli::cli::Cli::try_parse_from([
        "blyte",
        "tell",
        "--folder",
        "/tmp/some-repo",
        "api",
        "hello both",
    ])
    .unwrap();
    let Some(blyte_cli::cli::Command::Tell(args)) = cli_both.command else {
        panic!("expected Tell command");
    };
    assert_eq!(
        args.resolve().unwrap(),
        (Some("api"), Some(Path::new("/tmp/some-repo")), "hello both")
    );

    let cli_missing_msg = blyte_cli::cli::Cli::try_parse_from(["blyte", "tell", "api"]).unwrap();
    let Some(blyte_cli::cli::Command::Tell(args)) = cli_missing_msg.command else {
        panic!("expected Tell command");
    };
    assert!(args.resolve().is_err());

    let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(base).unwrap();
    let dir = tempfile::tempdir_in(base).unwrap();
    let xdg_state = dir.path().join("state");
    let home_dir = dir.path().join("home");
    std::fs::create_dir_all(&home_dir).unwrap();
    let target_repo = dir.path().join("cli-target");
    init_committed_git_repo(&target_repo);
    let canonical_target = target_repo.canonicalize().unwrap();

    let fake_model = FakeOpenAiServer::start();
    let model_url = fake_model.base_url();
    let _env = crate::EnvGuard::new(&[
        ("XDG_STATE_HOME", Some(xdg_state.as_os_str())),
        ("BLYTE_STATE_DIR", None),
    ]);
    let reg_dir = xdg_state.join("blyte").join("surfaces");
    let _stop_guard = StopAllSurfacesGuard {
        reg_dir: reg_dir.clone(),
        cwd: canonical_target.clone(),
    };

    let run_cli = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_blyte"))
            .args(args)
            .current_dir(&home_dir)
            .env("HOME", &home_dir)
            .env("XDG_CONFIG_HOME", home_dir.join(".config"))
            .env("XDG_STATE_HOME", &xdg_state)
            .env_remove("BLYTE_STATE_DIR")
            .env("BLYTE_ENV_FILE", "")
            .env("OPENAI_BASE_URL", &model_url)
            .env("OPENAI_API_KEY", "test-key")
            .env("BLYTE_MODEL", "openai/gpt-test")
            .env_remove("GEMINI_API_KEY")
            .env_remove("GOOGLE_API_KEY")
            .env_remove("ANTHROPIC_API_KEY")
            .env_remove("OPENROUTER_API_KEY")
            .env_remove("OLLAMA_HOST")
            .env_remove("OLLAMA_API_KEY")
            .env("BLYTE_USAGE_LOG", "off")
            .env("BLYTE_NO_UPDATE_CHECK", "1")
            .env("BLYTE_NO_KEEP_AWAKE", "1")
            .output()
            .expect("run blyte tell --folder")
    };

    let folder_arg = target_repo.to_string_lossy().into_owned();
    let first = run_cli(&["tell", "--folder", &folder_arg, "hello from cli"]);
    assert!(
        first.status.success(),
        "first cli tell failed: stdout={} stderr={}",
        String::from_utf8_lossy(&first.stdout),
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert_eq!(
        first_stdout.trim(),
        format!(
            "started surface cli-target in {} and delivered message",
            canonical_target.display()
        )
    );

    let second = run_cli(&["tell", "--folder", &folder_arg, "second from cli"]);
    assert!(
        second.status.success(),
        "second cli tell failed: stdout={} stderr={}",
        String::from_utf8_lossy(&second.stdout),
        String::from_utf8_lossy(&second.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&second.stdout).trim(),
        "delivered to cli-target"
    );

    let live = blyte_cli::surface_registry::live_entries(&reg_dir).unwrap();
    assert_eq!(live.entries.len(), 1);
}

#[test]
fn resolve_tell_folder_expands_tilde_and_validates() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let proj = home.join("proj");
    std::fs::create_dir_all(&proj).unwrap();
    let file = tmp.path().join("not-a-dir.txt");
    std::fs::write(&file, "hi").unwrap();
    let missing = tmp.path().join("missing-dir");

    let resolved = blyte_cli::surfaces_cmd::resolve_tell_folder_with_home(
        "~/proj",
        None,
        Some(home.as_os_str()),
    )
    .unwrap();
    assert_eq!(resolved, proj.canonicalize().unwrap());

    let err_missing = blyte_cli::surfaces_cmd::resolve_tell_folder_with_home(
        &missing.to_string_lossy(),
        None,
        Some(home.as_os_str()),
    )
    .unwrap_err();
    assert!(err_missing.contains("does not exist"), "{err_missing}");

    let err_file = blyte_cli::surfaces_cmd::resolve_tell_folder_with_home(
        &file.to_string_lossy(),
        None,
        Some(home.as_os_str()),
    )
    .unwrap_err();
    assert!(err_file.contains("not a directory"), "{err_file}");
}

#[test]
fn surface_approver_prompts_for_tell_start_and_respects_answer() {
    let dummy_prompts = Arc::new(Mutex::new(Vec::new()));
    let session = Arc::new(blyte_cli::session::Session::start(
        Box::new(RecordingRunner {
            prompts: dummy_prompts,
        }),
        "test-model".to_string(),
    ));
    let folder = PathBuf::from("/tmp/some-target-folder");

    let approver = session.approver();
    let folder_bg = folder.clone();
    let handle = std::thread::spawn(move || {
        blyte_cli::session::approve_start_surface_for_tell(approver.as_ref(), &folder_bg)
    });

    let deadline = Instant::now() + WAIT;
    let approval_id = loop {
        let entries = session.entries_after(0, Duration::from_millis(20));
        if let Some((id, reason)) = entries.iter().find_map(|e| match &e.body {
            EntryBody::ApprovalRequested { id, reason, .. } => Some((id.clone(), reason.clone())),
            _ => None,
        }) {
            assert_eq!(
                reason,
                "Start a detached blyte surface in /tmp/some-target-folder and deliver a message to it"
            );
            break id;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for ApprovalRequested entry"
        );
    };

    session
        .answer_approval(&approval_id, blyte_cli::session::ApprovalAnswer::Yes)
        .expect("answer approval");
    assert!(handle.join().unwrap().is_ok());
}
