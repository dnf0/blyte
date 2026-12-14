# CLI, Config & Reports

Authoritative reference for `blyte` commands, flags, TOML configuration keys, environment variables, and `--report` JSON output. For conceptual guides and workflows, see [Surface & Workflow](../workflow.md), [Config & Automation](../automation.md), and [Security](../security.md).

`--config <PATH>` is global across all commands. It takes highest file precedence, overriding `BLYTE_CONFIG`, `blyte.toml`, and `~/.config/blyte/config.toml`.

## Surface and headless flags

```bash
blyte                                 # launch live surface (detaches; prints URL + log path)
blyte --mode auto --port 7070         # launch in Auto (YOLO) permission mode on a fixed port
blyte -g "cargo test" "Fix parser"    # headless single-shot run with sealed gate
```

Bare `blyte` detaches the surface server, writes logs to `$XDG_STATE_HOME/blyte/surface/<id>.log` (default `~/.local/state/blyte/surface/<id>.log`), and opens a window unless `--no-open` is passed. On a TTY without `--resume`, `--new`, or `--foreground`, it opens a pre-launch picker to attach to a running surface, resume a stopped one, or start fresh. See [Surface keyboard shortcuts](../workflow.md#keyboard-shortcuts) for in-surface hotkeys.

### Surface flags

| Flag | Default | Purpose |
|---|---|---|
| `--terminal` | off | Run interactive terminal session instead of the web surface |
| `--port <N>` | `0` (free) | Port to listen on |
| `--no-open` | off | Do not open the surface window or browser |
| `--open-in <app\|browser>` | `app` | Open in a Chromium-family app window (`app`, falls back to browser) or default browser |
| `--days <N>` | `14` | Days of finished runs to load (`1`–`31`) |
| `--name <NAME>` | repo dir | Name for this surface (conflicts with `--resume`) |
| `--resume <NAME>` | none | Restart a stopped surface by name or ID with its transcript (conflicts with `--name`, `--new`) |
| `--foreground` | off | Keep attached to terminal instead of detaching |
| `--new` | off | Bypass TTY picker and start a fresh surface |
| `--mode <ask\|trusted\|auto>` | `ask` | Permission mode for direct user turns: `ask` (prompt before risky/mutating actions), `trusted` (auto-approve workspace writes and repo commands; still ask for publish/land), or `auto` (auto-approve all direct-turn actions) |
| `--yolo` | off | Backward-compatible alias for `--mode auto` (auto-approves unsandboxed commands, writes, MCP tools, publish, and land for direct user turns) |
| `--config <PATH>` | `$BLYTE_CONFIG` | Global explicit TOML config file (preserved across reload and detach) |

### Headless and conversation flags

| Flag | Default | Purpose |
|---|---|---|
| `-g, --gate <GATE>` | none | Sealed gate command (one step per line; conflicts with `--converse`) |
| `--converse` | off | Run as conversation model (defaults: `--max-turns 1000`, `--network off`) |
| `--dispatch-cmd <CMD>` | none | Host command invoked by the `dispatch` tool (requires `--converse`) |
| `--context <MODE>` | `folded` | `folded` (digest oldest half past budget) or `conversational` (append-all) |
| `-m, --model <MODEL>` | `$BLYTE_MODEL` | Model ID or provider selection |
| `--container <ID>` | none | Run inside an isolated container (`--container-workdir <DIR>`, default `/workspace`) |
| `--max-turns <N>` | `25` | Turn budget (`1000` under `--converse`; `0` / unset in dispatch is unlimited) |
| `--max-gates <N>` | `10` | Maximum verification gate attempts before failing |
| `--rollback[=<BOOL>]` | `true` | Reset working tree to baseline on failed gate (`--rollback=false` disables) |
| `--max-seconds <N>` | none | Wall-clock budget in seconds |
| `--max-cost <USD>` | none | Spend cap in USD (stops before next model call) |
| `--report <PATH>` | none | Write JSON run report on exit (see [Run reports](#run-reports)) |
| `--fold-budget <N>` | `200000` (clamped) | Verbatim tail token budget before folding; default is `min(200_000, context_window * 3 / 4)` (e.g. `150,000` for 200k models, `96,000` for 128k models). Explicit values override verbatim |
| `--sandbox <on\|off>` | `on` | OS command sandbox (macOS Seatbelt / Linux Landlock) |
| `--network <on\|off>` | `on` | Outbound command network (`off` under `--converse`; requires sandbox) |
| `--allow-read <PATH>` | none | Repeatable; allow sandboxed reads past credential deny-list |
| `--pass-env <VAR>` | none | Repeatable; pass credential-like env var to commands |
| `--read-root <DIR>` | none | Repeatable; extra readable root for `read`/`grep` tools |
| `--no-gate-slot` | off | Do not acquire a machine-wide gate concurrency slot |
| `--research`, `--claim-check` | off | Research mode (`report.md` reminders) / verify claims against cited lines |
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
| `--tag <TEXT>` | none | Repeatable tag for filtering and reporting |
| `--plan <PATH>`, `--plan-task <TEXT>` | none | Link to a plan file and task heading (omits needing `[TASK_FILE]`) |
| `--request <ID>`, `--surface <ID>` | none | Associate run with a surface request or surface ID |
| `--base <REV>` | `HEAD` | Base commit for the new worktree (conflicts with `--research`) |
| `--research`, `--report-to <PATH>` | off / none | Read-only scratch repo with report gate (`report.md`); optionally copy final report |
| `-m, --model <MODEL>` | config / env | Implementer model override |
| `--max-seconds <N>` | unlimited | Opt-in wall-clock budget in seconds |
| `--max-turns <N>` | unlimited | Opt-in turn budget |
| `--max-cost <USD>` | `25` | Spend cap in USD |
| `--fold-budget <N>` | `200000` (clamped) | Verbatim tail token budget before folding; default `min(200_000, context_window * 3 / 4)` |
| `--sandbox <on\|off>`, `--network <on\|off>` | `on` / `on` | Sandbox and outbound network mode |
| `--allow-read <PATH>`, `--pass-env <VAR>` | none | Repeatable sandbox read exceptions and env passthroughs |
| `--no-path-check`, `--no-base-check` | off | Skip outside-workspace path check / skip base-commit gate check |
| `--no-brief-check`, `--no-claim-check` | off | Research: skip brief-section warning & unverified-report check / skip `report.md` claim check |

- **CI gate-drift notice:** When using `blyte.toml`'s gate (not `--gate` or `--research`), `dispatch` compares gate steps (and `blyte.toml` comment lines) against `.github/workflows/*.y(a)ml` after stripping common wrappers (`uv run`, `npx`, `python -m`, etc.). Uncovered steps print a single non-fatal stderr notice suggesting `blyte init --force`.
- **Unattended budget signals and `report_issue`:** On unattended implementer and research runs, configured caps surface each turn as `[budget: <elapsed> / <limit> · $<spent> / $<cap> · turn <n> / <max>]` (unconfigured caps omitted), and the non-blocking `report_issue` tool (`task` | `environment` | `tool` | `gate`) appends secret-redacted friction reports to `$XDG_STATE_HOME/blyte/issues.jsonl` (inspectable via `blyte issues`).

## Direct edits, review, and task workflow

| Command | Flags and defaults | Purpose |
|---|---|---|
| `blyte edit-start <ID>` | `--task <TEXT>` (req), `--base <REV>` (`HEAD`) | *(internal)* Start a scoped direct edit in `.wt/<id>` (`wip/<id>`) |
| `blyte edit-finish <ID>` | `--request <ID>`, `--surface <ID>`, `--message <TEXT>` | *(internal)* Commit, verify, and record a direct edit |
| `blyte review <ID>` | `--diff`, `--verdict <accepted\|fixed\|redone\|dismissed>`, `--notes <TEXT>`, `--model-review` | Inspect commits, files, report, diff, or record a verdict (`--notes` requires `--verdict`; `--model-review` conflicts with `--verdict`) |
| `blyte status <ID>` | `--json` | Show current state of a dispatched run |
| `blyte wait <IDS>...` | `--any`, `--timeout <SECS>` (`280`) | Wait for all runs (or first with `--any`); prints one line per finished run; exits `2` on timeout |
| `blyte combine <REQUEST>` | — | Combine a request's verified runs onto `blyte/<request>` and run the repo gate |
| `blyte plan <PLAN>` | `--json`, `--run`, `--max-parallel <N>` (`4`), `--dry-run` | List plan task states and ready dispatch commands; `--run` executes pending tasks wave-by-wave in parallel (`--dry-run` previews waves and `--base` flags; `--json` conflicts with `--run`) |
| `blyte undo <ID>` | — | Restore a non-git folder to its pre-run snapshot |
| `blyte comments` | `--base <REV>` (req) | *(internal)* Fail if the working tree adds non-doc comments since `<REV>` (prepended to dispatch gate when `[dispatch] comments = "gate"`; default is `"review"`) |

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

`blyte init` also auto-detects `[surface] land_check`: emits `"scripts/land.sh --check {pr}"` if `scripts/land.sh` exists, else `"gh pr checks {pr} --watch"` if `.github/workflows/*.y(a)ml` exists, else omits `[surface]` (which still uses the same runtime default).

## Surface management and dashboard

| Command | Flags and defaults | Purpose |
|---|---|---|
| `blyte surfaces` | `--json`, `--stopped` | List running surfaces (or stopped surfaces for the current folder) |
| `blyte open [NAME]` | `--open-in <app\|browser>` (`app`) | Open a running surface by name, or the current folder's surface if `[NAME]` is omitted |
| `blyte reload [NAME]` | `--all` | Reload surface(s) onto the installed binary keeping port, token, `--config`, and session (`409` if turn in flight) |
| `blyte rebuild` | `--reload` | Run `cargo install --path crates/blyte-cli --locked --force`, verify `--version`, and optionally reload stale surfaces |
| `blyte stop [NAME]` | `--all`, `--force` | Stop running surface(s) cleanly (`409` / non-zero if turn in flight unless `--force`) |
| `blyte tell [--folder <PATH>] [NAME] <MESSAGE>` | `--folder <PATH>`, `--from <LABEL>` (`terminal`) | Send a sandboxed, non-YOLO message to a running surface by name or folder; with `--folder`, delivers to a running surface in `<PATH>` or starts a detached `--no-open` surface there |
| `blyte dashboard` | `--port <N>` (`7171`), `--root <DIR>`…, `--runs-dir <DIR>`…, `--hours <N>` (`24`), `--open` | Serve local cross-repo job dashboard (guards reused PIDs via ≤60 s start skew) |

## blyte mcp

```bash
blyte mcp add notion https://mcp.notion.com/mcp && blyte mcp auth notion
blyte mcp add slack https://mcp.slack.com/mcp --client-id '${SLACK_CLIENT_ID}' \
  --client-secret '${SLACK_CLIENT_SECRET}' --callback-port 8765 --scope search:read.public
```

| Subcommand | Flags and defaults | Purpose |
|---|---|---|
| `blyte mcp list` | `--json` | List user (`~/.config/blyte/mcp.json`) and repo (`.mcp.json`) servers (never prints secrets) |
| `blyte mcp add <NAME> <URL\|CMD>` | `--transport <http\|stdio>`, `--header K=V`…, `--env K=V`…, `--approval <read_only\|auto\|ask>` (`read_only`), `--replace`, `--client-id <ID>`, `--client-secret <SECRET>`, `--callback-port <PORT>`, `--scope <S>`…, `-- <ARGS>...` | Add a user server (infers HTTP vs stdio; supports `${ENV_VAR}` in OAuth client fields; pre-registered OAuth registers `http://127.0.0.1:<PORT>/callback`) |
| `blyte mcp remove <NAME>` | — | Remove user-level server from `mcp.json` |
| `blyte mcp auth <NAME>` | `--no-open` | Run OAuth 2.1 PKCE flow (DCR or pre-registered client); saves tokens to `~/.config/blyte/mcp-auth.json` (`0600`) |
| `blyte mcp logout <NAME>` | — | Clear stored OAuth tokens for `<NAME>` |

**Trust and deferred loading:** Project `.mcp.json` servers start `untrusted_project` until approved (**Trust & Connect** in **Integrations**, fingerprinted in `~/.config/blyte/mcp-trust.json`). Server `approval` modes are `read_only` (default; auto-runs `readOnlyHint: true`, non-destructive tools), `auto`, and `ask`; override per tool via `"tool_approvals": { "<tool>": "auto" | "ask" | "deny" }`. Catalogs with `>30` tools or `>48 KiB` of schemas switch to deferred loading via `mcp_load_tools` with a `32`-tool LRU cache (`16` max activations per query).

## Maintenance, skills, and usage

| Command | Flags and defaults | Purpose |
|---|---|---|
| `blyte clean` | `--dry-run`, `--older-than <DAYS>` (`14`), `--all`, `--caches` | Remove merged, `redone`, `no_changes`, copied research, or aged worktrees and branches; `--caches` reclaims `.wt/land-target` and `.wt/base-check/target` without touching active runs |
| `blyte update` | `--check`, `--rollback` | Self-update via SHA-256 verified GitHub release or `cargo install blyte --locked`; keeps `blyte.prev` and refreshes unedited skills |
| `blyte cost` | `--session <ID>`, `--by-session`, `--since <UNIX_SECS>`, `--repo <PATH>`, `--json` | Report conversation and implementer USD spend from the usage log (also at `/usage` in the web surface) |
| `blyte issues` | `--repo <PATH>`, `--category <CATEGORY>`, `--since <UNIX_SECS>`, `--limit <N>` (`50`), `--json`, `--clear` | Inspect or clear unattended friction reports logged by `report_issue` in `$XDG_STATE_HOME/blyte/issues.jsonl` |
| `blyte statusline` | `--after <COMMAND>` | Print Claude Code status line with blyte costs (`5 s` `--after` timeout; `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS`) |
| `blyte skill install` | `--project`, `--force`, `--no-default`, `--no-statusline`, `--no-autocompact`, `--harness <claude\|codex\|all>` (`claude`), `--model <ID>` | Install implementer skill and default workflow prompt for Claude Code or Codex CLI |
| `blyte skill uninstall` | `--project`, `--harness <claude\|codex\|all>` (`claude`) | Remove installed skill and prompt block |
| `blyte skill print` | — | Print bundled skill markdown to stdout |
| `blyte instructions` | `--default-process`, `--one-shot`, `--dispatch-tool`, `--sandbox <on\|off>` | *(internal)* Print system instructions given to the conversation model |

## Configuration keys

Settings merge field-by-field across four precedence layers (lowest to highest): user defaults (`~/.config/blyte/config.toml`), repository config (`<repo>/blyte.toml`), explicit config (`--config <PATH>` or `BLYTE_CONFIG`), and CLI flags. See [Layered configuration](../automation.md#layered-configuration) for merge rules and examples.

### Dispatch and review keys

| Key | Type and default | Purpose |
|---|---|---|
| `[dispatch] gate` | string (unset) | Multi-line sealed verification gate command |
| `[dispatch] setup` | string (unset) | Runs once per new worktree outside sandbox with `[dispatch.env]` and `BLYTE_MAIN_CHECKOUT` (failure → `blocked`) |
| `[dispatch] base_check` | bool (`true`) | Verifies untouched base commit in `.wt/<id>.base` alongside first turns (skipped if tree already passed; failure → `blocked`) |
| `[dispatch] comments` | string (`"review"`) | `"review"` flags added non-doc comments in `blyte review`; `"gate"` prepends `blyte comments --base <sha>`; `"off"` disables |
| `[dispatch] fix_round` | bool (`true`) | Runs one automatic implementer fix round in the same worktree if fresh model review confirms fallbacks or raises concerns |
| `[dispatch] model` | string (unset) | Default implementer model identifier |
| `[dispatch] network` | string (`"on"`) | Outbound network mode (`"on"` or `"off"`) |
| `[dispatch] fold_budget` | int (`200000`, clamped) | Verbatim tail token budget before folding; default `min(200_000, context_window * 3 / 4)` |
| `[dispatch] max_seconds` | int (unlimited) | Opt-in wall-clock budget in seconds |
| `[dispatch] max_turns` | int (unlimited) | Opt-in turn budget |
| `[dispatch] max_cost` | float (`25.0`) | Spend cap in USD (for models with built-in list pricing) |
| `[dispatch] allow_read` | string[] (`[]`) | Extra sandbox read paths (`~/`, `$BLYTE_MAIN_CHECKOUT/`, or absolute; appends and deduplicates across layers) |
| `[dispatch.env]` | table (`{}`) | Non-secret env vars for commands and gate (merges key-by-key; rejects `BLYTE_*` and credentials) |
| `[review] risky` | string[] (`[]`) | Path globs that always trigger fresh model review (appends and deduplicates across layers) |

### Surface keys

| Key | Type and default | Purpose |
|---|---|---|
| `[surface] publish` | string (`"auto"`) | `"auto"` pushes combined branches and opens PRs without asking; `"ask"` prompts first |
| `[surface] land_check` | string (auto) | Pre-merge check command (`{pr}` expands to PR number). Defaults automatically at runtime to `scripts/land.sh --check {pr}` if `scripts/land.sh` exists, otherwise `gh pr checks {pr} --watch`. Set `""` to disable landing |
| `[surface] gh_user` | string (unset) | Explicit `gh` CLI username (`gh auth token --user <user>`) used to set `GH_TOKEN` for `publish`, `land`, and `land_check` when `GH_TOKEN` is unset (set `""` in a higher layer to clear) |
| `[surface.gh_users]` | table (`{}`) | Lowercase GitHub `origin` owner → `gh` username map (e.g. `personal-org = "personal-acct"`, `acme-corp = "work-acct"`) used when `gh_user` and `GH_TOKEN` are unset; merges key-by-key across layers (set `""` to remove an owner) |
| `[surface] web` | bool (`true`) | Enables surface-only SSRF-safe `web_fetch` and `web_search` (never exposed to implementers or `tell` turns) |
| `[surface] browser` | bool (`true`) | Enables surface-only pure-Rust CDP `browser` tool (persistent profile `~/.local/state/blyte/browser-profile`; toggleable in **Integrations**; never exposed to implementers or `tell` turns) |
| `[surface] include_default_process` | bool (`true`) | Includes built-in `process.md` workflow prompt (`false` relies on tool reference + `AGENTS.md`) |
| `[surface] permission_mode` | string (`"ask"`) | Default permission mode for direct user turns (`"ask"`, `"trusted"`, or `"auto"`); never weakens `tell`, sandboxes, gates, or redaction |
| `[surface] yolo` | bool (`false`) | Backward-compatible alias for `[surface] permission_mode = "auto"` (auto-approves direct user turns; never weakens `tell`, sandboxes, gates, or redaction) |
| `[surface] auto_accept_flags` | string[] (`[]`, or `["advisory"]` in Auto mode when unset) | Advisory review flag categories to auto-accept when a verified run has only covered flags (`"refused_reads"`, `"fallbacks"`, `"comments"`, `"host_commands"`, `"model_review_low"`, `"model_review_medium"`, or `"advisory"` expanding to all six); unset defaults to `"advisory"` in Auto mode (set `[]` to opt out); hard security/integrity flags always hold for human approval |
| `[[surface.auth_checks]]` | table[] (`[]`) | Custom CLI authentication health checks (see below) |

### Custom CLI auth checks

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

## Environment variables

| Variable | Default | Purpose |
|---|---|---|
| `BLYTE_CONFIG` | unset | Explicit TOML config path (overridden by `--config`; empty disables; fails fast if missing) |
| `BLYTE_MODEL` | unset | Default for `--model` |
| `BLYTE_OPEN_IN` | `app` | Default for `--open-in` on `blyte` and `blyte open` (`app` or `browser`) |
| `BLYTE_BROWSER_BIN` | auto-detect | Override Chrome/Chromium executable path for the built-in `browser` tool |
| `BLYTE_ENV_FILE` | `~/.config/blyte/env` | Provider key file (empty disables) |
| `BLYTE_STATE_DIR` | `$XDG_STATE_HOME/blyte` or `~/.local/state/blyte` | State directory for surface registry, transcripts, and logs |
| `BLYTE_USAGE_LOG` | `$XDG_STATE_HOME/blyte/usage.jsonl` or `~/.local/state/blyte/usage.jsonl` | JSONL usage log path for `blyte cost` and `/usage` (`off` disables) |
| `BLYTE_GATE_SLOTS` | `max(1, cpus / 8)` | Max concurrent verification gates on this machine |
| `BLYTE_GATE_SLOT_DIR` | `$TMPDIR/blyte-gate-slots` | Directory holding machine-wide gate concurrency lock files |
| `BLYTE_MIN_FREE_BYTES`, `BLYTE_MIN_FREE_GIB` | `5 GiB` (floor `2 GiB`) | Low-disk cache auto-prune threshold before `dispatch`, `combine`, and `land` (`BLYTE_MIN_FREE_BYTES` wins; `0` disables) |
| `BLYTE_MODEL_TIMEOUT_SECS` | `600` (read `570`) | Whole-call HTTP timeout in seconds for non-streaming model calls (read timeout is 30 s shorter, min 30 s) |
| `BLYTE_MODEL_STREAM_TIMEOUT_SECS` | `1800` | Whole-call wall-clock cap in seconds for streaming model calls |
| `BLYTE_MODEL_IDLE_TIMEOUT_SECS` | `300` | Max silence between chunks in seconds for streaming model calls |
| `BLYTE_LAND_CHECK_TIMEOUT_SECS` | `1200` | Timeout in seconds for `[surface] land_check` (20 minutes) |
| `BLYTE_REVIEW_EFFORT` | `low` | Thinking effort (`low` \| `medium` \| `high`) for fresh second-model review (`--model-review`) |
| `BLYTE_SKIP_AUTH_HEALTH_CHECK` | unset | Set `1` to skip pre-dispatch non-LLM provider auth health probes |
| `BLYTE_NO_SCCACHE` | unset | Set `1` to disable automatic `sccache` wrapping during dispatches and `land_check` |
| `BLYTE_NO_KEEP_AWAKE` | unset | Set `1` to disable macOS `caffeinate -i` sleep prevention during dispatches |
| `BLYTE_NO_UPDATE_CHECK` | unset | Set `1` to disable daily release update checks |
| `BLYTE_GEMINI_THOUGHT_SUMMARIES` | off | `1`/`true`/`on` enables Gemini thought summaries (`includeThoughts`) |
| `BLYTE_VERTEX_EXPLICIT_CACHE`, `BLYTE_VERTEX_CACHE_TTL_SECS` | on / `1800` | `0`/`false`/`off` disables Vertex AI explicit context caching; TTL in seconds |
| `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS` | `5000` | Timeout in ms for `blyte statusline --after` (integer `> 0`) |
| `GEMINI_API_KEY`, `GOOGLE_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENROUTER_API_KEY`, `OLLAMA_HOST`, `OLLAMA_API_KEY` | unset | Provider keys and endpoints (`GOOGLE_API_KEY` is Gemini fallback); never passed to model commands |
| `GOOGLE_CLOUD_PROJECT`, `CLOUDSDK_CORE_PROJECT`, `GOOGLE_CLOUD_LOCATION` | unset / `global` | Vertex AI (`vertex/<model>`, auth via `gcloud auth application-default login`); never passed to commands |
| `CODEX_HOME` | `~/.codex` | ChatGPT `auth.json` directory |
| `BRAVE_SEARCH_API_KEY`, `TAVILY_API_KEY` | unset | Optional search API keys for surface `web_search` (Brave → Tavily → DuckDuckGo HTML); never passed to commands |

## Run reports

`--report path.json` writes one `RunRecord` JSON object on every headless run exit (including early setup errors). Every required key is always serialized; optional fields (`quote_problems`, `claim_check`, `claim_check_skipped`, `base_check_passed`, `base_check_seconds`, non-empty `issues`, and per-turn `failed_attempts`) appear when populated. `schema_version` (`1`) only bumps on breaking changes.

### Example

```json
{
  "schema_version": 1, "harness_build": "933da30", "outcome": "verified", "error": null,
  "model_requested": "gemini-3.8-flash-high", "model_id": "gemini/gemini-3.8-flash", "effort": "high",
  "context": "folded", "gated": true, "gate_source": "user", "gate_left_out": [],
  "container": null, "container_workdir": "/workspace",
  "sandboxed": true, "sandbox": "seatbelt", "network": "on",
  "allow_read": [], "pass_env": [], "withheld_env": ["GITHUB_TOKEN", "SSH_AUTH_SOCK"],
  "duration_seconds": 186.4, "turns": 38, "empty_turns": 0, "tool_calls": 51,
  "gate_attempts": 1, "rollbacks": 0, "provider_retries": 0,
  "cost_usd": 0.4566, "max_cost_usd": null, "cost_capped": false, "fold_budget": null,
  "usage": { "input": 3120455, "cached": 2811020, "output": 18011, "thinking": 40210 },
  "turn_usage": [{ "turn": 1, "input": 14210, "cached": 0, "output": 312, "thinking": 540, "fold_budget": 200000 }],
  "gate_ms": [41230], "gate_turns": [38], "gate_wait_ms": [0], "gate_failures": [],
  "tool_counts": { "bash": 22, "read": 17, "edit": 9, "grep": 3 },
  "model_seconds": 121.7, "tools_seconds": 20.1, "gate_seconds": 41.2,
  "base_check_passed": true, "base_check_seconds": 14.3,
  "final_message": "Changed parse() to return Err(ParseError::Empty). Deviations: none."
}
```

### Field reference

| Group | Field | Meaning |
|---|---|---|
| **Run** | `schema_version`, `harness_build`, `outcome`, `error` | Schema version (`1`); build SHA; `verified`, `finished`, `budget_exhausted`, `gate_failed`, `blocked`, or `error`; message or `null` |
| **Run** | `model_requested`, `model_id`, `effort` | Requested `--model`, resolved provider model ID, thinking effort or `null` |
| **Run** | `context`, `gated`, `gate_source`, `gate_left_out` | `folded` or `conversational`; gate active; `user` or `none`; left-out `blyte.toml` gate steps |
| **Run** | `duration_seconds`, `final_message` | Total wall-clock seconds and model's final report text |
| **Work** | `turns`, `empty_turns`, `tool_calls`, `tool_counts` | Model calls, empty replies, total & per-tool counts |
| **Work** | `gate_attempts`, `gate_ms`, `gate_turns`, `gate_failures`, `gate_wait_ms` | Gate runs, duration/turn/trimmed output per attempt, and concurrency slot wait ms |
| **Work** | `base_check_passed`, `base_check_seconds` | *(optional)* Outcome (`true`/`false`) and elapsed seconds of the base-commit gate check when run |
| **Work** | `rollbacks`, `provider_retries` | Tree resets after failed gates; transient provider retries waited out |
| **Work** | `truncated_turns`, `big_read_turns` | Output-token-truncated turns; turns whose tool output exceeded half the fold budget |
| **Work** | `read_loop`, `peak_read_repeats`, `fold_thrash`, `stalled` | Loop/stall stop flags and peak repeated read-only calls between workspace edits |
| **Work** | `issues` | *(optional, omitted when empty)* Friction entries logged via `report_issue` during the run |
| **Research** | `quote_problems`, `claim_check`, `claim_check_skipped` | *(optional)* Citation/quote check errors, model claim-check verdict, or skip reason. Note: missing research brief sections (`brief_missing`) are recorded in `.wt/<id>.start.json`, not in `RunRecord` |
| **Cost** | `usage`, `turn_usage` | Aggregate and per-turn tokens (`input`, `cached`, `output`, `thinking`), plus per-turn `prompt_messages`, `appended`, `new_chars`, `fold_budget`, `model_ms`, `tools_ms`, `first_data_ms`, `max_gap_ms`, and optional `failed_attempts` |
| **Cost** | `cost_usd`, `max_cost_usd`, `cost_capped`, `fold_budget` | List-price USD (`null` if unknown), `--max-cost` cap/stop flag, explicit `--fold-budget` override |
| **Cost** | `model_seconds`, `tools_seconds`, `gate_seconds` | Time breakdown (remainder is harness startup/overhead) |
| **Security** | `sandboxed`, `sandbox`, `network` | Host sandbox active; `seatbelt`, `landlock`, `landlock-offline`, `container`, or `off`; `on`/`off` |
| **Security** | `allow_read`, `pass_env`, `withheld_env` | Granted read dirs, passed env names, withheld env names (never values) |
| **Security** | `container`, `container_workdir` | Container ID and workdir when using `--container` |

### Querying with `jq`

```bash
jq '{outcome, turns, cost_usd, model_s: .model_seconds, gate_s: .gate_seconds}' run.json
```
