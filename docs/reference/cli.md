# CLI flags

The output of `blyte --help` and of each subcommand's `--help`. Behaviour is described in [Running tasks](../usage.md), [the workflow](../workflow.md), [Providers](../providers.md) and [Security](../security.md).

```text
A lean coding-agent harness with a sealed verification gate
Bare `blyte` starts the live surface for the current repository.

Usage: blyte [OPTIONS] [PROMPT] [COMMAND]

Commands:
  init        Detect this repository's checks and write blyte.toml
  dashboard   Serve a local dashboard of running and recent jobs
  combine     Combine a request's passed runs on a work branch and run the repository's check
  dispatch    Run one task in its own git worktree (.wt/<id>, branch wip/<id>) and print a JSON summary
  review      Show what a dispatched run did: commits, files, tree state, report, and optionally the diff
  clean       Remove finished worktrees and merged branches
  status      Show what a dispatch is doing
  wait        Wait until dispatched runs finish (all of them, or the first with --any) and print one line per finished run
  skill       Install or print the Claude Code skill for the plan, delegate, review workflow
  update      Replace this binary with the latest release (the old one is kept as blyte.prev)
  cost        Show conversation model and implementer costs
  statusline  Print Claude Code's status line with blyte costs
  plan        List a plan's tasks with their state and the command to dispatch each ready one
  surfaces    List the surfaces running on this machine
  open        Open a running surface's page by name
  reload      Reload a running surface onto the installed blyte binary
  rebuild     Rebuild and install blyte from the current blyte checkout
  stop        Stop one or more running surfaces
  tell        Send a message to a running surface
  undo        Restore a folder to its state before an in-place run
  mcp         Manage Model Context Protocol (MCP) server configurations
  help        Print this message or the help of the given subcommand(s)

Arguments:
  [PROMPT]  Direct task prompt to run in single-shot / headless mode

Options:
  -g, --gate <GATE>
          Verification gate command (e.g. 'pytest', 'cargo test'). Several steps may be given one per line: every step runs and all failures are reported together
      --converse
          Run blyte as the conversation model: plan, dispatch implementers with `blyte dispatch`, review and merge
      --dispatch-cmd <DISPATCH_CMD>
          Command to run on the host when the conversation model delegates work via the `dispatch` tool
      --context <CONTEXT>
          Context strategy: 'conversational' (append-all chat) or 'folded' (append-only chat, oldest half folded into digests past a budget) [default: folded] [possible values: conversational, folded]
  -m, --model <MODEL>
          Model identifier or provider selection
      --container <CONTAINER>
          Run inside an isolated container workspace instead of local host
      --max-turns <MAX_TURNS>
          Maximum turn budget [default: 25]
      --max-gates <MAX_GATES>
          Maximum verification gate attempts before failing [default: 5]
      --rollback[=<ROLLBACK>]
          Enable automatic rollback to baseline git commit if gate fails (disable with --rollback=false) [default: true] [possible values: true, false]
      --container-workdir <CONTAINER_WORKDIR>
          Working directory inside the container when --container is set [default: /workspace]
      --max-seconds <MAX_SECONDS>
          Wall-clock budget in seconds; the run stops itself and reports when it is spent
      --max-cost <MAX_COST_USD>
          Maximum spend in USD; the run stops before a model call once reached
      --report <REPORT>
          Write a JSON run report to this path when the headless run exits
      --fold-budget <FOLD_BUDGET>
          Approximate token budget for the verbatim tail before folding (folded context; default 48000)
      --sandbox <SANDBOX>
          Sandbox the commands blyte runs on this machine (macOS Seatbelt, Linux Landlock): 'on' or 'off' [default: on] [possible values: on, off]
      --network <NETWORK>
          Let commands blyte runs connect out: 'on' or 'off' (default 'on', or 'off' under --converse). 'off' needs the sandbox [possible values: on, off]
      --allow-read <ALLOW_READ>
          Let sandboxed commands read this path despite the credential deny-list (repeatable)
      --pass-env <PASS_ENV>
          Pass this environment variable to commands even though it looks like a credential (repeatable)
      --read-root <DIR>
          Directory allowed for reading with the read and grep tools (repeatable)
      --no-gate-slot
          Gates in this run do not take a machine-wide slot
      --research
          Whether this is a research run: periodically remind the model to keep report.md updated
      --claim-check
          Research run: check report.md's claims against their cited lines
      --base-check
          Run the verification gate once before the first model call and stop as blocked if it fails
      --base-check-dir <DIR>
          Directory containing an untouched checkout of the base commit for running the base check beside the model's first turns
      --terminal
          Run the interactive terminal session instead of starting the live surface
      --port <N>
          Port for the live surface (0 picks a free port)
      --no-open
          Do not open the live surface in the browser
      --open-in <app|browser>
          Open the live surface in an app window (`app`, default) or the default browser (`browser`)
      --days <N>
          How many days back to include finished runs in the live surface (1 to 31, default 14)
      --name <NAME>
          Name for this surface (default: the repository directory name)
      --resume <NAME>
          Restart a stopped surface, by name or id, with its transcript
      --foreground
          Keep the surface attached to the terminal instead of detaching
      --new
          Start a fresh surface without prompting to open or resume
      --yolo
          Auto-approve unsandboxed commands, writes, MCP tools, publish, and land in this surface
      --config <PATH>
          Explicit TOML configuration file (overrides repo blyte.toml and user config; also set via BLYTE_CONFIG) [env: BLYTE_CONFIG=]
  -h, --help
          Print help
  -V, --version
          Print version
```

