# Plan: a terminal surface is a full surface

Date: 2026-11-29. Spec: `docs/specs/2026-11-29-terminal-surface.md` (accepted).

## Verified before planning (on `main` at 6c7e5d5d)

- `Session` (`crates/blyte-cli/src/session.rs`) can be driven without HTTP: `submit` (1629),
  `entries_after` (1707), `answer_approval` (1544), `stop_run` (1579), `info` (1733, gives `busy`,
  `queued`, `last_seq`). All `pub`.
- `serve::run_inner` (`serve.rs:1973`) builds the whole surface and ends by blocking in
  `crate::http::serve_until` (`serve.rs:2512`) after installing the publish and land tools.
  `Surface.session` is a `Session` inside `Arc<Surface>`.
- SIGINT and SIGTERM both set `SIGNAL_STOP` (`serve.rs:1651-1655`), which stops the surface.
- The old terminal path is `main.rs:493-513` -> `repl::run_repl`. It has slash commands (`/help`,
  `/gate`, `/state`, `/model`, `/exit`) in `repl::handle_repl_command`, tested in
  `tests/test_repl_commands.rs` and `tests/test_repl_model_cmd.rs`.
- `TtyApprover` is also the approver for a conversation started with no approver
  (`task_runner.rs:237`).
- `surfaces_cmd::count_running_runs(root)` (private) counts a checkout's working runs.

## Decisions taken while planning

- The terminal front end has two commands only: `/help` and `/exit`. `/gate`, `/state` and `/model`
  go away with the old path; the page has the model picker.
- After the last piped line, the surface must be idle with nothing queued and no run working for a
  settle interval (3 s) before it exits, so a run that has just finished can still wake it.
- A resumed terminal surface does not reprint the earlier conversation.

## Order

TF1 and TF2 are independent (different files) and run in parallel. TF3 needs both. TF4 needs TF3.

Rules for every task: no fallbacks (when something is missing or fails, report it by name; never
substitute a default, a guess, an empty result or a silent skip); add no comments; existing tests
pass unmodified unless the task names them; nothing here runs for long, so nothing needs to be
resumable. Check: `cargo fmt --all --check && cargo clippy --all-targets -- -D warnings &&
python3 scripts/test-changed.py`.

### Task TF1

**Goal:** a terminal front end for a surface, written against `Session` only: it prints the
conversation's entries as text, sends typed lines as messages, and answers approvals. Why: so
`blyte --terminal` can be the same surface as the page (wired in by task TF3).

**Depends on:** none. **Siblings:** TF2 adds a front-end hook to `serve.rs` separately; it is not in
this worktree. Do not change `serve.rs`, `main.rs` or `repl.rs`.

**Files:** create `crates/blyte-cli/src/terminal_front.rs`; add `pub mod terminal_front;` to
`crates/blyte-cli/src/lib.rs`; create `crates/blyte-cli/tests/test_terminal_front.rs`.

**What to build:**

```rust
pub struct TerminalOptions {
    pub input_is_terminal: bool,
    pub settle: std::time::Duration,
    pub take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
    pub runs_working: Arc<dyn Fn() -> Result<usize, String> + Send + Sync>,
}

pub fn render_entry(entry: &crate::session::Entry) -> Option<String>;

pub fn run_terminal_front(
    session: &crate::session::Session,
    input: Box<dyn std::io::BufRead + Send>,
    out: &mut dyn std::io::Write,
    options: TerminalOptions,
) -> i32;
```

`render_entry` is pure. One string per entry (may hold several lines, no trailing newline):

- `UserMessage`: `> {text}`.
- `Turn`: `{text}`; `None` when the text is empty.
- `ToolStarted`: two spaces, then `{name}: {first line of input}`, the input cut to 100 characters.
- `ToolFinished`: `None` unless `is_error`; then two spaces and `{name} failed: {summary}`.
- `Retry`: two spaces and `retry {attempt}/{max} in {wait_ms} ms: {reason}`.
- `Error`: `error: {message}`.
- `Idle`: `[{turns} turn(s), USD {cost:.4}, {seconds:.1} s]`; a missing cost prints `cost unknown`,
  a missing time prints `time unknown`, in the same places.
- `ModelChanged`: `model: {model}`. `EffortChanged`: `effort: {effort}`, or `effort: default` for `None`.
- `Decision`: two spaces and `decision on {run}: {action}`, then ` ({note})` when there is a note.
- `PeerMessage`: `[from {from_name} ({from_repository})] {text}`.
- `ApprovalRequested`: `RUN OUTSIDE THE SANDBOX`, then `{command}`, then `{reason}`, one per line.
- `PublishApprovalRequested`: `OPEN PULL REQUEST`, `{publish.title}`, `{publish.branch} ->
  {publish.base}, commit {first 12 characters of publish.commit}`, `{publish.remote_url}`.
