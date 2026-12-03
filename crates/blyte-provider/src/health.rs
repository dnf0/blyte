//! Deterministic, zero-LLM provider authentication and connectivity health checks.
//!
//! Probes local credentials and non-inference auth endpoints (such as `gcloud auth
//! application-default print-access-token` for Vertex AI) with bounded timeouts so callers
//! can detect expired sessions, missing configuration, or network failures without spending
//! tokens or blocking indefinitely on interactive prompts.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use crate::chatgpt::ChatGpt;
use crate::gemini::output_with_timeout;
use crate::registry::{detect_provider_kind, ProviderKind};
use crate::ProviderError;

/// Default timeout for non-LLM provider health probes.
pub const DEFAULT_HEALTH_TIMEOUT: Duration = Duration::from_secs(8);

/// CLI recovery command for expired or missing Google Cloud Application Default Credentials.
pub const GCLOUD_ADC_RECOVERY_COMMAND: &str = "gcloud auth application-default login";

/// CLI recovery command for expired ChatGPT Codex CLI sessions.
pub const CHATGPT_RECOVERY_COMMAND: &str = "codex login";

/// Outcome of a deterministic, non-LLM provider health check.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ProviderHealthStatus {
    /// Credentials are present and verified (or locally valid and unexpired).
    Healthy,
    /// Credentials are expired, revoked, missing login state, or rejected by auth.
    AuthExpired {
        provider: String,
        message: String,
        recovery_command: Option<String>,
    },
    /// Probe failed due to network, DNS, TLS, or timeout issues.
    ConnectivityError { provider: String, message: String },
    /// Required local configuration (such as an env var or CLI tool) is missing.
    Misconfigured { provider: String, message: String },
}

/// Alias for [`ProviderHealthStatus`].
pub type ProviderHealth = ProviderHealthStatus;

impl ProviderHealthStatus {
    /// Returns `true` if the status is [`ProviderHealthStatus::Healthy`].
    pub fn is_healthy(&self) -> bool {
        matches!(self, Self::Healthy)
    }

    /// Returns `true` if the status is [`ProviderHealthStatus::AuthExpired`].
    pub fn is_auth_expired(&self) -> bool {
        matches!(self, Self::AuthExpired { .. })
    }

    /// Returns the suggested recovery command when available.
    pub fn recovery_command(&self) -> Option<&str> {
        match self {
            Self::AuthExpired {
                recovery_command, ..
            } => recovery_command.as_deref(),
            _ => None,
        }
    }
}

/// Structured classification of a non-retryable authentication failure.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AuthFailureInfo {
    /// Provider name when identifiable (e.g., `"vertex"`, `"chatgpt"`, `"provider"`).
    pub provider: String,
    /// Concise human-readable description without any secret material.
    pub message: String,
    /// Actionable CLI command to refresh credentials, when known.
    pub recovery_command: Option<String>,
    /// Whether retrying automatically could resolve the error (always `false` for auth failures).
    pub retryable: bool,
}

/// Input accepted by [`classify_auth_error`].
#[derive(Debug, Clone, Copy)]
pub enum AuthErrorInput<'a> {
    /// A structured [`ProviderError`].
    Error(&'a ProviderError),
    /// Raw error text or stderr output.
    Text(&'a str),
}

impl<'a> From<&'a ProviderError> for AuthErrorInput<'a> {
    fn from(err: &'a ProviderError) -> Self {
        Self::Error(err)
    }
}

impl<'a> From<&'a str> for AuthErrorInput<'a> {
    fn from(text: &'a str) -> Self {
        Self::Text(text)
    }
}

impl<'a> From<&'a String> for AuthErrorInput<'a> {
    fn from(text: &'a String) -> Self {
        Self::Text(text.as_str())
    }
}

/// Target provider family for a health check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthTarget {
    /// Vertex AI using Google Cloud Application Default Credentials (`gcloud`).
    Vertex,
    /// Gemini Developer API using `GEMINI_API_KEY` or `GOOGLE_API_KEY`.
    GeminiApiKey,
    /// Anthropic Messages API using `ANTHROPIC_API_KEY`.
    Anthropic,
    /// OpenAI-compatible API using `OPENAI_API_KEY` or `OPENAI_BASE_URL`.
    OpenAi,
    /// OpenRouter API using `OPENROUTER_API_KEY`.
    OpenRouter,
    /// ChatGPT via Codex CLI OAuth credentials in `$CODEX_HOME/auth.json`.
    ChatGpt,
    /// Ollama Cloud or local host via `OLLAMA_API_KEY` or `OLLAMA_HOST`.
    Ollama,
}

