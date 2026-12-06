# How it works

`blyte` puts a conversation surface in front of isolated, sandboxed, verified implementer runs. Each change moves through the system in the order below.

## The surface and the conversation model

Running `blyte` in a repository such as `alpha` or a plain folder such as `notes` starts a detached local surface bound to `127.0.0.1` with a session token. By default it opens in an app window or browser (`--open-in`) served from modular web assets (`crates/blyte-cli/assets/surface/`), with replies streamed live token by token over SSE (`/api/session/stream`), `! <cmd>` / `!! <cmd>` host shell shortcuts, `Escape`-to-cancel, `Cmd+Shift+F` chat search, and an interactive Welcome tour (`?`). Passing `--terminal` keeps the conversation in your terminal, and `--foreground` keeps the server attached.

Inside the surface, a conversation model reads files, searches the folder, runs read-only commands, and plans work with you. Configuration layers user defaults (`~/.config/blyte/config.toml`), optional repository settings (`blyte.toml`), an explicit `--config` / `BLYTE_CONFIG` overlay, and CLI flags. Personal rules in `~/.config/blyte/AGENTS.md` and repository rules in `AGENTS.md` are appended to its instructions (with external-harness skill blocks stripped automatically) and hot-reload between turns when edited; set `[surface] include_default_process = false` to omit blyte's built-in workflow process prompt and steer the surface purely through your own `AGENTS.md` files.

The conversation model can also use surface-only research and integration tools:

- **Built-in web tools (`web_fetch`, `web_search`):** enabled by default (`[surface] web = true`, toggleable in the surface UI) for fetching public HTTPS pages and searching the web with SSRF protections. They are never exposed to dispatched implementers and are disabled during turns triggered by another surface via `tell`.
- **MCP client:** connects to user (`~/.config/blyte/mcp.json`) and explicitly trusted project (`.mcp.json`) Model Context Protocol servers over stdio or Streamable HTTP with OAuth 2.1 PKCE. When connected servers expose a large catalog (more than 10 tools or 16 KB of schemas), blyte switches to deferred schema loading (`mcp_load_tools`) so full tool schemas are activated only on demand.

The surface continuously monitors credentials via deterministic, non-LLM health checks (`GET /api/health/provider`) for both the configured LLM providers and any custom CLI auth checks (`[[surface.auth_checks]]` or `~/.config/blyte/auth-checks.toml`), surfacing expired sessions with one-click re-authentication.

For small, self-contained changes (up to 3 files), the conversation model can perform a **direct edit** (`blyte edit-start` / `blyte edit-finish`) inside an isolated worktree, verified by the repository's gate and recorded just like a dispatch. For larger changes or deep investigation, it invokes `blyte` to dispatch an implementer run. Opt-in **YOLO mode** (`--yolo`, `[surface] yolo = true`, or the top-bar toggle) auto-approves direct user turns (unsandboxed commands, writes, MCP tools, `publish`, and `land`) while keeping `tell` isolation, OS sandboxes, sealed gates, `land_check`, and secret redaction enforced. Even where writes are permitted, protected paths (credential stores, `.env` files, shell start-up files, git config, login autostart folders, `PATH` binary folders, and `blyte`'s own files) are blocked. See [Getting started](getting-started.md), [Security](security.md), and [Usage](usage.md).

## Dispatch

When you agree on a task, the conversation model sends it out with `blyte dispatch <id>`, passing the task description, a request id that groups related runs, and the repository's verification gate from layered config. For read-only questions, `blyte dispatch --research` runs in a scratch directory instead of changing the repository, requires a non-empty `report.md` checked by `test -s report.md`, and copies the finished report back. Every dispatch ends with a JSON summary reporting its outcome (`verified`, `gate_failed`, `budget_exhausted`, `blocked`, or `error`), commits, turns, duration, and cost in USD. See [Workflow](workflow.md).

## The worktree

In a git repository, each code dispatch creates an isolated git worktree at `.wt/<id>` on a new branch `wip/<id>`. Your main checkout stays clean, independent runs can execute in parallel, and a follow-up run can start from an earlier run's branch. In a folder that is not a git repository, such as `notes`, `blyte` takes a snapshot first, holds an in-place lock so two runs do not collide, limits edits to the `write` and `edit` tools while shell commands stay read-only on that folder, and records the diff so `blyte undo <id>` can restore the previous state. See [Workflow](workflow.md).

## The implementer and its sandbox

Inside the worktree, the implementer runs a synchronous tool loop (`read`, `write`, `edit`, `bash`, `glob`, `grep`) backed by any configured model provider. Commands run one at a time to completion and older tool output is folded automatically as context grows so the prompt stays append-only for provider prefix caching.

Every shell command runs in an OS sandbox: Seatbelt on macOS and Landlock on Linux. Both restrict writes to the workspace, git common directory, temporary directories, and standard developer tool caches, and both block access to credential stores and environment secrets. On Linux, Landlock restricts reads to an allowlist of system directories, the workspace, tool caches under `$HOME`, and paths granted with `--allow-read`; on macOS, Seatbelt denies reading credential stores and environment secret files. API keys and tokens are stripped from child environments, tool and gate outputs pass through secret redaction, and `--network` controls outbound network access. See [Security](security.md) and [Providers](providers.md).

## The gate

