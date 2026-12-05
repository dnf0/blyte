use blyte_cli::update_notice::{check, notice_line, summarize, Cache};

#[test]
fn summarize_extracts_bullets_and_cuts_over_200_chars() {
    let real = "### Feat\n\n- **agent**: nudge, then stop, fix runs that make no progress (#304)\n";
    assert_eq!(
        summarize(real),
        "agent: nudge, then stop, fix runs that make no progress (#304)"
    );
    assert_eq!(summarize("### Feat\n\nno bullets here\n"), "");

    let long_body = format!(
        "### Feat\n\n- **cli**: {}\n- **agent**: {}\n",
        "a".repeat(120),
        "b".repeat(120)
    );
    let cut = summarize(&long_body);
    assert!(cut.ends_with('…'), "expected ellipsis at end: {cut}");
    assert_eq!(cut.chars().count(), 201);

    // Multi-byte UTF-8 character across byte 200 cuts cleanly on a char boundary.
    let multibyte_body = format!("- {}é{}\n", "a".repeat(199), "b".repeat(50));
    let mb_cut = summarize(&multibyte_body);
    assert!(mb_cut.ends_with('…'), "{mb_cut}");
    assert_eq!(mb_cut, format!("{}…", "a".repeat(199)));
}

#[test]
fn notice_line_compares_versions_and_formats_summary() {
    assert_eq!(
        notice_line("0.35.0", "v0.36.0", "x").as_deref(),
        Some("blyte: 0.36.0 is out (you have 0.35.0): x. Run `blyte update`.")
    );
    assert_eq!(
        notice_line("0.35.0", "v0.36.0", "").as_deref(),
        Some("blyte: 0.36.0 is out (you have 0.35.0). Run `blyte update`.")
    );
    assert_eq!(notice_line("0.36.0", "v0.36.0", "x"), None);
    assert_eq!(notice_line("0.37.0", "v0.36.0", "x"), None);
    assert_eq!(notice_line("0.35.0", "not-a-version", "x"), None);
    assert_eq!(notice_line("not-a-version", "v0.36.0", "x"), None);
}

