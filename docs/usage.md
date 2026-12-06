# Running tasks

## Live surface

```bash
blyte [--port N] [--no-open] [--open-in app|browser] [--days N] [--name NAME] [--resume NAME]
```

Running bare `blyte` starts the live web surface for the current git repository or plain folder, prints `blyte: surface <name> at http://127.0.0.1:<port>/#token=<token>`, opens it unless `--no-open` is passed, and serves until `SIGINT` or `SIGTERM`. Pass `--name NAME` to name the surface (default: the folder name), or `--resume NAME` to restart a stopped surface with its previous transcript (cannot be combined with `--name`). Outside a git repository, dispatches edit in place with file snapshots reversible via `blyte undo <id>`. It starts whether or not standard input is a terminal (suitable for service managers or `< /dev/null`).

By default (`--open-in app`, or `BLYTE_OPEN_IN=app`), `blyte` and `blyte open <name>` open the surface in a dedicated Chrome, Chromium, Microsoft Edge, or Brave app window with no address bar or browser tabs, launched via a one-time open code so the surface token never appears in process arguments. If none of those browsers is found, `blyte` falls back to the default browser with a notice on stderr. Pass `--open-in browser` (or `BLYTE_OPEN_IN=browser`) to open in the default browser directly.

Inside the web surface:

- **Live SSE streaming & `! <cmd>` shell mode:** Model turns stream live over Server-Sent Events. Prefixing the composer with `!` executes the command directly in the repository root, appends redacted output to the transcript and conversation context, and automatically wakes the model to respond.
- **Command Palette (`Cmd+K` / `Ctrl+K`):** Keyboard access to tabs, models, effort levels, running surfaces, live run logs, and reloads.
- **Context-window popover:** Click the top-bar context ring to inspect active tokens, fold budget, active/folded messages, MCP tool count, prompt cache hit rate (`% cached`), last/average TTFT latency, model, effort, and **Reset context** (clears model context while keeping scrollback).
- **Live run log drawer & `N running` pill:** Active background runs surface a conditional `N running` pill in the top bar; clicking it (or **View live log** on any running item in `Runs`) opens a tailing drawer with live output, active tool, gate status, and a jump to `Review` when done.
- **Review diffstat/model/cost strip:** Every `Review` item displays its diffstat (`+N -M`), model, and USD cost inline.
- **Surface Switcher:** Switch between surfaces, stop any surface (automatically redirecting to another running surface if you stop the current one), or click **`Reload all stale`** after upgrading or rebuilding `blyte`.

### In the terminal (`blyte --terminal`)

```bash
blyte --terminal [--port N] [--days N] [--name NAME] [--resume NAME] [--no-open]
```

`blyte --terminal` runs the same live surface with the terminal as its front end (`--open-in` cannot be combined with `--terminal`). It shares the full surface lifecycle: owns runs, combines them, publishes and lands PRs, appears in `blyte surfaces`, receives `blyte tell` messages, and resumes with `--resume`.

Type a message and press Return; tool calls, replies, decisions, peer messages, and turn summaries stream to stdout. Built-in slash commands: `/help` and `/exit`.

- **Approvals:** Unsandboxed commands, PR publishing (when `publish = "ask"`), and landing prompt `Approve once? [y/N] `. Non-interactive stdin automatically declines approval requests. Approvals can also be answered on the web page.
- **Ctrl-C and Ctrl-D:** `Ctrl-C` during a turn stops the turn; `Ctrl-C` while idle exits. `Ctrl-D` stops any running turn and exits.
- **Piped input:** At EOF on piped stdin, `blyte` waits until the current turn, queued messages, and dispatched runs finish and the surface is quiet for 3 seconds, then exits (`0` on success, `1` on error).
- **The web page stays reachable:** `blyte --terminal` still serves the web surface at the printed URL (openable via `blyte open <name>`).

### Usage page

