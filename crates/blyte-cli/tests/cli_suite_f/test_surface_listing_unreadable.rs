use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use blyte_agent::tools::PeerTools;
use blyte_cli::surface_registry::{write_entry, RegistryEntry, SurfaceState};
use blyte_cli::surfaces_cmd::{format_surfaces_table, surfaces_payload};
use blyte_cli::tell::SurfacePeerTools;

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

fn make_entry(id: &str, name: &str, root: &str, port: u16) -> RegistryEntry {
    RegistryEntry {
        id: id.to_string(),
        name: name.to_string(),
        root: PathBuf::from(root),
        branch: Some("main".to_string()),
        pid: std::process::id(),
        port,
        started_at: 100,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    }
}

#[test]
fn payload_lists_unreadable_records() {
    let reg = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let server = MockHealthServer::start("s00000000000000aa");
    let entry = make_entry("s00000000000000aa", "alpha", "/tmp/repo-a", server.port);
    write_entry(reg.path(), &entry).unwrap();
    std::fs::write(reg.path().join("broken.json"), "not json").unwrap();

    let payload = surfaces_payload(reg.path(), state.path(), &entry.id, &[]).unwrap();

    let surfaces = payload["surfaces"].as_array().unwrap();
    assert_eq!(surfaces.len(), 1);
    assert_eq!(surfaces[0]["id"], "s00000000000000aa");
    assert_eq!(surfaces[0]["name"], "alpha");

    let unreadable = payload["unreadable"].as_array().unwrap();
    assert_eq!(unreadable.len(), 1);
    let path = unreadable[0]["path"].as_str().unwrap();
    let reason = unreadable[0]["reason"].as_str().unwrap();
    assert!(path.ends_with("broken.json"), "unexpected path: {path}");
    assert!(!reason.is_empty(), "expected non-empty reason");
}

#[test]
fn payload_unreadable_is_empty_array_when_all_records_read() {
    let reg = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let server = MockHealthServer::start("s00000000000000aa");
    let entry = make_entry("s00000000000000aa", "alpha", "/tmp/repo-a", server.port);
    write_entry(reg.path(), &entry).unwrap();

    let payload = surfaces_payload(reg.path(), state.path(), &entry.id, &[]).unwrap();

    let surfaces = payload["surfaces"].as_array().unwrap();
    assert_eq!(surfaces.len(), 1);
    assert_eq!(surfaces[0]["name"], "alpha");

    let unreadable = payload["unreadable"].as_array().unwrap();
    assert!(unreadable.is_empty());
}

#[test]
fn peer_listing_names_unreadable_records() {
    let reg = tempfile::tempdir().unwrap();
    let server = MockHealthServer::start("s00000000000000aa");
    let entry = make_entry("s00000000000000aa", "alpha", "/tmp/repo-a", server.port);
    write_entry(reg.path(), &entry).unwrap();
    std::fs::write(reg.path().join("broken.json"), "not json").unwrap();

    let tools = SurfacePeerTools {
        registry_dir: reg.path().to_path_buf(),
        state_dir: None,
        surface_id: entry.id.clone(),
        surface_name: entry.name.clone(),
        repository: "repo-a".to_string(),
        root: None,
        approver: None,
        exe: None,
    };

    let output = tools.surfaces().unwrap();
    assert!(output.contains("alpha"), "{output}");
    let skipped_lines: Vec<&str> = output
        .lines()
        .filter(|line| line.starts_with("skipped surface record "))
        .collect();
    assert_eq!(skipped_lines.len(), 1, "{output}");
    assert!(
        skipped_lines[0].contains("broken.json"),
        "expected broken.json in: {}",
        skipped_lines[0]
    );
}

#[test]
fn peer_listing_is_unchanged_when_all_records_read() {
    let reg = tempfile::tempdir().unwrap();
    let server = MockHealthServer::start("s00000000000000aa");
    let entry = make_entry("s00000000000000aa", "alpha", "/tmp/repo-a", server.port);
    write_entry(reg.path(), &entry).unwrap();

    let tools = SurfacePeerTools {
        registry_dir: reg.path().to_path_buf(),
        state_dir: None,
        surface_id: entry.id.clone(),
        surface_name: entry.name.clone(),
        repository: "repo-a".to_string(),
        root: None,
        approver: None,
        exe: None,
    };

    let output = tools.surfaces().unwrap();
    assert!(output.contains("alpha"), "{output}");
    assert!(
        !output
            .lines()
            .any(|line| line.starts_with("skipped surface record")),
        "{output}"
    );
    assert_eq!(
        output,
        format_surfaces_table(&[entry], Some("s00000000000000aa"))
    );
}
