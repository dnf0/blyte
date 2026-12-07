//! The fold budget is settable and recorded; per-turn usage reaches the run report.

use blyte_agent::run::{Outcome, RunReport, TurnUsage};
use blyte_agent::state::State;
use blyte_cli::cli::Cli;
use blyte_cli::report::RunRecord;
use blyte_cli::task_runner::TaskConfig;
use clap::Parser;

#[test]
fn the_fold_budget_and_turn_usage_reach_the_report() {
    let cli = Cli::try_parse_from([
        "blyte",
        "--context",
        "folded",
        "--fold-budget",
        "12000",
        "fix it",
    ])
    .unwrap();
    assert_eq!(cli.fold_budget, Some(12000));
    let config = TaskConfig::from(&cli);
    assert_eq!(config.fold_budget, Some(12000));

    let report = RunReport {
        turn_usage: vec![TurnUsage {
            turn: 1,
            input: 10,
            cached: 5,
            output: 1,
            thinking: 0,
            prompt_messages: 1,
            appended: false,
            new_chars: 40,
            fold_budget: None,
            ..Default::default()
        }],
        ..Default::default()
    };
    let r = RunRecord::from_run(
        &config,
        "gemini/gemini-3.8-flash",
        &Outcome::Verified,
        &report,
        &State::new("fix it", ""),
        std::time::Duration::from_secs(1),
    );
    assert_eq!(r.fold_budget, Some(12000));
    assert_eq!(r.turn_usage, report.turn_usage);
    let v = serde_json::to_value(&r).unwrap();
    assert_eq!(v["fold_budget"], 12000);
    assert_eq!(v["turn_usage"][0]["new_chars"], 40);
    assert_eq!(v["turn_usage"][0]["appended"], false);
}

#[test]
fn the_fold_budget_defaults_to_unset() {
    let cli = Cli::try_parse_from(["blyte", "fix it"]).unwrap();
    assert_eq!(TaskConfig::from(&cli).fold_budget, None);
}

#[test]
fn default_fold_budget_clamps_by_model_context_window() {
    use blyte_cli::task_runner::effective_fold_budget;
    use blyte_provider::default_context_window_for_model;

    let cli = Cli::try_parse_from(["blyte", "fix it"]).unwrap();
    let config = TaskConfig::from(&cli);

    let gemini_window = default_context_window_for_model("vertex/gemini-4-argon");
    assert_eq!(gemini_window, 1_048_576);
    assert_eq!(effective_fold_budget(&config, gemini_window), 200_000);

    let claude4_window = default_context_window_for_model("anthropic/claude-sonnet-4-6");
    assert_eq!(claude4_window, 1_000_000);
    assert_eq!(effective_fold_budget(&config, claude4_window), 200_000);

    let claude3_window = default_context_window_for_model("anthropic/claude-3-7-sonnet-latest");
    assert_eq!(claude3_window, 200_000);
    assert_eq!(effective_fold_budget(&config, claude3_window), 100_000);

    let small_window = default_context_window_for_model("ollama/qwen2.5-coder:32b");
    assert_eq!(small_window, 128_000);
    assert_eq!(effective_fold_budget(&config, small_window), 64_000);
}

#[test]
fn explicit_fold_budget_cli_and_dispatch_config_override_verbatim() {
    use blyte_cli::config::RepoConfig;
    use blyte_cli::task_runner::effective_fold_budget;
    use blyte_provider::default_context_window_for_model;

    let cli = Cli::try_parse_from(["blyte", "--fold-budget", "150000", "fix it"]).unwrap();
    let config = TaskConfig::from(&cli);
    let claude_window = default_context_window_for_model("claude-sonnet-4-6");
    let small_window = default_context_window_for_model("gpt-4o");
    assert_eq!(effective_fold_budget(&config, claude_window), 150_000);
    assert_eq!(effective_fold_budget(&config, small_window), 150_000);

    let parsed: RepoConfig = toml::from_str(
        r#"
[dispatch]
fold_budget = 90000
"#,
    )
    .unwrap();
    assert_eq!(parsed.dispatch.fold_budget, Some(90_000));
    let mut cfg_override = TaskConfig::from(&Cli::try_parse_from(["blyte", "fix it"]).unwrap());
    cfg_override.fold_budget = parsed.dispatch.fold_budget;
    assert_eq!(effective_fold_budget(&cfg_override, small_window), 90_000);
    assert_eq!(
        effective_fold_budget(
            &cfg_override,
            default_context_window_for_model("gemini-4-argon")
        ),
        90_000
    );
}
