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

<h3 align="center">Talk to your repo. Ship verified PRs.</h3>

<p align="center">
  One local workstation for live-streaming chat, parallel sandboxed git worktrees, sealed test gates, MCP integrations, and human-approved merges.
</p>

<p align="center">
  <a href="#start-in-60-seconds">Quick Start</a> ·
  <a href="https://dnf0.github.io/blyte/">Docs</a> ·
  <a href="docs/security.md">Security</a> ·
  <a href="docs/evidence.md">Evidence</a> ·
  <a href="MANIFESTO.md">Manifesto</a>
</p>

```mermaid
flowchart LR
    S["<b>You + Model</b><br/>local surface"]
    T["<b>Sandboxed Run</b><br/>.wt/&lt;id&gt; worktree"]
    G{{"<b>Sealed Gate</b><br/>your repo's checks"}}
    R["<b>Review</b><br/>diff &amp; checks"]
    L[("<b>Publish &amp; Land</b><br/>your approval")]
    S --> T --> G
    G -. "fail: retry" .-> T
    G --> R --> L
```

## Start in 60 seconds

```bash
cargo install blyte --locked
export GEMINI_API_KEY=...          # or Vertex, Anthropic, OpenAI, OpenRouter, Ollama, ChatGPT
cd your-repo
blyte init && blyte                # detects checks, writes blyte.toml, opens the live surface
```

Prefer the terminal? Run `blyte --terminal`. Pass `--open-in browser` to open in your default browser, or `--no-open` to print the URL only.

## Built for shipping real changes

<table>
  <tr>
    <td width="50%" valign="top">
      <strong>Sealed Verification Gate</strong><br/>
      Your repository's own test, format, and lint suite runs outside the model's tools. Done means green — no skipping or self-grading.
    </td>
    <td width="50%" valign="top">
      <strong>OS-Level Sandboxing</strong><br/>
      macOS Seatbelt and Linux Landlock isolate writes, hide credential stores, and redact known, encoded, and opaque secrets.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <strong>Workstation Speed</strong><br/>
      Live SSE token streaming, <code>Cmd+K</code> command palette, <code>!</code> host bash mode, Vertex explicit context caching, live reload, and <code>/usage</code> USD spend tracking.
    </td>
    <td valign="top">
      <strong>Native MCP Integrations</strong><br/>
      One-click Notion and Slack presets, custom stdio/HTTP servers, OAuth 2.1 PKCE, and per-tool approval rules right from chat.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <strong>Parallel Worktrees &amp; Live Logs</strong><br/>
      Every run works in an isolated <code>.wt/&lt;id&gt;</code> worktree (or in place outside git with <code>blyte undo</code>), with live log tailing, a clickable architecture map, and automatic cleanup on land.
    </td>
    <td valign="top">
      <strong>Any Provider, Your Rules</strong><br/>
      Gemini, Vertex AI, Anthropic, OpenAI, OpenRouter, Ollama, and ChatGPT OAuth — governed by standard <code>AGENTS.md</code> and multi-surface <code>blyte tell</code>.
    </td>
  </tr>
</table>

<details>
<summary><strong>Supported Providers &amp; Credentials</strong></summary>

The model name (`--model` or `BLYTE_MODEL`) picks the provider. Credentials are read by `blyte` and never passed to model shell commands. See [docs/providers.md](docs/providers.md).

| Model name | Provider | Credentials |
|---|---|---|
| `gemini-4-neon`, `gemini-4-argon`, `gemini-3.8-flash-high` (default), `gemini/<model>` | Google Gemini (`-low`/`-medium`/`-high` thinking) | `GEMINI_API_KEY` |
| `vertex/<model>` | Google Vertex AI (explicit context caching) | `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION`, `gcloud` ADC |
| `claude-…`, `anthropic/<model>` | Anthropic (prompt caching) | `ANTHROPIC_API_KEY` |
| `openai/<model>` | OpenAI or OpenAI-compatible API | `OPENAI_API_KEY`, `OPENAI_BASE_URL` |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>`, `ollama/<model>` | Ollama, local or cloud | `OLLAMA_HOST` or `OLLAMA_API_KEY` |
| `chatgpt/<model>` | ChatGPT subscription via Codex CLI login | `~/.codex/auth.json` (read only) |

</details>

<details>
<summary><strong>Using blyte under Claude Code or Codex CLI</strong></summary>

You can also run `blyte` as a verified implementer under Claude Code or Codex CLI:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

Pass `--project` for a repo-local install, `--model <id>` to set the default implementer, `--no-default` to install without making `blyte` the default, or `blyte skill uninstall` to remove it. See [docs/workflow.md](docs/workflow.md).

</details>

<details>
<summary><strong>Measured Evidence &amp; Trade-offs</strong></summary>

We measure surface runs against single-agent sessions in [docs/evidence.md](docs/evidence.md) — including where handing work to isolated runs keeps conversations smaller and produces more tests, and where one agent doing small changes is cheaper.

</details>

## Documentation

[Getting started](docs/getting-started.md) ·
[How it works](docs/how-it-works.md) ·
[Workflow](docs/workflow.md) ·
[Writing tasks](docs/writing-tasks.md) ·
[CLI reference](docs/usage.md) ·
[Providers](docs/providers.md) ·
[Security](docs/security.md) ·
[Run reports](docs/reports.md) ·
[Evidence](docs/evidence.md) ·
[Manifesto](MANIFESTO.md)

---

[Contributing](CONTRIBUTING.md) · [Security Policy](SECURITY.md) · [Apache License 2.0](LICENSE)
