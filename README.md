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
  One local workstation for live-streaming chat, parallel sandboxed git worktrees, sealed test gates, native browser &amp; MCP tools, and human-approved merges.
</p>

<p align="center">
  <a href="#start-in-60-seconds">Quick Start</a> ·
  <a href="https://dnf0.github.io/blyte/">Docs</a> ·
  <a href="docs/benchmarks.md">Benchmarks</a> ·
  <a href="docs/security.md">Security</a> ·
  <a href="docs/architecture.md">Architecture</a> ·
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
      0 ms single-tab multi-surface switching, live SSE streaming, <code>@</code> file autocomplete, <code>/</code> slash commands, rolling <code>Summary</code> + live <code>Changes (N)</code> git diff tabs, keyboard-first workflow (<code>Cmd+K</code>, <code>[</code>/<code>]</code>, <code>Cmd+J</code>, <code>?</code>), <code>!</code>/<code>!!</code> host shell with <code>Ctrl+B</code> backgrounding, <code>Escape</code> cancel, live reload, and <code>/usage</code> USD spend.
    </td>
    <td valign="top">
      <strong>Native Browser &amp; MCP Integrations</strong><br/>
      Built-in pure-Rust CDP <code>browser</code> automation (zero Node/Playwright, multimodal vision, <code>wait</code>/<code>upload</code>/<code>select</code>/<code>hover</code>, inline screenshot previews), one-click Notion and Slack MCP presets, OAuth 2.1 PKCE, and per-tool approvals right from chat.
    </td>
  </tr>
  <tr>
    <td valign="top">
      <strong>Parallel Worktrees &amp; Live Logs</strong><br/>
      Every run works in an isolated <code>.wt/&lt;id&gt;</code> worktree (or in place outside git with <code>blyte undo</code>), with live log tailing, a clickable architecture map, and automatic cleanup on land.
    </td>
    <td valign="top">
      <strong>Any Provider, Your Rules</strong><br/>
      Gemini, Vertex AI, Anthropic, OpenAI, OpenRouter, Ollama, and ChatGPT OAuth — governed by live-reloaded <code>AGENTS.md</code>, 3-layer config (<code>config.toml</code> / <code>blyte.toml</code> / <code>--config</code>), opt-in YOLO mode, and <code>blyte tell</code>.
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

## Benchmarks

63/63 paired evaluation and fold-budget ablation on `blyte-eval`'s `--core` corpus (`n=9` SWE repositories, identical model `gemini-4-neon-high`, task-declared timeouts, `--no-lease-extensions`, 0 skips/timeouts/cost caps):

| Harness | Pass rate | Total cost (per pass) | Wall time (median) | Turns (cache busts) | Fresh / cached in | Out + think |
|---|---:|---:|---:|---:|---:|---:|
| **`blyte` `200k` (`v0.152.0`, default)** | **7 / 9 (77.8%)** | **$28.67 ($4.10)** | **178.4 m (1194 s)** | **382 (1)** | **2.67 M / 57.6 M** | **802 k** |
| **`blyte` `200k` (`v0.120.1`, default)** | **7 / 9 (77.8%)** | **$26.11 ($3.73)** | **170.4 m (1133 s)** | **390 (0)** | **2.36 M / 55.0 M** | **718 k** |
| `blyte` `48k` (`v0.112.0`) | 7 / 9 (77.8%) | $26.69 ($3.81) | 177.6 m (1266 s) | 558 (33) | 3.93 M / 30.3 M | 690 k |
| `blyte` `100k` (`v0.120.1`) | 6 / 9 (66.7%) | $26.49 ($4.42) | 172.0 m (1189 s) | 424 (10) | 3.15 M / 42.1 M | 715 k |
| `pi` (`1.8.0`) | 7 / 9 (77.8%) | $28.56 ($4.08) | 189.0 m (1300 s) | — | 2.49 M / 62.2 M | 783 k |
| `agy` (`1.5.25`) | 7 / 9 (77.8%) | $29.53 ($4.22) | 232.2 m (1404 s) | — | 2.93 M / 59.5 M | 788 k |
| `dsh` (`0.2.2-rc.5`) | 7 / 9 (77.8%) | $31.03 ($4.43) | 188.8 m (1347 s) | — | 2.74 M / 69.9 M | 822 k |

- **Latest `v0.152.0` (`200k`) run:** holds `7 / 9 (77.8%)` with the **lowest turn count (`382`)**, faster than all three peers (`178.4 m` / `1194 s` median), best `meriyah` score (`48/49` F2P), and honest +$2.56 thinking/input variance vs `v0.120.1` (`261 k` out + `541 k` think).
- **Why `200k` is the default** (clamped to `context_window / 2` for smaller-context models): on Gemini 4 Neon (20× uncached-to-cached input ratio: `$3.00` vs `$0.15`/M), folding at `48k` caused 33 prefix-cache busts and 43% more turns (`558` vs `390`).
- **Caveats:** `n=9` `--core` corpus (`results/core_neon_5way_20261206.jsonl` + `.md` plus `v0.152.0` verification run); `48k` ran on `v0.112.0`, `100k`/`200k` on `v0.120.1`, and the latest `200k` run on `v0.152.0`. See [docs/benchmarks.md](docs/benchmarks.md) for full methodology and capability comparison.

## Documentation

[Getting started](docs/getting-started.md) ·
[How it works](docs/how-it-works.md) ·
[Benchmarks](docs/benchmarks.md) ·
[Workflow](docs/workflow.md) ·
[Writing tasks](docs/writing-tasks.md) ·
[Usage](docs/usage.md) ·
[CLI reference](docs/reference/cli.md) ·
[Providers](docs/providers.md) ·
[Security](docs/security.md) ·
[Reports](docs/reports.md) ·
[Architecture](docs/architecture.md) ·
[Roadmap](docs/roadmap.md) ·
[Manifesto](MANIFESTO.md)

---

[Contributing](CONTRIBUTING.md) · [Security Policy](SECURITY.md) · [Apache License 2.0](LICENSE)
