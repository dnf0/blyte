# Running tasks

## Live surface

```bash
blyte [--port N] [--no-open] [--open-in app|browser] [--days N] [--name NAME] [--resume NAME]
```

Running bare `blyte` starts the live surface for the current git repository or non-git folder, prints `blyte: surface <name> at http://127.0.0.1:<port>/#token=<token>`, opens it unless `--no-open` is passed, and serves until `SIGINT` or `SIGTERM`. Pass `--name NAME` to set the surface name (default: the folder name), or `--resume NAME` to restart a stopped surface with its transcript (cannot be combined with `--name`). Outside a git repository, dispatches run in place with file snapshots and can be reversed with `blyte undo <id>`. It starts the surface whether or not standard input is a terminal (so it can be run under a service manager or with `< /dev/null`).

By default (`--open-in app`, or `BLYTE_OPEN_IN=app`), `blyte` and `blyte open <name>` open the surface in its own app window: a dedicated Chrome, Chromium, Microsoft Edge or Brave window with no address bar or browser tabs, launched via a one-time open code so the surface token never appears in process arguments. If none of those browsers is installed, blyte opens the surface in the default browser instead and prints on stderr: `blyte: no Chrome, Chromium, Edge or Brave found for an app window; opening in the default browser (--open-in browser stops this notice)`. Pass `--open-in browser` (or set `BLYTE_OPEN_IN=browser`) to open directly in the default browser without the notice; the flag overrides `BLYTE_OPEN_IN`.

### In the terminal (`blyte --terminal`)

```bash
blyte --terminal [--port N] [--days N] [--name NAME] [--resume NAME] [--no-open]
```

`blyte --terminal` starts the same live surface with the terminal as its front end instead of opening the page (`--open-in` cannot be used with `--terminal`). It has the full surface lifecycle: it owns its runs, combines them, can publish and land pull requests, appears in `blyte surfaces`, accepts messages from `blyte tell`, and can be resumed with `--resume`.

Type a message and press Return to talk to the surface; tool calls, replies, decisions, peer messages and turn summaries stream to standard output. Two slash commands are built in: `/help` lists the commands and `/exit` stops the surface and exits.

- **Approvals.** When the surface asks to run a command outside the sandbox, open a pull request or merge one, it prints the details and prompts `Approve once? [y/N] `. Answer `y` or `yes` to approve; anything else declines. If standard input is not a terminal, approvals are declined automatically (`approval needs a terminal: standard input is not one`). An approval can also be answered on the web page.
- **Ctrl-C and Ctrl-D.** Pressing Ctrl-C while a turn is running stops the current turn (`stopping the current turn`); pressing Ctrl-C while idle exits. Pressing Ctrl-D on a terminal stops any running turn and exits.
- **Piped input.** When standard input is piped and reaches end of file, blyte waits until the current turn, any queued messages and any dispatched runs finish and the surface has been quiet for 3 seconds, then exits (`0` on success, `1` if an error was reported).
- **The page stays reachable.** `blyte --terminal` still serves the web page at the printed `http://127.0.0.1:<port>/#token=<token>` address (and can be opened with `blyte open <name>`), showing the same live session.

### Usage page

Every running surface serves a usage page at `/usage`, linked from `Usage` in the top bar (opening in the same tab so it reuses the surface token). It reads `GET /api/usage` (authenticated with the surface token, optional `?since=<unix seconds>`, returning 404 when `BLYTE_USAGE_LOG=off`) and shows machine-wide totals, a daily cost chart, and breakdowns by surface, kind, repository, and model for the last 7 days, last 30 days, or all time. Days are UTC days and costs are in USD. Surfaces are named only on lines recorded from this version on; older lines without a surface appear under "Not from a surface".

### Listing, opening and messaging surfaces

```bash
blyte surfaces [--json] [--stopped]
blyte open <name> [--open-in app|browser]
blyte tell <name> <message> [--from LABEL]
```

- `blyte surfaces` lists running surfaces on this machine. Pass `--stopped` to list stopped surfaces of the current folder instead, or `--json` for JSON output.
- `blyte open <name>` opens a running surface's page by name. `--open-in app|browser` chooses an app window (`app`, default) or the default browser (`browser`).
- `blyte tell <name> <message>` sends a message to a running surface. `--from LABEL` sets the sender label (default `terminal`).

Inside a live surface, the conversation model uses the built-in `blyte` tool (with optional `background` and `task` fields), `surfaces`, `tell`, `publish` and `land`.

## Headless runs

```bash
blyte "<task>" --gate "<check command>" [options]
```

blyte runs in the current directory, which should be a git repository: the gate's rollback and the
run report's baseline both use git. The task is plain text; say what to change and what "done"
looks like. A long task can be passed as a file's contents: `blyte "$(cat task.md)" --gate ...`.

Additional top-level flags for headless runs (also passed internally by `blyte dispatch`):

- `--base-check`: run the verification gate once before the first model call and stop as `blocked` if it fails.
- `--base-check-dir DIR`: directory holding an untouched checkout of the base commit so the base check runs beside the model's first turns.
- `--read-root DIR` (repeatable): directory allowed for the `read` and `grep` tools.
- `--research`: research mode; periodically reminds the model to update `report.md`.
- `--claim-check`: in research mode, check prose claims in `report.md` against their cited lines.