Bare `blyte` detaches the live surface server by default (in its own session on Unix), waits until it is listening, prints the surface URL and runtime log path (`$XDG_STATE_HOME/blyte/surface/<id>.log`, defaulting to `~/.local/state/blyte/surface/<id>.log`), opens the window unless `--no-open` is passed, and exits so the terminal prompt returns immediately.

When standard input is a terminal and none of `--resume`, `--new`, or `--foreground` is passed, bare `blyte` presents an interactive pre-launch picker:

- If a surface is already running for the current folder, it defaults to opening that running surface and offers options to start a new surface or stop the running one.
- If no surface is running for the current folder but stopped surfaces exist for it, it offers to resume one of them or start a fresh surface.

Non-TTY or scripted invocations skip the picker and launch directly. Pass `--new` to bypass the picker and force a fresh surface, `--foreground` to keep the server attached to the terminal until `SIGINT` or `SIGTERM` (for `launchd`, `systemd`, debugging, and tests), or `--terminal` to start the interactive terminal session instead.

## blyte init

```text
Detect this repository's checks and write blyte.toml

Usage: blyte init [OPTIONS]

Options:
      --force                   Overwrite an existing blyte.toml
      --print                   Print the file instead of writing it
      --no-verify               Skip gate verification on HEAD
      --sandbox <SANDBOX>       Sandbox local command execution: 'on' or 'off' (default 'on') [default: on] [possible values: on, off]
      --step-timeout <SECONDS>  Timeout in seconds for each verification step (default 600) [default: 600]
  -h, --help                    Print help
```

When generating `blyte.toml`, `blyte init` also auto-detects `[surface] land_check`:

- If `scripts/land.sh` exists in the repository root, it emits `land_check = "scripts/land.sh --check {pr}"`.
- Otherwise, if `.github/workflows/` contains at least one `.yml` or `.yaml` workflow file, it emits `land_check = "gh pr checks {pr} --watch"`.
- Otherwise, `[surface]` is omitted.

## blyte dashboard

```text
Serve a local dashboard of running and recent jobs

Usage: blyte dashboard [OPTIONS]

Options:
      --port <N>        Port to listen on (0 for a free port) [default: 7171]
      --root <DIR>      Directory holding repositories or worktrees (repeatable)
      --runs-dir <DIR>  Directory holding run logs and reports (repeatable)
      --hours <N>       How far back finished jobs are listed, in hours [default: 24]
      --open            Open the dashboard in the default browser
  -h, --help            Print help
```

A job with no report counts as running only when its PID is alive and that process started no later than 60 seconds after the job's `started_at` (guarding against reused PIDs). In the runs-dir layout, `<id>.json` is recognized as an agy summary: jobs with this file report status `finished` (or `error`), with their elapsed duration, turn count, and response text.

## blyte dispatch