- `LandApprovalRequested`: `MERGE PULL REQUEST #{land.number}`, `{land.title}`,
  `{land.pull_request_url}`, `{land.branch} -> {land.base}, commit {first 12 characters of
  land.commit}`, `Landing check passed: {land.check_command}`.
- `ApprovalAnswered`: `approval {answer}: {command}`.

`run_terminal_front` returns the process exit code and does not stop the surface itself:

- Start following from `session.info().last_seq`, so earlier entries are not printed.
- One thread reads `input` line by line and sends each line, then end of input, or a read error,
  over a channel. The calling thread loops: `session.entries_after(after, 100 ms)`, print each
  rendered entry and flush; take any lines from the channel; check `take_interrupt`.
- A read error on input prints `error: cannot read input: {e}` and returns 1.
- An approval entry (any of the three kinds): if `input_is_terminal` is false, answer it
  `ApprovalAnswer::No` at once and print `approval needs a terminal: standard input is not one`.
  Otherwise print the card, then `Approve once? [y/N] ` with no newline, and remember the id as
  waiting. Several can wait; they are asked in order, the next prompt printed when the one before
  is settled.
- While an approval is waiting, the next input line answers it: `y` or `yes` (trimmed, any case) is
  `ApprovalAnswer::Yes`; anything else, an empty line included, is `No`. Call
  `session.answer_approval`; on an error print `approval not recorded: {error}`. Either way that
  approval is no longer waiting.
- An `ApprovalAnswered` entry for an id that is still waiting means someone else answered: print
  `answered on the page` after the entry and drop it from the waiting list.
- Otherwise an input line is: empty, ignored; `/exit`, return 0; `/help`, print two lines naming
  `/help` and `/exit`; any other line starting with `/`, print `unknown command: {line} (try
  /help)` and send nothing; anything else, `session.submit(line, Vec::new())`, printing
  `error: {e}` if it is refused.
- When `take_interrupt` returns true: if `session.info().busy`, call `session.stop_run()` and print
  `stopping the current turn`; if not busy, return 0.
- End of input when `input_is_terminal`: call `session.stop_run()` if busy, return 0.
- End of input when not: keep printing entries until, for a continuous `options.settle`,
  `info().busy` is false, `info().queued` is 0 and `runs_working()` is `Ok(0)`. Then return 1 if
  any `Error` entry was printed since the start, else 0. If `runs_working()` is `Err(e)`, print
  `error: cannot tell whether runs are working: {e}` and return 1.

**Tests** (`tests/test_terminal_front.rs`; build a `Session` with a fake `PromptRunner` as
`tests/test_session_activity.rs` does, and request approvals through `session.approver()` as
`tests/test_land_tool.rs` and `tests/test_publish_tool.rs` do; use `settle` of 50 ms and a
`Cursor` for input):

1. `render_entry` gives exactly the land card above for a `LandApprovalRequested` entry with the
   spec's example values (number 475, commit `13a10fe364df0000`).
2. `render_entry` gives `None` for a `Turn` with empty text and for a successful `ToolFinished`,
   and `[2 turn(s), cost unknown, time unknown]` for an `Idle` with neither value.
3. Piped input `hello\n`: the runner receives `hello`, the output holds `> hello` and the runner's
   reply, and the call returns 0.
4. Piped input where the runner fails the turn: the output holds `error: `, the call returns 1.
5. Piped input, `runs_working` returns `Err("boom")`: the output holds
   `error: cannot tell whether runs are working: boom`, the call returns 1.
6. Piped input, `runs_working` returns `Ok(1)` for its first three calls and `Ok(0)` after: the
   call returns only after the fourth call.
7. Not a terminal, an approval is requested during the turn: it is refused (the approver's caller
   gets a denial) and the output holds `approval needs a terminal: standard input is not one`.
8. `input_is_terminal` true, input `y\n` supplied after the approval entry appears: the approver's
   caller gets an approval, and the output holds `Approve once? [y/N] `.
9. `input_is_terminal` true, input `maybe\n`: the caller gets a denial.
10. `input_is_terminal` true, the approval is answered with `session.answer_approval` from the test
    before any input: the output holds `answered on the page`, and a later line `y\n` is sent as a
    message, not as an answer.
11. `/nope\n` prints `unknown command: /nope (try /help)` and the runner receives nothing.
12. `take_interrupt` returns true once while the runner is in a turn: `stopping the current turn`
    is printed; when it returns true while idle the call returns 0.

Run: `cargo test -p blyte --test test_terminal_front`.

**Commit message:** `feat: a terminal front end over a surface's session`

### Task TF2

