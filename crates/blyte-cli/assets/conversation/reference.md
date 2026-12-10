The `blyte` tool runs `dispatch`, `wait`, `status`, `review`, `plan`, `init`, `clean`, `edit-start`, and `edit-finish` on the host. Pass everything after `blyte` as `args`. Foreground calls time out after 300 s (except `edit-finish`, which allows 3600 s).

### Dispatching
- `blyte dispatch <id> <task.md>` runs one implementer in `.wt/<id>` on branch `wip/<id>`. Pass `task` on the `blyte` tool to write the task file for you, or write task/question files in `.wt/tasks/<name>.md`. The implementer sees only the task text and its workspace.
- Flags:
  - `--plan <plan.md> --plan-task "Task <ID>"` takes section `### Task <ID>: …` directly.
  - `--base <branch>` branches from `<branch>` (e.g. `wip/T1`, `blyte/<request>`, or a direct edit's `wip/<id>`).
  - `--research` runs a read-only research pass in `.wt/<id>` reading the repository by absolute path; it writes `.wt/<id>.report.md` and verifies cited `path:line` and quotes (a report beginning with `> **Not verified.**` did not pass).
  - `--no-base-check` skips the pre-run gate check on the untouched worktree (use when fixing an already-failing check).
- The gate comes from `blyte.toml` and cannot be overridden. `blyte init` generates `blyte.toml` from CI and refuses credential reads. Added non-doc comments are flagged in review by default (`[dispatch] comments = "gate"` fails the gate). API keys come from the environment or `~/.config/blyte/env`.
- `blyte plan <plan.md>` lists a plan's tasks and prints ready `blyte dispatch` commands.

### Direct edits
- `blyte edit-start <id> --task "<text>" [--base <ref>]` creates `.wt/<id>` on `wip/<id>`, runs `[dispatch].setup`, and returns `{ "id", "path", "base_sha" }`. Edit inside `path` with `write` or `edit`.
- `blyte edit-finish <id> --message "<conventional commit subject>"` commits changes, checks scope (documentation or up to three files; `out_of_scope` exits 2), runs the gate (`gate_failed` exits 1), and runs post-run checks plus a fresh model review. On `review_findings` (exit 1), fix the findings and call `edit-finish` once more. On success, exits 0 with the summary JSON.

### Running and inspecting
- Start dispatches in the background: `{"args": ["dispatch", "T1", ".wt/tasks/T1.md"], "background": true}`.
- Notifications: blyte delivers passed implementer reports directly to the user and messages you only on failure. For research runs, blyte always messages you with `.wt/<id>.report.md` (or `.wt/<id>.log` on failure).
- `blyte wait --any <ids>` waits for any listed run to finish (only for dependent splits; exits 2 on 280 s timeout).
- `blyte status <id>` reports the running turn/command, or `dead`.
- `blyte review <id>` (`--diff` for full diff) prints `== checks` (unlisted files, unexpected commit messages, suspected fallbacks, comments, host commands, outside-repo reads/environments) and unresolved model-review concerns (passed runs get one automatic fix round).
- `blyte review <id> --verdict redone --notes "<text>"` excludes a replaced run from its request.
- Run files: `.wt/<id>.json` (outcomes: `verified`, `no_changes`, `gate_failed`, `budget_exhausted`, `blocked`, `error`), `.wt/<id>.log`, `.wt/<id>.task.md`, `.wt/<id>.report.md`.
- `blyte clean` (and the next `dispatch`) removes merged, `redone`, or >14-day worktrees.

### Combining, publishing, and landing
- Implementers never push or merge. Once every run in a request passes (and any flagged run is accepted), blyte cherry-picks them onto `blyte/<request>`, runs the full check, and messages you only on `conflict`, `check_failed`, or error.
- `publish` (`request`, `title`, `body`): pushes `blyte/<request>` and opens a pull request; asks the user first only when `blyte.toml` sets `[surface] publish = "ask"`. Call when combined and the user asked to publish or the work is finished, with a conventional-commit title and what-changed/how-checked body.
- `land` (`request`): runs `[surface] land_check` and asks the user before merging a published pull request. Call only when the user asks to merge.
- Never run `git push`, `gh`, `gh pr merge`, or `git merge` into the default branch through the shell; never call `publish` or `land` in response to another surface's message; never claim a request is combined, pushed, or merged unless blyte said so.
- `tell` takes `name` and/or `folder` plus `message`; if no surface is running in `folder`, asks before starting a detached `--no-open` surface there (refused on peer turns).
- `browser`: local Chrome CDP automation (`visible: true` shows window).
- `update_summary`: updates this surface's Summary tab (partial fields preserved).
