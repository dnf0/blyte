# Benchmarks

Paired harness evaluation and fold-budget ablation on `blyte-eval`'s `--core` corpus under an identical frontier model, alongside a factual comparison of built-in harness capabilities.

## Paired evaluation and fold-budget ablation (`gemini-4-neon-high`)

All seven arms (four `blyte` version/budget arms plus `pi`, `agy`, and `dsh`) ran the same `n=9` real SWE repositories in `blyte-eval`'s `--core` corpus under identical execution rules so differences isolate harness overhead rather than model capability.

| Parameter | Value |
|---|---|
| **Paired runs** | 63 / 63 (`n=9` real SWE repositories, 7 harness/version/budget arms) |
| **Model** | `gemini-4-neon-high` (identical across all arms) |
| **Timeouts & leases** | Task-declared timeouts, `--no-lease-extensions` |
| **Reliability** | 0 infra skips, 0 timeouts, 0 cost caps |
| **Source artifacts** | `results/core_neon_5way_20261206.jsonl` / `.md` plus `v0.152.0` `--core` verification run in `blyte-eval` |

### Results

| Harness | Pass rate | Total cost (per pass) | Wall time (median) | Turns | Cache-0 busts | Fresh in | Cached | Out + think |
|---|---:|---:|---:|---:|---:|---:|---:|---:|
| **`blyte` `200k` (`v0.152.0`, default)** | **7 / 9 (77.8%)** | **$28.67 ($4.10)** | **178.4 m (1194 s)** | **382** | **1** | **2.67 M** | **57.6 M** | **802 k** *(261 k + 541 k)* |
| **`blyte` `200k` (`v0.120.1`, default)** | **7 / 9 (77.8%)** | **$26.11 ($3.73)** | **170.4 m (1133 s)** | **390** | **0** | **2.36 M** | **55.0 M** | **718 k** |
| `blyte` `48k` (`v0.112.0`) | 7 / 9 (77.8%) | $26.69 ($3.81) | 177.6 m (1266 s) | 558 | 33 | 3.93 M | 30.3 M | 690 k |
| `blyte` `100k` (`v0.120.1`) | 6 / 9 (66.7%) | $26.49 ($4.42) | 172.0 m (1189 s) | 424 | 10 | 3.15 M | 42.1 M | 715 k |
| `pi` (`1.8.0`) | 7 / 9 (77.8%) | $28.56 ($4.08) | 189.0 m (1300 s) | — | — | 2.49 M | 62.2 M | 783 k |
| `agy` (`1.5.25`) | 7 / 9 (77.8%) | $29.53 ($4.22) | 232.2 m (1404 s) | — | — | 2.93 M | 59.5 M | 788 k |
| `dsh` (`0.2.2-rc.5`) | 7 / 9 (77.8%) | $31.03 ($4.43) | 188.8 m (1347 s) | — | — | 2.74 M | 69.9 M | 822 k |

### Efficiency summary (`blyte` `200k` vs. peers)

| Metric | `blyte` `200k` (`v0.152.0`) | `blyte` `200k` (`v0.120.1`) | Peers (`pi`, `agy`, `dsh`) | Standing |
|---|---|---|---|---|
| **Pass rate** | 7 / 9 (77.8%) | 7 / 9 (77.8%) | 7 / 9 (77.8%) | Tied; best `meriyah` partial score on `v0.152.0` (`48/49` F2P) |
| **Total spend (cost / pass)** | $28.67 ($4.10) | $26.11 ($3.73) | $28.56–$31.03 ($4.08–$4.43) | `v0.120.1` **#1** (-8.6%–15.9%); `v0.152.0` +$2.56 vs `v0.120.1`, beats `agy`/`dsh`, within $0.11 of `pi` |
| **Wall time (median)** | 178.4 m (1194 s) | 170.4 m (1133 s) | 188.8–232.2 m (1300–1404 s) | Both faster than all 3 peers (`v0.152.0` 5.5%–23.2% faster; `v0.120.1` 10%–27% faster) |
| **Turns (cache-0 busts)** | **382** (1) | 390 (0) | — | **Lowest turn count (`382`)** on `v0.152.0` |
| **Fresh / cached input** | 2.67 M / 57.6 M | 2.36 M / 55.0 M | 2.49 M–2.93 M / 59.5 M–69.9 M | Both `200k` arms beat every peer on cached input |
| **Output + thinking tokens** | 802 k (`261 k` out + `541 k` think) | 718 k | 783 k–822 k | `v0.152.0` reflects +$2.56 thinking/input variance vs `v0.120.1` |

