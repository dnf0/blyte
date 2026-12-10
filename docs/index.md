---
hide:
  - navigation
---

# Talk to your repo. Ship verified PRs.

`blyte` pairs a local web and terminal workstation with a sealed-gate coding-agent implementer. Chat over live SSE token streams, run workspace commands inline, connect MCP and browser tools, and delegate real changes to parallel implementers in isolated `.wt/<id>` git worktrees. Your repository's own tests, formatter, and linter run outside the model's tools and decide when each run is done — then you review diffs, combine branches, publish, and land with your approval.

Outside a git repository, runs edit in place with automatic pre-run snapshots reversible via `blyte undo`.

## 1. Install

```bash
cargo install blyte --locked
blyte --version
```

Prebuilt binaries (with `.sha256` checksums) are also published on [GitHub Releases](https://github.com/dnf0/blyte/releases) for `aarch64-apple-darwin`, `x86_64-apple-darwin`, and `x86_64-unknown-linux-musl`. Upgrade release installs anytime with `blyte update` (`--check` / `--rollback`), or rebuild a local checkout and reload stale surfaces with `blyte rebuild --reload`.

## 2. Add credentials

Save your API key in `~/.config/blyte/env` (`0600`), or export it in your shell:

```bash
mkdir -p ~/.config/blyte
printf 'GEMINI_API_KEY=...\n' > ~/.config/blyte/env
chmod 600 ~/.config/blyte/env
```

Shell exports take precedence; override the file path with `BLYTE_ENV_FILE`. Keys are read by `blyte` and never printed or passed to model shells. Any supported provider works — set a default model with `BLYTE_MODEL` or `--model` (see [Providers, routing, and pricing](automation.md#providers-routing-and-pricing)).

## 3. Generate checks (`blyte init`)

```bash
cd your-repo
blyte init
```

`blyte init` inspects `.github/workflows/` (or Cargo, Python, Node, Go, Makefile), proves each check in a sandboxed worktree at `HEAD`, and writes `[dispatch] gate` to `blyte.toml`:

| Step result | Behavior |
|---|---|
| `passed` | Written to `[dispatch] gate` in `blyte.toml` |
| `left out` | CI-only or missing tool; written as a comment |
| `failed on HEAD` | Written with a warning (exit `3`); fix before dispatching |

Skip `blyte init` in non-git folders or when using global defaults in `~/.config/blyte/config.toml` (see [Layered configuration](automation.md#layered-configuration)).

## 4. Launch and ship your first change

```bash
blyte                 # opens dedicated app window (default)
blyte --terminal      # same surface in your terminal (/help, /exit)
```

Pass `--open-in browser` to use your default browser, `--no-open` to print the URL only, or `--yolo` for opt-in auto-approvals on direct user turns.

1. **Ask in `Design`:** Small edits (≤3 files) run as scoped direct edits; larger work dispatches to isolated `.wt/<id>` worktrees behind the sealed gate. Prefix `! <cmd>` to run a host command and wake the model, or `!! <cmd>` to run quietly.
2. **Watch and review:** Click `N running` to tail live logs. Finished runs appear in `Review` with `+N -M` diffstats, model, and USD cost; expand **Details** to inspect and **Accept**, **Send back**, **Redo**, or **Hold** (**Undo** outside git).
3. **Publish and land:** Accepted runs combine onto `blyte/<request>` and re-run the gate. Publish opens or updates a PR via `gh`; landing runs `[surface] land_check`, asks your approval, squash-merges via `gh`, fast-forwards your default branch, and cleans up finished worktrees.

## Using blyte under another harness

Already planning in Claude Code or Codex CLI? Install the `blyte` skill so that harness delegates implementation to `blyte dispatch`, reviews verified diffs, and merges them:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

See [Using blyte from another harness](workflow.md#using-blyte-from-another-harness) for flags and workflow details.

## Explore the docs

<div class="b-cards">
<a class="b-card" href="workflow/"><strong>Surface &amp; Workflow</strong><span>Live workstation UI, keyboard shortcuts, slash commands, <code>!</code>/<code>!!</code> shell, built-in <code>browser</code> &amp; MCP, YOLO mode, and task/plan/research templates.</span></a>
<a class="b-card" href="automation/"><strong>Config &amp; Automation</strong><span>Layered TOML config, provider routing, streaming, caching &amp; pricing, headless CI &amp; containers, research mode, and multi-surface <code>tell</code>.</span></a>
<a class="b-card" href="security/"><strong>Security</strong><span>macOS Seatbelt and Linux Landlock write isolation, secret redaction, SSRF-safe web tools, isolated <code>browser</code> profile, and YOLO invariants.</span></a>
<a class="b-card" href="benchmarks/"><strong>Benchmarks</strong><span>63/63 paired <code>gemini-4-neon-high</code> harness evaluation, fold-budget ablation, and built-in capability comparison.</span></a>
<a class="b-card" href="reference/cli/"><strong>CLI, Config &amp; Reports</strong><span>Authoritative reference for every subcommand, flag, TOML key, environment variable, and <code>--report</code> JSON field.</span></a>
<a class="b-card" href="architecture/"><strong>Architecture &amp; Manifesto</strong><span>Crate boundaries, runtime turn loop, sealed gate, persistent shell, design principles, and parked trade-offs.</span></a>
</div>

---

[Changelog](https://github.com/dnf0/blyte/blob/main/CHANGELOG.md) ·
[Releases](https://github.com/dnf0/blyte/releases) ·
[Contributing](https://github.com/dnf0/blyte/blob/main/CONTRIBUTING.md) ·
[Manifesto](https://github.com/dnf0/blyte/blob/main/MANIFESTO.md)