```text
Run one task in its own git worktree (.wt/<id>, branch wip/<id>) and print a JSON summary

Usage: blyte dispatch [OPTIONS] <ID> [TASK_FILE]

Arguments:
  <ID>         Identifier for this dispatch (used for worktree and branch wip/<id>)
  [TASK_FILE]  Path to the task description markdown file; optional with --plan and --plan-task, which take the task from the plan

Options:
  -g, --gate <GATE>                The check command; several lines are several steps, all of which must pass
      --tag <TEXT>                 Tag for this dispatch (repeatable)
      --plan <PATH>                Path to the plan file this dispatch belongs to
      --plan-task <TEXT>           Plan task this dispatch implements
      --base <BASE>                The commit a new worktree starts from [default: HEAD]
      --research                   Run read-only research: scratch repository, report gate, findings in report.md
      --report-to <PATH>           Copy the finished research report to this path (only with --research)
  -m, --model <MODEL>              Model identifier or provider selection
      --max-seconds <MAX_SECONDS>  Wall-clock budget in seconds (opt-in; unlimited by default)
      --max-turns <MAX_TURNS>      Maximum turn budget (opt-in; unlimited by default)
      --max-cost <MAX_COST_USD>    Maximum spend in USD (default 25)
      --fold-budget <FOLD_BUDGET>  Approximate token budget for the verbatim tail before folding
      --sandbox <SANDBOX>          Sandbox local command execution: 'on' or 'off' (default 'on') [default: on] [possible values: on, off]
      --network <NETWORK>          Outbound network mode: 'on' or 'off' (default 'on') [possible values: on, off]
      --allow-read <ALLOW_READ>    Let sandboxed commands read this path despite credential deny-list (repeatable)
      --no-path-check              Start even if the task names paths outside the workspace and --allow-read
      --no-brief-check             Research runs: no warning for missing brief sections, and allow a question that names an unverified report
      --no-claim-check             Skip the model claim check on report.md for research runs
      --no-base-check              Skip the pre-run gate check on the untouched worktree
      --pass-env <PASS_ENV>        Pass this environment variable to commands (repeatable)
  -h, --help                       Print help
```

The task file is optional when `--plan` and `--plan-task` are provided, which take the task directly from the plan.

When `blyte dispatch` uses the gate from `blyte.toml` (not an explicit `--gate` or `--research`), it checks whether check commands run by the repository's CI workflows (`.github/workflows/*.yml` and `*.yaml`) are missing from the gate.

Steps are matched by tool after stripping command wrappers (`env`, `xargs`, `uv run`, `uvx`, `poetry run`, `pipenv run`, `pdm run`, `npx`, `pnpm exec`, `bunx`, `python -m`). Commands are matched against check keys: `make <target>`, `cargo <subcmd>`, `go <subcmd>`, `npm run <script>` / `npm test`, `pnpm run <script>` / `pnpm test`, `yarn <script>`, `ruff <subcmd>`, or tool names (`pytest`, `pre-commit`, `pyright`, `mypy`, `eslint`, `vitest`, `jest`, `tsc`, `tox`, `nox`, `black`, `isort`). Equivalent npm, pnpm, and yarn scripts match one another.

A CI step counts as covered when:
1. A gate command has the same check key.
2. Any comment line in `blyte.toml` contains the step's check key text.
3. The tool's project file is missing at the repository root (`Cargo.toml`, `go.mod`, `package.json`, `Makefile`, `.pre-commit-config.yaml`, or Python project files).

The gate-drift warning never fails a dispatch. When uncovered steps exist, it prints a single line to stderr and continues normally:

```
blyte: the gate is missing CI steps: make typecheck (run blyte init --force to refresh blyte.toml)
```

## blyte review

```text
Show what a dispatched run did: commits, files, tree state, report, and optionally the diff

Usage: blyte review [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --diff               
      --verdict <VERDICT>  [possible values: accepted, fixed, redone]
      --notes <TEXT>       
      --model-review       Ask the implementer model for a first review of the diff against the task (trial)
  -h, --help               Print help
```

## blyte clean

```text
Remove finished worktrees and merged branches

Usage: blyte clean [OPTIONS]

Options:
      --dry-run            Show what would be removed without deleting anything
      --older-than <DAYS>  Worktrees older than this many days are removable without a verdict (default 14) [default: 14]
      --all                Clean every repository in the registry
      --caches             Reclaim cached build target directories (.wt/land-target and .wt/base-check/target)
  -h, --help               Print help
```

A run's worktree is removed once its work is merged or discarded. Landing a pull request through the surface also triggers post-land cleanup automatically, removing the combine worktree/branch and merged run worktrees/branches and pruning git worktree metadata. Pass `--caches` to reclaim cached build target directories (`.wt/land-target` and `.wt/base-check/target`) without touching active runs. `blyte clean` reports each worktree with a reason text:

Removable:
- `merged`: work is on the default branch (or `origin/<default>`).
- `merged into <base>`: work is on the branch the run was dispatched from.
- `merged through <child>`: work is merged through a follow-up run.
- `<branch> merged`: a session worktree under `.wt/<name>` or `.claude/worktrees/<name>` whose branch is merged, clean, holds no runs, is not in use, and has been idle for more than 7 days.
- `verdict redone`: the run was discarded with a `redone` verdict.
- `no changes`: the run completed with outcome `no_changes`.
- `research report`: a research run whose report was copied to `.wt/<id>.report.md`.
- `finished over N days ago`: the run finished more than the allowed age in days (default 14).

