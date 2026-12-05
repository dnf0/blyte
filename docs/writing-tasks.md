# Writing tasks

This page is for anyone writing tasks for `blyte`: a human calling `blyte dispatch`, a plan author, a conversation model on `blyte`'s live surface, or an external coding agent.

A dispatched run sees only the task text and the repository — nothing from the conversation that produced it. `blyte` saves the exact task text given to each run at `.wt/<id>.task.md`.

## Direct edits vs. dispatched tasks

How much structure a task needs depends on its scope and who is dispatching it:

- **Direct edits on the live surface:** Under `blyte`'s default process (`blyte instructions --default-process`), documentation updates and clear changes touching **up to three files** that the conversation model can place in a few reads are handled directly with `blyte edit-start` / `blyte edit-finish` (still inside an isolated worktree behind the sealed gate).
- **Clear single requests on the live surface:** For larger changes where the intent is already clear, the default process hands the request straight to one implementer run without pre-reading the codebase or splitting it unnecessarily. The task brief only needs what was asked for and why, paths to any specs or docs (by path, not copied inline), decisions settled in conversation that the code does not answer, behaviours that need tests, and the exact commit message. (If you disable the built-in process with `[surface] include_default_process = false`, your `AGENTS.md` defines how the conversation model delegates.)
- **Hand-written tasks, multi-task plans, splits after a budget stop, or smaller implementer models:** Write a complete, self-contained task specification that an engineer could finish without asking a follow-up question. The template below covers every section.

## A task template

```markdown
### Task T1: reject empty notes

Empty input panics during parsing, which crashes `alpha` when a user saves a blank note.

**Goal:** Return `NotesError::Empty` when `parse_note` receives an empty string.

**Files:** `src/notes.rs`, `tests/notes_empty.rs` (new).

**What to build:**
- `parse_note("")` returns `Err(NotesError::Empty)` instead of panicking.
- `NotesError::Empty` displays as `"empty note"`.

**Tests** (add verbatim; run with `cargo test --test notes_empty`):

    #[test]
    fn empty_note_is_an_error() {
        assert_eq!(parse_note(""), Err(NotesError::Empty));
    }

**How:** No bulk edits needed; edit `src/notes.rs` directly.

**Constraints:** Existing tests pass unmodified. No new dependencies.

**Depends on:** none.

**Siblings:** T2 adds `format_note` in `src/format.rs`. T2 is not in this worktree; do not add it here.

**Commit message:** `fix(notes): return an error on empty input`
```

## What a task must contain and why

- **Goal (and why):** One or two sentences stating what changes and why. A clear statement of purpose prevents literal-minded mistakes.
- **Files:** Every file to create or modify. Listing them keeps the run in scope and lets `blyte review <id>` flag any file changed outside the list.
- **What to build:** Names, signatures, error types, output formats, and every edge case that is part of the contract. Pin down the interface and leave internal implementation choices to the implementer.
- **Tests:** Written out verbatim, one for each behaviour and edge case, along with the command that runs them. With verbatim tests, the gate checks what you meant rather than what the model guessed. If a wrong implementation could pass the tests, tighten the tests first.
- **How:** Include this when the method matters. For a mechanical rename or edit across many files, tell the run to use a script (`git mv`, `sed`, or a short Python/shell script) and fix exceptions by hand so it does not exhaust turns editing file by file.
- **Constraints:** State what must not change. "Existing tests pass unmodified" is the most valuable constraint: without it, a model under gate pressure may weaken a failing test instead of fixing the code.
- **Depends on:** Write `none`, or list the task IDs whose work this task builds on. Tasks touching the same files depend on each other and run sequentially, starting each dependent run from the earlier branch with `--base wip/<id>`.
- **Siblings:** For parallel tasks, name the sibling runs and note that their work is not in this worktree so the implementer does not try to recreate or "fix" their absence.
- **Commit message:** State the exact commit message verbatim. `blyte review <id>` flags commit messages that do not appear in the task.

## Tasks in a plan (`### Task <ID>`)

When a change spans several tasks, write each task as a `### Task <ID>` section in a plan Markdown file (for example, `### Task T1: reject empty notes`) and dispatch one task at a time with `--plan` and `--plan-task` (no separate `<task_file>` needed):