/// Configuration for [`check_provider_health`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderHealthConfig {
    /// Provider target to check.
    pub target: HealthTarget,
    /// Optional explicit Google Cloud project override for Vertex health checks.
    pub vertex_project: Option<String>,
    /// Optional explicit Codex home override for ChatGPT health checks.
    pub codex_home: Option<PathBuf>,
    /// Optional Unix timestamp override for deterministic expiry checks.
    pub now_unix: Option<u64>,
}

impl ProviderHealthConfig {
    /// Resolves the target provider from an optional model identifier or ambient env.
    pub fn from_model(model: Option<&str>) -> Self {
        let effective_model = model
            .map(str::to_string)
            .or_else(|| std::env::var("BLYTE_MODEL").ok().filter(|m| !m.is_empty()));
        let is_vertex = effective_model
            .as_deref()
            .is_some_and(|m| m.starts_with("vertex/") || m == "vertex");
        let target = if is_vertex {
            HealthTarget::Vertex
        } else {
            match detect_provider_kind(effective_model.as_deref()) {
                ProviderKind::Gemini => HealthTarget::GeminiApiKey,
                ProviderKind::Anthropic => HealthTarget::Anthropic,
                ProviderKind::Ollama => HealthTarget::Ollama,
                ProviderKind::OpenAi => HealthTarget::OpenAi,
                ProviderKind::OpenRouter => HealthTarget::OpenRouter,
                ProviderKind::ChatGpt => HealthTarget::ChatGpt,
            }
        };
        Self {
            target,
            vertex_project: None,
            codex_home: None,
            now_unix: None,
        }
    }

    /// Creates a health check config from a [`ProviderKind`].
    pub fn from_kind(kind: ProviderKind) -> Self {
        let target = match kind {
            ProviderKind::Gemini => HealthTarget::GeminiApiKey,
            ProviderKind::Anthropic => HealthTarget::Anthropic,
            ProviderKind::Ollama => HealthTarget::Ollama,
            ProviderKind::OpenAi => HealthTarget::OpenAi,
            ProviderKind::OpenRouter => HealthTarget::OpenRouter,
            ProviderKind::ChatGpt => HealthTarget::ChatGpt,
        };
        Self {
            target,
            vertex_project: None,
            codex_home: None,
            now_unix: None,
        }
    }

    /// Creates a Vertex AI ADC health check config.
    pub fn vertex() -> Self {
        Self {
            target: HealthTarget::Vertex,
            vertex_project: None,
            codex_home: None,
            now_unix: None,
        }
    }

    /// Creates a Vertex AI ADC health check config with an explicit project identifier.
    pub fn vertex_with_project(project: impl Into<String>) -> Self {
        Self {
            target: HealthTarget::Vertex,
            vertex_project: Some(project.into()),
            codex_home: None,
            now_unix: None,
        }
    }

    /// Creates a Gemini API key health check config.
    pub fn gemini_api_key() -> Self {
        Self::from_kind(ProviderKind::Gemini)
    }

    /// Creates an Anthropic health check config.
    pub fn anthropic() -> Self {
        Self::from_kind(ProviderKind::Anthropic)
    }

    /// Creates an OpenAI health check config.
    pub fn openai() -> Self {
        Self::from_kind(ProviderKind::OpenAi)
    }

    /// Creates an OpenRouter health check config.
    pub fn openrouter() -> Self {
        Self::from_kind(ProviderKind::OpenRouter)
    }

    /// Creates a ChatGPT OAuth health check config.
    pub fn chatgpt() -> Self {
        Self::from_kind(ProviderKind::ChatGpt)
    }

    /// Creates an Ollama health check config.
    pub fn ollama() -> Self {
        Self::from_kind(ProviderKind::Ollama)
    }

