use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use blyte_agent::shell::HARNESS_ENV;
use blyte_cli::cli::SurfaceArgs;
use blyte_cli::repl::ReplConfig;
use blyte_cli::serve::{run_with_front_end_and_runner, run_with_runner, FrontEndContext};
use blyte_cli::session::{EntryBody, PromptRunner};
use blyte_cli::surface_registry::{entry_path, registry_dir, RegistryEntry};

struct RecordingRunner {
    prompts: Arc<Mutex<Vec<String>>>,
}

impl RecordingRunner {
    fn new() -> (Self, Arc<Mutex<Vec<String>>>) {
        let prompts = Arc::new(Mutex::new(Vec::new()));
        (
            Self {
                prompts: Arc::clone(&prompts),
            },
            prompts,
        )
    }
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
            text: format!("echo:{prompt}"),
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

struct IsolatedHome {
    _dir: tempfile::TempDir,
    _env: crate::EnvGuard,
}

impl IsolatedHome {
    fn new() -> Self {
        let base = Path::new(env!("CARGO_TARGET_TMPDIR"));
        std::fs::create_dir_all(base).unwrap();
        let dir = tempfile::tempdir_in(base).unwrap();
        let state = dir.path().join("state");
        let blyte_state = state.join("blyte");
        let mut vars: Vec<(&'static str, Option<&std::ffi::OsStr>)> = vec![
            ("HOME", Some(dir.path().as_os_str())),
            ("XDG_STATE_HOME", Some(state.as_os_str())),
            ("BLYTE_STATE_DIR", Some(blyte_state.as_os_str())),
        ];
        for &name in HARNESS_ENV {
            vars.push((name, None));
        }
        let env = crate::EnvGuard::new(&vars);
        Self {
            _dir: dir,
            _env: env,
        }
    }
}

fn init_git_repo(root: &Path) {
    std::fs::create_dir_all(root).unwrap();
    let status = Command::new("git")
        .args(["init", "-q"])
        .current_dir(root)
        .status()
        .unwrap();
    assert!(status.success());
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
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

fn wait_for_idle(ctx: &FrontEndContext, mut after: u64, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let wait = deadline
            .saturating_duration_since(Instant::now())
            .min(Duration::from_millis(200));
        let entries = ctx.surface.session.entries_after(after, wait);
        for entry in entries {
            after = entry.seq;
            if matches!(entry.body, EntryBody::Idle { .. }) {
                return true;
            }
        }
    }
    false
}

#[test]
fn front_end_submits_prompt_and_returns_exit_code() {
    let _home = IsolatedHome::new();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-submit");
    init_git_repo(&repo);

    let (runner, prompts) = RecordingRunner::new();
    let args = SurfaceArgs::default();
    let cfg = default_repl_config(repo);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stop = Arc::new(AtomicBool::new(false));
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);

    let code = run_with_front_end_and_runner(
        &args,
        cfg,
        &mut out,
        &mut err,
        stop,
        take_interrupt,
        Box::new(runner),
        Box::new(|ctx| {
            let seq = ctx.surface.session.submit("hi", Vec::new()).unwrap();
            assert!(wait_for_idle(&ctx, seq, Duration::from_secs(10)));
            7
        }),
    );

    assert_eq!(code, 7, "stderr={}", String::from_utf8_lossy(&err));
    assert_eq!(*prompts.lock().unwrap(), vec!["hi".to_string()]);
}

#[test]
fn registry_record_exists_during_front_end_and_is_removed_after() {
    let _home = IsolatedHome::new();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-registry");
    init_git_repo(&repo);

    let (runner, _prompts) = RecordingRunner::new();
    let args = SurfaceArgs::default();
    let cfg = default_repl_config(repo);
    let reg_dir = registry_dir().unwrap();
    let reg_dir_bg = reg_dir.clone();
    let seen_id = Arc::new(Mutex::new(None::<String>));
    let seen_id_bg = Arc::clone(&seen_id);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stop = Arc::new(AtomicBool::new(false));
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);

    let code = run_with_front_end_and_runner(
        &args,
        cfg,
        &mut out,
        &mut err,
        stop,
        take_interrupt,
        Box::new(runner),
        Box::new(move |ctx| {
            let path = entry_path(&reg_dir_bg, &ctx.surface.surface_id);
            let raw = std::fs::read_to_string(&path).unwrap();
            let entry: RegistryEntry = serde_json::from_str(&raw).unwrap();
            assert_ne!(entry.port, 0);
            *seen_id_bg.lock().unwrap() = Some(ctx.surface.surface_id.clone());
            0
        }),
    );

    assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&err));
    let surface_id = seen_id.lock().unwrap().clone().unwrap();
    assert!(!entry_path(&reg_dir, &surface_id).exists());
}

#[test]
fn no_open_false_does_not_open_and_prints_surface_address() {
    let _home = IsolatedHome::new();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-no-open");
    init_git_repo(&repo);

    let (runner, _prompts) = RecordingRunner::new();
    let args = SurfaceArgs {
        no_open: false,
        ..SurfaceArgs::default()
    };
    let cfg = default_repl_config(repo);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stop = Arc::new(AtomicBool::new(false));
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);

    let code = run_with_front_end_and_runner(
        &args,
        cfg,
        &mut out,
        &mut err,
        stop,
        take_interrupt,
        Box::new(runner),
        Box::new(|_ctx| 0),
    );

    assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&err));
    let stdout = String::from_utf8_lossy(&out);
    let line = stdout
        .lines()
        .find(|line| line.starts_with("blyte: surface ") && line.contains(" at http://127.0.0.1:"))
        .unwrap_or_else(|| panic!("expected surface address in stdout, got: {stdout:?}"));
    let after_host = line.split("http://127.0.0.1:").nth(1).unwrap();
    let port: u16 = after_host.split('/').next().unwrap().parse().unwrap();
    assert_ne!(port, 0);
}

