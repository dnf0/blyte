//! How the next prompt is assembled.
//!
//! [`Conversational`] is what mainstream harnesses do: append every turn and re-send the lot.
//!
//! [`Folded`] sends `[opening] [digest 1] … [digest k] [verbatim tail]`. Once the verbatim part
//! passes `budget_tokens`, its older half becomes one harness-written digest. Boundaries are
//! computed greedily from the start of history, so each depends only on the messages before it:
//! the next turn reproduces every earlier fold exactly, and between folds the output is pure
//! append. A cut never separates a tool call from its result.

use std::collections::VecDeque;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

use blyte_provider::{Message, UserPart};

use crate::state::State;

pub trait ContextStrategy: Send + Sync {
    /// Build the messages for the next call from the run so far.
    fn build(&self, state: &State, history: &[Message]) -> Vec<Message>;
    /// The folds this strategy makes over `history`, as `(a, b)` ranges of `history[1..]`.
    /// Strategies that never fold return none.
    fn folds(&self, _history: &[Message]) -> Vec<(usize, usize)> {
        Vec::new()
    }
    /// Build the messages and return the folds computed over `history` in a single pass.
    fn build_with_folds(
        &self,
        state: &State,
        history: &[Message],
    ) -> (Vec<Message>, Vec<(usize, usize)>) {
        (self.build(state, history), self.folds(history))
    }
    /// The fold budget in force after `history`, in approximate tokens, for strategies that fold.
    fn fold_budget(&self, _history: &[Message]) -> Option<usize> {
        None
    }
    /// Whether `build` derives its output solely from `history` without reading `state`.
    fn history_only(&self) -> bool {
        false
    }
}

/// Everything, every time. The baseline to beat.
#[derive(Debug, Default, Clone)]
pub struct Conversational;

impl ContextStrategy for Conversational {
    fn build(&self, _state: &State, history: &[Message]) -> Vec<Message> {
        history.to_vec()
    }

    fn history_only(&self) -> bool {
        true
    }
}

/// Default approximate token budget for the verbatim tail before folding.
pub const DEFAULT_FOLD_BUDGET: usize = 200_000;

/// Resolves the effective fold budget from an optional explicit override, a base default,
/// and an optional model context window in tokens.
///
/// Explicit overrides are returned verbatim. Otherwise `default_budget` is clamped to at most
/// three quarters of `context_window` so smaller-context models never exceed three quarters of
/// their context window before folding.
pub fn resolve_fold_budget(
    explicit: Option<usize>,
    default_budget: usize,
    context_window: Option<u64>,
) -> usize {
    if let Some(budget) = explicit {
        return budget;
    }
    match context_window.filter(|&w| w > 0) {
        Some(window) => {
            let three_quarters = (window / 4)
                .saturating_mul(3)
                .saturating_add((window % 4) * 3 / 4);
            let limit = usize::try_from(three_quarters).unwrap_or(usize::MAX);
            default_budget.min(limit)
        }
        None => default_budget,
    }
}

/// An append-only conversation, bounded by folding.
///
/// `Folded` sends `[opening] [digest 1] … [digest k] [verbatim tail]`. Once the verbatim part
/// passes `budget_tokens`, its older half becomes one harness-written digest. Boundaries are
/// computed greedily from the start of history, so each depends only on the messages before it:
/// the next turn reproduces every earlier fold exactly, and between folds the output is pure
/// append. A cut never separates a tool call from its result.
#[derive(Debug, Clone)]
pub struct Folded {
    /// Approximate token budget (characters / 4) for the verbatim tail.
    pub budget_tokens: usize,
}

impl Default for Folded {
    fn default() -> Self {
        Self {
            budget_tokens: DEFAULT_FOLD_BUDGET,
        }
    }
}

/// Fixed token estimate per image, used only for folding and sizing; billing uses the provider's
/// reported usage.
pub const IMAGE_TOKEN_ESTIMATE: usize = 1_000;

