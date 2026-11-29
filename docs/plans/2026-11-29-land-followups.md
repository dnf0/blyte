# Follow-ups from the first real landing through a surface

Five independent fixes found on 2026-11-29 while landing #475 with the surface's land tool.
Each task is one commit. They run in parallel.

Rules for every task:

- No fallbacks: when something is missing or unreadable, fail or report it with a message that
  names it. Never substitute a default, a guess, an empty result or a silent skip.
- Do not add comments.
- Existing tests pass unmodified unless the task says otherwise.
- Put new tests in the new test file the task names, so the parallel tasks do not conflict.
- Check with `python3 scripts/test-changed.py`, then the repository's full check.

### Task LF1: the surface listings report unreadable records

**Depends on:** none

**Why.** `surface_registry::live_entries` returns `RegistryEntries { entries, unreadable }`.
`blyte surfaces` reports the unreadable records; two other listings drop them silently.

**Files:** `crates/blyte-cli/src/surfaces_cmd.rs` (only `surfaces_payload`),
`crates/blyte-cli/src/tell.rs` (only `SurfacePeerTools::surfaces`), new test file
`crates/blyte-cli/tests/test_surface_listing_unreadable.rs`.

**What to build.**

1. `surfaces_cmd::surfaces_payload`: the returned JSON object gains a key `"unreadable"`, always
   present: an array with one object per unreadable record, `{"path": "<path>", "reason": "<reason>"}`,
   in the order `live_entries` returned them; `[]` when there are none. Nothing else in the payload changes.
2. `SurfacePeerTools::surfaces` in `tell.rs`: after the table, append one line per unreadable
   record, exactly `skipped surface record <path>: <reason>` (the same wording as
   `surface_registry::report_unreadable`, without the `blyte: ` prefix). With no unreadable records
   the output is unchanged.

**Tests** (`cargo test -p blyte --test test_surface_listing_unreadable`), each with a registry
directory holding one valid live record and one file `broken.json` containing `not json`:

- `payload_lists_unreadable_records`: `payload["unreadable"]` has one element whose `path` ends
  with `broken.json` and whose `reason` is not empty; the valid surface is still listed.
- `payload_unreadable_is_empty_array_when_all_records_read`.
- `peer_listing_names_unreadable_records`: the string from `SurfacePeerTools::surfaces` contains the
  valid surface's name and a line starting `skipped surface record ` that contains `broken.json`.
- `peer_listing_is_unchanged_when_all_records_read`: no line starts with `skipped surface record`.

Look at `crates/blyte-cli/tests/test_surfaces_cmd.rs` for how a live record is written in tests.

**Siblings.** LF4 changes other parts of `surfaces_cmd.rs` (`format_surfaces_table` and the
`blyte surfaces` command). It is not in this worktree; do not touch those parts.

**Commit message:** `fix: the page's and the model's surface listings report unreadable records`

### Task LF2: the surface tests do not depend on model keys in the environment

**Depends on:** none

**Why.** `events_survive_a_restart` in `crates/blyte-cli/tests/test_serve.rs` fails when a model key
is in the environment. Reproduce: `GEMINI_API_KEY=dummy-not-a-key cargo test -p blyte --test test_serve events_survive_a_restart`
fails at the assertion on the restart notice (the surface finds a key, so it says the model
remembers the conversation). The landing check and any developer shell with a key hit this.

**Files:** `crates/blyte-cli/tests/test_serve.rs` only.

**What to build.** One helper in `test_serve.rs`, `fn blyte_command() -> std::process::Command`,
which builds the command for the blyte binary under test and calls `env_remove` for every name in
`blyte_agent::shell::HARNESS_ENV`. Every place in `test_serve.rs` that starts the blyte binary uses
it. A test that needs a key sets it explicitly on the command after calling the helper. Do the
replacement with care: there are many call sites; keep each one's existing arguments and `.env(...)` calls.

**Tests.**

- New test in `test_serve.rs`, `surface_tests_start_blyte_without_model_keys`: for every name in
  `HARNESS_ENV`, `blyte_command().get_envs()` contains that name with value `None`.
