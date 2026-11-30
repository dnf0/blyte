---
hide:
  - navigation
---

# blyte documentation

Run `blyte` in a repository to start a live surface in an app window, or in the terminal with `blyte --terminal`. You talk to a conversation model that follows a short, fixed process: it answers small questions, edits documentation and one-file changes directly, and hands any other clear change to one implementer run in its own git worktree. Tasks from a written plan run in parallel. The repository's own checks decide when each run is done. From the same surface you review each diff, combine passed runs onto a branch, publish a pull request and land it. Outside a git repository, runs edit the folder in place and can be reversed with `blyte undo`.

## Start

1. Install blyte: `cargo install blyte --locked`
2. Add a provider key to your shell or `~/.config/blyte/env` (see [Providers](providers.md)).
3. Inside a repository, detect its checks and write `blyte.toml`:

   ```bash
   blyte init
   ```

4. Start the live surface:

   ```bash
   blyte
   ```

   Pass `blyte --terminal` to stay in the terminal instead of opening a window.

[Getting started](getting-started.md) walks through setup and your first landed change.

## Find what you need

<div class="b-cards">
<a class="b-card b-card-wide" href="workflow/"><strong>The workflow: plan, dispatch, review, land</strong><span>Plan in the live surface, hand changes to implementer runs in their own worktrees, review diffs, combine branches, publish and land pull requests, run several surfaces, or drive blyte from another harness.</span></a>
<a class="b-card" href="getting-started/"><strong>Get set up</strong><span>Install blyte, add a provider key, generate <code>blyte.toml</code> with <code>blyte init</code>, and start your first surface.</span></a>
<a class="b-card" href="writing-tasks/"><strong>Write a task</strong><span>How to size and structure implementation tasks, checks and research briefs.</span></a>
<a class="b-card" href="usage/"><strong>Run and configure blyte</strong><span>Commands, <code>blyte.toml</code>, multi-step gates, budgets, rollback, containers, research runs, <code>blyte dashboard</code> and single-shot runs.</span></a>
<a class="b-card" href="providers/"><strong>Choose a model and provider</strong><span>Supported providers, credentials, model routing, retries and cost in USD.</span></a>
<a class="b-card" href="security/"><strong>Know what commands can touch</strong><span>The host sandbox on macOS (Seatbelt) and Linux (Landlock): write limits, credential read blocks, environment filtering and <code>--network=off</code>.</span></a>
<a class="b-card" href="reports/"><strong>Read a run report</strong><span>Every field of <code>--report</code>: outcome, turns, cost in USD, timing and sandbox settings.</span></a>
<a class="b-card" href="how-it-works/"><strong>Understand the design</strong><span>The surface, conversation loop, worktrees, sealed gate, folded context and tools.</span></a>
<a class="b-card" href="reference/cli/"><strong>Look up a command or flag</strong><span>Every subcommand, flag and environment variable.</span></a>
</div>

## Under another harness

If you already plan in Claude Code or Codex, install the blyte skill with `blyte skill install` (add `--harness codex` for Codex, or `--harness all` for both). That harness then delegates implementation tasks to `blyte dispatch`, reviews the diffs and merges them. See [The workflow](workflow.md) and [Getting started](getting-started.md).

## Background

- [Evidence](evidence.md): measured runs, pass rates, cost in USD and caveats.
- [Architecture](architecture.md): crate layout and internals.
- [Manifesto](manifesto.md): the design rules and why they exist.
- [Roadmap](roadmap.md): planned work and open priorities.
- [ADR 0003](adr/0003-one-loop-implementer.md) and [harness research](research/2026-09-24-harness-research.md): the single-loop decision and what was removed after measuring it.
- [Contributing](contributing.md): building, testing and sending changes.