struct ByteCounter(usize);

impl Write for ByteCounter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn json_byte_len(v: &serde_json::Value) -> usize {
    let mut counter = ByteCounter(0);
    let _ = serde_json::to_writer(&mut counter, v);
    counter.0
}

/// Characters / 4: a budget, not a billing figure.
pub fn approx_tokens(m: &Message) -> usize {
    match m {
        Message::User(t) | Message::Assistant(t) => t.len() / 4,
        Message::UserParts(parts) => {
            let mut text_chars = 0usize;
            let mut images = 0usize;
            for part in parts {
                match part {
                    UserPart::Text(t) => text_chars += t.len(),
                    UserPart::Image { .. } => images += 1,
                }
            }
            text_chars / 4 + images * IMAGE_TOKEN_ESTIMATE
        }
        Message::ToolCall { arguments, .. } => json_byte_len(arguments) / 4,
        Message::ToolResult {
            content, images, ..
        } => content.len() / 4 + images.len() * IMAGE_TOKEN_ESTIMATE,
    }
}

const DIGEST_USER_MAX_CHARS: usize = 1_500;
const DIGEST_ASSISTANT_MAX_CHARS: usize = 400;

fn clip_multiline(text: &str, max: usize) -> String {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let mut kept = Vec::new();
    let mut prev_blank = false;
    for line in trimmed.lines() {
        let line = line.trim_end();
        if line.is_empty() {
            if !prev_blank {
                kept.push("");
                prev_blank = true;
            }
        } else {
            kept.push(line);
            prev_blank = false;
        }
    }
    let normalized = kept.join("\n");
    if normalized.chars().count() > max {
        format!("{}...", normalized.chars().take(max).collect::<String>())
    } else {
        normalized
    }
}

/// Harness-written summary of folded items, from the same summarisers as the action ledger.
/// Calls are paired with results by position within their turn block (calls, then results, in
/// call order). Not by id: Gemini issues no ids, the adapter numbers calls from `call_0` every
/// turn, so ids repeat across turns and an id match would pair a call with another turn's result.
pub fn digest(folded: &[Message], first: usize, last: usize) -> Message {
    let mut text = format!(
        "## Earlier turns, folded (messages {first}-{last}; summarised by the harness)\n\
                 The output of these tool calls is no longer in your context: read a file again \
                 before quoting or relying on its exact text.\n"
    );
    let mut i = 0;
    while i < folded.len() {
        match &folded[i] {
            Message::ToolCall { .. } => {
                let calls_end = (i..folded.len())
                    .find(|&j| !matches!(folded[j], Message::ToolCall { .. }))
                    .unwrap_or(folded.len());
                let results_end = (calls_end..folded.len())
                    .find(|&j| !matches!(folded[j], Message::ToolResult { .. }))
                    .unwrap_or(folded.len());
                for (k, call) in folded[i..calls_end].iter().enumerate() {
                    let Message::ToolCall {
                        name, arguments, ..
                    } = call
                    else {
                        continue;
                    };
                    let target = crate::run::extract_action_target(name, arguments);
                    let summary = match folded.get(calls_end + k) {
                        Some(Message::ToolResult {
                            content,
                            is_error,
                            images,
                            ..
                        }) if calls_end + k < results_end => {
                            let base = crate::run::extract_action_summary(name, content, *is_error);
                            if images.is_empty() {
                                base
                            } else if base.is_empty() {
                                format!("[{} image(s)]", images.len())
                            } else {
                                format!("{base} [{} image(s)]", images.len())
                            }
                        }
                        _ => "no result".to_string(),
                    };
                    text.push_str(&format!("- `{name}` `{target}` -> {summary}\n"));
                }
                i = results_end.max(i + 1);
            }
            Message::Assistant(t) => {
                text.push_str(&format!(
                    "- you said: {}\n",
                    clip_multiline(t, DIGEST_ASSISTANT_MAX_CHARS)
                ));
                i += 1;
            }
            Message::User(t) => {
                text.push_str(&format!(
                    "- harness: {}\n",
                    clip_multiline(t, DIGEST_USER_MAX_CHARS)
                ));
                i += 1;
            }
            Message::UserParts(parts) => {
                let mut pieces = Vec::new();
                let mut remaining = DIGEST_USER_MAX_CHARS;
                for part in parts {
                    match part {
                        UserPart::Text(t) => {
                            if remaining > 0 {
                                let c = clip_multiline(t, remaining);
                                if !c.is_empty() {
                                    remaining = remaining.saturating_sub(c.chars().count());
                                    pieces.push(c);
                                }
                            }
                        }
                        UserPart::Image { mime_type, .. } => {
                            pieces.push(format!("[image {mime_type}]"));
                        }
                    }
                }
                text.push_str(&format!("- harness: {}\n", pieces.join(" ")));
                i += 1;
            }
            Message::ToolResult { .. } => i += 1,
        }
    }
    Message::User(text)
}

