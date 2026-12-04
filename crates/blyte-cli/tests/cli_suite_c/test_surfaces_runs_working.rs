use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use blyte_cli::surface_registry::{write_entry, RegistryEntry, SurfaceState};
use blyte_cli::surfaces_cmd::run_surfaces;

struct MockHealthServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockHealthServer {
    fn start(surface_id: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let health_body = format!(r#"{{"surface_id":"{surface_id}"}}"#);
        let handle = thread::spawn(move || {
            for stream in listener.incoming() {
                if stop_bg.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(mut stream) = stream else {
                    break;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
                let mut req = Vec::new();
                let mut buf = [0u8; 512];
                while !req.windows(4).any(|w| w == b"\r\n\r\n") {
                    match stream.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => req.extend_from_slice(&buf[..n]),
                    }
                }
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    health_body.len(),
                    health_body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });
        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }
}

impl Drop for MockHealthServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn init_git_repo(root: &Path) {
    std::fs::create_dir_all(root.join(".git")).unwrap();
}

fn add_running_run(repo: &Path, id: &str, started_at: u64) {
    let wt = repo.join(".wt");
    std::fs::create_dir_all(&wt).unwrap();
    let me = std::process::id();
    std::fs::write(
        wt.join(format!("{id}.start.json")),
        format!(r#"{{"id":"{id}","pid":{me},"started_at":{started_at}}}"#),
    )
    .unwrap();
    std::fs::write(wt.join(format!("{id}.log")), "[Turn 1] \n").unwrap();
}

fn make_entry(
    id: &str,
    name: &str,
    root: PathBuf,
    port: u16,
    started_at: u64,
    state: SurfaceState,
) -> RegistryEntry {
    RegistryEntry {
        id: id.to_string(),
        name: name.to_string(),
        root,
        branch: Some("main".to_string()),
        pid: std::process::id(),
        port,
        started_at,
        doing: if state == SurfaceState::Idle {
            "idle".to_string()
        } else {
            "implementing".to_string()
        },
        state,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    }
}

#[test]
fn idle_surface_with_one_running_run_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let repo = tmp.path().join("repo-one");
    init_git_repo(&repo);
    add_running_run(&repo, "R1", now() - 60);

    let server = MockHealthServer::start("s00000000000000a1");
    let entry = make_entry(
        "s00000000000000a1",
        "alpha",
        repo,
        server.port,
        100,
        SurfaceState::Idle,
    );
    write_entry(&reg_dir, &entry).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, false, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let stdout = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    let version = blyte_cli::surface_version::CURRENT_VERSION;
    let ver_w = version.chars().count().max("VERSION".len());
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(
        lines[0],
        format!(
            "NAME   REPOSITORY  BRANCH  {:<ver_w$}  STATE                 DOING",
            "VERSION"
        )
    );
    assert_eq!(
        lines[1],
        format!("alpha  repo-one    main    {version:<ver_w$}  idle (1 run working)  idle")
    );
}

#[test]
fn idle_surface_with_two_running_runs_says_so() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let repo = tmp.path().join("repo-two");
    init_git_repo(&repo);
    let t = now();
    add_running_run(&repo, "R1", t - 120);
    add_running_run(&repo, "R2", t - 60);

    let server = MockHealthServer::start("s00000000000000a2");
    let entry = make_entry(
        "s00000000000000a2",
        "beta",
        repo,
        server.port,
        100,
        SurfaceState::Idle,
    );
    write_entry(&reg_dir, &entry).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, false, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let stdout = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    let version = blyte_cli::surface_version::CURRENT_VERSION;
    let ver_w = version.chars().count().max("VERSION".len());
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(
        lines[0],
        format!(
            "NAME  REPOSITORY  BRANCH  {:<ver_w$}  STATE                  DOING",
            "VERSION"
        )
    );
    assert_eq!(
        lines[1],
        format!("beta  repo-two    main    {version:<ver_w$}  idle (2 runs working)  idle")
    );
}

#[test]
fn idle_surface_with_no_runs_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let repo = tmp.path().join("repo-zero");
    init_git_repo(&repo);

    let server = MockHealthServer::start("s00000000000000a3");
    let entry = make_entry(
        "s00000000000000a3",
        "gamma",
        repo,
        server.port,
        100,
        SurfaceState::Idle,
    );
    write_entry(&reg_dir, &entry).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, false, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let stdout = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    let version = blyte_cli::surface_version::CURRENT_VERSION;
    let ver_w = version.chars().count().max("VERSION".len());
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(
        lines[0],
        format!(
            "NAME   REPOSITORY  BRANCH  {:<ver_w$}  STATE  DOING",
            "VERSION"
        )
    );
    assert_eq!(
        lines[1],
        format!("gamma  repo-zero   main    {version:<ver_w$}  idle   idle")
    );
}

