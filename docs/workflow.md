# Surface & Workflow

Use the live `blyte` workstation to chat over live SSE token streams, run inline host commands, inspect diffs, dispatch parallel implementers in isolated worktrees, and land human-approved pull requests.

Already planning in Claude Code or Codex CLI? Jump to [Using blyte from another harness](#using-blyte-from-another-harness). For exact CLI flags, TOML keys, and environment variables, see [CLI, Config & Reports](reference/cli.md).

## Live surface and controls

Launch `blyte` in any git repository or plain folder (or pass `--terminal` for the interactive CLI front end). On startup, `blyte` runs zero-token credential health checks and displays a one-click **Re-authenticate** banner if a session has expired.

| Area | What it provides |
|---|---|
| **Workspace rail (`Cmd+\`)** | Collapsible `SURFACES` rail for instant single-tab switching across repositories, waiting indicators, `×` quick-close, inline `+` form (`Tab` path completion and two-click folder creation), and **Reload all stale** |
| **Top bar** | Model and thinking-effort selector, context ring popover (active tokens, fold budget, folded messages, MCP tool count, `% cached`, TTFT, **Reset context** while preserving scrollback), `N running` pill, **Integrations** drawer, YOLO toggle, and `/usage` |
| **Main pane** | `Design` (SSE chat, thinking summaries, inline `!` shell output, inline browser screenshots, queued-card `Edit`/`Cancel`), `Review` (inline `+N -M` diffstats, model, and USD cost before expanding **Details**), `Activity` (live tool and event feed) |
| **Inspector pane (`Cmd+.`)** | `Summary` (rolling status updated by `update_summary` with one-click **Refresh**), `Runs` (live log tailing and active PRs/requests), `Map` (`System` and `Data` code map), and `Changes (N)` (live working-tree git diff) |

### Welcome tour

First-time visitors see a non-blocking welcome prompt. Replay the 7-step interactive spotlight tour anytime from the top-bar menu or via `Cmd+K` (`Ctrl+K`) → **Welcome to blyte tour**. It walks through the composer & shell mode, context ring & model controls, Design/Review/Activity & Inspector panes, multi-repo Surface Switcher, Integrations, YOLO safety boundaries, and keyboard shortcuts.

### Keyboard shortcuts

Use `Cmd` on macOS and `Ctrl` on Linux/Windows (except `Ctrl+Shift+↑/↓`, `Ctrl+Enter`, and `Ctrl+B`).

| Shortcut | Action |
|---|---|
| `[` / `]` or `Ctrl+Shift+↑/↓` | Cycle previous / next running surface (single-tab switch) |
| `Cmd+J` | Jump to next surface waiting on you |
| `Cmd+Shift+O` | Open or start a new surface (`Tab` completes paths; confirm to create missing folders) |
| `Cmd+\` | Toggle `SURFACES` workspace rail |
| `Cmd+.` | Toggle Inspector pane (`Summary`, `Runs`, `Map`, `Changes`) |
| `Cmd+K` | Command palette (switch surfaces, resume stopped surfaces, change model/effort, trigger actions) |
| `Cmd+Shift+F` | Search chat history |
| `Alt+1` .. `Alt+5` | Switch views: `Alt+1` **Design**, `Alt+2` **Review**, `Alt+3` **Activity**, `Alt+4` **Runs**, `Alt+5` **Changes** |
| `Alt+I` | Open **Integrations** drawer |
| `/` | Focus composer (or trigger slash commands) |
| `?` or `Cmd+/` | Open keyboard shortcuts modal |
| `Enter` / `Shift+Enter` / `Ctrl+Enter` | Send message / insert newline / interrupt active turn and send |
| `Ctrl+B` | Background a running `!` host shell command so you can keep chatting (`Kill` stops it) |
| `Escape` | Close modal or cancel an active model turn or `!` shell command |

### Slash commands and composer tools

- **Web surface slash commands:** Type `/` in the composer for `/clear`, `/model`, `/effort`, `/yolo`, `/reload`, `/cost`, `/new`, and `/shortcuts`.
- **Terminal front end (`blyte --terminal`):** Built-in `/help` and `/exit` commands. `Ctrl+C` interrupts a turn (or exits when idle); `Ctrl+D` exits; piped stdin waits for active turns and runs plus 3 s quiet before exiting.
- **File autocomplete (`@`):** Type `@` in the web composer to fuzzy-search and attach repository file paths or screenshots.
- **Host shell shortcuts (`!` and `!!`):**
  - `! <cmd>` runs in the repository root via `sh -c`, streams redacted output live over SSE, appends output to context, and wakes the model.
  - `!! <cmd>` runs quietly without waking the model.
  - Press `Ctrl+B` while a `!` command runs to move it to the background (or click **Kill** to stop it). Peer `tell` turns can never invoke `!` or `!!`.
- **Queued messages:** Messages sent while a turn is active queue as cards with **Edit** and **Cancel** controls; human messages take priority over automated updates.

## Rules, web, browser, and MCP

- **`AGENTS.md` live reload:** Personal (`~/.config/blyte/AGENTS.md`) and repository (`AGENTS.md`) rules load automatically (up to `48,000` characters per file, stripping external-harness skill blocks) and hot-reload between turns when created, edited, or deleted. Set `[surface] include_default_process = false` to replace `blyte`'s built-in `process.md` prompt.
- **Built-in `web_fetch` and `web_search`:** SSRF-safe, zero-key web tools enabled by default on surface user turns (`[surface] web = true`); toggle anytime in **Integrations**. Never exposed to implementers or `tell` turns.
- **Built-in `browser` tool:** Pure-Rust Chrome DevTools Protocol automation (`[surface] browser = true`, zero Node or Playwright) supporting `open`, `snapshot`, `click`, `hover`, `select`, `upload`, `type`, `press`, `scroll`, `wait`, `eval`, `console`, `network`, `tabs`, `screenshot`, and `close`. Screenshots render inline in chat and pass as multimodal PNGs to vision-capable models. Pass `visible: true` to watch or sign in manually in a window marked with an animated cursor and a `blyte is working here` overlay. Toggle anytime in **Integrations**; see [Built-in Browser isolation](security.md#built-in-browser-browser-tool).
- **Native MCP:** Connect stdio or Streamable HTTP servers with OAuth 2.1 PKCE using one-click **Notion** and **Slack** presets in **Integrations** or via [`blyte mcp`](reference/cli.md#blyte-mcp). Large catalogs load schemas on demand through `mcp_load_tools`. Mutating tools prompt by default (`read_only` policy) with per-tool **Always allow** persisted in `~/.config/blyte/mcp-trust.json`.

## YOLO mode

Enable opt-in **YOLO mode** with `--yolo`, `[surface] yolo = true`, or the top-bar toggle to auto-approve unsandboxed commands, writes, MCP tools, `publish`, and `land` for **direct user turns**. Even in YOLO mode, four invariants stay enforced: peer `tell` turns stay restricted, dispatched implementers remain sandboxed in isolated worktrees, sealed gates and `[surface] land_check` still run and abort on failure, and secret redaction and SSRF checks stay active. See [Security](security.md#surface-approvals-tell-isolation-and-yolo-mode).

## Sizing work and writing tasks

Dispatched implementers see only the task text (saved at `.wt/<id>.task.md`) and the repository — never prior conversation history.

| Work shape | Best route | Notes |
|---|---|---|
| Simple question (~≤5 reads) | Answer directly in `Design` | No worktree or dispatch overhead |
| Deep investigation (>5 reads) | `blyte dispatch <id> q.md --research` | Read-only repo, verified `report.md` |
| Docs or clear edit (≤3 files) | Scoped direct edit (`edit-start` / `edit-finish`) | Still runs in `.wt/<id>` behind the sealed gate |
| Clear single feature or fix | One `blyte dispatch` run | No pre-splitting needed under the default process |
| Multi-part feature | Plan file (`### Task <ID>`) + parallel dispatch | Disjoint files run concurrently; wire shared files in one small follow-up |
| Mechanical edit (>20 files) | Specify a script in **How** (`git mv`, `sed`, Python) | Avoids wasting turns editing file-by-file |
| Design ambiguity, credentials, deploys | Handle yourself | Never delegate work without a reliable gate |

Keep one task per commit and keep coupled changes together so every task passes the gate independently. For renames or removals, grep CLI flags, config keys, test names, and docs before listing files.

### Task template

On the live surface, a single cohesive request only needs intent/why, spec/doc paths (never pasted inline), settled decisions, desired tests, and the exact commit message. For hand-written tasks, plan files, parallel splits, or smaller models, include every section:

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
| **Goal and why** | Prevents literal-minded mistakes |
| **Files** | Keeps scope tight; `blyte review` flags unlisted edits |
| **What to build** | Pins interfaces, error types, and edge cases without micromanaging internals |
| **Tests** | Verbatim tests + command prove the gate checks your intent (confirm they fail on base) |
| **Constraints** | `"Existing tests pass unmodified"` stops the model from weakening tests under gate pressure |
| **Depends on / Siblings** | Drives sequential `--base wip/<id>` chaining and stops parallel runs from recreating sibling code |
| **Commit message** | Exact string; `blyte review` flags mismatches |

### Task authoring guardrails

- **Tool output bounds:** `read` and `bash` do not clip individual lines — outputs are bounded by `60,000` characters total (`2,000` lines for `read`, `400` lines for `bash` when over 60k chars). `grep` returns up to `500` matches with `1,500`-character match-centered line excerpts, and `glob` returns up to `500` paths.
- **Fast checks first:** Order `[dispatch] gate` steps from fast (format/lint) to slow (full test suite). Base commits are verified in parallel (`--no-base-check` only when fixing a broken base).
- **Comments and fallbacks:** By default `[dispatch] comments = "review"` flags added non-doc comments in review (`"gate"` fails the verification gate; `///`, `//!`, `/** */`, and directives like `noqa`/`SAFETY:` are exempt). `blyte review` also scans diffs for silent fallback patterns and triggers fresh model review (plus one automatic `[dispatch] fix_round` on confirmed issues) — if a fallback is intentional, state and test it explicitly under **What to build**.

## Planning and parallel dispatch

For multi-part features, write a plan file with `### Task` headings and `**Depends on:**` lines, then inspect or execute waves:

```bash
blyte plan docs/plans/alpha.md
blyte plan docs/plans/alpha.md --run --max-parallel 4   # execute waves automatically
blyte dispatch T1 --plan docs/plans/alpha.md --plan-task "Task T1"
```

| Plan state | Meaning |
|---|---|
| `merged` | Task's run is merged |
| `review` | Finished; awaiting review (`blyte review <id>`) |
| `running` / `dead` | Active or stopped without a summary (`blyte status <id>`) |
| `ready` | Dependencies satisfied; prints the ready `blyte dispatch` command |
| `waiting` | Blocked on earlier tasks |

- **Heading matching:** `--plan-task` matches heading text after `#` exactly, or as a prefix followed by `:`, ` -`, or ` (` (so `"Task T1"` matches `### Task T1: ...` but not `### Task T10`), extracting through the next heading of equal or higher level. Headings inside fenced code blocks are ignored.
- **Parallel runs:** Independent tasks touching disjoint files run concurrently (`background: true` in the surface, grouped by `--request <id>`). From scripts, monitor with `blyte status <id> [--json]` and `blyte wait <ids...> [--any] [--timeout 180]`.
- **External paths:** Task references outside the repository warn before dispatch unless allowed via `--allow-read` / `[dispatch] allow_read` (or skipped with `--no-path-check`).

## Review, combine, publish, and land

1. **Review and verdict:** Inspect completed runs in `Review` or via `blyte review <id> [--diff] [--model-review]`. Automated checks catch broken bases (`blocked`), unlisted file changes, added comments, `[review] risky` paths, fallback patterns (triggering fresh model review and optional `[dispatch] fix_round`), and borrowed external dependencies. Record a verdict:
   ```bash
   blyte review A1 --verdict accepted|fixed|redone|dismissed --notes "..."
   ```
   When a run falls short, fix a trivial typo yourself, dispatch a follow-up from `--base wip/A1 --request alpha`, or refine the task, mark `redone`, and re-dispatch from base.
2. **Combine:** Once all active runs in a request are `verified` with no holds or uncleared flags, the surface (or `blyte combine <request>`) cherry-picks them onto `blyte/<request>` and verifies the combined tree against the gate.
3. **Publish:** Implementers cannot push or merge. The surface `publish` tool combines on demand, pushes `blyte/<request>`, and opens or updates a PR via `gh` (`[surface] publish = "auto"` by default, or `"ask"` to prompt first).
4. **Land:** The `land` tool verifies PR state and head SHA via `gh pr view`, runs `[surface] land_check` (which defaults automatically to `scripts/land.sh --check {pr}` if present, else `gh pr checks {pr} --watch`) in a detached `.wt/land-<pr>` worktree, asks your approval (unless YOLO), squash-merges via `gh pr merge --squash --match-head-commit`, fast-forwards your clean local default branch, and automatically removes the combine and merged run worktrees.
5. **Cleanup:** Merged, `redone`, `no_changes`, and stale (>14 d) worktrees clean automatically on subsequent dispatches, or explicitly with `blyte clean [--dry-run] [--older-than N] [--all] [--caches]`.

## Research briefs and non-git folders

- **Research briefs (`--research`):** Run `blyte dispatch R1 --research` with no file to print the template. Include all four sections (H1–H6, case-insensitive) and scope each brief to one subsystem (~≤10 files):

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

Briefs referencing `> **Not verified.**` drafts or disallowed external paths exit `2` unless overridden (`--no-brief-check` / `--no-path-check`). See [Research mode](automation.md#research-mode) for how quote and claim verification work.

- **Non-git folders:** Outside git, dispatches edit in place under a folder lock with automatic pre-run snapshots reversible via `blyte undo <id>` (or **Undo** in `Review`). Ungated runs exit `0` with `finished`.

## Using blyte from another harness

Install the bundled implementer skill so Claude Code or Codex CLI delegates implementation to `blyte dispatch`:

```bash
blyte skill install [--harness claude|codex|all] [--project] [--model ID] [--no-default]
blyte skill uninstall [--harness claude|codex|all] [--project]
```

A Claude Code personal install configures `SKILL.md`, default-delegation and `blyte:context` blocks in `~/.claude/CLAUDE.md`, `statusLine` and `autoCompactWindow` (`200,000`) in `~/.claude/settings.json` (skip with `--no-statusline` / `--no-autocompact`), and `BLYTE_MODEL` in `~/.config/blyte/env`. Codex writes the skill, `~/.codex/AGENTS.md` block, and rules file. `blyte update` refreshes unedited skills automatically.

**Loop:** Plan (`blyte plan`) → dispatch parallel tasks (`blyte dispatch`, `blyte wait --any`) → inspect and record verdicts (`blyte review`) → merge (`git merge --ff-only wip/<id>` or `git cherry-pick -x`).

## Dispatch outcomes and exit codes

| Exit | Outcome | Meaning |
|---|---|---|
| `0` | `verified` / `finished` | Gate passed (`verified`) or ungated non-git run finished with changes (`finished`) |
| `4` | `no_changes` | Run completed with no file changes |
| `5` | `blocked` | Base commit gate failed or worktree setup/environment failed |
| `1` | `gate_failed` / `budget_exhausted` / `error` | Gate retries exhausted, budget cap reached, or runtime/provider error |
| `2` | *(none)* | Usage, config, or missing-gate setup error |
