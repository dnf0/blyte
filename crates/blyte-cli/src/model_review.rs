use std::cell::RefCell;
use std::path::Path;
use std::process::Command;

pub const DEFAULT_REVIEW_EFFORT: &str = "low";

fn default_gemini_review_base_model() -> String {
    let (base_model, _) =
        blyte_provider::gemini::split_effort(blyte_provider::gemini::DEFAULT_MODEL);
    base_model
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FixRoundReviewContext {
    pub base_sha: String,
    pub prior_findings: String,
}

thread_local! {
    static FIX_ROUND_REVIEW_SCOPE: RefCell<Option<(String, FixRoundReviewContext)>> =
        const { RefCell::new(None) };
}

pub struct FixRoundReviewGuard {
    previous: Option<(String, FixRoundReviewContext)>,
}

impl Drop for FixRoundReviewGuard {
    fn drop(&mut self) {
        let prev = self.previous.take();
        FIX_ROUND_REVIEW_SCOPE.with(|slot| {
            *slot.borrow_mut() = prev;
        });
    }
}

pub fn format_prior_findings(
    fallbacks: &[crate::fix_round::ConfirmedFallback],
    concerns: &[Concern],
) -> String {
    let mut lines = Vec::new();
    for fb in fallbacks {
        lines.push(format!(
            "- [fallback] {}:{} {}",
            fb.file, fb.line, fb.reason
        ));
    }
    for concern in concerns {
        lines.push(format!("- {}", format_concern(concern)));
    }
    lines.join("\n")
}

pub fn scope_fix_round_review(
    id: &str,
    pre_round_sha: &str,
    fallbacks: &[crate::fix_round::ConfirmedFallback],
    concerns: &[Concern],
) -> FixRoundReviewGuard {
    let ctx = FixRoundReviewContext {
        base_sha: pre_round_sha.to_string(),
        prior_findings: format_prior_findings(fallbacks, concerns),
    };
    let previous =
        FIX_ROUND_REVIEW_SCOPE.with(|slot| slot.borrow_mut().replace((id.to_string(), ctx)));
    FixRoundReviewGuard { previous }
}

fn active_fix_round_review(id: &str) -> Option<FixRoundReviewContext> {
    FIX_ROUND_REVIEW_SCOPE.with(|slot| {
        slot.borrow()
            .as_ref()
            .filter(|(scope_id, _)| scope_id == id)
            .map(|(_, ctx)| ctx.clone())
    })
}

pub fn review_effort() -> String {
    if let Ok(raw) = std::env::var("BLYTE_REVIEW_EFFORT") {
        let lowered = raw.trim().to_ascii_lowercase();
        if matches!(lowered.as_str(), "low" | "medium" | "high") {
            return lowered;
        }
    }
    DEFAULT_REVIEW_EFFORT.to_string()
}

pub fn review_model_spec_with_env(
    model: Option<&str>,
    env_model: Option<&str>,
    effort: &str,
) -> Option<String> {
    let candidate = model
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| env_model.map(str::trim).filter(|s| !s.is_empty()));

    if blyte_provider::detect_provider_kind(candidate) != blyte_provider::ProviderKind::Gemini {
        return candidate.map(String::from);
    }

    let default_base = default_gemini_review_base_model();
    match candidate {
        None => Some(format!("{default_base}-{effort}")),
        Some("vertex") => Some(format!("vertex/{default_base}-{effort}")),
        Some("gemini") => Some(format!("gemini/{default_base}-{effort}")),
        Some(spec) => {
            let (prefix, rest) = if let Some(r) = spec.strip_prefix("vertex/") {
                ("vertex/", r)
            } else if let Some(r) = spec.strip_prefix("gemini/") {
                ("gemini/", r)
            } else {
                ("", spec)
            };
            if rest.is_empty() {
                return Some(format!("{prefix}{default_base}-{effort}"));
            }
            let (base_model, _) = blyte_provider::gemini::split_effort(rest);
            Some(format!("{prefix}{base_model}-{effort}"))
        }
    }
}

