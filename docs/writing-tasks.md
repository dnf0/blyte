# Writing tasks

This page is for whoever writes tasks for blyte: a person calling `blyte dispatch`, a plan author, a model running on blyte's live surface, or an external coding agent.

A dispatched run sees only the task text and the repository, nothing from the conversation that produced it. blyte saves the exact text given to each run at `.wt/<id>.task.md`.

## When to write a detailed task

How much detail a task needs depends on who is running it and which models are involved.

- **On blyte's live surface with the same model as conversation and implementer**, blyte's built-in default process (`blyte instructions --default-process`) hands a clear request straight to one run without pre-reading the code or splitting it. Reading the code first to write a detailed task added USD 1 to 3.7 per run with no better result ([evidence](evidence.md#the-orchestrator-default-process-corrections-and-no-orchestrator)). Splitting a three-task request across runs cost more and took longer than one run with the same result ([evidence](evidence.md#a-request-with-several-tasks-the-thin-orchestrator-against-one-agent)). In that case, a task only needs what was asked for and why, any named spec by path, decisions made in conversation that the code does not settle, which behaviours need tests, and the commit message.
- **When you write a task by hand, write a multi-task plan, split work after a budget stop, or delegate to a weaker implementer model**, write a complete task that a careful engineer could finish without asking a question. In paired trials with a weaker implementer, having a written plan decided whether the runs passed ([evidence](evidence.md)).

The sections below cover the full format for written tasks, plan sections, and research questions.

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

- **Goal (and why).** One or two sentences stating what changes and why. A short statement of purpose prevents literal-minded mistakes.
- **Files.** Every file to create or change. Listing them keeps the run in scope and lets `blyte review <id>` flag any file changed outside the list.
- **What to build.** Names, signatures, error types, output formats, and every edge case that is part of the contract. Pin down the interface and leave internal implementation choices to the implementer.
- **Tests.** Written out verbatim, one for each behaviour and edge case, along with the command that runs them. With verbatim tests, the gate checks what you meant rather than what the model guessed. If a wrong implementation could pass the tests, the task is not ready.
- **How.** Include this when the method matters. For a mechanical rename or edit across many files, tell the run to use a script (`git mv`, `sed`, or a small script) and fix exceptions by hand, so it does not edit file by file and exhaust its turns.
- **Constraints.** State what must not change. "Existing tests pass unmodified" is the most useful constraint: without it, a model under pressure may weaken a failing test instead of fixing the code.
- **Depends on.** Write `none`, or list the task IDs whose result this task needs. Tasks that edit the same file depend on each other and run in order, starting each dependent run from the earlier branch with `--base wip/<id>`.
- **Siblings.** For tasks running in parallel, name the sibling tasks and state that their work is not in this worktree, so the run does not try to "fix" their absence.
- **Commit message.** State the exact commit message verbatim. `blyte review <id>` flags commit messages that do not appear in the task.

## Tasks in a plan (`### Task <ID>`)

When a change has several tasks, put each task in a plan Markdown file as a `### Task <ID>` section (for example, `### Task T1: reject empty notes`), and dispatch one task at a time with `--plan` and `--plan-task` and no task file:

```bash
blyte dispatch T1 --plan docs/plans/alpha-notes.md --plan-task "Task T1"
```

blyte extracts only that section from the plan file: from its matching heading through the line before the next heading of the same or a higher level (fewer or equal `#`), or the end of the file. Never pass a whole plan as `<task_file>`, or the run may start working on other tasks.

How `--plan-task` matches headings:

- Matching compares the heading text after the `#` characters against `--plan-task`.
- It matches when the heading equals `--plan-task`, or starts with `--plan-task` followed by `:`, ` -`, or ` (` (or a dash separator). For example, `"Task T1"` matches `### Task T1: reject empty notes` and `### Task T1`, and does not match `### Task T10`.
- Headings inside fenced code blocks (`` ``` `` or `~~~`) are ignored. If a task inside a plan shows fenced Markdown examples, wrap the outer block in a longer fence (such as four backticks around three) so an inner fence does not leave the rest of the plan inside an unclosed code block.

Use `blyte plan <file>` (or `blyte plan <file> --json`) to inspect a plan. It lists each task's status and prints the `blyte dispatch` command for every task that is ready.

For a follow-up task on work that belongs to a plan (such as a fix after review), keep the same `--plan <file>`, give it its own `--plan-task` label, and pass a task file for the follow-up. You do not need to edit the plan file.

If a task names paths outside the worktree and repository, `blyte dispatch` warns before starting unless those directories are allowed with `--allow-read <dir>` (or `[dispatch] allow_read` in `blyte.toml`) or `--no-path-check` is passed.

## What the gate can and cannot check

The gate is the command in `--gate` or `[dispatch] gate` in `blyte.toml`. Each line is a step; every step runs and all failures come back together. Put fast checks (formatting, lint) first and the full test run last. blyte tells the run to execute the quick steps itself and leave the last step to the gate.

Unless the base commit's tree already passed or `--no-base-check` is given, blyte also runs the gate on the untouched base commit in parallel beside the model's first turns. If the base commit already fails the gate, the run stops as `blocked`. Pass `--no-base-check` only for a task meant to fix a check that already fails on the base commit.

Before dispatching, verify two things about the tests in your task:

- **The tests fail on the current code.** A test that already passes proves nothing and can end a run with `no_changes`.
- **The tests can pass under tool limits.** Shell and `grep` tool output is cut at 500 characters per line, and `read` cuts lines at 2,000 characters. Do not write a test or instruction that depends on reading an uncut line longer than those limits.

What the gate cannot check:

- **Unstated contracts.** The gate only verifies what its commands and tests assert. Missing edge cases pass silently.
- **External systems and real data volumes.** Unit tests with mocks or small fixtures will not catch wrong endpoints, remote permissions, or slow queries on real data. Run a read-only check against real data before merging.
- **Scope, commit messages, and subtle issues.** After a run finishes, `blyte review <id>` checks changed files against the task, commit messages, logged host commands, reads outside the repository, and fallback patterns. Add `--diff` when something is flagged or unexpected.
- **Fresh model review.** After a passing gate, blyte runs a fresh review of the diff against the task when the fallback scan finds candidates, changed files match `[review] risky` in `blyte.toml`, or another review check raises a flag (you can also run it on demand with `blyte review <id> --model-review`). If that review confirms a fallback or raises concerns and `[dispatch] fix_round` is enabled (the default in `blyte.toml`), the run gets one fix round and may add a commit (`fix: fail loudly where review found a fallback` or `fix: address the review's concerns`). Any concerns that remain appear under `== checks` in `blyte review <id>`.

## No comments

Dispatched runs may not add code comments: not to explain code, mark sections, note assumptions, or leave TODOs.

By default (`[dispatch] comments = "gate"` in `blyte.toml`), blyte prepends `blyte comments --base <rev>` as the first step of the gate. The gate fails on any added comment in supported source files. Only documentation comments read by tools (`///`, `//!`, `/** */`) and tool directives (`noqa`, `eslint-disable`, `@ts-expect-error`, `SAFETY:`) are exempt.

Do not ask for explanatory comments in a task. Ask for clear names, a test, or a note in the run's final report instead. Setting `[dispatch] comments = "review"` in `blyte.toml` moves the check to `blyte review` instead of failing the gate; `"off"` disables it.

## No fallbacks

Do not ask a run to add silent fallbacks, swallow errors, or return substitute values when a required input, file, or check is missing.

`blyte review <id>` scans added lines for fallback patterns and lists matches under `== checks`. When the fresh model review confirms a fallback and `[dispatch] fix_round` is true (the default), blyte sends it back to the implementer for one fix round so the code fails loudly instead.

If a fallback or default value is genuinely part of the design, state it explicitly under **What to build** and write a test for it so both the implementer and the review know it is intended.

## Sizing

- **One task, one commit.** A change that needs several unrelated commits is several tasks.
- **Coupled tasks go together.** If task 2 cannot pass its gate without task 1, combine them into one task, or give task 1 the minimal call-site change so it passes on its own. Never tell a run to stop if something breaks when it is bound to break.
- **Independent tasks run in parallel.** Tasks that touch disjoint files and do not depend on each other can run at once, each in its own worktree. If several tasks would each register something in one shared file (such as a registry or route table), have each task create its own module and leave the shared-file wiring to one small follow-up task.
- **At most about 20 files without a script.** A task that touches more than about 20 files should either name the script that makes the edit in **How** or be split into smaller tasks. Editing dozens of files one by one runs out of the default 300-turn budget.
- **Removals and renames.** Search for the removed or renamed name as a plain string (CLI options, config keys, test names, docs), not only as code identifiers, before listing the files to change.
- **Keep for yourself.** Do not delegate work that requires a design decision, has ambiguous requirements, has no check that would catch a wrong result, or touches credentials, deployment, or other repositories.

## Research questions

Use a read-only research run when answering a question takes more than a quick look-up (how a subsystem works, where a setting is used, what a change would affect):

```bash
blyte dispatch R1 .wt/tasks/R1.md --research
```

blyte runs in a scratch directory under `.wt/<id>`, reads the repository by absolute path, cannot modify the repository, and writes its findings to `report.md`. It copies the finished report to `.wt/<id>.report.md`, and also to `--report-to <path>` if given.

Every research question must have four headed sections (heading levels 1 to 6, outside fenced code blocks, matched without case):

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

- **Brief check.** Without all four sections (`Objective`, `Start from`, `Out of scope`, `Answer format`), `blyte dispatch --research` prints a warning. If the question names an existing `.md` file that starts with `> **Not verified.**` (a report from a run that did not pass), dispatch exits 2 and refuses to start. Pass `--no-brief-check` to hide the warning or allow an unverified report.
- **Path check.** If the question names paths outside the repository and `--allow-read <dir>` (or `[dispatch] allow_read`), a research dispatch exits 2 unless `--allow-read <dir>` or `--no-path-check` is passed.
- **Report check.** The research gate verifies that every cited `path:line` exists and that every code block matches the file and lines cited above it (unless tagged `bash`, `text`, or `proposed`). It also runs a model claim check unless `--no-claim-check` is passed. A report that did not pass is marked at the top with `> **Not verified.**`: treat it as a draft.
- **Narrow questions, in parallel and in rounds.** Keep each question focused on one subsystem, page, or behaviour (about ten files or fewer), and dispatch several at once. In a second round, pass only verified reports from the first round and ask only what crosses their boundaries. Check any claim you act on against the code it cites: the gate verifies quotes and citations, not conclusions.

## When a run comes back short

Read `blyte review <id>` (and add `--diff` if needed), then choose one:

- **Trivial issue** (a typo or missed import): fix it yourself.
- **The run misread the task:** dispatch a follow-up task under a new id based on its branch (`--base wip/<id>`), saying exactly what to change.
- **The task was wrong:** fix the task, not the result, and dispatch again.

Record the outcome with `blyte review <id> --verdict accepted|fixed|redone --notes "<reason>"`.