Every running surface serves `/usage`, linked from **Usage** in the top bar (opening in the same tab to reuse the surface token). It reads `GET /api/usage` (authenticated with the surface token, optional `?since=<unix seconds>`, returning 404 when `BLYTE_USAGE_LOG=off`) and displays machine-wide totals, a daily USD cost chart, and breakdowns by surface, kind, repository, and model for the last 7 days, last 30 days, or all time (UTC days).

### Managing surfaces (`surfaces`, `open`, `tell`, `reload`, `stop`, `rebuild`)

```bash
blyte surfaces [--json] [--stopped]
blyte open <name> [--open-in app|browser]
blyte tell <name> <message> [--from LABEL]
blyte reload [NAME | --all]
blyte stop [NAME | --all] [--force]
blyte rebuild [--reload]
```

- `blyte surfaces` lists running surfaces on this machine (`--stopped` lists stopped surfaces for the current folder; `--json` outputs JSON).
- `blyte open <name>` opens a running surface's page by name (`--open-in app|browser`).
- `blyte tell <name> <message>` sends a message to a running surface (`--from LABEL`, default `terminal`).
- `blyte reload` gracefully reloads the current folder's running surface, a named surface, or every running surface with `--all`.
- `blyte stop` stops the current folder's surface, a named surface, or `--all`. Pass `--force` to stop even while a model turn is in progress.
- `blyte rebuild` reinstalls `blyte` from the current workspace checkout via Cargo; add `--reload` (`blyte rebuild --reload`) to gracefully reload every stale running surface once installation finishes.

Inside a live surface, the conversation model uses the built-in `blyte` tool (with optional `background` and `task` fields), `surfaces`, `tell`, `publish`, and `land`.

### Provider health checks and `[[surface.auth_checks]]`

When a surface starts, `blyte` runs **non-LLM provider health checks** to validate credentials and provider reachability without spending tokens. If a check fails, the surface displays an alert banner with the failing check, remediation command, and **Re-authenticate**, **Copy**, and **Re-check** controls.

You can add custom CLI authentication checks (such as AWS SSO or `gcloud`) in `blyte.toml` under `[[surface.auth_checks]]` or globally in `~/.config/blyte/auth-checks.toml` (or `$XDG_CONFIG_HOME/blyte/auth-checks.toml`):

```toml
[[surface.auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity"
login = "aws sso login"
timeout_secs = 15

[[surface.auth_checks]]
name = "Google Cloud"
check = "gcloud auth application-default print-access-token"
login = "gcloud auth application-default login"
```

Each entry takes `name`, `check` (shell command exiting `0` when authenticated), `login` (remediation command shown in the banner), and optional `timeout_secs` (defaults to `15`, clamped to `1..=60`).

## Integrations: web tools and MCP

### Built-in web tools (`web_fetch` and `web_search`)

`blyte` includes built-in, SSRF-safe, zero-API-key `web_fetch` and `web_search` tools for the live surface. They block private, loopback, and link-local addresses and require no search provider keys.

- Enabled by default (`[surface] web = true` in `blyte.toml`).
- Toggle on or off per surface from the **Integrations** panel in the top bar, or disable per repository with `[surface] web = false`.

### MCP servers (`blyte mcp`)

`blyte` connects natively to Model Context Protocol (MCP) servers over **stdio** or **Streamable HTTP** (with **OAuth 2.1 PKCE** support). Servers are loaded from `~/.config/blyte/mcp.json` (user-level) and `.mcp.json` (project-level), and can be managed from the surface's **Integrations** panel — which includes one-click **Notion** and **Slack** presets — or from the CLI:

```bash
blyte mcp list [--json]
blyte mcp add <name> <url-or-command> [options] [-- ARGS...]
blyte mcp remove <name>
blyte mcp auth <name> [--no-open]
blyte mcp logout <name>
```

Useful `blyte mcp add` options:

- `--transport http|stdio`: inferred automatically from URL vs. command when omitted.
- `--header KEY=VAL` (repeatable): HTTP headers for remote servers.
- `--env KEY=VAL` (repeatable): environment variables for stdio servers.
- `--approval read_only|auto|ask`: tool approval policy (default `read_only`, which auto-approves read-only tools and asks before mutations).
- `--replace`: overwrite an existing server with the same name.
- `--client-id ID`, `--client-secret SECRET`, `--callback-port PORT`, `--scope SCOPE`: OAuth 2.1 client settings for non-DCR remote servers such as Slack (supports `${ENV_VAR}` expansion).

Runtime highlights:

- **Deferred tool schema loading:** MCP tool names are catalogued compactly and full JSON schemas load on demand when the model activates a tool, keeping conversation context lean.
- **Per-tool `Always allow`:** When a mutating MCP tool triggers an approval prompt in chat, clicking **Always allow this tool** records that server/tool approval permanently in `~/.config/blyte/mcp-trust.json`.

## Headless runs

```bash
blyte "<task>" --gate "<check command>" [options]
```

`blyte` runs in the current directory (ideally a git repository, since rollback and run-report baselines use git). The task is plain text; pass a file with `blyte "$(cat task.md)" --gate ...`.

Additional top-level flags for headless runs (also passed internally by `blyte dispatch`):

- `--base-check`: run the verification gate once before the first model call and stop as `blocked` if it fails.
- `--base-check-dir DIR`: directory holding an untouched checkout of the base commit so the base check runs beside the model's first turns.
- `--read-root DIR` (repeatable): directory allowed for the `read` and `grep` tools.
- `--research`: research mode; periodically reminds the model to update `report.md`.
- `--claim-check`: in research mode, verify prose claims in `report.md` against their cited lines.

## The gate

`--gate` (or `-g`) is the sealed verification command. The model cannot invoke it as a tool, skip it, or self-grade against it. When the model finishes, `blyte` runs the gate:

- **exit 0:** the run is `verified` and `blyte` exits `0` (any other outcome exits `1`).
- **non-zero:** failure output goes back to the model and it tries again, up to `--max-gates` attempts (default `5`).
- **several lines:** each line is a step; all steps run and all failures return together.
- **timeouts:** 30 minutes per gate attempt; 5 minutes per model shell command.

With `--rollback` (default), a failed attempt resets the working tree (`git reset --hard` and `git clean -fd`) before the model tries again so broken attempts do not accumulate. Pass `--rollback=false` to keep the tree as left.

Gates acquire a machine-wide slot (`BLYTE_GATE_SLOTS`, defaulting to a quarter of CPU cores, minimum 2) so parallel runs do not saturate the machine running full test suites simultaneously. Slot wait time does not count against `--max-seconds`. Research runs and `--no-gate-slot` skip slot acquisition.

!!! warning "Start from a clean tree"
    Rollback discards uncommitted changes and untracked files, including any you made before the run. Commit or stash your own work first, or run `blyte` in its own worktree.

## Agent rules (`AGENTS.md`) and prompt ablation

`blyte` standardises custom instructions on `AGENTS.md`: it appends personal rules from `~/.config/blyte/AGENTS.md` (or `$XDG_CONFIG_HOME/blyte/AGENTS.md`) and repository rules from `AGENTS.md` after its built-in instructions for both the conversation model and implementer/standalone runs.

- Read-only research runs (`--research`) and container runs do not load `AGENTS.md`.
- Repository `AGENTS.md` is searched in the working tree first, then in a linked worktree's main checkout (it may be untracked).
- External-harness skill blocks (`<!-- blyte:default -->` and `<!-- blyte:context -->`) are stripped automatically, empty files are skipped, and files over 12,000 characters are truncated with a note.
- Implementer runs log loaded files (`blyte: user rules from …` / `blyte: repository rules from …`).

To ablate or replace `blyte`'s built-in `process.md` workflow instructions on the conversation surface, set `[surface] include_default_process = false` in `blyte.toml`. Your `AGENTS.md` files then govern the conversation model's process directly without the built-in workflow rules.