struct FastHasher(u64);

impl FastHasher {
    const K: u64 = 0x517cc1b727220a95;

    fn new() -> Self {
        Self(0)
    }

    fn write_u64(&mut self, v: u64) {
        self.0 = (self.0.rotate_left(5) ^ v).wrapping_mul(Self::K);
    }

    fn write_bytes(&mut self, bytes: &[u8]) {
        self.write_u64(bytes.len() as u64);
        let (chunks, rem) = bytes.as_chunks::<8>();
        for &chunk in chunks {
            self.write_u64(u64::from_ne_bytes(chunk));
        }
        if !rem.is_empty() {
            let mut tail = [0u8; 8];
            tail[..rem.len()].copy_from_slice(rem);
            self.write_u64(u64::from_ne_bytes(tail));
        }
    }

    fn write_json(&mut self, v: &serde_json::Value) {
        match v {
            serde_json::Value::Null => self.write_u64(0),
            serde_json::Value::Bool(b) => {
                self.write_u64(1);
                self.write_u64(*b as u64);
            }
            serde_json::Value::Number(n) => {
                self.write_u64(2);
                if let Some(i) = n.as_i64() {
                    self.write_u64(i as u64);
                } else if let Some(u) = n.as_u64() {
                    self.write_u64(u);
                } else if let Some(f) = n.as_f64() {
                    self.write_u64(f.to_bits());
                }
            }
            serde_json::Value::String(s) => {
                self.write_u64(3);
                self.write_bytes(s.as_bytes());
            }
            serde_json::Value::Array(arr) => {
                self.write_u64(4);
                self.write_u64(arr.len() as u64);
                for item in arr {
                    self.write_json(item);
                }
            }
            serde_json::Value::Object(map) => {
                self.write_u64(5);
                self.write_u64(map.len() as u64);
                for (k, val) in map {
                    self.write_bytes(k.as_bytes());
                    self.write_json(val);
                }
            }
        }
    }

    fn finish(self) -> u64 {
        self.0
    }
}