    /// Overrides the Google Cloud project used when validating Vertex configuration.
    pub fn with_vertex_project(mut self, project: impl Into<String>) -> Self {
        self.vertex_project = Some(project.into());
        self
    }

    /// Overrides the Codex home directory used when validating ChatGPT credentials.
    pub fn with_codex_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.codex_home = Some(home.into());
        self
    }

    /// Overrides the current Unix timestamp (seconds) for deterministic expiry checks.
    pub fn with_now_unix(mut self, now_unix: u64) -> Self {
        self.now_unix = Some(now_unix);
        self
    }
}

impl From<ProviderKind> for ProviderHealthConfig {
    fn from(kind: ProviderKind) -> Self {
        Self::from_kind(kind)
    }
}

impl From<HealthTarget> for ProviderHealthConfig {
    fn from(target: HealthTarget) -> Self {
        Self {
            target,
            vertex_project: None,
            codex_home: None,
            now_unix: None,
        }
    }
}

impl From<Option<&str>> for ProviderHealthConfig {
    fn from(model: Option<&str>) -> Self {
        Self::from_model(model)
    }
}

/// Abstraction for invoking the `gcloud` ADC token probe so tests can run completely offline.
pub trait GcloudProbe {
    /// Executes the ADC token probe with the given timeout and returns its raw process output.
    fn run(&self, timeout: Duration) -> std::io::Result<Output>;
}

/// Default [`GcloudProbe`] that runs `gcloud auth application-default print-access-token`
/// non-interactively with a bounded timeout.
#[derive(Debug, Clone, Copy, Default)]
pub struct DefaultGcloudProbe;

impl GcloudProbe for DefaultGcloudProbe {
    fn run(&self, timeout: Duration) -> std::io::Result<Output> {
        let mut cmd = Command::new("gcloud");
        cmd.args(["auth", "application-default", "print-access-token"]);
        cmd.env("CLOUDSDK_CORE_DISABLE_PROMPTS", "1");
        output_with_timeout(&mut cmd, timeout)
    }
}

/// Custom [`GcloudProbe`] backed by a command builder closure, useful for offline tests.
pub struct CommandGcloudProbe<F> {
    build_command: F,
}

impl<F> CommandGcloudProbe<F>
where
    F: Fn() -> Command,
{
    /// Creates a probe that builds and runs the command returned by `build_command`.
    pub fn new(build_command: F) -> Self {
        Self { build_command }
    }
}

impl<F> GcloudProbe for CommandGcloudProbe<F>
where
    F: Fn() -> Command,
{
    fn run(&self, timeout: Duration) -> std::io::Result<Output> {
        let mut cmd = (self.build_command)();
        output_with_timeout(&mut cmd, timeout)
    }
}

/// Checks provider auth and connectivity health without performing any LLM inference call.
pub fn check_provider_health(
    config: impl Into<ProviderHealthConfig>,
    timeout: Duration,
) -> ProviderHealthStatus {
    check_provider_health_with_probe(config, timeout, &DefaultGcloudProbe)
}

