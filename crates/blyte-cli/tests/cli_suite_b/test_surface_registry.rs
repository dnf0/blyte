use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use blyte_cli::surface_registry::{
    entry_path, find_by_name, first_line, live_entries, read_entries, remove_entry, write_entry,
    RegistryEntry, SurfaceState,
};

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
        let body = format!(r#"{{"surface_id":"{surface_id}"}}"#);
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
                    body.len(),
                    body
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

fn closed_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.local_addr().unwrap().port()
}

fn sample_entry(id: &str, name: &str, port: u16, started_at: u64) -> RegistryEntry {
    RegistryEntry {
        id: id.to_string(),
        name: name.to_string(),
        root: PathBuf::from("/tmp/example-repo"),
        branch: Some("main".to_string()),
        pid: std::process::id(),
        port,
        started_at,
        doing: "idle".to_string(),
        state: SurfaceState::Idle,
        runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),
    }
}

#[test]
fn write_entry_then_read_entries_round_trips_and_sets_mode_0600() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("surfaces");
    let entry = sample_entry("s00000000000000aa", "alpha", 18080, 1_700_000_000);
    write_entry(&dir, &entry).unwrap();

    let listing = read_entries(&dir).unwrap();
    assert_eq!(listing.entries, vec![entry.clone()]);
    assert!(listing.unreadable.is_empty());

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(entry_path(&dir, &entry.id))
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn read_entries_on_missing_directory_is_empty() {
    let tmp = tempfile::tempdir().unwrap();
    let missing = tmp.path().join("does-not-exist");
    let listing = read_entries(&missing).unwrap();
    assert!(listing.entries.is_empty());
    assert!(listing.unreadable.is_empty());
}

#[test]
fn read_entries_ignores_non_json_and_collects_corrupt_json_as_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let entry = sample_entry("s00000000000000aa", "alpha", 18080, 100);
    write_entry(dir, &entry).unwrap();
    std::fs::write(dir.join("x.tmp"), "not json").unwrap();

    let clean = read_entries(dir).unwrap();
    assert_eq!(clean.entries, vec![entry.clone()]);
    assert!(clean.unreadable.is_empty());

    let bad = dir.join("bad.json");
    std::fs::write(&bad, "{").unwrap();
    let listing = read_entries(dir).unwrap();
    assert_eq!(listing.entries, vec![entry]);
    assert_eq!(listing.unreadable.len(), 1);
    assert_eq!(listing.unreadable[0].path, bad);
    assert!(!listing.unreadable[0].reason.is_empty());
    assert!(bad.exists());
}

#[test]
fn read_entries_collects_mismatched_id_as_unreadable_while_keeping_valid_entries() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let valid = sample_entry("s00000000000000cc", "gamma", 18082, 100);
    write_entry(dir, &valid).unwrap();

    let mismatched = sample_entry("s00000000000000bb", "beta", 18081, 200);
    let path = entry_path(dir, "s00000000000000aa");
    std::fs::write(&path, serde_json::to_string_pretty(&mismatched).unwrap()).unwrap();

    let listing = read_entries(dir).unwrap();
    assert_eq!(listing.entries, vec![valid]);
    assert_eq!(listing.unreadable.len(), 1);
    assert_eq!(listing.unreadable[0].path, path);
    assert!(
        listing.unreadable[0].reason.contains("s00000000000000bb"),
        "{:?}",
        listing.unreadable[0]
    );
    assert!(path.exists());
}

#[test]
fn write_entry_rejects_invalid_id_and_name_without_writing() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("surfaces");

    let bad_id = sample_entry("nope", "alpha", 18080, 100);
    assert!(write_entry(&dir, &bad_id).is_err());
    assert!(!dir.exists());

    let bad_name = sample_entry("s00000000000000aa", "a/b", 18080, 100);
    assert!(write_entry(&dir, &bad_name).is_err());
    assert!(!dir.exists());
}