## The gate

`--gate` (or `-g`) is the verification command. The model cannot see it as a tool: it cannot run
it, skip it or report on it. When the model says it is finished, blyte runs the gate:

- **exit 0**: the run is `verified` and blyte exits 0 (any other outcome exits 1).
- **non-zero**: the failure output goes back to the model and it tries again, up to
  `--max-gates` attempts (default 5).
- **several lines** are several steps. All steps run, and all failures are reported together.
- the gate has a 30-minute deadline per attempt; a model-issued command has 5 minutes.

With `--rollback` (the default), a failed attempt resets the working tree to the commit the run
started from (`git reset --hard` and `git clean -fd`) before the model tries again, so broken
attempts do not pile up and the model starts each attempt from known files. `--rollback=false`
keeps the tree as the model left it.

Gates take a machine-wide slot (`BLYTE_GATE_SLOTS`, defaulting to a quarter of the cores, at least 2)
so parallel runs do not saturate the machine running full test suites at once. Time spent waiting
for a slot does not count against `--max-seconds`. Research runs (`blyte dispatch --research`) and
runs with `--no-gate-slot` skip slot acquisition.

!!! warning "Start from a clean tree"
    Rollback discards uncommitted changes and untracked files, including any you made before the
    run. Commit or stash your own work first, or run blyte in its own worktree.

## Agent rules (`AGENTS.md`)

blyte appends personal rules from `~/.config/blyte/AGENTS.md` (or `$XDG_CONFIG_HOME/blyte/AGENTS.md`)
and repository rules from `AGENTS.md` after its built-in instructions for both the conversation model
and implementer/standalone runs. Read-only research runs (`--research`) and container runs do not load
these files. `AGENTS.md` is looked for in the working tree first, then in the linked worktree's main
checkout (a rules file may be untracked). External-harness skill blocks (`<!-- blyte:default -->` and
`<!-- blyte:context -->`) are stripped automatically, empty files are skipped, and files longer than
12,000 characters are truncated with a note. Implementer runs print which files they loaded
(`blyte: user rules from …` / `blyte: repository rules from …`).

## Repository configuration (`blyte.toml`)

```bash
blyte init [--force] [--print] [--no-verify] [--sandbox on|off] [--step-timeout SECONDS]
```

`blyte init` works out a repository's gate and environment settings, and proves each step in a
fresh worktree before writing `blyte.toml`. Pass `--print` to write the configuration to standard
output instead of `blyte.toml`, `--force` to overwrite an existing file, `--sandbox on|off`
(default `on`), or `--step-timeout SECONDS` for each verification step (default 600). It first extracts check commands from CI workflows
(`.github/workflows/*.yml` and `*.yaml`), stripping reporting arguments (like `--cov` and `| tee`),
or falls back to toolchain detection (Makefiles, Cargo, pyproject, package.json, go.mod). Of overlapping
pytest steps that test the same files, it keeps only the broader one. It detects
environment needs such as `UV_FROZEN = "1"` (when `uv.lock` exists) and `UV_OFFLINE = "1"` (when a
private index is configured). Unless `--no-verify` is passed, it proves each step in a detached
worktree of `HEAD` (`.wt/init-<pid>`) using the sandboxed local shell, leaving out steps broken by
the environment and flagging steps that fail on HEAD. When every step taken from CI fails on HEAD
or is left out, it verifies the checks detected from the repository and uses them if any passes.
`blyte dispatch` reads `blyte.toml` when flags are not passed. In a linked worktree with no
`blyte.toml` of its own, it falls back to the main checkout's:

```toml
# blyte.toml: how this repository's work is checked, for `blyte dispatch`.
[dispatch]
gate = """
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace --all-targets
"""
# model = "gemini-3.8-flash-high"
max_seconds = 3600
max_turns = 300
# max_cost = 8.0
# network = "on"
# fold_budget = 60000
# setup = "uv sync"   # prepares each new worktree before the implementer starts
# allow_read = ["~/.cache/some-tool"]   # extra paths the sandbox may read

# [dispatch.env]
# UV_FROZEN = "1"   # settings for every command and the gate; never credentials
```