Before blaming a task for a failing check, `blyte` checks the base commit against the configured gate (`[dispatch] base_check`, disabled with `--no-base-check`); if the base already fails, the run stops as `blocked`. Trees that pass are cached so the same base tree is not rechecked. When the implementer stops calling tools, the harness runs the configured gate step by step. On retries, steps that failed last time run first, and failure output goes back to the implementer until the gate exits 0 or a budget runs out (attempt and USD cost caps apply by default; turn and wall-clock limits are opt-in for dispatches via `--max-turns`/`--max-seconds` or `[dispatch]`). Comment checking (`[dispatch] comments`, backed by `blyte comments`) defaults to running as part of the gate so new code comments fail verification unless set to `"review"` or `"off"`. See [Architecture](architecture.md).

## The second-model review

After a code run finishes as `verified`, `blyte` runs mechanical checks on the worktree (changed files against the task, commit subjects, host commands, outside reads, risky paths configured under `[review] risky`, and fallback patterns) and writes `.wt/<id>.checks.json`. When those checks raise a flag, match a risky path, or find fallback candidates, `blyte` runs a second-model review (`blyte review <id> --model-review`) against the task and diff and writes `.wt/<id>.model-review.json`. If the review confirms fallbacks or raises concerns and `[dispatch] fix_round` is enabled (the default), `blyte` runs one automatic fix round in the same worktree, re-runs the gate, and re-checks the diff. See [Workflow](workflow.md) and [Reports](reports.md).

## Verdicts

Any finished run can be inspected with `blyte review <id>` and given a verdict with `blyte review <id> --verdict <accepted|fixed|redone|dismissed>`, recorded in `.wt/<id>.verdict.json`. An `accepted` verdict marks the run ready to combine, while `fixed`, `redone`, and `dismissed` leave a superseded or discarded run out of combination. Recording a verdict triggers cleanup for finished worktrees, and `blyte clean` removes merged or resolved worktrees and branches (with `--caches` reclaiming cached build target directories) while leaving running, uncommitted, or unreviewed runs untouched. See [Workflow](workflow.md).

## Combining, publishing and landing

Once all active runs for a request pass and clear review, `blyte combine <request>` cherry-picks them in order onto a work branch `blyte/<request>` inside `.wt/combine-<request>`, verifies the combined tree with the repository's gate (skipping the gate if that exact tree already passed), and writes `.wt/combined/<request>.json`.

The conversation model's `publish` tool combines a ready request on demand if it has not been combined yet, pushes `blyte/<request>` to `origin`, and opens a pull request with `gh pr create` (or updates an existing open PR on republish); `[surface] publish` defaults to `"auto"`, or can be set to `"ask"` so the surface prompts you to approve the branch, commit, title, and body first.

To merge an open pull request, the conversation model calls its `land` tool: landing requires `[surface] land_check` (auto-detected by `blyte init` when possible), runs that command with `{pr}` replaced by the pull request number, asks for your approval (unless auto-approved in YOLO mode), squash-merges via `gh pr merge` matching the approved head commit, and fast-forwards the local default branch if it is clean. Immediately after landing succeeds, blyte runs automatic post-land worktree cleanup (`clean_after_land`), removing the combine worktree and branch along with the request's merged run worktrees and branches (while keeping any worktree still in use) and pruning git worktree metadata. See [Workflow](workflow.md) and [Usage](usage.md).

## Several surfaces on one machine

You can run separate surfaces at the same time in different folders, such as `alpha` and `notes`. Each running surface registers its name (`--name`), folder, process id, binary version/fingerprint, and local URL in `blyte`'s state directory. From a shell, `blyte surfaces` lists running surfaces, `blyte open <name>` opens one, `blyte reload` gracefully reloads a surface onto a newly installed binary, `blyte stop` shuts one down cleanly, and `blyte tell <name> <message>` sends a message (with `--from` labelling the sender). Inside a surface, the conversation model has `surfaces` and `tell` tools so one surface can ask another for context or hand off a note. Incoming messages are queued and run as turns attributed to the sender, and a turn started by another surface never uses YOLO and cannot publish, land, run `!`/`!!`, or call web tools on your behalf. See [Usage](usage.md).

## What is recorded on the machine

In a git repository, run artifacts live in `.wt/` under the repository root: `.wt/<id>.start.json`, `.wt/<id>.json`, `.wt/<id>.report.json`, `.wt/<id>.log`, `.wt/<id>.checks.json`, `.wt/<id>.model-review.json`, `.wt/<id>.verdict.json`, and combined records in `.wt/combined/`. Surface state (conversations, runtime logs, active surface registrations, and non-git folder run records and snapshots) lives in `blyte`'s state directory (`$BLYTE_STATE_DIR`, `$XDG_STATE_HOME/blyte`, or `~/.local/state/blyte`). Every conversation turn, implementer run, and second-model review appends a record of token counts and cost in USD to the machine-wide usage log (`$BLYTE_USAGE_LOG`, `$XDG_STATE_HOME/blyte/usage.jsonl`, or `~/.local/state/blyte/usage.jsonl`), which `blyte cost` reads to report spend in USD. See [Reports](reports.md).

## Under another harness

You do not have to use `blyte`'s own surface to get isolated worktrees, sandboxed execution, and gated verification. Another agent or a shell script can call `blyte dispatch`, `blyte status`, `blyte wait`, `blyte review`, `blyte combine`, and `blyte clean` directly and read the JSON summaries and `.wt/` records. See [Workflow](workflow.md) and [Architecture](architecture.md).