fn hash_message(m: &Message) -> u64 {
    let mut h = FastHasher::new();
    match m {
        Message::User(t) => {
            h.write_u64(1);
            h.write_bytes(t.as_bytes());
        }
        Message::UserParts(parts) => {
            h.write_u64(2);
            h.write_u64(parts.len() as u64);
            for part in parts {
                match part {
                    UserPart::Text(t) => {
                        h.write_u64(1);
                        h.write_bytes(t.as_bytes());
                    }
                    UserPart::Image { mime_type, data } => {
                        h.write_u64(2);
                        h.write_bytes(mime_type.as_bytes());
                        h.write_u64(data.len() as u64);
                    }
                }
            }
        }
        Message::Assistant(t) => {
            h.write_u64(3);
            h.write_bytes(t.as_bytes());
        }
        Message::ToolCall {
            id,
            name,
            arguments,
            signature,
        } => {
            h.write_u64(4);
            h.write_bytes(id.as_bytes());
            h.write_bytes(name.as_bytes());
            h.write_json(arguments);
            if let Some(sig) = signature {
                h.write_u64(1);
                h.write_bytes(sig.as_bytes());
            } else {
                h.write_u64(0);
            }
        }
        Message::ToolResult {
            id,
            name,
            content,
            is_error,
            images,
        } => {
            h.write_u64(5);
            h.write_bytes(id.as_bytes());
            h.write_bytes(name.as_bytes());
            h.write_bytes(content.as_bytes());
            h.write_u64(*is_error as u64);
            h.write_u64(images.len() as u64);
            for img in images {
                h.write_bytes(img.mime_type.as_bytes());
                h.write_u64(img.data.len() as u64);
            }
        }
    }
    h.finish()
}

/// Where `Folded` put its boundaries over `history[1..]`: each fold `(a, b)` and the start of the
/// verbatim tail.
struct FoldPlan {
    folds: Vec<(usize, usize)>,
    seg_start: usize,
}

const FOLD_CACHE_CAPACITY: usize = 8;

struct CachedFoldEntry {
    budget: usize,
    msg_hashes: Vec<u64>,
    token_counts: Vec<usize>,
    folds: Vec<(usize, usize)>,
    fold_triggers: Vec<usize>,
    digests: Vec<Message>,
    seg_start: usize,
    seg_size: usize,
}

impl CachedFoldEntry {
    fn new(budget: usize) -> Self {
        Self {
            budget,
            msg_hashes: Vec::new(),
            token_counts: Vec::new(),
            folds: Vec::new(),
            fold_triggers: Vec::new(),
            digests: Vec::new(),
            seg_start: 0,
            seg_size: 0,
        }
    }

    fn rewind_to(&mut self, prefix_len: usize) {
        self.msg_hashes.truncate(prefix_len);
        self.token_counts.truncate(prefix_len);
        let keep_folds = self
            .fold_triggers
            .partition_point(|&trigger| trigger < prefix_len);
        self.folds.truncate(keep_folds);
        self.fold_triggers.truncate(keep_folds);
        self.digests.truncate(keep_folds);
        self.seg_start = self.folds.last().map(|&(_, b)| b).unwrap_or(0);
        self.seg_size = self.token_counts[self.seg_start..prefix_len].iter().sum();
    }

    fn extend(&mut self, rest: &[Message], hashes: &[u64], start: usize) {
        self.msg_hashes.reserve(rest.len().saturating_sub(start));
        self.token_counts.reserve(rest.len().saturating_sub(start));
        for i in start..rest.len() {
            let tok = approx_tokens(&rest[i]);
            self.msg_hashes.push(hashes[i]);
            self.token_counts.push(tok);
            self.seg_size += tok;
            if self.seg_size <= self.budget {
                continue;
            }
            let target = self.seg_start + (i + 1 - self.seg_start) / 2;
            let lo = target.max(self.seg_start + 1);
            let Some(cut) = (lo..=i).find(|&j| {
                !matches!(rest[j], Message::ToolResult { .. })
                    && !matches!(rest[j - 1], Message::ToolCall { .. })
            }) else {
                continue;
            };
            self.folds.push((self.seg_start, cut));
            self.fold_triggers.push(i);
            self.digests.push(digest(
                &rest[self.seg_start..cut],
                self.seg_start + 2,
                cut + 1,
            ));
            self.seg_size = self.token_counts[cut..=i].iter().sum();
            self.seg_start = cut;
        }
    }
}

fn fold_cache() -> &'static Mutex<VecDeque<CachedFoldEntry>> {
    static CACHE: OnceLock<Mutex<VecDeque<CachedFoldEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(VecDeque::with_capacity(FOLD_CACHE_CAPACITY)))
}

