use blyte_cli::combine::{CombineRecord, CombineState};
use blyte_cli::http::{serve_until, serve_until_with_timeouts, Request, Response};
use blyte_cli::mcp::McpManager;
use blyte_cli::requests::{RealPublisher, RequestsState};
use blyte_cli::serve::{
    generate_token, route_arc, ActivitySyncWorker, OpenCodes, Surface, TOKEN_HEADER,
};
use blyte_cli::session::{EntryBody, PromptRunner, Session};
use blyte_cli::surface_version::SurfaceRuntimeInfo;
use serde_json::json;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tempfile::TempDir;

const WAIT: Duration = Duration::from_secs(10);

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

struct ParsedHttp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl ParsedHttp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn read_http_response(stream: &mut TcpStream) -> ParsedHttp {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let header_end = loop {
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        let n = stream.read(&mut chunk).expect("read response headers");
        assert!(n > 0, "unexpected EOF reading headers");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..header_end]).expect("utf8 head");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split(' ')
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("numeric status");
    let mut headers = Vec::new();
    let mut content_length = 0usize;
    for line in lines {
        let (k, v) = line.split_once(':').expect("header colon");
        let k = k.trim().to_string();
        let v = v.trim().to_string();
        if k.eq_ignore_ascii_case("content-length") {
            content_length = v.parse().expect("content-length");
        }
        headers.push((k, v));
    }
    let body_start = header_end + 4;
    let total = body_start + content_length;
    while buf.len() < total {
        let n = stream.read(&mut chunk).expect("read response body");
        assert!(n > 0, "unexpected EOF reading body");
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = String::from_utf8(buf[body_start..total].to_vec()).expect("utf8 body");
    ParsedHttp {
        status,
        headers,
        body,
    }
}

fn git(root: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(root)
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .expect("run git");
    assert!(
        out.status.success(),
        "git {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo_with_gate(gate: &str) -> (TempDir, String) {
    let dir = TempDir::new().expect("tempdir");
    let root = dir.path();
    git(root, &["init", "-b", "main"]);
    let cfg_path = root.join(".git/config");
    let mut cfg = std::fs::read_to_string(&cfg_path).unwrap();
    cfg.push_str("\n[user]\n\temail = test@example.com\n\tname = Test User\n");
    std::fs::write(&cfg_path, cfg).unwrap();
    std::fs::write(root.join("README.md"), "init\n").unwrap();
    std::fs::write(
        root.join("blyte.toml"),
        format!("[dispatch]\ngate = {gate:?}\n"),
    )
    .unwrap();
    git(root, &["add", "."]);
    git(root, &["commit", "-m", "init"]);
    let base = git(root, &["rev-parse", "HEAD"]);
    (dir, base)
}

fn make_test_surface(root: PathBuf) -> Arc<Surface> {
    let repo = root
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("repo")
        .to_string();
    let session = Session::start(Box::new(NoopRunner), "test-model".to_string());
    let mcp = Arc::new(McpManager::empty_in(&root));
    Arc::new(Surface {
        surface_id: "s00000000000000bb".to_string(),
        surface_name: repo.clone(),
        root,
        repo,
        session,
        session_id: "sess-perf-test".to_string(),
        started_at: 1_700_000_000,
        runtime: SurfaceRuntimeInfo::current().unwrap(),
        days: 14,
        token: generate_token().unwrap(),
        message_credential: generate_token().unwrap(),
        open_codes: OpenCodes::new(),
        requests: Arc::new(RequestsState::new()),
        publisher: Arc::new(RealPublisher),
        mcp,
        reconcile_lock: Mutex::new(()),
        reconcile_requested: AtomicBool::new(false),
    })
}

#[test]
fn http_keep_alive_reuses_single_tcp_connection_and_honors_close_fallbacks() {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = Arc::clone(&stop);
    let handled = Arc::new(AtomicUsize::new(0));
    let handled_clone = Arc::clone(&handled);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        serve_until(
            listener,
            move || stop_check.load(Ordering::Relaxed),
            move |req| {
                let n = handled_clone.fetch_add(1, Ordering::SeqCst) + 1;
                Response::text(200, &format!("{}:{n}", req.path))
            },
        )
    });

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(WAIT)).expect("timeout");

    for (i, path) in ["/first", "/second", "/third"].iter().enumerate() {
        let raw = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(raw.as_bytes()).expect("write");
        stream.flush().expect("flush");
        let resp = read_http_response(&mut stream);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.header("connection"), Some("keep-alive"));
        assert_eq!(resp.body, format!("{path}:{}", i + 1));
    }
    assert_eq!(handled.load(Ordering::SeqCst), 3);

    let close_req =
        format!("GET /last HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    stream.write_all(close_req.as_bytes()).expect("write close");
    stream.flush().expect("flush close");
    let resp = read_http_response(&mut stream);
    assert_eq!(resp.status, 200);
    assert_eq!(resp.header("connection"), Some("close"));
    assert_eq!(resp.body, "/last:4");
    let mut eof_probe = [0u8; 8];
    assert_eq!(
        stream.read(&mut eof_probe).expect("read eof"),
        0,
        "server must close socket after Connection: close"
    );

    for path in ["/api/reload", "/api/session/stop"] {
        let mut s = TcpStream::connect(("127.0.0.1", port)).expect("connect special");
        s.set_read_timeout(Some(WAIT)).expect("timeout");
        let raw = format!(
            "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
        );
        s.write_all(raw.as_bytes()).expect("write");
        s.flush().expect("flush");
        let r = read_http_response(&mut s);
        assert_eq!(r.status, 200);
        assert_eq!(
            r.header("connection"),
            Some("close"),
            "{path} must force Connection: close"
        );
        assert_eq!(s.read(&mut eof_probe).expect("eof"), 0);
    }

    stop.store(true, Ordering::SeqCst);
    server.join().expect("server thread").expect("serve_until");
}