## Layered configuration (`config.toml`, `blyte.toml`, `--config`)

`blyte` does not require a `blyte.toml` in every repository. Configuration is loaded and merged across three TOML layers (lowest to highest precedence), with CLI flags always winning on top:

| precedence | layer | source | when missing |
|---|---|---|---|
| 1 (lowest) | User global defaults | `$XDG_CONFIG_HOME/blyte/config.toml` (fallback `~/.config/blyte/config.toml`) | Optional (ignored) |
| 2 | Repository config | `<repo_root>/blyte.toml` (falls back to main checkout in linked worktrees) | Optional (ignored) |
| 3 | Explicit caller config | `--config <PATH>` or `BLYTE_CONFIG` (`--config` wins over `BLYTE_CONFIG`) | Fails fast naming the path |
| 4 (highest) | CLI flags | `--gate`, `--model`, `--yolo`, etc. | — |

Layers merge field-by-field without clobbering omitted settings:

- Scalar, enum, and boolean keys (`model`, `yolo`, `web`, `include_default_process`, `fix_round`, `publish`, etc.) set in `~/.config/blyte/config.toml` stay active when `<repo>/blyte.toml` omits them.
- `[dispatch.env]` merges key-by-key (higher layer overrides matching keys).
- `[dispatch] allow_read` and `[review] risky` append and deduplicate in precedence order.
- `[[surface.auth_checks]]` merges across legacy `~/.config/blyte/auth-checks.toml`, user `config.toml`, repo `blyte.toml`, and `--config` (deduplicated by case-insensitive `name`, higher layer winning).
- Invalid TOML in any layer fails fast naming the offending file.
- Programmatic callers can run `blyte --config /path/to/config.toml dispatch ...` (or set `BLYTE_CONFIG`) against a repository with no `blyte.toml` without creating or modifying files in the target repository. `--config` is preserved across live reloads (`blyte reload` / `POST /api/reload`), while dispatched implementers cannot override the sealed gate.

```bash
blyte init [--force] [--print] [--no-verify] [--sandbox on|off] [--step-timeout SECONDS]
```

`blyte init` derives a repository's gate and environment settings and proves each step in a detached worktree (`.wt/init-<pid>`) before writing `blyte.toml`. Pass `--print` to write to stdout, `--force` to overwrite an existing file, `--no-verify` to skip proving on `HEAD`, `--sandbox on|off` (default `on`), or `--step-timeout SECONDS` (default `600`). It parses CI workflows (`.github/workflows/*.yml`, `*.yaml`), strips reporting flags (like `--cov` and `| tee`), deduplicates overlapping pytest steps, detects environment needs (such as `UV_FROZEN = "1"` and `UV_OFFLINE = "1"`), and falls back to toolchain detection (Makefiles, Cargo, pyproject, package.json, go.mod) when needed.

`blyte dispatch` and live surfaces read the merged config when flags are omitted (falling back from a linked worktree to the main checkout for `blyte.toml`):

```toml
# blyte.toml: how this repository's work is checked, for `blyte dispatch`.
[dispatch]
gate = """
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test --workspace --all-targets
"""
# model = "vertex/gemini-2.5-pro"
# max_seconds = 3600   # optional wall-clock cap (unlimited by default)
# max_turns = 300      # optional turn cap (unlimited by default)
# max_cost = 8.0
# network = "on"
# fold_budget = 60000
# setup = "uv sync"   # prepares each new worktree before the implementer starts
# allow_read = ["~/.cache/some-tool"]   # extra paths the sandbox may read

# [dispatch.env]
# UV_FROZEN = "1"   # settings for every command and the gate; never credentials

[surface]
# publish = "auto"                 # or "ask"
# land_check = "gh pr checks {pr} --watch"
# web = true                       # built-in SSRF-safe web_fetch & web_search
# include_default_process = true   # set false for prompt ablation / custom AGENTS.md process

# [[surface.auth_checks]]
# name = "AWS SSO"
# check = "aws sts get-caller-identity"
# login = "aws sso login"
```