fn common_prefix_len(a: &[u64], b: &[u64]) -> usize {
    a.iter().zip(b.iter()).take_while(|(x, y)| x == y).count()
}

fn cached_plan_and_digests_in(
    cache: &mut VecDeque<CachedFoldEntry>,
    rest: &[Message],
    budget: usize,
    need_digests: bool,
) -> (FoldPlan, Vec<Message>) {
    if rest.is_empty() {
        return (
            FoldPlan {
                folds: Vec::new(),
                seg_start: 0,
            },
            Vec::new(),
        );
    }
    let hashes: Vec<u64> = rest.iter().map(hash_message).collect();

    let exact_prefix = cache
        .iter()
        .enumerate()
        .filter(|(_, e)| e.budget == budget && e.msg_hashes.len() <= hashes.len())
        .map(|(idx, e)| (idx, common_prefix_len(&e.msg_hashes, &hashes)))
        .filter(|&(idx, common)| common > 0 && common == cache[idx].msg_hashes.len())
        .max_by_key(|&(_, common)| common);

    let entry = if let Some((idx, common)) = exact_prefix {
        let mut e = cache.remove(idx).expect("matched cache entry index valid");
        if common < rest.len() {
            e.extend(rest, &hashes, common);
        }
        e
    } else if cache.len() >= FOLD_CACHE_CAPACITY {
        let best_partial = cache
            .iter()
            .enumerate()
            .filter(|(_, e)| e.budget == budget)
            .map(|(idx, e)| (idx, common_prefix_len(&e.msg_hashes, &hashes)))
            .filter(|&(_, common)| common > 0)
            .max_by_key(|&(_, common)| common);

        if let Some((idx, common)) = best_partial {
            let mut e = cache.remove(idx).expect("matched cache entry index valid");
            if common < e.msg_hashes.len() {
                e.rewind_to(common);
            }
            if common < rest.len() {
                e.extend(rest, &hashes, common);
            }
            e
        } else {
            let mut e = CachedFoldEntry::new(budget);
            e.extend(rest, &hashes, 0);
            e
        }
    } else {
        let mut e = CachedFoldEntry::new(budget);
        e.extend(rest, &hashes, 0);
        e
    };

    let plan = FoldPlan {
        folds: entry.folds.clone(),
        seg_start: entry.seg_start,
    };
    let digests = if need_digests {
        entry.digests.clone()
    } else {
        Vec::new()
    };

    if cache.len() >= FOLD_CACHE_CAPACITY {
        cache.pop_back();
    }
    cache.push_front(entry);

    (plan, digests)
}

fn cached_plan_and_digests(
    rest: &[Message],
    budget: usize,
    need_digests: bool,
) -> (FoldPlan, Vec<Message>) {
    if rest.is_empty() {
        return (
            FoldPlan {
                folds: Vec::new(),
                seg_start: 0,
            },
            Vec::new(),
        );
    }
    let mut cache = fold_cache().lock().expect("fold cache mutex poisoned");
    cached_plan_and_digests_in(&mut cache, rest, budget, need_digests)
}

impl Folded {
    /// Reference uncached fold computation, bypassing the incremental fold cache.
    #[doc(hidden)]
    pub fn build_with_folds_uncached(
        &self,
        history: &[Message],
    ) -> (Vec<Message>, Vec<(usize, usize)>) {
        let Some((opening, rest)) = history.split_first() else {
            return (Vec::new(), Vec::new());
        };
        let mut folds = Vec::new();
        let mut seg_start = 0usize;
        let mut seg_size = 0usize;
        for (i, m) in rest.iter().enumerate() {
            seg_size += approx_tokens(m);
            if seg_size <= self.budget_tokens {
                continue;
            }
            let target = seg_start + (i + 1 - seg_start) / 2;
            let lo = target.max(seg_start + 1);
            let Some(cut) = (lo..=i).find(|&j| {
                !matches!(rest[j], Message::ToolResult { .. })
                    && !matches!(rest[j - 1], Message::ToolCall { .. })
            }) else {
                continue;
            };
            folds.push((seg_start, cut));
            seg_start = cut;
            seg_size = rest[seg_start..=i].iter().map(approx_tokens).sum();
        }
        let mut out = Vec::with_capacity(1 + folds.len() + rest.len().saturating_sub(seg_start));
        out.push(opening.clone());
        for &(a, b) in &folds {
            out.push(digest(&rest[a..b], a + 2, b + 1));
        }
        out.extend_from_slice(&rest[seg_start..]);
        (out, folds)
    }
}

