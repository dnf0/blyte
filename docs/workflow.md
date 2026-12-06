# Daily workflow

Use the live `blyte` workstation to chat over SSE, run host commands inline, dispatch parallel implementers in isolated worktrees, review verified diffs, and land pull requests with your approval.

Already working in Claude Code or Codex CLI? Jump to [Using blyte from another harness](#using-blyte-from-another-harness). For installation and first-run setup, see [Getting started](getting-started.md).

## Live workstation (`blyte` / `blyte --terminal`)

Run `blyte` in any git repository or plain folder (or `blyte --terminal` for the CLI front end with `/help` and `/exit`). On startup, `blyte` runs zero-token provider and `[[surface.auth_checks]]` health checks and surfaces one-click **Re-authenticate** banners for expired sessions.

| Control | What it does |
|---|---|
| **`Design` (SSE chat)** | Live token-by-token replies, thinking summaries, and tool calls (`Return` send, `Shift+Return` newline, `Ctrl+Return` interrupt) |
| **`!` / `!!` shell mode** | `! <cmd>` runs in repo root via `sh -c`, appends redacted output to context, and wakes the model; `!! <cmd>` runs quietly without waking the model (never triggered by `tell`) |
| **`Cmd+K` / `Ctrl+K`** | Command Palette for tabs, models, effort levels, surfaces, live run logs, and reloads |
| **Context ring popover** | Shows active tokens, fold budget, folded messages, MCP tool count, `% cached`, TTFT latency, and **Reset context** (keeps scrollback) |
| **`N running` & live log** | Tailing drawer for active runs (live output, active tool, gate status, **View in Review** jump) |
| **`Review` cards** | Inline diffstat (`+N -M`), model, and USD cost before expanding **Details** |
| **Surface Switcher** | Switch across repo surfaces, stop surfaces (auto-redirects), or click **Reload all stale** |
| **YOLO toggle / `--yolo`** | Auto-approves unsandboxed commands, writes, MCP tools, publish, and land for user turns (never `tell` turns; gate & sandbox stay enforced — see [Security](security.md)) |

### Multi-surface control

```bash
blyte surfaces [--json] [--stopped]       # list running or stopped surfaces
blyte open <name> [--open-in app|browser] # reopen a surface
blyte tell <name> "<msg>" [--from LABEL]  # message another surface
blyte reload [NAME | --all]               # gracefully reload onto current binary
blyte stop [NAME | --all] [--force]       # stop surfaces
blyte rebuild --reload                    # rebuild checkout and reload stale surfaces
```

The conversation model can also call `surfaces` and `tell`. Peer `tell` messages carry no user authority and can never trigger `!` commands or approve privileged actions.

## Rules, web tools, and MCP

- **`AGENTS.md` live reload:** Personal (`~/.config/blyte/AGENTS.md`) and repo (`AGENTS.md`) rules load automatically and hot-reload between turns when created, edited, or deleted. Set `[surface] include_default_process = false` to replace `blyte`'s built-in `process.md` workflow.
- **Built-in `web_fetch` & `web_search`:** SSRF-safe, zero-key web tools enabled by default (`[surface] web = true`); toggle anytime in **Integrations**.
- **Native MCP:** Connect stdio or Streamable HTTP servers with OAuth 2.1 PKCE (one-click **Notion** and **Slack** presets in **Integrations**, or `blyte mcp add`). Tool schemas load on demand via `mcp_load_tools` to keep context lean; mutating tools prompt by default (`read_only`) with per-tool **Always allow** saved to `~/.config/blyte/mcp-trust.json`.
- **Default conversation scoping:** Questions (~≤5 reads) are answered directly; deeper investigations use `--research`; docs and clear edits ≤3 files use scoped direct edits (`edit-start` / `edit-finish`); larger work dispatches directly to an implementer.

## Planning and parallel dispatch

Use a single run for one cohesive change. For multi-part features, write a plan file with `### Task` headings and `**Depends on:**` lines, then inspect what is ready:

```bash
blyte plan docs/plans/alpha.md [--json]
```

| Plan state | Meaning |
|---|---|
| `merged` | Task's run is merged |
| `review` | Finished; awaiting review (`blyte review <id>`) |
| `running` / `dead` | Active or stopped without summary (`blyte status <id>`) |
| `ready` | Dependencies merged; prints ready `blyte dispatch <id> --plan <path> --plan-task "..."` |
| `waiting` | Blocked on earlier tasks |

Independent tasks touching disjoint files run concurrently (`background: true` in the surface, grouped by `--request <id>`). Each dispatch runs in `.wt/<id>` on `wip/<id>` against the sealed `[dispatch] gate`. From scripts or terminals, monitor with:

```bash
blyte status A1 [--json]
blyte wait A1 A2 [--any] [--timeout 180]   # default 280s; exit 2 on timeout
```

## Review, combine, publish, and land

1. **Review & verdict:** Inspect runs in `Review` or via `blyte review <id> [--diff] [--model-review]`. Automated checks guard against broken base commits (`blocked`), added explanatory comments (`[dispatch] comments = "gate"`), `[review] risky` paths, fallback patterns (triggering fresh model review and optional `[dispatch] fix_round`), and external dependency borrowing. Record verdicts:
   ```bash
   blyte review A1 --verdict accepted|fixed|redone --notes "..."
   ```
   Need tweaks? Dispatch a follow-up with `--base wip/A1 --request alpha`, or mark `redone` and re-dispatch from base.
2. **Combine:** When all active runs in a request are `verified` with no holds or uncleared flags, the surface combines them onto `blyte/<request>` and re-runs the gate (CLI: `blyte combine <request>`).
3. **Publish:** Implementers cannot push or merge. The surface's `publish` tool pushes `blyte/<request>` and opens a PR via `gh pr create` (`[surface] publish = "auto"` by default, or `"ask"`).
4. **Land:** Configure `[surface] land_check = "gh pr checks {pr} --watch"`. The `land` tool verifies PR state/HEAD via `gh pr view`, runs `land_check` in a detached `.wt/land-<pr>` worktree, asks your approval (unless YOLO), squash-merges via `gh pr merge --squash --match-head-commit`, and fast-forwards your clean local default branch.
5. **Cleanup:** Merged, `redone`, `no_changes`, and stale (>14 d) worktrees clean automatically on subsequent dispatches, or explicitly via `blyte clean [--dry-run] [--older-than N] [--all]`.

## Research runs and non-git folders

- **Read-only research (`--research`):** `blyte dispatch R1 question.md --research [--report-to path.md]` runs in a scratch dir under `.wt/<id>`, reads the repo read-only, verifies citations/quotes/claims on `report.md`, and uses unlimited wall-clock/turns by default (opt in via `--max-seconds` / `--max-turns`). Include `Objective`, `Start from`, `Out of scope`, `Answer format` sections (run `blyte dispatch R1 --research` with no file to print the template).
- **Plain folders (no git):** Runs edit in place under a folder lock with automatic pre-run snapshots reversible via `blyte undo <id>` (or **Undo** in `Review`). Ungated runs exit `0` with `finished`.

## Using blyte from another harness

Install the implementer skill for Claude Code and/or Codex CLI:

```bash
blyte skill install [--harness claude|codex|all] [--project] [--model ID] [--no-default]
blyte skill uninstall [--harness claude|codex|all] [--project]
```

Claude Code personal install configures `SKILL.md`, default-delegation & `blyte:context` blocks in `~/.claude/CLAUDE.md`, `statusLine` + `autoCompactWindow` (200,000) in `~/.claude/settings.json` (skip via `--no-statusline` / `--no-autocompact`), and `BLYTE_MODEL` in `~/.config/blyte/env`. Codex writes the skill, `~/.codex/AGENTS.md` block, and rules file.

**Loop:** Plan (`blyte plan`) → dispatch parallel tasks (`blyte dispatch`, `blyte wait --any`) → inspect & record verdict (`blyte review`) → merge (`git merge --ff-only wip/<id>` or `git cherry-pick -x`).

### Dispatch outcomes & exit codes

| Exit | Outcome | Meaning |
|---|---|---|
| `0` | `verified` / `finished` | Gate passed (`verified`) or ungated non-git run finished with changes (`finished`) |
| `4` | `no_changes` | Run completed with no file changes |
| `5` | `blocked` | Base commit gate failed or setup/environment failed |
| `1` | `gate_failed` / `budget_exhausted` / `error` | Gate retries exhausted, budget cap reached, or runtime/provider error |
| `2` | *(none)* | Usage, config, or missing-gate setup error |

See [Running tasks](usage.md) for layered configuration and CLI details, and [Writing tasks](writing-tasks.md) for task and research scoping.