- `GEMINI_API_KEY=dummy-not-a-key ANTHROPIC_API_KEY=dummy-not-a-key OPENAI_API_KEY=dummy-not-a-key cargo test -p blyte --test test_serve`
  passes (run it; it fails before the change).
- `cargo test -p blyte --test test_serve` passes.

**Constraints.** Do not change any assertion. Do not change `crates/blyte-agent`.

**Siblings.** None touch this file.

**Commit message:** `test: the surface tests start blyte without the environment's model keys`

### Task LF3: the land tool keeps the landing check's full output

**Depends on:** none. Dispatch with `--base fix/land-check-env` (pull request #476 changes the same function).

**Why.** When the landing check fails, the land tool returns only the last 4000 bytes of its output
(`CHECK_OUTPUT_TAIL_BYTES`). In a real failure the failing test names were above the tail, so the
model could not say what failed.

**Files:** `crates/blyte-cli/src/land.rs`, new test file `crates/blyte-cli/tests/test_land_check_log.rs`.
If a `CheckReport` is constructed elsewhere (tests with a fake lander), update those constructions only.

**What to build.**

1. `CheckReport` gains `pub output_log: PathBuf`.
2. `run_land_check` writes the check's whole output (stdout and stderr, as captured) to
   `<root>/.wt/land-<pr>.check.log`, where `<root>` is the main checkout and `<pr>` the pull request
   number, replacing any earlier file. It writes it whether the check passed or failed, and sets
   `output_log` to that path. If the file cannot be written, return
   `Err("could not write the land check output to <path>: <error>")`. If `run_land_check` does not
   currently receive the root and the number, pass them in.
3. Where the failed check becomes the tool's error (the `format!` with `the landing check failed`),
   the message becomes: `the landing check failed (exit {code}): {expanded}\nfull output: {path}\n{tail}`.

**Tests** (`cargo test -p blyte --test test_land_check_log`; see `crates/blyte-cli/tests/test_land.rs`
for how `run_land_check` is exercised against a temporary repository):

- `failed_check_log_holds_the_whole_output`: a check command that prints a first line
  `FIRST-LINE-MARKER`, then more than 8000 bytes, then exits 1. The report's `output_tail` does not
  contain `FIRST-LINE-MARKER`; the file at `output_log` does, and `output_log` ends with `.wt/land-<pr>.check.log`.
- `passed_check_also_writes_the_log`.
- `second_check_replaces_the_log`: two checks for the same pull request with different output; the
  file holds only the second.
- `failed_check_error_names_the_log`: through the land flow with a failing check, the error string
  contains `full output: ` followed by the log path, and the tail.

**Siblings.** None touch these files.

**Commit message:** `fix: the land tool keeps the landing check's full output and names the file`

### Task LF4: an idle surface says when runs are working in its repository

**Depends on:** none

**Why.** A surface that dispatched a run and ended its turn shows `idle` while the run works, so it
looks as if nothing is happening.

**Files:** `crates/blyte-cli/src/surfaces_cmd.rs` (the `blyte surfaces` command and
`format_surfaces_table`; not `surfaces_payload`), `crates/blyte-cli/src/tell.rs` only if the changed
signature of `format_surfaces_table` requires it, `crates/blyte-cli/assets/surface/index.html`, new
test files `crates/blyte-cli/tests/test_surfaces_runs_working.rs` and
`crates/blyte-cli/tests/test_surface_page_runs_working.rs`.

**What to build.**

1. `blyte surfaces` (table): for each surface whose state is idle, count the running runs in that
   surface's repository checkout (`entry.root`) with `crate::live_runs::collect` (its `running` list).
   When the count is 1 the STATE column reads `idle (1 run working)`; when N > 1,
   `idle (N runs working)`; when 0, unchanged. Other states are unchanged. If the count cannot be
   read for a surface (for example its root is no longer a directory), that row's STATE reads
   `idle (runs unknown: <error>)` and the other rows are unaffected.
2. `blyte surfaces --json`: every surface object gains `"runs_working"`: the number, or `null`
   together with `"runs_error": "<error>"` when it cannot be read. Counted for every state.
3. The page (`index.html`): the header's state badge. When the surface's state is idle and the runs
   data the page already holds (what fills the Runs panel) has N > 0 running runs, the badge text is
   `1 run working` or `N runs working` and it uses the working style; otherwise unchanged. Put the
   decision in one small function `stateBadgeLabel(state, runningCount)` that returns the text.

**Tests.**

- `test_surfaces_runs_working.rs`: with a registry record whose root is a temporary repository:
  `idle_surface_with_one_running_run_says_so`, `idle_surface_with_two_running_runs_says_so`,
  `idle_surface_with_no_runs_is_unchanged`, `working_surface_is_unchanged`,
  `missing_root_names_the_error_and_keeps_other_rows`, `json_carries_runs_working`. See
  `crates/blyte-cli/tests/test_live_runs.rs` (or the tests of `live_runs`) for how a running run is
  set up under `.wt/`.
- `test_surface_page_runs_working.rs`, in the style of `crates/blyte-cli/tests/test_surface_page.rs`:
  the page defines `stateBadgeLabel`, and it contains the strings `run working` and `runs working`.

**Siblings.** LF1 changes `surfaces_payload` in `surfaces_cmd.rs` and `SurfacePeerTools::surfaces` in
`tell.rs`. It is not in this worktree; do not touch `surfaces_payload`, and in `tell.rs` change only
what the new signature forces.

**Commit message:** `feat: an idle surface says when runs are working in its repository`

### Task LF5: blyte plan recognises a run dispatched from a plan inside a worktree

**Depends on:** none

**Why.** A run dispatched with `--plan .wt/plan-wait-dead/docs/plans/2026-11-28-wait-dead-during-review.md`
records that path in `.wt/<id>.start.json`. After the worktree `.wt/plan-wait-dead` is removed,
`blyte plan docs/plans/2026-11-28-wait-dead-during-review.md` lists the task as `ready` although its
run was merged: `paths_match` in `crates/blyte-cli/src/plan_cmd.rs` cannot canonicalize the removed
path and the normalised paths differ. A worktree of the repository holds the same repository paths,
so `.wt/<name>/<rest>` names the same plan as `<rest>`.

**Files:** `crates/blyte-cli/src/plan_cmd.rs`, new test file `crates/blyte-cli/tests/test_plan_worktree_path.rs`.

**What to build.** In `paths_match(root, start_plan, plan_rel)`: before comparing, reduce each of the
two paths to its path relative to the repository: if, relative to `root`, a path starts with the
two components `.wt/<name>/`, drop them. An absolute path under `root` is first made relative to
`root`. Then compare as now. This holds whether or not the worktree still exists. Paths that do
not start with `.wt/<name>/` behave exactly as before.

**Tests** (`cargo test -p blyte --test test_plan_worktree_path`; see the existing tests of
`blyte plan` for how a plan, a start file and a verdict are laid out):

- `run_dispatched_from_a_removed_worktree_plan_is_matched`: start file with
  `"plan": ".wt/plan-x/docs/plans/p.md"`, no such directory, verdict `accepted`, the run's branch
  gone; `statuses(root, "docs/plans/p.md", text)` gives the task state `merged`, not `ready`.
- `run_dispatched_from_an_existing_worktree_plan_is_matched`: the same with the directory
  `.wt/plan-x/docs/plans/p.md` present.
- `asking_with_the_worktree_path_matches_a_run_recorded_with_the_repository_path`: start file
  `"plan": "docs/plans/p.md"`, queried with `.wt/plan-x/docs/plans/p.md`.
- `a_different_plan_in_a_worktree_is_not_matched`: start file `.wt/plan-x/docs/plans/other.md`
  queried with `docs/plans/p.md`: the task is `ready`.
- `absolute_worktree_plan_path_is_matched`: start file plan `<root>/.wt/plan-x/docs/plans/p.md`.

**Siblings.** None touch these files.

**Commit message:** `fix: blyte plan recognises a run dispatched from a plan inside a worktree`
