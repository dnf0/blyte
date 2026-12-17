//! The turn loop, and the gate the worker cannot call.
//!
//! # Where the gate sits, and why it is not a tool
//!
//! Invariant II: an LLM must never grade its own homework. A gate the model can invoke is a
//! gate it can decline to invoke, or invoke selectively, or report the result of. So the gate
//! is not in the tool surface at all -- the runtime runs it when the model stops calling tools,
//! and the model learns the verdict the same way it learns anything else: as an observation it
//! did not choose.
//!
//! This is the piece blyte asserted as doctrine for months while the code let a
//! worker-authored test become the gate.
//!
//! # Why a failed gate resets the tree
//!
//! Invariant III. A failing attempt's edits must not accumulate across retries; the worker
//! begins each attempt from a verified checkpoint, carrying the failure telemetry rather than a
//! corrupted workspace. Measured independently at 3/3 against 2/3 and 25.3% fewer tokens per
//! solve (EXP-059). Rollback is on by default and switchable, because it is not free -- one run
//! reset a worker's committed feature five times (FINDINGS 13.2).

use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use blyte_provider::{Message, Provider, ProviderError, Request, StreamTiming, Usage, UserPart};

use crate::claim_check;
use crate::context::ContextStrategy;
use crate::fs::Fs;
use crate::gate_slots;
use crate::quote_expand;
use crate::research_check;
use crate::shell::Shell;
use crate::state::State;
use crate::tools;
pub use crate::tools::ReportedIssue;

/// How a run ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The verification command exited 0. The only way to succeed.
    Verified,
    /// The task completed without a verification gate (e.g. conversation model task).
    Finished,
    /// Budget spent without the gate passing.
    BudgetExhausted,
    /// The model stopped calling tools and the gate kept failing.
    GateFailed,
    /// The check already fails at the base commit, so the task cannot pass until that is fixed.
    Blocked(String),
    /// The provider or environment broke. Distinct from failing work.
    Error(String),
}

#[derive(Debug, Clone)]
pub struct Budget {
    /// Maximum turns before stopping with `BudgetExhausted`. [`Budget::UNLIMITED_TURNS`] disables the turn cap.
    pub max_turns: u32,
    pub max_gate_attempts: u32,
    /// Wall-clock limit, checked before each turn. The harness stops itself and reports, rather
    /// than being killed from outside with its telemetry lost (FINDINGS 13.5).
    pub max_duration: Option<Duration>,
}

impl Budget {
    /// Sentinel value for [`Budget::max_turns`] indicating no turn cap.
    pub const UNLIMITED_TURNS: u32 = u32::MAX;
}

impl Default for Budget {
    fn default() -> Self {
        Self {
            max_turns: 60,
            max_gate_attempts: 10,
            max_duration: None,
        }
    }
}

/// One call of the main loop: what it cost, and how its prompt related to the previous call's.
/// `appended` means the prompt was the previous one plus `new_chars` of new messages, the only
/// case where a prefix cache can serve everything but the new part. Fresh input far above
/// `new_chars / 4` on an appended call is a cache miss; on a rewritten one (a fold) it is expected.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TurnUsage {
    pub turn: u32,
    pub input: u64,
    pub cached: u64,
    pub output: u64,
    pub thinking: u64,
    pub prompt_messages: usize,
    pub appended: bool,
    pub new_chars: usize,
    /// The fold budget in force for this call, for strategies that fold.
    #[serde(default)]
    pub fold_budget: Option<usize>,
    /// Wall time of this turn's model call, including any provider retries and their waits.
    #[serde(default)]
    pub model_ms: u64,
    /// Wall time spent executing this turn's tool calls (0 for a turn with none).
    #[serde(default)]
    pub tools_ms: u64,
    /// Milliseconds to the first data of the model call that ended this turn's calling
    /// (`None`: the provider does not stream, or no data arrived).
    #[serde(default)]
    pub first_data_ms: Option<u64>,
    /// Longest silence, in milliseconds, in that same call (0 when the provider does not stream).
    #[serde(default)]
    pub max_gap_ms: u64,
    /// One entry per attempt of this turn's model call that failed and was retried, in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_attempts: Vec<FailedAttempt>,
}

/// A model call attempt that failed and was retried.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FailedAttempt {
    /// Wall time of the attempt, in milliseconds.
    pub elapsed_ms: u64,
    /// Whether the error was a timeout (`ProviderError::is_timeout`).
    pub timed_out: bool,
    /// As in [`blyte_provider::StreamTiming`]; `None` and 0 when the provider reported none.
    pub first_data_ms: Option<u64>,
    pub max_gap_ms: u64,
}

/// Characters a message contributes to a prompt, as the context strategies size them.
fn message_chars(m: &Message) -> usize {
    match m {
        Message::User(t) | Message::Assistant(t) => t.len(),
        Message::UserParts(parts) => parts
            .iter()
            .map(|p| match p {
                UserPart::Text(t) => t.len(),
                UserPart::Image { .. } => crate::context::IMAGE_TOKEN_ESTIMATE * 4,
            })
            .sum(),
        Message::ToolCall { arguments, .. } => arguments.to_string().len(),
        Message::ToolResult {
            content, images, ..
        } => content.len() + images.len() * crate::context::IMAGE_TOKEN_ESTIMATE * 4,
    }
}

#[derive(Debug, Clone, Default)]
pub struct RunReport {
    pub outcome_turns: u32,
    pub usage: Usage,
    /// Turns whose response contained neither text nor a tool call -- pure waste, tracked
    /// because 47.6% of a previous harness's tokens went to turns that only waited (13.29).
    pub empty_turns: u32,
    /// Turns whose reply hit the output token limit and was cut off.
    pub truncated_turns: u32,
    /// Whether the run stopped because it kept repeating read/grep/glob calls without changing the workspace.
    pub read_loop: bool,
    /// Most repeated read/grep/glob calls seen between two workspace changes (the read-loop count).
    pub peak_read_repeats: u32,
    /// Whether the run stopped because consecutive turns kept folding the previous turn's results.
    pub fold_thrash: bool,
    /// Run stopped because it made no progress after the last call or got stuck in a repeating tool-call cycle.
    pub stalled: bool,
    /// Turns whose tool output exceeded half of the fold budget.
    pub big_read_turns: u32,
    pub tool_calls: u32,
    pub gate_attempts: u32,
    /// Transient provider failures (rate limits, overload) waited out during the run.
    pub provider_retries: u32,
    /// One entry per main-loop model call, in order.
    pub turn_usage: Vec<TurnUsage>,
    /// Wall time of each gate attempt, in order.
    pub gate_ms: Vec<u64>,
    /// The turn on which each gate attempt ran, in order (one entry per gate attempt).
    pub gate_turns: Vec<u32>,
    /// Time spent waiting for a gate slot on each attempt, in order (0 when acquired at once).
    pub gate_wait_ms: Vec<u64>,
    /// Gate output for each failed attempt, bounded to 4,000 characters (keeps the head and the tail).
    pub gate_failures: Vec<String>,
    /// Calls per tool name.
    pub tool_counts: BTreeMap<String, u32>,
    /// Whether the run stopped because spending reached `--max-cost`.
    pub cost_capped: bool,
    /// The model's last non-empty text response (trimmed).
    pub final_message: Option<String>,
    /// Problems with `report.md`'s quotes (`None` when the check did not run, `Some(vec![])` when it passed).
    pub quote_problems: Option<Vec<String>>,
    /// Model check of `report.md`'s claims against their cited lines (`None` when the check did not run).
    pub claim_check: Option<claim_check::ClaimCheck>,
    /// Reason the claim check did not run or stopped early (for example, out of time).
    pub claim_check_skipped: Option<String>,
    /// Elapsed seconds for the base check when it ran to completion.
    pub base_check_seconds: Option<f64>,
    /// Outcome of the base check when it ran to completion (`Some(true)` if passed, `Some(false)` if failed).
    pub base_check_passed: Option<bool>,
    /// Friction issues recorded by the agent via `report_issue` (secret-redacted).
    pub issues: Vec<ReportedIssue>,
}

/// Wall-clock timing of one main-loop model call, measured with a monotonic clock.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TurnTiming {
    pub first_event_ms: Option<u64>,
    pub first_output_ms: Option<u64>,
    pub total_ms: u64,
    pub retries: u32,
    /// Time spent before the successful attempt started: failed attempts plus backoff.
    pub retry_wait_ms: u64,
}

/// What happened on one turn, emitted as it happens.
///
/// A harness whose selling point is observability printed nothing until the run finished, so a
/// working run and one stuck on `find /` looked identical for three and a half minutes. Progress
/// is reported as it occurs, not summarised at the end.
#[derive(Debug, Clone)]
pub enum Event<'e> {
    /// Emitted when a streaming model call produced its first output delta (text, thinking, or tool call).
    FirstOutput {
        at: std::time::Instant,
    },
    /// Emitted incrementally as assistant text streams from the provider during a model call.
    /// Both `delta` and `text` have already been secret-redacted.
    TextDelta {
        turn: u32,
        delta: &'e str,
        text: &'e str,
    },
    Turn {
        n: u32,
        text: &'e str,
        usage: Usage,
        timing: TurnTiming,
    },
    /// Emitted immediately before a tool call executes, with the same abbreviated `input` as `Tool`.
    ToolStart {
        name: &'e str,
        input: String,
    },
    /// `input` is the call's arguments, abbreviated. Logging only the RESULT made a run
    /// undiagnosable: twenty bash calls that changed nothing, with no record of what was run.
    Tool {
        name: &'e str,
        input: String,
        summary: String,
        is_error: bool,
    },
    /// Emitted before sleeping to retry a transient model call error.
    Retry {
        attempt: u32,
        max: u32,
        wait_ms: u64,
        reason: String,
    },
    /// A gate attempt is starting (the check runs next). Emitted so a watcher can tell a run
    /// that is waiting on its gate from one that is thinking (`blyte dashboard`, 2026-09-30).
    GateStart {
        attempt: u32,
    },
    /// A gate waited for a machine-wide slot before running.
    GateSlotWait {
        ms: u64,
    },
    Gate {
        attempt: u32,
        passed: bool,
        output: &'e str,
    },
    RolledBack {
        to: &'e str,
    },
}

/// Retries allowed for one model call before a transient failure ends the run.
pub const MAX_PROVIDER_RETRIES: u32 = 6;

pub const PEER_MESSAGE_PREFIX: &str = "[blyte] Message from surface ";

pub const CONVERSATION_FIXED: &str = "\
Change nothing outside the repository yourself (blyte's own files under `.wt/` and its records are fine).\n\n\
## Working efficiently\n\
Independent reads, searches and commands can be issued as several tool calls in one \
turn: they run in order and you see every result together. Batch them whenever one \
does not depend on another's result; every turn you save is a full model call.\n";

/// Turns a fix run may spend without changing a file or running the gate before getting a nudge.
pub const NO_PROGRESS_TURNS: u32 = 40;
/// Minimum turns before the time-based no-progress nudge may fire.
pub const NO_PROGRESS_MIN_TURNS: u32 = 8;
/// Fraction of `max_duration` after which the no-progress nudge may fire (past `NO_PROGRESS_MIN_TURNS`).
pub const NO_PROGRESS_TIME_FRACTION: f64 = 0.25;
/// Turns after the no-progress nudge before the last call is sent.
pub const LAST_CALL_TURNS: u32 = 15;
/// Fraction of `max_duration` after which the last call may fire (once nudged).
pub const LAST_CALL_TIME_FRACTION: f64 = 0.5;
/// Consecutive truncated replies allowed before ending the run with an error.
pub const MAX_CONSECUTIVE_TRUNCATIONS: u32 = 4;

/// Turn on which a research run reminds the model to start `report.md` if it is still missing or empty.
pub const RESEARCH_FIRST_REPORT_TURN: u32 = 8;
/// Repeated read/grep/glob calls without a workspace change in a research run before warning.
pub const READ_LOOP_WARN: u32 = 20;
/// Repeated read/grep/glob calls without a workspace change allowed before ending the run.
const READ_LOOP_LIMIT: u32 = 30;
/// Extra turns a research run gets after reaching `READ_LOOP_LIMIT` to write `report.md` and stop.
pub const READ_LOOP_GRACE_TURNS: u32 = 3;
/// Consecutive identical tool-call cycles before injecting a warning.
pub const TOOL_CYCLE_WARN_REPEATS: usize = 3;
/// Consecutive identical tool-call cycles before hard-stopping the run.
pub const TOOL_CYCLE_STOP_REPEATS: usize = 5;
/// Maximum cycle period (in turns) inspected by [`ToolCycleDetector`].
pub const TOOL_CYCLE_MAX_PERIOD: usize = 4;

/// Deterministic signature of a single executed tool call and its output.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ToolCallSignature {
    pub tool_name: String,
    pub input_hash: u64,
    pub output_hash: u64,
    pub is_error: bool,
}

impl ToolCallSignature {
    /// Computes a deterministic signature from a tool call's name, canonical JSON input, and output.
    pub fn new(
        tool_name: &str,
        arguments: &serde_json::Value,
        output: &str,
        is_error: bool,
        images: &[blyte_provider::ImagePart],
    ) -> Self {
        use std::hash::Hasher;
        let mut input_hasher = std::collections::hash_map::DefaultHasher::new();
        hash_canonical_json(arguments, &mut input_hasher);
        Self {
            tool_name: tool_name.to_string(),
            input_hash: input_hasher.finish(),
            output_hash: hash_tool_output(output, is_error, images),
            is_error,
        }
    }
}

/// Details of a repeating multi-turn tool-call cycle detected by [`ToolCycleDetector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedCycle {
    /// Number of turns in one cycle (`1..=TOOL_CYCLE_MAX_PERIOD`).
    pub period: usize,
    /// Number of consecutive identical cycles observed at the tail of the window.
    pub repeats: usize,
    /// Ordered tool names participating in one cycle.
    pub tools_summary: String,
}

/// Action returned by [`ToolCycleDetector::record_turn`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CycleAction {
    None,
    Warn(DetectedCycle),
    Stop(DetectedCycle),
}

/// Detects exact repeating tool-call cycles of period `1..=4` with identical inputs and outputs.
#[derive(Debug, Default)]
pub struct ToolCycleDetector {
    window: Vec<Vec<ToolCallSignature>>,
    warned_cycle: Option<Vec<Vec<ToolCallSignature>>>,
}

impl ToolCycleDetector {
    /// Creates an empty detector.
    pub fn new() -> Self {
        Self::default()
    }

    /// Clears recorded turns and warning state (called after workspace mutations).
    pub fn reset(&mut self) {
        self.window.clear();
        self.warned_cycle = None;
    }

    /// Records the executed tool calls of one turn and checks for repeating cycles.
    pub fn record_turn(&mut self, calls: Vec<ToolCallSignature>) -> CycleAction {
        if calls.is_empty() {
            return CycleAction::None;
        }
        const MAX_WINDOW: usize = TOOL_CYCLE_MAX_PERIOD * TOOL_CYCLE_STOP_REPEATS;
        self.window.push(calls);
        if self.window.len() > MAX_WINDOW {
            let excess = self.window.len() - MAX_WINDOW;
            self.window.drain(..excess);
        }

        let mut warn_match: Option<(usize, usize)> = None;
        for period in 1..=TOOL_CYCLE_MAX_PERIOD {
            let repeats = self.trailing_repeats(period);
            if repeats >= TOOL_CYCLE_STOP_REPEATS {
                return CycleAction::Stop(self.build_detected_cycle(period, repeats));
            }
            if repeats >= TOOL_CYCLE_WARN_REPEATS && warn_match.is_none() {
                warn_match = Some((period, repeats));
            }
        }

        if let Some((period, repeats)) = warn_match {
            let n = self.window.len();
            let canonical = canonical_rotation(&self.window[n - period..n]);
            if self.warned_cycle.as_ref() != Some(&canonical) {
                self.warned_cycle = Some(canonical);
                return CycleAction::Warn(self.build_detected_cycle(period, repeats));
            }
            return CycleAction::None;
        }

        self.warned_cycle = None;
        CycleAction::None
    }

    fn trailing_repeats(&self, period: usize) -> usize {
        let n = self.window.len();
        if n < period {
            return 0;
        }
        let tail = &self.window[n - period..n];
        let mut repeats = 1;
        while n >= (repeats + 1) * period
            && self.window[n - (repeats + 1) * period..n - repeats * period] == *tail
        {
            repeats += 1;
        }
        repeats
    }

    fn build_detected_cycle(&self, period: usize, repeats: usize) -> DetectedCycle {
        let n = self.window.len();
        let cycle = &self.window[n - period..n];
        DetectedCycle {
            period,
            repeats,
            tools_summary: format_cycle_tools(cycle),
        }
    }
}

fn canonical_rotation(cycle: &[Vec<ToolCallSignature>]) -> Vec<Vec<ToolCallSignature>> {
    let len = cycle.len();
    if len <= 1 {
        return cycle.to_vec();
    }
    let mut best: Option<Vec<Vec<ToolCallSignature>>> = None;
    for offset in 0..len {
        let mut rotated = Vec::with_capacity(len);
        rotated.extend_from_slice(&cycle[offset..]);
        rotated.extend_from_slice(&cycle[..offset]);
        if best.as_ref().is_none_or(|b| rotated < *b) {
            best = Some(rotated);
        }
    }
    best.unwrap_or_else(|| cycle.to_vec())
}

