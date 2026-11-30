# Plan: a blocked run offers to prepare the environment

Spec: `docs/specs/2026-11-30-blocked-run-prepare.md`. The process text is already on this branch
(`crates/blyte-cli/assets/conversation/process.md`, section "A blocked run"). One task remains.

### Task BP1

**Goal.** When a run ends `blocked`, the message blyte sends to the conversation model carries the
cause, so the model can act on it without another command. Why: the summary's `final_message`
holds the failing step and its output, and the message today leaves it out.

**Files.** `crates/blyte-cli/src/run_results.rs` and a new test file
`crates/blyte-cli/tests/test_blocked_run_message.rs` (or unit tests inside `run_results.rs` if
`format_failure_queue_message` cannot be reached from an integration test; do not widen its
visibility beyond `pub(crate)`).

**What to build.** Change `format_failure_queue_message(run_id, summary)`:

- When `summary.outcome` is exactly `blocked`, return these lines joined by `\n`:
  1. `Run <id> did not pass: blocked.`
  2. `It stopped before any change was made: setup or the check fails on the untouched commit.`
  3. the last 20 lines of the summary's `final_message` (all of it when it has 20 lines or fewer);
  4. `If this is the environment, follow "A blocked run" in your process; otherwise tell the user.`
- A blocked summary with a missing or blank `final_message` is a defect in the summary, not a case
  to paper over: line 3 is then the literal text
  `(the run's summary has no final_message: read blyte review <id>)`. No fallbacks beyond that
  named message; do not substitute `error` or any other field.
- Every other outcome keeps its current text exactly.
- If `ParsedSummary` does not carry `final_message`, add it as an optional field parsed from the
  summary JSON's `final_message`.

**Tests** (each must fail before the change):

1. A blocked summary whose `final_message` is three lines gives exactly the four parts above, with
   the three lines in the middle, in order.
2. A blocked summary whose `final_message` has 30 numbered lines includes lines 11 to 30 and not
   line 10.
3. A blocked summary with no `final_message` contains
   `(the run's summary has no final_message: read blyte review R1)` for run id `R1`.
4. A `gate_failed` summary with gate failures gives the same text as before the change (header,
   failure tail, `Read blyte review <id> and tell the user, or dispatch it again.`).

Run them with `cargo test -p blyte run_results` or `cargo test -p blyte --test test_blocked_run_message`.

**Constraints.** Existing tests pass unmodified. No fallbacks. Nothing here is a long-running job,
so resumability does not apply. Do not add comments. Do not edit `process.md`.

**Depends on:** none. **Siblings:** none.

**Commit message:** `feat: a blocked run's message to the conversation model carries the cause`
