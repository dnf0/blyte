# A refused dispatch passes for the earlier run's result

**Problem (2026-12-01).** `blyte dispatch S1 ...` with an id whose `wip/S1` branch is left from an earlier,
unmerged run is refused: `crates/blyte-cli/src/dispatch.rs` prints `branch_exists_message(..)` on stderr
and returns 2 (near line 1956; the `"error: {} already exists"` refusal for an existing worktree near line
2018 is the same case). It prints nothing on stdout and writes nothing to `.wt/`. The earlier run's
`.wt/S1.json` is still there, so:
- `blyte wait S1` at once prints the earlier run's `S1 verified <turns> <cost>`;
- reading `.wt/S1.json`, as the skill tells orchestrators to do, gives the earlier run's outcome.

The skill tells orchestrators under `--converse` to run `blyte dispatch ... > /dev/null 2>&1 &` and then
`blyte wait`. With that pattern a refusal cannot be seen, and the earlier run's result is reported as the
new one. This happened on 2026-12-01: an old S1 run's "verified" result, about secret redaction, was
briefly taken for a new S1 dispatch.

**Decision.** A refusal because the id is in use leaves a record that `blyte wait` reports, and prints a
JSON object on stdout like every other dispatch. The earlier run's records are not touched: they belong to
that run, which may still be under review.

## Task D1: report a refused dispatch

**Depends on:** none.

**What to build.**
- `crates/blyte-cli/src/dispatch.rs`: add `fn refuse_in_use(records_dir: &Path, id: &str, message: &str) -> i32`,
  used at both id-in-use refusals named above, in place of their `eprintln!` + `return 2`. It:
  1. prints `message` on stderr, exactly as now;
  2. writes `<records_dir>/<id>.refused.json` as
     `{"id": <id>, "refused_at": <unix seconds>, "error": <message>}`. It overwrites an earlier
     `refused.json`. If the write fails, it adds a second stderr line naming the path and the error, and
     still returns 2;
  3. prints one line of JSON on stdout: `{"id": <id>, "outcome": "refused", "exit": 2, "error": <message>}`;
  4. returns 2.
  `records_dir` is `<root>/.wt` here, the directory that holds `<id>.json`.
- Add `"refused.json"` to `RUN_RECORD_EXTENSIONS`, so a later dispatch that does start with that id
  archives the refusal along with the other records (`archive_run_records`).
- `crates/blyte-cli/src/wait.rs`: in `check_id_status`, before reading the summary, check
  `<id>.refused.json`. If it exists, parse it; a parse failure is `IdStatus::Corrupt` naming the path. The
  run's status is `IdStatus::Refused(error)` unless `<id>.start.json` exists and its file mtime is later
  than `refused_at`, meaning a run started after the refusal; then go on as now. In `wait_in`,
  `Refused(error)` prints `<id> refused - -` on `out` and `<id>: <error>` on `err`, and counts as finished,
  like `Finished`. `is_known` also counts `<id>.refused.json`.
- `crates/blyte-cli/assets/blyte-implementer/SKILL.md`: after the sentence "`blyte wait` prints
  `<id> <outcome> <turns> <cost>` for each run that has finished.", add: "`<id> refused - -` means the
  dispatch did not start because the id is in use (its reason follows on stderr): dispatch again with a
  new id." In the list of `outcome` values in section 3 ("Each dispatch prints one JSON object: `outcome`
  (...)"), add `refused` with the same meaning. Change nothing else in the file. If a test compares the
  installed skill text with this file, update that test's expectation only.

No fallbacks: a refusal record that cannot be parsed is an error, never ignored.

**Tests.**
1. `crates/blyte-cli/tests/test_dispatch_branch_exists.rs`, add
   `refused_dispatch_writes_refusal_and_prints_json`. Set up as `dispatch_explains_existing_unmerged_wip_branch`
   does, and first write `.wt/A1.json` containing `{"outcome":"verified","turns":3,"cost_usd":0.1}` (the earlier
   run). Dispatch `A1` and assert:
   - exit code 2, and stderr still contains the existing message;
   - stdout parses as JSON with `outcome` == `"refused"`, `exit` == 2, `id` == `"A1"`, and `error` containing
     `already exists from an earlier run`;
   - `.wt/A1.refused.json` exists with the same `error`;
   - `.wt/A1.json` is byte-for-byte unchanged.
2. Same file, `wait_reports_refused_dispatch_not_earlier_run`. After the refusal in test 1's setup, run
   `blyte wait A1` with the same environment. Assert that stdout is exactly `A1 refused - -\n`, stderr
   contains `A1: error: branch wip/A1 already exists`, and the line `A1 verified` does not appear.
3. `crates/blyte-cli/src/wait.rs` unit tests, next to the existing ones:
   - `refused_run_prints_refused_line`: only `T1.refused.json` exists. `wait_in` prints `T1 refused - -`.
   - `run_started_after_refusal_is_not_refused`: `T1.refused.json` with `refused_at` = 1 and a newer
     `T1.start.json` (pid of a live process, e.g. the test's own) means the status is running, not refused.
     Use a short timeout and assert that `refused` is not printed.
   - `unparsable_refusal_is_corrupt`: `T1.refused.json` containing `not json` makes `wait_in` return 1, with
     stderr naming the file.
4. A unit test in `dispatch.rs` (or the existing archive tests): `archive_run_records_at` moves an
   `<id>.refused.json` into the archive directory.

Tests 1 to 4 fail on the current code.

**Constraints.** The existing refusal message text is unchanged. Other dispatch paths, and the earlier
run's records, are untouched. No new comments.

**Commit message:**

```
fix(dispatch): report a refused dispatch instead of the earlier run

A dispatch refused because its id was in use printed only to stderr and
left the earlier run's .wt/<id>.json in place, so `blyte wait` and
readers of the summary reported the earlier run's outcome as the new
one. The refusal now prints a JSON object with outcome "refused", and
writes .wt/<id>.refused.json, which `blyte wait` reports as
`<id> refused - -`.
```
