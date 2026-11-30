<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/blyte-banner-dark.svg">
    <img src="docs/assets/blyte-banner-light.svg" alt="blyte: a lean coding-agent harness" width="100%">
  </picture>
</p>

<p align="center">
  <a href="https://github.com/dnf0/blyte/actions/workflows/ci.yml"><img src="https://github.com/dnf0/blyte/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://dnf0.github.io/blyte/"><img src="https://img.shields.io/badge/docs-dnf0.github.io%2Fblyte-3E6D64" alt="Docs"></a>
  <img src="https://img.shields.io/badge/license-Apache--2.0-3E6D64" alt="License: Apache-2.0">
  <img src="https://img.shields.io/badge/rust-stable-A6441A" alt="Rust stable">
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux-56616A" alt="macOS and Linux">
</p>

Run `blyte` in a repository to open a local surface where you plan work with a conversation model.
The conversation model splits independent work into tasks and dispatches implementers in parallel,
each in its own git worktree (or in place in a non-git folder). The repository's own check runs as a
sealed gate outside the implementer's tools and decides when each task is done. You review the
diffs, publish a branch and pull request, and land the change after checks and your approval.

```mermaid
flowchart LR
    S["<b>You + conversation model</b><br/>in the surface (blyte)<br/>plan and split tasks"]
    subgraph par ["parallel implementers: one worktree and one gate each"]
        direction TB
        T1["<b>T1</b> · .wt/T1<br/>implement, commit"] --> G1{{"gate"}}
        T2["<b>T2</b> · .wt/T2<br/>implement, commit"] --> G2{{"gate"}}
        T3["<b>T3</b> · .wt/T3<br/>implement, commit"] --> G3{{"gate"}}
        G1 -. "fail: retry" .-> T1
        G2 -. "fail: retry" .-> T2
        G3 -. "fail: retry" .-> T3
    end
    S -- "dispatch" --> T1
    S -- "dispatch" --> T2
    S -- "dispatch" --> T3
    G1 --> R["<b>Review</b><br/>diffs and checks"]
    G2 --> R
    G3 --> R
    R -- "publish, land check,<br/>your approval" --> L[("land")]
```

## Start in two minutes

```bash
cargo install blyte --locked
export GEMINI_API_KEY=...          # or another provider; see Providers
cd alpha
blyte init                         # detects checks and writes blyte.toml
blyte                              # opens the live surface in an app window
```

Run `blyte --terminal` for the same surface in the terminal without opening a window. Pass
`--open-in browser` to open the page in your default browser, or `--no-open` to print the URL only.

## What you get

- **The page.** Bare `blyte` serves a local page in an app window (or browser tab) with chat, live
  run cards, file and image attachments, and saved transcripts you can restart with `--resume`. You
  can run surfaces in several folders (such as `alpha` and `notes`) and coordinate them with
  `blyte surfaces`, `blyte open`, and `blyte tell`.
- **Parallel dispatch.** The conversation model dispatches independent tasks at the same time. In a
  git repository each task runs in its own worktree (`.wt/<id>`); outside git it runs in place and
  can be reverted with `blyte undo`. Read-only research runs use `--research`.
- **The gate.** The repository's check (from `blyte.toml` or `--gate`) runs as a sealed command
  outside the model's tools. The model cannot call it, skip it, or grade itself. Every step of a
  multi-line gate runs and all failures come back in one turn.
- **Review.** Each finished run reports its commits, changed files, and diff. An implementer model
  can run a post-verification review pass with one fix round, and you inspect the diffs before
  anything moves.
- **Publishing and landing.** Passed runs combine onto a work branch, push the branch, and open a
  pull request (`[surface] publish` defaults to `auto`, or `ask` to prompt first). Landing runs
  `[surface] land_check` in a detached worktree, asks for your approval, squash-merges the pull
  request, and fast-forwards the local default branch.
- **The usage page.** Open `/usage` on any running surface for spend in USD, token counts, and run
  counts across your repositories.

## Safety

