//! Research is a dispatch: a scratch workspace under .wt/, a report gate, a `research` tag
//! (2026-10-01).

use std::path::Path;
use std::process::Command;

use blyte_cli::dispatch::{unreadable_paths_for_research, wrap_research, RESEARCH_RULES};

fn git(dir: &Path, args: &[&str]) {
    let ok = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(args)
        .current_dir(dir)
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

fn blyte(dir: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(dir)
        .env("XDG_CONFIG_HOME", dir.join(".xdg-config"))
        .env_remove("BLYTE_CONFIG")
        .env("BLYTE_STATE_DIR", dir.join(".state"))
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap()
}

#[test]
fn the_research_prompt_is_read_only_and_names_the_code() {
    let p = wrap_research("  How is the gate run?\n", Path::new("/repo/x"));
    assert!(p.starts_with("READ-ONLY RESEARCH TASK. The code to research is under /repo/x"));
    assert!(p.contains("How is the gate run?"));
    assert!(p.ends_with(RESEARCH_RULES));
    assert!(RESEARCH_RULES.contains("report.md"));
}

#[test]
fn a_research_dispatch_uses_a_scratch_repository_and_a_report_gate() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("f.txt"), "a\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "i", "--no-gpg-sign"]);
    std::fs::write(r.join("q.md"), "Where is f.txt written?\n").unwrap();

    // No key: the run fails fast, after the workspace and start file exist.
    let out = blyte(
        r,
        &[
            "dispatch",
            "Q1",
            "q.md",
            "--research",
            "--no-brief-check",
            "--sandbox",
            "off",
        ],
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON summary");
    assert_eq!(v["gate_source"], "research");
    assert!(v["research_report"].is_null());
    let scratch = r.join(".wt/Q1");
    assert!(
        scratch.join(".git").is_dir(),
        "a scratch repository of its own"
    );
    let wts = Command::new("git")
        .args(["worktree", "list"])
        .current_dir(r)
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&wts.stdout).lines().count(),
        1,
        "not a worktree"
    );
    let start: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(r.join(".wt/Q1.start.json")).unwrap())
            .unwrap();
    assert!(start["tags"]
        .as_array()
        .unwrap()
        .iter()
        .any(|t| t == "research"));
    assert_eq!(start["research"], true);
    assert_eq!(std::fs::read_to_string(r.join("f.txt")).unwrap(), "a\n");

    // The same id again is a clash; --research with --gate is a usage error.
    assert_eq!(
        blyte(
            r,
            &[
                "dispatch",
                "Q1",
                "q.md",
                "--research",
                "--no-brief-check",
                "--sandbox",
                "off"
            ]
        )
        .status
        .code(),
        Some(2)
    );
    assert_eq!(
        blyte(
            r,
            &["dispatch", "Q2", "q.md", "--research", "--gate", "true"]
        )
        .status
        .code(),
        Some(2)
    );
}

fn read_http_body(stream: &mut std::net::TcpStream) -> String {
    use std::io::Read;
    let mut buf = vec![0u8; 65536];
    let mut got = Vec::new();
    let mut header_end = None;
    let mut content_len = 0usize;
    loop {
        let n = stream.read(&mut buf).unwrap_or(0);
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
        if header_end.is_none() {
            let text = String::from_utf8_lossy(&got);
            if let Some(i) = text.find("\r\n\r\n") {
                header_end = Some(i + 4);
                content_len = text[..i]
                    .lines()
                    .find_map(|l| {
                        l.to_ascii_lowercase()
                            .strip_prefix("content-length:")
                            .map(|v| v.trim().parse::<usize>().unwrap_or(0))
                    })
                    .unwrap_or(0);
            }
        }
        if let Some(end) = header_end {
            if got.len() >= end + content_len {
                break;
            }
        }
    }
    match header_end {
        Some(end) => String::from_utf8_lossy(&got[end..]).into_owned(),
        None => String::new(),
    }
}