| key | type | meaning |
|---|---|---|
| `[dispatch] gate` | string | verification command; multiple lines run as multiple steps |
| `[dispatch] setup` | string | runs once in each new dispatch worktree before the implementer starts, outside the sandbox, with `[dispatch.env]` and `BLYTE_MAIN_CHECKOUT` set; failure ends the run as `blocked` |
| `[dispatch] base_check` | boolean | default `true`: checks the untouched base commit in `.wt/<id>.base` alongside the first turns unless that tree already passed; failure ends the run as `blocked` |
| `[dispatch] comments` | string | default `"gate"`: prepends `blyte comments --base <sha>` to the gate and flags comments in review; `"review"` flags in review only; `"off"` disables both |
| `[dispatch] fix_round` | boolean | default `true`: runs the implementer once more in the same worktree if fresh model review confirms fallbacks or raises concerns |
| `[dispatch] allow_read` | array of strings | extra paths the sandbox may read (`~/` and `$BLYTE_MAIN_CHECKOUT/` expand; otherwise absolute) |
| `[dispatch] model` | string | model identifier or provider selection |
| `[dispatch] max_seconds` | integer | optional wall-clock budget in seconds (unlimited by default) |
| `[dispatch] max_turns` | integer | optional turn budget (unlimited by default) |
| `[dispatch] max_cost` | float | optional maximum spend in USD (default `25` in dispatch) |
| `[dispatch] fold_budget` | integer | approximate token budget for verbatim tail before folding |
| `[dispatch] network` | string | outbound network mode (`"on"` or `"off"`, default `"on"`) |
| `[dispatch.env]` | table | environment variables for every command and the gate; never credentials |
| `[review] risky` | array of strings | glob patterns for paths that always trigger a fresh model review when modified (default `[]`) |
| `[surface] publish` | string | default `"auto"`: push and open PR without prompting; `"ask"` requires approval first |
| `[surface] land_check` | string | command run before prompting to land a PR (`{pr}` expands to PR number); required for `land` |
| `[surface] web` | boolean | default `true`: enables built-in SSRF-safe `web_fetch` and `web_search` on the surface |
| `[surface] include_default_process` | boolean | default `true`: includes `blyte`'s built-in `process.md` workflow prompt; set `false` for prompt ablation or custom `AGENTS.md`-only workflows |
| `[[surface.auth_checks]]` | array of tables | custom CLI auth checks (`name`, `check`, `login`, optional `timeout_secs`) displayed in the surface health banner |

**Fresh model review on flagged or risky runs.** When a dispatched run finishes `verified`, `blyte` runs its built-in checks and writes `.wt/<id>.checks.json`. If checks flag anything or changed files match `[review] risky`, `blyte` runs a fresh model review seeing only the task and diff and stores the result under `model_review`. Clean runs start no model review. Findings or review errors keep the run in the review queue until accepted.

**One fix round on confirmed fallbacks or concerns.** When `[dispatch] fix_round` is `true` and a verified non-research run's fresh review confirms a fallback or raises concerns, `blyte dispatch` gives the implementer one fix round on the same branch to replace fallbacks with explicit errors/tests or address concerns, then re-checks and re-reviews. If the fix round fails or makes no commit, the worktree resets to the pre-round tip and the run remains `verified` with the original flags plus a note. Progress is saved in `.wt/<id>.fixround.json` so interrupted rounds resume cleanly.

**Base tree check beside the first turns.** Unless the base commit already passed the same gate and environment, a dispatch creates `.wt/<id>.base` and runs the gate alongside the model's first turns. Failures stop the run as `blocked`. Implementers are also prohibited from borrowing external dependency environments, and `blyte review` flags logs suggesting one was used.