fn format_cycle_tools(cycle: &[Vec<ToolCallSignature>]) -> String {
    cycle
        .iter()
        .map(|turn| {
            turn.iter()
                .map(|c| c.tool_name.as_str())
                .collect::<Vec<_>>()
                .join("+")
        })
        .collect::<Vec<_>>()
        .join(" -> ")
}

fn format_cycle_warning(cycle: &DetectedCycle) -> String {
    if cycle.period == 1 {
        format!(
            "[blyte] You have repeated the exact same tool call(s) ({}) with identical output {} times in a row. Stop repeating them and either take a different action or reply to the user now.",
            cycle.tools_summary, cycle.repeats
        )
    } else {
        format!(
            "[blyte] You have repeated the exact same {}-turn tool-call cycle ({}) with identical output {} times in a row. Stop repeating them and either take a different action or reply to the user now.",
            cycle.period, cycle.tools_summary, cycle.repeats
        )
    }
}

fn format_cycle_stop_message(cycle: &DetectedCycle) -> String {
    if cycle.period == 1 {
        format!(
            "stopped: repeated identical tool-call cycle detected ({}, {} consecutive cycles)",
            cycle.tools_summary, cycle.repeats
        )
    } else {
        format!(
            "stopped: repeated identical tool-call cycle detected ({}-turn cycle: {}, {} consecutive cycles)",
            cycle.period, cycle.tools_summary, cycle.repeats
        )
    }
}

fn hash_canonical_json<H: std::hash::Hasher>(val: &serde_json::Value, h: &mut H) {
    use std::hash::Hash;
    match val {
        serde_json::Value::Null => 0u8.hash(h),
        serde_json::Value::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(h);
            if let Some(i) = n.as_i64() {
                0u8.hash(h);
                i.hash(h);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(h);
                u.hash(h);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(h);
                f.to_bits().hash(h);
            }
        }
        serde_json::Value::String(s) => {
            3u8.hash(h);
            s.hash(h);
        }
        serde_json::Value::Array(items) => {
            4u8.hash(h);
            items.len().hash(h);
            for item in items {
                hash_canonical_json(item, h);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(h);
            map.len().hash(h);
            let mut entries: Vec<(&str, &serde_json::Value)> =
                map.iter().map(|(k, v)| (k.as_str(), v)).collect();
            entries.sort_by_key(|(k, _)| *k);
            for (k, v) in entries {
                k.hash(h);
                hash_canonical_json(v, h);
            }
        }
    }
}

fn hash_tool_output(content: &str, is_error: bool, images: &[blyte_provider::ImagePart]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    is_error.hash(&mut h);
    content.hash(&mut h);
    images.len().hash(&mut h);
    for img in images {
        img.mime_type.hash(&mut h);
        img.data.hash(&mut h);
    }
    h.finish()
}

/// Most time a research run's main loop leaves for the claim check.
pub const CLAIM_CHECK_RESERVE_MAX: Duration = Duration::from_secs(180);

/// Time the main loop of a research run leaves before its deadline for the claim check:
/// a tenth of the time budget, at most `CLAIM_CHECK_RESERVE_MAX`.
pub fn claim_check_reserve(max_duration: Duration) -> Duration {
    (max_duration / 10).min(CLAIM_CHECK_RESERVE_MAX)
}

fn truncated(reason: Option<&str>) -> bool {
    matches!(
        reason,
        Some("MAX_TOKENS" | "CONTINUATION" | "max_tokens" | "length" | "incomplete")
    )
}

fn parse_resets_in_seconds(body: &str) -> Option<u64> {
    let key = "\"resets_in_seconds\"";
    let pos = body.find(key)?;
    let rest = body[pos + key.len()..].trim_start();
    let after_colon = rest.strip_prefix(':')?.trim_start();
    let digits: String = after_colon
        .chars()
        .take_while(|c| c.is_ascii_digit())
        .collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse().ok()
}

/// Identifies provider errors caused by an exhausted usage quota (as opposed to a transient
/// burst rate limit). Returns `Some(message)` describing the exhaustion and reset duration if known.
pub fn quota_exhausted(e: &ProviderError) -> Option<String> {
    let ProviderError::Api { status: 429, body } = e else {
        return None;
    };
    let resets_in_seconds = parse_resets_in_seconds(body);
    let is_quota = body.contains("usage_limit_reached")
        || body.contains("insufficient_quota")
        || body.contains("PerDay")
        || resets_in_seconds.is_some_and(|s| s > 300);

    if !is_quota {
        return None;
    }

    let mut msg = "usage quota exhausted; not retrying".to_string();
    if let Some(secs) = resets_in_seconds {
        let human = if secs >= 86400 {
            format!("{}d {}h", secs / 86400, (secs % 86400) / 3600)
        } else if secs >= 3600 {
            format!("{}h {}m", secs / 3600, (secs % 3600) / 60)
        } else {
            format!("{}m", secs / 60)
        };
        msg.push_str(&format!(" (resets in {human})"));
    }
    Some(msg)
}

/// Transient provider failures worth waiting out: rate limits, overload, server errors and
/// dropped connections. Anything else (a malformed request, a bad key, safety blocks) fails the run at once.
pub fn is_transient(e: &ProviderError) -> bool {
    if quota_exhausted(e).is_some() {
        return false;
    }
    match e {
        ProviderError::Api { status, .. } => {
            matches!(status, 408 | 429 | 500 | 502 | 503 | 504 | 529)
        }
        ProviderError::Transport(_)
        | ProviderError::NoAnswer {
            block_reason: None, ..
        } => true,
        _ => false,
    }
}

fn max_retries_for(e: &ProviderError) -> u32 {
    match e {
        ProviderError::NoAnswer {
            block_reason: None, ..
        } => 2,
        ProviderError::NoAnswer {
            block_reason: Some(_),
            ..
        } => 0,
        _ => MAX_PROVIDER_RETRIES,
    }
}

/// Wait before retry `attempt` (1-based) with deterministic ±15% jitter derived from `seed`.
pub fn retry_delay_with_seed(attempt: u32, seed: u64) -> Duration {
    let exp = attempt.saturating_sub(1).min(5);
    let base_ms = (2u64 << exp).min(60) * 1_000;
    let mut x = seed.wrapping_add((attempt as u64).wrapping_mul(0x9e3779b97f4a7c15));
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58476d1ce4e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d049bb133111eb);
    x ^= x >> 31;
    let max_jitter = base_ms * 15 / 100;
    let span = max_jitter * 2 + 1;
    let offset = x % span;
    Duration::from_millis(base_ms - max_jitter + offset)
}

/// Wait before retry `attempt` (1-based): 2, 4, 8, 16, 32, then 60 seconds with ±15% jitter.
pub fn retry_delay(attempt: u32) -> Duration {
    if let Ok(ms) = std::env::var("BLYTE_RETRY_DELAY_MS") {
        if let Ok(ms) = ms.trim().parse::<u64>() {
            return Duration::from_millis(ms);
        }
    }
    retry_delay_with_seed(attempt, std::process::id() as u64)
}

/// How long the server asked us to wait, if it said: HTTP `Retry-After` headers
/// (`[retry-after: <N>s]`) or Gemini's `"retryDelay": "<N>s"` field. Capped at 120 seconds.
pub fn server_retry_hint(e: &ProviderError) -> Option<Duration> {
    e.retry_after().map(|d| d.min(Duration::from_secs(120)))
}

/// Wait before retry `attempt` (1-based): the backoff, or the server's hint when it is longer.
pub fn retry_wait(e: &ProviderError, attempt: u32) -> Duration {
    let backoff = retry_delay(attempt);
    server_retry_hint(e).map_or(backoff, |hint| hint.max(backoff))
}

/// State of a base check running beside the model's turns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseCheckState {
    Pending,
    Passed,
    Failed { steps: Vec<String>, tail: String },
}

/// Handle to a background base check polled by [`Runner`].
pub trait BaseCheckHandle: Sync {
    fn poll(&self) -> BaseCheckState;
    fn wait(&self) -> BaseCheckState;
    fn stop(&self) {}
    fn elapsed_seconds(&self) -> Option<f64> {
        None
    }
}

/// How [`Runner`] checks the untouched base tree against the verification gate.
#[derive(Default)]
pub enum BaseCheck<'a> {
    #[default]
    None,
    BeforeFirstTurn,
    Polled(&'a dyn BaseCheckHandle),
}

/// Last 20 lines of gate output, formatted for base-check failure reports.
pub fn base_check_tail(output: &str) -> String {
    let lines: Vec<&str> = output.lines().collect();
    if lines.len() > 20 {
        lines[lines.len() - 20..].join("\n")
    } else {
        lines.join("\n")
    }
}

/// Convert a [`GateRunResult`] into a [`BaseCheckState`].
pub fn base_check_state_from_gate(result: &GateRunResult) -> BaseCheckState {
    if result.passed {
        BaseCheckState::Passed
    } else {
        BaseCheckState::Failed {
            steps: result.failures.iter().map(|f| f.step.clone()).collect(),
            tail: base_check_tail(&result.output),
        }
    }
}

fn base_check_blocked_message(failing_steps: &[String], tail: &str) -> String {
    let steps = failing_steps.join("; ");
    format!(
        "the check fails before any change ({steps}): {tail}. Fix the environment or the base commit, or pass --no-base-check if this task is meant to fix that check."
    )
}

pub struct Runner<'a> {
    pub provider: &'a dyn Provider,
    pub shell: &'a dyn Shell,
    pub fs: &'a dyn Fs,
    pub context: &'a dyn ContextStrategy,
    pub root: PathBuf,
    pub budget: Budget,
    /// Reset the tree to the checkpoint when the gate fails. Invariant III; default on.
    pub rollback: bool,
    /// Called as the run proceeds. Default is silent.
    pub on_event: Option<&'a dyn Fn(Event<'_>)>,
    /// Research run: periodically remind the model to keep report.md updated.
    pub research: bool,
    /// Research runs: check report.md's claims with the run's model (`claim_check`).
    pub claim_check: bool,
    /// How to check the verification gate against the untouched base tree.
    pub base_check: BaseCheck<'a>,
}

const CLAIM_PHRASES: &[&str] = &[
    "not caused by",
    "pre-existing",
    "preexisting",
    "already fail",
    "unrelated to",
    "fails on main",
    "fails on the base",
    "was failing before",
];

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

pub fn read_unless_protected(fs: &dyn Fs, path: &Path) -> Result<String, String> {
    if fs.is_local() {
        match crate::sandbox::is_protected_read(path) {
            Ok(true) => {
                return Err(format!(
                    "{} is a protected path and is not read",
                    path.display()
                ));
            }
            Ok(false) => {}
            Err(e) => return Err(e),
        }
    }
    fs.read(path)
}

const CANCEL_POLL_INTERVAL: Duration = Duration::from_millis(25);

fn is_cancelled(cancel: Option<&std::sync::atomic::AtomicBool>) -> bool {
    cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
}

enum ProviderCallOutcome {
    Completed {
        result: Result<blyte_provider::Response, ProviderError>,
        timing: Option<StreamTiming>,
    },
    Cancelled,
}

enum StreamWorkerMessage {
    Chunk(String),
    Done {
        result: Result<blyte_provider::Response, ProviderError>,
        timing: Option<StreamTiming>,
    },
}

impl<'a> Runner<'a> {
    fn emit(&self, e: Event<'_>) {
        if let Some(f) = self.on_event {
            f(e)
        }
    }

    fn call_provider_streaming(
        &self,
        req: &Request,
        turn: u32,
        stream_redactor: &mut crate::redact::StreamingRedactor<'_>,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> ProviderCallOutcome {
        if is_cancelled(cancel) {
            return ProviderCallOutcome::Cancelled;
        }
        if cancel.is_some() {
            if let Some(handle) = self.provider.clone_handle() {
                let (tx, rx) = std::sync::mpsc::channel::<StreamWorkerMessage>();
                let worker_req = req.clone();
                if std::thread::Builder::new()
                    .name("blyte-provider-call".to_string())
                    .spawn(move || {
                        let mut receiver_closed = false;
                        let result = handle.complete_streaming(&worker_req, &mut |chunk| {
                            if receiver_closed {
                                return;
                            }
                            if tx
                                .send(StreamWorkerMessage::Chunk(chunk.to_string()))
                                .is_err()
                            {
                                receiver_closed = true;
                            }
                        });
                        if !receiver_closed {
                            let timing = handle.last_stream_timing();
                            let _ = tx.send(StreamWorkerMessage::Done { result, timing });
                        }
                    })
                    .is_ok()
                {
                    loop {
                        if is_cancelled(cancel) {
                            return ProviderCallOutcome::Cancelled;
                        }
                        match rx.recv_timeout(CANCEL_POLL_INTERVAL) {
                            Ok(StreamWorkerMessage::Chunk(chunk)) => {
                                if is_cancelled(cancel) {
                                    return ProviderCallOutcome::Cancelled;
                                }
                                if let Some((delta, text)) = stream_redactor.push(&chunk) {
                                    self.emit(Event::TextDelta {
                                        turn,
                                        delta: &delta,
                                        text: &text,
                                    });
                                }
                            }
                            Ok(StreamWorkerMessage::Done { result, timing }) => {
                                if is_cancelled(cancel) {
                                    return ProviderCallOutcome::Cancelled;
                                }
                                return ProviderCallOutcome::Completed { result, timing };
                            }
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                                if is_cancelled(cancel) {
                                    return ProviderCallOutcome::Cancelled;
                                }
                                return ProviderCallOutcome::Completed {
                                    result: Err(ProviderError::Transport(
                                        "provider streaming worker exited without a response"
                                            .to_string(),
                                    )),
                                    timing: None,
                                };
                            }
                        }
                    }
                }
            }
        }

        let result = self.provider.complete_streaming(req, &mut |chunk| {
            if is_cancelled(cancel) {
                return;
            }
            if let Some((delta, text)) = stream_redactor.push(chunk) {
                self.emit(Event::TextDelta {
                    turn,
                    delta: &delta,
                    text: &text,
                });
            }
        });
        if is_cancelled(cancel) {
            return ProviderCallOutcome::Cancelled;
        }
        ProviderCallOutcome::Completed {
            result,
            timing: self.provider.last_stream_timing(),
        }
    }
}

/// Per-session cache reused across consecutive turns on an interactive session.
#[derive(Default)]
pub struct RunSessionCache {
    inner: Mutex<RunSessionCacheInner>,
}

#[derive(Default)]
struct RunSessionCacheInner {
    root: Option<PathBuf>,
    redactor: Option<crate::redact::Redactor>,
    binaries_shell: Option<String>,
    available_binaries: Option<Vec<String>>,
}

thread_local! {
    static ACTIVE_RUN_SESSION_CACHE: RefCell<Option<Arc<RunSessionCache>>> = const { RefCell::new(None) };
}

/// Restores the previous thread-local [`RunSessionCache`] when dropped.
pub struct RunSessionCacheGuard {
    prev: Option<Arc<RunSessionCache>>,
}

impl Drop for RunSessionCacheGuard {
    fn drop(&mut self) {
        ACTIVE_RUN_SESSION_CACHE.with(|cell| {
            *cell.borrow_mut() = self.prev.take();
        });
    }
}

impl RunSessionCache {
    /// Creates an empty session cache.
    pub fn new() -> Self {
        Self::default()
    }

    /// Installs `cache` for the current thread until the returned guard is dropped.
    pub fn install(cache: Arc<Self>) -> RunSessionCacheGuard {
        let prev = ACTIVE_RUN_SESSION_CACHE.with(|cell| cell.borrow_mut().replace(cache));
        RunSessionCacheGuard { prev }
    }

    fn current() -> Option<Arc<Self>> {
        ACTIVE_RUN_SESSION_CACHE.with(|cell| cell.borrow().clone())
    }

    fn available_binaries(
        &self,
        shell: &dyn Shell,
        root: &Path,
        where_: &str,
    ) -> Result<Vec<String>, String> {
        {
            let guard = self.inner.lock().expect("RunSessionCache mutex poisoned");
            if guard.root.as_deref() == Some(root)
                && guard.binaries_shell.as_deref() == Some(where_)
            {
                if let Some(bins) = &guard.available_binaries {
                    return Ok(bins.clone());
                }
            }
        }
        let bins = tools::available_binaries(shell, root)?;
        let mut guard = self.inner.lock().expect("RunSessionCache mutex poisoned");
        if guard.root.as_deref() != Some(root) {
            guard.root = Some(root.to_path_buf());
            guard.redactor = None;
        }
        guard.binaries_shell = Some(where_.to_string());
        guard.available_binaries = Some(bins.clone());
        Ok(bins)
    }

    fn redactor(&self, root: &Path) -> Result<crate::redact::Redactor, String> {
        {
            let guard = self.inner.lock().expect("RunSessionCache mutex poisoned");
            if guard.root.as_deref() == Some(root) {
                if let Some(redactor) = &guard.redactor {
                    return Ok(redactor.clone());
                }
            }
        }
        let redactor = crate::redact::Redactor::for_root(root)?;
        let mut guard = self.inner.lock().expect("RunSessionCache mutex poisoned");
        if guard.root.as_deref() != Some(root) {
            guard.root = Some(root.to_path_buf());
            guard.binaries_shell = None;
            guard.available_binaries = None;
        }
        guard.redactor = Some(redactor.clone());
        Ok(redactor)
    }
}