#[test]
fn serve_until_accepts_without_25ms_jitter_and_shuts_down_promptly() {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = Arc::clone(&stop);
    let stop_from_handler = Arc::clone(&stop);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        serve_until(
            listener,
            move || stop_check.load(Ordering::Relaxed),
            move |req| {
                if req.method == "POST" && req.path == "/api/session/stop" {
                    stop_from_handler.store(true, Ordering::SeqCst);
                }
                Response::text(200, "pong")
            },
        )
    });

    std::thread::sleep(Duration::from_millis(60));

    let mut total_accept_rtt = Duration::ZERO;
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(7));
        let start = Instant::now();
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.set_read_timeout(Some(WAIT)).expect("timeout");
        let req =
            format!("GET /ping HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
        stream.write_all(req.as_bytes()).expect("write");
        stream.flush().expect("flush");
        let resp = read_http_response(&mut stream);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.body, "pong");
        total_accept_rtt += start.elapsed();
    }
    assert!(
        total_accept_rtt < Duration::from_millis(60),
        "10 spaced fresh connections showed accept sleep jitter: {total_accept_rtt:?}"
    );

    let shutdown_start = Instant::now();
    let mut stop_stream = TcpStream::connect(("127.0.0.1", port)).expect("connect stop");
    stop_stream.set_read_timeout(Some(WAIT)).expect("timeout");
    let stop_req = format!(
        "POST /api/session/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
    );
    stop_stream
        .write_all(stop_req.as_bytes())
        .expect("write stop");
    stop_stream.flush().expect("flush stop");
    let stop_resp = read_http_response(&mut stop_stream);
    assert_eq!(stop_resp.status, 200);
    server.join().expect("server join").expect("serve_until");
    let shutdown_elapsed = shutdown_start.elapsed();
    assert!(
        shutdown_elapsed < Duration::from_millis(80),
        "wake-triggered serve_until shutdown took too long: {shutdown_elapsed:?}"
    );
}