/// The prompt for a fold plan: the opening, one digest per fold, then the verbatim tail.
fn render_folded_with_digests(
    opening: &Message,
    rest: &[Message],
    seg_start: usize,
    digests: Vec<Message>,
) -> Vec<Message> {
    let mut out = Vec::with_capacity(1 + digests.len() + rest.len().saturating_sub(seg_start));
    out.push(opening.clone());
    out.extend(digests);
    out.extend_from_slice(&rest[seg_start..]);
    out
}

impl ContextStrategy for Folded {
    fn build(&self, _state: &State, history: &[Message]) -> Vec<Message> {
        let Some((opening, rest)) = history.split_first() else {
            return Vec::new();
        };
        let (plan, digests) = cached_plan_and_digests(rest, self.budget_tokens, true);
        render_folded_with_digests(opening, rest, plan.seg_start, digests)
    }

    fn folds(&self, history: &[Message]) -> Vec<(usize, usize)> {
        history
            .split_first()
            .map(|(_, rest)| {
                cached_plan_and_digests(rest, self.budget_tokens, false)
                    .0
                    .folds
            })
            .unwrap_or_default()
    }

    fn build_with_folds(
        &self,
        _state: &State,
        history: &[Message],
    ) -> (Vec<Message>, Vec<(usize, usize)>) {
        let Some((opening, rest)) = history.split_first() else {
            return (Vec::new(), Vec::new());
        };
        let (plan, digests) = cached_plan_and_digests(rest, self.budget_tokens, true);
        let messages = render_folded_with_digests(opening, rest, plan.seg_start, digests);
        (messages, plan.folds)
    }

    fn fold_budget(&self, _history: &[Message]) -> Option<usize> {
        Some(self.budget_tokens)
    }