fn start_report_writing_mock_server() -> u16 {
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let turn = AtomicUsize::new(0);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let _ = read_http_body(&mut stream);
            let t = turn.fetch_add(1, Ordering::SeqCst);
            let body = if t == 0 {
                let args = serde_json::json!({
                    "command": "printf '# Findings\\n\\nReport body.\\n' > report.md"
                })
                .to_string();
                serde_json::json!({
                    "id": "r-tool",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": "",
                            "tool_calls": [{
                                "id": "call_1",
                                "type": "function",
                                "function": {
                                    "name": "bash",
                                    "arguments": args,
                                }
                            }]
                        },
                        "finish_reason": "tool_calls",
                    }],
                    "usage": {
                        "prompt_tokens": 100,
                        "completion_tokens": 50,
                        "total_tokens": 150,
                    }
                })
                .to_string()
            } else {
                serde_json::json!({
                    "id": "r-done",
                    "object": "chat.completion",
                    "choices": [{
                        "index": 0,
                        "message": {
                            "role": "assistant",
                            "content": "wrote report.md",
                        },
                        "finish_reason": "stop",
                    }],
                    "usage": {
                        "prompt_tokens": 100,
                        "completion_tokens": 20,
                        "total_tokens": 120,
                    }
                })
                .to_string()
            };
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    port
}

#[test]
fn research_run_with_report_to_parent_as_file_errors_and_leaves_scratch_report() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path().join("repo");
    let home = d.path().join("home");
    std::fs::create_dir_all(&r).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    git(&r, &["init", "-q"]);
    std::fs::write(r.join("f.txt"), "a\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-qm", "i", "--no-gpg-sign"]);
    std::fs::write(r.join("q.md"), "Where is f.txt written?\n").unwrap();

    let blocking_file = d.path().join("not_a_dir");
    std::fs::write(&blocking_file, "blocker").unwrap();
    let report_to = blocking_file.join("out.md");

    let port = start_report_writing_mock_server();
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args([
            "dispatch",
            "RERR",
            "q.md",
            "--research",
            "--no-brief-check",
            "--sandbox",
            "off",
            "--report-to",
            report_to.to_str().unwrap(),
        ])
        .current_dir(&r)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("BLYTE_STATE_DIR", home.join("state"))
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .env("BLYTE_GATE_SLOT_DIR", home.join("slots"))
        .env("BLYTE_GATE_SLOTS", "16")
        .env("BLYTE_ENV_FILE", "")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_HOST")
        .env_remove("OLLAMA_API_KEY")
        .env("OPENAI_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("BLYTE_MODEL", "openai/gemini-3.8-flash")
        .output()
        .unwrap();

    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON summary");
    assert_eq!(summary["outcome"].as_str(), Some("error"), "{summary}");
    let err_msg = summary["error"].as_str().expect("error message");
    assert!(
        err_msg.contains(&report_to.display().to_string()),
        "error should name destination path: {err_msg}"
    );
    let scratch_report = r.join(".wt/RERR/report.md");
    assert!(
        scratch_report.exists(),
        "scratch report should stay in place"
    );
    assert!(
        std::fs::read_to_string(&scratch_report)
            .unwrap()
            .contains("Report body."),
        "scratch report content preserved"
    );
}

fn sandbox_can_apply_here() -> bool {
    let probe = tempfile::tempdir().unwrap();
    let Ok(sb) = blyte_agent::sandbox::default_sandbox_net(probe.path(), &[], true) else {
        return false;
    };
    let sh = blyte_agent::shell::LocalShell::sandboxed(sb.profile).with_tmpdir(sb.tmpdir);
    use blyte_agent::shell::Shell;
    let Ok(res) = sh.exec("true", probe.path(), std::time::Duration::from_secs(10)) else {
        return false;
    };
    res.exit_code == 0
}

fn start_scripted_server(
    turns: Vec<serde_json::Value>,
) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::Write;
    use std::net::TcpListener;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let reqs_bg = Arc::clone(&requests);
    let idx = AtomicUsize::new(0);
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let req = read_http_body(&mut stream);
            reqs_bg.lock().unwrap().push(req);
            let i = idx.fetch_add(1, Ordering::SeqCst);
            let msg = turns
                .get(i)
                .or_else(|| turns.last())
                .expect("at least one turn")
                .clone();
            let body = msg.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    (port, requests)
}

