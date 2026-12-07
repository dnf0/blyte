//! Tests for universal provider registry, routing, and discovery.
//!
//! Validates model identifier prefix detection, ambient environment credential fallback,
//! provider instantiation, and multi-provider discovery without requiring network calls.

use blyte_provider::registry::{detect_provider_kind, ProviderKind};
use blyte_provider::{discover_all_models, resolve_provider, ProviderError};
use std::sync::Mutex;

/// Mutex to serialize tests that mutate process environment variables.
static ENV_LOCK: Mutex<()> = Mutex::new(());

/// Helper to clear all provider-related environment variables for isolation.
fn clear_provider_env() {
    std::env::remove_var("GEMINI_API_KEY");
    std::env::remove_var("GOOGLE_API_KEY");
    std::env::remove_var("ANTHROPIC_API_KEY");
    std::env::remove_var("OLLAMA_API_KEY");
    std::env::remove_var("OLLAMA_HOST");
    std::env::remove_var("OPENAI_API_KEY");
    std::env::remove_var("OPENAI_BASE_URL");
    std::env::remove_var("OPENROUTER_API_KEY");
    std::env::remove_var("BLYTE_MODEL");
    std::env::remove_var("CODEX_HOME");
    std::env::remove_var("GOOGLE_CLOUD_PROJECT");
    std::env::remove_var("CLOUDSDK_CORE_PROJECT");
    std::env::remove_var("GOOGLE_CLOUD_LOCATION");
}

#[test]
fn test_detect_provider_kind_by_model_prefix_and_syntax() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();

    // Vertex routing: vertex/ namespace or bare vertex
    assert_eq!(
        detect_provider_kind(Some("vertex/gemini-4-argon")),
        ProviderKind::Gemini
    );
    assert_eq!(
        detect_provider_kind(Some("vertex/gemini-3.8-flash")),
        ProviderKind::Gemini
    );
    assert_eq!(detect_provider_kind(Some("vertex")), ProviderKind::Gemini);

    // Anthropic routing: claude prefix or anthropic/ namespace
    assert_eq!(
        detect_provider_kind(Some("claude-3-7-sonnet")),
        ProviderKind::Anthropic
    );
    assert_eq!(
        detect_provider_kind(Some("claude-3-5-haiku")),
        ProviderKind::Anthropic
    );
    assert_eq!(
        detect_provider_kind(Some("anthropic/claude-3-5-haiku")),
        ProviderKind::Anthropic
    );

    // Gemini routing: gemini prefix or gemini/ namespace
    assert_eq!(
        detect_provider_kind(Some("gemini-3.8-flash")),
        ProviderKind::Gemini
    );
    assert_eq!(
        detect_provider_kind(Some("gemini-2.5-pro")),
        ProviderKind::Gemini
    );
    assert_eq!(
        detect_provider_kind(Some("gemini/gemini-2.5-pro")),
        ProviderKind::Gemini
    );

    // Ollama routing: colon tag notation or ollama/ namespace or literal "ollama"
    assert_eq!(
        detect_provider_kind(Some("qwen2.5-coder:32b")),
        ProviderKind::Ollama
    );
    assert_eq!(
        detect_provider_kind(Some("llama3.1:8b")),
        ProviderKind::Ollama
    );
    assert_eq!(
        detect_provider_kind(Some("ollama/llama3.3:70b")),
        ProviderKind::Ollama
    );
    assert_eq!(detect_provider_kind(Some("ollama")), ProviderKind::Ollama);
}

