//! Dispatch wall-clock and turn budgets are opt-in (unlimited by default) for both implementer
//! and research runs, while explicit CLI flags and blyte.toml values are still enforced.

use std::path::Path;
use std::process::Command;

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

fn start(r: &Path, args: &[&str], id: &str) -> serde_json::Value {
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args(args)
        .current_dir(r)
        .env("HOME", r)
        .env("XDG_CONFIG_HOME", r)
        .env_remove("BLYTE_CONFIG")
        .env("BLYTE_STATE_DIR", r.join(".state"))
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap();
    assert!(
        !out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_str(&std::fs::read_to_string(r.join(format!(".wt/{id}.start.json"))).unwrap())
        .unwrap()
}

#[test]
fn research_defaults_to_a_tight_budget_and_flags_still_win() {
    let d = tempfile::tempdir().unwrap();
    let r = d.path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("f.txt"), "a\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "i", "--no-gpg-sign"]);
    std::fs::write(r.join("q.md"), "Where is f.txt?\n").unwrap();
    // blyte.toml sizes implementation runs; research ignores its budget.
    std::fs::write(
        r.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\nmax_turns = 300\nmax_seconds = 3600\n",
    )
    .unwrap();

    let s = start(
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
        "Q1",
    );
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (None, None)
    );

    let s = start(
        r,
        &[
            "dispatch",
            "Q2",
            "q.md",
            "--research",
            "--no-brief-check",
            "--max-turns",
            "120",
            "--sandbox",
            "off",
        ],
        "Q2",
    );
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (Some(120), None)
    );

    std::fs::write(r.join("t.md"), "x").unwrap();
    let s = start(r, &["dispatch", "T1", "t.md", "--sandbox", "off"], "T1");
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (Some(300), Some(3600))
    );
}

#[test]
fn dispatch_defaults_to_unlimited_budgets_and_respects_opt_in_caps() {
    let d = tempfile::tempdir().unwrap();
    let repo = d.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let r = repo.as_path();
    git(r, &["init", "-q"]);
    std::fs::write(r.join("f.txt"), "a\n").unwrap();
    git(r, &["add", "."]);
    git(r, &["commit", "-qm", "i", "--no-gpg-sign"]);
    std::fs::write(r.join("blyte.toml"), "[dispatch]\ngate = \"true\"\n").unwrap();
    std::fs::write(r.join("t.md"), "x\n").unwrap();

    let s = start(r, &["dispatch", "U1", "t.md", "--sandbox", "off"], "U1");
    assert!(s.get("max_turns").is_some(), "{s}");
    assert!(s.get("max_seconds").is_some(), "{s}");
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (None, None)
    );

    let s = start(
        r,
        &[
            "dispatch",
            "U2",
            "t.md",
            "--max-turns",
            "40",
            "--max-seconds",
            "120",
            "--sandbox",
            "off",
        ],
        "U2",
    );
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (Some(40), Some(120))
    );

    std::fs::write(
        r.join("blyte.toml"),
        "[dispatch]\ngate = \"true\"\nmax_turns = 200\nmax_seconds = 900\n",
    )
    .unwrap();
    let s = start(
        r,
        &[
            "dispatch",
            "U3",
            "t.md",
            "--max-turns",
            "50",
            "--sandbox",
            "off",
        ],
        "U3",
    );
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (Some(50), Some(900))
    );

    let d_in_place = tempfile::tempdir().unwrap();
    let p = d_in_place.path().join("work");
    let home = d_in_place.path().join("home");
    let state = d_in_place.path().join("state");
    std::fs::create_dir_all(&p).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    std::fs::write(p.join("t.md"), "x\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .args([
            "dispatch",
            "IP1",
            "t.md",
            "--gate",
            "true",
            "--sandbox",
            "off",
        ])
        .current_dir(&p)
        .env("HOME", &home)
        .env("XDG_CONFIG_HOME", &home)
        .env("BLYTE_STATE_DIR", &state)
        .env("BLYTE_ENV_FILE", "")
        .env("BLYTE_NO_UPDATE_CHECK", "1")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .env_remove("BLYTE_MODEL")
        .output()
        .unwrap();
    assert!(
        !out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let store = blyte_cli::surface_dir::run_store(&state, &p).unwrap();
    let s: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(store.join("IP1.start.json")).unwrap())
            .unwrap();
    assert_eq!(s["in_place"], serde_json::json!(true), "{s}");
    assert_eq!(
        (s["max_turns"].as_u64(), s["max_seconds"].as_u64()),
        (None, None)
    );
}