```bash
blyte dispatch T1 --plan docs/plans/alpha-notes.md --plan-task "Task T1"
```

`blyte` extracts only that section from the plan file: from its matching heading through the line before the next heading of the same or higher level (fewer or equal `#`), or end of file. Never pass a whole plan as `<task_file>`, or the run may start working on unrelated tasks.

How `--plan-task` matches headings:

- Matching compares the heading text after the `#` characters against `--plan-task`.
- It matches when the heading equals `--plan-task`, or starts with `--plan-task` followed by `:`, ` -`, or ` (` (or a dash separator). For example, `"Task T1"` matches `### Task T1: reject empty notes` and `### Task T1`, and does not match `### Task T10`.
- Headings inside fenced code blocks (`` ``` `` or `~~~`) are ignored. If a task inside a plan shows fenced Markdown examples, wrap the outer block in a longer fence (such as four backticks around three) so an inner fence does not leave the rest of the plan inside an unclosed code block.

Use `blyte plan <file>` (or `blyte plan <file> --json`) to inspect a plan. It shows each task's state and prints the exact `blyte dispatch` command for every ready task.

For a follow-up task on plan work (such as a review fix), keep `--plan <file>`, supply a distinct `--plan-task` label, and pass a follow-up task file. You do not need to edit the plan file.

If a task references paths outside the worktree and repository, `blyte dispatch` warns before starting unless those directories are allowed via `--allow-read <dir>` (or `[dispatch] allow_read` in `blyte.toml`) or `--no-path-check` is passed.

## What the gate can and cannot check

The gate is the command in `--gate` or `[dispatch] gate` in `blyte.toml`. Each line is a step; every step runs and all failures come back together. Put fast checks (formatting, lint) first and the full test suite last. `blyte` instructs the run to execute the quick checks itself and leave the slow final step to the gate.

Unless the base commit's tree already passed or `--no-base-check` is passed, `blyte` runs the gate on the untouched base commit in parallel beside the model's first turns. If the base commit already fails, the run stops as `blocked`. Pass `--no-base-check` only for tasks meant to fix a broken base check.

Before dispatching, check two things about your task's tests:

- **The tests fail on the current code.** A test that already passes proves nothing and can end a run with `no_changes`.
- **The tests fit within tool limits.** Shell and `grep` tool output truncates lines at 500 characters, and `read` truncates lines at 2,000 characters. Do not write a test or instruction that requires reading an uncut line longer than those limits.

What the gate cannot check:

- **Unstated contracts:** The gate only verifies what its commands and tests assert. Unspecified edge cases pass silently.
- **External systems and real data volumes:** Unit tests with mocks or small fixtures will not catch wrong endpoints, remote permissions, or slow queries on production-sized data. Run a read-only check against real data before merging.
- **Scope, commit messages, and subtle issues:** `blyte review <id>` checks changed files against the task, commit messages, logged host commands, reads outside the repository, and fallback patterns. Add `--diff` when anything is flagged or unexpected.
- **Fresh model review:** After a passing gate, `blyte` runs a fresh diff review against the task whenever fallback scanning finds candidates, changed files match `[review] risky` in `blyte.toml`, or another review check raises a flag (also callable on demand with `blyte review <id> --model-review`). When the fresh review confirms a fallback or raises concerns and `[dispatch] fix_round` is enabled (default `true`), the run gets one fix round and may add a commit (`fix: fail loudly where review found a fallback` or `fix: address the review's concerns`). Any remaining concerns appear under `== checks` in `blyte review <id>`.

## No comments

Dispatched runs may not add explanatory code comments — not to narrate code, mark sections, note assumptions, or leave TODOs.

By default (`[dispatch] comments = "gate"` in `blyte.toml`), `blyte` prepends `blyte comments --base <rev>` as the first step of the gate. It fails on any added comment in supported source files, exempting only documentation comments read by tools (`///`, `//!`, `/** */`) and tool directives (`noqa`, `eslint-disable`, `@ts-expect-error`, `SAFETY:`).

Do not ask for explanatory comments in a task; ask for clear names, a test, or a note in the run's final report. Set `[dispatch] comments = "review"` to report comments in `blyte review` without failing the gate, or `"off"` to disable the check.

## No fallbacks

Do not ask a run to add silent fallbacks, swallow errors, or return substitute values when a required input, file, or check is missing.

`blyte review <id>` scans added lines for fallback patterns and lists matches under `== checks`. When the fresh model review confirms a fallback and `[dispatch] fix_round` is `true`, `blyte` sends the run into one fix round so the code fails loudly instead.

If a fallback or default value is genuinely intended, state it explicitly under **What to build** and include a test so both the implementer and review know it is part of the design.

## Sizing

- **Direct edit vs. dispatch:** Documentation updates and clear edits up to 3 files fit direct edits (`blyte edit-start` / `edit-finish`); anything broader or multi-module belongs in a dispatched implementer run.
- **One task, one commit:** A change requiring several unrelated commits should be split into separate tasks.
- **Coupled tasks stay together:** If task 2 cannot pass its gate without task 1, combine them into one task, or include the minimal call-site update in task 1 so each passes independently.
- **Independent tasks run in parallel:** Tasks touching disjoint files can run concurrently in separate worktrees. When several tasks would register entries in a shared file (such as a route table or module index), have each task create its own module and leave the shared registration to one small follow-up task.
- **At most ~20 files without a script:** A task touching more than ~20 files should specify a script in **How** or be split so the run does not exhaust its 300-turn budget editing files one by one.
- **Removals and renames:** Search for the removed or renamed string across CLI options, config keys, test names, and docs — not only code identifiers — before listing files.
- **Keep for yourself:** Do not delegate design decisions, ambiguous requirements, work with no reliable verification check, or anything touching credentials, deployment, or other repositories.

## Research questions

Use a read-only research run when answering a question takes more than a handful of file reads (how a subsystem works, where a setting is used, what a change affects):

```bash
blyte dispatch R1 .wt/tasks/R1.md --research
```

`blyte` runs in a scratch directory under `.wt/<id>`, reads the repository by absolute path, cannot modify the repository, and writes findings to `report.md` (copied to `.wt/<id>.report.md`, plus `--report-to <path>` if given).

Every research question should include four headed sections (heading levels 1 to 6, outside fenced code blocks, matched case-insensitively):

```markdown
# Question: how does alpha load notes configuration?

## Objective
Find where `alpha` reads its notes configuration and what defaults it applies, so we can plan a new flag without breaking existing files.

## Start from
/abs/path/to/alpha/src/notes.rs
/abs/path/to/alpha/src/config.rs

## Out of scope
Do not inspect CLI argument parsing or formatting; another research run covers those.

## Answer format
A table of each config key, its default, and `path:line` where it is read, followed by a short summary. Keep the report under 80 lines.
```

Running `blyte dispatch R1 --research` with no question file prints the built-in template.

Checks on research questions and reports:

- **Brief check:** Missing any of the four sections triggers a warning. Referencing an existing `.md` file starting with `> **Not verified.**` exits `2` and refuses to start. Pass `--no-brief-check` to override.
- **Path check:** Naming paths outside the repository and `--allow-read` / `[dispatch] allow_read` exits `2` unless allowed or `--no-path-check` is passed.
- **Report check:** The research gate verifies every cited `path:line` exists and every code block matches the cited lines (unless tagged `bash`, `text`, or `proposed`), and runs a model claim check unless `--no-claim-check` is passed. Reports that fail verification are stamped `> **Not verified.**`.
- **Narrow questions, in parallel and in rounds:** Scope each question to one subsystem or roughly ten files or fewer, dispatch several in parallel, and feed only verified reports into a second round for cross-boundary questions. Always verify conclusions against the cited code.

## When a run comes back short

Inspect `blyte review <id>` (add `--diff` when needed), then pick one:

- **Trivial issue** (typo or missed import): fix it yourself.
- **The run misread the task:** dispatch a follow-up under a new id from its branch (`--base wip/<id>`), stating exactly what to change.
- **The task was wrong:** fix the task, mark the old run `redone`, and dispatch fresh from the base commit.

Record the outcome with `blyte review <id> --verdict accepted|fixed|redone --notes "<reason>"`.