/// Checks provider health using a caller-supplied [`GcloudProbe`] for Vertex ADC checks.
pub fn check_provider_health_with_probe(
    config: impl Into<ProviderHealthConfig>,
    timeout: Duration,
    probe: &dyn GcloudProbe,
) -> ProviderHealthStatus {
    let config = config.into();
    match config.target {
        HealthTarget::Vertex => {
            let project = config
                .vertex_project
                .filter(|p| !p.trim().is_empty())
                .or_else(|| non_empty_env("GOOGLE_CLOUD_PROJECT"))
                .or_else(|| non_empty_env("CLOUDSDK_CORE_PROJECT"));
            if project.is_none() {
                return ProviderHealthStatus::Misconfigured {
                    provider: "vertex".to_string(),
                    message: "GOOGLE_CLOUD_PROJECT (or CLOUDSDK_CORE_PROJECT) is not set"
                        .to_string(),
                };
            }
            check_vertex_adc_health_with_probe(timeout, probe)
        }
        HealthTarget::GeminiApiKey => {
            if non_empty_env("GEMINI_API_KEY").is_some()
                || non_empty_env("GOOGLE_API_KEY").is_some()
            {
                ProviderHealthStatus::Healthy
            } else {
                ProviderHealthStatus::Misconfigured {
                    provider: "gemini".to_string(),
                    message: "GEMINI_API_KEY (or GOOGLE_API_KEY) is not set".to_string(),
                }
            }
        }
        HealthTarget::Anthropic => {
            if non_empty_env("ANTHROPIC_API_KEY").is_some() {
                ProviderHealthStatus::Healthy
            } else {
                ProviderHealthStatus::Misconfigured {
                    provider: "anthropic".to_string(),
                    message: "ANTHROPIC_API_KEY is not set".to_string(),
                }
            }
        }
        HealthTarget::OpenAi => {
            if non_empty_env("OPENAI_API_KEY").is_some()
                || non_empty_env("OPENAI_BASE_URL").is_some()
            {
                ProviderHealthStatus::Healthy
            } else {
                ProviderHealthStatus::Misconfigured {
                    provider: "openai".to_string(),
                    message: "OPENAI_API_KEY (or OPENAI_BASE_URL) is not set".to_string(),
                }
            }
        }
        HealthTarget::OpenRouter => {
            if non_empty_env("OPENROUTER_API_KEY").is_some() {
                ProviderHealthStatus::Healthy
            } else {
                ProviderHealthStatus::Misconfigured {
                    provider: "openrouter".to_string(),
                    message: "OPENROUTER_API_KEY is not set".to_string(),
                }
            }
        }
        HealthTarget::Ollama => {
            if non_empty_env("OLLAMA_API_KEY").is_some() || non_empty_env("OLLAMA_HOST").is_some() {
                ProviderHealthStatus::Healthy
            } else {
                ProviderHealthStatus::Misconfigured {
                    provider: "ollama".to_string(),
                    message: "OLLAMA_API_KEY (or OLLAMA_HOST) is not set".to_string(),
                }
            }
        }
        HealthTarget::ChatGpt => {
            let home = match config.codex_home {
                Some(home) => home,
                None => default_codex_home(),
            };
            let now = match config.now_unix {
                Some(ts) => ts,
                None => match current_unix_secs() {
                    Ok(ts) => ts,
                    Err(err) => {
                        return ProviderHealthStatus::Misconfigured {
                            provider: "chatgpt".to_string(),
                            message: format!("system clock is set before the Unix epoch: {err}"),
                        };
                    }
                },
            };
            check_chatgpt_health(&home, now)
        }
    }
}

/// Probes Vertex ADC credentials directly using the supplied [`GcloudProbe`].
pub fn check_vertex_adc_health_with_probe(
    timeout: Duration,
    probe: &dyn GcloudProbe,
) -> ProviderHealthStatus {
    match probe.run(timeout) {
        Ok(output) => classify_gcloud_output(&output),
        Err(err) => classify_gcloud_io_error(&err, timeout),
    }
}

/// Probes Vertex ADC credentials by running an arbitrary command with `timeout`.
pub fn check_vertex_adc_health_with_command(
    cmd: &mut Command,
    timeout: Duration,
) -> ProviderHealthStatus {
    match output_with_timeout(cmd, timeout) {
        Ok(output) => classify_gcloud_output(&output),
        Err(err) => classify_gcloud_io_error(&err, timeout),
    }
}

/// Classifies the result of `gcloud auth application-default print-access-token` without
/// retaining or exposing any returned access token.
pub fn classify_gcloud_output(output: &Output) -> ProviderHealthStatus {
    if output.status.success() {
        return match std::str::from_utf8(&output.stdout) {
            Ok(s) if !s.trim().is_empty() => ProviderHealthStatus::Healthy,
            Ok(_) => ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "gcloud returned an empty application-default access token".to_string(),
                recovery_command: Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
            },
            Err(_) => ProviderHealthStatus::AuthExpired {
                provider: "vertex".to_string(),
                message: "gcloud returned non-UTF-8 application-default access token output"
                    .to_string(),
                recovery_command: Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
            },
        };
    }

    let stderr = String::from_utf8_lossy(&output.stderr);
    let stderr_trimmed = stderr.trim();
    if !stderr_trimmed.is_empty() {
        return classify_gcloud_error_text(stderr_trimmed, output.status.code());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    classify_gcloud_error_text(stdout.trim(), output.status.code())
}

