# Running tasks

Command, configuration, and runtime reference for `blyte` surfaces, layered TOML config, MCP, headless runs, budgets, research mode, and maintenance commands.

## Launching & managing surfaces

```bash
blyte [--terminal] [--port N] [--no-open] [--open-in app|browser] [--days N] \
      [--name NAME] [--resume NAME] [--yolo] [--config PATH]
```

- **App window vs. browser:** `--open-in app` (default, or `BLYTE_OPEN_IN=app`) opens a chromeless Chromium-family app window using a one-time open code so the token stays out of process args; falls back to the default browser if none is found.
- **Terminal mode (`--terminal`):** Same surface lifecycle (owns runs, combines, publishes, lands, serves `/usage` and web UI, responds to `tell`). Built-in slash commands: `/help`, `/exit`. `Ctrl-C` interrupts a turn (or exits idle); `Ctrl-D` exits; piped stdin waits for active turns/runs plus 3 s quiet before exiting (`0`/`1`), auto-declining interactive approvals.
- **Usage page (`/usage`):** Authenticated via `GET /api/usage` (`?since=<unix_secs>`, 404 when `BLYTE_USAGE_LOG=off`). Shows machine-wide USD spend, daily chart, and breakdowns by surface, kind, repo, and model (7 d / 30 d / all time UTC).

| Command | Purpose |
|---|---|
| `blyte surfaces [--json] [--stopped]` | List running surfaces (or stopped ones for current folder) |
| `blyte open <name> [--open-in app\|browser]` | Open a running surface's UI |
| `blyte tell [--folder PATH] [NAME] <msg> [--from LABEL]` | Send a peer message by surface name or folder (auto-starts a detached `--no-open` surface if none runs in `PATH`; in chat: `tell(folder=...)` asks before starting unless YOLO) |
| `blyte reload [NAME \| --all]` | Gracefully reload surfaces (preserves `--config` and `--yolo`) |
| `blyte stop [NAME \| --all] [--force]` | Stop surfaces (`--force` interrupts active turns) |
| `blyte rebuild [--reload]` | Reinstall from current checkout via Cargo and reload stale surfaces |

