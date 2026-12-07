use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use blyte_agent::fs::LocalFs;
use blyte_agent::redact::Redactor;
use blyte_agent::shell::LocalShell;
use blyte_agent::tools;
use blyte_cli::config::RepoConfig;
use blyte_cli::web_tools::{
    extract_and_sanitize_html, filter_search_results, html_to_text, is_blocked_ip,
    parse_duckduckgo_html, web_fetch, web_fetch_with_config, SearchResult, SurfaceWebTools,
    WebFetchConfig, DEFAULT_MAX_OUTPUT_BYTES, DEFAULT_MAX_RAW_BYTES, DEFAULT_TIMEOUT_SECS,
    MAX_SEARCH_MAX_RESULTS,
};
use serde_json::json;

#[test]
fn ssrf_ip_checker_rejects_private_loopback_link_local_cgnat_and_v4_mapped() {
    let blocked = [
        "127.0.0.1",
        "127.255.255.254",
        "10.0.0.1",
        "169.254.169.254",
        "172.16.0.1",
        "172.31.255.255",
        "192.168.1.1",
        "100.64.0.1",
        "100.127.255.254",
        "0.0.0.0",
        "224.0.0.1",
        "255.255.255.255",
        "::1",
        "::",
        "fc00::1",
        "fd12:3456::1",
        "fe80::1",
        "ff02::1",
        "::ffff:169.254.169.254",
        "::ffff:127.0.0.1",
        "::ffff:10.0.0.1",
        "::ffff:192.168.1.1",
        "::ffff:100.64.0.1",
    ];
    for raw in blocked {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(is_blocked_ip(ip), "expected {raw} to be blocked");
    }

    let allowed = [
        "93.184.216.34",
        "1.1.1.1",
        "8.8.8.8",
        "172.15.255.255",
        "172.32.0.1",
        "100.63.255.255",
        "100.128.0.1",
        "2606:2800:220:1:248:1893:25c8:1946",
        "::ffff:93.184.216.34",
    ];
    for raw in allowed {
        let ip: IpAddr = raw.parse().unwrap();
        assert!(!is_blocked_ip(ip), "expected {raw} to be allowed");
    }
}

#[test]
fn web_fetch_rejects_non_https_schemes_and_private_ip_literals() {
    for bad in [
        "http://example.com/docs",
        "file:///etc/passwd",
        "ftp://example.com/file",
        "javascript:alert(1)",
        "https://127.0.0.1/secret",
        "https://10.0.0.1/internal",
        "https://169.254.169.254/latest/meta-data/",
        "https://172.16.0.1/admin",
        "https://192.168.1.1/",
        "https://100.64.0.1/",
        "https://[::1]/",
        "https://[fc00::1]/",
        "https://[fe80::1]/",
        "https://[::ffff:169.254.169.254]/",
    ] {
        let err = web_fetch(bad).expect_err(&format!("expected URL {bad} to be rejected"));
        assert!(
            !err.is_empty(),
            "expected non-empty error for rejected URL {bad}"
        );
    }
}

#[test]
fn html_to_text_strips_blocks_decodes_entities_enforces_cap_and_redacts_secrets() {
    let redactor = Redactor::from_pairs(Vec::new());
    let fake_key = format!("{}{}", "sk-ant-", "testsecret0123456789");
    let raw_html = format!(
        r#"<!doctype html>
<html>
<head>
  <title>Test Page</title>
  <style>body {{ color: red; }} .hidden {{ display: none; }}</style>
  <script>const secret = "ignored"; alert(1);</script>
</head>
<body>
  <noscript>Enable JavaScript</noscript>
  <svg><text>svg-junk</text><path d="M0 0"/></svg>
  <h1>Docs &amp; Guide</h1>
  <p>Use &lt;tool&gt; with &quot;quotes&quot; and &#39;apostrophes&#39;&nbsp;cleanly.</p>
  <p>Leaked key: {fake_key}</p>
</body>
</html>"#
    );

    let text = extract_and_sanitize_html(&raw_html, DEFAULT_MAX_OUTPUT_BYTES, &redactor);
    assert!(text.contains("Docs & Guide"), "text={text}");
    assert!(
        text.contains("Use <tool> with \"quotes\" and 'apostrophes' cleanly."),
        "text={text}"
    );
    assert!(!text.contains("color: red"), "style not stripped: {text}");
    assert!(!text.contains("alert(1)"), "script not stripped: {text}");
    assert!(
        !text.contains("Enable JavaScript"),
        "noscript not stripped: {text}"
    );
    assert!(!text.contains("svg-junk"), "svg not stripped: {text}");
    assert!(!text.contains(&fake_key), "secret must be redacted: {text}");
    assert!(
        text.contains("[redacted"),
        "expected redaction marker: {text}"
    );

    let medium = format!("<p>{}</p>", "M".repeat(40 * 1024));
    let medium_out = extract_and_sanitize_html(&medium, DEFAULT_MAX_OUTPUT_BYTES, &redactor);
    assert!(
        !medium_out.contains("truncated"),
        "40 KiB content should fit within 48 KiB default cap"
    );

    let huge = format!("<p>{}</p>", "A".repeat(64 * 1024));
    let capped = extract_and_sanitize_html(&huge, DEFAULT_MAX_OUTPUT_BYTES, &redactor);
    assert!(
        capped.contains("truncated"),
        "expected truncation notice for >48 KiB content"
    );
    assert!(
        capped.len() < 50 * 1024,
        "expected capped output near 48 KiB, got {} bytes",
        capped.len()
    );
}