fn tool_call_turn(call_id: &str, name: &str, args: serde_json::Value) -> serde_json::Value {
    serde_json::json!({
        "id": format!("resp-{call_id}"),
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": "",
                "tool_calls": [{
                    "id": call_id,
                    "type": "function",
                    "function": {
                        "name": name,
                        "arguments": args.to_string(),
                    }
                }]
            },
            "finish_reason": "tool_calls",
        }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 50,
            "total_tokens": 150,
        }
    })
}

fn finish_turn(content: &str) -> serde_json::Value {
    serde_json::json!({
        "id": "resp-done",
        "object": "chat.completion",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "content": content,
            },
            "finish_reason": "stop",
        }],
        "usage": {
            "prompt_tokens": 100,
            "completion_tokens": 20,
            "total_tokens": 120,
        }
    })
}

#[test]
fn research_dispatch_reads_and_cites_wt_scratch_while_isolating_other_wt_and_outside() {
    let tmp_base = Path::new(env!("CARGO_TARGET_TMPDIR"));
    std::fs::create_dir_all(tmp_base).unwrap();
    let d = tempfile::tempdir_in(tmp_base).unwrap();
    let r = d.path().join("repo");
    let home = d.path().join("home");
    let outside = d.path().join("outside");
    let scratch = r.join(".wt/scratch/fixture");
    let surfaces = r.join(".wt/surfaces/s0000000000000001");
    for dir in [&r, &home, &outside, &scratch, &surfaces] {
        std::fs::create_dir_all(dir).unwrap();
    }

    git(&r, &["init", "-q"]);
    std::fs::write(r.join(".gitignore"), ".wt/\n").unwrap();
    std::fs::write(r.join("f.txt"), "base\n").unwrap();
    git(&r, &["add", "."]);
    git(&r, &["commit", "-qm", "init", "--no-gpg-sign"]);

    let bench_file = scratch.join("bench.rs");
    let surface_file = surfaces.join("entries.jsonl");
    let other_log = r.join(".wt/OTHER.log");
    let outside_file = outside.join("secret.txt");
    std::fs::write(&bench_file, "pub fn bench_value() -> u32 { 99 }\n").unwrap();
    std::fs::write(&surface_file, "SURFACE_SECRET_DO_NOT_LEAK\n").unwrap();
    std::fs::write(&other_log, "OTHER_LOG_SECRET_DO_NOT_LEAK\n").unwrap();
    std::fs::write(&outside_file, "OUTSIDE_SECRET_DO_NOT_LEAK\n").unwrap();

    let bench_canon = bench_file.canonicalize().unwrap();
    let surface_canon = surface_file.canonicalize().unwrap();
    let other_log_canon = other_log.canonicalize().unwrap();
    let outside_canon = outside_file.canonicalize().unwrap();

    assert!(
        unreadable_paths_for_research(
            &format!("Inspect {}", bench_canon.display()),
            std::slice::from_ref(&r),
        )
        .is_empty(),
        ".wt/scratch path must be readable in research pre-flight path check"
    );
    for blocked in [&surface_canon, &other_log_canon, &outside_canon] {
        let bad = unreadable_paths_for_research(
            &format!("Inspect {}", blocked.display()),
            std::slice::from_ref(&r),
        );
        assert_eq!(
            bad,
            vec![blocked.clone()],
            "{} must be flagged unreadable",
            blocked.display()
        );
    }

    let question = r.join("q.md");
    std::fs::write(
        &question,
        format!(
            "# Question: Benchmark fixture value\n\n## Objective\nFind bench_value.\n\n## Start from\n{}\n\n## Out of scope\nNothing else.\n\n## Answer format\nQuote the function.\n",
            bench_canon.display()
        ),
    )
    .unwrap();

    let use_sandbox = sandbox_can_apply_here();
    let mut turns = vec![
        tool_call_turn(
            "call_read_scratch",
            "read",
            serde_json::json!({ "path": bench_canon.display().to_string() }),
        ),
        tool_call_turn(
            "call_read_surface",
            "read",
            serde_json::json!({ "path": surface_canon.display().to_string() }),
        ),
        tool_call_turn(
            "call_read_outside",
            "read",
            serde_json::json!({ "path": outside_canon.display().to_string() }),
        ),
    ];
    if use_sandbox {
        turns.push(tool_call_turn(
            "call_bash_scratch",
            "bash",
            serde_json::json!({ "command": format!("cat '{}'", bench_canon.display()) }),
        ));
        turns.push(tool_call_turn(
            "call_bash_surface",
            "bash",
            serde_json::json!({ "command": format!("cat '{}'", surface_canon.display()) }),
        ));
    }
    turns.push(tool_call_turn(
        "call_write_report",
        "write",
        serde_json::json!({
            "path": "report.md",
            "content": format!(
                "# Findings\n\n`{}:1` defines `bench_value`:\n\n<<quote {}:1-1>>\n",
                bench_canon.display(),
                bench_canon.display(),
            ),
        }),
    ));
    turns.push(finish_turn("wrote report.md"));

    let (port, requests) = start_scripted_server(turns);
    let sandbox_arg = if use_sandbox { "on" } else { "off" };
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args([
            "dispatch",
            "RSCRATCH",
            question.to_str().unwrap(),
            "--research",
            "--sandbox",
            sandbox_arg,
        ])
        .current_dir(&r)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("BLYTE_STATE_DIR", home.join("state"))
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env("BLYTE_NO_KEEP_AWAKE", "1")
        .env("BLYTE_USAGE_LOG", "off")
        .env("BLYTE_GATE_SLOT_DIR", home.join("slots"))
        .env("BLYTE_GATE_SLOTS", "16")
        .env("BLYTE_ENV_FILE", "")
        .env_remove("BLYTE_MODEL_SHELL")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("OPENROUTER_API_KEY")
        .env_remove("OLLAMA_HOST")
        .env_remove("OLLAMA_API_KEY")
        .env("OPENAI_BASE_URL", format!("http://127.0.0.1:{port}/v1"))
        .env("OPENAI_API_KEY", "test")
        .env("BLYTE_MODEL", "openai/gemini-3.8-flash")
        .output()
        .unwrap();

    assert_eq!(
        out.status.code(),
        Some(0),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let summary: serde_json::Value = serde_json::from_slice(&out.stdout).expect("JSON summary");
    assert_eq!(summary["outcome"].as_str(), Some("verified"), "{summary}");

    let report = std::fs::read_to_string(r.join(".wt/RSCRATCH.report.md")).unwrap();
    assert!(
        report.contains("pub fn bench_value() -> u32 { 99 }"),
        "verified report must include expanded quote from .wt/scratch: {report}"
    );
    assert!(
        !report.starts_with("> **Not verified.**"),
        "report must be verified: {report}"
    );

    let recorded = requests.lock().unwrap();
    for (idx, body) in recorded.iter().enumerate() {
        assert!(
            !body.contains("SURFACE_SECRET_DO_NOT_LEAK"),
            "turn {idx} leaked .wt/surfaces secret: {body}"
        );
        assert!(
            !body.contains("OUTSIDE_SECRET_DO_NOT_LEAK"),
            "turn {idx} leaked outside-repo secret: {body}"
        );
    }

    std::fs::remove_dir_all(&surfaces).unwrap();
    let clean = blyte(&r, &["clean", "--dry-run"]);
    assert_eq!(
        clean.status.code(),
        Some(0),
        "blyte clean must not crash on .wt/scratch: stdout={} stderr={}",
        String::from_utf8_lossy(&clean.stdout),
        String::from_utf8_lossy(&clean.stderr)
    );
    assert!(
        bench_file.exists(),
        ".wt/scratch fixture must remain intact after blyte clean --dry-run"
    );
}