#[test]
fn external_stop_returns_promptly_with_stopped_page_exit_code() {
    let _home = IsolatedHome::new();
    let page_dir = tempfile::tempdir().unwrap();
    let page_repo = page_dir.path().join("repo-page-stop");
    init_git_repo(&page_repo);
    let (page_runner, _) = RecordingRunner::new();
    let page_stop = Arc::new(AtomicBool::new(true));
    let mut page_out = Vec::new();
    let mut page_err = Vec::new();
    let mut page_opener = |_: &str| {};
    let page_code = run_with_runner(
        &SurfaceArgs {
            no_open: true,
            ..SurfaceArgs::default()
        },
        default_repl_config(page_repo),
        &mut page_out,
        &mut page_err,
        &mut page_opener,
        page_stop,
        Box::new(page_runner),
    );

    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-blocked-front");
    init_git_repo(&repo);
    let (runner, _) = RecordingRunner::new();
    let args = SurfaceArgs::default();
    let cfg = default_repl_config(repo);
    let stop = Arc::new(AtomicBool::new(false));
    let stop_bg = Arc::clone(&stop);
    let out_buf = Arc::new(Mutex::new(Vec::new()));
    let err_buf = Arc::new(Mutex::new(Vec::new()));
    let out_bg = Arc::clone(&out_buf);
    let err_bg = Arc::clone(&err_buf);
    let (started_tx, started_rx) = mpsc::channel::<()>();
    let (_never_tx, never_rx) = mpsc::channel::<()>();
    let (done_tx, done_rx) = mpsc::channel::<i32>();

    let handle = std::thread::spawn(move || {
        let mut out = SharedBuf(out_bg);
        let mut err = SharedBuf(err_bg);
        let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);
        let code = run_with_front_end_and_runner(
            &args,
            cfg,
            &mut out,
            &mut err,
            stop_bg,
            take_interrupt,
            Box::new(runner),
            Box::new(move |_ctx| {
                let _ = started_tx.send(());
                let _ = never_rx.recv();
                99
            }),
        );
        let _ = done_tx.send(code);
    });

    started_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("front end did not start");
    let stopped_at = Instant::now();
    stop.store(true, Ordering::Release);

    let code = done_rx
        .recv_timeout(Duration::from_secs(5))
        .expect("run_with_front_end_and_runner did not return within 5s after stop");
    assert!(stopped_at.elapsed() < Duration::from_secs(5));
    assert_eq!(
        code,
        page_code,
        "stderr={}",
        String::from_utf8_lossy(&err_buf.lock().unwrap())
    );

    handle.join().unwrap();
}

#[test]
fn panicking_front_end_reports_error_and_returns_one() {
    let _home = IsolatedHome::new();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-panic");
    init_git_repo(&repo);

    let (runner, _prompts) = RecordingRunner::new();
    let args = SurfaceArgs::default();
    let cfg = default_repl_config(repo);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stop = Arc::new(AtomicBool::new(false));
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(|| false);

    let code = run_with_front_end_and_runner(
        &args,
        cfg,
        &mut out,
        &mut err,
        stop,
        take_interrupt,
        Box::new(runner),
        Box::new(|_ctx| -> i32 {
            panic!("boom");
        }),
    );

    assert_eq!(code, 1);
    let stderr = String::from_utf8_lossy(&err);
    assert!(
        stderr.contains("blyte: the front end stopped unexpectedly"),
        "expected panic message in stderr, got: {stderr:?}"
    );
}

#[test]
fn front_end_receives_supplied_take_interrupt() {
    let _home = IsolatedHome::new();
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path().join("repo-interrupt");
    init_git_repo(&repo);

    let (runner, _prompts) = RecordingRunner::new();
    let args = SurfaceArgs::default();
    let cfg = default_repl_config(repo);
    let mut out = Vec::new();
    let mut err = Vec::new();
    let stop = Arc::new(AtomicBool::new(false));
    let interrupt = Arc::new(AtomicBool::new(false));
    let interrupt_for_cb = Arc::clone(&interrupt);
    let take_interrupt: Arc<dyn Fn() -> bool + Send + Sync> =
        Arc::new(move || interrupt_for_cb.swap(false, Ordering::AcqRel));
    let interrupt_for_front = Arc::clone(&interrupt);
    let observed = Arc::new(Mutex::new(Vec::<bool>::new()));
    let observed_bg = Arc::clone(&observed);

    let code = run_with_front_end_and_runner(
        &args,
        cfg,
        &mut out,
        &mut err,
        stop,
        take_interrupt,
        Box::new(runner),
        Box::new(move |ctx| {
            let mut readings = Vec::new();
            readings.push((ctx.take_interrupt)());
            interrupt_for_front.store(true, Ordering::Release);
            readings.push((ctx.take_interrupt)());
            readings.push((ctx.take_interrupt)());
            *observed_bg.lock().unwrap() = readings;
            0
        }),
    );

    assert_eq!(code, 0, "stderr={}", String::from_utf8_lossy(&err));
    assert_eq!(*observed.lock().unwrap(), vec![false, true, false]);
}
