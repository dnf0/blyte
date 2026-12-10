//! Fast offline doc-drift guard tests keeping `mkdocs.yml` and published docs
//! (especially `docs/reference/cli.md`) aligned with live CLI subcommands,
//! `RepoConfig` TOML keys, `RunRecord` fields, and Rust numeric constants.

use std::path::{Path, PathBuf};

use blyte_agent::context::DEFAULT_FOLD_BUDGET;
use blyte_agent::rules::MAX_RULES_CHARS;
use blyte_agent::ReportedIssue;
use blyte_cli::cli::Cli;
use blyte_cli::config::RepoConfig;
use blyte_cli::mcp::{DEFERRED_SCHEMA_BYTES_THRESHOLD, DEFERRED_TOOL_COUNT_THRESHOLD};
use blyte_cli::report::RunRecord;
use blyte_cli::web_tools::DEFAULT_MAX_OUTPUT_BYTES;
use clap::CommandFactory;

fn repo_root() -> PathBuf {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("CARGO_MANIFEST_DIR must be under <repo>/crates/blyte-cli")
        .to_path_buf();
    assert!(
        root.join("mkdocs.yml").is_file(),
        "expected mkdocs.yml at repository root {}",
        root.display()
    );
    root
}

fn read_repo_file(rel: &str) -> String {
    let path = repo_root().join(rel);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("failed to read `{rel}` at {}: {e}", path.display()))
}

fn parse_mkdocs_nav_pages(mkdocs_yml: &str) -> Vec<String> {
    let mut in_nav = false;
    let mut pages = Vec::new();
    for raw_line in mkdocs_yml.lines() {
        let trimmed_end = raw_line.trim_end();
        let trimmed = trimmed_end.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let is_top_level = !raw_line.starts_with(' ') && !raw_line.starts_with('\t');
        if is_top_level {
            if trimmed == "nav:" {
                in_nav = true;
                continue;
            }
            if in_nav {
                break;
            }
            continue;
        }
        if !in_nav {
            continue;
        }
        let without_comment = trimmed.split(" #").next().unwrap_or(trimmed).trim();
        let candidate = if let Some((_, rhs)) = without_comment.rsplit_once(':') {
            rhs.trim()
        } else if let Some(rest) = without_comment.strip_prefix('-') {
            rest.trim()
        } else {
            ""
        };
        let unquoted = candidate.trim_matches(|c| c == '"' || c == '\'');
        if unquoted.ends_with(".md") {
            pages.push(unquoted.to_string());
        }
    }
    pages
}

fn parse_mkdocs_exclude_docs(mkdocs_yml: &str) -> Vec<String> {
    let mut in_exclude = false;
    let mut entries = Vec::new();
    for raw_line in mkdocs_yml.lines() {
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let is_top_level = !raw_line.starts_with(' ') && !raw_line.starts_with('\t');
        if is_top_level {
            if trimmed.starts_with("exclude_docs:") {
                in_exclude = true;
                continue;
            }
            if in_exclude {
                break;
            }
            continue;
        }
        if !in_exclude {
            continue;
        }
        let entry = trimmed
            .strip_prefix("- ")
            .unwrap_or(trimmed)
            .trim()
            .trim_matches(|c| c == '"' || c == '\'');
        if !entry.is_empty() {
            entries.push(entry.to_string());
        }
    }
    entries
}

fn markdown_h2_section<'a>(md: &'a str, heading: &str) -> &'a str {
    let needle = format!("## {heading}");
    let start = md
        .find(&needle)
        .unwrap_or_else(|| panic!("missing section `{needle}` in docs/reference/cli.md"));
    let body = &md[start..];
    match body[needle.len()..].find("\n## ") {
        Some(offset) => &body[..needle.len() + offset],
        None => body,
    }
}