#[test]
fn http_keep_alive_idle_timeout_closes_cleanly_and_partial_header_returns_400() {
    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_check = Arc::clone(&stop);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            serve_until_with_timeouts(
                listener,
                move || stop_check.load(Ordering::Relaxed),
                |_| Response::text(200, "ok"),
                Duration::from_millis(300),
                Duration::from_millis(80),
            )
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.set_read_timeout(Some(WAIT)).expect("timeout");
        let req = format!("GET /first HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(req.as_bytes()).expect("write");
        stream.flush().expect("flush");
        let resp = read_http_response(&mut stream);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.header("connection"), Some("keep-alive"));

        let mut buf = [0u8; 64];
        let n = stream.read(&mut buf).expect("read after idle timeout");
        assert_eq!(
            n,
            0,
            "idle keep-alive timeout must close cleanly with EOF, got: {:?}",
            String::from_utf8_lossy(&buf[..n])
        );

        stop.store(true, Ordering::SeqCst);
        server.join().expect("server join").expect("serve_until");
    }

    {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_check = Arc::clone(&stop);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let server = std::thread::spawn(move || {
            serve_until_with_timeouts(
                listener,
                move || stop_check.load(Ordering::Relaxed),
                |_| Response::text(200, "ok"),
                Duration::from_millis(80),
                Duration::from_millis(500),
            )
        });

        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream.set_read_timeout(Some(WAIT)).expect("timeout");
        let req = format!("GET /first HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        stream.write_all(req.as_bytes()).expect("write");
        stream.flush().expect("flush");
        let resp = read_http_response(&mut stream);
        assert_eq!(resp.status, 200);
        assert_eq!(resp.header("connection"), Some("keep-alive"));

        stream
            .write_all(b"GET /partial HTTP/1.1\r\n")
            .expect("write partial");
        stream.flush().expect("flush partial");
        let err_resp = read_http_response(&mut stream);
        assert_eq!(err_resp.status, 400);
        assert_eq!(err_resp.header("connection"), Some("close"));
        assert!(
            err_resp.body.contains("timed out reading request headers"),
            "unexpected 400 body: {}",
            err_resp.body
        );
        let mut eof_probe = [0u8; 8];
        assert_eq!(stream.read(&mut eof_probe).expect("eof after 400"), 0);

        stop.store(true, Ordering::SeqCst);
        server.join().expect("server join").expect("serve_until");
    }
}

#[test]
fn http_1_0_defaults_to_connection_close_and_honors_explicit_keep_alive() {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = Arc::clone(&stop);
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        serve_until(
            listener,
            move || stop_check.load(Ordering::Relaxed),
            |req| Response::text(200, &req.path),
        )
    });

    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream.set_read_timeout(Some(WAIT)).expect("timeout");
    let req = format!("GET /v10-default HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    stream.write_all(req.as_bytes()).expect("write");
    stream.flush().expect("flush");
    let resp = read_http_response(&mut stream);
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, "/v10-default");
    assert_eq!(resp.header("connection"), Some("close"));
    let mut eof_probe = [0u8; 8];
    assert_eq!(
        stream.read(&mut eof_probe).expect("eof"),
        0,
        "HTTP/1.0 without Connection: keep-alive must close socket"
    );

    let mut ka_stream = TcpStream::connect(("127.0.0.1", port)).expect("connect ka");
    ka_stream.set_read_timeout(Some(WAIT)).expect("timeout");
    let ka_req = format!(
        "GET /v10-ka-1 HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\nConnection: keep-alive\r\n\r\n"
    );
    ka_stream.write_all(ka_req.as_bytes()).expect("write ka");
    ka_stream.flush().expect("flush ka");
    let resp1 = read_http_response(&mut ka_stream);
    assert_eq!(resp1.status, 200);
    assert_eq!(resp1.body, "/v10-ka-1");
    assert_eq!(resp1.header("connection"), Some("keep-alive"));

    let req2 = format!("GET /v10-ka-2 HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    ka_stream.write_all(req2.as_bytes()).expect("write req2");
    ka_stream.flush().expect("flush req2");
    let resp2 = read_http_response(&mut ka_stream);
    assert_eq!(resp2.status, 200);
    assert_eq!(resp2.body, "/v10-ka-2");
    assert_eq!(resp2.header("connection"), Some("close"));
    assert_eq!(ka_stream.read(&mut eof_probe).expect("eof2"), 0);

    stop.store(true, Ordering::SeqCst);
    server.join().expect("server join").expect("serve_until");
}

