# A run in its review round is running, not dead

Date: 2026-11-28.

## Problem

`.wt/<id>.start.json` records `pid`: the implementer child process. That process exits when the
gate passes. The `blyte dispatch` process then runs the second-model review and, when the review
raises something, a fix round, and writes `.wt/<id>.json` only at the very end. In between:

- `blyte wait` prints `<id> dead - -` (child gone, no summary);
- `blyte status` says `finished`, because `.wt/<id>.report.json` exists;
- `blyte clean`, the "still running" guard of `blyte dispatch` and the dashboard's live runs all
  read `pid` the same way, so each can treat a run that is still working as over.

Seen on 2026-11-28: runs LD1 and LD2 were reported dead while their review rounds ran.

### Task WD1: the start record names the dispatch process, and every reader uses it

**Goal.** A run counts as running for as long as its `blyte dispatch` process is alive, so the
review and fix rounds are not reported as dead or finished.

**Files.**
- `crates/blyte-cli/src/clean.rs`
- `crates/blyte-cli/src/dispatch.rs`
- `crates/blyte-cli/src/dispatch_in_place.rs`
- `crates/blyte-cli/src/wait.rs`
- `crates/blyte-cli/src/live_runs.rs`
- `crates/blyte-cli/tests/test_run_liveness.rs` (new)
- `docs/usage.md` only if it describes the states `blyte status` prints.

**What to build.**

1. Every place that writes a start record adds the field `"dispatch_pid": std::process::id()`:
   the initial record in `dispatch.rs` (the one with `"starting": true`), the record written in
   the `run_implementer_pass` callback in `dispatch.rs`, and the record in
   `dispatch_in_place.rs`. `update_start_record_pid` must keep the field (it rewrites only `pid`).
   `pid` keeps its present meaning.

2. In `clean.rs`, next to `is_pid_alive`, add

   ```rust
   pub fn run_process_alive(start: &serde_json::Value) -> Result<bool, String>
   ```

   - `pid` and `dispatch_pid` are each read as an integer when present. A field that is present
     and not an integer is an error naming the field (`start record field "dispatch_pid" is not
     an integer`). No fallbacks: do not treat a malformed field as absent.
   - A record with neither field is an error: `start record has neither "pid" nor "dispatch_pid"`.
   - The result is true when either process is alive (`is_pid_alive`).
   - A record with `pid` and no `dispatch_pid` was written by blyte 0.77.0 or earlier; only `pid`
     decides. That is the documented meaning of such a record, not a guess.

3. Replace each of these readers' own `pid` check with `run_process_alive`, keeping every other
   condition as it is, and reporting its error where the reader already reports a malformed start
   record:
   - `wait.rs` `check_id_status` (remove `read_start_pid` and the local `is_pid_alive` if nothing
     else uses them; a start record that is missing still gives `IdStatus::Unknown`, and a zero
     `pid` with no `dispatch_pid` still gives dead);
   - `dispatch.rs`, the "is still running" guard before a dispatch reuses an id; its message names
     the live process id;
   - `dispatch.rs` `run_status`;
   - `live_runs.rs`, the check that puts a run in the running list;
   - `clean.rs`, the check that returns `KeptReason::Running`.

4. `run_status` state, in this order: when `.wt/<id>.json` does not exist and the run's process is
   alive, the state is `running`, whether or not `.wt/<id>.report.json` exists; otherwise
   `finished` when the report exists; otherwise `dead`. When the state is `running` and the report
   exists, the human output adds the word `reviewing` after the state and the JSON output has
   `"phase": "reviewing"`. In every other case the JSON has no `phase` field.

**Tests** (`crates/blyte-cli/tests/test_run_liveness.rs`, plus unit tests where a function is
private). Use a child process that has exited for a dead pid (spawn `true`, wait for it) and
`std::process::id()` for a live one. Each must fail on the present code or exercise the new
function:

- `run_process_alive`: dead `pid` + live `dispatch_pid` is true; both dead is false; only a live
  `pid` is true; only a dead `pid` is false; neither field is the error above; `"dispatch_pid":
  "x"` is the error naming `dispatch_pid`.
- `wait`: start record with a dead `pid` and a live `dispatch_pid`, no summary: `wait_in` with a
  short timeout times out (exit code 2) and prints no `dead` line. With both dead it prints
  `T1 dead - -` as before.
- `status`: the same record plus a `.wt/T1.report.json`: `run_status` JSON has `"state":
  "running"` and `"phase": "reviewing"`. With the summary `.wt/T1.json` present as well it is
  `finished` with no `phase`.
- `clean`: a run whose `pid` is dead and `dispatch_pid` is alive, with no summary, is kept with
  `KeptReason::Running`.
- `update_start_record_pid` keeps `dispatch_pid`.

Run: `cargo test -p blyte --test test_run_liveness` and `cargo test -p blyte --lib wait`.

**Constraints.** Existing tests pass; change an existing test only where it builds a start record
by hand and this task changes what that record must contain, and say so in the final message. No
fallbacks: a malformed field is an error that names it. No new comments. Nothing here runs long,
so resumability does not apply.

**Depends on:** none. **Siblings:** none.

**Commit message:** `fix: a run in its review round is running, not dead`