#[test]
fn test_detect_provider_kind_fallback_to_environment_credentials() {
    let _guard = ENV_LOCK.lock().unwrap();

    // 1. With GEMINI_API_KEY set, Gemini is preferred for unspecified models
    clear_provider_env();
    std::env::set_var("GEMINI_API_KEY", "mock-gemini-key");
    assert_eq!(detect_provider_kind(None), ProviderKind::Gemini);
    assert_eq!(
        detect_provider_kind(Some("custom-model")),
        ProviderKind::Gemini
    );

    // 2. With GOOGLE_API_KEY set, Gemini is preferred
    clear_provider_env();
    std::env::set_var("GOOGLE_API_KEY", "mock-google-key");
    assert_eq!(detect_provider_kind(None), ProviderKind::Gemini);

    // 3. With only ANTHROPIC_API_KEY set, Anthropic is preferred
    clear_provider_env();
    std::env::set_var("ANTHROPIC_API_KEY", "mock-anthropic-key");
    assert_eq!(detect_provider_kind(None), ProviderKind::Anthropic);
    assert_eq!(
        detect_provider_kind(Some("custom-model")),
        ProviderKind::Anthropic
    );

    // 4. With only OLLAMA_API_KEY or OLLAMA_HOST set, Ollama is preferred
    clear_provider_env();
    std::env::set_var("OLLAMA_API_KEY", "mock-ollama-key");
    assert_eq!(detect_provider_kind(None), ProviderKind::Ollama);

    clear_provider_env();
    std::env::set_var("OLLAMA_HOST", "http://localhost:11434");
    assert_eq!(detect_provider_kind(None), ProviderKind::Ollama);

    // 5. Default fallback when no credentials exist in environment is Gemini
    clear_provider_env();
    assert_eq!(detect_provider_kind(None), ProviderKind::Gemini);
}

#[test]
fn test_resolve_provider_missing_api_keys() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();

    // When keys are missing, resolve_provider propagates the provider-specific MissingKey error
    match resolve_provider(Some("vertex/gemini-4-argon")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GOOGLE_CLOUD_PROJECT"),
        Ok(_) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got Ok"),
        Err(e) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got other error: {e}"),
    }

    match resolve_provider(Some("vertex")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GOOGLE_CLOUD_PROJECT"),
        Ok(_) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got Ok"),
        Err(e) => panic!("expected MissingKey(GOOGLE_CLOUD_PROJECT), got other error: {e}"),
    }

    match resolve_provider(Some("anthropic/claude-3-7-sonnet")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "ANTHROPIC_API_KEY"),
        Ok(_) => panic!("expected MissingKey(ANTHROPIC_API_KEY), got Ok"),
        Err(e) => panic!("expected MissingKey(ANTHROPIC_API_KEY), got other error: {e}"),
    }

    match resolve_provider(Some("gemini/gemini-3.8-flash")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GEMINI_API_KEY"),
        Ok(_) => panic!("expected MissingKey(GEMINI_API_KEY), got Ok"),
        Err(e) => panic!("expected MissingKey(GEMINI_API_KEY), got other error: {e}"),
    }

    match resolve_provider(Some("ollama/qwen2.5-coder:32b")) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "OLLAMA_API_KEY"),
        Ok(_) => panic!("expected MissingKey(OLLAMA_API_KEY), got Ok"),
        Err(e) => panic!("expected MissingKey(OLLAMA_API_KEY), got other error: {e}"),
    }

    // Default with no keys returns Gemini MissingKey
    match resolve_provider(None) {
        Err(ProviderError::MissingKey(key)) => assert_eq!(key, "GEMINI_API_KEY"),
        Ok(_) => panic!("expected MissingKey(GEMINI_API_KEY), got Ok"),
        Err(e) => panic!("expected MissingKey(GEMINI_API_KEY), got other error: {e}"),
    }
}

#[test]
fn test_resolve_provider_with_credentials_and_prefix_stripping() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();
    std::env::set_var("ANTHROPIC_API_KEY", "mock-key");
    std::env::set_var("GEMINI_API_KEY", "mock-key");
    std::env::set_var("OLLAMA_API_KEY", "mock-key");
    std::env::set_var("GOOGLE_CLOUD_PROJECT", "mock-project");

    // Strips vertex/ prefix and configures Vertex provider
    let vertex = resolve_provider(Some("vertex/gemini-4-argon")).unwrap();
    assert_eq!(vertex.model_id(), "vertex/gemini-4-argon");

    let vertex_bare = resolve_provider(Some("vertex")).unwrap();
    assert_eq!(vertex_bare.model_id(), "vertex/gemini-3.8-flash");

    // Strips anthropic/ prefix and configures Anthropic provider
    let anthropic = resolve_provider(Some("anthropic/claude-3-7-sonnet")).unwrap();
    assert_eq!(anthropic.model_id(), "anthropic/claude-3-7-sonnet");

    // Strips gemini/ prefix and configures Gemini provider
    let gemini = resolve_provider(Some("gemini/gemini-3.8-flash")).unwrap();
    assert_eq!(gemini.model_id(), "gemini/gemini-3.8-flash");

    // Strips ollama/ prefix and configures Ollama provider
    let ollama = resolve_provider(Some("ollama/qwen2.5-coder:32b")).unwrap();
    assert_eq!(ollama.model_id(), "ollama/qwen2.5-coder:32b");

    // Bare model names retain full identifier
    let bare_claude = resolve_provider(Some("claude-3-5-haiku")).unwrap();
    assert_eq!(bare_claude.model_id(), "anthropic/claude-3-5-haiku");

    let bare_ollama = resolve_provider(Some("llama3.3:70b")).unwrap();
    assert_eq!(bare_ollama.model_id(), "ollama/llama3.3:70b");
}