Kept:
- `not merged yet`: has an `accepted` or `fixed` verdict, or is a session worktree whose branch is not yet merged.
- `uncommitted changes`: the worktree has uncommitted modifications or untracked files.
- `running`: the run's process is still alive.
- `no report`: a research run with no report file yet.
- `in use by a running process`: a running process has its working directory inside the session worktree.
- `used in the last 7 days`: the session worktree's git `index` or `HEAD` was modified within the last 7 days.
- `holds runs: review them from <path>`: the session worktree contains dispatched runs under `<worktree>/.wt/*.start.json`.

Worktrees outside the repository whose branch is merged and working directory is clean are reported with their `git worktree remove` commands, but never deleted automatically.

## blyte skill install

```text
Install the Claude Code skill

Usage: blyte skill install [OPTIONS]

Options:
      --project            Install to repository instead of personal ~/.claude
      --force              Overwrite even if existing skill was modified
      --no-default         Install the skill without making blyte the default in CLAUDE.md
      --no-statusline      Do not set Claude Code's status line
      --no-autocompact     Do not set Claude Code's auto-compact window
      --harness <HARNESS>  Which conversation model to set up: claude (Claude Code), codex (Codex CLI) or all [default: claude] [possible values: claude, codex, all]
      --model <ID>         Default implementer model to write to the env file
  -h, --help               Print help
```

If an older, separate `blyte-research` skill directory exists (`~/.claude/skills/blyte-research`, `~/.codex/skills/blyte-research`, or `~/.agents/skills/blyte-research`), `blyte skill install` warns on stderr that it is superseded by the `blyte-implementer` skill's research section (default 300 turns) and should be removed (`rm -r <path>`).

## blyte skill uninstall

```text
Remove the skill and the CLAUDE.md block

Usage: blyte skill uninstall [OPTIONS]

Options:
      --project            Remove from repository instead of personal ~/.claude
      --harness <HARNESS>  Which conversation model to set up: claude (Claude Code), codex (Codex CLI) or all [default: claude] [possible values: claude, codex, all]
  -h, --help               Print help
```

## blyte update

```text
Replace this binary with the latest release (the old one is kept as blyte.prev)

Usage: blyte update [OPTIONS]

Options:
      --check     Only show the installed and latest versions
      --rollback  Swap back to the previous build (blyte.prev)
  -h, --help      Print help
```

It checks the latest GitHub release over HTTPS and updates the way blyte was installed: if blyte
was installed from crates.io with cargo it runs `cargo install blyte --locked`, otherwise it
downloads this machine's release binary over HTTPS and checks that it runs. Before running or
installing the downloaded binary, its SHA-256 is compared with the release's published checksum
and the download is refused if they differ or no checksum is published. In either case it keeps
the old binary beside it as `blyte.prev`, and refreshes every unedited copy of the skill it
installed (for Claude Code and Codex). Like `blyte skill install`, it also checks for a superseded
`blyte-research` skill directory and warns on stderr to remove it.

## blyte status

```text
Show what a dispatch is doing

Usage: blyte status [OPTIONS] <ID>

Arguments:
  <ID>  

Options:
      --json  
  -h, --help  Print help
```

## blyte wait

```text
Wait until dispatched runs finish (all of them, or the first with --any) and print one line per finished run

Usage: blyte wait [OPTIONS] <IDS>...

Arguments:
  <IDS>...  Run ids, as given to `blyte dispatch`

Options:
      --any                Return as soon as at least one run has finished
      --timeout <TIMEOUT>  Give up after this many seconds (exit 2); stays under the 300 s shell-command limit [default: 280]
  -h, --help               Print help
```

## blyte plan

```text
List a plan's tasks with their state and the command to dispatch each ready one

Usage: blyte plan [OPTIONS] <PLAN>

Arguments:
  <PLAN>  Path to the plan markdown file

Options:
      --json  Output task statuses as JSON
  -h, --help  Print help
```

## blyte comments

Internal command called by blyte itself; omitted from `blyte --help` (along with `instructions`, `mock`, `edit-start`, and `edit-finish`).

```text
Fail when the working tree adds comments since a base commit

Usage: blyte comments --base <REV>

Options:
      --base <REV>  Base commit or revision to compare the working tree against
  -h, --help        Print help
```

Dispatched runs invoke `blyte comments` as the first gate step by default (`[dispatch] comments = "gate"`). Configure `[dispatch] comments` in `blyte.toml` or `~/.config/blyte/config.toml` to change this behavior:

| mode | behavior |
|---|---|
| `"gate"` (default) | Fail the gate when added non-doc comments are found. |
| `"review"` | Do not fail the gate; flag added comments in `blyte review` instead. |
| `"off"` | Skip comment checking entirely. |

## blyte cost