/// Classifies an I/O error from launching or waiting on `gcloud`.
pub fn classify_gcloud_io_error(err: &std::io::Error, timeout: Duration) -> ProviderHealthStatus {
    match err.kind() {
        std::io::ErrorKind::TimedOut => ProviderHealthStatus::ConnectivityError {
            provider: "vertex".to_string(),
            message: format!(
                "gcloud ADC token probe timed out after {}",
                format_duration_concise(timeout)
            ),
        },
        std::io::ErrorKind::NotFound => ProviderHealthStatus::Misconfigured {
            provider: "vertex".to_string(),
            message: format!(
                "`gcloud` CLI was not found in PATH; install Google Cloud SDK and run `{GCLOUD_ADC_RECOVERY_COMMAND}`"
            ),
        },
        std::io::ErrorKind::PermissionDenied => ProviderHealthStatus::Misconfigured {
            provider: "vertex".to_string(),
            message: format!("permission denied running `gcloud` ADC token probe: {err}"),
        },
        _ => ProviderHealthStatus::ConnectivityError {
            provider: "vertex".to_string(),
            message: format!("failed to run gcloud ADC token probe: {err}"),
        },
    }
}

/// Classifies a provider error or raw error text as a non-retryable authentication failure.
pub fn classify_auth_error<'a>(input: impl Into<AuthErrorInput<'a>>) -> Option<AuthFailureInfo> {
    match input.into() {
        AuthErrorInput::Error(err) => classify_provider_error(err),
        AuthErrorInput::Text(text) => classify_raw_auth_text(text),
    }
}

pub(crate) fn classify_gcloud_stderr_for_provider_error(
    stderr: &str,
    exit_code: Option<i32>,
) -> ProviderError {
    match classify_gcloud_error_text(stderr.trim(), exit_code) {
        ProviderHealthStatus::ConnectivityError { message, .. } => {
            ProviderError::Transport(message)
        }
        ProviderHealthStatus::AuthExpired {
            message,
            recovery_command,
            ..
        } => {
            if let Some(cmd) = recovery_command {
                if !message.contains(&cmd) {
                    return ProviderError::Auth(format!("{message}; run `{cmd}`"));
                }
            }
            ProviderError::Auth(message)
        }
        ProviderHealthStatus::Misconfigured { message, .. } => ProviderError::Auth(message),
        ProviderHealthStatus::Healthy => ProviderError::Auth(format!(
            "gcloud failed to print access token; run `{GCLOUD_ADC_RECOVERY_COMMAND}`"
        )),
    }
}

pub(crate) fn is_connectivity_error_text(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    CONNECTIVITY_MARKERS.iter().any(|m| lower.contains(m))
}

pub(crate) fn has_explicit_gcloud_auth_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    EXPLICIT_GCLOUD_AUTH_MARKERS
        .iter()
        .any(|m| lower.contains(m))
}

const EXPLICIT_GCLOUD_AUTH_MARKERS: &[&str] = &[
    "invalid_grant",
    "reauthentication is needed",
    "reauth",
    "rapt_required",
    "could not automatically determine credentials",
    "token has been expired or revoked",
    "credential has expired",
    "credentials have expired",
    "no active account",
    "not logged in",
    "application default credentials were not found",
];

const GENERAL_GCLOUD_AUTH_MARKERS: &[&str] = &[
    "there was a problem refreshing your current auth tokens",
    "run: gcloud auth application-default login",
    "gcloud auth application-default login",
    "application-default login",
];

const CONNECTIVITY_MARKERS: &[&str] = &[
    "temporary failure in name resolution",
    "failed to establish a new connection",
    "timed out",
    "timeout",
    "connectionerror",
    "newconnectionerror",
    "network is unreachable",
    "name or service not known",
    "nodename nor servname provided",
    "connection refused",
    "connection reset",
    "max retries exceeded",
    "certificate verify failed",
    "tls handshake",
    "sslerror",
    "unable to reach",
    "could not reach",
];

