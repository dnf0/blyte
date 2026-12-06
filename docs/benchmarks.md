# Benchmarks

Paired harness evaluation on `blyte-eval`'s `--core` corpus under an identical frontier model, alongside a factual comparison of built-in harness capabilities.

## 4-way paired evaluation (`gemini-4-neon-high`)

All four harnesses ran the same `n=9` real SWE repositories in `blyte-eval`'s `--core` corpus under identical execution rules so differences isolate harness overhead rather than model capability.

| Parameter | Value |
|---|---|
| **Paired runs** | 36 / 36 (`n=9` real SWE repositories, 4 harnesses) |
| **Model** | `gemini-4-neon-high` (identical across all four arms) |
| **Timeouts & leases** | Task-declared timeouts, `--no-lease-extensions` |
| **Reliability** | 0 infra skips, 0 timeouts, 0 cost caps |
| **Source artifact** | `results/core_neon_4way_20261206.jsonl` in `blyte-eval` |

### Results

| Harness | Pass rate | Total cost | Cost / pass | Total wall time | Median time | Cached tokens | Output + thinking |
|---|---:|---:|---:|---:|---:|---:|---:|
| **`blyte` (`v0.112.0`, default folded)** | **7 / 9 (77.8%)** | **$26.69** | **$3.81** | **177.6 m** | **1266 s** | **30.3 M** | **690 k** |
| `pi` (`1.8.0`) | 7 / 9 (77.8%) | $28.56 | $4.08 | 189.0 m | 1300 s | 62.2 M | 783 k |
| `agy` (`1.5.25`) | 7 / 9 (77.8%) | $29.53 | $4.22 | 232.2 m | 1404 s | 59.5 M | 788 k |
| `dsh` (`0.2.2-rc.5`) | 7 / 9 (77.8%) | $31.03 | $4.43 | 188.8 m | 1347 s | 69.9 M | 822 k |

### Efficiency summary

| Metric | `blyte` (`v0.112.0`, folded) | Peers (`pi`, `agy`, `dsh`) | `blyte` standing |
|---|---|---|---|
| **Pass rate** | 7 / 9 (77.8%) | 7 / 9 (77.8%) | Tied — exact same 7 passed, exact same 2 missed (`katex`, `meriyah`) |
| **Total spend (cost / pass)** | $26.69 ($3.81) | $28.56–$31.03 ($4.08–$4.43) | **#1** — 6.5% cheaper than `pi`, 9.6% than `agy`, 14.0% than `dsh` |
| **Wall time (median)** | 177.6 m (1266 s) | 188.8–232.2 m (1300–1404 s) | **#1** — 6–23.5% faster overall |
| **Cached input tokens** | 30.3 M | 59.5 M–69.9 M | **#1** — 2.0×–2.3× less cached context |
| **Output + thinking tokens** | 690 k | 783 k–822 k | **#1** — 12–16% fewer tokens |

### Key observations

- **Identical solve set:** All four harnesses passed the exact same 7 tasks and missed the exact same 2 (`katex` and `meriyah`).
- **Mechanical folding cuts cached context in half:** `blyte`'s default [folded context](how-it-works.md#the-implementer-and-its-sandbox) replaces older tool outputs with deterministic digests once past budget while keeping the prompt append-only for prefix caching — no extra LLM summarization turns.
- **Leaner output+thinking drives both cost and speed:** Generating `690 k` output+thinking tokens vs `783 k`–`822 k` reduces the slowest, highest-priced token class, ranking `blyte` #1 on both total cost (`$26.69`) and wall time (`177.6 m`, median `1266 s`).

!!! note "Scope & ongoing work"
    This is a `n=9` paired `--core` corpus measuring harness efficiency under a single fixed model — not a full SWE-bench leaderboard claim. A follow-up fold-budget ablation is underway in `blyte-eval`.

## Architecture & capability comparison

Built-in defaults across coding-agent harnesses. Cells marked *varies* or *unknown* reflect capabilities that depend on configuration, extensions, or unverified harness internals.

| Capability | `blyte` | `pi` | `agy` | `dsh` | Claude Code |
|---|---|---|---|---|---|
| **Sealed external gates** | Built-in (harness-owned loop gate, optional rollback) | No (extensible) | No (hooks / external) | External / runner-defined | Opt-in via hooks (or `blyte` skill) |
| **OS command sandboxing** | Default on (Seatbelt / Landlock + secret redaction) | External / container | Varies / external | External / container | Opt-in (Seatbelt / bubblewrap) |
| **Git worktree isolation** | Default per dispatch (`.wt/<id>`) | External / extensions | External / varies | External / varies | Opt-in (`--worktree` / subagents) |
| **Mechanical context folding** | Default (`folded`, deterministic digests) | No (compaction / extensions) | Unknown / varies | Unknown / varies | No (LLM compaction) |
| **Multi-provider support** | Yes (Gemini, Vertex, Anthropic, OpenAI, OpenRouter, Ollama, ChatGPT) | Yes | Varies | Varies | Anthropic models (API, Bedrock, Vertex, Foundry) |
| **Live multi-repo surface UI** | Built-in (local web + terminal, `surfaces`/`tell`) | No (TUI / RPC) | No (CLI / IDE) | No (CLI) | Single-repo (CLI / IDE / web) |

## Reading these numbers in context

- **Paired runs isolate harness overhead:** Driving the same `gemini-4-neon-high` model across identical tasks, timeouts, and lease settings keeps model capability constant while exposing differences in tool design, prompt prefix stability, and context bounding.
- **External grading vs. in-loop sealed gates:** On `--core`, the benchmark grades each repository externally after a run stops. In daily work, `blyte`'s [sealed gate](how-it-works.md#the-gate) runs your repository's own tests, formatter, and linter outside the model's tools before a dispatch can report `verified`.
- **Measuring your own runs:** Every `blyte` run writes a structured [run report](reports.md) (`--report`) with turns, token counts, cached-token ratio, wall time, and USD cost, and logs spend to `blyte cost`.

## Methodology & caveats

- **Corpus size:** `n=9` repositories cleanly compares per-harness efficiency across 36 paired runs, but is too small to generalize pass-rate claims across broader SWE benchmarks or different models.
- **Single model & default settings:** Results reflect `gemini-4-neon-high` on the tested versions (`blyte v0.112.0` default folded, `pi 1.8.0`, `agy 1.5.25`, `dsh 0.2.2-rc.5`); other models or fold budgets may shift relative margins.
- **Follow-up ablation:** A fold-budget ablation is underway in `blyte-eval` to measure how folding thresholds trade off cached context, latency, and pass rate.

## See also

- [How it works](how-it-works.md): folded context, isolated `.wt/<id>` worktrees, and the sealed verification gate.
- [Security and the sandbox](security.md): macOS Seatbelt, Linux Landlock, secret redaction, and `--network=off`.
- [Run reports](reports.md): fields recorded per run (`--report`) and `blyte cost`.
- [Providers](providers.md): model routing, context caching, and cost tracking across providers.