    fn history_only(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn hash_message_ignores_image_base64_payload_bytes() {
        let img_a = Message::UserParts(vec![
            UserPart::Text("screenshot".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: Arc::from("A".repeat(4096)),
            },
        ]);
        let img_b = Message::UserParts(vec![
            UserPart::Text("screenshot".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: Arc::from("B".repeat(4096)),
            },
        ]);
        let img_diff_len = Message::UserParts(vec![
            UserPart::Text("screenshot".into()),
            UserPart::Image {
                mime_type: "image/png".into(),
                data: Arc::from("B".repeat(4097)),
            },
        ]);
        let img_diff_mime = Message::UserParts(vec![
            UserPart::Text("screenshot".into()),
            UserPart::Image {
                mime_type: "image/jpeg".into(),
                data: Arc::from("A".repeat(4096)),
            },
        ]);
        assert_eq!(hash_message(&img_a), hash_message(&img_b));
        assert_ne!(hash_message(&img_a), hash_message(&img_diff_len));
        assert_ne!(hash_message(&img_a), hash_message(&img_diff_mime));

        let tr_a = Message::ToolResult {
            id: "c1".into(),
            name: "screenshot".into(),
            content: "ok".into(),
            is_error: false,
            images: vec![blyte_provider::ImagePart::new(
                "image/png",
                "A".repeat(4096),
            )],
        };
        let tr_b = Message::ToolResult {
            id: "c1".into(),
            name: "screenshot".into(),
            content: "ok".into(),
            is_error: false,
            images: vec![blyte_provider::ImagePart::new(
                "image/png",
                "B".repeat(4096),
            )],
        };
        let tr_no_img = Message::ToolResult {
            id: "c1".into(),
            name: "screenshot".into(),
            content: "ok".into(),
            is_error: false,
            images: Vec::new(),
        };
        let tr_diff_mime = Message::ToolResult {
            id: "c1".into(),
            name: "screenshot".into(),
            content: "ok".into(),
            is_error: false,
            images: vec![blyte_provider::ImagePart::new(
                "image/jpeg",
                "A".repeat(4096),
            )],
        };
        assert_eq!(hash_message(&tr_a), hash_message(&tr_b));
        assert_ne!(hash_message(&tr_a), hash_message(&tr_no_img));
        assert_ne!(hash_message(&tr_a), hash_message(&tr_diff_mime));
    }

    #[test]
    fn concurrent_sessions_sharing_opening_prefix_do_not_rewind_each_other() {
        let budget = 1_337;
        let mut cache = VecDeque::with_capacity(FOLD_CACHE_CAPACITY);

        let shared_first = Message::Assistant("shared opening reply".into());
        let mut sess_a = vec![shared_first.clone()];
        let mut sess_b = vec![shared_first];
        for i in 1..=10 {
            sess_a.push(Message::Assistant(format!("session-a-{i}")));
            sess_b.push(Message::Assistant(format!("session-b-{i}")));
        }

        let _ = cached_plan_and_digests_in(&mut cache, &sess_a, budget, false);
        let _ = cached_plan_and_digests_in(&mut cache, &sess_b, budget, false);

        assert_eq!(
            cache.len(),
            2,
            "second session with shared prefix should insert a new entry rather than rewinding the first"
        );
        assert!(cache.iter().all(|e| e.msg_hashes.len() == 11));

        sess_a.push(Message::Assistant("session-a-11".into()));
        let _ = cached_plan_and_digests_in(&mut cache, &sess_a, budget, false);
        assert_eq!(cache.len(), 2);
        assert_eq!(cache[0].msg_hashes.len(), 12);
        assert_eq!(cache[1].msg_hashes.len(), 11);
    }

    #[test]
    fn full_cache_rewinds_partial_match_in_place() {
        let budget = 1_200;
        let mut cache = VecDeque::with_capacity(FOLD_CACHE_CAPACITY);
        for s in 0..FOLD_CACHE_CAPACITY {
            let msgs: Vec<Message> = (0..6)
                .map(|i| Message::Assistant(format!("sess-{s}-msg-{i}")))
                .collect();
            let _ = cached_plan_and_digests_in(&mut cache, &msgs, budget, true);
        }
        assert_eq!(cache.len(), FOLD_CACHE_CAPACITY);

        let mut rewound = vec![
            Message::Assistant("sess-0-msg-0".into()),
            Message::Assistant("sess-0-msg-1".into()),
            Message::Assistant("sess-0-diverged".into()),
        ];
        for i in 0..20 {
            rewound.push(Message::Assistant(format!("extra-{i}-{}", "x".repeat(400))));
        }
        let (plan, digests) = cached_plan_and_digests_in(&mut cache, &rewound, budget, true);
        assert_eq!(cache.len(), FOLD_CACHE_CAPACITY);

        let mut full_history = vec![Message::User("opening".into())];
        full_history.extend(rewound.clone());
        let (expected_msgs, expected_folds) = Folded {
            budget_tokens: budget,
        }
        .build_with_folds_uncached(&full_history);
        let actual_msgs =
            render_folded_with_digests(&full_history[0], &rewound, plan.seg_start, digests);
        assert_eq!(plan.folds, expected_folds);
        assert_eq!(actual_msgs, expected_msgs);
    }
}