**No added comments.** By default the first gate step is `blyte comments --base <sha>`, failing on added explanatory comments in Rust, Python, JavaScript, and TypeScript while exempting doc comments (`///`, `//!`, `/** */`), `#!` shebangs, and tool directives (`noqa`, `type: ignore`, `eslint-disable`, `@ts-expect-error`, `SAFETY:`). Run it manually anytime with `blyte comments --base origin/main`.

On macOS a dispatch holds `caffeinate -i` so idle sleep does not stall model calls.

For Python virtualenvs in `setup`, `setup = "uv sync"` isolates each worktree safely, while `setup = "ln -s \"$BLYTE_MAIN_CHECKOUT/.venv\" .venv"` paired with `allow_read = ["$BLYTE_MAIN_CHECKOUT/.venv"]` shares the main checkout's environment instantaneously when dependencies are stable.

When `blyte dispatch` reads its gate from `blyte.toml`, it checks `.github/workflows/*.yml` and `*.yaml` and warns on stderr if CI steps are uncovered, or notes any steps deliberately recorded as left out by `blyte init`.

## Dashboard

`blyte dashboard` serves a local monitoring page across repositories:

```bash
blyte dashboard [--open] [--root DIR] [--runs-dir DIR] [--hours N] [--port N]
```

It binds to `127.0.0.1` only, refreshes every 5 seconds (pausing while text is selected), and shows running jobs first followed by jobs from the last `--hours` (default `24`). Click any row for task details, last tool, gate failures, changed files, commits, worktree, log, and verdict.

### Statuses

| Status | Meaning |
|---|---|
| Running | The job's process is alive (verified against the original process start) |
| Verified | The run's report says its gate passed |
| Gate failed · Out of budget · No changes | The report's outcome |
| Error | The run stopped with an error |
| Stopped | No report, and the process is gone |

### Needs attention

The **Needs attention** filter shows failed runs (`gate_failed`, `error`, `budget_exhausted`, `stopped`, `blocked`) with no recorded verdict, an existing worktree, started within 3 days, and not superseded by a later `running` or `verified` run for the same id, plan task, or title.

### Plans

The **Plans** tab visualises every plan file with at least one active run, drawing tasks in lanes by area and columns by dependency order coloured by state (`Merged`, `Verified · review`, `Running`, `Gate failed`, `Redone`, `Ready to dispatch`, `Waiting`).

### Tags and sources

Jobs are tagged `repo: <name>`, `plan: <file stem>` when linked to a plan, and any extra tags from `--tag` or `<id>.tags.json`. By default `blyte dashboard` watches every repository recorded in `$BLYTE_STATE_DIR/repos` (default `~/.local/state/blyte/repos`) plus sources in `~/.config/blyte/dashboard.toml`:

```toml
roots = ["~/repos", "~/work"]
runs_dirs = ["~/.cache/blyte-runs"]
```

## Budgets

| flag | default | stops the run when |
|---|---|---|
| `--max-turns N` | `25` (unlimited in dispatch; `0` = unlimited) | the model has taken `N` turns |
| `--max-gates N` | `5` | the gate has failed `N` times |
| `--max-seconds N` | none (unlimited by default; opt-in) | `N` seconds of wall-clock time pass (stops and reports within 30 s even if a call hangs) |
| `--max-cost USD` | none (`25` in dispatch) | list-price spend reaches `USD` (supported for models with built-in list pricing; refused for models without known pricing — see [Providers](providers.md)) |

A run hitting any budget ends with outcome `budget_exhausted`.

## Context

`--context folded` (default) keeps the prompt append-only so provider prompt caches stay warm, folding older turns into a digest once the verbatim tail passes `--fold-budget` tokens (default `48000`). `--context conversational` keeps every turn verbatim. For local models with smaller context windows, lower the budget (for example `--fold-budget 16000`).

## In a container

```bash
blyte "make the migration idempotent" --gate "pytest tests/test_migrations.py" \
  --container my-dev --container-workdir /app
```