#[test]
fn working_surface_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let repo = tmp.path().join("repo-work");
    init_git_repo(&repo);
    let t = now();
    add_running_run(&repo, "R1", t - 120);
    add_running_run(&repo, "R2", t - 60);

    let server = MockHealthServer::start("s00000000000000a4");
    let entry = make_entry(
        "s00000000000000a4",
        "delta",
        repo,
        server.port,
        100,
        SurfaceState::Working,
    );
    write_entry(&reg_dir, &entry).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, false, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let stdout = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    let version = blyte_cli::surface_version::CURRENT_VERSION;
    let ver_w = version.chars().count().max("VERSION".len());
    assert_eq!(lines.len(), 2, "{stdout}");
    assert_eq!(
        lines[0],
        format!(
            "NAME   REPOSITORY  BRANCH  {:<ver_w$}  STATE    DOING",
            "VERSION"
        )
    );
    assert_eq!(
        lines[1],
        format!("delta  repo-work   main    {version:<ver_w$}  working  implementing")
    );
}

#[test]
fn missing_root_names_the_error_and_keeps_other_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let missing = tmp.path().join("vanished-repo");
    let healthy = tmp.path().join("healthy-repo");
    init_git_repo(&healthy);
    add_running_run(&healthy, "R1", now() - 60);

    let server_missing = MockHealthServer::start("s00000000000000b1");
    let server_healthy = MockHealthServer::start("s00000000000000b2");
    let entry_missing = make_entry(
        "s00000000000000b1",
        "broken",
        missing.clone(),
        server_missing.port,
        100,
        SurfaceState::Idle,
    );
    let entry_healthy = make_entry(
        "s00000000000000b2",
        "ok",
        healthy,
        server_healthy.port,
        200,
        SurfaceState::Idle,
    );
    write_entry(&reg_dir, &entry_missing).unwrap();
    write_entry(&reg_dir, &entry_healthy).unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, false, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let stdout = String::from_utf8(out).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 3, "{stdout}");
    assert!(
        lines[1].contains("broken"),
        "expected broken row, got: {stdout}"
    );
    assert!(
        lines[1].contains(&format!(
            "idle (runs unknown: not a directory: {})",
            missing.display()
        )),
        "expected runs unknown with error, got: {}",
        lines[1]
    );
    assert!(
        lines[2].contains("ok") && lines[2].contains("idle (1 run working)"),
        "expected healthy row unaffected, got: {}",
        lines[2]
    );
}

#[test]
fn json_carries_runs_working() {
    let tmp = tempfile::tempdir().unwrap();
    let reg_dir = tmp.path().join("surfaces");
    let t = now();

    let repo_idle = tmp.path().join("repo-idle");
    init_git_repo(&repo_idle);
    add_running_run(&repo_idle, "I1", t - 120);
    add_running_run(&repo_idle, "I2", t - 60);

    let repo_working = tmp.path().join("repo-working");
    init_git_repo(&repo_working);
    add_running_run(&repo_working, "W1", t - 60);

    let missing = tmp.path().join("repo-missing");

    let s1 = MockHealthServer::start("s00000000000000c1");
    let s2 = MockHealthServer::start("s00000000000000c2");
    let s3 = MockHealthServer::start("s00000000000000c3");

    write_entry(
        &reg_dir,
        &make_entry(
            "s00000000000000c1",
            "idle-surf",
            repo_idle,
            s1.port,
            100,
            SurfaceState::Idle,
        ),
    )
    .unwrap();
    write_entry(
        &reg_dir,
        &make_entry(
            "s00000000000000c2",
            "working-surf",
            repo_working,
            s2.port,
            200,
            SurfaceState::Working,
        ),
    )
    .unwrap();
    write_entry(
        &reg_dir,
        &make_entry(
            "s00000000000000c3",
            "missing-surf",
            missing.clone(),
            s3.port,
            300,
            SurfaceState::Idle,
        ),
    )
    .unwrap();

    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_surfaces(&reg_dir, true, &mut out, &mut err);
    assert_eq!(code, 0);
    assert!(err.is_empty());

    let parsed: Vec<serde_json::Value> = serde_json::from_slice(&out).unwrap();
    assert_eq!(parsed.len(), 3);

    assert_eq!(parsed[0]["name"], "idle-surf");
    assert_eq!(parsed[0]["runs_working"], 2);
    assert!(parsed[0].get("runs_error").is_none());

    assert_eq!(parsed[1]["name"], "working-surf");
    assert_eq!(parsed[1]["state"], "working");
    assert_eq!(parsed[1]["runs_working"], 1);
    assert!(parsed[1].get("runs_error").is_none());

    assert_eq!(parsed[2]["name"], "missing-surf");
    assert!(parsed[2].get("runs_working").is_some());
    assert!(parsed[2]["runs_working"].is_null());
    let runs_err = parsed[2]["runs_error"]
        .as_str()
        .expect("runs_error must be a string when runs cannot be read");
    assert!(
        runs_err.contains(&missing.display().to_string()),
        "got: {runs_err}"
    );
}
