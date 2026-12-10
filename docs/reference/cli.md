# CLI flags

Complete reference for `blyte` commands, flags, TOML configuration, and environment variables. For workflows and concepts, see [Running tasks](../usage.md), [Workflow](../workflow.md), [Providers](../providers.md), and [Security](../security.md).

`--config <PATH>` is global across all commands (highest file precedence; overrides `BLYTE_CONFIG`, `blyte.toml`, and `~/.config/blyte/config.toml`).

## Surface & headless flags (`blyte [OPTIONS] [PROMPT]`)

```bash
blyte                                 # launch live surface (detaches; prints URL + log path)
blyte --yolo --port 7070              # launch with YOLO auto-approvals on a fixed port
blyte -g "cargo test" "Fix parser"    # headless single-shot run with sealed gate
```

Bare `blyte` detaches the surface server, logs to `$XDG_STATE_HOME/blyte/surface/<id>.log` (default `~/.local/state/blyte/surface/<id>.log`), and opens a window unless `--no-open`. On a TTY without `--resume`, `--new`, or `--foreground`, it opens a pre-launch picker to open a running surface, resume a stopped one, or start fresh. See [Surface keyboard shortcuts](../getting-started.md#surface-keyboard-shortcuts) for in-surface hotkeys (`[`/`]`, `Ctrl+Shift+↑/↓`, `Cmd+J`, `Cmd+Shift+O`, `Cmd+\`, `Cmd+.`, `Cmd+K`, `Cmd+Shift+F`, `Alt+1..5`, `/`, `?`/`Cmd+/`, `Ctrl+Enter`, `Ctrl+B`, `Escape`).

### Surface flags

| Flag | Default | Purpose |
|---|---|---|
| `--terminal` | off | Run interactive terminal session instead of the web surface |
| `--port <N>` | `0` (free) | Port to listen on |
| `--no-open` | off | Do not open the surface window/browser |
| `--open-in <app\|browser>` | `app` | Open in a Chromium-family app window (`app`, falls back to browser) or default browser |
| `--days <N>` | `14` | Days of finished runs to load (`1`–`31`) |
| `--name <NAME>` | repo dir | Name for this surface (conflicts with `--resume`) |
| `--resume <NAME>` | none | Restart a stopped surface by name or ID with its transcript (conflicts with `--name`, `--new`) |
| `--foreground` | off | Keep attached to terminal instead of detaching |
| `--new` | off | Bypass TTY picker and start a fresh surface |
| `--yolo` | off | Auto-approve unsandboxed commands, writes, MCP tools, publish, and land for direct user turns |
| `--config <PATH>` | `$BLYTE_CONFIG` | Global explicit TOML config file (preserved across reload and detach) |

### Headless & conversation flags

| Flag | Default | Purpose |
|---|---|---|
| `-g, --gate <GATE>` | none | Sealed gate command (one step per line; conflicts with `--converse`) |
| `--converse` | off | Run as conversation model (defaults: `--max-turns 1000`, `--network off`) |
| `--dispatch-cmd <CMD>` | none | Host command invoked by the `dispatch` tool (requires `--converse`) |
| `--context <MODE>` | `folded` | `folded` (digest oldest half past budget) or `conversational` (append-all) |
| `-m, --model <MODEL>` | `$BLYTE_MODEL` | Model ID or provider selection |
| `--container <ID>` | none | Run inside an isolated container (`--container-workdir <DIR>`, default `/workspace`) |
| `--max-turns <N>` | `25` | Turn budget (`1000` under `--converse`) |
| `--max-gates <N>` | `5` | Maximum verification gate attempts before failing |
| `--rollback[=<BOOL>]` | `true` | Reset working tree to baseline on failed gate (`--rollback=false` disables) |
| `--max-seconds <N>` | none | Wall-clock budget in seconds |
| `--max-cost <USD>` | none | Spend cap in USD (stops before next model call) |
| `--report <PATH>` | none | Write JSON run report on exit (see [Run reports](../reports.md)) |
| `--fold-budget <N>` | `200000` (clamped) | Verbatim tail token budget before folding (default `min(200000, context_window / 2)` for smaller-context models) |
| `--sandbox <on\|off>` | `on` | OS command sandbox (macOS Seatbelt / Linux Landlock) |
| `--network <on\|off>` | `on` | Outbound command network (`off` under `--converse`; requires sandbox) |
| `--allow-read <PATH>` | none | Repeatable; allow sandboxed reads past credential deny-list |
| `--pass-env <VAR>` | none | Repeatable; pass credential-like env var to commands |
| `--read-root <DIR>` | none | Repeatable; extra readable root for `read`/`grep` tools |
| `--no-gate-slot` | off | Do not take a machine-wide gate concurrency slot |
| `--research`, `--claim-check` | off | Research mode (`report.md` reminders) / check claims against cited lines |
| `--base-check`, `--base-check-dir <DIR>` | off / none | Verify gate on untouched base commit before starting / parallel untouched checkout dir |

## blyte dispatch

```bash
blyte dispatch fix-auth tasks/auth.md --base main --max-cost 10
blyte dispatch step-2 --plan docs/plan.md --plan-task "Add retry"
blyte dispatch investigate-api brief.md --research --report-to docs/notes.md
```

Runs a task in an isolated git worktree (`.wt/<id>`, branch `wip/<id>`) and prints a JSON summary. `[TASK_FILE]` is optional when `--plan` and `--plan-task` are given.

| Flag | Default | Purpose |
|---|---|---|
| `-g, --gate <GATE>` | `blyte.toml` | Override verification gate (one step per line) |
| `--tag <TEXT>` | none | Repeatable tag for filtering/reporting |
| `--plan <PATH>`, `--plan-task <TEXT>` | none | Link to a plan file and task (omits needing `[TASK_FILE]`) |
| `--request <ID>`, `--surface <ID>` | none | Associate run with a surface request / surface ID |
| `--base <REV>` | `HEAD` | Base commit for the new worktree (conflicts with `--research`) |
| `--research`, `--report-to <PATH>` | off / none | Read-only scratch repo with report gate (`report.md`); optionally copy final report |
| `-m, --model <MODEL>` | config / env | Implementer model override |
| `--max-seconds <N>` | unlimited | Opt-in wall-clock budget in seconds |
| `--max-turns <N>` | unlimited | Opt-in turn budget |
| `--max-cost <USD>` | `25` | Spend cap in USD |
| `--fold-budget <N>` | `200000` (clamped) | Verbatim tail token budget before folding (default `min(200000, context_window / 2)` for smaller-context models) |
| `--sandbox <on\|off>`, `--network <on\|off>` | `on` / `on` | Sandbox and outbound network mode |
| `--allow-read <PATH>`, `--pass-env <VAR>` | none | Repeatable sandbox read exceptions and env passthroughs |
| `--no-path-check`, `--no-base-check` | off | Skip outside-workspace path check / skip pre-run gate on untouched worktree |
| `--no-brief-check`, `--no-claim-check` | off | Research: skip brief-section warning & unverified-report check / skip `report.md` claim check |

- **CI gate-drift notice:** When using `blyte.toml`'s gate (not `--gate` or `--research`), `dispatch` compares gate steps (and `blyte.toml` comment lines) against `.github/workflows/*.y(a)ml` after stripping common wrappers (`uv run`, `npx`, `python -m`, etc.). Uncovered steps print a single non-fatal stderr notice suggesting `blyte init --force`.
- **Unattended budget signals & `report_issue`:** On unattended implementer and research runs, configured caps surface each turn as `[budget: ...]` (elapsed/limit, spent/cap, turn/max — unconfigured caps omitted), and the non-blocking `report_issue` tool (`task` | `environment` | `tool` | `gate`) appends secret-redacted friction reports to `$XDG_STATE_HOME/blyte/issues.jsonl` (inspectable via `blyte issues`).

## Direct edits, review & task workflow

| Command | Flags & defaults | Purpose |
|---|---|---|
| `blyte edit-start <ID>` | `--task <TEXT>` (req), `--base <REV>` (`HEAD`) | *(internal)* Start a direct edit in `.wt/<id>` (`wip/<id>`) |
| `blyte edit-finish <ID>` | `--request <ID>`, `--surface <ID>`, `--message <TEXT>` | *(internal)* Commit, verify, and record a direct edit |
| `blyte review <ID>` | `--diff`, `--verdict <accepted\|fixed\|redone\|dismissed>`, `--notes <TEXT>`, `--model-review` | Inspect commits, files, report, diff, or record a verdict (`--notes` requires `--verdict`; `--model-review` conflicts with `--verdict`) |
| `blyte status <ID>` | `--json` | Show current state of a dispatched run |
| `blyte wait <IDS>...` | `--any`, `--timeout <SECS>` (`280`) | Wait for all runs (or first with `--any`); prints one line per finished run; exits `2` on timeout |
| `blyte combine <REQUEST>` | — | Combine a request's passed runs onto a work branch and run the repo gate |
| `blyte plan <PLAN>` | `--json`, `--run`, `--max-parallel <N>` (`4`), `--dry-run` | List a plan's tasks, statuses, and ready dispatch commands; `--run` executes pending tasks wave-by-wave in parallel (`--dry-run` previews waves and `--base` flags; `--json` conflicts with `--run`) |
| `blyte undo <ID>` | — | Restore a non-git folder to its snapshot before an in-place run |
| `blyte comments` | `--base <REV>` (req) | *(internal)* Fail if working tree adds non-doc comments since `<REV>` (prepended to dispatch gate when `[dispatch] comments = "gate"`; default is `"review"`) |

## blyte init

```bash
blyte init --force                    # detect CI/project checks, verify on HEAD, write blyte.toml
```

| Flag | Default | Purpose |
|---|---|---|
| `--force` | off | Overwrite an existing `blyte.toml` |
| `--print` | off | Print generated `blyte.toml` without writing |
| `--no-verify` | off | Skip proving detected gate steps on `HEAD` |
| `--sandbox <on\|off>` | `on` | Sandbox verification commands |
| `--step-timeout <SECONDS>` | `600` | Per-step verification timeout |

`blyte init` also auto-detects `[surface] land_check`: emits `"scripts/land.sh --check {pr}"` if `scripts/land.sh` exists, else `"gh pr checks {pr} --watch"` if `.github/workflows/*.y(a)ml` exists, else omits `[surface]`.

## Surface management & dashboard

| Command | Flags & defaults | Purpose |
|---|---|---|
| `blyte surfaces` | `--json`, `--stopped` | List running surfaces (or stopped surfaces for current folder) |
| `blyte open <NAME>` | `--open-in <app\|browser>` (`app`) | Open a running surface by name |
| `blyte reload [NAME]` | `--all` | Reload surface(s) onto installed binary keeping port, token, `--config`, and session (`409` if turn in flight) |
| `blyte rebuild` | `--reload` | Run `cargo install --path crates/blyte-cli --locked --force`, verify `--version`, optionally reload stale surfaces |
| `blyte stop [NAME]` | `--all`, `--force` | Stop running surface(s) cleanly (`409` / non-zero if turn in flight unless `--force`) |
| `blyte tell [--folder <PATH>] [NAME] <MESSAGE>` | `--folder <PATH>`, `--from <LABEL>` (`terminal`) | Send a sandboxed, non-YOLO message to a running surface by name or folder; with `--folder`, delivers to a running surface in `<PATH>` or starts a detached `--no-open` surface there (in chat, `tell(folder=...)` asks before auto-starting unless YOLO and is refused on peer turns) |
| `blyte dashboard` | `--port <N>` (`7171`), `--root <DIR>`…, `--runs-dir <DIR>`…, `--hours <N>` (`24`), `--open` | Serve local job dashboard (guards reused PIDs via ≤60 s start skew; recognizes `<id>.json` agy summaries) |

## blyte mcp

```bash
blyte mcp add notion https://mcp.notion.com/mcp && blyte mcp auth notion
blyte mcp add slack https://mcp.slack.com/mcp --client-id '${SLACK_CLIENT_ID}' \
  --client-secret '${SLACK_CLIENT_SECRET}' --callback-port 8765 --scope search:read.public
```

| Subcommand | Flags & defaults | Purpose |
|---|---|---|
| `blyte mcp list` | `--json` | List user (`~/.config/blyte/mcp.json`) and repo (`.mcp.json`) servers (never prints secrets) |
| `blyte mcp add <NAME> <URL\|CMD>` | `--transport <http\|stdio>`, `--header K=V`…, `--env K=V`…, `--approval <read_only\|auto\|ask>` (`read_only`), `--replace`, `--client-id <ID>`, `--client-secret <SECRET>`, `--callback-port <PORT>`, `--scope <S>`…, `-- <ARGS>...` | Add user server (infers HTTP vs stdio; supports `${ENV_VAR}` in OAuth client fields; pre-registered OAuth registers `http://127.0.0.1:<PORT>/callback`) |
| `blyte mcp remove <NAME>` | — | Remove user-level server from `mcp.json` |
| `blyte mcp auth <NAME>` | `--no-open` | Run OAuth 2.1 PKCE flow (DCR or pre-registered client); saves tokens to `~/.config/blyte/mcp-auth.json` (`0600`) |
| `blyte mcp logout <NAME>` | — | Clear stored OAuth tokens for `<NAME>` |

- **Trust & approvals:** Project `.mcp.json` servers start `untrusted` until approved (**Trust & Connect** in the surface **Integrations** drawer, fingerprinted in `~/.config/blyte/mcp-trust.json`). Server `approval` modes are `read_only` (default; auto-runs `readOnlyHint: true`, non-destructive tools), `auto`, and `ask`; override per tool via `"tool_approvals": { "<tool>": "auto" | "ask" | "deny" }`. Catalogs >10 tools or >16 KB switch to deferred loading via `mcp_load_tools` (16-tool LRU).

## Maintenance, skills & usage

| Command | Flags & defaults | Purpose |
|---|---|---|
| `blyte clean` | `--dry-run`, `--older-than <DAYS>` (`14`), `--all`, `--caches` | Remove merged/redone/no-change/report/aged worktrees & branches; `--caches` reclaims `.wt/land-target` & `.wt/base-check/target` without touching active runs (post-land cleanup runs automatically; outside worktrees are reported only) |
| `blyte update` | `--check`, `--rollback` | Self-update via SHA-256 verified GitHub release or `cargo install blyte --locked`; keeps `blyte.prev`, refreshes unedited skills, warns on legacy `blyte-research` skill |
| `blyte cost` | `--session <ID>`, `--by-session`, `--since <UNIX_SECS>`, `--repo <PATH>`, `--json` | Show conversation + implementer costs from the usage log (also browsable at `/usage` in the web surface; configured via `BLYTE_USAGE_LOG`) |
| `blyte issues` | `--repo <PATH>`, `--category <CATEGORY>`, `--since <UNIX_SECS>`, `--limit <N>` (`50`), `--json`, `--clear` | Inspect or clear unattended friction reports logged by `report_issue` in `$XDG_STATE_HOME/blyte/issues.jsonl` |
| `blyte statusline` | `--after <COMMAND>` | Print Claude Code status line with blyte costs (`5 s` `--after` timeout; `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS`) |
| `blyte skill install` | `--project`, `--force`, `--no-default`, `--no-statusline`, `--no-autocompact`, `--harness <claude\|codex\|all>` (`claude`), `--model <ID>` | Install skill & default workflow prompt for Claude Code / Codex |
| `blyte skill uninstall` | `--project`, `--harness <claude\|codex\|all>` (`claude`) | Remove installed skill and `CLAUDE.md` block |
| `blyte skill print` | — | Print bundled skill markdown to stdout |
| `blyte instructions` | `--default-process`, `--one-shot`, `--dispatch-tool`, `--sandbox <on\|off>` | *(internal)* Print system instructions given to the conversation model |

## Configuration layering (`config.toml`, `blyte.toml`, `--config`)

| Precedence | Layer | Source | Missing file |
|---|---|---|---|
| 1 (lowest) | User global | `$XDG_CONFIG_HOME/blyte/config.toml` (fallback `~/.config/blyte/config.toml`) | Optional (no-op) |
| 2 | Repository | `<repo_root>/blyte.toml` (falls back to main checkout in worktrees) | Optional (no-op) |
| 3 | Explicit file | `--config <PATH>` or `BLYTE_CONFIG` (`--config` wins) | **Fail fast** naming path |
| 4 (highest) | CLI flags | `--gate`, `--model`, `--yolo`, etc. | — |

Omitted fields in higher layers never clobber lower layers (including booleans). `[dispatch.env]` and `[surface.gh_users]` merge key-by-key (empty value removes a `[surface.gh_users]` entry); `allow_read` and `[review] risky` append and deduplicate; `[[surface.auth_checks]]` deduplicates by case-insensitive `name`. Invalid TOML or values fail fast.

### Dispatch & review keys (`[dispatch]`, `[review]`)

| Key | Default | Purpose |
|---|---|---|
| `[dispatch] gate`, `setup` | none | Multi-line verification gate / worktree setup command |
| `[dispatch] base_check` | `true` | Run gate on untouched worktree before first model turn |
| `[dispatch] comments` | `"review"` | `"review"` flags added non-doc comments in `blyte review`; `"gate"` fails the gate; `"off"` disables |
| `[dispatch] fix_round` | `true` | Run one fix round when fresh review confirms fallbacks or raises concerns |
| `[dispatch] model`, `network`, `fold_budget` | unset | Default implementer model, `"on"`/`"off"` network, fold token budget |
| `[dispatch] max_seconds`, `max_turns`, `max_cost` | unset / `25` | Opt-in time/turn caps and USD spend cap |
| `[dispatch] allow_read`, `[dispatch.env]` | `[]` / `{}` | Extra readable paths (`~/`, `$BLYTE_MAIN_CHECKOUT/`, absolute) and non-secret env vars (rejects `BLYTE_*` & credentials) |
| `[review] risky` | `[]` | Glob patterns flagging high-risk paths in review |

## Surface configuration (`[surface]`)

| Key | Default | Purpose |
|---|---|---|
| `publish` | `"auto"` | `"auto"` pushes combined branches & opens PRs without asking; `"ask"` prompts first |
| `land_check` | `scripts/land.sh --check {pr}` if `scripts/land.sh` exists, else `gh pr checks {pr} --watch` | Shell command required before `land` merges a PR (`{pr}` expands to PR number; set `""` to disable landing) |
| `gh_user` | unset | GitHub CLI username used via `gh auth token --user <user>` to set `GH_TOKEN` for `publish`, `land`, and `land_check` when `GH_TOKEN` is unset (set `""` in a higher layer to clear) |
| `[surface.gh_users]` | `{}` | Map of lowercase GitHub `origin` owner → `gh` username (e.g. `personal = "alice"`, `acme-corp = "alice-work"`) used when `gh_user` and `GH_TOKEN` are unset; merges key-by-key across layers (set `""` to remove an owner) |
| `web` | `true` | Enable surface-only `web_fetch` and `web_search` (never exposed to implementers or `tell` turns) |
| `browser` | `true` | Enable surface-only pure-Rust CDP `browser` tool (`open`, `snapshot`, `click`, `hover`, `select`, `upload`, `type`, `press`, `scroll`, `wait`, `eval`, `console`, `network`, `tabs`, `screenshot`, `close`; persistent profile `~/.local/state/blyte/browser-profile`; toggleable in **Integrations**; never exposed to implementers or `tell` turns) |
| `include_default_process` | `true` | Include built-in `process.md` workflow prompt (`false` relies on tool reference + `AGENTS.md`) |
| `yolo` | `false` | Start surface in YOLO mode (auto-approves direct user turns; never weakens `tell`, sandboxes, gates, or redaction) |
| `[[surface.auth_checks]]` | `[]` | Custom CLI authentication health checks (see below) |

### Custom CLI auth checks (`[[surface.auth_checks]]`)

Monitor external CLI sessions (AWS SSO, Vault, internal CLIs) in `GET /api/health/provider` and the surface health banner (cached 60 s; `?force=1` or **Re-check** refreshes; banner priority: surface LLM → dispatch LLM → first unhealthy custom check). Define in `blyte.toml`, user `config.toml`, or `~/.config/blyte/auth-checks.toml` (`[[auth_checks]]` or `[[surface.auth_checks]]`; higher layers override by case-insensitive `name`):

```toml
[[surface.auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity >/dev/null"
login = "aws-sso login -S default"
timeout_secs = 15
```

| Field | Required | Purpose |
|---|---|---|
| `name` | yes | Banner label and target name for `POST /api/health/provider/reauth` |
| `check` | yes | `sh -c` probe; exit `0` is healthy, non-zero/timeout surfaces secret-redacted `auth_expired` |
| `login` | yes | Recovery command shown with **Copy** and run asynchronously on **Re-authenticate** |
| `timeout_secs` | no | Probe timeout in seconds (default `15`, clamped to `1`–`60`) |

## Environment

| Variable | Purpose |
|---|---|
| `BLYTE_CONFIG` | Explicit TOML config path (overridden by `--config`; empty disables; fails fast if missing) |
| `BLYTE_MODEL` | Default for `--model` |
| `BLYTE_OPEN_IN` | Default for `--open-in` on `blyte` and `blyte open` (`app` or `browser`) |
| `BLYTE_BROWSER_BIN` | Override Chrome/Chromium executable path for the built-in `browser` tool |
| `BLYTE_ENV_FILE` | Provider key file (default `~/.config/blyte/env`; empty disables) |
| `BLYTE_STATE_DIR` | State directory for registry and surface logs (default `$XDG_STATE_HOME/blyte` or `~/.local/state/blyte`) |
| `BLYTE_USAGE_LOG` | JSONL usage log path for `blyte cost` and `/usage` (default `$XDG_STATE_HOME/blyte/usage.jsonl` or `~/.local/state/blyte/usage.jsonl`; `off` disables) |
| `BLYTE_GATE_SLOTS` | Max concurrent gates on this machine (default `max(2, cores/4)`) |
| `BLYTE_MIN_FREE_BYTES`, `BLYTE_MIN_FREE_GIB` | Low-disk cache auto-prune threshold before `dispatch`, `combine`, and `land` (default `5 GiB`, hard floor `2 GiB`; `BLYTE_MIN_FREE_BYTES` takes precedence; `0` disables) |
| `BLYTE_MODEL_TIMEOUT_SECS`, `BLYTE_MODEL_IDLE_TIMEOUT_SECS` | Per-call timeout (`180 s`, `1800 s` streamed Gemini) and streamed Gemini idle timeout (`300 s`) |
| `BLYTE_GEMINI_THOUGHT_SUMMARIES` | `1`/`true`/`on` enables Gemini thought summaries (`includeThoughts`) |
| `BLYTE_VERTEX_EXPLICIT_CACHE`, `BLYTE_VERTEX_CACHE_TTL_SECS` | `0`/`false`/`off` disables Vertex AI explicit caching (on by default); TTL in seconds (`1800`) |
| `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS` | Timeout in ms for `blyte statusline --after` (default `5000`, integer `> 0`) |
| `BLYTE_NO_UPDATE_CHECK` | `1` disables release update check |
| `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENROUTER_API_KEY`, `OLLAMA_HOST`, `OLLAMA_API_KEY` | Provider keys & endpoints (`GOOGLE_API_KEY` is Gemini fallback); never passed to commands |
| `GOOGLE_CLOUD_PROJECT`, `CLOUDSDK_CORE_PROJECT`, `GOOGLE_CLOUD_LOCATION` | Vertex AI (`vertex/<model>`, auth via `gcloud auth application-default login`; location default `global`); never passed to commands |
| `CODEX_HOME` | ChatGPT `auth.json` directory (default `~/.codex`) |
| `BRAVE_SEARCH_API_KEY`, `TAVILY_API_KEY` | Optional search API keys for surface `web_search` (Brave → Tavily → DuckDuckGo HTML); never passed to commands |