impl<'a> Runner<'a> {
    /// The immutable part of the prompt: who the worker is, what it may touch, where it runs.
    ///
    /// Held constant for the whole run so it caches.
    fn system_prompt(&self, state: &State, goal: Option<&str>) -> Result<String, String> {
        let where_ = self.shell.describe();
        let bins = if let Some(cache) = RunSessionCache::current() {
            cache.available_binaries(self.shell, &self.root, &where_)?
        } else {
            tools::available_binaries(self.shell, &self.root)?
        }
        .join(", ");

        if let Some(text) = &state.brief.instructions {
            let request_section = match goal {
                Some(goal) => format!("## Your user's first request\n{goal}\n\n"),
                None => String::new(),
            };
            return Ok(format!(
                "{text}{request_section}\
                 ## Environment\n{where_}\nAvailable: {bins}\n\n\
                 {CONVERSATION_FIXED}",
            ));
        }

        let rules = if self.research {
            String::new()
        } else {
            crate::rules::prompt_section(&self.root)
        };

        let steps = gate_steps(&state.brief.verification_cmd);
        let completion = if self.research {
            if steps.is_empty() {
                "Your report is accepted when every cited path and quote in `report.md` matches \
                 the repository. That check runs when you stop calling tools, and you do not \
                 decide the verdict. Do not claim to be finished; simply stop when `report.md` \
                 is ready, and you will be told."
                    .to_string()
            } else {
                let verify = steps.join(" && ");
                format!(
                    "Your report is accepted when `{verify}` exits 0 and every cited path and \
                     quote in `report.md` matches the repository. That check runs when you stop \
                     calling tools, and you do not decide the verdict. Do not claim to be \
                     finished; simply stop when `report.md` is ready, and you will be told."
                )
            }
        } else if steps.is_empty() {
            "No command checks your work. When you stop, the result is judged by tests you \
             cannot see, so verify it yourself first: run the project's existing test suite and \
             the tests that cover your change, and check the edge cases the task describes. \
             If you searched for problems (with grep or other commands), run those same searches \
             again before you stop and confirm they find nothing left to fix. Stop \
             only when you are confident the task is complete."
                .to_string()
        } else {
            let verify = steps.join(" && ");
            format!(
                "Your work is accepted when `{verify}` exits 0. That command is run for you when \
                 you stop calling tools, and you do not decide the verdict. A failure costs a full \
                 rerun after your fix, so before you stop, run its quick parts yourself \
                 (formatting, lint) together with the tests that cover your change; leave the slow \
                 full run to it. Do not claim to be finished; simply stop when you believe the \
                 command will pass, and you will be told."
            )
        };
        let goal_section = match goal {
            Some(goal) => format!("## Goal\n{goal}\n\n"),
            None => String::new(),
        };
        Ok(format!(
            "You are a software engineer working in a repository.\n\n\
             {goal_section}\
             ## How completion is decided\n\
             {completion}\n\n\
             ## Environment\n{where_}\nAvailable: {bins}\n\n\
             Change nothing outside the repository: no caches, other repositories, \
             home-directory files or system settings. If something outside it blocks you \
             (disk space, network, a missing tool), say so and stop.\n\n\
             {rules}\
             ## Working efficiently\n\
             Independent reads, searches and commands can be issued as several tool calls in one \
             turn: they run in order and you see every result together. Batch them whenever one \
             does not depend on another's result; every turn you save is a full model call.\n",
            goal_section = goal_section,
            completion = completion,
            where_ = where_,
            bins = bins,
            rules = rules,
        ))
    }

    /// Run the verification command. Runtime-only: nothing in the tool surface reaches this.
    ///
    /// A gate of several lines is several steps. On the first attempt, every step runs and all
    /// failures come back in one message. On retries, previously failing steps run first, and if
    /// any of them still fails, the attempt stops without re-running the passing steps.
    fn run_gate(
        &self,
        state: &State,
        last_failed: &[String],
        deadline: &mut Option<std::time::Instant>,
        now: &(dyn Fn() -> std::time::Instant + Sync),
        redactor: &crate::redact::Redactor,
    ) -> (bool, String, u64, Vec<String>) {
        let result = run_gate_steps_with_redactor(
            self.shell,
            &state.brief.verification_cmd,
            &self.root,
            last_failed,
            deadline,
            |ms| self.emit(Event::GateSlotWait { ms }),
            now,
            redactor,
        );
        let failed = result.failures.into_iter().map(|f| f.step).collect();
        (result.passed, result.output, result.wait_ms, failed)
    }

    fn run_step_in(
        &self,
        cmd: &str,
        dir: &Path,
        deadline: Option<std::time::Instant>,
        now: &(dyn Fn() -> std::time::Instant + Sync),
        redactor: &crate::redact::Redactor,
    ) -> (bool, String) {
        run_gate_step_with_redactor(self.shell, cmd, dir, deadline, now, redactor)
    }

    fn fingerprint(&self) -> Option<String> {
        let out = self
            .shell
            .exec(
                "git --no-optional-locks rev-parse HEAD && git --no-optional-locks status --porcelain",
                &self.root,
                Duration::from_secs(30),
            )
            .ok()?;
        if out.exit_code == 0 {
            return Some(out.stdout);
        }
        if out.stderr.contains("unknown option") {
            let fallback = self
                .shell
                .exec(
                    "git rev-parse HEAD && git status --porcelain",
                    &self.root,
                    Duration::from_secs(30),
                )
                .ok()?;
            if fallback.exit_code == 0 {
                return Some(fallback.stdout);
            }
        }
        None
    }

    fn check_blocked_at_base(
        &self,
        base_commit: &str,
        failing_steps: &[String],
        redactor: &crate::redact::Redactor,
    ) -> bool {
        if failing_steps.is_empty() {
            return false;
        }

        static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let unique = format!(
            "blyte-base-{}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
            COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        );
        let wt_path = std::env::temp_dir().join(unique);

        let add_cmd = format!(
            "git worktree add --detach {} {}",
            sh_quote(&wt_path.to_string_lossy()),
            sh_quote(base_commit)
        );
        let add_out = match self
            .shell
            .exec(&add_cmd, &self.root, Duration::from_secs(60))
        {
            Ok(o) if o.exit_code == 0 => o,
            _ => return false,
        };
        let _ = add_out;

        struct Guard<'a> {
            shell: &'a dyn Shell,
            root: &'a Path,
            path: PathBuf,
        }
        impl<'a> Drop for Guard<'a> {
            fn drop(&mut self) {
                let cmd = format!(
                    "git worktree remove --force {}",
                    sh_quote(&self.path.to_string_lossy())
                );
                let _ = self.shell.exec(&cmd, self.root, Duration::from_secs(60));
                let _ = std::fs::remove_dir_all(&self.path);
            }
        }

        let _guard = Guard {
            shell: self.shell,
            root: &self.root,
            path: wt_path.clone(),
        };

