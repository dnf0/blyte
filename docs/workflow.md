# Daily workflow

Run `blyte` in a repository to start the live surface. You talk with a model in a local web page (or in the terminal with `blyte --terminal`). The conversation model plans the work, dispatches implementer runs in separate git worktrees, reviews what comes back, combines passed runs onto a branch, publishes a pull request, and lands it once you approve.

If you already work inside Claude Code or Codex, blyte also runs as an implementer under that harness. See [Using blyte from another harness](#using-blyte-from-another-harness) below.

## Starting the surface

Inside a repository with a `blyte.toml` (see [Getting started](getting-started.md)), start a surface:

```bash
blyte
```

Bare `blyte` starts the live web surface and opens it in an app window. Pass `--terminal` to stay in the terminal instead (`blyte --terminal`). In the terminal front end, `/help` and `/exit` are the only slash commands.

Useful startup flags:

- `--name NAME` names the surface (default: the repository directory name).
- `--resume NAME` restarts a stopped surface by name or id with its transcript.
- `--port N` sets the listening port (default: a free port).
- `--no-open` starts the surface without opening a window.
- `--open-in app|browser` chooses an app window (`app`, default) or the default browser (`browser`).
- `--days N` sets how many days of finished runs to load (1 to 31, default 14).

When you run several surfaces across repositories (for example `alpha` and `notes`), you can inspect or talk to them from any shell:

```bash
blyte surfaces                    # list running surfaces (--json, --stopped)
blyte open alpha                  # open a running surface's page (--open-in app|browser)
blyte tell alpha "run the tests"  # send a message to a running surface (--from LABEL)
```

The conversation model can also list and message peer surfaces using its `surfaces` and `tell` tools.

The conversation model's own shell is sandboxed by default with outbound network `off`. Its writes are limited to `.wt/tasks`, temporary directories, and open direct-edit worktrees. Any unsandboxed shell command requires your approval. The model runs `blyte` subcommands through its `blyte` tool.

### Direct shell commands (`! <command>`)

In the web surface composer, prefix a line with `!` (for example `! git status` or `! cargo test`) to switch into shell mode. The composer highlights with a `$ shell` indicator and changes the submit button to **Run**.

- The command runs directly via `sh -c` in the repository root with your host environment, without invoking the model or waiting for approval.
- Output, exit code, and duration appear as a shell card in the transcript and persist across reload and resume.
- A bounded, secret-redacted copy of the command, exit code, and output is added to conversation history so the model has that context on your next message.
- Inter-surface `tell` messages never trigger shell execution, even if they start with `!`.

## Spec, plan, and `blyte plan`

For a single, clear change, ask for it directly. The surface's default process sends a straightforward request straight to one implementer run without splitting it up. Evidence from paired runs showed that one direct run beats unnecessary upfront reading and splitting ([Evidence](evidence.md#the-orchestrator-default-process-corrections-and-no-orchestrator)).

For larger work with several independent parts:

1. Agree on a short spec in conversation and save it (for example under `docs/specs/`).
2. Write a plan file with one `### Task` section per unit of work (for example `### Task A1: parse notes`). List dependencies between tasks in the task text (for example `**Depends on:** A1`).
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

Each ready line prints a dispatch command that pulls the task text straight from the plan file without writing a separate task file:

```bash
blyte dispatch A1 --plan docs/plans/alpha.md --plan-task "Task A1"
```

## Dispatching independent tasks in parallel

Independent tasks from a plan can run at the same time. In the live surface, the conversation model calls the `blyte` tool with `background: true` and passes `--request <id>` so related runs are grouped together.

Each dispatch creates an isolated git worktree at `.wt/<id>` on a new branch `wip/<id>` and runs the repository's gate from `blyte.toml` (or `--gate`).

Keep each independent task in one dispatch, and run separate tasks in parallel rather than splitting one tightly coupled feature across parallel runs. Splitting a single feature cost 30 to 160% more in measured runs because each run re-read the same files ([Evidence](evidence.md#against-claude-doing-the-work-itself)).

For small documentation or single-file edits that do not need a full implementer run, the conversation model can use a scoped direct edit (`blyte edit-start <id> --task "..."` and `blyte edit-finish <id>`), which still runs inside its own worktree and goes through the gate and a review.

## Checking progress: `blyte status` and `blyte wait`

Inside the live surface, finished background runs are reconciled automatically and reported back to the conversation and the web page.

From a terminal or a script, check a running dispatch or wait for a batch to finish:

```bash
blyte status A1           # state, elapsed time, and summary once done
blyte status A1 --json    # machine-readable status
blyte wait A1 A2          # wait for all named runs to finish
blyte wait A1 A2 --any    # return as soon as one run finishes
blyte wait A1 A2 --timeout 180
```

`blyte wait` defaults to a 280-second timeout (exit 2 on timeout) so shell callers stay under a 300-second command limit.

## Reviewing runs and recording verdicts

Inspect a finished run with `blyte review`:

```bash
blyte review A1                 # commits, changed files, checks, flags, report
blyte review A1 --diff          # include the full diff
blyte review A1 --model-review  # ask the implementer model for a first review (trial)
```

Read the check flags in `blyte review` before accepting a run:

- **Base check (`blocked`).** Unless that base tree already passed, `blyte dispatch` checks the untouched base commit in `.wt/<id>.base` in parallel beside the model's first turns. If the base commit already fails the gate, the run stops as `blocked`. Fix the base commit first, or pass `--no-base-check` when the task itself is meant to fix a broken check.
- **Comments check.** By default, the gate prepends `blyte comments` and fails if the run adds explanatory comments (documentation comments and tool directives are allowed). Set `[dispatch] comments = "review"` in `blyte.toml` to report added comments as a review flag instead of failing the gate, or `"off"` to disable the check.
- **Other flags.** Review flags also warn when risky paths (from `[review] risky` in `blyte.toml`) were changed, or when the run may have used an external environment.

Record a verdict once you have checked the run:

```bash
blyte review A1 --verdict accepted --notes "matches the spec"
blyte review A1 --verdict fixed --notes "adjusted one error message"
blyte review A1 --verdict redone --notes "task description was incomplete"
```

The three verdicts are `accepted` (merged as produced), `fixed` (merged after a small edit), and `redone` (discarded and replaced). A run placed on hold in the review queue, or a run with uncleared flags, holds back automatic combining until it is cleared with `accepted` or `fixed` (or left out with `redone`).

## Follow-up tasks

When a run is close but needs changes, either make a small fix yourself or dispatch a follow-up from the first run's branch:

```bash
blyte dispatch A1b follow-up.md --base wip/A1 --request alpha
```

If the original task description was wrong, fix the task, mark the old run `redone` so `blyte combine` skips it, and dispatch a fresh run from the base commit.

## Combining

When all active runs for a request pass (`verified`) and have no holds or uncleared review flags, the live surface combines them automatically. You can also run `blyte combine` directly:

```bash
blyte combine alpha
```

`blyte combine <request>` cherry-picks the commits from the request's passed runs onto a branch named `blyte/<request>`, skips runs marked `redone`, runs the repository's gate on the combined tree, and records the result in `.wt/combined/<request>.json` (`combined`, `conflict`, or `check_failed`).

If two parallel runs conflict or fail the gate together, `blyte combine` reports the conflicting run and files or the failing check step so you can resolve them or dispatch a follow-up run.

## Publishing

Implementer runs cannot push or merge. Publishing happens from the live surface through its `publish` tool once a request is in the `combined` state.

Publishing pushes `blyte/<request>` to `origin` and opens a pull request against the repository's default branch using `gh pr create` (it refuses to push or open a pull request from the default branch).

Approval is controlled by `[surface]` in `blyte.toml`:

```toml
[surface]
publish = "auto"   # default: push and open the PR without asking
```

Set `publish = "ask"` if you want the surface to show the branch, commit list, title, and body and wait for your approval before pushing.

## Landing

Landing a published pull request uses the live surface's `land` tool. Before `land` can run, configure `[surface] land_check` in `blyte.toml` with the command that must pass before merging (`{pr}` is replaced by the pull request number):

```toml
[surface]
land_check = "gh pr checks {pr} --watch"
```

When you ask the surface to land a request, `land`:

1. Calls `gh pr view` and checks that the pull request is open, is not a draft, has no conflicts, and still points at the published commit.
2. Checks out the published commit in a detached worktree under `.wt/land-<number>` and runs `land_check`, saving its output to `.wt/land-<number>.check.log`.
3. Asks for your approval, showing the pull request details and the check command that passed.
4. Merges the pull request with `gh pr merge --squash --match-head-commit`.
5. Fetches `origin/<default-branch>` and fast-forwards the local default branch if it is checked out and has no uncommitted changes.

## Cleaning up worktrees: `blyte clean`

Once a run's work is merged into the default branch or its base branch (or its verdict is `redone`, or it made `no_changes`, or it is older than 14 days), you do not need to remove `.wt/<id>` or `wip/<id>` by hand. Subsequent `blyte dispatch` calls clean removable worktrees in the background.

Run `blyte clean` whenever you want to clean up directly:

```bash
blyte clean --dry-run        # show what would be removed
blyte clean                  # clean the current repository
blyte clean --older-than 7   # treat unmerged worktrees older than 7 days as removable
blyte clean --all            # clean every registered repository
```

## Read-only research runs

Use `--research` when you need to investigate a codebase question without editing files:

```bash
blyte dispatch R1 /abs/path/to/question-R1.md --research
blyte dispatch R1 /abs/path/to/question-R1.md --research --report-to docs/research/notes.md
```

A research run works in a scratch directory under `.wt/<id>`, reads the repository by absolute path, cannot modify the repository, and writes `report.md`. Its default budget is 1800 seconds (30 minutes) and 300 turns. Its gate checks that every cited `path:line` exists and that quoted code matches the file (pass `--no-claim-check` to skip the model claim check).

Keep research questions narrow (one subsystem or about ten files or fewer) and split broad investigations into parallel runs, building up in rounds from verified reports. Every research question should include four headed sections:

- `## Objective`
- `## Start from`
- `## Out of scope`
- `## Answer format`

Run `blyte dispatch R1 --research` with no question file to print the template. Dispatch warns when sections are missing (`--no-brief-check` suppresses the warning and allows referencing an unverified report).

When a research run finishes, its report is copied to `.wt/<id>.report.md` (and to `--report-to` if given). A report that starts with `> **Not verified.**` came from a run that did not pass; treat it as a draft.

## Working outside a git repository

Bare `blyte`, `blyte --terminal`, and `blyte dispatch` also work in a plain folder that is not a git repository. In that mode:

- Dispatches run in place against the folder instead of creating `.wt/<id>` and `wip/<id>`.
- A gate is not required. An ungated run that changes files exits 0 with outcome `finished`; a gated run exits 0 with `verified`.
- Before changing files, blyte saves a snapshot so you can reverse a run:

```bash
blyte undo A1
```

## Using blyte from another harness

You can also keep Claude Code or Codex as your conversation harness and use blyte as the implementer.

In paired runs on real repositories, having a frontier model write the plan and blyte implement it cut Claude usage by two thirds to 86% compared with Claude implementing the plan itself ([Evidence](evidence.md#against-claude-doing-the-work-itself)). On a task where Claude alone cost about 5.60 USD, delegating to blyte was also about a quarter cheaper in total; on a smaller task under 1 USD, Claude alone was faster and cheaper in total.

### Installing the skill

Install the workflow skill for your harness:

```bash
blyte skill install                              # Claude Code (personal ~/.claude)
blyte skill install --harness codex              # Codex CLI
blyte skill install --harness all                # both Claude Code and Codex CLI
blyte skill install --project                    # install into the current repository
```

For Claude Code (personal install), `blyte skill install` writes:

- The implementer skill (`SKILL.md`) and a default-delegation block in `~/.claude/CLAUDE.md` (skip the default block with `--no-default`).
- A `blyte:context` block in `~/.claude/CLAUDE.md`.
- `statusLine` (`blyte statusline`) and `autoCompactWindow` (200,000) in `~/.claude/settings.json` (skip with `--no-statusline` and `--no-autocompact`).
- `BLYTE_MODEL` in `~/.config/blyte/env` (prompting interactively, or pass `--model <ID>`).

For Codex (personal install), it writes the skill, the default block in `AGENTS.md`, and the Codex rules file. Pass `--force` to overwrite a modified skill file. To inspect or remove the skill:

```bash
blyte skill print
blyte skill uninstall --harness claude   # also accepts --project and --harness codex|all
```

### The external-harness loop

When driving blyte from Claude Code or Codex, the harness follows four steps (the full task-writing rules are in [Writing tasks](writing-tasks.md)):

1. **Plan.** Agree on the changes, split independent work into tasks, and run `blyte plan <plan>` when working from a plan file.
2. **Dispatch.** Run `blyte dispatch <id> <task_file>` (or `--plan` and `--plan-task`). Start independent tasks in parallel and collect them with `blyte wait <id>... --any`.
3. **Review.** Inspect each finished run with `blyte review <id>` (and `--diff` when the gate failed, the change is risky, or the diff is unexpected), then record a verdict with `blyte review <id> --verdict accepted|fixed|redone --notes "..."`.
4. **Merge.** Merge verified work one branch at a time (`git merge --ff-only wip/<id>`), rebasing parallel branches and re-running the gate when an earlier merge moves the target branch, or combine several runs with `git cherry-pick -x wip/<id>`. Leave the worktrees and `wip/` branches in place; the next `blyte dispatch` or `blyte clean` removes them once merged.

### Dispatch outcomes and exit codes

`blyte dispatch` prints a JSON summary to stdout when it finishes. Its exit codes and outcomes are:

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

See [Usage](usage.md) for every command and flag, and [Writing tasks](writing-tasks.md) for how to structure task descriptions.