pub fn review_model_spec(model: Option<&str>, effort: &str) -> Option<String> {
    let env_model = std::env::var("BLYTE_MODEL").ok();
    review_model_spec_with_env(model, env_model.as_deref(), effort)
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Concern {
    pub file: String,
    pub line: Option<u64>,
    pub severity: String,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FallbackVerdict {
    pub file: String,
    pub line: usize,
    pub verdict: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedReview {
    pub concerns: Vec<Concern>,
    pub fallbacks: Vec<FallbackVerdict>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SavedModelReview {
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub concerns: Vec<Concern>,
    #[serde(default)]
    pub fallbacks: Vec<FallbackVerdict>,
    #[serde(default)]
    pub ts: u64,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ModelReviewResult {
    pub status: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(default)]
    pub concerns: Vec<Concern>,
    #[serde(default)]
    pub fallbacks: Vec<FallbackVerdict>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ModelReviewResult {
    pub fn ok(model: String, cost_usd: Option<f64>, concerns: Vec<Concern>) -> Self {
        Self {
            status: "ok".to_string(),
            model: Some(model),
            cost_usd,
            concerns,
            fallbacks: Vec::new(),
            error: None,
        }
    }

    pub fn with_fallbacks(mut self, fallbacks: Vec<FallbackVerdict>) -> Self {
        self.fallbacks = fallbacks;
        self
    }

    pub fn failed(model: Option<String>, cost_usd: Option<f64>, error: impl Into<String>) -> Self {
        Self {
            status: "failed".to_string(),
            model,
            cost_usd,
            concerns: Vec::new(),
            fallbacks: Vec::new(),
            error: Some(error.into()),
        }
    }

    pub fn has_findings(&self) -> bool {
        !self.is_failed() && !self.concerns.is_empty()
    }

    pub fn is_failed(&self) -> bool {
        self.status != "ok"
            || self.error.is_some()
            || self.model.as_deref().is_none_or(|m| m.trim().is_empty())
    }

    pub fn validate(&self) -> Result<(), String> {
        if self.status == "ok" {
            if self.error.is_some() {
                return Err("status \"ok\" cannot carry an error".to_string());
            }
            if self.model.as_deref().is_none_or(|m| m.trim().is_empty()) {
                return Err("status \"ok\" is missing model".to_string());
            }
            Ok(())
        } else if self.error.as_deref().is_none_or(|e| e.trim().is_empty()) {
            Err(format!("status {:?} is missing error", self.status))
        } else {
            Ok(())
        }
    }

    pub fn failure_detail(&self) -> String {
        if let Some(err) = self.error.as_deref().filter(|s| !s.trim().is_empty()) {
            return err.to_string();
        }
        let raw = serde_json::to_string(self)
            .map(|s| first_200(&s))
            .unwrap_or_else(|e| format!("status={:?} ({e})", self.status));
        if self.status == "ok" && self.model.as_deref().is_none_or(|m| m.trim().is_empty()) {
            format!("malformed model review result (missing model): {raw}")
        } else {
            format!("malformed model review result (missing error): {raw}")
        }
    }

    pub fn flag(&self) -> Option<String> {
        if self.is_failed() {
            let reason = self.failure_detail();
            return Some(sanitize_flag(format!("model review failed: {reason}")));
        }
        if self.has_findings() {
            let first = format_concern(&self.concerns[0]);
            let msg = if self.concerns.len() == 1 {
                format!("model review (1 concern): {first}")
            } else {
                format!(
                    "model review ({} concerns): {first} (and {} more)",
                    self.concerns.len(),
                    self.concerns.len() - 1
                )
            };
            return Some(sanitize_flag(msg));
        }
        None
    }
}

fn sanitize_flag(flag: String) -> String {
    let single_line = flag.lines().next().unwrap_or("").to_string();
    if single_line.chars().count() > 200 {
        single_line.chars().take(200).collect()
    } else {
        single_line
    }
}

pub const SYSTEM_PROMPT: &str = "\
You are a senior software engineer performing a first review of a code diff against a task specification.
Review the diff against the task. Raise only concrete problems a reviewer must look at:
- the task's requirements not met
- a behaviour or edge case the task names but the code or tests miss
- changes outside what the task asks for
- tests that could pass with a wrong implementation
- risky commands or deleted tests

Do not make style comments.
Raise at most 10 concerns.
Answer with only a JSON object with the following schema:
{\"concerns\": [{\"file\": \"<path>\", \"line\": <line number or null>, \"severity\": \"high\" | \"medium\" | \"low\", \"text\": \"<description>\"}], \"fallbacks\": [{\"file\": \"<path>\", \"line\": <line number>, \"verdict\": \"fallback\" | \"not_fallback\", \"reason\": \"<one sentence>\"}]}
Return {\"concerns\": [], \"fallbacks\": []} when there is nothing to raise and no fallback candidates were listed. Do not include any text or markdown outside the JSON object.";

/// System prompt + user message. The user message holds, in this order: the task text
/// (under "## Task"), `git diff --stat`, the full diff (under "## Diff"), and when
/// fallback candidates are present, a section listing each candidate and the fallback definition.
pub fn build_request(
    task: &str,
    stat: &str,
    diff: &str,
    candidates: &[crate::fallback_check::Finding],
) -> blyte_provider::Request {
    build_request_with_prior(task, stat, diff, candidates, None)
}

pub fn build_request_with_prior(
    task: &str,
    stat: &str,
    diff: &str,
    candidates: &[crate::fallback_check::Finding],
    prior_findings: Option<&str>,
) -> blyte_provider::Request {
    let diff_text = if diff.chars().count() > 200_000 {
        let cutoff = diff
            .char_indices()
            .nth(200_000)
            .map(|(i, _)| i)
            .unwrap_or(diff.len());
        let mut s = diff[..cutoff].to_string();
        if !s.ends_with('\n') {
            s.push('\n');
        }
        s.push_str("[diff truncated]\n");
        s
    } else {
        diff.to_string()
    };

    let mut user_msg = String::new();
    user_msg.push_str("## Task\n");
    user_msg.push_str(task);
    if !user_msg.ends_with('\n') {
        user_msg.push('\n');
    }
    user_msg.push('\n');

    if let Some(prior) = prior_findings.map(str::trim).filter(|s| !s.is_empty()) {
        user_msg.push_str("## Prior findings\n");
        user_msg.push_str(
            "This is a fix-round re-review. The diff below covers only the fix-round commits. Check whether these prior findings are resolved and flag any remaining or newly introduced issues:\n",
        );
        user_msg.push_str(prior);
        user_msg.push_str("\n\n");
    }

    let stat_trimmed = stat.trim();
    if !stat_trimmed.is_empty() {
        user_msg.push_str(stat_trimmed);
        user_msg.push_str("\n\n");
    }

    user_msg.push_str("## Diff\n");
    user_msg.push_str(&diff_text);
    if !user_msg.ends_with('\n') {
        user_msg.push('\n');
    }

    if !candidates.is_empty() {
        user_msg.push_str("\n## Fallback candidates\n");
        user_msg.push_str(
            "Judge each candidate below as \"fallback\" or \"not_fallback\" and return one entry in \"fallbacks\" for every candidate listed.\n\
A fallback is code that substitutes a default, a guess, an empty result or a silent skip when something is missing, unknown or unreadable, instead of failing with an error that names it.\n\
Decide each one with this test, and apply it the same way to every candidate: when the operation on the line fails, or the value it reads is absent, does the program carry on with a substitute value? If it does, the verdict is \"fallback\". That includes a wrapper that turns an error into true, false or an empty list, whoever calls it, and a filesystem or command call (such as resolving a path) whose failure is replaced by the unresolved input.\n\
The verdict is \"not_fallback\" only when one of these holds, and the reason must say which: (1) the value is optional by design and the line only chooses how its absence is shown or defaulted, with no failed operation behind it; (2) the substitute is a default that the task or a comment in the code states is intended; (3) the operation cannot fail or be absent at this point because the code has already checked it.\n\
Whether the line existed before this change, or was only moved, does not change the verdict.\n\n",
        );
        for c in candidates {
            user_msg.push_str(&format!(
                "- {}:{} [{}] {}\n",
                c.file, c.line, c.pattern, c.text
            ));
        }
    }

    blyte_provider::Request {
        system: SYSTEM_PROMPT.to_string(),
        messages: vec![blyte_provider::Message::User(user_msg)],
        tools: Vec::new(),
        max_output_tokens: Some(32_000),
        timeout: None,
    }
}

/// Parse the model's JSON object reply `{"concerns": [...], "fallbacks": [...]}`.
/// A bare array is a parse error. An unknown fallback verdict is a parse error.
/// When `expect_fallbacks` is true, a missing `"fallbacks"` key is a parse error.
/// Empty or whitespace-only text → Err("empty response").
pub fn parse(text: &str, expect_fallbacks: bool) -> Result<ParsedReview, String> {
    if text.trim().is_empty() {
        return Err("empty response".to_string());
    }
    let candidate = extract_json_candidate(text);
    let value: serde_json::Value = match candidate {
        Some(s) => match serde_json::from_str(s) {
            Ok(v) => v,
            Err(_) => {
                if let (Some(start), Some(end)) = (text.find('{'), text.rfind('}')) {
                    if end >= start {
                        match serde_json::from_str(&text[start..=end]) {
                            Ok(v) => v,
                            Err(_) => return Err(first_200(text)),
                        }
                    } else {
                        return Err(first_200(text));
                    }
                } else {
                    return Err(first_200(text));
                }
            }
        },
        None => return Err(first_200(text)),
    };

    let mut map = match value {
        serde_json::Value::Object(map) => map,
        serde_json::Value::Array(_) => {
            return Err(format!(
                "expected JSON object, got bare array: {}",
                first_200(text)
            ));
        }
        _ => return Err(first_200(text)),
    };

    let concerns_arr = match map.remove("concerns") {
        Some(serde_json::Value::Array(arr)) => arr,
        _ => {
            return Err(format!(
                "missing or invalid \"concerns\" array: {}",
                first_200(text)
            ));
        }
    };

    let fallbacks_arr = match map.remove("fallbacks") {
        Some(serde_json::Value::Array(arr)) => arr,
        Some(_) => {
            return Err(format!(
                "invalid \"fallbacks\" field (expected array): {}",
                first_200(text)
            ));
        }
        None => {
            if expect_fallbacks {
                return Err(format!(
                    "missing \"fallbacks\" key in model review response: {}",
                    first_200(text)
                ));
            }
            Vec::new()
        }
    };

    let mut concerns = Vec::new();
    for item in concerns_arr {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let text_val = match obj.get("text").and_then(|t| t.as_str()) {
            Some(t) => t.to_string(),
            None => continue,
        };
        let file = obj
            .get("file")
            .and_then(|f| f.as_str())
            .unwrap_or("")
            .to_string();
        let line = obj.get("line").and_then(|l| {
            l.as_u64()
                .or_else(|| l.as_str().and_then(|s| s.parse::<u64>().ok()))
        });
        let severity = match obj.get("severity").and_then(|s| s.as_str()) {
            Some(s) if s.eq_ignore_ascii_case("high") => "high".to_string(),
            Some(s) if s.eq_ignore_ascii_case("medium") => "medium".to_string(),
            Some(s) if s.eq_ignore_ascii_case("low") => "low".to_string(),
            _ => "low".to_string(),
        };
        concerns.push(Concern {
            file,
            line,
            severity,
            text: text_val,
        });
    }

    let mut fallbacks = Vec::with_capacity(fallbacks_arr.len());
    for item in fallbacks_arr {
        let Some(obj) = item.as_object() else {
            return Err(format!(
                "invalid fallback entry (expected object): {}",
                first_200(text)
            ));
        };
        let Some(file) = obj.get("file").and_then(|v| v.as_str()) else {
            return Err(format!(
                "fallback entry missing \"file\": {}",
                first_200(text)
            ));
        };
        let Some(line) = obj
            .get("line")
            .and_then(|v| {
                v.as_u64()
                    .or_else(|| v.as_str().and_then(|s| s.parse::<u64>().ok()))
            })
            .and_then(|n| usize::try_from(n).ok())
        else {
            return Err(format!(
                "fallback entry missing valid \"line\": {}",
                first_200(text)
            ));
        };
        let Some(verdict) = obj.get("verdict").and_then(|v| v.as_str()) else {
            return Err(format!(
                "fallback entry missing \"verdict\": {}",
                first_200(text)
            ));
        };
        if verdict != "fallback" && verdict != "not_fallback" {
            return Err(format!(
                "unknown fallback verdict {verdict:?} (expected \"fallback\" or \"not_fallback\"): {}",
                first_200(text)
            ));
        }
        let Some(reason) = obj.get("reason").and_then(|v| v.as_str()) else {
            return Err(format!(
                "fallback entry missing \"reason\": {}",
                first_200(text)
            ));
        };
        fallbacks.push(FallbackVerdict {
            file: file.to_string(),
            line,
            verdict: verdict.to_string(),
            reason: reason.to_string(),
        });
    }

    Ok(ParsedReview {
        concerns,
        fallbacks,
    })
}

fn first_200(text: &str) -> String {
    text.chars().take(200).collect()
}

fn extract_json_candidate(text: &str) -> Option<&str> {
    if let Some(start) = text.find("```json") {
        let content_start = start + 7;
        if let Some(end) = text[content_start..].find("```") {
            return Some(text[content_start..content_start + end].trim());
        }
    }
    if let Some(start) = text.find("```") {
        let after_fence = &text[start + 3..];
        let content_start = if let Some(nl) = after_fence.find('\n') {
            nl + 1
        } else {
            0
        };
        if let Some(end) = after_fence[content_start..].find("```") {
            return Some(after_fence[content_start..content_start + end].trim());
        }
    }
    let trimmed = text.trim();
    if trimmed.starts_with('[') {
        return Some(trimmed);
    }
    if let Some(start) = text.find('{') {
        if let Some(end) = text.rfind('}') {
            if end >= start {
                return Some(&text[start..=end]);
            }
        }
    }
    None
}

fn severity_rank(sev: &str) -> u8 {
    match sev.to_ascii_lowercase().as_str() {
        "high" => 0,
        "medium" => 1,
        "low" => 2,
        _ => 3,
    }
}

pub fn parse_error_message(err: &str, finish: Option<&str>) -> String {
    match finish {
        Some(reason) if !reason.is_empty() => format!("{err} (finish reason: {reason})"),
        _ => err.to_string(),
    }
}

pub fn sort_concerns(concerns: &mut [Concern]) {
    concerns.sort_by_key(|c| severity_rank(&c.severity));
}

pub fn format_concern(c: &Concern) -> String {
    if let Some(line) = c.line {
        format!("[{}] {}:{} {}", c.severity, c.file, line, c.text)
    } else {
        format!("[{}] {} {}", c.severity, c.file, c.text)
    }
}

/// Maximum number of provider attempts for a single model-review request.
pub const MODEL_REVIEW_MAX_ATTEMPTS: usize = 4;

const MODEL_REVIEW_RETRY_BACKOFFS: &[std::time::Duration] = &[
    std::time::Duration::from_secs(2),
    std::time::Duration::from_secs(4),
    std::time::Duration::from_secs(8),
];

/// Returns whether a provider error during model review is a transient transport or HTTP failure.
pub fn is_retryable_review_error(err: &blyte_provider::ProviderError) -> bool {
    if err.is_auth_error() {
        return false;
    }
    match err {
        blyte_provider::ProviderError::Transport(_) => true,
        blyte_provider::ProviderError::Api { status, .. } => {
            blyte_provider::ProviderError::is_transient_http_status(*status)
        }
        blyte_provider::ProviderError::MissingKey(_)
        | blyte_provider::ProviderError::Auth(_)
        | blyte_provider::ProviderError::Parse(_)
        | blyte_provider::ProviderError::NoAnswer { .. } => false,
    }
}

fn format_retry_delay(delay: std::time::Duration) -> String {
    if delay.is_zero() {
        "0s".to_string()
    } else if delay.subsec_nanos() == 0 {
        format!("{}s", delay.as_secs())
    } else {
        format!("{delay:?}")
    }
}

fn complete_with_retry(
    provider: &dyn blyte_provider::Provider,
    req: &blyte_provider::Request,
    max_attempts: usize,
    backoffs: &[std::time::Duration],
) -> Result<blyte_provider::Response, blyte_provider::ProviderError> {
    let total_attempts = max_attempts.max(1);
    let mut attempt = 1usize;
    loop {
        match provider.complete(req) {
            Ok(resp) => return Ok(resp),
            Err(err) => {
                if attempt >= total_attempts || !is_retryable_review_error(&err) {
                    return Err(err);
                }
                let base_delay = backoffs
                    .get(attempt - 1)
                    .copied()
                    .or_else(|| backoffs.last().copied())
                    .unwrap_or(std::time::Duration::ZERO);
                let delay = match err.retry_after() {
                    Some(hint) if !base_delay.is_zero() => {
                        base_delay.max(hint.min(std::time::Duration::from_secs(60)))
                    }
                    _ => base_delay,
                };
                eprintln!(
                    "model review: transient error on attempt {attempt}/{total_attempts} ({err}); retrying in {}",
                    format_retry_delay(delay)
                );
                if !delay.is_zero() {
                    std::thread::sleep(delay);
                }
                attempt += 1;
            }
        }
    }
}

pub fn run(root: &Path, id: &str, base: &str, wt: &Path) -> ModelReviewResult {
    let start_path = root.join(".wt").join(format!("{id}.start.json"));
    let task_text = match read_task_text(root, &start_path) {
        Some(t) => t,
        None => {
            return finish_failed(root, id, None, None, "task file not found");
        }
    };

    if let Some(env_path) = crate::env_file::default_path() {
        let _ = crate::env_file::load(&env_path);
    }

    let repo_config = match crate::config::load_with_fallback(root) {
        Ok(Some((cfg, _))) => Some(cfg),
        Ok(None) => None,
        Err(e) => {
            return finish_failed(root, id, None, None, e);
        }
    };
    let dispatch_cfg = repo_config.map(|c| c.dispatch).unwrap_or_default();
    let effort = review_effort();
    let review_model = review_model_spec(dispatch_cfg.model.as_deref(), &effort);

    if std::env::var_os("BLYTE_MODEL_TIMEOUT_SECS").is_none() {
        std::env::set_var("BLYTE_MODEL_TIMEOUT_SECS", "600");
    }
    let provider = match blyte_provider::resolve_provider(review_model.as_deref()) {
        Ok(p) => p,
        Err(blyte_provider::ProviderError::MissingKey(key)) => {
            return finish_failed(root, id, None, None, format!("no API key (set {key})"));
        }
        Err(e) => {
            return finish_failed(root, id, None, None, e.to_string());
        }
    };

    run_with_task_and_provider(
        root,
        id,
        base,
        wt,
        &task_text,
        provider.as_ref(),
        MODEL_REVIEW_RETRY_BACKOFFS,
    )
}

pub fn run_with_provider(
    root: &Path,
    id: &str,
    base: &str,
    wt: &Path,
    provider: &dyn blyte_provider::Provider,
) -> ModelReviewResult {
    run_with_provider_and_backoffs(root, id, base, wt, provider, MODEL_REVIEW_RETRY_BACKOFFS)
}

/// Runs model review with an explicit provider and custom retry backoff durations.
pub fn run_with_provider_and_backoffs(
    root: &Path,
    id: &str,
    base: &str,
    wt: &Path,
    provider: &dyn blyte_provider::Provider,
    retry_backoffs: &[std::time::Duration],
) -> ModelReviewResult {
    let start_path = root.join(".wt").join(format!("{id}.start.json"));
    let task_text = match read_task_text(root, &start_path) {
        Some(t) => t,
        None => {
            return finish_failed(
                root,
                id,
                Some(provider.model_id()),
                None,
                "task file not found",
            );
        }
    };
    run_with_task_and_provider(root, id, base, wt, &task_text, provider, retry_backoffs)
}

fn is_max_tokens(finish_reason: Option<&str>) -> bool {
    finish_reason.is_some_and(|r| {
        r.eq_ignore_ascii_case("MAX_TOKENS")
            || r.eq_ignore_ascii_case("length")
            || r.eq_ignore_ascii_case("incomplete")
            || r.eq_ignore_ascii_case("CONTINUATION")
    })
}

fn sum_costs(a: Option<f64>, b: Option<f64>) -> Option<f64> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x + y),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

fn read_start_session(root: &Path, id: &str) -> Option<String> {
    let start_path = root.join(".wt").join(format!("{id}.start.json"));
    let content = std::fs::read_to_string(&start_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&content).ok()?;
    val.get("session")
        .and_then(|v| v.as_str())
        .map(str::to_string)
}

fn resolve_review_session(root: &Path, id: &str) -> Option<String> {
    crate::usage_log::session_from(
        std::env::var("BLYTE_SESSION").ok(),
        read_start_session(root, id),
    )
}

fn record_model_review_usage(
    root: &Path,
    id: &str,
    session: Option<&str>,
    model_id: &str,
    usage: &blyte_provider::Usage,
    cost_usd: Option<f64>,
) {
    let Some(path) = crate::usage_log::default_path() else {
        return;
    };
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (surface, surface_name) = crate::usage_log::surface_from(
        std::env::var(crate::usage_log::SURFACE_ID_ENV).ok(),
        std::env::var(crate::usage_log::SURFACE_NAME_ENV).ok(),
    );
    let entry = crate::usage_log::Entry {
        ts,
        repo: crate::usage_log::repo_of(root),
        session: session.map(str::to_string),
        surface,
        surface_name,
        dispatch: Some(id.to_string()),
        research: false,
        model: model_id.to_string(),
        outcome: "model_review".to_string(),
        turns: 1,
        input: usage.input,
        cached: usage.cached,
        output: usage.output,
        thinking: usage.thinking,
        cost_usd,
    };
    if let Err(err) = crate::usage_log::append(&path, &entry) {
        eprintln!("warning: usage log: {err}");
    }
}

fn run_with_task_and_provider(
    root: &Path,
    id: &str,
    base: &str,
    wt: &Path,
    task_text: &str,
    provider: &dyn blyte_provider::Provider,
    retry_backoffs: &[std::time::Duration],
) -> ModelReviewResult {
    let model_id = provider.model_id();
    let review_session = resolve_review_session(root, id);
    let fix_ctx = active_fix_round_review(id);
    let diff_base = fix_ctx
        .as_ref()
        .map(|ctx| ctx.base_sha.as_str())
        .unwrap_or(base);
    let prior_findings = fix_ctx.as_ref().map(|ctx| ctx.prior_findings.as_str());

    let stat_out = match Command::new("git")
        .args(["diff", "--stat", &format!("{diff_base}..HEAD")])
        .current_dir(wt)
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).trim().to_string(),
        Ok(o) => {
            let err = format!(
                "git diff --stat failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return finish_failed(root, id, Some(model_id), None, err);
        }
        Err(e) => {
            let err = format!("git diff --stat failed: {e}");
            return finish_failed(root, id, Some(model_id), None, err);
        }
    };

    let diff_out = match Command::new("git")
        .args(["diff", &format!("{diff_base}..HEAD")])
        .current_dir(wt)
        .output()
    {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).to_string(),
        Ok(o) => {
            let err = format!(
                "git diff failed: {}",
                String::from_utf8_lossy(&o.stderr).trim()
            );
            return finish_failed(root, id, Some(model_id), None, err);
        }
        Err(e) => {
            let err = format!("git diff failed: {e}");
            return finish_failed(root, id, Some(model_id), None, err);
        }
    };

    let redactor = match blyte_agent::redact::Redactor::for_root(wt) {
        Ok(r) => r,
        Err(err) => {
            return finish_failed(root, id, Some(model_id), None, err);
        }
    };

    let candidates = crate::fallback_check::added_fallbacks(&diff_out);
    let expect_fallbacks = !candidates.is_empty();
    let req =
        build_request_with_prior(task_text, &stat_out, &diff_out, &candidates, prior_findings);
    let sent_req = redactor.redact_request(&req);
    let resp = match complete_with_retry(
        provider,
        &sent_req,
        MODEL_REVIEW_MAX_ATTEMPTS,
        retry_backoffs,
    ) {
        Ok(r) => r,
        Err(e) => {
            return finish_failed(root, id, Some(model_id), None, e.to_string());
        }
    };

    let cost1 = blyte_provider::pricing(&model_id).map(|p| p.cost(&resp.usage));
    record_model_review_usage(
        root,
        id,
        review_session.as_deref(),
        &model_id,
        &resp.usage,
        cost1,
    );

    let (parsed, total_cost) = match parse(&resp.text, expect_fallbacks) {
        Ok(p) => (p, cost1),
        Err(_) if is_max_tokens(resp.finish_reason.as_deref()) => {
            let mut retry_req = req.clone();
            retry_req.max_output_tokens = retry_req.max_output_tokens.map(|n| n.saturating_mul(2));
            let sent_retry_req = redactor.redact_request(&retry_req);
            let resp2 = match complete_with_retry(
                provider,
                &sent_retry_req,
                MODEL_REVIEW_MAX_ATTEMPTS,
                retry_backoffs,
            ) {
                Ok(r) => r,
                Err(e2) => {
                    let err_msg = format!("{e2} (after one retry)");
                    return finish_failed(root, id, Some(model_id), cost1, err_msg);
                }
            };
            let cost2 = blyte_provider::pricing(&model_id).map(|p| p.cost(&resp2.usage));
            record_model_review_usage(
                root,
                id,
                review_session.as_deref(),
                &model_id,
                &resp2.usage,
                cost2,
            );
            let total_cost = sum_costs(cost1, cost2);
            match parse(&resp2.text, expect_fallbacks) {
                Ok(p) => (p, total_cost),
                Err(e2) => {
                    let err_msg = format!(
                        "{} (after one retry)",
                        parse_error_message(&e2, resp2.finish_reason.as_deref())
                    );
                    return finish_failed(root, id, Some(model_id), total_cost, err_msg);
                }
            }
        }
        Err(e) => {
            let err_msg = parse_error_message(&e, resp.finish_reason.as_deref());
            return finish_failed(root, id, Some(model_id), cost1, err_msg);
        }
    };

    let mut concerns = parsed.concerns;
    sort_concerns(&mut concerns);
    let fallbacks = parsed.fallbacks;

    if let Err(save_err) = save_review(
        root,
        id,
        Some(&model_id),
        total_cost,
        concerns.clone(),
        fallbacks.clone(),
        None,
    ) {
        return ModelReviewResult::failed(Some(model_id), total_cost, save_err);
    }
    ModelReviewResult::ok(model_id, total_cost, concerns).with_fallbacks(fallbacks)
}

pub fn format_result(result: &ModelReviewResult) -> String {
    let mut out = String::new();
    if result.is_failed() {
        let err = result.failure_detail();
        out.push_str("== model review\n");
        if err == "task file not found" || err.starts_with("no API key (set ") {
            out.push_str(&format!("skipped: {err}\n"));
        } else {
            out.push_str(&format!("error: {err}\n"));
        }
        return out;
    }

    let Some(model_id) = result.model.as_deref().filter(|m| !m.trim().is_empty()) else {
        let err = result.failure_detail();
        out.push_str("== model review\n");
        out.push_str(&format!("error: {err}\n"));
        return out;
    };
    let cost_str = match result.cost_usd {
        Some(c) => format!("${c:.4}"),
        None => "price unknown".to_string(),
    };
    out.push_str(&format!(
        "== model review (trial: {model_id}, {cost_str})\n"
    ));
    if result.concerns.is_empty() {
        out.push_str("nothing raised\n");
    } else {
        for c in &result.concerns {
            out.push_str(&format!("{}\n", format_concern(c)));
        }
    }
    if !result.fallbacks.is_empty() {
        let confirmed: Vec<&FallbackVerdict> = result
            .fallbacks
            .iter()
            .filter(|f| f.verdict == "fallback")
            .collect();
        let dismissed = result
            .fallbacks
            .iter()
            .filter(|f| f.verdict == "not_fallback")
            .count();
        if !confirmed.is_empty() {
            out.push_str(&format!("confirmed fallbacks ({}):\n", confirmed.len()));
            for f in confirmed {
                out.push_str(&format!("  {}:{} {}\n", f.file, f.line, f.reason));
            }
        }
        out.push_str(&format!("fallback candidates dismissed: {dismissed}\n"));
    }
    out
}

pub fn print_result(result: &ModelReviewResult) {
    print!("{}", format_result(result));
}

fn read_task_text(root: &Path, start_path: &Path) -> Option<String> {
    let content = std::fs::read_to_string(start_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&content).ok()?;
    let task_file_str = val.get("task_file")?.as_str()?;
    let task_path = Path::new(task_file_str);
    if task_path.is_absolute() {
        std::fs::read_to_string(task_path).ok()
    } else {
        std::fs::read_to_string(root.join(task_path))
            .or_else(|_| std::fs::read_to_string(task_path))
            .ok()
    }
}

fn finish_failed(
    root: &Path,
    id: &str,
    model: Option<String>,
    cost_usd: Option<f64>,
    err: impl Into<String>,
) -> ModelReviewResult {
    let orig_err = err.into();
    let final_err = match save_review(
        root,
        id,
        model.as_deref(),
        cost_usd,
        Vec::new(),
        Vec::new(),
        Some(orig_err.clone()),
    ) {
        Ok(()) => orig_err,
        Err(save_err) => format!("{orig_err}; {save_err}"),
    };
    ModelReviewResult::failed(model, cost_usd, final_err)
}

fn save_review(
    root: &Path,
    id: &str,
    model: Option<&str>,
    cost_usd: Option<f64>,
    concerns: Vec<Concern>,
    fallbacks: Vec<FallbackVerdict>,
    error: Option<String>,
) -> Result<(), String> {
    let wt_dir = root.join(".wt");
    let review_path = wt_dir.join(format!("{id}.model-review.json"));
    std::fs::create_dir_all(&wt_dir)
        .map_err(|e| format!("cannot save {}: {e}", review_path.display()))?;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let record = SavedModelReview {
        model: model.map(str::to_string),
        cost_usd,
        concerns,
        fallbacks,
        ts,
        error,
    };
    let json_str = serde_json::to_string_pretty(&record)
        .map_err(|e| format!("cannot serialize {}: {e}", review_path.display()))?;
    std::fs::write(&review_path, json_str + "\n")
        .map_err(|e| format!("cannot write {}: {e}", review_path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fallback_check::Finding;

    #[test]
    fn test_parse_empty_object() {
        let res =
            parse(r#"{"concerns": [], "fallbacks": []}"#, false).expect("parse should succeed");
        assert!(res.concerns.is_empty());
        assert!(res.fallbacks.is_empty());
    }

    #[test]
    fn test_parse_bare_array_is_error() {
        assert!(parse("[]", false).is_err());
        assert!(parse(
            r#"[{"file":"src/a.rs","line":1,"severity":"high","text":"bad"}]"#,
            false
        )
        .is_err());
    }

    #[test]
    fn test_parse_missing_fallbacks_when_expected_is_error() {
        let err = parse(r#"{"concerns": []}"#, true).expect_err("expected error");
        assert!(err.contains("fallbacks"), "{err}");

        let ok = parse(r#"{"concerns": []}"#, false).expect("allowed when no candidates sent");
        assert!(ok.concerns.is_empty());
        assert!(ok.fallbacks.is_empty());
    }

    #[test]
    fn test_parse_unknown_verdict_is_error() {
        let input = r#"{
            "concerns": [],
            "fallbacks": [
                {"file": "src/a.rs", "line": 4, "verdict": "maybe", "reason": "unclear"}
            ]
        }"#;
        let err = parse(input, true).expect_err("expected error for unknown verdict");
        assert!(err.contains("maybe"), "{err}");
    }

    #[test]
    fn test_parse_both_arrays() {
        let input = r#"{
            "concerns": [
                {"file": "src/a.rs", "line": 10, "severity": "high", "text": "missing check"}
            ],
            "fallbacks": [
                {"file": "src/a.rs", "line": 4, "verdict": "fallback", "reason": "hides missing env var"},
                {"file": "src/b.rs", "line": 9, "verdict": "not_fallback", "reason": "documented default port"}
            ]
        }"#;
        let parsed = parse(input, true).expect("parse should succeed");
        assert_eq!(parsed.concerns.len(), 1);
        assert_eq!(parsed.fallbacks.len(), 2);
        assert_eq!(parsed.fallbacks[0].verdict, "fallback");
        assert_eq!(parsed.fallbacks[0].line, 4);
        assert_eq!(parsed.fallbacks[1].verdict, "not_fallback");
        assert_eq!(parsed.fallbacks[1].reason, "documented default port");
    }

    #[test]
    fn test_parse_empty_or_whitespace() {
        assert_eq!(parse("", false), Err("empty response".to_string()));
        assert_eq!(parse("  \n", false), Err("empty response".to_string()));
    }

    #[test]
    fn test_parse_error_message() {
        assert_eq!(
            parse_error_message("empty response", Some("MAX_TOKENS")),
            "empty response (finish reason: MAX_TOKENS)"
        );
        assert_eq!(
            parse_error_message("empty response", None),
            "empty response"
        );
    }

    #[test]
    fn test_parse_fenced_with_prose() {
        let input = r#"
Here is the review of the diff against the task:
```json
{
  "concerns": [
    {
      "file": "crates/blyte-cli/src/foo.rs",
      "line": 42,
      "severity": "high",
      "text": "Task requires error handling here"
    },
    {
      "file": "crates/blyte-cli/src/bar.rs",
      "line": 100,
      "severity": "medium",
      "text": "Missing edge case check"
    }
  ],
  "fallbacks": []
}
```
Overall looks okay otherwise.
"#;
        let parsed = parse(input, false).expect("parse should succeed");
        let concerns = parsed.concerns;
        assert_eq!(concerns.len(), 2);
        assert_eq!(concerns[0].file, "crates/blyte-cli/src/foo.rs");
        assert_eq!(concerns[0].line, Some(42));
        assert_eq!(concerns[0].severity, "high");
        assert_eq!(concerns[0].text, "Task requires error handling here");
        assert_eq!(concerns[1].file, "crates/blyte-cli/src/bar.rs");
        assert_eq!(concerns[1].line, Some(100));
        assert_eq!(concerns[1].severity, "medium");
        assert_eq!(concerns[1].text, "Missing edge case check");
    }

    #[test]
    fn test_parse_normalization_and_filtering() {
        let input = r#"{
            "concerns": [
                {
                    "file": "crates/a.rs",
                    "line": null,
                    "severity": "critical",
                    "text": "A severe issue"
                },
                {
                    "file": "crates/b.rs",
                    "line": 10,
                    "severity": "high"
                }
            ],
            "fallbacks": []
        }"#;
        let parsed = parse(input, false).expect("parse should succeed");
        let concerns = parsed.concerns;
        assert_eq!(concerns.len(), 1);
        assert_eq!(concerns[0].file, "crates/a.rs");
        assert_eq!(concerns[0].line, None);
        assert_eq!(concerns[0].severity, "low");
        assert_eq!(concerns[0].text, "A severe issue");
    }

    #[test]
    fn test_parse_not_json() {
        let err = parse("not json", false).expect_err("should return Err");
        assert!(err.contains("not json"));
    }

    #[test]
    fn test_parse_long_unparseable_truncated_to_200() {
        let input = "not json ".repeat(30);
        assert!(input.chars().count() > 200);
        let err = parse(&input, false).expect_err("should return Err");
        assert_eq!(err.chars().count(), 200);
        assert!(input.starts_with(&err));
    }

    #[test]
    fn test_build_request_diff_truncation() {
        let task = "Implement feature X with full test coverage.";
        let stat = " src/main.rs | 100 ++\n 1 file changed";
        let diff = "a".repeat(300_000);

        let req = build_request(task, stat, &diff, &[]);
        assert_eq!(req.max_output_tokens, Some(32_000));
        assert!(req.tools.is_empty(), "tools should be empty");
        assert_eq!(req.messages.len(), 1);

        let blyte_provider::Message::User(ref msg) = req.messages[0] else {
            panic!("expected user message");
        };

        assert!(
            msg.contains("[diff truncated]"),
            "must contain [diff truncated]"
        );
        assert!(msg.len() < 210_000, "user message length was {}", msg.len());

        let task_pos = msg.find(task).expect("task text missing");
        let diff_pos = msg.find("## Diff").expect("diff header missing");
        assert!(task_pos < diff_pos, "task text must appear before diff");
        assert!(!msg.contains("## Fallback candidates"), "{msg}");
    }

    #[test]
    fn test_build_request_lists_candidates_only_when_present() {
        let req_empty = build_request("task", "stat", "diff", &[]);
        let blyte_provider::Message::User(ref empty_msg) = req_empty.messages[0] else {
            panic!("expected user message");
        };
        assert!(!empty_msg.contains("## Fallback candidates"));

        let candidates = vec![
            Finding {
                file: "src/cfg.rs".to_string(),
                line: 14,
                pattern: "unwrap_or",
                text: "let port = env_port.unwrap_or(8080);".to_string(),
            },
            Finding {
                file: "src/io.rs".to_string(),
                line: 42,
                pattern: "unwrap_or_default",
                text: "let body = read().unwrap_or_default();".to_string(),
            },
        ];
        let req = build_request("task", "stat", "diff", &candidates);
        let blyte_provider::Message::User(ref msg) = req.messages[0] else {
            panic!("expected user message");
        };
        assert!(msg.contains("## Fallback candidates"), "{msg}");
        assert!(
            msg.contains("src/cfg.rs:14 [unwrap_or] let port = env_port.unwrap_or(8080);"),
            "{msg}"
        );
        assert!(
            msg.contains("src/io.rs:42 [unwrap_or_default] let body = read().unwrap_or_default();"),
            "{msg}"
        );
        assert!(
            msg.contains("does the program carry on with a substitute value?")
                && msg.contains("Whether the line existed before this change"),
            "{msg}"
        );
    }

    #[test]
    fn test_build_request_max_output_tokens() {
        let req = build_request("task", "stat", "diff", &[]);
        assert_eq!(req.max_output_tokens, Some(32_000));
    }

    #[test]
    fn test_concerns_sort_and_format() {
        let mut concerns = vec![
            Concern {
                file: "low.rs".to_string(),
                line: Some(1),
                severity: "low".to_string(),
                text: "low issue".to_string(),
            },
            Concern {
                file: "high.rs".to_string(),
                line: None,
                severity: "high".to_string(),
                text: "high issue".to_string(),
            },
            Concern {
                file: "med.rs".to_string(),
                line: Some(2),
                severity: "medium".to_string(),
                text: "medium issue".to_string(),
            },
        ];

        sort_concerns(&mut concerns);

        assert_eq!(concerns[0].severity, "high");
        assert_eq!(concerns[1].severity, "medium");
        assert_eq!(concerns[2].severity, "low");

        assert_eq!(format_concern(&concerns[0]), "[high] high.rs high issue");
        assert_eq!(
            format_concern(&concerns[1]),
            "[medium] med.rs:2 medium issue"
        );
        assert_eq!(format_concern(&concerns[2]), "[low] low.rs:1 low issue");
    }

    #[test]
    fn test_save_review_record() {
        let dir = tempfile::tempdir().unwrap();
        let concerns = vec![Concern {
            file: "foo.rs".to_string(),
            line: Some(5),
            severity: "high".to_string(),
            text: "problem".to_string(),
        }];
        let fallbacks = vec![FallbackVerdict {
            file: "foo.rs".to_string(),
            line: 7,
            verdict: "not_fallback".to_string(),
            reason: "documented default".to_string(),
        }];
        save_review(
            dir.path(),
            "T1",
            Some("gemini/gemini-3.8-flash"),
            Some(0.0012),
            concerns,
            fallbacks,
            None,
        )
        .unwrap();
        let path = dir.path().join(".wt/T1.model-review.json");
        assert!(path.is_file());
        let content = std::fs::read_to_string(&path).unwrap();
        let val: serde_json::Value = serde_json::from_str(&content).unwrap();
        assert_eq!(val["model"], "gemini/gemini-3.8-flash");
        assert_eq!(val["cost_usd"], 0.0012);
        assert_eq!(val["concerns"].as_array().unwrap().len(), 1);
        assert_eq!(val["fallbacks"].as_array().unwrap().len(), 1);
        assert_eq!(val["fallbacks"][0]["verdict"], "not_fallback");
        assert!(val["error"].is_null());
        assert!(val["ts"].as_u64().unwrap() > 0);
    }

    #[test]
    fn test_malformed_result_and_responses_carry_content_without_placeholders() {
        let missing_error = ModelReviewResult {
            status: "error".to_string(),
            model: Some("test-model".to_string()),
            cost_usd: None,
            concerns: Vec::new(),
            fallbacks: Vec::new(),
            error: None,
        };
        assert!(missing_error.is_failed());
        let flag = missing_error.flag().expect("expected flag");
        assert!(!flag.contains("unknown error"), "flag={flag}");
        assert!(!flag.contains('?'), "flag={flag}");
        assert!(flag.contains("test-model"), "flag={flag}");

        let rendered = format_result(&missing_error);
        assert!(!rendered.contains("unknown error"), "rendered={rendered}");
        assert!(!rendered.contains('?'), "rendered={rendered}");
        assert!(rendered.contains("test-model"), "rendered={rendered}");

        let missing_model = ModelReviewResult {
            status: "ok".to_string(),
            model: None,
            cost_usd: None,
            concerns: Vec::new(),
            fallbacks: Vec::new(),
            error: None,
        };
        assert!(missing_model.is_failed());
        let model_flag = missing_model.flag().expect("expected flag");
        assert!(!model_flag.contains("unknown error"), "flag={model_flag}");
        assert!(!model_flag.contains('?'), "flag={model_flag}");
        assert!(model_flag.contains("missing model"), "flag={model_flag}");

        let rendered_missing_model = format_result(&missing_model);
        assert!(
            !rendered_missing_model.contains('?'),
            "rendered={rendered_missing_model}"
        );
        assert!(
            !rendered_missing_model.contains("unknown error"),
            "rendered={rendered_missing_model}"
        );

        let no_price = ModelReviewResult::ok("custom/unpriced".to_string(), None, Vec::new());
        let rendered_no_price = format_result(&no_price);
        assert!(
            rendered_no_price.contains("price unknown"),
            "rendered={rendered_no_price}"
        );
        assert!(
            !rendered_no_price.contains('?'),
            "rendered={rendered_no_price}"
        );

        let bad_missing_fb = r#"{"concerns": [], "extra": "actual-payload-123"}"#;
        let err_fb = parse(bad_missing_fb, true).unwrap_err();
        assert!(err_fb.contains("actual-payload-123"), "err={err_fb}");
        assert!(!err_fb.contains("unknown error"), "err={err_fb}");

        let bad_verdict = r#"{"concerns": [], "fallbacks": [{"file": "a.rs", "line": 1, "verdict": "bogus", "reason": "r"}]}"#;
        let err_v = parse(bad_verdict, true).unwrap_err();
        assert!(err_v.contains("bogus"), "err={err_v}");
        assert!(err_v.contains("a.rs"), "err={err_v}");
    }

    #[test]
    fn test_save_review_errors_when_parent_is_a_file() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(".wt"), "blocking file").unwrap();
        let expected_path = dir.path().join(".wt/T1.model-review.json");
        let err = save_review(
            dir.path(),
            "T1",
            Some("test-model"),
            Some(0.01),
            Vec::new(),
            Vec::new(),
            None,
        )
        .expect_err("expected error when .wt is a file");
        assert!(
            err.contains(&expected_path.display().to_string()),
            "err={err}"
        );

        let res = run(dir.path(), "T1", "HEAD", dir.path());
        assert!(res.is_failed());
        let res_err = res.error.expect("expected error");
        assert!(
            res_err.contains(&expected_path.display().to_string()),
            "res_err={res_err}"
        );
    }

    struct StubReviewProvider {
        model: String,
        responses: std::sync::Mutex<
            std::collections::VecDeque<
                Result<blyte_provider::Response, blyte_provider::ProviderError>,
            >,
        >,
        calls: std::sync::atomic::AtomicUsize,
    }

    impl StubReviewProvider {
        fn new(
            responses: Vec<Result<blyte_provider::Response, blyte_provider::ProviderError>>,
        ) -> Self {
            Self {
                model: "test/review-model".to_string(),
                responses: std::sync::Mutex::new(responses.into()),
                calls: std::sync::atomic::AtomicUsize::new(0),
            }
        }

        fn calls(&self) -> usize {
            self.calls.load(std::sync::atomic::Ordering::SeqCst)
        }
    }

    impl blyte_provider::Provider for StubReviewProvider {
        fn complete(
            &self,
            _req: &blyte_provider::Request,
        ) -> Result<blyte_provider::Response, blyte_provider::ProviderError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.responses
                .lock()
                .unwrap()
                .pop_front()
                .expect("stub provider ran out of queued responses")
        }

        fn model_id(&self) -> String {
            self.model.clone()
        }
    }

    fn stub_request() -> blyte_provider::Request {
        blyte_provider::Request {
            system: "sys".to_string(),
            messages: vec![blyte_provider::Message::User("hi".to_string())],
            tools: Vec::new(),
            max_output_tokens: Some(1024),
            timeout: None,
        }
    }

    fn stub_ok_response(text: &str) -> blyte_provider::Response {
        blyte_provider::Response {
            text: text.to_string(),
            tool_calls: Vec::new(),
            usage: blyte_provider::Usage::default(),
            finish_reason: Some("STOP".to_string()),
        }
    }

    #[test]
    fn test_is_retryable_review_error_classifies_transient_and_non_retryable() {
        assert!(is_retryable_review_error(
            &blyte_provider::ProviderError::Transport(
                "connection reset by peer (os error 54)".into()
            )
        ));
        assert!(is_retryable_review_error(
            &blyte_provider::ProviderError::Transport("request timed out".into())
        ));
        for status in [408, 429, 500, 502, 503, 504, 529] {
            assert!(
                is_retryable_review_error(&blyte_provider::ProviderError::Api {
                    status,
                    body: "upstream unavailable".into(),
                }),
                "expected status {status} to be retryable"
            );
        }

        for status in [400, 401, 403, 404, 422, 501] {
            assert!(
                !is_retryable_review_error(&blyte_provider::ProviderError::Api {
                    status,
                    body: "non-retryable error".into(),
                }),
                "expected status {status} not to be retryable"
            );
        }
        assert!(!is_retryable_review_error(
            &blyte_provider::ProviderError::Auth("token expired".into())
        ));
        assert!(!is_retryable_review_error(
            &blyte_provider::ProviderError::MissingKey("OPENAI_API_KEY")
        ));
        assert!(!is_retryable_review_error(
            &blyte_provider::ProviderError::Parse("unexpected json".into())
        ));
        assert!(!is_retryable_review_error(
            &blyte_provider::ProviderError::NoAnswer {
                block_reason: Some("SAFETY".into()),
                block_reason_message: None,
                usage: blyte_provider::Usage::default(),
            }
        ));
    }

    #[test]
    fn test_model_review_retry_backoffs_and_is_max_tokens() {
        assert_eq!(MODEL_REVIEW_MAX_ATTEMPTS, 4);
        assert_eq!(
            MODEL_REVIEW_RETRY_BACKOFFS,
            &[
                std::time::Duration::from_secs(2),
                std::time::Duration::from_secs(4),
                std::time::Duration::from_secs(8),
            ]
        );

        for reason in [
            "MAX_TOKENS",
            "max_tokens",
            "length",
            "incomplete",
            "CONTINUATION",
        ] {
            assert!(
                is_max_tokens(Some(reason)),
                "expected finish_reason {reason:?} to be recognized as truncated"
            );
        }
        for reason in [None, Some("STOP"), Some("stop"), Some("end_turn"), Some("")] {
            assert!(
                !is_max_tokens(reason),
                "expected finish_reason {reason:?} not to be recognized as truncated"
            );
        }
    }

    #[test]
    fn test_complete_with_retry_succeeds_after_transient_transport_or_http_errors() {
        let zero_backoffs = [
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
        ];
        let req = stub_request();

        let p_transport = StubReviewProvider::new(vec![
            Err(blyte_provider::ProviderError::Transport(
                "connection reset by peer (os error 54)".into(),
            )),
            Ok(stub_ok_response(r#"{"concerns":[]}"#)),
        ]);
        let resp = complete_with_retry(
            &p_transport,
            &req,
            MODEL_REVIEW_MAX_ATTEMPTS,
            &zero_backoffs,
        )
        .expect("should recover on attempt 2");
        assert_eq!(resp.text, r#"{"concerns":[]}"#);
        assert_eq!(p_transport.calls(), 2);

        for status in [408, 429, 500, 503, 529] {
            let p_http = StubReviewProvider::new(vec![
                Err(blyte_provider::ProviderError::Api {
                    status,
                    body: "transient error".into(),
                }),
                Ok(stub_ok_response(r#"{"concerns":[]}"#)),
            ]);
            let resp_http =
                complete_with_retry(&p_http, &req, MODEL_REVIEW_MAX_ATTEMPTS, &zero_backoffs)
                    .unwrap_or_else(|e| panic!("should recover from {status} on attempt 2: {e}"));
            assert_eq!(resp_http.text, r#"{"concerns":[]}"#);
            assert_eq!(p_http.calls(), 2);
        }
    }

    #[test]
    fn test_complete_with_retry_exhausts_four_transient_attempts() {
        let zero_backoffs = [
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
            std::time::Duration::ZERO,
        ];
        let req = stub_request();
        let provider = StubReviewProvider::new(vec![
            Err(blyte_provider::ProviderError::Api {
                status: 429,
                body: "rate limited".into(),
            }),
            Err(blyte_provider::ProviderError::Api {
                status: 500,
                body: "internal error".into(),
            }),
            Err(blyte_provider::ProviderError::Transport(
                "timed out waiting for response".into(),
            )),
            Err(blyte_provider::ProviderError::Api {
                status: 504,
                body: "gateway timeout".into(),
            }),
        ]);
        let err = complete_with_retry(&provider, &req, MODEL_REVIEW_MAX_ATTEMPTS, &zero_backoffs)
            .expect_err("expected failure after exhausting 4 attempts");
        assert_eq!(provider.calls(), 4);
        assert!(err.to_string().contains("504"), "err={err}");
    }

    #[test]
    fn test_complete_with_retry_does_not_retry_client_or_auth_errors() {
        let zero_backoffs = [std::time::Duration::ZERO, std::time::Duration::ZERO];
        let req = stub_request();
        let non_retryable = vec![
            blyte_provider::ProviderError::Api {
                status: 400,
                body: "bad request".into(),
            },
            blyte_provider::ProviderError::Api {
                status: 401,
                body: "unauthorized".into(),
            },
            blyte_provider::ProviderError::Api {
                status: 403,
                body: "forbidden".into(),
            },
            blyte_provider::ProviderError::Auth("AuthExpired".into()),
            blyte_provider::ProviderError::MissingKey("ANTHROPIC_API_KEY"),
            blyte_provider::ProviderError::Parse("invalid response payload".into()),
        ];

        for expected in non_retryable {
            let provider = StubReviewProvider::new(vec![
                Err(expected),
                Ok(stub_ok_response(r#"{"concerns":[]}"#)),
            ]);
            let err =
                complete_with_retry(&provider, &req, MODEL_REVIEW_MAX_ATTEMPTS, &zero_backoffs)
                    .expect_err("non-retryable error must fail immediately");
            assert_eq!(
                provider.calls(),
                1,
                "must not retry non-retryable error: {err}"
            );
        }
    }
}