- **Built-in `browser` tool (`[surface] browser = true`):** Pure-Rust CDP automation (`open`, `snapshot`, `click`, `hover`, `select`, `upload`, `type`, `press`, `scroll`, `wait`, `eval`, `console`, `network`, `tabs`, `screenshot`, `close`) with multimodal PNG vision, inline screenshot previews in chat, a persistent locked profile (`~/.local/state/blyte/browser-profile`), `visible: true` watch/sign-in window with animated cursor & `blyte is working here` overlay, and an **Integrations** toggle. Override the Chrome/Chromium binary via `BLYTE_BROWSER_BIN`. Never exposed to implementers or `tell` turns.
- **0 ms single-tab switching & composer ergonomics:** Switch surfaces in one tab via the collapsible `SURFACES` rail (`Cmd+\`, `×` quick-close, inline `+` form with `Tab` folder completion & two-click folder creation), `[`/`]` or `Ctrl+Shift+↑/↓`, `Cmd+J` (next waiting), `Cmd+Shift+O` (new surface), or `Cmd+K` (palette & resume stopped surfaces). In chat, use `@` for file autocomplete, `/` for slash commands, `Edit`/`Cancel` on queued cards, `Ctrl+B` to background (or `Kill`) live `!` shell commands, and the Inspector (`Summary · Runs · Map · Changes`, with rolling `Summary` + one-click `Refresh` and live `Changes (N)` git diffs; `Alt+1..5` switches views). Press `?` / `Cmd+/` for the full shortcuts modal (see [Surface keyboard shortcuts](getting-started.md#surface-keyboard-shortcuts)).

## Layered configuration (`config.toml`, `blyte.toml`, `--config`)

`blyte.toml` is optional. Settings merge field-by-field across four precedence layers (lowest → highest):

| Priority | Layer | Source | If missing |
|---|---|---|---|
| 1 | User defaults | `$XDG_CONFIG_HOME/blyte/config.toml` (`~/.config/blyte/config.toml`) | Ignored |
| 2 | Repository config | `<repo>/blyte.toml` (falls back to main checkout in linked worktrees) | Ignored |
| 3 | Explicit caller config | `--config <PATH>` or `BLYTE_CONFIG` (`--config` wins) | Fails fast |
| 4 | CLI flags | `--gate`, `--model`, `--yolo`, etc. | — |

- Scalars/booleans set in lower layers stay active unless overridden; `[dispatch.env]` and `[surface.gh_users]` merge key-by-key (set `""` in a higher layer to remove a `[surface.gh_users]` entry); `[dispatch] allow_read` and `[review] risky` append and deduplicate; `[[surface.auth_checks]]` merges across legacy `~/.config/blyte/auth-checks.toml` + all TOML layers (case-insensitive `name`, higher layer wins). Invalid TOML fails fast.
- Programmatic callers can pass `--config /path/to/config.toml` without touching the target repo; `--config` persists across reloads, and implementers cannot override the sealed gate.

Example user defaults (`~/.config/blyte/config.toml`) with per-owner GitHub account routing:

```toml
[surface]
publish = "auto"

[surface.gh_users]
personal-org = "personal-acct"
acme-corp = "work-acct"
```

Generate `<repo>/blyte.toml` from CI workflows or toolchain defaults:

```bash
blyte init [--force] [--print] [--no-verify] [--sandbox on|off] [--step-timeout SECS]
```

### Configuration keys

| Key | Type & default | Meaning |
|---|---|---|
| `[dispatch] gate` | string | Sealed verification command (one step per line; warns if `.github/workflows/` steps are uncovered) |
| `[dispatch] setup` | string | Runs once per new worktree outside sandbox with `[dispatch.env]` & `BLYTE_MAIN_CHECKOUT` (failure → `blocked`; e.g. `uv sync` or symlinking `$BLYTE_MAIN_CHECKOUT/.venv` with `allow_read`) |
| `[dispatch] base_check` | bool (`true`) | Verifies untouched base commit in `.wt/<id>.base` alongside first turns (skipped if already passed; failure → `blocked`) |
| `[dispatch] comments` | string (`"review"`) | `"review"` flags added non-doc comments in review; `"gate"` prepends `blyte comments --base <sha>` (exempts doc comments, `#!`, tool directives); `"off"` disables |
| `[dispatch] fix_round` | bool (`true`) | One automatic implementer fix round in the same worktree if fresh model review confirms fallbacks/concerns (resumable via `.wt/<id>.fixround.json`) |
| `[dispatch] allow_read` | string[] (`[]`) | Extra sandbox read paths (`~/` and `$BLYTE_MAIN_CHECKOUT/` expand) |
| `[dispatch] model` | string | Implementer model identifier |
| `[dispatch] max_seconds` | int (unlimited) | Opt-in wall-clock budget in seconds |
| `[dispatch] max_turns` | int (unlimited) | Opt-in turn budget |
| `[dispatch] max_cost` | float (`25.0`) | Max USD spend (for models with built-in list pricing; see [Providers](providers.md)) |
| `[dispatch] fold_budget` | int (`200000`, clamped) | Approximate token budget before folding older turns (default `min(200000, context_window / 2)`) |
| `[dispatch] network` | string (`"on"`) | Outbound network mode (`"on"` or `"off"`) |
| `[dispatch.env]` | table | Non-secret env vars for commands and gate (e.g. `UV_FROZEN = "1"`) |
| `[review] risky` | string[] (`[]`) | Path globs that always trigger fresh model review (stored in `.wt/<id>.checks.json`) |
| `[surface] publish` | string (`"auto"`) | `"auto"` pushes & opens PR; `"ask"` prompts first |
| `[surface] land_check` | string | Pre-merge check command (`{pr}` expands to PR number); required for `land` |
| `[surface] gh_user` | string (unset) | Explicit `gh` CLI username (`gh auth token --user <user>`) used for `GH_TOKEN` on `publish`, `land`, and `land_check` when `GH_TOKEN` is unset (set `""` in a higher layer to clear) |
| `[surface.gh_users]` | table (`{}`) | Lowercase GitHub `origin` owner → `gh` username map used when `gh_user` and `GH_TOKEN` are unset (merges key-by-key across layers; set `""` to remove an owner) |
| `[surface] web` | bool (`true`) | Enables built-in SSRF-safe `web_fetch` and `web_search` |
| `[surface] browser` | bool (`true`) | Enables built-in pure-Rust CDP `browser` tool (persistent profile `~/.local/state/blyte/browser-profile`; toggleable in **Integrations**; never exposed to implementers or `tell` turns) |
| `[surface] include_default_process` | bool (`true`) | Includes built-in `process.md` workflow; set `false` for prompt ablation / `AGENTS.md`-only workflows |
| `[surface] yolo` | bool (`false`) | Auto-approves unsandboxed commands, writes, MCP tools, publish, and land for user turns |
| `[[surface.auth_checks]]` | table[] | Custom CLI auth checks: `name`, `check` (exit 0 = valid), `login`, `timeout_secs` (`15`, `1..=60`) |

## MCP CLI (`blyte mcp`)

MCP servers load from `~/.config/blyte/mcp.json` and `.mcp.json` (stdio or Streamable HTTP with OAuth 2.1 PKCE). Tool schemas load on demand via `mcp_load_tools`; per-tool **Always allow** approvals persist in `~/.config/blyte/mcp-trust.json`.

```bash
blyte mcp list [--json]
blyte mcp add <name> <url-or-cmd> [--transport http|stdio] [--header K=V] [--env K=V] \
              [--approval read_only|auto|ask] [--replace] \
              [--client-id ID] [--client-secret SEC] [--callback-port N] [--scope S] [-- ARGS...]
blyte mcp remove <name>
blyte mcp auth <name> [--no-open]
blyte mcp logout <name>
```

## Headless runs, sealed gate, budgets & context

```bash
blyte "<task>" --gate "<cmd>" [--model M] [--max-turns N] [--max-gates N] \
      [--max-seconds N] [--max-cost USD] [--fold-budget N] [--context folded|conversational] \
      [--rollback=true|false] [--base-check] [--base-check-dir DIR] \
      [--read-root DIR] [--research] [--claim-check] [--no-gate-slot] [--report path.json]
```

- **Sealed gate (`--gate` / `-g`):** Runs outside model tools when the model stops. Multi-line gates run all steps and return all failures together (up to `--max-gates`, default `5`; 30 min gate timeout; 5 min shell timeout). With `--rollback` (default), failed attempts run `git reset --hard && git clean -fd` — start from a clean tree! Machine-wide concurrency slots (`BLYTE_GATE_SLOTS`, default `max(2, cores/4)`) prevent test-suite saturation; wait time does not count against `--max-seconds`. On macOS, dispatches hold `caffeinate -i`.
- **Budgets (exhaustion → `budget_exhausted`):**

| Flag | Default | Stops when |
|---|---|---|
| `--max-turns N` | `25` headless · **unlimited** in dispatch/research (`0` = unlimited) | Turn count hits `N` |
| `--max-gates N` | `5` | Gate fails `N` times |
| `--max-seconds N` | **unlimited** (opt-in) | `N` wall-clock seconds pass (reports within 30 s) |
| `--max-cost USD` | none (`25` in dispatch) | Known list-price spend reaches `USD` |

- **Visible budget signals & `report_issue` (unattended runs):** On unattended implementer and research runs, configured caps surface each turn as `[budget: <elapsed> / <limit> · $<spent> / $<cap> · turn <n> / <max>]` (omitting unconfigured caps). Those runs also expose the non-blocking `report_issue` tool (`category`: `task` | `environment` | `tool` | `gate`) to record secret-redacted friction in `$XDG_STATE_HOME/blyte/issues.jsonl` — inspect or clear via `blyte issues`.
- **Context folding:** `--context folded` (default) stays append-only for prompt-cache hits, folding older turns into a digest past `--fold-budget` (`200000` by default, automatically clamped to `min(200000, context_window / 2)` for models with `< 400k` context windows so e.g. 200k models fold at `100000` and 128k models fold at `64000`; explicit `--fold-budget` or `[dispatch] fold_budget` overrides verbatim). `--context conversational` keeps all turns verbatim.
- **Containers:** `--container <id> [--container-workdir /workspace]` executes all commands and file ops via persistent `docker exec` without inheriting host env or host sandbox — isolate the container directly.
- **`AGENTS.md` rules:** Loads `~/.config/blyte/AGENTS.md` then `<repo>/AGENTS.md` (skipped in `--research` and containers; strips `<!-- blyte:default -->` / `<!-- blyte:context -->`; caps at 12,000 chars per file). Surface sessions live-reload on file metadata changes between turns.

## Research mode (`--research`)

```bash
blyte dispatch Q1 question.md --research [--report-to path.md] [--no-brief-check] [--no-claim-check]
```

- Runs in an isolated scratch dir under `.wt/<id>` with `--read-root <repo>` so the repo is read-only. Defaults: **unlimited** turns & wall-clock time (opt-in `--max-seconds` / `--max-turns`) and `200000` token fold budget (clamped to half the model's context window for smaller-context models).
- **Brief & input checks:** Warns if `Objective`, `Start from`, `Out of scope`, or `Answer format` is missing (logged in `.wt/<id>.start.json`); refuses inputs referencing `> **Not verified.**` drafts unless `--no-brief-check`.
- **Verification gate:** Checks `test -s report.md`, then **quote check** (every `path:N[-M]` exists, fenced quotes match lines, identifiers/refs appeared in observed tool results; supports `<<quote /abs/path:N-M>>` up to 200 lines), then **model claim check** (`supported`/`contradicted`/`not_enough_evidence`, giving one fix round on contradictions unless `--no-claim-check`).
- 10 turns before an explicit turn budget ends, non-write tools close until `report.md` is updated; unverified drafts are stamped `> **Not verified.**`. Final report copies to `.wt/<id>.report.md` and `--report-to`.

## Dashboard, cleanup & utility commands

- **Cross-repo dashboard:** `blyte dashboard [--open] [--root DIR] [--runs-dir DIR] [--hours 24] [--port N]` serves a `127.0.0.1` monitor (5 s refresh) reading `$BLYTE_STATE_DIR/repos` and `~/.config/blyte/dashboard.toml` (`roots`, `runs_dirs`). Includes **Needs attention** (unverdicted failures <3 d old with live worktrees) and **Plans** lane views.
- **Worktree cleanup & low-disk cache auto-prune:** `blyte clean [--dry-run] [--older-than 14] [--all] [--caches]` removes clean worktrees that are merged (ancestry, `cherry-pick -x`, `git cherry`, `git merge-tree`, squash subjects), `redone`/`no_changes`, copied research runs, or older than `--older-than` days (preserving branches on age removal and all `.wt/<id>.*` records), plus stale merged linked session worktrees >7 d old (`--caches` reclaims `.wt/land-target` and `.wt/base-check/target`). Before `dispatch`, `combine`, and `land`, `blyte` automatically prunes unlocked build caches if free disk space drops below `5 GiB` (failing fast under `2 GiB`); override with `BLYTE_MIN_FREE_BYTES` or `BLYTE_MIN_FREE_GIB` (`0` disables).

| Command | Purpose |
|---|---|
| `blyte plan <plan.md> [--json] [--run] [--max-parallel 4] [--dry-run]` | List task states (`merged`, `review`, `running`, `dead`, `ready`, `waiting`) and ready dispatch commands; `--run` executes pending tasks wave-by-wave in parallel (`--dry-run` previews waves and `--base` flags) |
| `blyte status <id> [--json]` / `blyte wait <ids...> [--any] [--timeout 280]` | Inspect live state or block until completion (exit `2` on timeout) |
| `blyte review <id> [--diff] [--model-review] [--verdict accepted\|fixed\|redone --notes "..."]` | Inspect diff/checks (fallback scans, external env checks, risky paths) and record verdict |
| `blyte combine <request>` | Cherry-pick verified runs onto `blyte/<request>` and run the gate |
| `blyte undo <id>` | Restore pre-run snapshot for non-git in-place runs |
| `blyte edit-start <id> --task TEXT [--base REV]` / `blyte edit-finish <id> [--request ID] [--surface ID]` | Scoped direct edits (≤3 files) in an isolated `.wt/<id>` worktree behind the gate |
| `blyte comments --base <sha>` | Run the added-comments check manually |
| `blyte instructions [--default-process] [--one-shot] [--dispatch-tool] [--sandbox on\|off]` | Print assembled conversation model instructions |
| `blyte cost [--session ID] [--by-session] [--since SECS] [--repo PATH] [--json]` | Report conversation + implementer USD spend |
| `blyte issues [--repo PATH] [--category CAT] [--since SECS] [--limit 50] [--json] [--clear]` | Inspect or clear unattended `report_issue` friction logs in `$XDG_STATE_HOME/blyte/issues.jsonl` |
| `blyte statusline [--after CMD]` | Compact status line with USD spend (`BLYTE_STATUSLINE_AFTER_TIMEOUT_MS`) |
| `blyte skill install\|uninstall\|print` | Manage Claude Code / Codex CLI implementer skill |
| `blyte update [--check \| --rollback]` | Update release binary or roll back to `blyte.prev` |

See [Run reports](reports.md) for `--report` JSON fields and [CLI reference](reference/cli.md) for every flag.