        let mut all_failed = true;
        for step in failing_steps {
            let (passed, _) =
                self.run_step_in(step, &wt_path, None, &std::time::Instant::now, redactor);
            if passed {
                all_failed = false;
            }
        }
        all_failed
    }

    fn checkpoint(&self) -> Option<String> {
        let out = self
            .shell
            .exec("git rev-parse HEAD", &self.root, Duration::from_secs(30))
            .ok()?;
        (out.exit_code == 0).then(|| out.stdout.trim().to_string())
    }

    /// Problems with report.md's quotes, line citations and unseen names (see `research_check`).
    fn check_report_quotes(&self, seen_names: &HashSet<String>) -> Vec<String> {
        let Ok(raw) = self.fs.read(&self.root.join("report.md")) else {
            return Vec::new();
        };
        // A directive may name only what the `read` tool may read: the workspace and the read
        // roots. Anything else would paste a file the run is not allowed to see into the report.
        let expand_read = |p: &Path| {
            let allowed = tools::resolve_for_read(self.fs, &self.root, &p.to_string_lossy())?;
            read_unless_protected(self.fs, &allowed)
        };
        let (report, mut problems) = quote_expand::expand(&raw, &expand_read);
        if report != raw {
            if let Err(e) = self.fs.write(&self.root.join("report.md"), &report) {
                problems.push(format!(
                    "report.md: could not write the expanded quotes: {e}"
                ));
            }
        }
        let read_roots = tools::read_roots();
        let mut listing = Vec::new();
        // A read root can be any repository; `core.fsmonitor` in its config would run a command
        // on `ls-files` (GitSpawn, 2026-10).
        for dir in std::iter::once(&self.root).chain(read_roots.iter()) {
            if let Ok(o) = self.shell.exec(
                "git -c core.quotePath=off -c core.fsmonitor=false ls-files -co --exclude-standard",
                dir,
                Duration::from_secs(60),
            ) {
                if o.exit_code == 0 {
                    listing.extend(o.stdout.lines().map(|l| dir.join(l)));
                }
            }
        }
        let read = |p: &Path| read_unless_protected(self.fs, p);
        let sources = research_check::Sources {
            workspace: &self.root,
            read_roots: &read_roots,
            listing: &listing,
            read: &read,
        };
        problems.extend(research_check::check(&report, &sources));
        problems.extend(research_check::unseen_names(&report, seen_names));
        problems.extend(research_check::unseen_paths(&report, &sources, seen_names));
        problems
    }

    fn run_claim_check(
        &self,
        redactor: &crate::redact::Redactor,
        deadline: Option<std::time::Instant>,
        now: &(dyn Fn() -> std::time::Instant + Sync),
    ) -> Option<claim_check::ClaimCheck> {
        if !self.claim_check {
            return None;
        }
        let report = self.fs.read(&self.root.join("report.md")).ok()?;
        if report.is_empty() {
            return None;
        }
        let read_roots = tools::read_roots();
        let mut listing = Vec::new();
        for dir in std::iter::once(&self.root).chain(read_roots.iter()) {
            if let Ok(o) = self.shell.exec(
                "git -c core.quotePath=off -c core.fsmonitor=false ls-files -co --exclude-standard",
                dir,
                Duration::from_secs(60),
            ) {
                if o.exit_code == 0 {
                    listing.extend(o.stdout.lines().map(|l| dir.join(l)));
                }
            }
        }
        let read = |p: &Path| read_unless_protected(self.fs, p);
        let claims = research_check::claims(
            &report,
            &research_check::Sources {
                workspace: &self.root,
                read_roots: &read_roots,
                listing: &listing,
                read: &read,
            },
        );
        Some(claim_check::check_claims_with_clock(
            self.provider,
            redactor,
            &claims,
            deadline,
            now,
        ))
    }

    fn reset_to(&self, commit: &str) -> Result<(), String> {
        let out = self
            .shell
            .exec(
                &format!("git reset --hard {commit} && git clean -fd"),
                &self.root,
                Duration::from_secs(120),
            )
            .map_err(|e| format!("could not roll back to {commit}: {e}"))?;
        if out.exit_code != 0 {
            let detail = out.merged();
            let detail = detail.trim();
            return if detail.is_empty() {
                Err(format!(
                    "could not roll back to {commit}: exit {}",
                    out.exit_code
                ))
            } else {
                Err(format!(
                    "could not roll back to {commit}: exit {}: {detail}",
                    out.exit_code
                ))
            };
        }
        Ok(())
    }

    fn elapsed_fraction(
        &self,
        deadline: Option<std::time::Instant>,
        now: &(dyn Fn() -> std::time::Instant + Sync),
    ) -> Option<f64> {
        let max_duration = self.budget.max_duration?;
        let deadline = deadline?;
        let remaining = deadline.saturating_duration_since(now());
        Some(max_duration.saturating_sub(remaining).as_secs_f64() / max_duration.as_secs_f64())
    }

    pub fn run(&self, state: &mut State) -> (Outcome, RunReport) {
        self.run_with_clock(state, &std::time::Instant::now)
    }

    pub fn run_with_cancel(
        &self,
        state: &mut State,
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> (Outcome, RunReport) {
        self.run_until(state, &std::time::Instant::now, &std::thread::sleep, cancel)
    }

    /// Like [`run`](Self::run), reading the current time from `now`.
    pub fn run_with_clock(
        &self,
        state: &mut State,
        now: &(dyn Fn() -> std::time::Instant + Sync),
    ) -> (Outcome, RunReport) {
        self.run_until(state, now, &std::thread::sleep, None)
    }

    /// Like [`run_with_clock`](Self::run_with_clock), using `sleep` for retry waits.
    pub fn run_with_clock_and_sleep(
        &self,
        state: &mut State,
        now: &(dyn Fn() -> std::time::Instant + Sync),
        sleep: &(dyn Fn(std::time::Duration) + Sync),
    ) -> (Outcome, RunReport) {
        self.run_until(state, now, sleep, None)
    }

    fn run_until(
        &self,
        state: &mut State,
        now: &(dyn Fn() -> std::time::Instant + Sync),
        sleep: &(dyn Fn(std::time::Duration) + Sync),
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> (Outcome, RunReport) {
        if state.runtime.conversation.is_some()
            && state.runtime.conversation_goal.is_none()
            && !state.brief.goal.starts_with(PEER_MESSAGE_PREFIX)
        {
            state.runtime.conversation_goal = Some(state.brief.goal.clone());
        }

        let pending = std::mem::take(&mut state.runtime.pending_user_parts);
        let make_user_message = |prompt: String| {
            if pending.is_empty() {
                Message::User(prompt)
            } else {
                let mut parts = Vec::with_capacity(1 + pending.len());
                parts.push(UserPart::Text(prompt));
                parts.extend(pending);
                Message::UserParts(parts)
            }
        };

        let has_conversation = state.runtime.conversation.is_some();
        let mut history = match state.runtime.conversation.as_mut() {
            None => vec![make_user_message(format!("Begin. {}", state.brief.goal))],
            Some(prev) if prev.is_empty() => {
                vec![make_user_message(format!("Begin. {}", state.brief.goal))]
            }
            Some(prev) => {
                let mut h = std::mem::take(prev);
                h.push(make_user_message(state.brief.goal.clone()));
                h
            }
        };

        let goal = match &state.runtime.conversation_goal {
            Some(g) => Some(g.as_str()),
            None if state.brief.instructions.is_some()
                && !state.brief.goal.starts_with(PEER_MESSAGE_PREFIX) =>
            {
                Some(state.brief.goal.as_str())
            }
            None => None,
        };
        let system = match self.system_prompt(state, goal) {
            Ok(s) => s,
            Err(err) => {
                if let BaseCheck::Polled(handle) = self.base_check {
                    handle.stop();
                }
                if has_conversation {
                    state.runtime.conversation = Some(history);
                }
                return (Outcome::Error(err), RunReport::default());
            }
        };
        let session_cache = RunSessionCache::current();
        let redactor = match &session_cache {
            Some(cache) => match cache.redactor(&self.root) {
                Ok(r) => r,
                Err(err) => {
                    if let BaseCheck::Polled(handle) = self.base_check {
                        handle.stop();
                    }
                    if has_conversation {
                        state.runtime.conversation = Some(history);
                    }
                    return (Outcome::Error(err), RunReport::default());
                }
            },
            None => match crate::redact::Redactor::for_root(&self.root) {
                Ok(r) => r,
                Err(err) => {
                    if let BaseCheck::Polled(handle) = self.base_check {
                        handle.stop();
                    }
                    if has_conversation {
                        state.runtime.conversation = Some(history);
                    }
                    return (Outcome::Error(err), RunReport::default());
                }
            },
        };
        let system = redactor.apply(&system);
        let redactor_fp = redactor.fingerprint();
        let redact_start = if has_conversation {
            let wm = &mut state.runtime.redaction_watermark;
            let valid = if wm.redactor_fingerprint == redactor_fp
                && history.len() >= wm.prefix_hashes.len()
            {
                wm.prefix_hashes
                    .iter()
                    .zip(history.iter())
                    .take_while(|(&saved, msg)| hash_message_for_redaction(msg) == saved)
                    .count()
            } else {
                0
            };
            wm.prefix_hashes.truncate(valid);
            wm.redactor_fingerprint = redactor_fp;
            valid
        } else {
            state.runtime.redaction_watermark.clear();
            0
        };
        for msg in &mut history[redact_start..] {
            redactor.redact_message_in_place(msg);
        }
        if has_conversation {
            state.runtime.redaction_watermark.prefix_hashes.extend(
                history[redact_start..]
                    .iter()
                    .map(hash_message_for_redaction),
            );
        }

        let mut seen_names = HashSet::new();
        if self.research {
            if let Some(g) = goal {
                seen_names.extend(research_check::identifiers(g).map(str::to_owned));
            }
            seen_names.extend(research_check::identifiers(&state.brief.goal).map(str::to_owned));
            // Tool results only: restored user messages include gate feedback that names the
            // very identifiers the check flagged.
            for msg in &history {
                if let Message::ToolResult { content, .. } = msg {
                    seen_names.extend(research_check::identifiers(content).map(str::to_owned));
                }
            }
        }

        let skip_git_probe = has_conversation && !self.rollback;
        let baseline = if skip_git_probe {
            None
        } else {
            self.checkpoint()
        };
        let start_fp = if self.research || skip_git_probe {
            None
        } else {
            self.fingerprint()
        };
        let deadline = self.budget.max_duration.map(|d| now() + d);

        let loop_deadline = match (
            self.research && self.claim_check,
            deadline,
            self.budget.max_duration,
        ) {
            (true, Some(d), Some(max_d)) => d.checked_sub(claim_check_reserve(max_d)).or(deadline),
            _ => deadline,
        };

        let (outcome, mut report) = self.run_loop(
            state,
            &mut history,
            &mut seen_names,
            &system,
            &redactor,
            baseline,
            start_fp,
            loop_deadline,
            deadline,
            now,
            sleep,
            cancel,
        );
        if let BaseCheck::Polled(handle) = self.base_check {
            if outcome != Outcome::Verified && report.base_check_passed.is_none() {
                match handle.poll() {
                    BaseCheckState::Pending => {
                        handle.stop();
                    }
                    BaseCheckState::Passed => {
                        report.base_check_passed = Some(true);
                        report.base_check_seconds = handle.elapsed_seconds();
                    }
                    BaseCheckState::Failed { .. } => {
                        report.base_check_passed = Some(false);
                        report.base_check_seconds = handle.elapsed_seconds();
                    }
                }
            }
        }
        if self.research
            && outcome != Outcome::Verified
            && !is_cancelled(cancel)
            && self
                .fs
                .read(&self.root.join("report.md"))
                .is_ok_and(|s| !s.is_empty())
        {
            if report.quote_problems.is_none() {
                let mut problems = self.check_report_quotes(&seen_names);
                problems.truncate(research_check::MAX_PROBLEMS);
                report.quote_problems = Some(problems);
            }
            if report.claim_check.is_none() && report.claim_check_skipped.is_none() {
                if let Some(cc) = self.run_claim_check(&redactor, deadline, now) {
                    report.usage.input += cc.usage.input;
                    report.usage.cached += cc.usage.cached;
                    report.usage.output += cc.usage.output;
                    report.usage.thinking += cc.usage.thinking;
                    report.claim_check_skipped = cc.skipped.clone();
                    if cc.calls > 0 || cc.skipped.is_none() {
                        report.claim_check = Some(cc);
                    }
                }
            }
        }

        if has_conversation {
            let wm = &mut state.runtime.redaction_watermark;
            let prev_len = wm.prefix_hashes.len();
            if wm.redactor_fingerprint == redactor_fp && history.len() >= prev_len {
                wm.prefix_hashes
                    .extend(history[prev_len..].iter().map(hash_message_for_redaction));
            } else {
                wm.redactor_fingerprint = redactor_fp;
                wm.prefix_hashes = history.iter().map(hash_message_for_redaction).collect();
            }
            state.runtime.conversation = Some(history);
        }

        (outcome, report)
    }

    #[allow(clippy::too_many_arguments)]
    fn run_loop(
        &self,
        state: &mut State,
        history: &mut Vec<Message>,
        seen_names: &mut HashSet<String>,
        system: &str,
        redactor: &crate::redact::Redactor,
        baseline: Option<String>,
        start_fp: Option<String>,
        deadline: Option<std::time::Instant>,
        claim_deadline: Option<std::time::Instant>,
        now: &(dyn Fn() -> std::time::Instant + Sync),
        sleep: &(dyn Fn(std::time::Duration) + Sync),
        cancel: Option<&std::sync::atomic::AtomicBool>,
    ) -> (Outcome, RunReport) {
        let mut deadline = deadline;
        let mut report = RunReport::default();
        let mut last_sent: Option<LastSentMeta> = None;
        let mut last_failed: Vec<String> = Vec::new();
        let mut last_fingerprint: Option<String> = None;
        let mut call_counts: HashMap<String, u32> = HashMap::new();
        let mut repeats: u32 = 0;
        let mut read_warn_sent = false;
        let mut read_loop_turn: Option<u32> = None;
        let mut cycle_detector = ToolCycleDetector::new();
        let mut change_fp = start_fp.clone();
        let mut fp_dirty = false;
        let mut progressed = false;
        let mut nudge_turn: Option<u32> = None;
        let mut last_call_sent = false;
        let mut last_turn_called_tools = false;
        let mut last_report = if self.research {
            self.fs.read(&self.root.join("report.md")).ok()
        } else {
            None
        };
        let mut claim_round_done = false;
        let mut prev_turn_start: Option<usize> = None;
        let mut thrash: u32 = 0;
        let mut last_big_read_warn: Option<u32> = None;
        let mut wrap_up_sent = false;
        let mut wrap_up_tools_closed = false;
        let mut wrap_up_report: Option<String> = None;
        let mut prev_fold_count: usize = 0;
        let mut consecutive_truncations: u32 = 0;

        if is_cancelled(cancel) {
            return (Outcome::Finished, report);
        }

        if matches!(self.base_check, BaseCheck::BeforeFirstTurn)
            && !gate_steps(&state.brief.verification_cmd).is_empty()
        {
            let bc_start = now();
            let (passed, output, _wait_ms, failing_steps) =
                self.run_gate(state, &[], &mut deadline, now, redactor);
            report.base_check_seconds =
                Some(now().saturating_duration_since(bc_start).as_secs_f64());
            report.base_check_passed = Some(passed);
            if !passed {
                let tail = base_check_tail(&output);
                let msg = base_check_blocked_message(&failing_steps, &tail);
                report.final_message = Some(msg.clone());
                return (Outcome::Blocked(msg), report);
            }
        }

        let max_turns =
            (self.budget.max_turns != Budget::UNLIMITED_TURNS).then_some(self.budget.max_turns);
        for turn in 1..=self.budget.max_turns {
            if cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire)) {
                return (Outcome::Finished, report);
            }
            if read_loop_turn.is_some_and(|t| turn > t + READ_LOOP_GRACE_TURNS) {
                return (Outcome::BudgetExhausted, report);
            }
            if deadline.is_some_and(|d| now() >= d) {
                return (Outcome::BudgetExhausted, report);
            }
            if let Some(cap) = state.brief.max_cost_usd {
                if let Some(price) = blyte_provider::pricing(&self.provider.model_id()) {
                    if price.cost(&report.usage) >= cap {
                        report.cost_capped = true;
                        return (Outcome::BudgetExhausted, report);
                    }
                }
            }
            if let BaseCheck::Polled(handle) = self.base_check {
                if report.base_check_passed.is_none() {
                    match handle.poll() {
                        BaseCheckState::Pending => {}
                        BaseCheckState::Passed => {
                            report.base_check_passed = Some(true);
                            report.base_check_seconds = handle.elapsed_seconds();
                        }
                        BaseCheckState::Failed { steps, tail } => {
                            report.base_check_passed = Some(false);
                            report.base_check_seconds = handle.elapsed_seconds();
                            let msg = base_check_blocked_message(&steps, &tail);
                            report.final_message = Some(msg.clone());
                            return (Outcome::Blocked(msg), report);
                        }
                    }
                }
            }
            report.outcome_turns = turn;
            let turn_start = history.len();

            if !wrap_up_sent {
                if let Some(limit) = max_turns {
                    if limit >= 20 && turn == limit - 9 {
                        wrap_up_sent = true;
                        history.push(Message::User(format!(
                            "You have 10 turns left of {limit}. Wrap up now: make sure your work is saved before you run out: committed, or written to the file the task asks for. Then stop calling tools."
                        )));
                    }
                }
                if !wrap_up_sent {
                    if let (Some(max_duration), Some(deadline)) =
                        (self.budget.max_duration, deadline)
                    {
                        let time_left = deadline.saturating_duration_since(now());
                        if time_left.as_secs_f64() < max_duration.as_secs_f64() * 0.1 {
                            wrap_up_sent = true;
                            let m = ((time_left.as_secs_f64() / 60.0).ceil() as u64).max(1);
                            let total = ((max_duration.as_secs_f64() / 60.0).ceil() as u64).max(1);
                            history.push(Message::User(format!(
                                "You have about {m} minutes left of {total}. Wrap up now: make sure your work is saved before you run out: committed, or written to the file the task asks for. Then stop calling tools."
                            )));
                        }
                    }
                }
                if wrap_up_sent && self.research {
                    wrap_up_tools_closed = true;
                    wrap_up_report = self.fs.read(&self.root.join("report.md")).ok();
                }
            }

            if self.research && turn == RESEARCH_FIRST_REPORT_TURN {
                let has_report = self
                    .fs
                    .read(&self.root.join("report.md"))
                    .is_ok_and(|s| !s.trim().is_empty());
                if !has_report {
                    history.push(Message::User(
                        "Start report.md now with what you have found so far, even if unfinished, then carry on.".to_string(),
                    ));
                }
            }

            if self.research && turn % 30 == 0 {
                let current_report = self.fs.read(&self.root.join("report.md")).ok();
                if current_report == last_report {
                    history.push(Message::User(
                        "Update report.md now with what you have found so far, even if unfinished, then carry on.".to_string(),
                    ));
                }
                last_report = current_report;
            }

            if !self.research
                && state.brief.instructions.is_none()
                && state.runtime.conversation.is_none()
                && !progressed
            {
                let elapsed = self.elapsed_fraction(deadline, now);
                let refresh_fp =
                    |fp_dirty: &mut bool,
                     progressed: &mut bool,
                     change_fp: &mut Option<String>,
                     call_counts: &mut HashMap<String, u32>,
                     repeats: &mut u32,
                     read_warn_sent: &mut bool,
                     cycle_detector: &mut ToolCycleDetector| {
                        if *fp_dirty {
                            let current_fp = self.fingerprint();
                            *fp_dirty = false;
                            if current_fp != start_fp {
                                *progressed = true;
                            }
                            if current_fp != *change_fp {
                                if change_fp.is_some() {
                                    cycle_detector.reset();
                                }
                                call_counts.clear();
                                *repeats = 0;
                                *read_warn_sent = false;
                                *change_fp = current_fp;
                            }
                        }
                        *progressed
                    };
                if nudge_turn.is_none()
                    && (turn > NO_PROGRESS_TURNS
                        || (turn > NO_PROGRESS_MIN_TURNS
                            && elapsed.is_some_and(|f| f >= NO_PROGRESS_TIME_FRACTION)))
                {
                    if !refresh_fp(
                        &mut fp_dirty,
                        &mut progressed,
                        &mut change_fp,
                        &mut call_counts,
                        &mut repeats,
                        &mut read_warn_sent,
                        &mut cycle_detector,
                    ) {
                        let n = turn - 1;
                        history.push(Message::User(format!(
                            "[blyte] You have spent {n} turns without changing any file or running the gate. Stop exploring and decide now: make the change the task asks for, or, if the task needs no code change or the problem cannot be reproduced, stop calling tools and explain why in your reply."
                        )));
                        nudge_turn = Some(turn);
                    }
                } else if let Some(t) = nudge_turn {
                    if !last_call_sent
                        && (turn >= t + LAST_CALL_TURNS
                            || elapsed.is_some_and(|f| f >= LAST_CALL_TIME_FRACTION))
                    {
                        if !refresh_fp(
                            &mut fp_dirty,
                            &mut progressed,
                            &mut change_fp,
                            &mut call_counts,
                            &mut repeats,
                            &mut read_warn_sent,
                            &mut cycle_detector,
                        ) {
                            history.push(Message::User(
                                "[blyte] Still no change after the last reminder. Reply now with your conclusion and why, and do not call any tools: the run stops if this reply calls a tool without changing anything."
                                    .to_string(),
                            ));
                            last_call_sent = true;
                        }
                    } else if last_call_sent
                        && last_turn_called_tools
                        && !refresh_fp(
                            &mut fp_dirty,
                            &mut progressed,
                            &mut change_fp,
                            &mut call_counts,
                            &mut repeats,
                            &mut read_warn_sent,
                            &mut cycle_detector,
                        )
                    {
                        report.stalled = true;
                        return (Outcome::BudgetExhausted, report);
                    }
                }
            }

            let fold_budget = self.context.fold_budget(history);
            if let Some(prev_start) = prev_turn_start {
                if let Some(budget) = fold_budget {
                    let n: usize = history[prev_start..]
                        .iter()
                        .filter(|m| matches!(m, Message::ToolResult { .. }))
                        .map(crate::context::approx_tokens)
                        .sum();
                    if n > budget / 2 {
                        report.big_read_turns += 1;
                        if last_big_read_warn.is_none_or(|last| turn >= last + 5) {
                            last_big_read_warn = Some(turn);
                            history.push(Message::User(format!(
                                "[blyte] Your last turn's tool output was about {n} tokens, more than half of what stays in context ({budget}). Read narrower ranges so it is not dropped before you use it."
                            )));
                        }
                    }
                }
                if self
                    .context
                    .folds(history)
                    .last()
                    .is_some_and(|&(_, b)| b + 1 > prev_start)
                {
                    thrash += 1;
                    if thrash >= 5 {
                        report.fold_thrash = true;
                        return (Outcome::BudgetExhausted, report);
                    }
                    if thrash == 2 {
                        let budget = fold_budget.unwrap_or_default();
                        history.push(Message::User(format!(
                            "[blyte] Your recent tool results are being dropped from your context because each turn reads more than fits (about {budget} tokens stay verbatim). Read narrower ranges (at most 200 lines), one or two files per turn, and act on what you have read before reading more."
                        )));
                    }
                } else {
                    thrash = 0;
                }
            }
            prev_turn_start = Some(turn_start);

            let tool_mode = if self.research {
                tools::ToolMode::Research
            } else if state.brief.instructions.is_some() {
                tools::ToolMode::Conversation
            } else {
                tools::ToolMode::Implementer
            };
            let is_converse = tool_mode.allows_surface_tools();
            let tool_specs = match tools::specs_for_tool_mode(tool_mode) {
                Ok(specs) => specs,
                Err(err) => return (Outcome::Error(err), report),
            };
            let cost_budget = match state.brief.max_cost_usd {
                Some(cap) => {
                    let model_id = self.provider.model_id();
                    let Some(price) = blyte_provider::pricing(&model_id) else {
                        return (
                            Outcome::Error(format!(
                                "unknown pricing for model {model_id}; cannot compute spent cost for max_cost_usd"
                            )),
                            report,
                        );
                    };
                    Some((price.cost(&report.usage), cap))
                }
                None => None,
            };
            if !is_converse {
                if let Some(signal) = format_budget_signal(
                    self.budget.max_duration,
                    deadline,
                    now(),
                    cost_budget,
                    turn,
                    max_turns,
                ) {
                    attach_budget_signal(history, &signal);
                }
            }
            let (mut messages, current_folds) = self.context.build_with_folds(state, history);
            if current_folds.len() > prev_fold_count {
                call_counts.clear();
                repeats = 0;
                read_warn_sent = false;
            }
            prev_fold_count = current_folds.len();
            if !self.context.history_only() {
                for msg in &mut messages {
                    redactor.redact_message_in_place(msg);
                }
            }
            let mut req = Request {
                system: system.to_string(),
                messages,
                tools: tool_specs,
                max_output_tokens: None,
                timeout: None,
            };
            let (appended, new_chars) = match &last_sent {
                Some(prev)
                    if req.messages.len() >= prev.msg_count
                        && current_folds == prev.folds
                        && (prev.msg_count == 0
                            || (req.messages.first().map(hash_message) == prev.first_hash
                                && req.messages.get(prev.msg_count - 1).map(hash_message)
                                    == prev.last_hash)) =>
                {
                    (
                        true,
                        req.messages[prev.msg_count..]
                            .iter()
                            .map(message_chars)
                            .sum(),
                    )
                }
                _ => (false, req.messages.iter().map(message_chars).sum()),
            };
            last_sent = Some(LastSentMeta {
                msg_count: req.messages.len(),
                folds: current_folds,
                first_hash: req.messages.first().map(hash_message),
                last_hash: req.messages.last().map(hash_message),
            });
            // A burst rate limit ended a run after 28 calls (2026-09-23). Transient failures are
            // waited out, but never past the deadline: a run that cannot finish in time reports.
            let model_start = now();
            let turn_call_start = std::time::Instant::now();
            let mut attempt = 0;
            let mut failed_attempts: Vec<FailedAttempt> = Vec::new();
            let (resp, call_start, call_timing) = loop {
                if is_cancelled(cancel) {
                    return (Outcome::Finished, report);
                }
                if let Some(d) = deadline {
                    let time_left = d.saturating_duration_since(now());
                    if time_left.is_zero() {
                        return (Outcome::BudgetExhausted, report);
                    }
                    req.timeout = Some(time_left);
                }
                let call_start = std::time::Instant::now();
                let mut stream_redactor = crate::redact::StreamingRedactor::new(redactor);
                let (result, attempt_timing) =
                    match self.call_provider_streaming(&req, turn, &mut stream_redactor, cancel) {
                        ProviderCallOutcome::Cancelled => return (Outcome::Finished, report),
                        ProviderCallOutcome::Completed { result, timing } => (result, timing),
                    };
                match result {
                    Ok(r) => {
                        if is_cancelled(cancel) {
                            return (Outcome::Finished, report);
                        }
                        if let Some((delta, text)) = stream_redactor.finish() {
                            self.emit(Event::TextDelta {
                                turn,
                                delta: &delta,
                                text: &text,
                            });
                        }
                        if is_cancelled(cancel) {
                            return (Outcome::Finished, report);
                        }
                        break (r, call_start, attempt_timing);
                    }
                    Err(e) => {
                        if is_cancelled(cancel) {
                            return (Outcome::Finished, report);
                        }
                        let (u_in, u_cached, u_out, u_think) = match &e {
                            ProviderError::NoAnswer { usage, .. } => {
                                report.usage.input += usage.input;
                                report.usage.cached += usage.cached;
                                report.usage.output += usage.output;
                                report.usage.thinking += usage.thinking;
                                (usage.input, usage.cached, usage.output, usage.thinking)
                            }
                            _ => (0, 0, 0, 0),
                        };
                        let push_deadline_turn = |report: &mut RunReport| {
                            let timing = attempt_timing.unwrap_or_default();
                            report.turn_usage.push(TurnUsage {
                                turn,
                                input: u_in,
                                cached: u_cached,
                                output: u_out,
                                thinking: u_think,
                                prompt_messages: req.messages.len(),
                                appended,
                                new_chars,
                                fold_budget,
                                model_ms: now().saturating_duration_since(model_start).as_millis()
                                    as u64,
                                tools_ms: 0,
                                first_data_ms: timing.first_data_ms,
                                max_gap_ms: timing.max_gap_ms,
                                failed_attempts: failed_attempts.clone(),
                            });
                        };
                        // An exhausted quota is reported as an error even past the deadline:
                        // the operator needs to see it to switch provider.
                        if quota_exhausted(&e).is_none() && deadline.is_some_and(|d| now() >= d) {
                            push_deadline_turn(&mut report);
                            return (Outcome::BudgetExhausted, report);
                        }
                        let max_retries = max_retries_for(&e);
                        if is_transient(&e) && attempt < max_retries {
                            let elapsed = call_start.elapsed().as_secs_f64().round() as u64;
                            let s = if elapsed > 0 {
                                elapsed
                            } else {
                                blyte_provider::model_timeout_secs()
                            };
                            attempt += 1;
                            let wait = retry_wait(&e, attempt);
                            if deadline.is_some_and(|d| now() + wait >= d) {
                                push_deadline_turn(&mut report);
                                return (Outcome::BudgetExhausted, report);
                            }
                            report.provider_retries += 1;
                            let timing = attempt_timing.unwrap_or_default();
                            failed_attempts.push(FailedAttempt {
                                elapsed_ms: call_start.elapsed().as_millis() as u64,
                                timed_out: e.is_timeout(),
                                first_data_ms: timing.first_data_ms,
                                max_gap_ms: timing.max_gap_ms,
                            });
                            let reason = if e.is_timeout() {
                                format!(
                                    "model call timed out after {s} s; retrying ({attempt} of {max_retries}; raise BLYTE_MODEL_IDLE_TIMEOUT_SECS for silence or BLYTE_MODEL_TIMEOUT_SECS for whole call)"
                                )
                            } else {
                                format!(
                                    "provider: {e}; retrying in {}s ({attempt}/{max_retries})",
                                    wait.as_secs()
                                )
                            };
                            eprintln!("{reason}");
                            self.emit(Event::Retry {
                                attempt,
                                max: max_retries,
                                wait_ms: wait.as_millis() as u64,
                                reason,
                            });
                            if let Some(flag) = cancel {
                                let mut remaining = wait;
                                while !remaining.is_zero() {
                                    if flag.load(std::sync::atomic::Ordering::Acquire) {
                                        return (Outcome::Finished, report);
                                    }
                                    let step = remaining.min(CANCEL_POLL_INTERVAL);
                                    sleep(step);
                                    remaining = remaining.saturating_sub(step);
                                }
                                if flag.load(std::sync::atomic::Ordering::Acquire) {
                                    return (Outcome::Finished, report);
                                }
                            } else {
                                sleep(wait);
                            }
                        } else {
                            let err_msg = match quota_exhausted(&e) {
                                Some(msg) => format!("{msg}: {e}"),
                                None => e.to_string(),
                            };
                            return (Outcome::Error(err_msg), report);
                        }
                    }
                }
            };
            let model_ms = now().saturating_duration_since(model_start).as_millis() as u64;
            let timing: StreamTiming = call_timing.unwrap_or_default();
            report.usage.input += resp.usage.input;
            report.usage.cached += resp.usage.cached;
            report.usage.output += resp.usage.output;
            report.usage.thinking += resp.usage.thinking;
            report.turn_usage.push(TurnUsage {
                turn,
                input: resp.usage.input,
                cached: resp.usage.cached,
                output: resp.usage.output,
                thinking: resp.usage.thinking,
                prompt_messages: req.messages.len(),
                appended,
                new_chars,
                fold_budget,
                model_ms,
                tools_ms: 0,
                first_data_ms: timing.first_data_ms,
                max_gap_ms: timing.max_gap_ms,
                failed_attempts,
            });

            let has_output = !resp.text.is_empty()
                || !resp.tool_calls.is_empty()
                || resp.usage.output > 0
                || resp.usage.thinking > 0;
            if has_output {
                if let Some(first_data_ms) = timing.first_data_ms {
                    let at = (call_start + Duration::from_millis(first_data_ms))
                        .min(std::time::Instant::now());
                    self.emit(Event::FirstOutput { at });
                }
            }

            let total_ms = match duration_ms_u64(turn_call_start.elapsed(), "total_ms") {
                Ok(ms) => ms,
                Err(err) => return (Outcome::Error(err), report),
            };
            // Failed attempts and their backoff: everything before the attempt that succeeded.
            let retry_wait_ms = match duration_ms_u64(
                call_start.saturating_duration_since(turn_call_start),
                "retry_wait_ms",
            ) {
                Ok(ms) => ms,
                Err(err) => return (Outcome::Error(err), report),
            };
            let turn_timing = TurnTiming {
                first_event_ms: timing.first_data_ms,
                first_output_ms: timing.first_output_ms,
                total_ms,
                retries: attempt,
                retry_wait_ms,
            };
            let trimmed = resp.text.trim();
            self.emit(Event::Turn {
                n: turn,
                text: trimmed,
                usage: resp.usage,
                timing: turn_timing,
            });
            if truncated(resp.finish_reason.as_deref()) {
                last_turn_called_tools = false;
                report.truncated_turns += 1;
                consecutive_truncations += 1;
                if resp.tool_calls.is_empty() && !trimmed.is_empty() {
                    report.final_message = Some(trimmed.to_string());
                    push_redacted(history, redactor, Message::Assistant(resp.text.clone()));
                }
                if consecutive_truncations >= MAX_CONSECUTIVE_TRUNCATIONS {
                    return (
                        Outcome::Error(format!(
                            "stopped after {consecutive_truncations} consecutive output-token-limit truncations"
                        )),
                        report,
                    );
                }
                let nudge = if !resp.tool_calls.is_empty() {
                    "Your last reply hit the output token limit before finishing its tool calls, so those calls were not run. Split large edits or replies into smaller steps."
                } else if !trimmed.is_empty() {
                    "Your last reply hit the output token limit. Continue from where you stopped."
                } else {
                    "Your last reply hit the output token limit before producing a response. Reply more briefly or break the work into smaller steps."
                };
                history.push(Message::User(nudge.to_string()));
                continue;
            }
            consecutive_truncations = 0;
            if trimmed.is_empty() && resp.tool_calls.is_empty() {
                report.empty_turns += 1;
            }
            if !trimmed.is_empty() {
                report.final_message = Some(trimmed.to_string());
                push_redacted(history, redactor, Message::Assistant(resp.text.clone()));
            }
            if is_cancelled(cancel) {
                return (Outcome::Finished, report);
            }

            // --- the model is still working -------------------------------------------------
            if !resp.tool_calls.is_empty() {
                last_turn_called_tools = true;
                let tools_start = now();
                // A turn's calls are recorded together, then its results together, in call
                // order. Providers encode one model turn carrying several calls and one reply
                // carrying their results; interleaving them split a parallel batch into turns
                // Gemini rejects (it signs only the first call of a batch).
                for call in &resp.tool_calls {
                    push_redacted(
                        history,
                        redactor,
                        Message::ToolCall {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            arguments: call.arguments.clone(),
                            signature: call.signature.clone(),
                        },
                    );
                }
                if !self.research && fp_dirty && !is_cancelled(cancel) {
                    let current_fp = self.fingerprint();
                    fp_dirty = false;
                    if current_fp != start_fp {
                        progressed = true;
                    }
                    if current_fp != change_fp {
                        if change_fp.is_some() {
                            cycle_detector.reset();
                        }
                        call_counts.clear();
                        repeats = 0;
                        read_warn_sent = false;
                        change_fp = current_fp;
                    }
                }
                let mut interrupted_during_tools = false;
                let mut turn_calls: Vec<ToolCallSignature> =
                    Vec::with_capacity(resp.tool_calls.len());
                let mut turn_mutated_workspace = false;
                for (range, parallel_eligible) in partition_tool_runs(&resp.tool_calls, is_converse)
                {
                    if interrupted_during_tools
                        || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
                    {
                        interrupted_during_tools = true;
                        for call in &resp.tool_calls[range] {
                            history.push(Message::ToolResult {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                content: "interrupted by user".to_string(),
                                is_error: true,
                                images: Vec::new(),
                            });
                        }
                        continue;
                    }
                    let can_run_parallel = parallel_eligible
                        && range.len() > 1
                        && !wrap_up_tools_closed
                        && read_loop_turn.is_none()
                        && repeats.saturating_add(range.len() as u32) < READ_LOOP_LIMIT;

                    if can_run_parallel {
                        if deadline.is_some_and(|d| now() >= d) {
                            push_aborted_tool_results(
                                history,
                                redactor,
                                &resp.tool_calls[range.start..],
                                "budget exhausted: deadline exceeded",
                            );
                            report.turn_usage.last_mut().unwrap().tools_ms =
                                now().saturating_duration_since(tools_start).as_millis() as u64;
                            return (Outcome::BudgetExhausted, report);
                        }
                        let batch = &resp.tool_calls[range.clone()];
                        let inputs: Vec<String> = batch.iter().map(format_tool_input).collect();
                        for (call, input) in batch.iter().zip(inputs.iter()) {
                            self.emit(Event::ToolStart {
                                name: &call.name,
                                input: input.clone(),
                            });
                        }
                        let tool_timeout = deadline
                            .map(|d| d.saturating_duration_since(now()))
                            .unwrap_or(Duration::MAX);
                        let mcp_override = tools::mcp_tools_override();
                        let web_override = tools::web_tools_override();
                        let browser_override = tools::browser_tools_override();
                        let bg_bash_override = tools::background_bash_override();
                        let blyte_req = tools::blyte_request_handle();
                        let blyte_started = tools::blyte_started_by();
                        let root = self.root.as_path();
                        let shell = self.shell;
                        let fs = self.fs;
                        let outcomes: Vec<tools::ToolOutcome> = std::thread::scope(|scope| {
                            struct WorkerThreadLocalGuard {
                                prev_mcp: Option<Option<std::sync::Arc<dyn tools::McpToolAccess>>>,
                                prev_web: Option<Option<std::sync::Arc<dyn tools::WebToolAccess>>>,
                                prev_browser:
                                    Option<Option<std::sync::Arc<dyn tools::BrowserToolAccess>>>,
                                prev_bg_bash:
                                    Option<Option<std::sync::Arc<dyn tools::BackgroundBash>>>,
                                prev_req: Option<tools::ActiveRequestHandle>,
                                prev_started: Option<String>,
                            }
                            impl Drop for WorkerThreadLocalGuard {
                                fn drop(&mut self) {
                                    tools::restore_mcp_tools_override(self.prev_mcp.take());
                                    tools::restore_web_tools_override(self.prev_web.take());
                                    tools::restore_browser_tools_override(self.prev_browser.take());
                                    tools::restore_background_bash_override(
                                        self.prev_bg_bash.take(),
                                    );
                                    tools::set_blyte_request_handle(self.prev_req.take());
                                    tools::set_blyte_started_by(self.prev_started.take());
                                }
                            }
                            let handles: Vec<_> = batch
                                .iter()
                                .map(|call| {
                                    let mcp_override = mcp_override.clone();
                                    let web_override = web_override.clone();
                                    let browser_override = browser_override.clone();
                                    let bg_bash_override = bg_bash_override.clone();
                                    let blyte_req = blyte_req.clone();
                                    let blyte_started = blyte_started.clone();
                                    scope.spawn(move || {
                                        let _guard = WorkerThreadLocalGuard {
                                            prev_mcp: tools::mcp_tools_override(),
                                            prev_web: tools::web_tools_override(),
                                            prev_browser: tools::browser_tools_override(),
                                            prev_bg_bash: tools::background_bash_override(),
                                            prev_req: tools::blyte_request_handle(),
                                            prev_started: tools::blyte_started_by(),
                                        };
                                        tools::restore_mcp_tools_override(mcp_override);
                                        tools::restore_web_tools_override(web_override);
                                        tools::restore_browser_tools_override(browser_override);
                                        tools::restore_background_bash_override(bg_bash_override);
                                        tools::set_blyte_request_handle(blyte_req);
                                        tools::set_blyte_started_by(blyte_started);
                                        tools::execute_with_timeout_for_mode_and_redactor(
                                            root,
                                            shell,
                                            fs,
                                            &call.name,
                                            &call.arguments,
                                            tool_timeout,
                                            is_converse,
                                            redactor,
                                        )
                                    })
                                })
                                .collect();
                            handles
                                .into_iter()
                                .map(|h| match h.join() {
                                    Ok(outcome) => outcome,
                                    Err(_) => tools::ToolOutcome::err(
                                        "error: tool worker thread panicked",
                                    ),
                                })
                                .collect()
                        });
                        for (offset, ((call, input), mut outcome)) in
                            batch.iter().zip(inputs).zip(outcomes).enumerate()
                        {
                            report.tool_calls += 1;
                            *report.tool_counts.entry(call.name.clone()).or_default() += 1;
                            if !matches!(call.name.as_str(), "read" | "grep" | "glob") {
                                fp_dirty = true;
                            }
                            let summary = outcome
                                .content
                                .lines()
                                .next()
                                .unwrap_or("")
                                .chars()
                                .take(90)
                                .collect::<String>();
                            self.emit(Event::Tool {
                                name: &call.name,
                                input,
                                summary,
                                is_error: outcome.is_error,
                            });
                            if self.research {
                                seen_names.extend(
                                    research_check::identifiers(&outcome.content)
                                        .map(str::to_owned),
                                );
                            }
                            if matches!(call.name.as_str(), "read" | "grep" | "glob") {
                                let key = format!("{}:{}", call.name, call.arguments);
                                let n = call_counts.entry(key).or_insert(0);
                                *n += 1;
                                let n = *n;
                                if n >= 2 {
                                    repeats += 1;
                                    report.peak_read_repeats =
                                        report.peak_read_repeats.max(repeats);
                                }
                                if n >= 3 {
                                    let tail = if self.research {
                                        "write what you need into report.md"
                                    } else {
                                        "and make your change"
                                    };
                                    outcome.content.push_str(&format!(
                                        "\n\n[blyte] You have made this exact call {n} times since the workspace last changed; earlier results were dropped from your context to save space. Do not read it again: note what you need from it in your reply, read only the lines you need, {tail}."
                                    ));
                                }
                                if self.research && !read_warn_sent && repeats >= READ_LOOP_WARN {
                                    read_warn_sent = true;
                                    outcome.content.push_str(&format!(
                                        "\n\n[blyte] You have re-read {READ_LOOP_WARN} files or searches since the workspace last changed; earlier results were dropped to save space. Write what you need into report.md now; reading stops at {READ_LOOP_LIMIT}."
                                    ));
                                }
                            }
                            turn_calls.push(ToolCallSignature::new(
                                &call.name,
                                &call.arguments,
                                &outcome.content,
                                outcome.is_error,
                                &outcome.images,
                            ));
                            history.push(Message::ToolResult {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                content: outcome.content,
                                is_error: outcome.is_error,
                                images: outcome.images,
                            });
                            if repeats >= READ_LOOP_LIMIT && read_loop_turn.is_none() {
                                report.read_loop = true;
                                if !self.research {
                                    push_aborted_tool_results(
                                        history,
                                        redactor,
                                        &resp.tool_calls[range.start + offset + 1..],
                                        "budget exhausted: repeated read loop detected",
                                    );
                                    report.turn_usage.last_mut().unwrap().tools_ms =
                                        now().saturating_duration_since(tools_start).as_millis()
                                            as u64;
                                    return (Outcome::BudgetExhausted, report);
                                }
                                read_loop_turn = Some(turn);
                            }
                        }
                        continue;
                    }

                    for (offset, call) in resp.tool_calls[range.clone()].iter().enumerate() {
                        if interrupted_during_tools
                            || cancel.is_some_and(|c| c.load(std::sync::atomic::Ordering::Acquire))
                        {
                            interrupted_during_tools = true;
                            history.push(Message::ToolResult {
                                id: call.id.clone(),
                                name: call.name.clone(),
                                content: "interrupted by user".to_string(),
                                is_error: true,
                                images: Vec::new(),
                            });
                            continue;
                        }
                        if deadline.is_some_and(|d| now() >= d) {
                            push_aborted_tool_results(
                                history,
                                redactor,
                                &resp.tool_calls[range.start + offset..],
                                "budget exhausted: deadline exceeded",
                            );
                            report.turn_usage.last_mut().unwrap().tools_ms =
                                now().saturating_duration_since(tools_start).as_millis() as u64;
                            return (Outcome::BudgetExhausted, report);
                        }
                        report.tool_calls += 1;
                        *report.tool_counts.entry(call.name.clone()).or_default() += 1;

                        if wrap_up_tools_closed
                            && self
                                .fs
                                .read(&self.root.join("report.md"))
                                .ok()
                                .is_some_and(|s| {
                                    !s.is_empty() && Some(s.as_str()) != wrap_up_report.as_deref()
                                })
                        {
                            wrap_up_tools_closed = false;
                        }
                        let read_closed = read_loop_turn.is_some()
                            && matches!(call.name.as_str(), "read" | "grep" | "glob");
                        let wrap_up_closed =
                            wrap_up_tools_closed && !matches!(call.name.as_str(), "write" | "edit");
                        let tool_closed = read_closed || wrap_up_closed;
                        let input = if call.name == "report_issue" {
                            redactor.apply(&format_tool_input(call))
                        } else {
                            format_tool_input(call)
                        };
                        self.emit(Event::ToolStart {
                            name: &call.name,
                            input: input.clone(),
                        });
                        let mut outcome = if read_closed {
                            tools::ToolOutcome::err(
                                "[blyte] reading is closed; write report.md now from what you have found.",
                            )
                        } else if wrap_up_closed {
                            tools::ToolOutcome::err(
                                "[blyte] almost out of budget: write report.md now (write or edit). Other tools are closed until report.md has changed.",
                            )
                        } else if call.name == "report_issue" {
                            if !tool_mode.allows_report_issue() {
                                tools::ToolOutcome::err("unknown tool: report_issue")
                            } else {
                                match tools::parse_report_issue_args(&call.arguments) {
                                    Ok((category, summary)) => {
                                        let redacted_summary = redactor.apply(&summary);
                                        report.issues.push(ReportedIssue {
                                            category: category.clone(),
                                            summary: redacted_summary,
                                            turn: turn as usize,
                                        });
                                        tools::ToolOutcome::ok(format!(
                                            "Recorded issue ({category}). Continue if you can, or stop if blocked."
                                        ))
                                    }
                                    Err(err) => tools::ToolOutcome::err(err),
                                }
                            }
                        } else {
                            let tool_timeout = deadline
                                .map(|d| d.saturating_duration_since(now()))
                                .unwrap_or(Duration::MAX);
                            tools::execute_with_timeout_for_mode_and_redactor(
                                &self.root,
                                self.shell,
                                self.fs,
                                &call.name,
                                &call.arguments,
                                tool_timeout,
                                is_converse,
                                redactor,
                            )
                        };

                        if !tool_closed
                            && !matches!(
                                call.name.as_str(),
                                "read" | "grep" | "glob" | "report_issue"
                            )
                        {
                            fp_dirty = true;
                        }

                        let summary = outcome
                            .content
                            .lines()
                            .next()
                            .unwrap_or("")
                            .chars()
                            .take(90)
                            .collect::<String>();
                        self.emit(Event::Tool {
                            name: &call.name,
                            input,
                            summary,
                            is_error: outcome.is_error,
                        });

                        if self.research && !tool_closed {
                            seen_names.extend(
                                research_check::identifiers(&outcome.content).map(str::to_owned),
                            );
                        }
                        if !outcome.is_error && matches!(call.name.as_str(), "edit" | "write") {
                            progressed = true;
                            turn_mutated_workspace = true;
                            call_counts.clear();
                            repeats = 0;
                            read_warn_sent = false;
                        } else if !tool_closed
                            && matches!(call.name.as_str(), "read" | "grep" | "glob")
                        {
                            let key = format!("{}:{}", call.name, call.arguments);
                            let n = call_counts.entry(key).or_insert(0);
                            *n += 1;
                            let n = *n;
                            if n >= 2 {
                                repeats += 1;
                                report.peak_read_repeats = report.peak_read_repeats.max(repeats);
                            }
                            if n >= 3 {
                                let tail = if self.research {
                                    "write what you need into report.md"
                                } else {
                                    "and make your change"
                                };
                                outcome.content.push_str(&format!(
                                    "\n\n[blyte] You have made this exact call {n} times since the workspace last changed; earlier results were dropped from your context to save space. Do not read it again: note what you need from it in your reply, read only the lines you need, {tail}."
                                ));
                            }
                            if self.research && !read_warn_sent && repeats >= READ_LOOP_WARN {
                                read_warn_sent = true;
                                outcome.content.push_str(&format!(
                                    "\n\n[blyte] You have re-read {READ_LOOP_WARN} files or searches since the workspace last changed; earlier results were dropped to save space. Write what you need into report.md now; reading stops at {READ_LOOP_LIMIT}."
                                ));
                            }
                        }
                        turn_calls.push(ToolCallSignature::new(
                            &call.name,
                            &call.arguments,
                            &outcome.content,
                            outcome.is_error,
                            &outcome.images,
                        ));
                        history.push(Message::ToolResult {
                            id: call.id.clone(),
                            name: call.name.clone(),
                            content: outcome.content,
                            is_error: outcome.is_error,
                            images: outcome.images,
                        });
                        if repeats >= READ_LOOP_LIMIT && read_loop_turn.is_none() {
                            report.read_loop = true;
                            if !self.research {
                                push_aborted_tool_results(
                                    history,
                                    redactor,
                                    &resp.tool_calls[range.start + offset + 1..],
                                    "budget exhausted: repeated read loop detected",
                                );
                                report.turn_usage.last_mut().unwrap().tools_ms =
                                    now().saturating_duration_since(tools_start).as_millis() as u64;
                                return (Outcome::BudgetExhausted, report);
                            }
                            read_loop_turn = Some(turn);
                        }
                    }
                }
                if !interrupted_during_tools
                    && !is_cancelled(cancel)
                    && read_loop_turn == Some(turn)
                {
                    history.push(Message::User(
                        "[blyte] Stop reading; write report.md now from what you have found, mark what you could not confirm as open questions, then stop calling tools.".to_string(),
                    ));
                }
                report.turn_usage.last_mut().unwrap().tools_ms =
                    now().saturating_duration_since(tools_start).as_millis() as u64;
                if interrupted_during_tools || is_cancelled(cancel) {
                    return (Outcome::Finished, report);
                }
                if turn_mutated_workspace {
                    cycle_detector.reset();
                } else if !turn_calls.is_empty() {
                    let action = cycle_detector.record_turn(turn_calls);
                    if !matches!(action, CycleAction::None) {
                        let mut fp_changed = false;
                        if !self.research && fp_dirty {
                            let current_fp = self.fingerprint();
                            fp_dirty = false;
                            if current_fp != start_fp {
                                progressed = true;
                            }
                            if current_fp != change_fp {
                                if change_fp.is_some() {
                                    fp_changed = true;
                                }
                                call_counts.clear();
                                repeats = 0;
                                read_warn_sent = false;
                                change_fp = current_fp;
                            }
                        }
                        if fp_changed {
                            cycle_detector.reset();
                        } else {
                            match action {
                                CycleAction::None => {}
                                CycleAction::Warn(cycle) => {
                                    history.push(Message::User(format_cycle_warning(&cycle)));
                                }
                                CycleAction::Stop(cycle) => {
                                    let msg = format_cycle_stop_message(&cycle);
                                    report.stalled = true;
                                    report.final_message = Some(msg.clone());
                                    return (Outcome::Error(msg), report);
                                }
                            }
                        }
                    }
                }
                continue;
            }

            // --- the model stopped calling tools: the runtime decides -----------------------
            last_turn_called_tools = false;
            if report.gate_attempts > 0
                && CLAIM_PHRASES
                    .iter()
                    .any(|&p| resp.text.to_lowercase().contains(p))
            {
                let curr_fp = if fp_dirty {
                    let fp = self.fingerprint();
                    fp_dirty = false;
                    if fp != change_fp {
                        if change_fp.is_some() {
                            cycle_detector.reset();
                        }
                        call_counts.clear();
                        repeats = 0;
                        read_warn_sent = false;
                        change_fp = fp.clone();
                    }
                    fp
                } else {
                    change_fp.clone()
                };
                if let (Some(last_fp), Some(curr_fp), Some(base_commit)) =
                    (&last_fingerprint, curr_fp, &baseline)
                {
                    if *last_fp == curr_fp
                        && self.check_blocked_at_base(base_commit, &last_failed, redactor)
                    {
                        let steps = last_failed.join("; ");
                        let text: String = resp.text.chars().take(300).collect();
                        return (
                            Outcome::Blocked(format!(
                                "the check fails at the base commit too ({steps}); the model said: {text}"
                            )),
                            report,
                        );
                    }
                }
            }

            if state.brief.verification_cmd.trim().is_empty() {
                if state.brief.instructions.is_some() {
                    return (Outcome::Finished, report);
                }
                self.finalize_polled_base_check(&mut report);
                return (Outcome::Verified, report);
            }

            progressed = true;
            report.gate_attempts += 1;
            report.gate_turns.push(turn);
            self.emit(Event::GateStart {
                attempt: report.gate_attempts,
            });
            let gate_start = now();
            let (mut passed, mut output, wait_ms, failing) =
                self.run_gate(state, &last_failed, &mut deadline, now, redactor);
            last_failed = failing;
            if passed && self.research {
                let mut problems = self.check_report_quotes(seen_names);
                if !problems.is_empty() {
                    passed = false;
                    output = format!("exit 1\n{}", research_check::render(&problems));
                }
                problems.truncate(research_check::MAX_PROBLEMS);
                report.quote_problems = Some(problems);
                if passed {
                    if let Some(cc) = self.run_claim_check(redactor, claim_deadline, now) {
                        report.usage.input += cc.usage.input;
                        report.usage.cached += cc.usage.cached;
                        report.usage.output += cc.usage.output;
                        report.usage.thinking += cc.usage.thinking;
                        report.claim_check_skipped = cc.skipped.clone();
                        if !cc.contradicted.is_empty() && !claim_round_done {
                            claim_round_done = true;
                            passed = false;
                            let mut lines: Vec<String> = cc
                                .contradicted
                                .iter()
                                .map(|f| {
                                    let text: String = f.text.chars().take(200).collect();
                                    format!("report.md:{}: {text}\n  checker: {}", f.line, f.reason)
                                })
                                .collect();
                            lines.push(
                                "These claims do not match the lines they cite. Fix each claim, cite the lines that support it, or remove it."
                                    .to_string(),
                            );
                            output = format!("exit 1\n{}", lines.join("\n"));
                        }
                        if cc.calls > 0 || cc.skipped.is_none() {
                            report.claim_check = Some(cc);
                        }
                    }
                }
            }
            report
                .gate_ms
                .push(now().saturating_duration_since(gate_start).as_millis() as u64);
            report.gate_wait_ms.push(wait_ms);
            self.emit(Event::Gate {
                attempt: report.gate_attempts,
                passed,
                output: output.lines().next().unwrap_or(""),
            });
            if passed {
                self.finalize_polled_base_check(&mut report);
                return (Outcome::Verified, report);
            }
            report.gate_failures.push(cut_gate_output(&output));
            if deadline.is_some_and(|d| now() >= d) {
                return (Outcome::BudgetExhausted, report);
            }

            last_fingerprint = if self.research {
                None
            } else {
                let fp = self.fingerprint();
                fp_dirty = false;
                if fp != change_fp {
                    if change_fp.is_some() {
                        cycle_detector.reset();
                    }
                    call_counts.clear();
                    repeats = 0;
                    read_warn_sent = false;
                    change_fp = fp.clone();
                }
                fp
            };
            if last_fingerprint != start_fp {
                progressed = true;
            }
            cycle_detector.reset();

            if self.rollback {
                if let Some(base) = &baseline {
                    if let Err(msg) = self.reset_to(base) {
                        return (Outcome::Error(msg), report);
                    }
                    fp_dirty = true;
                    state.runtime.rollbacks += 1;
                    let short_sha = &base[..base.len().min(8)];
                    self.emit(Event::RolledBack { to: short_sha });
                }
            }
            if report.gate_attempts >= self.budget.max_gate_attempts {
                return (Outcome::GateFailed, report);
            }

            // Fed back as an observation, not a request to try harder. The worker is told what
            // the command said and, if the tree was reset, that its edits are gone -- silently
            // resetting would leave it editing against a file it no longer has.
            let reset_note = if self.rollback && baseline.is_some() {
                "\n\nYour changes have been reverted to the last verified state. Start from \
                 the current files, not from what you remember writing."
            } else {
                ""
            };
            let advice = if self.research {
                "Fix report.md as listed above, then reply with one line."
            } else {
                "If the failure is caused by your change, fix your change, not the machine. \
                 If it is not caused by your change (disk space, network, a missing service), \
                 say so and stop."
            };
            push_redacted(
                history,
                redactor,
                Message::User(format!(
                    "Verification did not pass.\n\n{output}\n\n{advice}{reset_note}"
                )),
            );
        }
        (Outcome::BudgetExhausted, report)
    }

    fn finalize_polled_base_check(&self, report: &mut RunReport) {
        let BaseCheck::Polled(handle) = self.base_check else {
            return;
        };
        if report.base_check_passed == Some(true) {
            if report.base_check_seconds.is_none() {
                report.base_check_seconds = handle.elapsed_seconds();
            }
            return;
        }
        let final_state = match handle.poll() {
            BaseCheckState::Pending => handle.wait(),
            other => other,
        };
        report.base_check_seconds = handle.elapsed_seconds();
        match final_state {
            BaseCheckState::Passed => {
                report.base_check_passed = Some(true);
            }
            BaseCheckState::Failed { .. } => {
                report.base_check_passed = Some(false);
                let note = "the check failed on the untouched code but passes with this change";
                report.final_message = Some(match report.final_message.take() {
                    Some(existing) if !existing.is_empty() => format!("{existing}\n\n{note}"),
                    _ => note.to_string(),
                });
            }
            BaseCheckState::Pending => {}
        }
    }
}