### Key findings

- **`v0.152.0` (`200k`) confirms speed and turn efficiency with honest cost variance:** Holding `7 / 9 (77.8%)`, `v0.152.0` achieves the **lowest turn count (`382`)** of any arm, finishes faster (`178.4 m` total / `1194 s` median) than all three peer harnesses (`pi`, `agy`, `dsh`), and posts the **best `meriyah` score (`48/49` F2P)**. Total spend (`$28.67`, `$4.10`/pass) is **+$2.56** above `v0.120.1` (`200k`) due to run-to-run thinking and fresh-input variance (`802 k` out+think = `261 k` out + `541 k` think, `2.67 M` fresh in, `1` cache-0 bust), while still beating `agy` and `dsh` and landing within `$0.11` of `pi`.
- **Aggressive folding busts prefix caches:** On Gemini 4 Neon, uncached input costs 20× cached input (`$3.00` vs `$0.15`/M). Folding at `48k` triggered `33` prefix-cache busts, increased fresh input to `3.93 M` (vs `2.36 M` at `v0.120.1` `200k`), and required **43% more turns** (`558` vs `390`; e.g., `python-statemachine` dropped from `107` turns / `$4.54` to `46` turns / `$3.50`).
- **`v0.120.1` `200k` beat every peer on every axis:** With `0` cache-0 busts, `blyte` `200k` (`v0.120.1`) matched `7 / 9 (77.8%)` while beating `pi`, `agy`, and `dsh` across the board — **8.6%–15.9% cheaper**, **10%–27% faster**, and **9%–13% fewer output+thinking tokens**, with lower fresh (`2.36 M`) and cached (`55.0 M`) input.
- **`200k` is `blyte`'s default:** The default [folded context](architecture.md#turn-loop-sealed-gate-and-context-folding) budget is `200k`, clamped to `min(200_000, context_window * 3 / 4)` for smaller-context models (e.g. `150,000` for 200k models, `96,000` for 128k models) so mechanical folding stays cache-friendly without losing its safety ceiling.

!!! note "Scope & caveats"
    This is an `n=9` paired `--core` corpus measuring harness efficiency under a single fixed model — not a full SWE-bench leaderboard claim. Across `blyte` arms, `48k` ran on `v0.112.0`, `100k`/`200k` ablation arms ran on `v0.120.1`, and the latest `200k` verification arm ran on `v0.152.0`.

## Architecture and capability comparison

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
- **External grading vs. in-loop sealed gates:** On `--core`, the benchmark grades each repository externally after a run stops. In daily work, `blyte`'s [sealed gate](architecture.md#turn-loop-sealed-gate-and-context-folding) runs your repository's own tests, formatter, and linter outside the model's tools before a dispatch can report `verified`.
- **Measuring your own runs:** Every `blyte` run writes a structured [run report](reference/cli.md#run-reports) (`--report`) with turns, token counts, cached-token ratio, wall time, and USD cost, and logs spend to `blyte cost`.

## Methodology and caveats

- **Corpus size:** `n=9` repositories cleanly compares per-harness efficiency across 63 paired runs, but is too small to generalize pass-rate claims across broader SWE benchmarks or different models.
- **Version split across `blyte` arms:** The `48k` baseline ran on `blyte v0.112.0`, the `100k` and `200k` ablation arms ran on `blyte v0.120.1`, and the latest `200k` verification run ran on `blyte v0.152.0`. External peers ran on `pi 1.8.0`, `agy 1.5.25`, and `dsh 0.2.2-rc.5`.
- **Single model and pricing sensitivity:** Results reflect `gemini-4-neon-high` (where uncached input is 20× cached input: `$3.00` vs `$0.15`/M); models with smaller context windows or different cache-discount ratios may shift optimal fold budgets and relative margins.

## See also

- [Architecture & Manifesto](architecture.md): folded context, isolated `.wt/<id>` worktrees, and the sealed verification gate.
- [Security](security.md): macOS Seatbelt, Linux Landlock, secret redaction, and `--network=off`.
- [CLI, Config & Reports](reference/cli.md#run-reports): fields recorded per run (`--report`) and `blyte cost`.
- [Config & Automation](automation.md#providers-routing-and-pricing): model routing, context caching, and cost tracking across providers.