**Goal:** let a surface run with a front end other than the page: the surface starts as it does
now, the browser is not opened, and a supplied function runs alongside the local server; when it
returns, the surface stops and its return value is the exit code. Why: task TF3 passes the
terminal front end here.

**Depends on:** none. **Siblings:** TF1 creates `terminal_front.rs` separately; it is not in this
worktree, and nothing here may refer to it. Do not change `main.rs` or `repl.rs`.

**Files:** `crates/blyte-cli/src/serve.rs`; create `crates/blyte-cli/tests/test_front_end.rs`.

**What to build** (in `serve.rs`):

```rust
pub struct FrontEndContext {
    pub surface: Arc<Surface>,
    pub take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
}
pub type FrontEnd = Box<dyn FnOnce(FrontEndContext) -> i32 + Send>;

pub fn run_with_front_end(args: &SurfaceArgs, config: ReplConfig, front: FrontEnd) -> i32;

pub fn run_with_front_end_and_runner(
    args: &SurfaceArgs,
    config: ReplConfig,
    out: &mut dyn Write,
    err: &mut dyn Write,
    stop: Arc<AtomicBool>,
    take_interrupt: Arc<dyn Fn() -> bool + Send + Sync>,
    runner: Box<dyn PromptRunner>,
    front: FrontEnd,
) -> i32;
```

- `run_inner` takes one more argument, the optional front end with its `take_interrupt`. Every
  existing caller passes none and behaves exactly as now.
- With a front end: the opener is never called, whatever `args.no_open` says. After the publish and
  land tools are installed and before `serve_until`, start a thread that calls the front end with
  the context. When it returns, record its code and call the stop trigger, so the surface shuts
  down the normal way (registry entry removed, pending approvals denied).
- Exit code with a front end: if the surface's own shutdown reports a failure, that failure's code,
  as now; otherwise the front end's code. If the surface stops before the front end returns (stop
  request from the page, SIGTERM), do not wait for the front end's thread; return the surface's
  own code as now.
- If the front end's thread panics, write `blyte: the front end stopped unexpectedly` to `err` and
  return 1.
- `run_with_front_end` is `run` with a front end, and different signal handling: SIGTERM still sets
  `SIGNAL_STOP`; SIGINT sets a new `SIGNAL_INTERRUPT` flag instead, and `take_interrupt` returns
  true once per SIGINT (swap to false).

**Tests** (`tests/test_front_end.rs`, using `run_with_front_end_and_runner` with a fake runner as
`tests/test_serve.rs` or `tests/test_requests.rs` build one, a temporary git repository and `HOME`
as those tests set up):

1. A front end that submits `hi` through `ctx.surface.session`, waits for the `Idle` entry and
   returns 7: the call returns 7, the runner received `hi`.
2. While that front end is running, the surface's registry record exists and names a port other
   than 0; after the call returns it is gone.
