# Daily workflow

Run `blyte` in a repository to start the live workstation in an app window (or in the terminal with `blyte --terminal`). You talk to a conversation model over live SSE token streams, run workspace shell commands inline with `!`, connect zero-key web search and MCP servers, hand clear changes to parallel implementer runs in isolated git worktrees, review diffs, combine passed runs onto a branch, publish a pull request, and land it with your approval.

If you already work inside Claude Code or Codex CLI, `blyte` also runs as a sealed-gate implementer underneath that harness. See [Using blyte from another harness](#using-blyte-from-another-harness).

## Starting the live surface

Inside a repository with a `blyte.toml` (see [Getting started](getting-started.md)), start a surface:

```bash
blyte
```

Bare `blyte` launches the local web surface in an app window. Pass `--terminal` to stay in the terminal (`blyte --terminal`), where `/help` and `/exit` are built in.

Useful startup flags:

- `--name NAME` names the surface (default: the directory name).
- `--resume NAME` restarts a stopped surface by name or id with its previous transcript.
- `--port N` sets the listening port (default: a free port).
- `--no-open` starts the surface and prints its URL without opening a window.
- `--open-in app|browser` chooses a dedicated app window (`app`, default) or the default browser (`browser`).
- `--days N` sets how many days of finished runs to load (1 to 31, default 14).

On startup, the surface runs **non-LLM provider health checks** to verify provider credentials and endpoints without spending tokens, plus any custom CLI checks configured under `[[surface.auth_checks]]` (such as AWS SSO or `gcloud`). If a session or key is missing or expired, a top banner surfaces the exact remediation command with **Re-authenticate**, **Copy**, and **Re-check** actions.

## Navigating the live web surface

The web workstation keeps conversation, background execution, and review in one view:

- **Live SSE token streaming (`Design`):** Assistant replies, thinking summaries, and tool calls stream token-by-token over Server-Sent Events. Press `Return` to send, `Shift+Return` for a newline, or `Ctrl+Return` to interrupt an active turn.
- **Command Palette (`Cmd+K` / `Ctrl+K`):** Jump between tabs (`Design`, `Review`, `Activity`, `Runs`, `Requests`, `System`, `Data`), switch models or thinking effort, open live run logs, switch surfaces, or trigger reloads from the keyboard.
- **Context-window popover:** Click the context-window ring in the top bar to inspect active tokens, fold budget, active vs. folded messages, MCP tool count, prompt cache hit rate (`% cached` for the last turn and session), last and average **TTFT** latency, model, and effort — and click **Reset context** to clear model context while keeping your chat scrollback intact.
- **`N running` pill & live run log drawer:** Whenever one or more implementer runs are active, a conditional `N running` pill appears in the top bar. Click it — or click **View live log** on a running item in `Runs` — to slide open the **live run log tailing drawer** showing live output, active tool, gate status, and a direct **View in Review** jump when the run finishes.
- **Review diffstat/model/cost strip:** Each card in `Review` displays a compact header strip with its diffstat (`+N -M`), model, and USD cost before you expand **Details**.
- **Surface Switcher:** Click the repository name in the top bar to switch between running surfaces across repositories, stop any surface (with two-click confirmation, force-stop when busy, and automatic redirect to another running surface if you stop the active one), or click **`Reload all stale`** after upgrading or rebuilding `blyte`.

### Direct shell commands (`! <command>`)

In the web composer, prefix a message with `!` (for example `! git status` or `! cargo test --lib`) to enter shell mode. The composer highlights with a shell indicator and changes the submit button to **Run**.

- The command runs directly via `sh -c` in the repository root with your host environment, without waiting for an approval prompt.
- Output, exit code, and duration render inline as a shell card and persist across reloads and `--resume`.
- A bounded, secret-redacted copy of the command, exit code, and output is appended to conversation history, and `blyte` automatically wakes the model to respond to what happened.
- Inter-surface `tell` messages never trigger `!` shell execution.

### Multi-surface control and reloading

When running several surfaces across repositories (for example `alpha` and `notes`), inspect, message, reload, or stop them from any shell:

```bash
blyte surfaces                    # list running surfaces (--json, --stopped)
blyte open alpha                  # open a running surface (--open-in app|browser)
blyte tell alpha "run the tests"  # send a message to another surface (--from LABEL)
blyte reload --all                # gracefully reload running surfaces
blyte stop alpha                  # stop a running surface (--all, --force)
blyte rebuild --reload            # rebuild from checkout and reload all stale surfaces
```

The conversation model can also list and message peer surfaces via its `surfaces` and `tell` tools. Messages arriving from another surface carry no user authority and can never approve privileged actions.

## Integrations: web tools and MCP

Open the **Integrations** drawer from the top bar to manage built-in web tools and MCP servers without leaving chat:

- **Built-in `web_fetch` and `web_search`:** SSRF-safe (private/loopback/link-local addresses blocked), zero-API-key web search and page fetching are enabled by default (`[surface] web = true` in `blyte.toml`). Toggle them on or off anytime in **Integrations** or via `blyte.toml`.
- **Native MCP client:** Connect local **stdio** servers or remote **Streamable HTTP** servers (with **OAuth 2.1 PKCE** support). One-click **Notion** and **Slack** presets are built into the Integrations panel, or manage servers from the CLI with `blyte mcp add` / `auth` / `list` / `remove`.
- **Deferred tool schema loading:** Connected MCP tools are catalogued without bloating every turn's system prompt; schemas activate on demand when the model needs them.
- **Per-tool `Always allow`:** MCP servers default to `read_only` approval (auto-approving read-only tools and prompting on mutations). When an approval card appears in chat, click **Always allow this tool** to remember that specific server/tool pair permanently.

## Rules, direct edits, and prompt ablation

`blyte` standardises custom instructions on **`AGENTS.md`**:

- Personal rules live in `~/.config/blyte/AGENTS.md` (or `$XDG_CONFIG_HOME/blyte/AGENTS.md`).
- Repository rules live in `AGENTS.md` at the repo root.

Both files load automatically for the conversation model and implementer runs.

Under `blyte`'s built-in conversation process (`blyte instructions --default-process`):

- Questions answerable in about five file reads are answered directly; deeper investigations go to read-only `--research` runs.
- Documentation changes and clear edits touching **up to three files** are made directly via scoped direct edits (`blyte edit-start` / `blyte edit-finish`), which still run inside an isolated worktree and pass through the sealed gate and review.
- Larger clear changes go straight to an implementer run without unnecessary upfront code reading.

The conversation model's own shell is sandboxed by default with outbound network `off`; writes are limited to `.wt/tasks`, temporary directories, and open direct-edit worktrees. Any unsandboxed command requires your approval.

If you want to run prompt ablation experiments or replace `blyte`'s built-in `process.md` workflow with your own `AGENTS.md` instructions, set `[surface] include_default_process = false` in `blyte.toml`.

## Spec, plan, and `blyte plan`

For a single clear request, ask for it directly. One focused implementer run avoids duplicating context across multiple runs and eliminates avoidable merge conflicts.

For larger work with several independent parts:

1. Agree on a short spec in conversation and save it (for example under `docs/specs/`).
2. Write a plan file with one `### Task` section per unit of work (for example `### Task A1: parse notes`). List dependencies in the task text (for example `**Depends on:** A1`).
3. Run `blyte plan` on the plan file to see what is ready:

```bash
blyte plan docs/plans/alpha.md
blyte plan docs/plans/alpha.md --json
```

`blyte plan` reads the `### Task` headings and dependencies and prints each task's state:

| State | Meaning |
|---|---|
| `merged` | The task's run is merged |
| `review` | A run finished and is waiting for review; prints `blyte review <id>` |
| `running` | A run is still active; prints `blyte status <id>` |
| `dead` | A run stopped without writing a summary; prints `blyte status <id>` |
| `ready` | Dependencies are merged; prints the ready `blyte dispatch` command |
| `waiting` | Waiting on earlier tasks listed after `waiting on` |

Each ready line prints a dispatch command that extracts the task directly from the plan file:

```bash
blyte dispatch A1 --plan docs/plans/alpha.md --plan-task "Task A1"
```

## Dispatching independent tasks in parallel

Independent tasks touching disjoint files can run concurrently. On the live surface, the conversation model calls the `blyte` tool with `background: true` and groups related runs under `--request <id>`.

Each dispatch creates an isolated git worktree at `.wt/<id>` on branch `wip/<id>` and verifies its work against `[dispatch] gate` from `blyte.toml` (or `--gate`). Keep tightly coupled work in a single run so parallel runs do not re-read the same subsystem or collide on the same files; leave shared wiring files to a small follow-up task.

## Checking progress: `blyte status` and `blyte wait`

On the live surface, finished background runs are reconciled automatically and reported back to `Design` and `Review`, while active runs can be tailed live in the run log drawer.

From a terminal or script, inspect or wait for runs with:

```bash
blyte status A1           # state, elapsed time, and summary once done
blyte status A1 --json    # machine-readable status
blyte wait A1 A2          # wait for all named runs to finish
blyte wait A1 A2 --any    # return as soon as one run finishes
blyte wait A1 A2 --timeout 180
```

`blyte wait` defaults to a 280-second timeout (exit `2` on timeout) so shell callers stay under a 300-second command limit.

## Reviewing runs and recording verdicts

Inspect a finished run from the `Review` tab (where every card shows diffstat, model, and cost) or from the CLI with `blyte review`:

```bash
blyte review A1                 # commits, changed files, checks, flags, report
blyte review A1 --diff          # include the full diff
blyte review A1 --model-review  # run a fresh model review of the diff against the task
```

Check the automated flags before accepting a run:

- **Base check (`blocked`):** Unless the base tree already passed, `blyte dispatch` checks the untouched base commit in `.wt/<id>.base` alongside the implementer's first turns. If the base commit already fails the gate, the run stops as `blocked`. Fix the base commit first, or pass `--no-base-check` when the task itself fixes the broken check.
- **Comments check:** By default (`[dispatch] comments = "gate"`), the gate prepends `blyte comments` and fails on added explanatory comments (doc comments and tool directives are exempt). Set `"review"` to flag comments in review instead, or `"off"` to disable.
- **Risky paths, fallbacks, and external environments:** Review flags warn when `[review] risky` globs were touched, when fallback patterns were added (triggering a fresh model review and optional `[dispatch] fix_round`), or when logs suggest an external dependency environment was used.

Record a verdict once you have checked the run:

```bash
blyte review A1 --verdict accepted --notes "matches the spec"
blyte review A1 --verdict fixed --notes "adjusted one error message"
blyte review A1 --verdict redone --notes "task description was incomplete"
```

Verdicts are `accepted` (merged as produced), `fixed` (merged after a small edit), and `redone` (discarded and replaced). A held run or a run with uncleared flags pauses automatic combining until it is cleared.

## Follow-up tasks

When a run is close but needs adjustments, make a small fix yourself or dispatch a follow-up from its branch:

```bash
blyte dispatch A1b follow-up.md --base wip/A1 --request alpha
```

If the task description itself was wrong, fix the task, mark the earlier run `redone` so `blyte combine` skips it, and dispatch a fresh run from the base commit.

## Combining

Once every active run for a request is `verified` with no holds or uncleared flags, the live surface combines them automatically. You can also invoke `blyte combine` directly:

```bash
blyte combine alpha
```

`blyte combine <request>` cherry-picks commits from the request's passed runs onto `blyte/<request>`, skips `redone` runs, runs the repository's gate on the combined tree, and records the result in `.wt/combined/<request>.json` (`combined`, `conflict`, or `check_failed`).

If two parallel runs conflict or fail the gate together, `blyte combine` reports the conflicting files or failing step so you can resolve them or dispatch a targeted fix.

## Publishing

Implementer runs cannot push or merge. Publishing runs through the live surface's `publish` tool once a request is `combined`, pushing `blyte/<request>` to `origin` and opening a PR against the default branch via `gh pr create` (refusing to push from the default branch).

Approval is governed by `[surface]` in `blyte.toml`:

```toml
[surface]
publish = "auto"   # default: push and open the PR without prompting
```

Set `publish = "ask"` to inspect the branch, commits, title, and body and approve before pushing.

## Landing

Landing a published PR uses the live surface's `land` tool. Configure `[surface] land_check` in `blyte.toml` with the command that must pass before merging (`{pr}` expands to the PR number):

```toml
[surface]
land_check = "gh pr checks {pr} --watch"
```

When asked to land a request, `land`:

1. Verifies via `gh pr view` that the PR is open, not a draft, has no conflicts, and still points at the published commit.
2. Checks out the published commit in a detached worktree under `.wt/land-<number>` and runs `land_check`, saving output to `.wt/land-<number>.check.log`.
3. Asks for your explicit approval (landing always requires approval).
4. Squash-merges via `gh pr merge --squash --match-head-commit`.
5. Fetches `origin/<default-branch>` and fast-forwards your local default branch if it is checked out and clean.

## Cleaning up worktrees: `blyte clean`

Once a run's work is merged, marked `redone`, ended `no_changes`, or is older than 14 days, subsequent `blyte dispatch` calls clean removable worktrees automatically in the background. Run `blyte clean` anytime for an explicit pass:

```bash
blyte clean --dry-run        # show what would be removed
blyte clean                  # clean the current repository
blyte clean --older-than 7   # treat unmerged worktrees older than 7 days as removable
blyte clean --all            # clean every registered repository
```

## Read-only research runs

Use `--research` to investigate a codebase question without modifying files:

```bash
blyte dispatch R1 /abs/path/to/question-R1.md --research
blyte dispatch R1 /abs/path/to/question-R1.md --research --report-to docs/research/notes.md
```

A research run executes in a scratch directory under `.wt/<id>`, reads the repository by absolute path, cannot modify the repository, and writes `report.md` (copied to `.wt/<id>.report.md` and `--report-to` if specified). Its wall-clock time and turns are unlimited by default (opt in with `--max-seconds` or `--max-turns`). Its gate checks that every cited `path:line` exists, every quoted code block matches the file, and (unless `--no-claim-check` is passed) every prose claim is supported by the cited lines.

Keep research questions focused on one subsystem (roughly ten files or fewer), run independent questions in parallel, and build up in rounds from verified reports. Include four headed sections:

- `## Objective`
- `## Start from`
- `## Out of scope`
- `## Answer format`

Run `blyte dispatch R1 --research` with no question file to print the template. Reports starting with `> **Not verified.**` came from runs that did not pass and should be treated as drafts.

## Working outside a git repository

Bare `blyte`, `blyte --terminal`, and `blyte dispatch` also work in a plain folder without git:

- Dispatches run in place against the folder instead of creating `.wt/<id>` and `wip/<id>`.
- No gate is required; an ungated run that changes files exits `0` with outcome `finished` (gated runs exit `0` with `verified`).
- Before changing files, `blyte` saves a snapshot so you can roll back any run with `blyte undo <id>` (or the **Undo** button in `Review`).

## Using blyte from another harness

You can keep Claude Code or Codex CLI as your conversation harness and delegate verified implementation runs to `blyte dispatch`. Delegating implementation keeps the planning session focused on design, review, and coordination while each implementer runs in a fresh, isolated worktree behind your repository's sealed gate.

### Installing the skill

```bash
blyte skill install                              # Claude Code (personal ~/.claude)
blyte skill install --harness codex              # Codex CLI
blyte skill install --harness all                # both Claude Code and Codex CLI
blyte skill install --project                    # install into the current repository
```

For Claude Code (personal install), `blyte skill install` writes:

- The implementer skill (`SKILL.md`) and default-delegation block in `~/.claude/CLAUDE.md` (skip with `--no-default`).
- A `blyte:context` block in `~/.claude/CLAUDE.md`.
- `statusLine` (`blyte statusline`) and `autoCompactWindow` (200,000) in `~/.claude/settings.json` (skip with `--no-statusline` and `--no-autocompact`).
- `BLYTE_MODEL` in `~/.config/blyte/env` (prompting interactively, or pass `--model <ID>`).

For Codex CLI (personal install), it writes the skill, the default block in `~/.codex/AGENTS.md`, and the Codex rules file. Pass `--force` to overwrite a modified skill file. Inspect or remove anytime:

```bash
blyte skill print
blyte skill uninstall --harness claude   # also accepts --project and --harness codex|all
```

### The external-harness loop

When driving `blyte` from Claude Code or Codex CLI (see [Writing tasks](writing-tasks.md) for task structure):

1. **Plan:** Agree on changes, split independent work into tasks, and run `blyte plan <plan>` when working from a plan file.
2. **Dispatch:** Run `blyte dispatch <id> <task_file>` (or `--plan` and `--plan-task`), starting independent tasks in parallel and collecting them with `blyte wait <id>... --any`.
3. **Review:** Inspect each finished run with `blyte review <id>` (add `--diff` when flagged or risky), then record a verdict with `blyte review <id> --verdict accepted|fixed|redone --notes "..."`.
4. **Merge:** Merge verified branches one at a time (`git merge --ff-only wip/<id>`), rebasing and re-checking when an earlier merge advances the target branch, or combine runs with `git cherry-pick -x wip/<id>`. Leave cleanup to the next `blyte dispatch` or `blyte clean`.

### Dispatch outcomes and exit codes

`blyte dispatch` prints a JSON summary to stdout when it finishes:

| Exit | Outcome | Meaning |
|---|---|---|
| `0` | `verified` | Changes were made and the gate passed |
| `0` | `finished` | Ungated in-place run finished with changes (outside a git repository) |
| `4` | `no_changes` | The run made no changes (for example, the task was already satisfied) |
| `5` | `blocked` | The gate already failed on the base commit or environment |
| `1` | `gate_failed` | Gate attempts were exhausted without passing |
| `1` | `budget_exhausted` | Wall-clock (`--max-seconds`), turn (`--max-turns`), or cost (`--max-cost`) budget ran out |
| `1` | `error` | Runtime or provider error |
| `2` | (none) | Setup or usage error (such as missing gate in a git repo, invalid arguments, or bad config) |

See [Running tasks](usage.md) for every command and configuration key, and [Writing tasks](writing-tasks.md) for structuring tasks and research briefs.