#[test]
fn duckduckgo_parser_extracts_titles_unwraps_uddg_filters_domains_and_caps_results() {
    let html = r#"
    <html><body>
      <div class="result">
        <a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fdocs.rs%2Fserde%2Flatest%2F&amp;rut=abc">Serde &amp; Docs</a>
        <a class="result__snippet">Fast serialization in <b>Rust</b>.</a>
      </div>
      <div class="result">
        <a class="result__a" href="https://duckduckgo.com/l/?uddg=https%3A%2F%2Fsub.example.com%2Fguide%3Fa%3D1%26b%3D2">Subdomain Guide</a>
        <div class="result__snippet">Helpful &quot;guide&quot; &amp; notes.</div>
      </div>
      <div class="result">
        <a class="result__a" href="https://other.org/page">Other Org</a>
        <div class="result__snippet">Should be filtered out when allowed_domains is set.</div>
      </div>
      <div class="result">
        <a class="result__a" href="https://example.com/root">Example Root</a>
        <div class="result__snippet">Root domain match.</div>
      </div>
    </body></html>
    "#;

    let parsed = parse_duckduckgo_html(html);
    assert_eq!(parsed.len(), 4);
    assert_eq!(parsed[0].title, "Serde & Docs");
    assert_eq!(parsed[0].url, "https://docs.rs/serde/latest/");
    assert_eq!(parsed[0].snippet, "Fast serialization in Rust.");
    assert_eq!(parsed[1].url, "https://sub.example.com/guide?a=1&b=2");
    assert_eq!(parsed[1].snippet, "Helpful \"guide\" & notes.");

    let filtered = filter_search_results(parsed.clone(), 10, Some(&["example.com".to_string()]));
    assert_eq!(filtered.len(), 2);
    assert_eq!(filtered[0].url, "https://sub.example.com/guide?a=1&b=2");
    assert_eq!(filtered[1].url, "https://example.com/root");

    let capped = filter_search_results(parsed, 2, None);
    assert_eq!(capped.len(), 2);
}

#[test]
fn web_fetch_loopback_handles_html_redirects_and_redirect_limit() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();

    let server = thread::spawn(move || {
        for _ in 0..8 {
            let Ok((mut stream, _)) = listener.accept() else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = stream.read(&mut buf).unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let first_line = req.lines().next().unwrap_or("");
            let path = first_line.split_whitespace().nth(1).unwrap_or("/");
            let resp = if path == "/redirect" {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/final\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            } else if path == "/loop" {
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: http://{addr}/loop\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
                )
            } else {
                let body = "<html><body><script>bad()</script><h1>Final</h1><p>Hello &amp; world</p></body></html>";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
                )
            };
            let _ = stream.write_all(resp.as_bytes());
        }
    });

    let cfg = WebFetchConfig {
        allow_insecure_loopback: true,
        ..WebFetchConfig::default()
    };

    let out =
        web_fetch_with_config(&format!("http://{addr}/redirect"), &cfg, Path::new(".")).unwrap();
    assert!(out.contains("Final"), "out={out}");
    assert!(out.contains("Hello & world"), "out={out}");
    assert!(!out.contains("bad()"), "out={out}");

    let err =
        web_fetch_with_config(&format!("http://{addr}/loop"), &cfg, Path::new(".")).unwrap_err();
    assert!(
        err.to_ascii_lowercase().contains("redirect"),
        "expected redirect limit error, got: {err}"
    );

    let _ = server.join();
}

#[test]
fn surface_config_web_defaults_true_and_parses_false() {
    let default_cfg: RepoConfig = toml::from_str("").unwrap();
    assert!(default_cfg.surface.web);

    let disabled_cfg: RepoConfig = toml::from_str("[surface]\nweb = false\n").unwrap();
    assert!(!disabled_cfg.surface.web);
}