#[test]
fn serve_until_drops_handler_promptly_despite_idle_keep_alive_socket() {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_check = Arc::clone(&stop);
    let stop_from_handler = Arc::clone(&stop);
    let owned_resource = Arc::new(());
    let resource_probe = Arc::downgrade(&owned_resource);
    let handled = Arc::new(AtomicUsize::new(0));
    let handled_in_server = Arc::clone(&handled);

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().expect("addr").port();
    let server = std::thread::spawn(move || {
        serve_until(
            listener,
            move || stop_check.load(Ordering::Relaxed),
            move |req| {
                let _keep_owned = &owned_resource;
                handled_in_server.fetch_add(1, Ordering::SeqCst);
                if req.method == "POST" && req.path == "/api/session/stop" {
                    stop_from_handler.store(true, Ordering::SeqCst);
                }
                Response::text(200, "ok")
            },
        )
    });

    let mut idle_socket = TcpStream::connect(("127.0.0.1", port)).expect("connect idle");
    idle_socket.set_read_timeout(Some(WAIT)).expect("timeout");
    let req = format!("GET /keep-open HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
    idle_socket.write_all(req.as_bytes()).expect("write");
    idle_socket.flush().expect("flush");
    let resp = read_http_response(&mut idle_socket);
    assert_eq!(resp.status, 200);
    assert_eq!(resp.header("connection"), Some("keep-alive"));
    assert!(resource_probe.upgrade().is_some());

    let mut stop_socket = TcpStream::connect(("127.0.0.1", port)).expect("connect stop");
    stop_socket.set_read_timeout(Some(WAIT)).expect("timeout");
    let stop_req = format!(
        "POST /api/session/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Length: 0\r\n\r\n"
    );
    stop_socket.write_all(stop_req.as_bytes()).expect("write");
    stop_socket.flush().expect("flush");
    let stop_resp = read_http_response(&mut stop_socket);
    assert_eq!(stop_resp.status, 200);

    server.join().expect("server join").expect("serve_until");

    assert!(
        resource_probe.upgrade().is_none(),
        "idle keep-alive connection must not retain strong reference to handler after serve_until stops"
    );

    let count_after_stop = handled.load(Ordering::SeqCst);
    let _ = idle_socket.write_all(req.as_bytes());
    let _ = idle_socket.flush();
    let mut probe = [0u8; 16];
    let n = idle_socket.read(&mut probe).unwrap_or(0);
    assert_eq!(n, 0, "idle socket after stop must close cleanly");
    assert_eq!(handled.load(Ordering::SeqCst), count_after_stop);
}

#[test]
fn accept_decision_returns_promptly_while_triggering_combine_in_background() {
    let (repo, base) = init_repo_with_gate("sleep 0.4");
    let root = repo.path();
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();

    git(root, &["checkout", "-b", "wip/BG1", &base]);
    std::fs::write(root.join("bg.txt"), "hello\n").unwrap();
    git(root, &["add", "bg.txt"]);
    git(root, &["commit", "-m", "feat: background combine"]);
    git(root, &["checkout", "main"]);

    let wt_dir = root.join(".wt");
    std::fs::create_dir_all(&wt_dir).unwrap();
    std::fs::write(
        wt_dir.join("BG1.start.json"),
        serde_json::to_string(&json!({
            "id": "BG1",
            "surface": "s00000000000000bb",
            "request": "req-bg-accept",
            "base": "main",
            "base_sha": base,
            "started_at": now,
            "research": false,
            "task": "background combine test"
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(
        wt_dir.join("BG1.json"),
        serde_json::to_string(&json!({
            "id": "BG1",
            "outcome": "verified",
            "branch": "wip/BG1",
            "seconds": 5
        }))
        .unwrap(),
    )
    .unwrap();
    std::fs::write(wt_dir.join("BG1.report.json"), "{\"turns\":1}\n").unwrap();
    std::fs::write(
        wt_dir.join("BG1.checks.json"),
        serde_json::to_string(&json!({
            "flags": ["needs review"],
            "fallbacks": []
        }))
        .unwrap(),
    )
    .unwrap();

    let surface = make_test_surface(root.to_path_buf());

    let held_guard = surface.reconcile_lock.lock().unwrap();

    let start = Instant::now();
    let req = Request {
        method: "POST".to_string(),
        path: "/api/runs/BG1/decision".to_string(),
        query: Vec::new(),
        headers: vec![
            (TOKEN_HEADER.to_string(), surface.token.clone()),
            ("Content-Type".to_string(), "application/json".to_string()),
        ],
        body: serde_json::to_vec(&json!({ "action": "accept", "note": "" })).unwrap(),
    };
    let resp = route_arc(&surface, &req, now);
    let elapsed = start.elapsed();
    assert_eq!(resp.status, 200);
    assert!(
        elapsed < Duration::from_millis(1000),
        "accept decision must return promptly without waiting for combine gate: {elapsed:?}"
    );

    let deadline = Instant::now() + WAIT;
    let rec_path = root.join(".wt/combined/req-bg-accept.json");
    loop {
        if rec_path.exists() {
            let rec: CombineRecord =
                serde_json::from_str(&std::fs::read_to_string(&rec_path).unwrap()).unwrap();
            if rec.state == CombineState::Combined {
                assert_eq!(rec.branch, "blyte/req-bg-accept");
                break;
            }
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for background combine to finish while reconcile_lock is held"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    drop(held_guard);
    surface.join_combine_triggers().unwrap();
    surface.requests.wait_for_idle("req-bg-accept");
}

#[test]
fn is_repository_cached_computes_once_per_surface_and_invalidates_on_git_change() {
    let (repo, _base) = init_repo_with_gate("true");
    let surface = make_test_surface(repo.path().to_path_buf());

    assert!(surface.is_repository_cached().unwrap());
    assert_eq!(surface.repo_probe_count(), 1);
    for _ in 0..10 {
        assert!(surface.is_repository_cached().unwrap());
    }
    assert_eq!(
        surface.repo_probe_count(),
        1,
        "cached is_repository must not re-run git rev-parse while .git is unchanged"
    );

    let plain_tmp = tempfile::tempdir().unwrap();
    let plain_dir = plain_tmp.path().join("plain-folder");
    std::fs::create_dir_all(&plain_dir).unwrap();
    let plain_surface = make_test_surface(plain_dir.clone());

    assert!(!plain_surface.is_repository_cached().unwrap());
    assert_eq!(plain_surface.repo_probe_count(), 1);
    for _ in 0..10 {
        assert!(!plain_surface.is_repository_cached().unwrap());
    }
    assert_eq!(
        plain_surface.repo_probe_count(),
        1,
        "cached non-repo result must not re-run git rev-parse while no .git exists"
    );

    git(&plain_dir, &["init", "-b", "main"]);
    assert!(plain_surface.is_repository_cached().unwrap());
    assert_eq!(plain_surface.repo_probe_count(), 2);
    assert!(plain_surface.is_repository_cached().unwrap());
    assert_eq!(plain_surface.repo_probe_count(), 2);

    let broken_tmp = tempfile::tempdir().unwrap();
    let broken_dir = broken_tmp.path().join("broken-folder");
    std::fs::create_dir_all(&broken_dir).unwrap();
    let broken_surface = make_test_surface(broken_dir.clone());
    assert!(!broken_surface.is_repository_cached().unwrap());
    std::fs::write(broken_dir.join(".git"), "garbage not a gitdir\n").unwrap();
    assert!(broken_surface.is_repository_cached().is_err());
}

#[test]
fn activity_sync_worker_is_non_blocking_coalesces_updates_and_flushes_on_drop() {
    let (started_tx, started_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let release_rx = Mutex::new(release_rx);
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen_worker = Arc::clone(&seen);

    let (worker, handle) = ActivitySyncWorker::start(move |item: String| {
        seen_worker.lock().unwrap().push(item.clone());
        if item == "first" {
            let _ = started_tx.send(());
            let _ = release_rx.lock().unwrap().recv_timeout(WAIT);
        }
    })
    .unwrap();

    handle.push("first".to_string()).unwrap();
    started_rx
        .recv_timeout(WAIT)
        .expect("worker must start first item");

    let push_start = Instant::now();
    handle.push("intermediate-1".to_string()).unwrap();
    handle.push("intermediate-2".to_string()).unwrap();
    handle.push("latest".to_string()).unwrap();
    let push_elapsed = push_start.elapsed();
    assert!(
        push_elapsed < Duration::from_millis(50),
        "push must never block while worker is busy: {push_elapsed:?}"
    );

    release_tx.send(()).expect("release worker");
    worker.finish().unwrap();

    let observed = seen.lock().unwrap().clone();
    assert_eq!(observed, vec!["first".to_string(), "latest".to_string()]);
}