#[test]
fn remove_entry_removes_file_and_is_ok_when_absent() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let entry = sample_entry("s00000000000000aa", "alpha", 18080, 100);
    write_entry(dir, &entry).unwrap();
    assert!(entry_path(dir, &entry.id).exists());

    remove_entry(dir, &entry.id).unwrap();
    assert!(!entry_path(dir, &entry.id).exists());

    remove_entry(dir, &entry.id).unwrap();
}

#[test]
fn live_entries_keeps_live_and_removes_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let live_server = MockHealthServer::start("s00000000000000aa");
    let live = sample_entry("s00000000000000aa", "alpha", live_server.port, 100);
    let stale = sample_entry("s00000000000000bb", "beta", closed_port(), 200);
    write_entry(dir, &live).unwrap();
    write_entry(dir, &stale).unwrap();

    let got = live_entries(dir).unwrap();
    assert_eq!(got.entries, vec![live]);
    assert!(got.unreadable.is_empty());
    assert!(entry_path(dir, "s00000000000000aa").exists());
    assert!(!entry_path(dir, "s00000000000000bb").exists());
}

#[test]
fn live_entries_treats_mismatched_surface_id_listener_as_stale() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let wrong_server = MockHealthServer::start("s00000000000000bb");
    let entry = sample_entry("s00000000000000aa", "alpha", wrong_server.port, 100);
    write_entry(dir, &entry).unwrap();

    let got = live_entries(dir).unwrap();
    assert!(got.entries.is_empty());
    assert!(got.unreadable.is_empty());
    assert!(!entry_path(dir, "s00000000000000aa").exists());
}

#[test]
fn find_by_name_matches_name_or_id_and_errors_on_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let server = MockHealthServer::start("s00000000000000aa");
    let entry = sample_entry("s00000000000000aa", "alpha", server.port, 100);
    write_entry(dir, &entry).unwrap();

    assert_eq!(find_by_name(dir, "alpha").unwrap(), entry);
    assert_eq!(find_by_name(dir, "s00000000000000aa").unwrap(), entry);

    let err = find_by_name(dir, "ghost").unwrap_err();
    assert_eq!(err, "no running surface named ghost");
}

#[test]
fn find_by_name_errors_when_multiple_live_entries_share_a_name() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let server_a = MockHealthServer::start("s00000000000000aa");
    let server_b = MockHealthServer::start("s00000000000000bb");
    let a = sample_entry("s00000000000000aa", "shared", server_a.port, 100);
    let b = sample_entry("s00000000000000bb", "shared", server_b.port, 200);
    write_entry(dir, &a).unwrap();
    write_entry(dir, &b).unwrap();

    let err = find_by_name(dir, "shared").unwrap_err();
    assert_eq!(
        err,
        "more than one running surface is named shared; use an id: s00000000000000aa, s00000000000000bb"
    );
}

#[test]
fn first_line_trims_skips_blanks_and_truncates_by_chars() {
    assert_eq!(first_line("\n\n  fix the parser  \nmore"), "fix the parser");
    let accents = "é".repeat(200);
    let cut = first_line(&accents);
    assert_eq!(cut.chars().count(), 120);
    assert_eq!(cut, "é".repeat(120));
    assert_eq!(first_line("  \n"), "");
}