#[test]
fn web_tools_never_exposed_in_implementer_or_research_modes() {
    let enabled_flag = Arc::new(AtomicBool::new(true));
    let access = Arc::new(SurfaceWebTools::new(Arc::clone(&enabled_flag)));
    tools::set_web_tools(Some(access));

    let conv_names: Vec<String> = tools::specs_for_mode(true)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(conv_names.iter().any(|n| n == "web_fetch"));
    assert!(conv_names.iter().any(|n| n == "web_search"));

    let offline_names: Vec<String> = tools::specs_for_mode(false)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(!offline_names.iter().any(|n| n == "web_fetch"));
    assert!(!offline_names.iter().any(|n| n == "web_search"));

    let tmp = tempfile::tempdir().unwrap();
    let shell = LocalShell::new();
    let fs = LocalFs;
    let impl_exec = tools::execute_with_timeout_for_mode(
        tmp.path(),
        &shell,
        &fs,
        "web_fetch",
        &json!({ "url": "https://example.com" }),
        Duration::from_secs(5),
        false,
    );
    assert!(impl_exec.is_error);

    let research_exec = tools::execute_with_timeout_for_mode(
        tmp.path(),
        &shell,
        &fs,
        "web_search",
        &json!({ "query": "rust" }),
        Duration::from_secs(5),
        false,
    );
    assert!(research_exec.is_error);

    enabled_flag.store(false, Ordering::Relaxed);
    let disabled_conv_names: Vec<String> = tools::specs_for_mode(true)
        .unwrap()
        .into_iter()
        .map(|s| s.name)
        .collect();
    assert!(!disabled_conv_names.iter().any(|n| n == "web_fetch"));
    assert!(!disabled_conv_names.iter().any(|n| n == "web_search"));

    let disabled_exec = tools::execute_with_timeout_for_mode(
        tmp.path(),
        &shell,
        &fs,
        "web_fetch",
        &json!({ "url": "https://example.com" }),
        Duration::from_secs(5),
        true,
    );
    assert!(disabled_exec.is_error);

    tools::set_web_tools(None);
}

#[test]
fn html_to_text_terminates_on_unclosed_angle_brackets() {
    assert_eq!(html_to_text("a < b"), "a < b");
    assert_eq!(html_to_text("a < b < c"), "a < b < c");
    assert_eq!(html_to_text("<p>hello <unclosed"), "hello <unclosed");
    assert_eq!(html_to_text("<<<"), "<<<");
    assert_eq!(html_to_text("<"), "<");
}

#[test]
fn web_fetch_and_web_search_fail_when_redactor_root_is_unreadable() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join(".env")).unwrap();

    let cfg = WebFetchConfig {
        allow_insecure_loopback: true,
        ..WebFetchConfig::default()
    };
    let fetch_err = web_fetch_with_config("http://127.0.0.1:9/page", &cfg, tmp.path())
        .expect_err("expected web_fetch to fail when .env cannot be read by Redactor::for_root");
    assert!(
        fetch_err.contains("secret redactor") && fetch_err.contains(".env"),
        "unexpected web_fetch error: {fetch_err}"
    );

    let enabled = Arc::new(AtomicBool::new(true));
    let access = SurfaceWebTools::with_config(enabled, cfg);
    let search_outcome = blyte_agent::tools::WebToolAccess::execute(
        &access,
        "web_search",
        &json!({ "query": "rust" }),
        tmp.path(),
    )
    .expect("expected web_search to be handled");
    assert!(
        search_outcome.is_error,
        "expected web_search to fail when .env cannot be read"
    );
    assert!(
        search_outcome.content.contains("secret redactor")
            && search_outcome.content.contains(".env"),
        "unexpected web_search error: {}",
        search_outcome.content
    );
}

#[test]
fn web_tools_raised_defaults_allow_large_html_pages_and_up_to_20_search_results() {
    assert_eq!(DEFAULT_TIMEOUT_SECS, 30);
    assert_eq!(DEFAULT_MAX_RAW_BYTES, 4 * 1024 * 1024);
    assert_eq!(DEFAULT_MAX_OUTPUT_BYTES, 48 * 1024);
    assert_eq!(MAX_SEARCH_MAX_RESULTS, 20);

    let cfg = WebFetchConfig::default();
    assert_eq!(cfg.timeout, Duration::from_secs(30));
    assert_eq!(cfg.max_raw_bytes, 4 * 1024 * 1024);
    assert_eq!(cfg.max_output_bytes, 48 * 1024);

    let many_results: Vec<SearchResult> = (1..=25)
        .map(|i| SearchResult {
            title: format!("Result {i}"),
            url: format!("https://example.com/item/{i}"),
            snippet: format!("Snippet {i}"),
        })
        .collect();
    assert_eq!(
        filter_search_results(many_results.clone(), 15, None).len(),
        15
    );
    assert_eq!(
        filter_search_results(many_results.clone(), 20, None).len(),
        20
    );
    assert_eq!(filter_search_results(many_results, 50, None).len(), 20);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut buf = [0u8; 2048];
        let _ = stream.read(&mut buf);
        let head_padding = "x".repeat(700 * 1024);
        let body = format!(
            "<html><head><script>{head_padding}</script></head><body><main><h1>Modern Page</h1><p>Reached main past 512 KiB</p></main></body></html>"
        );
        let resp = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        );
        let _ = stream.write_all(resp.as_bytes());
    });

    let loopback_cfg = WebFetchConfig {
        allow_insecure_loopback: true,
        ..WebFetchConfig::default()
    };
    let text = web_fetch_with_config(
        &format!("http://{addr}/page"),
        &loopback_cfg,
        Path::new("."),
    )
    .unwrap();
    server.join().unwrap();

    assert!(text.contains("Modern Page"), "text={text}");
    assert!(text.contains("Reached main past 512 KiB"), "text={text}");
    assert!(!text.contains("source response truncated"), "text={text}");
}