/// A single failing gate step and its bounded output.
const SANDBOX_DENIAL_HINT: &str = "hint: \"Operation not permitted\" usually means blyte's sandbox denied a path outside the worktree (for example a .env in the main checkout). Make the check independent of files outside the worktree.";

/// Returns a sandbox hint when `output` mentions `operation not permitted` in any letter case.
pub fn sandbox_denial_hint(output: &str) -> Option<&'static str> {
    if output
        .to_ascii_lowercase()
        .contains("operation not permitted")
    {
        Some(SANDBOX_DENIAL_HINT)
    } else {
        None
    }
}

fn append_hint_line(output: &mut String, hint: &str) {
    if output.trim_end_matches(['\r', '\n']).ends_with(hint) {
        return;
    }
    if !output.ends_with('\n') {
        output.push('\n');
    }
    output.push_str(hint);
}

fn attach_sandbox_denial_hint(result: &mut GateRunResult) {
    if result.passed {
        return;
    }
    let hint = sandbox_denial_hint(&result.output).or_else(|| {
        result
            .failures
            .iter()
            .find_map(|f| sandbox_denial_hint(&f.output))
    });
    let Some(hint) = hint else {
        return;
    };
    append_hint_line(&mut result.output, hint);
    if let Some(last) = result.failures.last_mut() {
        append_hint_line(&mut last.output, hint);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateStepFailure {
    pub step: String,
    pub output: String,
}

/// Result of running a verification gate across all of its steps.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateRunResult {
    pub passed: bool,
    pub output: String,
    pub wait_ms: u64,
    pub failures: Vec<GateStepFailure>,
}

#[derive(Debug)]
struct LastSentMeta {
    msg_count: usize,
    folds: Vec<(usize, usize)>,
    first_hash: Option<u64>,
    last_hash: Option<u64>,
}

fn hash_message(msg: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match msg {
        Message::User(s) => {
            0u8.hash(&mut h);
            s.hash(&mut h);
        }
        Message::UserParts(parts) => {
            1u8.hash(&mut h);
            parts.len().hash(&mut h);
            for p in parts {
                match p {
                    blyte_provider::UserPart::Text(t) => {
                        0u8.hash(&mut h);
                        t.hash(&mut h);
                    }
                    blyte_provider::UserPart::Image { mime_type, data } => {
                        1u8.hash(&mut h);
                        mime_type.hash(&mut h);
                        data.hash(&mut h);
                    }
                }
            }
        }
        Message::Assistant(s) => {
            2u8.hash(&mut h);
            s.hash(&mut h);
        }
        Message::ToolCall {
            id,
            name,
            arguments,
            signature,
        } => {
            3u8.hash(&mut h);
            id.hash(&mut h);
            name.hash(&mut h);
            arguments.to_string().hash(&mut h);
            signature.hash(&mut h);
        }
        Message::ToolResult {
            id,
            name,
            content,
            is_error,
            images,
        } => {
            4u8.hash(&mut h);
            id.hash(&mut h);
            name.hash(&mut h);
            content.hash(&mut h);
            is_error.hash(&mut h);
            images.len().hash(&mut h);
            for img in images {
                img.mime_type.hash(&mut h);
                img.data.hash(&mut h);
            }
        }
    }
    h.finish()
}

fn hash_json_value<H: std::hash::Hasher>(val: &serde_json::Value, h: &mut H) {
    use std::hash::Hash;
    match val {
        serde_json::Value::Null => 0u8.hash(h),
        serde_json::Value::Bool(b) => {
            1u8.hash(h);
            b.hash(h);
        }
        serde_json::Value::Number(n) => {
            2u8.hash(h);
            if let Some(i) = n.as_i64() {
                0u8.hash(h);
                i.hash(h);
            } else if let Some(u) = n.as_u64() {
                1u8.hash(h);
                u.hash(h);
            } else if let Some(f) = n.as_f64() {
                2u8.hash(h);
                f.to_bits().hash(h);
            }
        }
        serde_json::Value::String(s) => {
            3u8.hash(h);
            s.hash(h);
        }
        serde_json::Value::Array(items) => {
            4u8.hash(h);
            items.len().hash(h);
            for item in items {
                hash_json_value(item, h);
            }
        }
        serde_json::Value::Object(map) => {
            5u8.hash(h);
            map.len().hash(h);
            for (k, v) in map {
                k.hash(h);
                hash_json_value(v, h);
            }
        }
    }
}

fn hash_message_for_redaction(m: &Message) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match m {
        Message::User(s) => {
            0u8.hash(&mut h);
            s.hash(&mut h);
        }
        Message::UserParts(parts) => {
            1u8.hash(&mut h);
            parts.len().hash(&mut h);
            for p in parts {
                match p {
                    blyte_provider::UserPart::Text(t) => {
                        0u8.hash(&mut h);
                        t.hash(&mut h);
                    }
                    blyte_provider::UserPart::Image { mime_type, data } => {
                        1u8.hash(&mut h);
                        mime_type.hash(&mut h);
                        data.len().hash(&mut h);
                    }
                }
            }
        }
        Message::Assistant(s) => {
            2u8.hash(&mut h);
            s.hash(&mut h);
        }
        Message::ToolCall {
            id,
            name,
            arguments,
            signature,
        } => {
            3u8.hash(&mut h);
            id.hash(&mut h);
            name.hash(&mut h);
            hash_json_value(arguments, &mut h);
            signature.hash(&mut h);
        }
        Message::ToolResult {
            id,
            name,
            content,
            is_error,
            images,
        } => {
            4u8.hash(&mut h);
            id.hash(&mut h);
            name.hash(&mut h);
            content.hash(&mut h);
            is_error.hash(&mut h);
            images.len().hash(&mut h);
            for img in images {
                img.mime_type.hash(&mut h);
                img.data.len().hash(&mut h);
            }
        }
    }
    h.finish()
}