const GENERIC_AUTH_TEXT_MARKERS: &[&str] = &[
    "invalid_grant",
    "reauthentication is needed",
    "reauth",
    "could not automatically determine credentials",
    "there was a problem refreshing your current auth tokens",
    "gcloud auth application-default login",
    "token has been expired or revoked",
    "token expired",
    "unauthenticated",
    "invalid_api_key",
    "invalid api key",
    "authentication_error",
    "authentication failed",
    "unauthorized",
    "401 unauthorized",
    "403 forbidden",
    "http 401",
    "http 403",
    "status 401",
    "status 403",
    "returned 401",
    "returned 403",
];

fn classify_gcloud_error_text(text: &str, exit_code: Option<i32>) -> ProviderHealthStatus {
    let lower = text.to_ascii_lowercase();
    let explicit_auth = has_explicit_gcloud_auth_marker(&lower);
    let connectivity = is_connectivity_error_text(&lower);

    if explicit_auth {
        return ProviderHealthStatus::AuthExpired {
            provider: "vertex".to_string(),
            message: summarize_gcloud_auth_error(text),
            recovery_command: Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
        };
    }

    if connectivity {
        return ProviderHealthStatus::ConnectivityError {
            provider: "vertex".to_string(),
            message: summarize_diagnostic(text, "gcloud ADC network connectivity failure"),
        };
    }

    if GENERAL_GCLOUD_AUTH_MARKERS
        .iter()
        .any(|m| lower.contains(m))
    {
        return ProviderHealthStatus::AuthExpired {
            provider: "vertex".to_string(),
            message: summarize_gcloud_auth_error(text),
            recovery_command: Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
        };
    }

    let fallback = match exit_code {
        Some(code) => format!("gcloud ADC token probe failed (exit status {code})"),
        None => "gcloud ADC token probe failed".to_string(),
    };
    ProviderHealthStatus::AuthExpired {
        provider: "vertex".to_string(),
        message: summarize_diagnostic(text, &fallback),
        recovery_command: Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
    }
}

fn classify_provider_error(err: &ProviderError) -> Option<AuthFailureInfo> {
    match err {
        ProviderError::Auth(msg) => {
            if is_connectivity_error_text(msg) && !has_explicit_gcloud_auth_marker(msg) {
                return None;
            }
            let (provider, recovery_command) = detect_provider_and_recovery(msg);
            Some(AuthFailureInfo {
                provider,
                message: summarize_diagnostic(msg, "provider authentication failed"),
                recovery_command,
                retryable: false,
            })
        }
        ProviderError::Api { status, body } => {
            if matches!(status, 401 | 403) {
                let (provider, recovery_command) = detect_provider_and_recovery(body);
                let fallback = if *status == 401 {
                    "provider rejected credentials with HTTP 401 Unauthorized"
                } else {
                    "provider rejected request with HTTP 403 Forbidden"
                };
                return Some(AuthFailureInfo {
                    provider,
                    message: summarize_diagnostic(body, fallback),
                    recovery_command,
                    retryable: false,
                });
            }
            classify_raw_auth_text(body)
        }
        ProviderError::Transport(msg) => {
            if has_explicit_gcloud_auth_marker(msg) {
                let (provider, recovery_command) = detect_provider_and_recovery(msg);
                return Some(AuthFailureInfo {
                    provider,
                    message: summarize_diagnostic(msg, "provider authentication failed"),
                    recovery_command,
                    retryable: false,
                });
            }
            None
        }
        ProviderError::MissingKey(_) | ProviderError::Parse(_) | ProviderError::NoAnswer { .. } => {
            None
        }
    }
}

fn classify_raw_auth_text(text: &str) -> Option<AuthFailureInfo> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if is_connectivity_error_text(&lower) && !has_explicit_gcloud_auth_marker(&lower) {
        return None;
    }
    if !GENERIC_AUTH_TEXT_MARKERS.iter().any(|m| lower.contains(m))
        && !has_explicit_gcloud_auth_marker(&lower)
    {
        return None;
    }
    let (provider, recovery_command) = detect_provider_and_recovery(trimmed);
    let message = if provider == "vertex" {
        summarize_gcloud_auth_error(trimmed)
    } else {
        summarize_diagnostic(trimmed, "provider authentication failed")
    };
    Some(AuthFailureInfo {
        provider,
        message,
        recovery_command,
        retryable: false,
    })
}