#[test]
fn check_with_no_cache_fetches_writes_cache_and_returns_notice() {
    let dir = tempfile::tempdir().unwrap();
    let lines = check(dir.path(), "0.35.0", 1_000_000, || {
        Ok((
            "v0.36.0".to_string(),
            "### Feat\n\n- **agent**: nudge, then stop, fix runs that make no progress (#304)\n"
                .to_string(),
        ))
    });
    assert_eq!(
        lines,
        vec![
            "blyte: 0.36.0 is out (you have 0.35.0): agent: nudge, then stop, fix runs that make no progress (#304). Run `blyte update`."
        ]
    );
    let saved: Cache = serde_json::from_str(
        &std::fs::read_to_string(dir.path().join("latest-release.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(
        saved,
        Cache {
            checked_at: 1_000_000,
            tag: Some("v0.36.0".to_string()),
            summary: Some(
                "agent: nudge, then stop, fix runs that make no progress (#304)".to_string()
            ),
            error: None,
        }
    );
}

#[test]
fn check_with_fresh_cache_does_not_call_fetch_and_returns_cached_notice() {
    let dir = tempfile::tempdir().unwrap();
    let _ = check(dir.path(), "0.35.0", 1_000_000, || {
        Ok((
            "v0.36.0".to_string(),
            "- **cli**: faster startup\n".to_string(),
        ))
    });

    let lines = check(dir.path(), "0.35.0", 1_000_000 + 3_600, || {
        panic!("fetch must not be called when cache is fresh")
    });
    assert_eq!(
        lines,
        vec!["blyte: 0.36.0 is out (you have 0.35.0): cli: faster startup. Run `blyte update`."]
    );
}

#[test]
fn check_with_stale_cache_and_failing_fetch_reports_error_once_and_keeps_old_tag() {
    let dir = tempfile::tempdir().unwrap();
    let t0 = 1_000_000;
    let _ = check(dir.path(), "0.35.0", t0, || {
        Ok((
            "v0.36.0".to_string(),
            "- **cli**: faster startup\n".to_string(),
        ))
    });

    let stale_now = t0 + 86_400;
    let lines = check(dir.path(), "0.35.0", stale_now, || {
        Err("HTTP 503".to_string())
    });
    assert_eq!(
        lines,
        vec![
            "blyte: could not check for a newer release: HTTP 503",
            "blyte: 0.36.0 is out (you have 0.35.0): cli: faster startup. Run `blyte update`."
        ]
    );

    let lines_later = check(dir.path(), "0.35.0", stale_now + 60, || {
        panic!("fetch must not be called 60s after a failed check")
    });
    assert_eq!(
        lines_later,
        vec!["blyte: 0.36.0 is out (you have 0.35.0): cli: faster startup. Run `blyte update`."]
    );
}

#[test]
fn check_with_same_version_gives_no_lines() {
    let dir = tempfile::tempdir().unwrap();
    let lines = check(dir.path(), "0.36.0", 1_000_000, || {
        Ok((
            "v0.36.0".to_string(),
            "- **cli**: faster startup\n".to_string(),
        ))
    });
    assert!(lines.is_empty(), "expected no lines, got {lines:?}");
}

#[test]
fn check_reports_unexpected_tag() {
    let dir = tempfile::tempdir().unwrap();
    let lines = check(dir.path(), "0.36.0", 1_000_000, || {
        Ok(("nightly".to_string(), String::new()))
    });
    assert_eq!(
        lines,
        vec!["blyte: could not check for a newer release: unexpected tag nightly"]
    );
}

#[test]
fn check_nonblocking_returns_cached_notice_immediately_and_triggers_refresh_only_when_stale() {
    let dir = tempfile::tempdir().unwrap();
    let t0 = 1_000_000;
    let _ = check(dir.path(), "0.35.0", t0, || {
        Ok((
            "v0.36.0".to_string(),
            "- **cli**: cached summary\n".to_string(),
        ))
    });

    let mut spawned = 0;
    let fresh_lines =
        blyte_cli::update_notice::check_nonblocking(dir.path(), "0.35.0", t0 + 100, || {
            spawned += 1;
        });
    assert_eq!(spawned, 0);
    assert_eq!(
        fresh_lines,
        vec!["blyte: 0.36.0 is out (you have 0.35.0): cli: cached summary. Run `blyte update`."]
    );

    let stale_now = t0 + 86_400;
    let stale_lines =
        blyte_cli::update_notice::check_nonblocking(dir.path(), "0.35.0", stale_now, || {
            spawned += 1;
        });
    assert_eq!(spawned, 1);
    assert_eq!(
        stale_lines,
        vec!["blyte: 0.36.0 is out (you have 0.35.0): cli: cached summary. Run `blyte update`."]
    );
}

#[test]
fn short_lived_review_exits_immediately_while_detached_process_refreshes_cache_atomically() {
    use std::io::{Read, Write};

    let state_dir = tempfile::tempdir().unwrap();
    let stale_time = 1_000;
    let _ = check(state_dir.path(), "0.1.0", stale_time, || {
        Ok((
            "v0.2.0".to_string(),
            "- **cli**: stale cached release\n".to_string(),
        ))
    });

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(2)));
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);
        let _ = release_rx.recv_timeout(std::time::Duration::from_secs(5));
        let body = r#"{"tag_name":"v99.0.0","body":"- **cli**: detached refresh\n"}"#;
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
    });

    let started = std::time::Instant::now();
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(["review", "NO_SUCH_RUN"])
        .env("BLYTE_STATE_DIR", state_dir.path())
        .env("BLYTE_UPDATE_API", format!("http://{addr}"))
        .env_remove("BLYTE_NO_UPDATE_CHECK")
        .output()
        .unwrap();
    let elapsed = started.elapsed();
    let _ = release_tx.send(());

    assert!(
        elapsed < std::time::Duration::from_millis(1500),
        "short-lived review blocked for {elapsed:?} instead of returning promptly"
    );
    let _ = out.status;

    server.join().unwrap();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(7);
    loop {
        let (cached_lines, needs_refresh) =
            blyte_cli::update_notice::check_cached(state_dir.path(), "0.1.0", now);
        if !needs_refresh && cached_lines.iter().any(|l| l.contains("99.0.0 is out")) {
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "detached refresh process never updated latest-release.json; got: {cached_lines:?}, needs_refresh={needs_refresh}"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }

    let entries: Vec<String> = std::fs::read_dir(state_dir.path())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        !entries.iter().any(|name| name.contains(".tmp.")),
        "atomic cache write left temp file behind: {entries:?}"
    );
}