fn push_redacted(history: &mut Vec<Message>, redactor: &crate::redact::Redactor, mut msg: Message) {
    redactor.redact_message_in_place(&mut msg);
    history.push(msg);
}

fn push_aborted_tool_results(
    history: &mut Vec<Message>,
    redactor: &crate::redact::Redactor,
    remaining_calls: &[blyte_provider::ToolCall],
    reason: &str,
) {
    for call in remaining_calls {
        push_redacted(
            history,
            redactor,
            Message::ToolResult {
                id: call.id.clone(),
                name: call.name.clone(),
                content: reason.to_string(),
                is_error: true,
                images: Vec::new(),
            },
        );
    }
}

fn format_budget_duration(duration: Duration) -> String {
    let total_secs = duration.as_secs();
    let hours = total_secs / 3600;
    let mins = (total_secs % 3600) / 60;
    let secs = total_secs % 60;
    if hours > 0 {
        if mins == 0 && secs == 0 {
            format!("{hours}h")
        } else if secs == 0 {
            format!("{hours}h{mins:02}m")
        } else {
            format!("{hours}h{mins:02}m{secs:02}s")
        }
    } else if mins > 0 {
        if secs == 0 {
            format!("{mins}m")
        } else {
            format!("{mins}m{secs:02}s")
        }
    } else {
        format!("{secs}s")
    }
}

