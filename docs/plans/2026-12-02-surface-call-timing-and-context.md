# Surface: model-call timing and a context-size ring

Date: 2026-12-02

## Why

Chat on the surface is slow, and we cannot tell why. `entries.jsonl` records only when a turn
finished, its total input and output tokens and its cost. From that we cannot separate time spent
waiting for the provider, prefill, thinking and streaming, and we cannot see whether a call hit the
prompt cache. A 2026-12-02 look at one surface found waits of 1–538 s that did not track cache
misses, and two 300 s idle timeouts that were cache hits.

The user also wants to see how full the context is at a glance: a small ring that fills.

## Decisions

- **Timing is measured once, in `blyte-agent`, around each model call**, so every provider gets
  it. Three numbers per call, in milliseconds from the moment the request is sent:
  - `first_event_ms`: the first stream event of any kind arrives;
  - `first_output_ms`: the first text, thinking or tool-call content arrives;
  - `total_ms`: the call ends.
  Where a turn needed retries, record the timing of the attempt that succeeded, plus
  `retries` (count) and `retry_wait_ms` (time spent in failed attempts and backoff).
- **Cache use is shown, not inferred**: `Usage` already carries `cached` and `thinking`; persist
  them with the turn.
- **The ring shows the last model call's total input tokens (fresh + cached) against the model's
  input token limit.** The limit comes from the provider's own model listing (Gemini's
  `models.list` returns `inputTokenLimit`), not a hard-coded table. When a provider's listing has
  no limit, the limit is `None` and the ring says so; it does not assume a number.
- All new fields in persisted records are optional on read, so existing `entries.jsonl` files
  still load (see `docs/plans/2026-12-01-surface-record-compat.md`).

### Task MET1

Add per-model-call timing and cache figures, and a context-size ring, to the web surface.

**Rules: no fallbacks.** When a value is unknown (no input token limit for a model, no timing on
an old entry), show that it is unknown; never substitute a default number.

#### Part A: timing and cache figures

1. In `crates/blyte-agent/src/run.rs`, measure each model call as described under "Decisions"
   (`first_event_ms`, `first_output_ms`, `total_ms`, `retries`, `retry_wait_ms`). Use a
   monotonic clock (`std::time::Instant`). Carry the figures on `Event::Turn` (a new `timing`
   field or struct next to `usage`).
2. In `crates/blyte-cli/src/session.rs`, add to `EntryBody::Turn` and its wire form:
   `cached_tokens`, `thinking_tokens`, and the timing fields, all optional when reading
   (`#[serde(default)]` or `Option`), so `entries.jsonl` written by older versions loads
   unchanged. Fill them from the event at line ~820.
3. Dispatch run logs (`.wt/<id>.log`): extend the existing per-turn line, or add one, so each
   turn prints e.g. `first output 18.2 s · total 24.0 s · 245k in (230k cached)`.
4. Surface (`crates/blyte-cli/assets/surface/index.html`): in the turn footer
   (`conversation model · turn N`), append `· 24 s (first output 18 s) · 245k in, 230k cached`.
   Show a retry count when non-zero. Old entries without timing show the footer as today.

#### Part B: context-size ring

1. `crates/blyte-provider/src/lib.rs`: add `input_token_limit: Option<u64>` to `ModelInfo`.
   Fill it in `gemini.rs` `list_models` from `inputTokenLimit` (both AI Studio and Vertex
   paths, if the Vertex listing returns it; if not, `None`). Fill it for other providers only
   where their list endpoint returns a limit; otherwise `None`. Do not hard-code limits.
2. The surface needs the limit for its active model. Expose it through the existing
   `/api/models` response (`crates/blyte-cli/src/serve.rs`, `handle_models`) or through
   `/api/session`, whichever already tells the page the active model. Look the limit up once
   per model and cache it in memory for the surface's life; a failed lookup is reported
   (`limit unknown: <reason>`), not retried on every turn.
3. In `index.html`, add a small SVG ring (about 16 px) in the top bar next to the model name:
   - fill = last Turn entry's total input tokens (fresh + cached) / input token limit,
     drawn clockwise from 12 o'clock;
   - colour: normal below 70%, warning 70–90%, danger at 90% and above, using the page's
     existing colour tokens (light and dark themes);
   - tooltip and `aria-label`: `Context: 246k of 1,049k tokens (23%), last model call`;
   - no model call yet: empty ring, tooltip `Context: no model call yet`;
   - limit unknown: ring drawn dashed, no fill, tooltip `Context: 246k tokens (limit unknown
     for <model>)`;
   - it updates on every new Turn entry, and on page load and reload from the last Turn entry
     in the transcript.
4. When the active model changes (the model picker), the ring uses the new model's limit from
   the next turn on.

#### Tests

- Unit test: an `entries.jsonl` line written by the current version (no new fields) still
  parses, and a line with the new fields round-trips.
- Unit test: Gemini `list_models` parsing reads `inputTokenLimit` into `input_token_limit`,
  and a model entry without it gives `None`.
- Unit test for the timing: with a fake provider that delays its first event and first content,
  `Event::Turn` carries `first_event_ms <= first_output_ms <= total_ms`, and a failed-then-
  successful call records `retries = 1`.
- If the surface has JS tests or a page-render test, cover the ring's three states (no call,
  known limit, unknown limit).

#### Out of scope

Deferred MCP tool loading (being done separately), changing timeouts, changing how history is
folded.