With `--container <id>`, every command and file operation runs inside that container in `--container-workdir` (default `/workspace`) over a persistent `docker exec` session. Container commands never inherit the host environment, and the host sandbox does not apply: isolate the container itself.

## Reports

`--report path.json` writes a JSON record on exit regardless of outcome: outcome, turns, USD cost, per-call token usage, timing, gate failures, and sandbox settings. See [Run reports](reports.md).

## Driving blyte from another agent

`blyte` is designed to be dispatched: one task per run, in its own worktree, behind a sealed gate. See [The workflow](workflow.md) for the external-harness loop. `--plan <path>` and `--plan-task <text>` link dispatches to plan sections (omitting `<task_file>` extracts the section directly). `--request ID` groups runs for `blyte combine`, and `--surface ID` records the owning surface.

```bash
blyte status <id> [--json]
blyte wait <ids...> [--any] [--timeout SECONDS]
```

- `blyte status <id>` reports live state (`--json` for machine output).
- `blyte wait <ids...>` waits until all runs finish (or the first with `--any`); `--timeout` defaults to `280` seconds (exit `2` on timeout).

### Recording a verdict

Record verdicts with `blyte review <id> --verdict <accepted|fixed|redone> [--notes <text>]`, writing `.wt/<id>.verdict.json`. Without `--verdict`, `blyte review` prints commits, changed files, host commands, reads outside the repository, and fallback pattern scans (`unwrap_or*`, bare `except: pass`, `.get(k, default)`, `??`, `|| <literal>`, `|| true`, `${VAR:-default}`, excluding tests), saving results to `.wt/<id>.checks.json`.

`blyte review <id> --model-review` requests a fresh model review of the diff against the task (cannot be combined with `--verdict`).

### Listing plan tasks (`blyte plan`)

```bash
blyte plan <path/to/plan.md> [--json]
```

Lists each plan task's state (`merged`, `review`, `running`, `dead`, `ready`, `waiting`) and prints the exact `blyte dispatch` command for every ready task.

### Combining runs (`blyte combine`)

```bash
blyte combine <request>
```

Cherry-picks passed runs for `<request>` onto `blyte/<request>` and runs the repository gate on the combined tree.

### In-place runs and undo (`blyte undo`)

```bash
blyte undo <id>
```

Outside a git repository, `blyte dispatch` edits in place with a folder lock and pre-run file snapshots (ungated runs exit `0` with `finished`). `blyte undo <id>` restores the pre-run snapshot.

### Direct edits (`blyte edit-start`, `blyte edit-finish`)

```bash
blyte edit-start <id> --task TEXT [--base REV]
blyte edit-finish <id> [--request ID] [--surface ID] [--message TEXT]
```

Used by the live surface for scoped direct edits (documentation or clear edits up to three files) inside an isolated `.wt/<id>` worktree on branch `wip/<id>`. `blyte edit-start` creates the worktree and records `--task`; `blyte edit-finish` commits changes, runs the sealed gate and fresh model review, and registers the run under `--request` and `--surface`.

### Installing the skill (`blyte skill`)

```bash
blyte skill install [--project] [--force] [--no-default] [--no-statusline] [--no-autocompact] [--harness claude|codex|all] [--model ID]
blyte skill uninstall [--project] [--harness claude|codex|all]
blyte skill print
```

Installs, removes, or prints the implementer skill for Claude Code and/or Codex CLI.

### Inspecting model instructions (`blyte instructions`)

```bash
blyte instructions [--default-process] [--one-shot] [--dispatch-tool] [--sandbox on|off]
```

Prints the assembled instructions given to the conversation model (`--default-process` prints the built-in `process.md` workflow).

### Costs and status line (`blyte cost`, `blyte statusline`)

```bash
blyte cost [--session ID] [--by-session] [--since UNIX_SECS] [--repo PATH] [--json]
blyte statusline [--after COMMAND]
```