fn format_budget_signal(
    max_duration: Option<Duration>,
    deadline: Option<std::time::Instant>,
    now: std::time::Instant,
    cost_budget: Option<(f64, f64)>,
    turn: u32,
    max_turns: Option<u32>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let (Some(limit), Some(deadline)) = (max_duration, deadline) {
        let remaining = deadline.saturating_duration_since(now);
        let elapsed = limit.saturating_sub(remaining);
        parts.push(format!(
            "{} / {}",
            format_budget_duration(elapsed),
            format_budget_duration(limit)
        ));
    }
    if let Some((spent_usd, cap)) = cost_budget {
        parts.push(format!("${spent_usd:.2} / ${cap:.2}"));
    }
    if let Some(limit) = max_turns {
        parts.push(format!("turn {turn} / {limit}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("[budget: {}]", parts.join(" · ")))
    }
}

fn attach_budget_signal(history: &mut Vec<Message>, signal: &str) {
    match history.last_mut() {
        Some(Message::User(text)) => {
            if !text.is_empty() {
                text.push('\n');
            }
            text.push_str(signal);
        }
        Some(Message::UserParts(parts)) => {
            if let Some(UserPart::Text(text)) = parts.last_mut() {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(signal);
            } else {
                parts.push(UserPart::Text(signal.to_string()));
            }
        }
        Some(Message::ToolResult { content, .. }) => {
            if !content.is_empty() {
                content.push('\n');
            }
            content.push_str(signal);
        }
        _ => {
            history.push(Message::User(signal.to_string()));
        }
    }
}

fn format_tool_input(call: &blyte_provider::ToolCall) -> String {
    if call.name == "read" {
        extract_action_target(&call.name, &call.arguments)
            .chars()
            .take(100)
            .collect()
    } else {
        let clean = |s: &str| s.trim_end().replace('\n', " ↵ ");
        let text = if call.name == "blyte" {
            format_blyte_tool_input(&call.arguments)
                .map(|s| clean(&s))
                .unwrap_or_else(|| clean(&call.arguments.to_string()))
        } else {
            call.arguments
                .get("command")
                .or_else(|| call.arguments.get("pattern"))
                .or_else(|| call.arguments.get("path"))
                .and_then(|v| v.as_str())
                .map(clean)
                .unwrap_or_else(|| clean(&call.arguments.to_string()))
        };
        if text.chars().count() > 2000 {
            let mut cut: String = text.chars().take(2000).collect();
            cut.push('…');
            cut
        } else {
            text
        }
    }
}

fn partition_tool_runs(
    calls: &[blyte_provider::ToolCall],
    allow_mcp: bool,
) -> Vec<(std::ops::Range<usize>, bool)> {
    let mut runs = Vec::new();
    let mut i = 0;
    while i < calls.len() {
        if tools::is_parallel_safe_tool(&calls[i].name, allow_mcp) {
            let start = i;
            while i < calls.len() && tools::is_parallel_safe_tool(&calls[i].name, allow_mcp) {
                i += 1;
            }
            runs.push((start..i, true));
        } else {
            runs.push((i..i + 1, false));
            i += 1;
        }
    }
    runs
}

fn run_gate_step_raw(
    shell: &dyn Shell,
    cmd: &str,
    dir: &Path,
    deadline: Option<std::time::Instant>,
    now: &(dyn Fn() -> std::time::Instant + Sync),
) -> (bool, String) {
    let timeout = match deadline {
        Some(d) => {
            let left = d.saturating_duration_since(now());
            if left.is_zero() {
                return (false, "exit 124\ngate ran out of time".into());
            }
            Duration::from_secs(1800).min(left)
        }
        None => Duration::from_secs(1800),
    };
    let wrapped = format!("(export {}=1\n{cmd}\n)", gate_slots::IN_GATE_ENV);
    match shell.exec(&wrapped, dir, timeout) {
        Ok(o) => {
            let merged = o.merged();
            let raw = merged.trim_end();
            let body = tools::bound_output(raw);
            let dropped: Vec<&str> = if o.exit_code != 0 {
                let kept: std::collections::HashSet<&str> = body.lines().map(str::trim).collect();
                summary_lines(raw)
                    .into_iter()
                    .filter(|l| !kept.contains(l))
                    .collect()
            } else {
                Vec::new()
            };
            let content = if dropped.is_empty() {
                body
            } else {
                let block = format!("Failing, in lines blyte left out:\n{}", dropped.join("\n"));
                if body.is_empty() {
                    block
                } else {
                    format!("{block}\n\n{body}")
                }
            };
            if o.exit_code != 0 && deadline.is_some_and(|d| now() >= d) {
                let text = if content.is_empty() {
                    format!("exit {}\ngate ran out of time", o.exit_code)
                } else {
                    format!("exit {}\ngate ran out of time\n{content}", o.exit_code)
                };
                (false, text)
            } else {
                (o.exit_code == 0, format!("exit {}\n{content}", o.exit_code))
            }
        }
        Err(e) => {
            let text = if deadline.is_some_and(|d| now() >= d) {
                format!("gate ran out of time: {e}")
            } else {
                format!("verification command could not run: {e}")
            };
            (false, text)
        }
    }
}

/// Run one gate step in `dir` through `shell`, redacting output with `redactor`.
pub fn run_gate_step_with_redactor(
    shell: &dyn Shell,
    cmd: &str,
    dir: &Path,
    deadline: Option<std::time::Instant>,
    now: &(dyn Fn() -> std::time::Instant + Sync),
    redactor: &crate::redact::Redactor,
) -> (bool, String) {
    let (passed, output) = run_gate_step_raw(shell, cmd, dir, deadline, now);
    (passed, redactor.apply(&output))
}

/// Run one gate step in `dir` through `shell`, returning `(passed, bounded_output)`.
pub fn run_gate_step(
    shell: &dyn Shell,
    cmd: &str,
    dir: &Path,
    deadline: Option<std::time::Instant>,
    now: &(dyn Fn() -> std::time::Instant + Sync),
) -> (bool, String) {
    let (passed, output) = run_gate_step_raw(shell, cmd, dir, deadline, now);
    match crate::redact::Redactor::for_root(dir) {
        Ok(redactor) => (passed, redactor.apply(&output)),
        Err(e) => (false, e),
    }
}

/// Run a multi-line verification gate in `dir` through `shell`, acquiring a gate slot if enabled.
pub fn run_gate_steps(
    shell: &dyn Shell,
    gate: &str,
    dir: &Path,
    last_failed: &[String],
    deadline: &mut Option<std::time::Instant>,
    on_slot_wait: impl FnOnce(u64),
    now: &(dyn Fn() -> std::time::Instant + Sync),
) -> GateRunResult {
    run_gate_steps_cancellable(
        shell,
        gate,
        dir,
        last_failed,
        deadline,
        on_slot_wait,
        now,
        None,
    )
}

/// Run a multi-line verification gate in `dir` through `shell` reusing `redactor`.
#[allow(clippy::too_many_arguments)]
pub fn run_gate_steps_with_redactor(
    shell: &dyn Shell,
    gate: &str,
    dir: &Path,
    last_failed: &[String],
    deadline: &mut Option<std::time::Instant>,
    on_slot_wait: impl FnOnce(u64),
    now: &(dyn Fn() -> std::time::Instant + Sync),
    redactor: &crate::redact::Redactor,
) -> GateRunResult {
    run_gate_steps_cancellable_with_redactor(
        shell,
        gate,
        dir,
        last_failed,
        deadline,
        on_slot_wait,
        now,
        None,
        redactor,
    )
}

/// Run a multi-line verification gate in `dir` through `shell`, stopping early if `cancel` is triggered.
#[allow(clippy::too_many_arguments)]
pub fn run_gate_steps_cancellable(
    shell: &dyn Shell,
    gate: &str,
    dir: &Path,
    last_failed: &[String],
    deadline: &mut Option<std::time::Instant>,
    on_slot_wait: impl FnOnce(u64),
    now: &(dyn Fn() -> std::time::Instant + Sync),
    cancel: Option<&crate::shell::CancelHandle>,
) -> GateRunResult {
    let redactor = match crate::redact::Redactor::for_root(dir) {
        Ok(r) => r,
        Err(e) => {
            return GateRunResult {
                passed: false,
                output: e,
                wait_ms: 0,
                failures: Vec::new(),
            };
        }
    };
    run_gate_steps_cancellable_with_redactor(
        shell,
        gate,
        dir,
        last_failed,
        deadline,
        on_slot_wait,
        now,
        cancel,
        &redactor,
    )
}

/// Run a multi-line verification gate in `dir` through `shell` reusing `redactor` and stopping early if `cancel` is triggered.
#[allow(clippy::too_many_arguments)]
pub fn run_gate_steps_cancellable_with_redactor(
    shell: &dyn Shell,
    gate: &str,
    dir: &Path,
    last_failed: &[String],
    deadline: &mut Option<std::time::Instant>,
    on_slot_wait: impl FnOnce(u64),
    now: &(dyn Fn() -> std::time::Instant + Sync),
    cancel: Option<&crate::shell::CancelHandle>,
    redactor: &crate::redact::Redactor,
) -> GateRunResult {
    let (_guard, wait_ms) = if gate_slots::enabled() && !gate_slots::nested() {
        let max_slots = gate_slots::slots();
        let slot_dir = gate_slots::slot_dir();
        match gate_slots::acquire_cancellable(
            max_slots,
            &slot_dir,
            Duration::from_millis(500),
            cancel.map(crate::shell::CancelHandle::flag),
        ) {
            Ok(Some((guard, waited))) => {
                let wait_ms = waited.as_millis() as u64;
                if let Some(d) = deadline.as_mut() {
                    *d += waited;
                }
                if wait_ms > 0 {
                    eprintln!(
                        "gate: waited {}s for a gate slot ({max_slots} in use)",
                        waited.as_secs()
                    );
                    on_slot_wait(wait_ms);
                }
                (Some(guard), wait_ms)
            }
            Ok(None) => {
                return GateRunResult {
                    passed: false,
                    output: "cancelled".into(),
                    wait_ms: 0,
                    failures: Vec::new(),
                };
            }
            Err(e) => {
                eprintln!("gate: slot acquisition failed: {e}");
                (None, 0)
            }
        }
    } else {
        (None, 0)
    };

    if cancel.is_some_and(crate::shell::CancelHandle::is_cancelled) {
        return GateRunResult {
            passed: false,
            output: "cancelled".into(),
            wait_ms,
            failures: Vec::new(),
        };
    }

    let steps = gate_steps(gate);
    if steps.len() <= 1 {
        let step_cmd = steps.first().copied().unwrap_or(gate);
        let (passed, output) =
            run_gate_step_with_redactor(shell, step_cmd, dir, *deadline, now, redactor);
        let failures = if passed {
            Vec::new()
        } else {
            vec![GateStepFailure {
                step: step_cmd.to_string(),
                output: output.clone(),
            }]
        };
        let mut result = GateRunResult {
            passed,
            output,
            wait_ms,
            failures,
        };
        attach_sandbox_denial_hint(&mut result);
        return result;
    }
    let (first_group, second_group) = {
        let (f, s) = retry_order(&steps, last_failed);
        if f.is_empty() {
            (steps.clone(), Vec::new())
        } else {
            (f, s)
        }
    };
    let mut formatted_failures = Vec::new();
    let mut failures = Vec::new();
    for &step in &first_group {
        if cancel.is_some_and(crate::shell::CancelHandle::is_cancelled) {
            break;
        }
        let (passed, output) =
            run_gate_step_with_redactor(shell, step, dir, *deadline, now, redactor);
        if !passed {
            formatted_failures.push(format!("$ {step}\n{output}"));
            failures.push(GateStepFailure {
                step: step.to_string(),
                output,
            });
            if deadline.is_some_and(|d| now() >= d)
                || cancel.is_some_and(crate::shell::CancelHandle::is_cancelled)
            {
                break;
            }
        }
    }
    if !failures.is_empty() {
        let body = tools::bound_output(&formatted_failures.join("\n\n"));
        let failed_names: Vec<&str> = failures.iter().map(|f| f.step.as_str()).collect();
        let not_rerun = if !second_group.is_empty() {
            format!(
                "\nNot re-run this attempt: {} step(s) that passed last time ({}).",
                second_group.len(),
                second_group.join(", ")
            )
        } else {
            String::new()
        };
        let mut result = GateRunResult {
            passed: false,
            output: format!(
                "{} of {} steps failed: {}{not_rerun}\n\n{body}",
                failures.len(),
                steps.len(),
                failed_names.join(", ")
            ),
            wait_ms,
            failures,
        };
        attach_sandbox_denial_hint(&mut result);
        return result;
    }
    for &step in &second_group {
        if cancel.is_some_and(crate::shell::CancelHandle::is_cancelled) {
            break;
        }
        let (passed, output) =
            run_gate_step_with_redactor(shell, step, dir, *deadline, now, redactor);
        if !passed {
            formatted_failures.push(format!("$ {step}\n{output}"));
            failures.push(GateStepFailure {
                step: step.to_string(),
                output,
            });
            if deadline.is_some_and(|d| now() >= d)
                || cancel.is_some_and(crate::shell::CancelHandle::is_cancelled)
            {
                break;
            }
        }
    }
    if failures.is_empty() {
        return GateRunResult {
            passed: true,
            output: "exit 0".into(),
            wait_ms,
            failures: Vec::new(),
        };
    }
    let body = tools::bound_output(&formatted_failures.join("\n\n"));
    let failed_names: Vec<&str> = failures.iter().map(|f| f.step.as_str()).collect();
    let mut result = GateRunResult {
        passed: false,
        output: format!(
            "{} of {} steps failed: {}\n\n{body}",
            failures.len(),
            steps.len(),
            failed_names.join(", ")
        ),
        wait_ms,
        failures,
    };
    attach_sandbox_denial_hint(&mut result);
    result
}

/// The steps of a gate: its non-blank lines, trimmed.
pub fn gate_steps(gate: &str) -> Vec<&str> {
    gate.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect()
}

/// Splits `steps` into (the steps whose text is in `last_failed`, in gate order; the
/// others, in gate order). With an empty `last_failed`, returns (all steps, nothing).
pub fn retry_order<'a>(steps: &[&'a str], last_failed: &[String]) -> (Vec<&'a str>, Vec<&'a str>) {
    if last_failed.is_empty() {
        return (steps.to_vec(), Vec::new());
    }
    let mut failed = Vec::new();
    let mut others = Vec::new();
    for &step in steps {
        if last_failed.iter().any(|f| f == step) {
            failed.push(step);
        } else {
            others.push(step);
        }
    }
    (failed, others)
}

/// Summary lines from test runners (cargo, pytest, rustc).
fn is_summary_line(line: &str) -> bool {
    let t = line.trim();
    ((t.starts_with("FAILED ") || t.starts_with("ERROR "))
        && (t.contains("::") || t.contains(".py")))
        || (t.starts_with('=') && (t.contains(" failed") || t.contains(" error")))
        || (t.starts_with("test ") && t.ends_with("FAILED"))
        || t.starts_with("error[")
        || t.starts_with("error:")
        || t.starts_with("test result: FAILED")
}

