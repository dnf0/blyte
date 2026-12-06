---
hide:
  - navigation
---

# Talk to your repo. Ship verified PRs.

`blyte` is a local web and terminal workstation paired with a sealed-gate coding-agent implementer. Start `blyte` in any repository to chat over live SSE token streams, run `! <cmd>` workspace commands, connect MCP tools and zero-key web search, and hand clear changes to parallel implementer runs in isolated `.wt/<id>` git worktrees. Your repository's own test, format, and lint suite runs outside the model's tools and decides when each run is done — then you review diffs, combine branches, publish, and land with your approval.

Outside a git repository, runs edit the folder in place with automatic snapshots you can roll back via `blyte undo`.

## Start in 60 seconds

```bash
cargo install blyte --locked
export GEMINI_API_KEY=...          # or Vertex, Anthropic, OpenAI, OpenRouter, Ollama, ChatGPT
cd your-repo
blyte init && blyte                # detects checks, writes blyte.toml, opens the live surface
```

Prefer the terminal? Run `blyte --terminal`. Pass `--open-in browser` to open in your default browser, or `--no-open` to print the URL only.

[Getting started](getting-started.md) walks through installation, credentials, integrations, and your first landed pull request.

## Explore the docs

<div class="b-cards">
<a class="b-card b-card-wide" href="workflow/"><strong>The workflow: plan, dispatch, review, land</strong><span>Live SSE streaming, <code>!</code>/<code>!!</code> composer shell, <code>Cmd+K</code> palette, <code>Cmd+Shift+F</code> search, <code>Escape</code> cancel, opt-in YOLO mode, MCP &amp; web integrations, live-reloaded <code>AGENTS.md</code>, diffstat review, and human-approved merges.</span></a>
<a class="b-card" href="getting-started/"><strong>Get set up</strong><span>Install <code>blyte</code>, store credentials, run <code>blyte init</code>, check provider health, and land your first change.</span></a>
<a class="b-card" href="writing-tasks/"><strong>Write a task</strong><span>How to size direct edits versus implementer runs, structure task files, split parallel work, and write research briefs.</span></a>
<a class="b-card" href="usage/"><strong>Run and configure blyte</strong><span>Subcommands, 3-layer config (<code>config.toml</code>, <code>blyte.toml</code>, <code>--config</code>), <code>[[surface.auth_checks]]</code>, MCP CLI, <code>blyte rebuild --reload</code>, containers, and single-shot runs.</span></a>
<a class="b-card" href="providers/"><strong>Choose a model and provider</strong><span>Gemini, Vertex AI, Anthropic, OpenAI, OpenRouter, Ollama, and ChatGPT OAuth — routing, context caching, and USD spend.</span></a>
<a class="b-card" href="security/"><strong>Security and the sandbox</strong><span>macOS Seatbelt and Linux Landlock write isolation, secret redaction, SSRF-safe web tools, and <code>--network=off</code>.</span></a>
<a class="b-card" href="reports/"><strong>Read a run report</strong><span>Every field of <code>--report</code>: outcome, turns, cost in USD, timing, and sandbox settings.</span></a>
<a class="b-card" href="how-it-works/"><strong>Understand the design</strong><span>The live surface, conversation loop, isolated worktrees, sealed verification gate, and folded context.</span></a>
<a class="b-card" href="reference/cli/"><strong>CLI reference</strong><span>Every subcommand, flag, and environment variable in one place.</span></a>
</div>

## Under another harness

Already planning in Claude Code or Codex CLI? Install the `blyte` skill so that harness delegates implementation to `blyte dispatch`, reviews diffs, and merges them:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

See [Getting started](getting-started.md#using-blyte-under-another-harness) and [The workflow](workflow.md).

## Background

- [Benchmarks](benchmarks.md): 4-way paired `gemini-4-neon-high` harness evaluation and capability comparison.
- [Architecture](architecture.md): crate layout, runtime loop, and internals.
- [Manifesto](manifesto.md): the design rules behind a lean implementer, a sealed gate, and a separate steering surface.
- [Roadmap](roadmap.md): planned work and shipped milestones.
- [ADR 0003](adr/0003-one-loop-implementer.md): the single-loop implementer decision.
- [Contributing](contributing.md): building from source, running checks, and sending changes.