3. `args.no_open` false with a front end: nothing is opened (the call takes no opener; assert the
   printed output still names the surface's address).
4. Setting `stop` while the front end blocks on a channel that is never sent to: the call returns
   within 5 s with the same code a stopped page surface returns.
5. A front end that panics: the call returns 1 and `err` holds
   `blyte: the front end stopped unexpectedly`.
6. `take_interrupt` passed in is the one the front end receives (set a flag through it, read it in
   the front end).

Run: `cargo test -p blyte --test test_front_end`, and `cargo test -p blyte --test test_serve`
unmodified.

**Commit message:** `feat: a surface can run with a front end other than the page`

### Task TF3

**Goal:** `blyte --terminal` starts a full surface with the terminal front end. Why: a terminal
surface can then publish, land, be listed, be messaged and be resumed.

**Depends on:** TF1, TF2 (both are in this worktree's base). **Siblings:** TF4 removes the old
terminal code afterwards; leave `repl.rs`, `tty_approver.rs` and `task_runner.rs` alone here.

**Files:** `crates/blyte-cli/src/main.rs`, `crates/blyte-cli/src/cli.rs` (help text only),
`crates/blyte-cli/src/surfaces_cmd.rs` (make `count_running_runs` `pub`: it is called from
another module), `crates/blyte-cli/src/serve.rs` (one new function),
`crates/blyte-cli/tests/test_e2e_cli.rs`, `crates/blyte-cli/tests/test_serve.rs`, create
`crates/blyte-cli/tests/test_terminal_surface.rs`, `docs/usage.md`, `docs/roadmap.md`,
`CHANGELOG.md` only if it has an unreleased section maintained by hand (if it is generated, leave it).

**What to build:**

- `serve::run_terminal(args: &SurfaceArgs, config: ReplConfig) -> i32`: calls
  `run_with_front_end` with a front end that runs
  `terminal_front::run_terminal_front(&ctx.surface.session, Box::new(BufReader::new(stdin)),
  &mut stdout, options)` with `input_is_terminal` from `std::io::IsTerminal` on standard input,
  `settle` 3 s, `take_interrupt` from the context, and `runs_working` calling
  `surfaces_cmd::count_running_runs(&ctx.surface.root)`.
- `main.rs`: `--terminal` builds `SurfaceArgs` and `ReplConfig` exactly as the page path does
  (`cli.converse = true`, `apply_converse_defaults`), with `no_open: true`, and exits with
  `serve::run_terminal`. `--terminal` now accepts `--port`, `--days`, `--name`, `--resume` and
  `--no-open`. `--terminal` with `--open-in` exits 2 with
  `error: --open-in cannot be used with --terminal`. A prompt or a subcommand with any surface
  flag is refused as now, with a message that no longer names `--terminal`. `main.rs` no longer
  calls `repl::run_repl`.
- Help text for `--terminal` in `cli.rs`: says it runs the surface in the terminal instead of
  opening the page.

**Tests:**

- `tests/test_terminal_surface.rs` (spawn the binary as `tests/test_serve.rs` does with
  `blyte_command()`, a temporary `HOME`, a temporary git repository as the working directory, and
  `BLYTE_NO_UPDATE_CHECK=1`; copy the helper, do not import across test files):
  1. `--terminal` with `/exit\n` piped exits 0 and prints the surface's address.
  2. `--terminal --name t1` with standard input held open: `blyte surfaces --json` (same `HOME`)
     lists a surface named `t1`; after `/exit\n` it is no longer listed.
  3. `--terminal --open-in browser` exits 2 and standard error holds
     `--open-in cannot be used with --terminal`.
  4. `--terminal --port 0 --days 3` with `/exit\n` exits 0.
- `tests/test_serve.rs`: `terminal_flag_conflicts` becomes a check that `--terminal --port` is
  accepted (exit 0 on `/exit\n`); `the_terminal_flag_runs_the_terminal_session_on_piped_input`
  keeps its name and asserts exit 0 and the surface's address instead of
  `Blyte Interactive Harness`.
- `tests/test_e2e_cli.rs`: remove `test_cli_interactive_repl_stdin_driving` and
  `the_banner_is_one_line_with_the_name` (they test the old path through the binary).
- `tests/test_open_window.rs` passes unmodified.

**Docs:** `docs/usage.md`: describe `blyte --terminal` as the same surface with the terminal as its
front end: what you can do in it, approvals with `[y/N]`, Ctrl-C and Ctrl-D, piped input, `/help`
and `/exit`, and that the page stays reachable at the printed address. `docs/roadmap.md`: remove
the bullet "A terminal surface has no requests".

Run: the full check, `python3 scripts/test-parallel.py -- --workspace --all-targets`.

**Commit message:** `feat: blyte --terminal is a full surface with the terminal as its front end`

### Task TF4

**Goal:** remove the old terminal chat, which nothing starts after TF3. Why: one kind of surface,
two front ends; no second path to keep in step.

**Depends on:** TF3.

**Files:** `crates/blyte-cli/src/repl.rs`, `crates/blyte-cli/src/tty_approver.rs` (delete),
`crates/blyte-cli/src/lib.rs`, `crates/blyte-cli/src/task_runner.rs`, and the tests that exercise
only the removed code (`tests/test_repl_commands.rs`, `tests/test_repl_model_cmd.rs`, and the parts
of `tests/test_converse.rs`, `tests/test_conversation_instructions.rs`,
`tests/test_conversation_sandbox.rs`, `tests/test_publish_tool.rs`, `tests/test_task_runner.rs`
that name `run_repl`, `run_repl_stream`, `handle_repl_command`, `render_banner` or `TtyApprover`).

**What to build:**

- Delete `repl::run_repl`, `run_repl_stream`, `handle_repl_command`, `ReplControl`, `render_banner`,
  `render_banner_to`, and anything in `repl.rs` that only they use. Keep `ReplConfig`,
  `ReplSession` and whatever `session.rs`, `serve.rs`, `task_runner.rs` and `main.rs` still call
  (`new_session_id`, `format_event`, the usage-line functions if still called).
- Delete `tty_approver.rs`. In `task_runner.rs`, a conversation started with no approver gets
  `NoApprover`; the `has_conversation` distinction goes if nothing else uses it.
- A test that covers only removed code is deleted. A test that covers kept behaviour through a
  removed function is rewritten against the kept function (`ReplSession` directly), not deleted.
  List in the final message every test deleted and every test rewritten, with the reason.

**Tests:** the full check passes; `grep -rn "run_repl\|TtyApprover\|handle_repl_command"
crates/` finds nothing.

**Commit message:** `refactor: remove the old terminal chat and its approver`