- **macOS (Seatbelt).** Shell commands cannot write outside the workspace, git common directory,
  temp folders, and tool caches. Seatbelt denies reads to credential stores and `.env` files, blocks
  ssh agent sockets unless `--pass-env SSH_AUTH_SOCK` is given, and blocks outbound connections when
  `--network=off` is active (the default for the surface's conversation model).
- **Linux (Landlock).** Landlock restricts writes to the workspace and allowed caches, and restricts
  reads to an allowlist so credential stores under `$HOME` are never granted. On Linux 6.7 and later
  (Landlock ABI 4+), `--network=off` blocks outbound TCP connections. Landlock does not filter unix
  sockets by path, so `SSH_AUTH_SOCK` and `SSH_AGENT_PID` are stripped from the environment.
- **What is never done.** Provider keys and credential-looking environment variables are never
  passed to shell commands unless listed with `--pass-env`. Known secret values from the environment
  and `.env` files are redacted from outbound model requests. blyte never pushes to the default
  branch, never lands a change without your approval, and never lets an implementer skip or
  self-grade the verification gate. Details: [docs/security.md](docs/security.md).

## Using blyte under another harness

You can also run blyte as an implementer under Claude Code or Codex CLI:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

`blyte skill install` saves your default implementer model (`BLYTE_MODEL`) to `~/.config/blyte/env`
(or pass `--model <id>`), writes the skill and instructions (`CLAUDE.md` or `AGENTS.md`), and sets
Claude Code's status line and auto-compact window unless skipped (`--no-statusline`,
`--no-autocompact`). Pass `--project` to install into the current repository, `--no-default` to
install the skill without making blyte the default, and run `blyte skill uninstall` to remove it.

## Providers

The model name (`--model` or `BLYTE_MODEL`) picks the provider:

| Model name | Provider | Credentials |
|---|---|---|
| `gemini-4-neon`, `gemini-4-argon`, `gemini-3.8-flash-high` (default), `gemini/<model>` | Google Gemini (`-low`/`-medium`/`-high` thinking) | `GEMINI_API_KEY` |
| `vertex/<model>` | Google Vertex AI | `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION`, `gcloud` ADC |
| `claude-…`, `anthropic/<model>` | Anthropic, with prompt caching | `ANTHROPIC_API_KEY` |
| `openai/<model>` | OpenAI or any OpenAI-compatible API | `OPENAI_API_KEY`, `OPENAI_BASE_URL` |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>`, `ollama/<model>` | Ollama, local or cloud | `OLLAMA_HOST` or `OLLAMA_API_KEY` |
| `chatgpt/<model>` | ChatGPT subscription via Codex CLI login | `~/.codex/auth.json` (read only) |

Credentials are read by blyte and never reach the commands the model runs. Details:
[docs/providers.md](docs/providers.md).

## Evidence

| | |
|---|---|
| **0.52×** the time, **0.63×** the cost | as an implementer against agy (Google's Antigravity CLI) on the same 37 tasks, same model, same commit, both driven by Claude |
| **19 / 27** FrontierHarness tasks | blyte on its own on Gemini 3.8 Flash, no plan; the best published Kimi K3 configuration passed 17 / 27 |
| **About a third** the frontier spend | in a first check on one task against Claude doing the same work itself, for the same result |

All three come with caveats (one model, our own repositories, a single run on a different model from
the leaderboard's, and one task for the direct comparison). See [docs/evidence.md](docs/evidence.md)
for the method, costs in USD, and caveats.

## Documentation

| | |
|---|---|
| [Getting started](docs/getting-started.md) | install, `blyte init`, and a first landed change |
| [How it works](docs/how-it-works.md) | the surface, conversation, dispatch, worktree, gate, review, land |
| [Workflow](docs/workflow.md) | daily use in the surface, and under another harness |
| [Writing tasks](docs/writing-tasks.md) | how tasks are specified for implementers |
| [CLI reference](docs/usage.md) | subcommands, flags, budgets, containers, standalone runs |
| [Providers](docs/providers.md) | model routing, credentials, thinking levels |
| [Security and the sandbox](docs/security.md) | Seatbelt, Landlock, network, secret redaction |
| [Run reports](docs/reports.md) | every field of `--report` |
| [Evidence](docs/evidence.md) | paired runs, FrontierHarness, and caveats |
| [Manifesto](MANIFESTO.md) | fast and good, no bunk |

Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Security: [SECURITY.md](SECURITY.md). License:
[Apache License 2.0](LICENSE).