| key | type | meaning |
|---|---|---|
| `gate` | string | the check command; several lines are several steps |
| `setup` | string | a command run once in each new dispatch worktree before the implementer starts, outside the sandbox, with `[dispatch.env]` and `BLYTE_MAIN_CHECKOUT` set; a failure ends the run as `blocked` |
| `base_check` | boolean | default `true`: unless the base tree has already passed the same gate and environment, the gate runs in a separate untouched checkout (`.wt/<id>.base`) in parallel beside the implementer's first turns, and a failure ends the run as `blocked`; set `false` (or pass `--no-base-check`) for a task meant to fix a check that already fails |
| `comments` | string | default `"gate"`: the gate starts with `blyte comments --base <sha>`, which fails on any comment the run added, and `blyte review` flags them; `"review"` flags them in review only; `"off"` does neither. Any other value is an error |
| `fix_round` | boolean | default `true`: when a verified run's fresh model review confirms fallbacks or raises concerns, run the implementer once more in the same worktree to address them and review again before writing the summary |
| `[surface] publish` | string | default `"auto"`: the surface's `publish` tool pushes a combined request's branch and opens a pull request without asking, and records a notice in the surface log; set `"ask"` to require the user's approval before pushing and opening the pull request. Any other value is an error |
| `[surface] land_check` | string | command the surface's `land` tool runs before asking the user to merge a pull request (`{pr}` is replaced by the pull request number); for example `land_check = "scripts/land.sh --check {pr}"`. If unset, `land` refuses to merge |
| `allow_read` | array of strings | extra paths the sandbox may read, for every dispatch; `~/` and `$BLYTE_MAIN_CHECKOUT/` are expanded, otherwise absolute |
| `model` | string | model identifier or provider selection |
| `max_seconds` | integer | wall-clock budget in seconds (default 3600) |
| `max_turns` | integer | maximum turn budget (default 300) |
| `max_cost` | float | maximum spend in USD |
| `fold_budget` | integer | approximate token budget for verbatim tail before folding |
| `network` | string | outbound network mode (`"on"` or `"off"`, default `"on"`) |
| `[dispatch.env]` | table | environment variables set for every command and the gate; never credentials |
| `[review] risky` | array of strings | glob patterns for paths that always trigger a fresh model review when touched by a verified run (default `[]`: no path is risky unless the repository says so) |

**Fresh model review on flagged or risky runs.** When a dispatched run finishes `verified`, blyte computes its built-in review checks and saves `.wt/<id>.checks.json`. If those checks flag anything (`files not named in the task` applies only to a task with a files section), or if any changed file matches `[review] risky`, blyte runs a fresh model review (`model_review::run`) that sees only the task and the diff and stores its result under `model_review` in `.wt/<id>.checks.json`. A clean run starts no model review. If the review raises findings, or if the review run itself fails, the failure or findings are recorded in `.wt/<id>.checks.json` and the run waits in the review queue as an exception until the user accepts it.

**One fix round on confirmed fallbacks or concerns.** When `[dispatch] fix_round` is `true` (the default) and a verified non-research run's fresh review succeeds with at least one verdict `"fallback"` or at least one concern, `blyte dispatch` runs the implementer once more in the same worktree on the same branch to replace those fallbacks with explicit errors and tests or address those concerns, then re-runs the checks and fresh review before writing `.wt/<id>.json`. If the fix round fails its gate, exhausts its budget, errors, or makes no commit, the worktree is reset to the pre-round tip, the first review's flags stand with an extra flag noting the failed round, and the run still finishes `verified`. Progress is saved in `.wt/<id>.fixround.json` so re-running `blyte dispatch <id>` after an interrupted round resumes the round without repeating the first pass.

**The base tree is checked beside the first turns.** Unless the base tree has already passed the same gate and environment, a dispatch creates an untouched checkout at `.wt/<id>.base` and runs the gate there in parallel beside the model's first turns. If a step fails (dependencies that cannot be installed, a missing service, a base commit that is already broken), the run stops as `blocked` and names the step and the end of its output. The implementer is also told never to copy, link or use a dependency environment from outside the worktree, and `blyte review` flags a run whose log shows it did: its gate may have passed in a borrowed environment, so do not accept it on the gate alone.

**A run may not add comments.** The code and its tests carry the meaning; a comment is where an implementer notes an assumption or a shortcut instead of fixing it, and nothing checks it. By default the first gate step is `blyte comments --base <sha>`: it lists every comment on a line the run added (`file:line: text`) and fails, so the implementer removes them and says what they explained in its final report. Only added lines count, in Rust, Python, JavaScript and TypeScript files. Not counted, because a tool reads them: documentation comments (`///`, `//!`, `/** */`), a `#!` first line, and directives such as `noqa`, `type: ignore`, `eslint-disable`, `@ts-expect-error` and `SAFETY:`. `blyte review` shows `comments added (N): ...` for any that remain, which is the only effect under `comments = "review"`. You can run the command yourself on a branch: `blyte comments --base origin/main`.

On macOS a dispatch holds `caffeinate -i` while it runs, so idle sleep does not stall a model call. A closed lid on battery still sleeps the machine.

The two usual forms for `setup`: `setup = "uv sync"` (a virtualenv per worktree; safe when tasks change dependencies) and `setup = "ln -s \"$BLYTE_MAIN_CHECKOUT/.venv\" .venv"` (share the main checkout's; instant, but runs that change dependencies affect each other). The sandbox must then be allowed to read the shared virtualenv: `allow_read = ["$BLYTE_MAIN_CHECKOUT/.venv"]`. If a dispatched task names existing absolute paths outside the repository and every `--allow-read` / `allow_read` root, `blyte dispatch --research` refuses to start (and other dispatches warn on stderr) unless `--no-path-check` is passed.

When `blyte dispatch` uses the gate from `blyte.toml` (not an explicit `--gate` or `--research`),
it checks whether any check commands run by the repository's CI workflows (`.github/workflows/*.yml`
and `*.yaml`) are missing from the gate. If any CI step is not covered (either in the gate or documented
in `blyte.toml` comments as deliberately left out), it warns on stderr before the run starts:

```
blyte: the gate is missing CI steps: make typecheck, make validate (run blyte init --force to refresh blyte.toml)
```

and continues the dispatch normally without modifying `blyte.toml`. When `blyte.toml` comments record steps or `setup` left out by `blyte init` (or failed on `HEAD`), `blyte dispatch` prints `blyte: the gate is partial; left out: <command> (<reason>); ...` on stderr, records `gate_left_out` in `.wt/<id>.start.json` and `.wt/<id>.report.json`, and `blyte review` flags `! gate left out: ...` under `== checks` (or refuses with exit code 2 if the gate in `blyte.toml` is empty).

## Dashboard

`blyte dashboard` serves a local web page that monitors running and recent blyte jobs across repositories:

```bash
blyte dashboard
```

On start, it prints `blyte dashboard: http://127.0.0.1:<port>` and serves until killed. The server binds to `127.0.0.1` only, and the page makes requests only to its own server; it runs strictly on this machine and makes no network calls. The page uses blyte's bundled Archivo and IBM Plex Mono fonts, under the SIL Open Font License, served locally. Pass `--open` to open the URL in your default browser automatically.

The page refreshes every 5 seconds. Running jobs come first, then jobs that finished in the last
24 hours. Each row shows the job's status, title, what it is doing now (the last tool call, "Gate
running" while its check runs, or the first line of its final message), repository, time, cost
and turns. Click a row for the task (its own section of the plan, when the prompt names a plan and
a task title), the last tool, gate failures, changed files, commits, worktree, log and verdict.
The summary strip counts running jobs, jobs and repositories in the last 24 hours, the share that
passed their check, and their cost. Selecting text in a row pauses the list's refresh until you
clear the selection, so a path can be copied.

### Statuses

| Status | Meaning |
|---|---|
| Running | The job's process is alive (for a run directory, only if that process started with the job, so a reused PID does not count) |
| Verified | The run's report says its gate passed |
| Gate failed · Out of budget · No changes | The report's outcome |
| Error | The run stopped with an error |
| Stopped | No report, and the process is gone |

### Needs attention

The **Needs attention** filter in the Jobs tab shows failed runs nobody has dealt with yet. A run is shown if and only if all of the following hold:

1. Its status is one of: `gate_failed`, `error`, `budget_exhausted`, `stopped`, or `blocked`.
2. It has no recorded verdict (`verdict` is empty or missing).
3. Its worktree still exists on disk (`worktree_exists` is not false).
4. It started within the last 3 days.
5. It is not superseded: no later run in the same repository has status `running` or `verified` with the same run id, the same `--plan` and `--plan-task`, or the same title.

### Plans

The **Plans** tab visualises each plan file that has at least one task running now. Only plans with a running task are listed.

A plan comes from:
- a run linked by `--plan <path>` and optional `--plan-task <text>`;
- a `plan: <stem>` tag;
- a plan path in the task prompt (such as a backticked path under `plans/`);
- a task file located under `docs/superpowers/plans/` or `docs/plans/` in any worktree. When a plan file is dispatched as the task without `--plan-task`, the run id names the task.

When a worktree containing the plan file has already been removed, the dashboard reads the plan file from git history. Follow-ups dispatched with the plan (via `--plan` or a `plan:` tag) that are not written in the plan file appear as "added during the work".

Tasks are drawn in lanes by area of code and columns by dependency order. Each task is coloured by its state:

| State | Meaning |
|---|---|
| Merged | The work is merged into the default branch, or its branch was deleted with an accepted or fixed verdict |
| Verified · review | The gate passed, awaiting review or merge |
| Running | A run for this task is currently executing |
| Gate failed | The verification gate failed |
| Redone | The run was reviewed with verdict `redone` |
| Ready to dispatch | The task has not been dispatched yet, and all its dependencies are merged |
| Waiting | The task has dependencies that are not yet merged |

When multiple runs match the same task, the dashboard chooses which run to display by priority:
1. running (the latest running run);
2. then merged (the latest verified and merged run);
3. then accepted or fixed (the latest run with an `accepted` or `fixed` verdict);
4. then latest.

### Tags

Every job is tagged `repo: <name>`, and `plan: <file stem>` when its prompt names a plan. Click a
tag to show only the jobs that carry it; click it again, or **Clear**, to show all. More tags come
from `blyte dispatch --tag "<text>"` (repeatable), or from a `<id>.tags.json` file (a JSON array of
strings) beside a job's log. A `<id>.verdict.json` file (`{"verdict": "accepted", "notes": "..."}`)
adds the reviewer's verdict to the details.

### What it can see

The dashboard reads files; it does not watch processes. It shows:

- **`blyte dispatch` jobs**: `<root>/.wt/<id>.start.json` and `<root>/<repo>/.wt/<id>.start.json`
  (one level below each root), with the log, report and JSON summary beside it.