#[test]
fn test_discover_all_models_enumerates_providers() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();
    let temp_codex = tempfile::tempdir().unwrap();
    std::env::set_var("CODEX_HOME", temp_codex.path());

    let results = discover_all_models();
    assert_eq!(results.len(), 7);

    let provider_names: Vec<&str> = results.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        provider_names,
        vec![
            "Google Gemini",
            "Vertex AI",
            "Anthropic Claude",
            "Ollama Cloud",
            "OpenAI",
            "OpenRouter",
            "ChatGPT",
        ]
    );

    for (name, res) in results {
        match res {
            Err(ProviderError::MissingKey(_)) => {}
            other => panic!("expected MissingKey for {name}, got: {other:?}"),
        }
    }

    clear_provider_env();
}

#[test]
fn test_discover_all_models_vertex_adc_only_discovers_gemini_models() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();
    let temp_codex = tempfile::tempdir().unwrap();
    std::env::set_var("CODEX_HOME", temp_codex.path());
    std::env::set_var("GOOGLE_CLOUD_PROJECT", "vertex-only-project");

    let results = discover_all_models();
    let vertex_entry = results
        .iter()
        .find(|(name, _)| name == "Vertex AI")
        .expect("Vertex AI probe must be present");
    let models = vertex_entry
        .1
        .as_ref()
        .expect("Vertex AI discovery should succeed when GOOGLE_CLOUD_PROJECT is set");
    assert!(
        models
            .iter()
            .any(|m| m.id == "vertex/gemini-3.8-flash" && m.provider == "vertex"),
        "expected vertex/gemini-3.8-flash in discovered models: {models:?}"
    );
    assert!(
        models
            .iter()
            .any(|m| m.id == "vertex/gemini-4-argon" && m.provider == "vertex"),
        "expected vertex/gemini-4-argon in discovered models: {models:?}"
    );

    let gemini_entry = results
        .iter()
        .find(|(name, _)| name == "Google Gemini")
        .expect("Google Gemini probe must be present");
    assert!(matches!(
        gemini_entry.1,
        Err(ProviderError::MissingKey("GEMINI_API_KEY"))
    ));

    clear_provider_env();
}

#[test]
fn test_detect_provider_kind_bare_openai_prefixes_override_gemini_key() {
    let _guard = ENV_LOCK.lock().unwrap();
    clear_provider_env();
    std::env::set_var("GEMINI_API_KEY", "mock-gemini-key");

    for model in [
        "gpt-5", "gpt-5.5", "gpt-4o", "gpt-4.1", "o1", "o1-mini", "o3", "o3-mini", "o4", "o4-mini",
    ] {
        assert_eq!(
            detect_provider_kind(Some(model)),
            ProviderKind::OpenAi,
            "expected bare OpenAI model '{model}' to route to OpenAI"
        );
    }

    assert_eq!(
        detect_provider_kind(Some("gpt-oss:20b")),
        ProviderKind::Ollama
    );
    assert_eq!(
        detect_provider_kind(Some("chatgpt/gpt-5")),
        ProviderKind::ChatGpt
    );
    assert_eq!(
        detect_provider_kind(Some("openrouter/openai/gpt-5")),
        ProviderKind::OpenRouter
    );
    assert_eq!(
        detect_provider_kind(Some("custom-model")),
        ProviderKind::Gemini
    );

    clear_provider_env();
}