```text
Show conversation model and implementer costs

Usage: blyte cost [OPTIONS]

Options:
      --session <ID>       Session identifier to filter by (an unknown session prints zero totals and exits 0)
      --by-session         Break down totals by session id
      --since <UNIX_SECS>  Filter runs at or after this Unix timestamp in seconds
      --repo <PATH>        Repository path to filter by
      --json               Output totals as JSON
  -h, --help               Print help
```

## blyte statusline

```text
Print Claude Code's status line with blyte costs

Usage: blyte statusline [OPTIONS]

Options:
      --after <COMMAND>  Command to generate the base line before appending blyte costs (5 s timeout; override in ms with BLYTE_STATUSLINE_AFTER_TIMEOUT_MS)
  -h, --help             Print help
```

## blyte skill print

```text
Print the skill markdown to stdout

Usage: blyte skill print

Options:
  -h, --help  Print help
```

## blyte open

```text
Open a running surface's page by name

Usage: blyte open [OPTIONS] <NAME>

Arguments:
  <NAME>  

Options:
      --open-in <app|browser>  Open the surface in an app window (`app`, default) or the default browser (`browser`)
  -h, --help                   Print help
```

## blyte reload

```text
Reload a running surface onto the installed blyte binary

Usage: blyte reload [OPTIONS] [NAME]

Arguments:
  [NAME]  Surface name or id (defaults to the current folder's running surface)

Options:
      --all   Reload every running surface
  -h, --help  Print help
```

