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

Run `blyte` in a repository to open a local surface where you talk to a conversation model. It
follows a short, fixed process that you can replace with your own:

| You ask for | What blyte does |
|---|---|
| A question it can answer in a few file reads | answers it |
| A larger question, or a change where it is unclear what or where | starts a read-only research run |
| Documentation, or a change confined to one file | edits directly; the check and a review run on the edit |
| Any other clear change | hands the whole request to one implementer run |
| Work from a written plan, or a split you ask for | dispatches the plan's tasks, independent ones in parallel |
| A design decision or an unclear requirement | asks you |

Each run works in its own git worktree (or in place in a non-git folder). The repository's own
check runs as a sealed gate outside the implementer's tools and decides when the run is done. You
review the diff, publish a branch and pull request, and land the change after checks and your
approval.

```mermaid
flowchart LR
    S["<b>You + conversation model</b><br/>in the surface (blyte)"]
    T["<b>One run</b> · .wt/T1<br/>implement, commit"]
    G{{"gate:<br/>the repository's check"}}
    R["<b>Review</b><br/>diff and checks"]
    L[("land")]
    S -- "a clear change" --> T
    T --> G
    G -. "fail: retry" .-> T
    G --> R
    R -- "publish, land check,<br/>your approval" --> L
    S -. "a written plan:<br/>several runs in parallel,<br/>one worktree and gate each" .-> T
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
- **Runs.** A clear change goes to one implementer run. Tasks from a written plan run at the same
  time when they are independent. In a git repository each run has its own worktree (`.wt/<id>`);
  outside git it runs in place and can be reverted with `blyte undo`. Read-only research runs use
  `--research`.
- **Your own rules.** Personal rules in `~/.config/blyte/AGENTS.md` and repository rules in
  `AGENTS.md` are appended after blyte's built-in instructions for both the conversation model and
  implementer runs (`blyte instructions --default-process` prints the built-in workflow).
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

Earlier measurements of this use, from September 2026, are on the
[evidence page](docs/evidence.md#paired-shadow-runs-against-agy).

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

## Why blyte

What the design gives you, whichever model you use:

- **Done means the check passed.** The repository's own check decides when a task is finished. The
  model cannot call it, skip it or grade itself.
- **Nothing moves without you.** Each task works in its own worktree, sandboxed, with credentials
  withheld. A change reaches your default branch only through a pull request you approve.
- **One page for the whole job.** Planning, live runs, diffs, review, publishing, landing and spend
  in USD are in one place, across every repository you have a surface in.
- **Any provider.** The conversation and the implementers run on the model you choose, including
  one provider for everything.

What we have measured, on `gemini-4-neon` in blyte's own repository, three sessions each way
([method and limits](docs/evidence.md#a-working-session-one-model-does-everything-against-the-default-process)):

| | Handing each change to a run | One model doing everything |
|---|---|---|
| Largest prompt in the conversation | 80 to 94 thousand tokens | 133 to 158 thousand tokens |
| Tests added across five changes | 10 to 14 | 5 |
| Model cost for the session (USD) | 3.64 to 5.44 | 1.51 to 2.89 |

So handing work to runs keeps the conversation small and gets more tests written, and it costs
more: on a short session of small changes, one model doing everything was about half the price. On
a request with several tasks, splitting it into parallel runs has not yet beaten one agent on cost
or time ([six trials](docs/evidence.md#a-request-with-several-tasks-the-thin-orchestrator-against-one-agent)).
We do not claim blyte is cheaper or faster in the surface; a longer session, where the smaller
conversation should matter most, has not been measured.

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
| [Evidence](docs/evidence.md) | what was measured, in the surface and as an implementer, with caveats |
| [Manifesto](MANIFESTO.md) | fast and good, no bunk |

Contributing: [CONTRIBUTING.md](CONTRIBUTING.md). Security: [SECURITY.md](SECURITY.md). License:
[Apache License 2.0](LICENSE).