- **Run directories**: `<runs-dir>/<repo>/<id>.log`, with an optional `<id>.pid`, `<id>.prompt`,
  `<id>.report.json` (blyte's `--report`) and `<id>.worktree`.
  Scripts that start blyte in the background can write these.

A plain `blyte "..."` run in a terminal writes none of these, so it does not appear; start it with
`blyte dispatch`, or write its log and `--report` into a run directory.

### Sources and configuration

By default, when neither `--root` nor `--runs-dir` is passed on the command line, `blyte dashboard` watches every repository where `blyte dispatch` has been run on this machine, plus any extra sources configured in `~/.config/blyte/dashboard.toml`:

```toml
roots = ["~/repos", "~/work"]
runs_dirs = ["~/.cache/blyte-runs"]
```

Leading `~/` paths expand to your home directory. Every dispatch records its repository in `$BLYTE_STATE_DIR/repos` (default `$XDG_STATE_HOME/blyte/repos` or `~/.local/state/blyte/repos`), so the dashboard finds all of them from any folder without needing to be started in the repository.

You can also pass sources explicitly:
- `--root <DIR>` (repeatable): directories containing repositories or `.wt` worktree folders.
- `--runs-dir <DIR>` (repeatable): directories containing `<repo>/<id>.log` run logs.
- `--hours <N>` (default 24): how many hours back to display finished or stopped jobs.
- `--port <N>` (default 7171): port to listen on; pass `0` to have the OS choose a free port.

## Budgets

| flag | default | stops the run when |
|---|---|---|
| `--max-turns N` | 25 | the model has taken N turns |
| `--max-gates N` | 5 | the gate has failed N times |
| `--max-seconds N` | none | N seconds of wall-clock time have passed; blyte stops itself and reports. The run stops, with a report, at most 30 s after the budget even if a model call or command never returns |
| `--max-cost USD` | none | list-price spend reaches USD (priced for `gemini-3.8-flash`, `gemini-4-hydrogen`, `gemini-4-neon`, `gemini-4-argon` and `gemini-4-carbon`; refused for a model with no known price) |

A run that hits a budget ends with outcome `budget_exhausted`.

## Context

`--context folded` (the default) keeps the prompt append-only so the provider's cache keeps
working, and folds the oldest turns into a digest once the verbatim part passes
`--fold-budget` tokens (default 48,000). `--context conversational` keeps everything, as a control.
For a local model with a small context, lower the budget: `--fold-budget 16000`.

## In a container

```bash
blyte "make the migration idempotent" --gate "pytest tests/test_migrations.py" \
  --container my-dev --container-workdir /app
```

With `--container <id>`, every command and file operation runs inside that running container, in
`--container-workdir` (default `/workspace`), through one persistent `docker exec` session.
Container commands never inherit the host's environment. The host sandbox does not apply: isolate
the container itself (its network, mounts and user).

## Reports

`--report path.json` writes a JSON record when the run exits, whatever the outcome: outcome, turns,
cost, per-call token usage, where the time went, gate failures and the security settings. See
[Run reports](reports.md).

## Driving blyte from another agent

blyte is built to be dispatched: one task per run, in its own worktree, with a gate and a report,
reviewed and merged by whoever dispatched it. [blyte as your implementer](workflow.md)
describes the pattern, `blyte dispatch` and `blyte review`, and the Claude Code skill.
`--plan <path>` and `--plan-task <text>` record which plan task the dispatch implements, so the
dashboard can show plans. When both `--plan` and `--plan-task` are passed, `<task_file>` may be
omitted and blyte extracts the task from the plan file. `--request ID` links a dispatch to a
request for `blyte combine`, and `--surface ID` records which surface started it.

To inspect or wait for running dispatches:

```bash
blyte status <id> [--json]
blyte wait <ids...> [--any] [--timeout SECONDS]
```

- `blyte status <id>` shows what a dispatch is doing; pass `--json` for JSON output.
- `blyte wait <ids...>` waits until all listed runs finish, or until the first finishes with `--any`. `--timeout SECONDS` gives up after that many seconds with exit code 2 (default 280).

### Recording a verdict

Record your verdict after reviewing a run with `blyte review <id> --verdict <accepted|fixed|redone> [--notes <text>]`. This writes `<root>/.wt/<id>.verdict.json`, which `blyte dashboard` displays beside the run. Recording the verdict removes the worktree only when the clean rules allow it (in practice: `redone`, or the work is already merged); otherwise it prints `worktree .wt/<id> kept until wip/<id> is merged` (for `accepted`/`fixed`). A worktree with uncommitted changes is kept. It works even after the worktree has been removed. Without `--verdict`, `blyte review` flags commands that may have changed things outside the worktree under `== host commands`, and reads of other terminals or files outside the repository under `== reads outside the repository`.

For an implementation run, `== checks` also flags lines the run added that look like a fallback
(`possible fallbacks added (N): ...`): `unwrap_or`, `unwrap_or_default` and `unwrap_or_else` in Rust; an
`except` that only passes, `.get(key, default)` and `or <literal>` in Python; `??`, `|| <literal>` and an
empty `catch` in JavaScript and TypeScript; `|| true` and `${VAR:-default}` in shell and YAML. Test files
are left out. The flag is a prompt to read each line against the task, not a failure. Each review also
saves what it flagged to `<root>/.wt/<id>.checks.json` (`ts`, `flags` as printed, and every fallback
finding with its file, line and pattern), so flags can be counted against verdicts after `blyte clean` has
removed the worktree.

`blyte review <id> --model-review` (a trial) asks the implementer model for a first review of the diff
against the task. It cannot be combined with `--verdict`: the verdict is yours.

### Listing plan tasks (`blyte plan`)

```bash
blyte plan <path/to/plan.md> [--json]
```

`blyte plan` lists each task in a plan file with its current state (`merged`, `review`, `running`, `dead`, `ready`, or `waiting`) worked out from `.wt/` and git. For every ready task whose dependencies are merged, it prints the exact `blyte dispatch` command to implement it, checked against the plan headings. Pass `--json` to output the task statuses as JSON.

### Combining a request's runs (`blyte combine`)

```bash
blyte combine <request>
```

`blyte combine` cherry-picks the passed runs belonging to `<request>` onto branch `blyte/<request>` and runs the repository's check.

### In-place runs and undo (`blyte undo`)

```bash
blyte undo <id>
```

Outside a git repository, `blyte dispatch` runs in place using a folder lock and file snapshots rather than creating a git worktree. No gate is required; an ungated run exits 0 with outcome `finished`. `blyte undo <id>` restores the folder to its snapshot before run `<id>`.

### Direct edits (`blyte edit-start`, `blyte edit-finish`)

```bash
blyte edit-start <id> --task TEXT [--base REV]
blyte edit-finish <id> [--request ID] [--surface ID] [--message TEXT]
```

Hidden commands used for a scoped direct edit in its own worktree (`.wt/<id>`, branch `wip/<id>`). `blyte edit-start` creates the worktree from `--base` (default `HEAD`) and records `--task`; `blyte edit-finish` commits uncommitted changes (using `--message` when given), runs the gate and fresh model review, and records the run under `--request` and `--surface` when given.

### Installing the skill (`blyte skill`)

```bash
blyte skill install [--project] [--force] [--no-default] [--no-statusline] [--no-autocompact] [--harness claude|codex|all] [--model ID]
blyte skill uninstall [--project] [--harness claude|codex|all]
blyte skill print
```

- `blyte skill install` installs the implementer skill for `--harness` (`claude`, `codex` or `all`, default `claude`). Pass `--project` to install into the repository instead of the personal config directory, `--force` to overwrite a modified skill, `--no-default` to skip adding the default delegation block, `--no-statusline` to skip setting the status line, `--no-autocompact` to skip setting the auto-compact window, or `--model ID` to write the default implementer model to the env file.
- `blyte skill uninstall` removes the installed skill and its delegation block.
- `blyte skill print` writes the skill markdown to standard output.

### Inspecting model instructions (`blyte instructions`)

```bash
blyte instructions [--default-process] [--one-shot] [--dispatch-tool] [--sandbox on|off]
```

Hidden command that prints the instructions given to the conversation model. `--default-process` prints the built-in default process and cannot be combined with `--one-shot` or `--dispatch-tool`. `--one-shot` shows instructions for a one-shot run, `--dispatch-tool` shows instructions for `--dispatch-cmd` mode, and `--sandbox on|off` selects the sandbox mode.

### Costs and status line (`blyte cost`, `blyte statusline`)

```bash
blyte cost [--session ID] [--by-session] [--since UNIX_SECS] [--repo PATH] [--json]
blyte statusline [--after COMMAND]
```

- `blyte cost` prints conversation model and implementer costs in USD. Filter by `--session ID`, `--since UNIX_SECS`, or `--repo PATH`; pass `--by-session` to break down totals by session id, or `--json` for JSON output.
- `blyte statusline` prints the status line with blyte costs in USD. Pass `--after COMMAND` to run a command for the base line first (5 s timeout; override in milliseconds with `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS`).

### Updating blyte (`blyte update`)

```bash
blyte update [--check | --rollback]
```

`blyte update` replaces the binary with the latest release and keeps the previous binary as `blyte.prev`. Pass `--check` to print the installed and latest versions without updating, or `--rollback` to swap back to `blyte.prev` (`--check` and `--rollback` cannot be combined).

## Cleaning finished worktrees (`blyte clean`)

Finished dispatches leave their worktree at `.wt/<id>` and branch `wip/<id>`. Worktrees are cleaned up automatically on review and at the start of new dispatches, or on demand with `blyte clean`:

```bash
blyte clean [--dry-run] [--older-than DAYS] [--all]
```

`blyte clean` inspects `.wt/<id>` directories with a corresponding `.wt/<id>.start.json`. A worktree is removable when the run is finished (no live process, or a `.wt/<id>.json` summary exists) and one of:
1. its work is on the default branch (`merged`), on the branch the run was dispatched from (`--base`) (`merged into <base>`), or merged through a follow-up run (`merged through <child>`);
2. it was discarded: the verdict is `redone` (`verdict redone`), or the outcome in `.wt/<id>.json` is `no_changes` (`no changes`);
3. it is a research run (`research: true`) and its report was copied out (`.wt/<id>.report.md` exists) (`research report`);
4. it finished more than `--older-than` days ago (default 14), by the summary file's mtime (`finished over N days ago`).

A verdict of `accepted` or `fixed` on its own no longer makes a worktree removable; the kept reason for such a run is `not merged yet`. A worktree with uncommitted changes (`git status --porcelain` not empty) is never removed, and is reported as kept (`kept .wt/<id> (uncommitted changes)`). Research scratch directories are removed directly; git worktrees are removed with `git worktree remove` (without `--force`) and `git worktree prune`. The run's record files (`.wt/<id>.log`, `.report.json`, `.json`, `.start.json`, `.verdict.json`, `.report.md`) are never removed.

The default branch is `origin/HEAD`'s target, else `main`, else `master`. In all default branch checks, `origin/<default>` counts alongside the local default branch, so runs merged upstream are detected even if local main has not been pulled.

`blyte clean` checks whether a run's work is merged in this order:
1. **Ancestor check**: `git merge-base --is-ancestor <tip> <default>` or `<origin/<default>>` succeeds (`merged`).
2. **Cherry-pick record**: every commit in `<default>..<tip>` has its SHA recorded in a `(cherry picked from commit <sha>)` trailer on the default branch, `origin/<default>`, or base branch (`merged`). This detects squash merges and cherry-picks where commit SHAs changed. When combining runs manually, use `git cherry-pick -x` so git appends these trailers.
3. **Base branch**: if dispatched from `--base`, the run's tip is an ancestor of the base branch or its remote tracking branch (`merged into <base>`).
4. **Merged through a follow-up**: a child run was dispatched with `base: wip/<id>` (or inferred from git when a `wip/*` branch contains this run's tip without an explicit `base:`), and that child run is merged (`merged through <child>`). A child run counts as merged if its tip is merged, or if its worktree is gone and it has an `accepted` or `fixed` verdict or verified status.
5. **Git cherry** (explicit clean only): every commit `git cherry <default> <branch>` (and `origin/<default>`) lists is marked `-` (`merged`).
6. **Merge tree** (explicit clean only): merging it would change nothing: `git merge-tree --write-tree <default> <branch>` exits 0 and the tree id matches the target tree (`merged`).
7. **History walk** (explicit clean only): walks first-parent commits on the default branch, `origin/<default>`, and base branches (up to 20 commits touching the modified files since the run started), testing with `git merge-tree` whether the run's diff was merged into history (`merged` or `merged into <base>`).
8. **Squash-merge subjects**: every commit's subject on `<branch>` appears as a whole line in the messages of `<default>`'s (or `origin/<default>`'s, or base branch's) commits since the branch forked (`merged` or `merged into <base>`).

Branches are deleted only when merged; `--older-than` never deletes a branch.

- `--dry-run`: shows what would be removed and deleted without making any changes.
- `--older-than DAYS`: worktrees older than this many days are removable without a verdict (default 14).
- `--all`: cleans every repository in the registry (`~/.local/state/blyte/repos`).

`blyte clean` also considers linked session worktrees inside the repository at `.wt/<name>` (with no `<name>.start.json`) and `.claude/worktrees/<name>`. It removes a session worktree and deletes its local branch when its branch (or detached commit) is merged, its working tree is clean, it holds no dispatched runs (`<worktree>/.wt/*.start.json`), no running process has its working directory inside it (`lsof -a -d cwd -Fn`), and both `index` and `HEAD` in its git admin folder are more than 7 days old. Worktrees outside the repository (such as sibling worktrees) whose work is merged and working tree is clean continue to be reported with their `git worktree remove` commands without being removed automatically.

Before creating a new worktree, `blyte dispatch` (except for `--research`) quietly cleans the repository. To avoid delaying dispatches, this clean uses only the cheap checks (ancestor check, cherry-pick record, squash-merge subjects, follow-ups through those, and the redone, no changes, research report, and age rules; no `merge-tree` or history walk) and stops after 1 s. It prints `blyte: removed N finished worktrees (X GB)` on stderr only if worktrees were removed. `blyte review --verdict` runs the same quick clean over the repository after handling the reviewed run. A squash merge on GitHub is seen once the default branch has been fetched or pulled.

## Research

Read-only investigations ("how does X work", "what would break if Y") save model usage when blyte
does the reading and writes a report. Run them as a dispatch with `--research`:

```bash
blyte dispatch Q1 question.md --research [--report-to <path>]
```

### Asking a good question

A research run is fast and reliable while its prompt stays small. On 19 runs measured on 2026-11-18,
waiting for the model was 90% or more of the time in 15; narrow questions finished in 3 to 10 minutes
for USD 0.20 to 0.50, and questions that made the run read a whole repository took the full 30 minutes
for USD 3 to 6, and two of three failed. So ask one subsystem or page per run (about ten files or
fewer), run the parts in parallel, and give a second round the verified reports of the first.

blyte checks the question before it starts a research run:

- **The brief.** The question needs four headed sections: `Objective`, `Start from`, `Out of scope`
  and `Answer format` (any heading level; case does not matter). Dispatch warns, naming each missing
  section, and starts the run anyway: the format is borrowed from published practice and has not yet
  been measured on blyte. `blyte dispatch <id> --research` with no question prints a template.
- **Inputs.** A question that names a Markdown file starting with `> **Not verified.**` (a report from
  a run that did not pass) is refused, with the file's path.

`--no-brief-check` hides the warning and allows the unverified report, for example to ask a run to
check it.

A research run can be reviewed after its worktree is removed (which happens once its report is copied
out): `blyte review` then reads the saved `.wt/<id>.*` files and prints `(worktree removed)` under the
sections that need the worktree. Its start record (`.wt/<id>.start.json`) lists the brief sections the
question lacked in `brief_missing`, so runs with and without a full brief can be compared.

`blyte review` adds two flags for research runs, under `== checks`:

- `broad research run: N of M turns had prompts over 100K tokens`, when 10 or more turns did;
- `ran out of budget: split the question; files read by directory: ...`, when the run ended
  `budget_exhausted`, listing up to eight directories with the number of files read in each.

In research mode, blyte runs in an isolated scratch repository under `.wt/<id>` instead of creating
a worktree of the repository. The dispatch passes `--read-root <repository root>` to the child run,
allowing the `read` and `grep` tools to inspect the repository by absolute path while writing remains
strictly sealed to the scratch workspace. The task prompt directs the model to read the code under the repository root
by absolute path and write findings to `report.md`. The gate is `test -s report.md`, verifying that a
non-empty report was written, followed by a quote check that blyte runs itself:
- every cited `path:N` or `path:N-M` must name an existing file (paths resolve against the
  workspace, each read root and its parent, then as a suffix of a tracked file) and lines inside it;
- a fenced code block whose preceding line (or first-line comment) cites `path:N-M` must be copied
  from those lines, give or take 5: a line starting with a line number (`   245\t...`) must equal
  that line, and `...` may stand for omitted code. A preceding line that only names a file
  (`` In `src/x.py`: ``, `` `x.toml` (lines 3-8) ``) cites it, as the whole file without lines, and
  `In line 415:` refers to the file cited last;
- a code block with no citation fails if it is tagged with a language or its lines are numbered.
  Blocks tagged `proposed`, `diff` or `patch`, commands and output (`bash`, `sh`, `console`,
  `text`, `output`, ...) and untagged plain blocks are not checked;
- a cited source file (`.py`, `.rs`, `.tf`, ...) must exist even when given without a directory;
- every code-like identifier in a backticked span in prose (containing `_`, an inner capital, `.`
  between identifiers, or followed by `(`) must appear in the task or a tool result the run saw;
- a source path named in prose must exist or have appeared in something the run read, unless the
  same line says the file is new, added, to be created or missing;
- a pull request or issue number (`#123`) and a commit id cited in prose must have appeared in the
  task, a file or command output the run saw.

Ten turns before the budget ends, the run is told to write `report.md`; from then on every tool
except `write` and `edit` is closed until `report.md` has changed. If the run does not end
`verified`, the copies of its report (`.wt/<id>.report.md` and `--report-to`) start with a
`> **Not verified.**` line naming the outcome, so an unfinished draft cannot pass for a finished
report.

To quote code without retyping it, the model writes `<<quote /absolute/path:N-M>>` (or `:N` for one
line) alone on a line of `report.md`. blyte replaces it with a citation and a fenced block holding those
lines (at most 200 per directive), so the quote is exact. A directive that cannot be expanded stays in
the text and is reported.

A failed check is a failed gate: the model gets the list of mismatches and fixes the report. After
the quote check passes, blyte also runs a model claim check on `report.md` (unless
`--no-claim-check` is passed to `blyte dispatch`), verifying each prose claim against the file and
lines it cites (`supported`, `contradicted`, or `not_enough_evidence`). If any claim is
contradicted, the gate fails once so the model gets one fix round to correct the claim, cite the
supporting lines, or remove it; any claims still contradicted after that round are kept on the
report instead of failing the gate again. If a run stops early without passing the gate, blyte
still runs the quote and claim checks on `report.md` and `blyte review` shows the results (including
the `claim check: N checked, K contradicted, ...` summary, up to 5 contradicted claims with the
checker's reason, and a `! claim check: K contradicted claims` flag under `== checks`).
So that there is time for it, the main loop of a research run stops a reserve before the time budget (a
tenth of it, at most 180 s) and the claim check may use the rest. When even that is not enough, the
report records `claim_check_skipped` with how many batches were checked.
Research runs fold their context at 180K tokens instead of 48K (unless `--fold-budget` is given), so
the code the model read is still in context when it writes the report; most research runs never fold. Paths given with
`--allow-read` (or `[dispatch] allow_read`) are read roots too, for every dispatch. When finished, the report is copied to `.wt/<id>.report.md` (and to
`--report-to` when given), and `blyte review <id>` displays its contents. Research runs default to
300 turns and 30 minutes (ignoring `blyte.toml`'s budget, though explicit `--max-turns` and
`--max-seconds` flags still win).