- `blyte cost` prints conversation and implementer spend in USD, filterable by `--session`, `--since`, or `--repo` (`--by-session` or `--json`).
- `blyte statusline` prints a compact status line with `blyte` USD spend (`--after COMMAND` runs a base status command first; timeout configurable via `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS`).

### Updating blyte (`blyte update`)

```bash
blyte update [--check | --rollback]
```

Replaces the installed release binary with the latest release, saving the prior build as `blyte.prev`. Pass `--check` to inspect versions without updating, or `--rollback` to restore `blyte.prev`. For source builds from a local checkout, use `blyte rebuild --reload`.

## Cleaning finished worktrees (`blyte clean`)

Worktrees are cleaned automatically at the start of new dispatches and on review, or explicitly via:

```bash
blyte clean [--dry-run] [--older-than DAYS] [--all]
```

A finished worktree `.wt/<id>` is removable (never when uncommitted changes exist) if:

1. Its work is merged into the default branch (`origin/<default>` counts alongside local), its `--base` branch, or through a merged follow-up run (checked via ancestry, `cherry-pick -x` trailers, and on explicit clean via `git cherry`, `git merge-tree`, history walk, and squash-merge subjects).
2. It was discarded (`verdict = redone` or outcome `no_changes`).
3. It is a research run whose report was copied to `.wt/<id>.report.md`.
4. It finished more than `--older-than` days ago (default `14`; age-based removal never deletes branches).

Run records (`.wt/<id>.log`, `.report.json`, `.json`, `.start.json`, `.verdict.json`, `.report.md`) are preserved. `blyte clean` also removes stale merged linked session worktrees under `.wt/<name>` and `.claude/worktrees/<name>` whose admin files are over 7 days old and have no active shell working inside them.

## Research

Read-only investigations run as a dispatch with `--research`:

```bash
blyte dispatch Q1 question.md --research [--report-to <path>]
```

### Scoping a research question

Research runs stay fast and accurate when each question stays focused on one subsystem or roughly ten files or fewer. Split broad investigations into parallel runs and feed only verified reports into a follow-up round.

`blyte` checks the question before launching:

- **Brief check:** Expects four headed sections (`Objective`, `Start from`, `Out of scope`, `Answer format`). Missing sections emit a warning and are logged in `.wt/<id>.start.json` (`brief_missing`). Run `blyte dispatch <id> --research` with no question file to print the template.
- **Input check:** Questions referencing a Markdown file beginning with `> **Not verified.**` are refused unless `--no-brief-check` is passed.

`blyte review` adds flags for broad runs (`broad research run: N of M turns had prompts over 100K tokens`) and budget stops (`ran out of budget: split the question; files read by directory: ...`).

### Scratch workspace, quote check, and claim check

In research mode, `blyte` runs in an isolated scratch directory under `.wt/<id>` with `--read-root <repository root>` so `read` and `grep` inspect the repository by absolute path while writes remain sealed to the scratch folder.

The research gate checks `test -s report.md` followed by a **quote check**:

- Every cited `path:N` or `path:N-M` must name an existing file and valid line range.
- Fenced code blocks following a citation must match those lines (untagged plain blocks, `proposed`, `diff`/`patch`, and command/output blocks are exempt).
- Cited source files, code-like backticked identifiers, and PR/issue/commit references in prose must come from the task or tool results the run actually saw.
- The model can write `<<quote /absolute/path:N-M>>` alone on a line to expand an exact cited block (up to 200 lines per directive).

Ten turns before the budget ends, all tools except `write` and `edit` close until `report.md` is updated. Unverified drafts are stamped `> **Not verified.**` at the top.

After the quote check passes, `blyte` runs a **model claim check** (unless `--no-claim-check` is passed), verifying each prose claim against its cited lines (`supported`, `contradicted`, `not_enough_evidence`). Contradicted claims fail the gate once so the model gets a fix round to correct or remove them. Research runs default to 300 turns, 30 minutes, and a 180K token fold budget (overridable via explicit flags), copying the final report to `.wt/<id>.report.md` and `--report-to` when given.