fn format_with_commas(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

fn doc_contains_number(doc: &str, value: usize) -> bool {
    let plain = value.to_string();
    let comma = format_with_commas(value);
    doc.contains(&plain) || doc.contains(&comma)
}

#[test]
fn mkdocs_nav_pages_exist_and_internal_dirs_are_excluded() {
    let root = repo_root();
    let mkdocs_yml = read_repo_file("mkdocs.yml");

    let nav_pages = parse_mkdocs_nav_pages(&mkdocs_yml);
    assert!(
        !nav_pages.is_empty(),
        "mkdocs.yml nav must list at least one Markdown page"
    );
    assert!(
        nav_pages.iter().any(|p| p == "reference/cli.md"),
        "mkdocs.yml nav must include `reference/cli.md` (update mkdocs.yml and docs/reference/cli.md)"
    );

    let docs_dir = root.join("docs");
    for page in &nav_pages {
        let full = docs_dir.join(page);
        assert!(
            full.is_file(),
            "mkdocs.yml nav references missing page `docs/{page}`; create the page or update mkdocs.yml"
        );
    }

    let excluded = parse_mkdocs_exclude_docs(&mkdocs_yml);
    for required_dir in ["plans/", "specs/", "research/", "adr/"] {
        assert!(
            excluded.iter().any(|e| e == required_dir),
            "mkdocs.yml `exclude_docs` is missing `{required_dir}`; keep internal historical directories excluded from the published site"
        );
    }
}

#[test]
fn cli_reference_documents_every_non_hidden_subcommand() {
    let cli_md = read_repo_file("docs/reference/cli.md");
    let cmd = Cli::command();
    let public_subcommands: Vec<String> = cmd
        .get_subcommands()
        .filter(|sub| !sub.is_hide_set() && sub.get_name() != "help")
        .map(|sub| sub.get_name().to_string())
        .collect();

    assert!(
        public_subcommands.len() >= 10,
        "expected at least 10 public subcommands on Cli, found {}",
        public_subcommands.len()
    );

    for name in &public_subcommands {
        let needle = format!("blyte {name}");
        assert!(
            cli_md.contains(&needle),
            "public CLI subcommand `{name}` is missing from docs/reference/cli.md (expected `{needle}`)"
        );
    }
}

#[test]
fn cli_reference_documents_repo_config_keys() {
    let sample_toml = r#"
[dispatch]
gate = "cargo test"
setup = "true"
base_check = true
comments = "review"
fix_round = true
model = "gemini-3.8-flash-high"
network = "on"
fold_budget = 200000
max_cost = 25.0
max_seconds = 600
max_turns = 50
allow_read = ["/tmp/example"]

[dispatch.env]
FOO = "bar"

[review]
risky = ["src/auth/**"]

[surface]
publish = "auto"
land_check = "gh pr checks {pr} --watch"
gh_user = "example-user"
web = true
browser = true
yolo = false
include_default_process = true

[surface.gh_users]
example-org = "example-user"

[[surface.auth_checks]]
name = "Example"
check = "true"
login = "true"
"#;
    let _: RepoConfig = toml::from_str(sample_toml)
        .expect("all guarded RepoConfig keys must remain valid in blyte_cli::config::RepoConfig");

    let cli_md = read_repo_file("docs/reference/cli.md");
    let config_section = markdown_h2_section(&cli_md, "Configuration keys");

    let required_keys = [
        ("dispatch", "gate"),
        ("dispatch", "setup"),
        ("dispatch", "base_check"),
        ("dispatch", "comments"),
        ("dispatch", "fix_round"),
        ("dispatch", "model"),
        ("dispatch", "network"),
        ("dispatch", "fold_budget"),
        ("dispatch", "max_cost"),
        ("dispatch", "max_seconds"),
        ("dispatch", "max_turns"),
        ("dispatch", "allow_read"),
        ("dispatch", "env"),
        ("review", "risky"),
        ("surface", "publish"),
        ("surface", "land_check"),
        ("surface", "gh_user"),
        ("surface", "gh_users"),
        ("surface", "web"),
        ("surface", "browser"),
        ("surface", "yolo"),
        ("surface", "include_default_process"),
        ("surface", "auth_checks"),
    ];

    for (section, key) in required_keys {
        let scalar_form = format!("[{section}] {key}");
        let table_form = format!("[{section}.{key}]");
        assert!(
            config_section.contains(&scalar_form) || config_section.contains(&table_form),
            "RepoConfig key `[{section}] {key}` is missing from `## Configuration keys` in docs/reference/cli.md"
        );
    }
}

#[test]
fn cli_reference_documents_run_record_fields() {
    let record = RunRecord {
        base_check_passed: Some(true),
        base_check_seconds: Some(1.0),
        issues: vec![ReportedIssue {
            category: "task".into(),
            summary: "example".into(),
            turn: 1,
        }],
        ..RunRecord::default()
    };
    let serialized = serde_json::to_value(&record).expect("RunRecord must serialize to JSON");
    let obj = serialized
        .as_object()
        .expect("RunRecord must serialize as a JSON object");

    let cli_md = read_repo_file("docs/reference/cli.md");
    let report_section = markdown_h2_section(&cli_md, "Run reports");

    let required_fields = [
        "outcome",
        "turns",
        "duration_seconds",
        "cost_usd",
        "gate_attempts",
        "base_check_passed",
        "base_check_seconds",
        "issues",
        "turn_usage",
    ];

    for field in required_fields {
        assert!(
            obj.contains_key(field),
            "RunRecord no longer serializes field `{field}`; update docs/reference/cli.md and test_docs_contract.rs"
        );
        let backticked = format!("`{field}`");
        assert!(
            report_section.contains(&backticked),
            "RunRecord field `{field}` is missing from `## Run reports` in docs/reference/cli.md"
        );
    }
}

#[test]
fn docs_stay_in_sync_with_live_numeric_constants_and_reject_stale_values() {
    let cli_md = read_repo_file("docs/reference/cli.md");
    let workflow_md = read_repo_file("docs/workflow.md");
    let security_md = read_repo_file("docs/security.md");
    let architecture_md = read_repo_file("docs/architecture.md");
    let mkdocs_yml = read_repo_file("mkdocs.yml");

    assert!(
        doc_contains_number(&cli_md, DEFAULT_FOLD_BUDGET),
        "DEFAULT_FOLD_BUDGET ({DEFAULT_FOLD_BUDGET}) is out of sync with docs/reference/cli.md"
    );

    for (rel, content) in [
        ("docs/workflow.md", &workflow_md),
        ("docs/architecture.md", &architecture_md),
    ] {
        assert!(
            doc_contains_number(content, MAX_RULES_CHARS),
            "MAX_RULES_CHARS ({MAX_RULES_CHARS}) is out of sync with {rel} (also check docs/reference/cli.md if rules limits are documented there)"
        );
    }

    let deferred_count_needle = format!(">{DEFERRED_TOOL_COUNT_THRESHOLD}");
    assert!(
        cli_md.contains(&deferred_count_needle),
        "DEFERRED_TOOL_COUNT_THRESHOLD ({DEFERRED_TOOL_COUNT_THRESHOLD}) is out of sync with docs/reference/cli.md (expected `{deferred_count_needle}`)"
    );

    assert_eq!(
        DEFERRED_SCHEMA_BYTES_THRESHOLD % 1024,
        0,
        "DEFERRED_SCHEMA_BYTES_THRESHOLD must be a whole number of KiB"
    );
    let deferred_kib_needle = format!("{} KiB", DEFERRED_SCHEMA_BYTES_THRESHOLD / 1024);
    assert!(
        cli_md.contains(&deferred_kib_needle),
        "DEFERRED_SCHEMA_BYTES_THRESHOLD ({deferred_kib_needle}) is out of sync with docs/reference/cli.md"
    );

    assert_eq!(
        DEFAULT_MAX_OUTPUT_BYTES % 1024,
        0,
        "DEFAULT_MAX_OUTPUT_BYTES must be a whole number of KiB"
    );
    let web_output_kib_needle = format!("{} KiB", DEFAULT_MAX_OUTPUT_BYTES / 1024);
    for (rel, content) in [
        ("docs/security.md", &security_md),
        ("docs/architecture.md", &architecture_md),
    ] {
        assert!(
            content.contains(&web_output_kib_needle),
            "DEFAULT_MAX_OUTPUT_BYTES ({web_output_kib_needle}) is out of sync with {rel} (also check docs/reference/cli.md)"
        );
    }

    let cmd = Cli::command();
    let max_gates_default = cmd
        .get_arguments()
        .find(|arg| arg.get_id() == "max_gates")
        .and_then(|arg| arg.get_default_values().first())
        .and_then(|val| val.to_str())
        .expect("Cli --max-gates argument must have a default value");
    let max_gates_line = cli_md
        .lines()
        .find(|line| line.contains("`--max-gates"))
        .expect("`--max-gates` row is missing from docs/reference/cli.md");
    let max_gates_needle = format!("`{max_gates_default}`");
    assert!(
        max_gates_line.contains(&max_gates_needle),
        "`--max-gates` default (`{max_gates_default}`) is out of sync with docs/reference/cli.md line: {max_gates_line}"
    );

    let stale_tokens = ["12,000", "context_window / 2"];
    for page in parse_mkdocs_nav_pages(&mkdocs_yml) {
        let rel = format!("docs/{page}");
        let content = read_repo_file(&rel);
        for stale in stale_tokens {
            assert!(
                !content.contains(stale),
                "stale constant `{stale}` regressed in {rel} (verify current values against Rust constants and docs/reference/cli.md)"
            );
        }
    }
}