/// Collects up to 40 unique summary lines in order of appearance.
fn summary_lines(output: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for line in output.lines() {
        let t = line.trim();
        if is_summary_line(t) && seen.insert(t) {
            lines.push(t);
            if lines.len() == 40 {
                break;
            }
        }
    }
    lines
}

/// Checks if a line matches blyte's own "N of M steps failed: …" header format.
fn is_blyte_header(line: &str) -> bool {
    let t = line.trim();
    let Some((n, rest)) = t.split_once(" of ") else {
        return false;
    };
    if !n.chars().all(|c| c.is_ascii_digit()) || n.is_empty() {
        return false;
    }
    let Some((m, _)) = rest.split_once(" steps failed:") else {
        return false;
    };
    m.chars().all(|c| c.is_ascii_digit()) && !m.is_empty()
}

/// Cuts gate output longer than 4,000 characters, keeping test runner summary lines,
/// the header, and the head and tail.
pub fn cut_gate_output(output: &str) -> String {
    const MAX_CHARS: usize = 4_000;

    let total_chars = output.chars().count();
    if total_chars <= MAX_CHARS {
        return output.to_string();
    }

    let sum_lines = summary_lines(output);
    let has_summary = !sum_lines.is_empty();

    let first_line = output.lines().next().unwrap_or("");
    let has_blyte_header = is_blyte_header(first_line);

    let (header, rem) = if has_summary && has_blyte_header {
        let rem = &output[first_line.len()..];
        let rem = rem.trim_start_matches(['\r', '\n']);
        (Some(first_line), rem)
    } else {
        (None, output)
    };

    let summary_block = if has_summary {
        let mut block = String::from("Failing, from the full output:\n");
        block.push_str(&sum_lines.join("\n"));
        Some(block)
    } else {
        None
    };

    let prefix_chars = header.map(|h| h.chars().count() + 1).unwrap_or(0)
        + summary_block
            .as_ref()
            .map(|s| s.chars().count() + 1)
            .unwrap_or(0);

    let available = MAX_CHARS.saturating_sub(prefix_chars);
    let head_budget = available / 4;
    let tail_budget = available - head_budget;

    let head = if head_budget == 0 || rem.is_empty() {
        ""
    } else {
        let head_cand_end = rem
            .char_indices()
            .nth(head_budget)
            .map(|(i, _)| i)
            .unwrap_or(rem.len());
        let head_cand = &rem[..head_cand_end];
        match head_cand.rfind('\n') {
            Some(idx) => &head_cand[..idx],
            None => head_cand,
        }
    };

    let tail = if tail_budget == 0 {
        ""
    } else {
        let tail_cand_start = output
            .char_indices()
            .nth(total_chars.saturating_sub(tail_budget))
            .map(|(i, _)| i)
            .unwrap_or(output.len());
        let tail_cand = &output[tail_cand_start..];
        match tail_cand.find('\n') {
            Some(idx) => &tail_cand[idx + 1..],
            None => tail_cand,
        }
    };

    let dropped = total_chars.saturating_sub(head.chars().count() + tail.chars().count());

    let mut pieces = Vec::new();
    if let Some(h) = header {
        pieces.push(h);
    }
    if let Some(sb) = &summary_block {
        pieces.push(sb.as_str());
    }
    if !head.is_empty() {
        pieces.push(head);
    }
    let marker = format!("… [{dropped} characters cut] …");
    pieces.push(&marker);
    if !tail.is_empty() {
        pieces.push(tail);
    }
    let mut joined = pieces.join("\n");
    if output
        .trim_end_matches(['\r', '\n'])
        .ends_with(SANDBOX_DENIAL_HINT)
    {
        append_hint_line(&mut joined, SANDBOX_DENIAL_HINT);
    }
    joined
}

fn format_blyte_arg(arg: &str) -> String {
    if arg.is_empty()
        || arg
            .chars()
            .any(|c| c.is_whitespace() || c == '"' || c == '\'')
    {
        serde_json::to_string(arg).unwrap_or_else(|_| format!("\"{arg}\""))
    } else {
        arg.to_string()
    }
}

pub fn format_blyte_tool_input(args: &serde_json::Value) -> Option<String> {
    let raw_args = args.get("args")?.as_array()?;
    let mut parts = Vec::with_capacity(raw_args.len() + 1);
    parts.push("blyte".to_string());
    for item in raw_args {
        parts.push(format_blyte_arg(item.as_str()?));
    }
    let mut cmd = parts.join(" ");
    if args.get("background").and_then(|v| v.as_bool()) == Some(true) {
        cmd.push_str(" (background)");
    }
    Some(cmd)
}

/// Extracts a concise, human-readable target descriptor from a tool call's arguments.
///
/// Deterministic and zero-latency: formats tool targets without LLM invocation to
/// bound the prompt footprint in episodic action ledgers.
///
/// # Arguments
/// * `tool` - The name of the tool invoked (e.g. "read", "bash", "write").
/// * `args` - The JSON arguments supplied to the tool.
///
/// # Returns
/// A compact string identifying the target file, command, or parameter.
pub fn extract_action_target(tool: &str, args: &serde_json::Value) -> String {
    // Discriminate on known tool types to extract their canonical target representations.
    match tool {
        "read" => {
            // Extract the target file path and optionally the requested line range.
            if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                let start = args.get("start_line").and_then(|v| {
                    v.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(|s| s.to_string()))
                });
                let end = args.get("end_line").and_then(|v| {
                    v.as_u64()
                        .map(|n| n.to_string())
                        .or_else(|| v.as_str().map(|s| s.to_string()))
                });
                // When line bounds are specified, annotate the path with 1-indexed line boundaries.
                match (start, end) {
                    (Some(s), Some(e)) => return format!("{path} (L{s}-L{e})"),
                    (Some(s), None) => return format!("{path} (L{s}+)"),
                    (None, Some(e)) => return format!("{path} (L1-L{e})"),
                    (None, None) => return path.to_string(),
                }
            }
        }
        "write" => {
            // Extract the destination path and include byte size for visibility into write volume.
            if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                if let Some(content) = args.get("content").and_then(|v| v.as_str()) {
                    return format!("{path} ({} bytes)", content.len());
                }
                return path.to_string();
            }
        }
        "edit" => {
            // Edit targets are identified primarily by the target file being modified.
            if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                return path.to_string();
            }
        }
        "bash" => {
            // Bash commands are bounded at 60 characters so long pipelines do not dominate context.
            // Newlines are sanitized to spaces to preserve single-line formatting in the action ledger.
            if let Some(cmd) = args.get("command").and_then(|v| v.as_str()) {
                let single_line = cmd.replace('\n', " ");
                if single_line.chars().count() > 60 {
                    let prefix: String = single_line.chars().take(57).collect();
                    return format!("{prefix}...");
                }
                return single_line;
            }
        }
        "glob" => {
            // Glob targets are represented by the file search pattern.
            if let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) {
                return pattern.to_string();
            }
        }
        "grep" => {
            // Grep targets represent the regex pattern and, when restricted, the target subtree.
            if let Some(pattern) = args.get("pattern").and_then(|v| v.as_str()) {
                if let Some(path) = args.get("path").and_then(|v| v.as_str()) {
                    if !path.is_empty() {
                        return format!("pattern '{pattern}' in {path}");
                    }
                }
                return format!("pattern '{pattern}'");
            }
        }
        "blyte" => {
            if let Some(cmd) = format_blyte_tool_input(args) {
                return cmd;
            }
        }
        _ => {}
    }

    // Fallback: extract the first string argument value found, or default to the tool name.
    if let Some(obj) = args.as_object() {
        for val in obj.values() {
            if let Some(s) = val.as_str() {
                return s.to_string();
            }
        }
    }
    tool.to_string()
}

/// Extracts a one-line deterministic outcome summary from a tool execution result.
///
/// # Arguments
/// * `tool` - The name of the tool executed.
/// * `content` - Raw string output produced by the tool.
/// * `is_error` - Whether the tool execution resulted in an error status.
///
/// # Returns
/// A single-line summary string describing the outcome.
pub fn extract_action_summary(tool: &str, content: &str, is_error: bool) -> String {
    // Produce deterministic, bounded status summaries per tool category.
    match tool {
        "read" => {
            if is_error {
                let first = content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("read failed");
                let clamped: String = first.chars().take(80).collect();
                format!("failed: {clamped}")
            } else {
                // Count lines returned to indicate the volume read without including full content.
                let count = content.lines().count();
                format!("{count} lines read")
            }
        }
        "write" => {
            if is_error {
                let first = content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("write failed");
                let clamped: String = first.chars().take(80).collect();
                format!("failed: {clamped}")
            } else {
                // Static confirmation of file write completion.
                "file written".to_string()
            }
        }
        "edit" => {
            // Distinguish successful replacements from rejection/failure reasons.
            if is_error {
                let first = content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("edit failed");
                let clamped: String = first.chars().take(80).collect();
                format!("failed: {clamped}")
            } else {
                "string replaced".to_string()
            }
        }
        "bash" => {
            // Non-zero bash exits extract the terminal failure line to preserve diagnostics.
            if !is_error {
                "exit 0".to_string()
            } else {
                let last_line = content
                    .lines()
                    .rev()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("command failed");
                let clamped: String = last_line.chars().take(80).collect();
                format!("failed: {clamped}")
            }
        }
        "glob" => {
            if is_error {
                let first = content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("glob failed");
                let clamped: String = first.chars().take(80).collect();
                format!("failed: {clamped}")
            } else {
                // Count matching file entries in the glob output.
                let count = content.lines().filter(|l| !l.trim().is_empty()).count();
                format!("{count} files matched")
            }
        }
        "grep" => {
            if is_error {
                let first = content
                    .lines()
                    .find(|l| !l.trim().is_empty())
                    .unwrap_or("grep failed");
                let clamped: String = first.chars().take(80).collect();
                format!("failed: {clamped}")
            } else {
                // Count matching occurrences found in content search.
                let count = content.lines().filter(|l| !l.trim().is_empty()).count();
                format!("{count} matches found")
            }
        }
        _ => {
            // Fallback for custom or unknown tools clamps the first line to 80 chars.
            let first = content.lines().next().unwrap_or("");
            first.chars().take(80).collect()
        }
    }
}

fn duration_ms_u64(duration: Duration, label: &str) -> Result<u64, String> {
    let millis = duration.as_millis();
    u64::try_from(millis).map_err(|_| format!("{label} duration {millis} ms exceeds u64::MAX"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn sig(tool: &str, args: serde_json::Value, output: &str, is_error: bool) -> ToolCallSignature {
        ToolCallSignature::new(tool, &args, output, is_error, &[])
    }

    #[test]
    fn duration_ms_u64_errors_when_millis_exceeds_u64_max() {
        assert_eq!(
            duration_ms_u64(Duration::from_millis(42), "total_ms"),
            Ok(42)
        );
        let huge = Duration::from_secs(u64::MAX);
        let err = duration_ms_u64(huge, "retry_wait_ms").unwrap_err();
        assert!(err.contains("retry_wait_ms"), "unexpected error: {err}");
        assert!(err.contains("u64::MAX"), "unexpected error: {err}");
    }

    #[test]
    fn cycle_detector_period_1_warns_at_3_and_stops_at_5() {
        let mut detector = ToolCycleDetector::new();
        let turn_a = || {
            vec![sig(
                "bash",
                json!({"command": "git status --short"}),
                "",
                false,
            )]
        };

        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert_eq!(
            detector.record_turn(turn_a()),
            CycleAction::Warn(DetectedCycle {
                period: 1,
                repeats: 3,
                tools_summary: "bash".to_string(),
            })
        );
        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert_eq!(
            detector.record_turn(turn_a()),
            CycleAction::Stop(DetectedCycle {
                period: 1,
                repeats: 5,
                tools_summary: "bash".to_string(),
            })
        );
    }

    #[test]
    fn cycle_detector_period_2_warns_once_at_3_cycles_and_stops_at_5_cycles() {
        let mut detector = ToolCycleDetector::new();
        let turn_status = || {
            vec![sig(
                "bash",
                json!({"command": "git status --short"}),
                " M src/run.rs\n",
                false,
            )]
        };
        let turn_log = || {
            vec![sig(
                "bash",
                json!({"command": "git log -n 1 --oneline"}),
                "abc1234 feat: latest\n",
                false,
            )]
        };

        for turn in 1..=10 {
            let calls = if turn % 2 == 1 {
                turn_status()
            } else {
                turn_log()
            };
            let action = detector.record_turn(calls);
            match turn {
                6 => assert_eq!(
                    action,
                    CycleAction::Warn(DetectedCycle {
                        period: 2,
                        repeats: 3,
                        tools_summary: "bash -> bash".to_string(),
                    })
                ),
                10 => assert_eq!(
                    action,
                    CycleAction::Stop(DetectedCycle {
                        period: 2,
                        repeats: 5,
                        tools_summary: "bash -> bash".to_string(),
                    })
                ),
                _ => assert_eq!(
                    action,
                    CycleAction::None,
                    "unexpected action on turn {turn}"
                ),
            }
        }
    }

    #[test]
    fn cycle_detector_period_3_warns_once_at_3_cycles_and_stops_at_5_cycles() {
        let mut detector = ToolCycleDetector::new();
        let turn_a = || vec![sig("bash", json!({"command": "cmd_a"}), "out_a", false)];
        let turn_b = || vec![sig("grep", json!({"pattern": "foo"}), "out_b", false)];
        let turn_c = || vec![sig("glob", json!({"pattern": "*.rs"}), "out_c", false)];

        for turn in 1..=15 {
            let calls = match (turn - 1) % 3 {
                0 => turn_a(),
                1 => turn_b(),
                _ => turn_c(),
            };
            let action = detector.record_turn(calls);
            match turn {
                9 => assert_eq!(
                    action,
                    CycleAction::Warn(DetectedCycle {
                        period: 3,
                        repeats: 3,
                        tools_summary: "bash -> grep -> glob".to_string(),
                    })
                ),
                15 => assert_eq!(
                    action,
                    CycleAction::Stop(DetectedCycle {
                        period: 3,
                        repeats: 5,
                        tools_summary: "bash -> grep -> glob".to_string(),
                    })
                ),
                _ => assert_eq!(
                    action,
                    CycleAction::None,
                    "unexpected action on turn {turn}"
                ),
            }
        }
    }

    #[test]
    fn cycle_detector_period_4_warns_once_at_3_cycles_and_stops_at_5_cycles() {
        let mut detector = ToolCycleDetector::new();
        for turn in 1..=20 {
            let idx = (turn - 1) % 4;
            let calls = vec![sig(
                "bash",
                json!({"command": format!("step_{idx}")}),
                &format!("output_{idx}"),
                false,
            )];
            let action = detector.record_turn(calls);
            match turn {
                12 => assert_eq!(
                    action,
                    CycleAction::Warn(DetectedCycle {
                        period: 4,
                        repeats: 3,
                        tools_summary: "bash -> bash -> bash -> bash".to_string(),
                    })
                ),
                20 => assert_eq!(
                    action,
                    CycleAction::Stop(DetectedCycle {
                        period: 4,
                        repeats: 5,
                        tools_summary: "bash -> bash -> bash -> bash".to_string(),
                    })
                ),
                _ => assert_eq!(
                    action,
                    CycleAction::None,
                    "unexpected action on turn {turn}"
                ),
            }
        }
    }

    #[test]
    fn cycle_detector_changing_output_or_error_flag_does_not_trip() {
        let mut detector = ToolCycleDetector::new();
        for i in 0..10 {
            let calls = vec![sig(
                "bash",
                json!({"command": "poll-job"}),
                &format!("progress {i}%"),
                false,
            )];
            assert_eq!(detector.record_turn(calls), CycleAction::None);
        }

        let mut err_detector = ToolCycleDetector::new();
        assert_eq!(
            err_detector.record_turn(vec![sig("bash", json!({"command": "check"}), "msg", false)]),
            CycleAction::None
        );
        assert_eq!(
            err_detector.record_turn(vec![sig("bash", json!({"command": "check"}), "msg", true)]),
            CycleAction::None
        );
        assert_eq!(
            err_detector.record_turn(vec![sig("bash", json!({"command": "check"}), "msg", false)]),
            CycleAction::None
        );
    }

    #[test]
    fn cycle_detector_reset_clears_cycle_count_and_warning_state() {
        let mut detector = ToolCycleDetector::new();
        let turn_a = || {
            vec![sig(
                "bash",
                json!({"command": "cargo test"}),
                "FAILED",
                true,
            )]
        };

        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert!(matches!(
            detector.record_turn(turn_a()),
            CycleAction::Warn(_)
        ));
        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);

        detector.reset();

        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert_eq!(detector.record_turn(turn_a()), CycleAction::None);
        assert!(matches!(
            detector.record_turn(turn_a()),
            CycleAction::Warn(_)
        ));
    }

    #[test]
    fn cycle_detector_canonicalizes_json_object_key_order() {
        let sig1 = sig(
            "read",
            json!({"path": "a.rs", "start_line": 1}),
            "ok",
            false,
        );
        let sig2 = sig(
            "read",
            json!({"start_line": 1, "path": "a.rs"}),
            "ok",
            false,
        );
        assert_eq!(sig1, sig2);
    }
}
