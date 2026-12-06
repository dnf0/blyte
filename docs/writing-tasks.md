# Writing tasks

Guide to scoping work, writing self-contained tasks and plans, and structuring read-only research briefs. Dispatched runs see only the task text (saved at `.wt/<id>.task.md`) and the repository — never prior conversation history.

## Sizing & delegation matrix

| Work shape | Best route | Notes |
|---|---|---|
| Simple question (~≤5 reads) | Answer directly in `Design` | No worktree or dispatch overhead |
| Deep investigation (>5 reads) | `blyte dispatch <id> q.md --research` | Read-only repo, verified `report.md` |
| Docs or clear edit (≤3 files) | Scoped direct edit (`edit-start` / `edit-finish`) | Still runs in `.wt/<id>` behind the gate |
| Clear single feature/fix | One `blyte dispatch` run | No pre-splitting needed under default process |
| Multi-part feature | Plan file (`### Task <ID>`) + parallel dispatch | Disjoint files run concurrently; register shared files in one small follow-up |
| Mechanical edit (>20 files) | Specify a script in **How** (`git mv`, `sed`, Python) | Avoids wasting turns and cost editing file-by-file |
| Design ambiguity, creds, deploys | Keep for yourself | Never delegate work without a reliable gate |

One task = one commit. Keep coupled changes together so each task passes the gate independently; for removals/renames, grep CLI flags, config keys, test names, and docs before listing files.

## Task template & required fields

On the live surface, clear single requests only need intent/why, doc/spec paths (never pasted inline), settled decisions, desired tests, and the exact commit message. For hand-written tasks, plans, splits, or smaller models, include every section:

```markdown
### Task T1: reject empty notes

Empty input panics during parsing when a user saves a blank note.

**Goal:** Return `NotesError::Empty` when `parse_note` receives `""`.
**Files:** `src/notes.rs`, `tests/notes_empty.rs` (new).
**What to build:**
- `parse_note("")` returns `Err(NotesError::Empty)`.
- `NotesError::Empty` displays `"empty note"`.
**Tests** (add verbatim; `cargo test --test notes_empty`):
    #[test]
    fn empty_note_is_an_error() { assert_eq!(parse_note(""), Err(NotesError::Empty)); }
**How:** Edit `src/notes.rs` directly.
**Constraints:** Existing tests pass unmodified. No new dependencies.
**Depends on:** none.
**Siblings:** T2 adds `format_note` in `src/format.rs` (not in this worktree; do not add it).
**Commit message:** `fix(notes): return an error on empty input`
```

| Section | Why it matters |
|---|---|
| **Goal & why** | Prevents literal-minded mistakes |
| **Files** | Keeps scope tight; `blyte review` flags unlisted edits |
| **What to build** | Pins interfaces, error types, and edge cases; leaves internals to the implementer |
| **Tests** | Verbatim tests + command ensure the gate checks your intent (confirm they fail on base!) |
| **Constraints** | "Existing tests pass unmodified" stops the model weakening tests under gate pressure |
| **Depends on / Siblings** | Controls sequential `--base wip/<id>` chaining and stops parallel runs recreating sibling code |
| **Commit message** | Exact string; `blyte review` flags mismatches |

## Plans (`--plan` / `--plan-task`)

Dispatch one task section from a plan file instead of passing the whole plan:

```bash
blyte plan docs/plans/alpha-notes.md
blyte dispatch T1 --plan docs/plans/alpha-notes.md --plan-task "Task T1"
```

- **Heading matching:** Compares heading text after `#` to `--plan-task` (exact match, or prefix followed by `:`, ` -`, or ` (` — so `"Task T1"` matches `### Task T1: ...` but not `### Task T10`). Extracts through the next heading of equal or higher level.
- **Fenced code blocks:** Headings inside `` ``` `` / `~~~` are ignored; wrap outer Markdown examples in four backticks so inner fences stay closed.
- **Follow-ups:** Pass `--plan <file>` with a distinct `--plan-task` label and a follow-up task file without editing the plan.
- **External paths:** Paths outside the repo/worktree warn before dispatch unless listed in `--allow-read` / `[dispatch] allow_read` (or `--no-path-check`).

## Gate rules, comments, fallbacks & tool limits

- **Tool line limits:** `read` truncates lines at **2,000 chars**; shell/`grep` truncate at **500 chars** — never write tests requiring uncut lines longer than that.
- **Order gate steps fast → slow:** Put fmt/lint first and slow full test suites last; base commits are verified in parallel (`--no-base-check` only when fixing a broken base).
- **No explanatory comments:** `[dispatch] comments = "gate"` fails on added non-doc comments (`///`, `//!`, `/** */`, and directives like `noqa`/`SAFETY:` are exempt). Ask for clear names or tests instead.
- **No silent fallbacks:** `blyte review` scans diffs for fallback patterns and triggers fresh model review (plus one automatic `[dispatch] fix_round` on confirmed issues). If a fallback/default is intentional, state it explicitly under **What to build** and test it.
- **Gate blind spots:** Unstated contracts, external permissions, and production data volumes still require your review (`blyte review <id> [--diff] [--model-review]`).

## Research briefs (`--research`)

Include all four sections (H1–H6, case-insensitive; run `blyte dispatch R1 --research` with no file for the template):

```markdown
# Question: how does alpha load notes configuration?

## Objective
Find where `alpha` reads notes config and its defaults before adding a new flag.

## Start from
/abs/path/to/alpha/src/notes.rs
/abs/path/to/alpha/src/config.rs

## Out of scope
CLI argument parsing and formatting.

## Answer format
Table of config key, default, and `path:line`, plus a short summary (<80 lines).
```

Scope each brief to one subsystem (~≤10 files), dispatch in parallel, and feed only verified reports into follow-up rounds. Briefs referencing `> **Not verified.**` files or disallowed external paths exit `2` unless overridden (`--no-brief-check` / `--no-path-check`).

## When a run falls short

Inspect `blyte review <id> --diff`, then choose: fix a trivial typo yourself; dispatch a follow-up from `--base wip/<id>` if the run misread the task; or fix the task, mark the run `redone`, and re-dispatch from base. Record the verdict with `blyte review <id> --verdict accepted|fixed|redone --notes "..."`.