Sends an authenticated `POST /api/reload` request to the target surface (or the current repository's running surface when `[NAME]` is omitted, or every running surface with `--all`). The surface refuses to reload with HTTP 409 Conflict if a model turn is in flight, verifies that the installed `blyte` binary on disk is executable, frees its listener port, and re-execs directly with `--foreground` in its existing session onto the same port, auth token, and resumed surface without disturbing running background dispatches.

## blyte rebuild

```text
Rebuild and install blyte from the current blyte checkout

Usage: blyte rebuild [OPTIONS]

Options:
      --reload  Gracefully reload stale running surfaces after installing
  -h, --help    Print help
```

Locates the `blyte` workspace root from the current working directory, runs `cargo install --path crates/blyte-cli --locked --force`, and verifies the newly installed binary with `blyte --version`. Pass `--reload` to automatically reload every stale running surface onto the freshly installed binary afterward.

## blyte stop

```text
Stop one or more running surfaces

Usage: blyte stop [OPTIONS] [NAME]

Arguments:
  [NAME]  Surface name or id (defaults to the current folder's running surface)

Options:
      --all    Stop every running surface
      --force  Stop even when a model turn is in progress
  -h, --help   Print help
```

Sends an authenticated `POST /api/stop` request to the target running surface (the current folder's running surface when `[NAME]` is omitted, the named or ID surface, or every running surface with `--all`), waits for it to shut down cleanly and remove its registry entry, and reports what was stopped. Returns HTTP 409 Conflict (and exits non-zero) if a model turn is in progress unless `--force` is passed. Exits non-zero with an error when no matching running surface is found.

## blyte mcp

```text
Manage Model Context Protocol (MCP) server configurations

Usage: blyte mcp <COMMAND>

Commands:
  list    List configured MCP servers
  add     Add an MCP server to user configuration
  remove  Remove an MCP server from user configuration
  auth    Authenticate with a remote HTTP MCP server using OAuth 2.1 PKCE
  logout  Clear stored OAuth credentials for an MCP server
  help    Print this message or the help of the given subcommand(s)

Options:
  -h, --help  Print help
```

### Subcommands

- `blyte mcp list [--json]` — lists every configured MCP server from `~/.config/blyte/mcp.json` and the current repository's `.mcp.json` (showing transport/target, source, enabled/trusted status, and approval mode). Secrets are never printed.
- `blyte mcp add <NAME> <URL_OR_COMMAND> [--transport <http|stdio>] [--header KEY=VAL]... [--env KEY=VAL]... [--client-id ID] [--client-secret SECRET] [--callback-port PORT] [--scope SCOPE]... [--approval <read_only|auto|ask>] [--replace] [-- <ARGS>...]` — adds a server to `~/.config/blyte/mcp.json`. Transport is inferred (`http://` or `https://` for Streamable HTTP, otherwise stdio) when `--transport` is omitted. The `--client-id`, `--client-secret`, `--callback-port`, and repeatable `--scope` options configure pre-registered OAuth 2.1 client credentials for remote HTTP servers that do not support Dynamic Client Registration. `${ENV_VAR}` placeholders are supported in `--client-id` and `--client-secret`.
- `blyte mcp remove <NAME>` — removes a user-level server from `~/.config/blyte/mcp.json`.
- `blyte mcp auth <NAME> [--no-open]` — runs an OAuth 2.1 PKCE browser flow against a remote HTTP MCP server using a loopback redirect listener, saves the resulting tokens in `~/.config/blyte/mcp-auth.json`, and verifies the connection. Pass `--no-open` to print the authorization URL instead of opening a browser window.
- `blyte mcp logout <NAME>` — removes stored OAuth tokens for `<NAME>` from `~/.config/blyte/mcp-auth.json`.

### Configuration files

User-level servers live in `$XDG_CONFIG_HOME/blyte/mcp.json` (default `~/.config/blyte/mcp.json`):

```json
{
  "mcpServers": {
    "notion": {
      "url": "https://mcp.notion.com/mcp",
      "approval": "read_only"
    },
    "slack": {
      "url": "https://mcp.slack.com/mcp",
      "approval": "read_only",
      "oauth": {
        "client_id": "${SLACK_CLIENT_ID}",
        "client_secret": "${SLACK_CLIENT_SECRET}",
        "callback_port": 8765,
        "scopes": ["search:read.public", "channels:history"]
      }
    },
    "filesystem": {
      "command": "npx",
      "args": ["-y", "@modelcontextprotocol/server-filesystem", "."],
      "approval": "read_only"
    }
  }
}
```

Repositories can also ship a project-level `.mcp.json` using the same schema. Project-level servers start untrusted and are never spawned or connected until you explicitly trust them (via the web surface's **Trust & Connect** action); trust approvals are recorded in `~/.config/blyte/mcp-trust.json` keyed by repository path and server definition fingerprint, so modifying `.mcp.json` requires re-approval.

### OAuth 2.1 examples (Notion and Slack)

Servers that support Dynamic Client Registration (such as Notion) can be added with just their URL:

```bash
blyte mcp add notion https://mcp.notion.com/mcp
blyte mcp auth notion
```

Servers that do not expose a `registration_endpoint` and require a pre-registered OAuth app (such as Slack at `https://mcp.slack.com/mcp`) need `client_id` (and usually `client_secret` and a fixed `callback_port`):

1. Register `http://127.0.0.1:8765/callback` (matching your chosen `--callback-port`) as an OAuth Redirect URL on your Slack / OAuth App.
2. Add the server with your app's credentials (using `${ENV_VAR}` references so secrets stay out of `mcp.json`) and run `blyte mcp auth`:

```bash
blyte mcp add slack https://mcp.slack.com/mcp \
  --client-id '${SLACK_CLIENT_ID}' \
  --client-secret '${SLACK_CLIENT_SECRET}' \
  --callback-port 8765 \
  --scope search:read.public \
  --scope channels:history
blyte mcp auth slack
```

You can also configure or update `Client ID`, `Client Secret`, `Callback Port`, and `Scopes` directly from the web surface's **Integrations** panel (either in the **Add custom integration** form or via the **OAuth config** section on an HTTP server card).

When the remote server advertises OAuth 2.1 Protected Resource Metadata (`RFC 9728`) and Authorization Server Metadata (`RFC 8414`), `blyte mcp auth` uses the configured `oauth.client_id` (skipping Dynamic Client Registration) or performs Dynamic Client Registration if supported, opens the PKCE authorization URL in your browser, listens on `127.0.0.1:<callback_port>` (or an ephemeral loopback port when unset), exchanges the callback code using `client_secret_post` when a `client_secret` is configured, and stores the access/refresh tokens in `~/.config/blyte/mcp-auth.json`. Configured `client_secret` values are redacted from logs, model output, and API responses.

### Approval modes and per-tool overrides

Every MCP server has an `approval` policy controlling how the conversation model may invoke its tools:

| mode | behavior |
|---|---|
| `read_only` (default) | Tools whose MCP annotations mark them `readOnlyHint: true` (and non-destructive) run automatically; mutating or unannotated tools require approval. |
| `auto` | All tools exposed by the server run without per-call approval. |
| `ask` | Every tool call on the server requires explicit approval. |

Individual tools can override the server's policy using `tool_approvals` in `mcp.json` / `.mcp.json` (or from the web surface's **Integrations** drawer):

```json
{
  "mcpServers": {
    "github": {
      "url": "https://api.githubcopilot.com/mcp/",
      "approval": "read_only",
      "tool_approvals": {
        "create_issue": "auto",
        "delete_branch": "deny"
      }
    }
  }
}
```

Valid per-tool override values are `"auto"` (run without prompting), `"ask"` (always prompt), and `"deny"` (refuse execution). Changing `tool_approvals` in a project `.mcp.json` updates its trust fingerprint and requires re-approval.

When connected MCP servers expose a large tool catalog (more than 10 tools or more than 16 KB of serialized tool schemas), Blyte automatically switches to deferred schema loading: instead of sending every MCP tool's full JSON schema on every turn, the conversation model sees a compact `mcp_load_tools` catalog tool and activates full schemas on demand (up to 16 active tools with LRU eviction).

### Web surface Integrations panel

Running surfaces expose an **Integrations** button in the top bar displaying the number of connected MCP servers (and an attention dot when an enabled integration needs OAuth, is untrusted, or has an error). Clicking **Integrations** opens a drawer where you can:

- use one-click **Notion** (`https://mcp.notion.com/mcp`) and **Slack** (`https://mcp.slack.com/mcp`) quick-add presets to configure the server and open its OAuth 2.1 authorization page in a browser tab;
- view every user and project integration's status (`connected`, `needs auth`, `authorizing…`, `disabled`, `untrusted`, `error`), toggle servers on or off, change their approval mode (`read_only`, `auto`, `ask`), and inspect discovered tools (with `read-only` vs. `approval required` badges);
- run contextual actions (**Connect / Re-auth**, **Trust & Connect** for untrusted `.mcp.json` servers, **Reconnect**, **Sign out**, and **Remove** for user servers);
- add custom Remote HTTP or Local stdio integrations directly from the drawer.

While the drawer is open or an OAuth flow is in progress, the panel refreshes automatically so completing browser sign-in updates the server to `connected` and populates its tool list without reloading the page.

## Configuration layering (`config.toml`, `blyte.toml`, `--config`)

`blyte` resolves TOML configuration through three layers merged in precedence order (lowest to highest), with CLI flags always taking highest precedence:

| precedence | layer | path / source | missing file |
|---|---|---|---|
| 1 (lowest) | User global config | `$XDG_CONFIG_HOME/blyte/config.toml` (fallback `~/.config/blyte/config.toml`) | Optional (no-op) |
| 2 | Repo config | `<repo_root>/blyte.toml` (falls back to main checkout in linked worktrees) | Optional (no-op) |
| 3 | Explicit caller config | `--config <PATH>` CLI flag or `BLYTE_CONFIG` env var (`--config` wins over `BLYTE_CONFIG`) | **Fail fast** naming the path |
| 4 (highest) | CLI flags | `--gate`, `--model`, `--yolo`, etc. | — |

Merge rules:

- Omitted fields in higher layers never clobber values set in lower layers (including booleans such as `[surface] yolo`, `[surface] web`, `[surface] include_default_process`, and `[dispatch] fix_round`).
- `[dispatch.env]` merges key-by-key with higher layers overriding matching keys.
- `[dispatch] allow_read` and `[review] risky` append and deduplicate in precedence order.
- `[[surface.auth_checks]]` merges across `~/.config/blyte/auth-checks.toml`, user `config.toml`, repo `blyte.toml`, and `--config`, deduplicated by case-insensitive `name` with higher layers winning.
- Invalid TOML or invalid values in any loaded layer fail fast naming the offending file path.
- `--config <PATH>` is preserved across `blyte reload` / `POST /api/reload` and detached surface launches.

## Surface configuration (`[surface]`)

Configure live surface behavior under `[surface]` in user `config.toml`, repo `blyte.toml`, or an explicit `--config` file:

```toml
[surface]
publish = "auto"
land_check = "gh pr checks {pr}"
web = true
include_default_process = true
```

| key | default | meaning |
|---|---|---|
| `publish` | `"auto"` | Controls the surface's `publish` tool: `"auto"` pushes combined branches and opens pull requests without prompting; `"ask"` requires explicit user approval first. |
| `land_check` | none | Shell command required before the surface's `land` tool merges a pull request (`{pr}` is replaced with the pull request number). |
| `web` | `true` | Enables the built-in surface-only `web_fetch` and `web_search` tools (also toggleable live in the web surface UI; always disabled for dispatched implementers and `tell` turns). |
| `include_default_process` | `true` | Includes blyte's built-in default workflow process prompt (`process.md`) in the surface conversation model's instructions. Set to `false` to omit it and steer the surface solely with the blyte tool reference and your `AGENTS.md` files (`~/.config/blyte/AGENTS.md` and `<repo>/AGENTS.md`). |
| `[[surface.auth_checks]]` | `[]` | Repeatable list of custom CLI authentication health checks (see below). |

### Custom CLI auth checks (`[[surface.auth_checks]]`)

The web surface's provider health endpoint (`GET /api/health/provider`) and health banner can also monitor custom CLI sessions (such as AWS SSO, Vault, or internal CLIs) alongside LLM provider credentials.

Configure repository-level checks in `blyte.toml` using `[[surface.auth_checks]]`:

```toml
[[surface.auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity >/dev/null"
login = "aws-sso login -S default"
timeout_secs = 15
```

| field | required | meaning |
|---|---|---|
| `name` | yes | Display label shown in the health banner (e.g. `AWS SSO auth expired`) and passed to `POST /api/health/provider/reauth`. |
| `check` | yes | Shell command run via `sh -c`; exit code `0` means healthy, non-zero (or timeout) surfaces `status = "auth_expired"` with secret-redacted output. |
| `login` | yes | Shell command shown with **Copy** and executed asynchronously when clicking **Re-authenticate** (`POST /api/health/provider/reauth`). |
| `timeout_secs` | no | Timeout in seconds for `check` (default `15`, clamped to `1..=60`). |

To apply custom auth checks across every repository on your machine without modifying each `blyte.toml`, define them in `~/.config/blyte/auth-checks.toml` (or `$XDG_CONFIG_HOME/blyte/auth-checks.toml`) using either `[[auth_checks]]` or `[[surface.auth_checks]]`:

```toml
[[auth_checks]]
name = "AWS SSO"
check = "aws sts get-caller-identity >/dev/null"
login = "aws-sso login -S default"
```

User-level and repository-level checks are merged by `name`, with entries in `blyte.toml` overriding user-level entries of the same name. Results are cached for 60 seconds (`?force=1` or **Re-check** bypasses the cache). When multiple checks are unhealthy, top-level banner priority is surface LLM provider, then dispatch LLM provider, then the first unhealthy custom auth check.

## Environment

| variable | meaning |
|---|---|
| `BLYTE_CONFIG` | explicit TOML configuration file path (overridden by `--config <PATH>`); fails fast if missing or unreadable; empty turns it off |
| `BLYTE_MODEL` | default for `--model` |
| `BLYTE_OPEN_IN` | default for `--open-in` on `blyte` and `blyte open`: `app` (default) opens a Chrome, Chromium, Edge or Brave app window (falling back to the default browser with a notice on stderr if none is installed); `browser` opens the default browser without the notice |
| `GEMINI_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OPENAI_BASE_URL`, `OPENROUTER_API_KEY`, `OLLAMA_HOST`, `OLLAMA_API_KEY` | provider credentials and endpoints; never passed to commands |
| `BRAVE_SEARCH_API_KEY`, `TAVILY_API_KEY` | optional search API keys for the surface's `web_search` tool (uses Brave first, then Tavily, then falls back to DuckDuckGo HTML); never passed to commands |
| `GOOGLE_CLOUD_PROJECT`, `CLOUDSDK_CORE_PROJECT`, `GOOGLE_CLOUD_LOCATION` | project and location for Vertex AI models (`vertex/<model>`); never passed to commands |
| `CODEX_HOME` | where the ChatGPT provider looks for `auth.json` (default `~/.codex`) |
| `GOOGLE_API_KEY` | read for Gemini when `GEMINI_API_KEY` is not set; never passed to commands |
| `BLYTE_ENV_FILE` | the file provider keys are loaded from (default `~/.config/blyte/env`); empty turns loading off |
| `BLYTE_MODEL_TIMEOUT_SECS` | limit for one model call: 180 s by default, 1800 s for a streamed Gemini call |
| `BLYTE_MODEL_IDLE_TIMEOUT_SECS` | how long a streamed Gemini call may stay silent before it fails (default 300 s) |
| `BLYTE_GEMINI_THOUGHT_SUMMARIES` | `1` / `true` / `on` turns on Gemini's thought summaries (`includeThoughts`, off by default) |
| `BLYTE_VERTEX_EXPLICIT_CACHE` | `0` / `false` / `off` disables Vertex AI explicit context caching (`cachedContents`, enabled by default) |
| `BLYTE_VERTEX_CACHE_TTL_SECS` | TTL in seconds for Vertex AI explicit cached content (default `1800`) |
| `BLYTE_GATE_SLOTS` | how many gates may run at once on the machine (default a quarter of the cores, at least 2) |
| `BLYTE_STATE_DIR` | where blyte keeps its state, such as the list of repositories the dashboard reads (default `$XDG_STATE_HOME/blyte` or `~/.local/state/blyte`) |
| `BLYTE_STATUSLINE_AFTER_TIMEOUT_MS` | timeout in milliseconds for `blyte statusline --after` (default `5000`; must be a whole number greater than 0) |
| `BLYTE_NO_UPDATE_CHECK` | `1` turns off the check for a newer release |

Models prefixed with `vertex/` (such as `vertex/gemini-4-argon`) reach Gemini through Vertex AI using Google Cloud Application Default Credentials instead of an API key. Authenticate by running `gcloud auth application-default login`. The cloud project is read from `GOOGLE_CLOUD_PROJECT` (or `CLOUDSDK_CORE_PROJECT`), and the location from `GOOGLE_CLOUD_LOCATION` (default `global`).