#[test]
fn read_and_live_entries_collect_missing_or_unknown_state_as_unreadable_without_deleting() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let valid_server = MockHealthServer::start("s00000000000000cc");
    let valid = sample_entry("s00000000000000cc", "gamma", valid_server.port, 100);
    write_entry(dir, &valid).unwrap();

    let missing_path = entry_path(dir, "s00000000000000aa");
    std::fs::write(
        &missing_path,
        r#"{"id":"s00000000000000aa","name":"alpha","root":"/tmp/a","branch":"main","pid":1,"port":18080,"started_at":100,"doing":"idle"}"#,
    )
    .unwrap();

    let read = read_entries(dir).unwrap();
    assert_eq!(read.entries, vec![valid.clone()]);
    assert_eq!(read.unreadable.len(), 1);
    assert_eq!(read.unreadable[0].path, missing_path);
    assert!(
        read.unreadable[0].reason.contains("missing field `state`"),
        "{:?}",
        read.unreadable[0]
    );
    assert!(missing_path.exists());

    let live = live_entries(dir).unwrap();
    assert_eq!(live.entries, vec![valid.clone()]);
    assert_eq!(live.unreadable.len(), 1);
    assert_eq!(live.unreadable[0].path, missing_path);
    assert!(
        live.unreadable[0].reason.contains("missing field `state`"),
        "{:?}",
        live.unreadable[0]
    );
    assert!(missing_path.exists());
    std::fs::remove_file(&missing_path).unwrap();

    let bad_state_path = entry_path(dir, "s00000000000000bb");
    std::fs::write(
        &bad_state_path,
        r#"{"id":"s00000000000000bb","name":"beta","root":"/tmp/b","branch":"main","pid":1,"port":18081,"started_at":100,"doing":"idle","state":"x"}"#,
    )
    .unwrap();
    let read_bad = read_entries(dir).unwrap();
    assert_eq!(read_bad.entries, vec![valid.clone()]);
    assert_eq!(read_bad.unreadable.len(), 1);
    assert_eq!(read_bad.unreadable[0].path, bad_state_path);
    assert!(!read_bad.unreadable[0].reason.is_empty());
    assert!(bad_state_path.exists());

    let live_bad = live_entries(dir).unwrap();
    assert_eq!(live_bad.entries, vec![valid]);
    assert_eq!(live_bad.unreadable.len(), 1);
    assert_eq!(live_bad.unreadable[0].path, bad_state_path);
    assert!(bad_state_path.exists());
}

#[test]
fn find_by_name_succeeds_for_valid_and_names_unreadable_paths_when_unknown() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let server = MockHealthServer::start("s00000000000000aa");
    let valid = sample_entry("s00000000000000aa", "alpha", server.port, 100);
    write_entry(dir, &valid).unwrap();

    let unreadable_path = entry_path(dir, "s00000000000000bb");
    std::fs::write(
        &unreadable_path,
        r#"{"id":"s00000000000000bb","name":"beta","root":"/tmp/b","branch":"main","pid":1,"port":18081,"started_at":200,"doing":"idle"}"#,
    )
    .unwrap();

    assert_eq!(find_by_name(dir, "alpha").unwrap(), valid);
    assert!(unreadable_path.exists());

    let err = find_by_name(dir, "ghost").unwrap_err();
    assert!(err.starts_with("no running surface named ghost"), "{err}");
    assert!(
        err.contains(&unreadable_path.display().to_string()),
        "{err}"
    );
    assert!(unreadable_path.exists());
}

#[test]
fn read_entries_returns_hard_error_on_io_failure() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let dir_named_json = dir.join("not-a-file.json");
    std::fs::create_dir(&dir_named_json).unwrap();

    let err = read_entries(dir).unwrap_err();
    assert!(err.contains(&dir_named_json.display().to_string()), "{err}");

    let file_as_dir = tmp.path().join("not-a-dir");
    std::fs::write(&file_as_dir, "x").unwrap();
    let dir_err = read_entries(&file_as_dir).unwrap_err();
    assert!(
        dir_err.contains(&file_as_dir.display().to_string()),
        "{dir_err}"
    );
}

#[test]
fn surface_state_serializes_as_lowercase_words() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for (idx, (state, word)) in [
        (SurfaceState::Idle, "idle"),
        (SurfaceState::Working, "working"),
        (SurfaceState::Approval, "approval"),
        (SurfaceState::Replied, "replied"),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("s00000000000000a{idx}");
        let mut entry = sample_entry(
            &id,
            &format!("s{idx}"),
            18080 + idx as u16,
            100 + idx as u64,
        );
        entry.state = state;
        write_entry(dir, &entry).unwrap();
        let raw = std::fs::read_to_string(entry_path(dir, &id)).unwrap();
        let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(v["state"], word);
    }
    let listing = read_entries(dir).unwrap();
    assert_eq!(listing.entries.len(), 4);
    assert!(listing.unreadable.is_empty());
}