fn detect_provider_and_recovery(text: &str) -> (String, Option<String>) {
    let lower = text.to_ascii_lowercase();
    if lower.contains("gcloud")
        || lower.contains("application-default")
        || lower.contains("application default")
        || lower.contains("invalid_grant")
        || lower.contains("reauthentication is needed")
        || lower.contains("reauth")
        || lower.contains("rapt_required")
        || lower.contains("vertex")
        || lower.contains("google_application_credentials")
        || lower.contains("could not automatically determine credentials")
        || lower.contains("there was a problem refreshing your current auth tokens")
    {
        return (
            "vertex".to_string(),
            Some(GCLOUD_ADC_RECOVERY_COMMAND.to_string()),
        );
    }
    if lower.contains("chatgpt") || lower.contains("codex") || lower.contains("auth.json") {
        return (
            "chatgpt".to_string(),
            Some(CHATGPT_RECOVERY_COMMAND.to_string()),
        );
    }
    if lower.contains("anthropic") {
        return ("anthropic".to_string(), None);
    }
    if lower.contains("openai") {
        return ("openai".to_string(), None);
    }
    if lower.contains("openrouter") {
        return ("openrouter".to_string(), None);
    }
    if lower.contains("gemini") || lower.contains("goog") {
        return ("gemini".to_string(), None);
    }
    ("provider".to_string(), None)
}

fn summarize_gcloud_auth_error(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if lower.contains("invalid_grant")
        || lower.contains("reauthentication is needed")
        || lower.contains("reauth")
        || lower.contains("rapt_required")
        || lower.contains("token has been expired or revoked")
    {
        return "Google Cloud ADC session expired or requires reauthentication".to_string();
    }
    if lower.contains("could not automatically determine credentials")
        || lower.contains("application default credentials were not found")
        || lower.contains("not logged in")
    {
        return "Google Cloud Application Default Credentials are missing".to_string();
    }
    if lower.contains("there was a problem refreshing your current auth tokens") {
        return "Google Cloud ADC token refresh failed".to_string();
    }
    summarize_diagnostic(text, "Google Cloud ADC credentials are invalid or expired")
}

fn summarize_diagnostic(text: &str, fallback: &str) -> String {
    let Some(first_line) = text.lines().map(str::trim).find(|line| !line.is_empty()) else {
        return fallback.to_string();
    };
    const MAX_LEN: usize = 240;
    if first_line.chars().count() <= MAX_LEN {
        first_line.to_string()
    } else {
        let mut s: String = first_line.chars().take(MAX_LEN).collect();
        s.push_str("...");
        s
    }
}

fn format_duration_concise(d: Duration) -> String {
    if d.as_secs() > 0 && d.subsec_millis() == 0 {
        format!("{}s", d.as_secs())
    } else if d.as_secs() > 0 {
        format!("{:.1}s", d.as_secs_f64())
    } else {
        format!("{}ms", d.as_millis())
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn default_codex_home() -> PathBuf {
    if let Some(h) = non_empty_env("CODEX_HOME") {
        return PathBuf::from(h.trim());
    }
    if let Some(home) = non_empty_env("HOME") {
        return PathBuf::from(home).join(".codex");
    }
    PathBuf::from(".codex")
}

fn current_unix_secs() -> Result<u64, std::time::SystemTimeError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
}

fn check_chatgpt_health(home: &Path, now_unix: u64) -> ProviderHealthStatus {
    match ChatGpt::from_codex_home(home, now_unix) {
        Ok(_) => ProviderHealthStatus::Healthy,
        Err(ProviderError::MissingKey(_)) => ProviderHealthStatus::Misconfigured {
            provider: "chatgpt".to_string(),
            message: format!(
                "ChatGPT credentials not found at {}; run `{CHATGPT_RECOVERY_COMMAND}`",
                home.join("auth.json").display()
            ),
        },
        Err(ProviderError::Auth(msg)) => ProviderHealthStatus::AuthExpired {
            provider: "chatgpt".to_string(),
            message: msg,
            recovery_command: Some(CHATGPT_RECOVERY_COMMAND.to_string()),
        },
        Err(other) => ProviderHealthStatus::Misconfigured {
            provider: "chatgpt".to_string(),
            message: other.to_string(),
        },
    }
}
