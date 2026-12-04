use std::process::Command;

#[test]
fn test_cli_binary_help_screen() {
    let output = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("--help")
        .output()
        .expect("Failed to execute blyte --help");

    assert!(output.status.success());
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("blyte"));
    assert!(stdout.contains("[PROMPT]"));
    assert!(stdout.contains("--gate"));
    assert!(stdout.contains("--context"));
    assert!(stdout.contains("--model"));
    assert!(stdout.contains("--container"));
    assert!(stdout.contains("--max-turns"));
    assert!(stdout.contains("--max-gates"));
    assert!(stdout.contains("--rollback"));
}

#[test]
fn test_cli_empty_prompt_error() {
    let output = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("")
        .output()
        .expect("Failed to execute blyte with empty prompt");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Error: prompt cannot be empty"));
}

#[test]
fn test_cli_headless_missing_api_key() {
    let output = Command::new(env!("CARGO_BIN_EXE_blyte"))
        .arg("fix math bug")
        .env_remove("GEMINI_API_KEY")
        .env_remove("GOOGLE_API_KEY")
        .output()
        .expect("Failed to execute blyte in headless mode");

    assert_eq!(output.status.code(), Some(1));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("GEMINI_API_KEY"));
}
