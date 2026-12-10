# Config & Automation

Configure layered TOML settings, choose and tune LLM providers, run headless or containerized jobs in CI, execute verified research runs, and coordinate multiple surfaces across repositories.

For exact tables of every CLI flag, TOML key, environment variable, and `--report` JSON field, see [CLI, Config & Reports](reference/cli.md).

## Layered configuration

`blyte.toml` is optional. Settings merge field-by-field across four precedence layers (lowest to highest):

| Priority | Layer | Source | If missing |
|---|---|---|---|
| 1 | User defaults | `$XDG_CONFIG_HOME/blyte/config.toml` (`~/.config/blyte/config.toml`) | Ignored |
| 2 | Repository config | `<repo>/blyte.toml` (falls back to main checkout in linked worktrees) | Ignored |
| 3 | Explicit caller config | `--config <PATH>` or `BLYTE_CONFIG` (`--config` wins) | Fails fast |
| 4 | CLI flags | `--gate`, `--model`, `--yolo`, etc. | — |

- Omitted scalars and booleans in higher layers never clobber lower layers.
- `[dispatch.env]` and `[surface.gh_users]` merge key-by-key (set a key to `""` in a higher layer to remove a `[surface.gh_users]` entry; set `gh_user = ""` to clear an inherited `[surface] gh_user`).
- `[dispatch] allow_read` and `[review] risky` append and deduplicate across layers.
- `[[surface.auth_checks]]` merges across legacy `~/.config/blyte/auth-checks.toml` and all TOML layers (higher layer wins by case-insensitive `name`).
- `--config` persists across surface reloads and detaches; implementers can never override the sealed gate. Invalid TOML fails fast.

### Example user defaults and GitHub account routing

Set machine-wide preferences and per-owner GitHub accounts once in `~/.config/blyte/config.toml`. When `GH_TOKEN` is unset, `publish`, `land`, and `land_check` resolve `GH_TOKEN` via `gh auth token --user <user>` using `[surface] gh_user` first, then `[surface.gh_users]` matched against the lowercase `origin` owner:

```toml
[surface]
publish = "auto"

[surface.gh_users]
personal-org = "personal-acct"
acme-corp = "work-acct"
```

At runtime, `[surface] land_check` requires no manual setup in most repositories: when unset, `blyte` automatically uses `scripts/land.sh --check {pr}` if `scripts/land.sh` exists, or `gh pr checks {pr} --watch` otherwise (set `land_check = ""` to disable landing).

Generate a repository `blyte.toml` from `.github/workflows/` or project toolchains with `blyte init` (see [CLI reference](reference/cli.md#blyte-init) and [Configuration keys](reference/cli.md#configuration-keys)).

## Providers, routing, and pricing

The model name (`--model`, `BLYTE_MODEL`, or `[dispatch] model`) selects the provider. `blyte` reads credentials from shell exports or `~/.config/blyte/env` (`0600`) and strips them from every model shell environment.

| Model pattern | Provider | Credentials |
|---|---|---|
| `gemini-3.8-flash-high` *(default)*, `gemini-4-*`, `gemini-2.5-*`, `gemini/<model>` | Google Gemini (`-low` / `-medium` / `-high` thinking) | `GEMINI_API_KEY` (or `GOOGLE_API_KEY`) |
| `vertex/<model>` (e.g. `vertex/gemini-4-argon`) | Google Gemini on Vertex AI (explicit caching) | `gcloud auth application-default login`, `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION` (default `global`) |
| `claude-…`, `anthropic/<model>` | Anthropic (prompt caching) | `ANTHROPIC_API_KEY` |
| `openai/<model>` | OpenAI or OpenAI-compatible (`/v1/chat/completions`, vLLM, LM Studio) | `OPENAI_API_KEY`, `OPENAI_BASE_URL` (default `https://api.openai.com/v1`) |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>`, `ollama/<model>` | Ollama, local or cloud (add `+think` to enable thinking) | `OLLAMA_HOST` (e.g. `http://localhost:11434`) or `OLLAMA_API_KEY` |
| `chatgpt/<model>` (e.g. `chatgpt/gpt-5.5`) | ChatGPT subscription via Codex CLI login (read-only) | `~/.codex/auth.json` (`$CODEX_HOME/auth.json`) from `codex login` |

### Choosing a model

- **Gemini 3.8 Flash** *(default)*: Fast, low-cost implementer runs; `-low` thinks least and costs least.
- **Gemini 4 family** (`gemini-4-*`, `vertex/gemini-4-*`): Strong conversation, planning, and complex implementation runs.
- **Claude / OpenAI / OpenRouter**: Full SSE streaming across conversation and implementation; Anthropic enables prompt caching automatically.
- **Ollama (local or cloud)**: Great for offline or local well-tested tasks; set `OLLAMA_CONTEXT_LENGTH` above your `--fold-budget` (e.g. `32768` with `--fold-budget 16000`).

### Built-in USD pricing

Token counts are recorded for every provider. Built-in list pricing (accounting for discounted cache hits, and cache writes on Anthropic) computes `cost_usd` and enforces `--max-cost` across three model families:

- **Google Gemini (and `vertex/`):** Gemini 2.5 (`2.5-pro`, `2.5-flash`, `2.5-flash-lite`), Gemini 3.8 (`3.8-flash`), and Gemini 4 (`4-hydrogen`, `4-neon`, `4-argon`, `4-carbon`).
- **Anthropic Claude (incl. cache write):** Claude 3.5 (`sonnet`, `haiku`), Claude 3.7 (`sonnet`), Claude 4 (`opus`, `sonnet`, `haiku`), and Claude 4.5 / 4.6 (`opus`, `sonnet`, `haiku`).
- **OpenAI:** GPT-4o / 4o-mini, GPT-4.1 / 4.1-mini / 4.1-nano, GPT-5 / 5-mini / 5-nano, `o3` / `o3-mini` / `o3-pro`, and `o4-mini`.

For models outside these tables, `cost_usd` is `null` and `--max-cost` fails fast rather than silently ignoring your cap.

## Streaming and caching

All providers — **Gemini**, **Vertex AI**, **Anthropic**, **OpenAI**, **OpenRouter**, **Ollama**, and **ChatGPT** — implement streaming (`complete_streaming`) for incremental SSE deltas on the live surface (`GET /api/session/stream`).

- **Vertex AI explicit context caching:** Enabled by default via `cachedContents` for the stable prompt prefix and tool definitions. Disable with `BLYTE_VERTEX_EXPLICIT_CACHE=0`; tune TTL with `BLYTE_VERTEX_CACHE_TTL_SECS` (default `1800 s`). ADC tokens cache for 45 minutes with background refresh.
- **Anthropic prompt caching:** Automatic cache breakpoints on tool definitions and the latest message, with cache-write and cache-read pricing tracked separately.
- **Gemini thought summaries:** Disabled by default to reduce latency; enable with `BLYTE_GEMINI_THOUGHT_SUMMARIES=1`.
- **ChatGPT OAuth:** Reads `~/.codex/auth.json` without modifying tokens and stops immediately with the reset timestamp on plan quota exhaustion.

## Auth health and re-authentication

`blyte` validates provider credentials deterministically with **zero LLM calls** (8 s default probe timeout; bypass pre-dispatch probes with `BLYTE_SKIP_AUTH_HEALTH_CHECK=1`):

- **Vertex AI:** Runs `gcloud auth application-default print-access-token` and verifies `GOOGLE_CLOUD_PROJECT` / `CLOUDSDK_CORE_PROJECT`.
- **ChatGPT:** Checks `~/.codex/auth.json` presence and token expiry.
- **API-key and local providers:** Verifies required keys or local endpoints are configured.

In the surface, `GET /api/health/provider` evaluates surface providers, dispatch providers, and custom `[[surface.auth_checks]]` (cached 60 s; `?force=1` or **Re-check** refreshes). Expired credentials display a banner with the recovery command and a one-click **Re-authenticate** button (`POST /api/health/provider/reauth`). See [Custom CLI auth checks](reference/cli.md#custom-cli-auth-checks).

## Retries and timeouts

| Condition | Behavior |
|---|---|
| HTTP `408`, `429`, `500`, `502`, `503`, `504`, `529`, or dropped connection | Retried up to 6× with exponential backoff (`2, 4, 8, 16, 32, 60` s) plus ±15% jitter, honoring `Retry-After` / Gemini `retryDelay` up to `120 s` and bounded by `--max-seconds` |
| Non-streaming call timeout | `BLYTE_MODEL_TIMEOUT_SECS` (default `600 s`; HTTP read timeout is `570 s`, 30 s shorter, min `30 s`) |
| Streaming total / idle timeout | `BLYTE_MODEL_STREAM_TIMEOUT_SECS` (default `1800 s` wall-clock cap) and `BLYTE_MODEL_IDLE_TIMEOUT_SECS` (default `300 s` max silence between chunks) |
| Auth failure or exhausted quota | Never retried; exits immediately with reset time or recovery command |

## Headless runs, CI, and containers

Run `blyte` directly in scripts, CI pipelines, or isolated Docker containers without starting the web surface:

```bash
blyte -g "cargo fmt --all --check && cargo test" --report run.json "Fix empty input handling"
blyte --container my-dev-box --container-workdir /workspace -g "pytest" "Fix parser"
```

- **Sealed gate and concurrency slots:** Multi-line `--gate` commands run every step on the first attempt and run previously failing steps first on retries (up to `--max-gates`, default `10`; 30 min gate timeout; 5 min shell timeout). Single-shot runs roll back failed attempts (`git reset --hard && git clean -fd` unless `--rollback=false`), so start from a clean tree. Machine-wide `flock` slots (`BLYTE_GATE_SLOTS`, default `max(1, cpus / 8)`, stored in `BLYTE_GATE_SLOT_DIR`) prevent parallel test suites from saturating the host; slot wait time never counts against `--max-seconds`. On macOS, dispatches hold `caffeinate -i` (`BLYTE_NO_KEEP_AWAKE=1` disables).
- **Budgets and unattended signals:** Exhausting `--max-turns`, `--max-gates`, `--max-seconds`, or `--max-cost` ends as `budget_exhausted`. Unattended implementer and research runs show configured caps each turn (`[budget: ...]`) and expose the non-blocking `report_issue` tool (`task` | `environment` | `tool` | `gate`) logged to `$XDG_STATE_HOME/blyte/issues.jsonl` (inspect or clear via `blyte issues`).
- **Context folding:** `--context folded` (default) keeps prompts append-only for prefix-cache hits and folds older turns into one-line digests past `--fold-budget`. The default budget is `200,000` tokens, clamped automatically to `min(200_000, context_window * 3 / 4)` for smaller-context models (so 200k models fold at `150,000` and 128k models fold at `96,000`); explicit `--fold-budget` or `[dispatch] fold_budget` overrides verbatim. Use `--context conversational` to keep all turns verbatim.
- **Containers (`--container`):** Executes commands and file operations inside an existing container via persistent `docker exec` without inheriting host environment variables, host `AGENTS.md`, or the host sandbox — isolate the container's network, mounts, and user directly.

## Research mode

```bash
blyte dispatch Q1 question.md --research [--report-to docs/notes.md] [--no-brief-check] [--no-claim-check]
```

Research runs execute in a scratch directory under `.wt/<id>` with `--read-root <repo>` so the repository stays read-only. Defaults are unlimited turns and wall-clock time (opt in via `--max-turns` / `--max-seconds`) and the standard clamped `200,000`-token fold budget.

1. **Brief checks:** Missing brief sections (`Objective`, `Start from`, `Out of scope`, `Answer format`) warn and record `brief_missing` in `.wt/<id>.start.json`. Inputs referencing `> **Not verified.**` drafts are refused unless `--no-brief-check` is passed.
2. **Quote verification:** When the model stops, `blyte` verifies `test -s report.md`, checks that every `path:N[-M]` citation exists, checks that fenced quotes match source lines, and checks that referenced identifiers appeared in observed tool outputs (`<<quote /abs/path:N-M>>` expands up to 200 lines verbatim).
3. **Claim verification:** Unless `--no-claim-check` is set, a fresh model checks claims against cited lines (`supported` / `contradicted` / `not_enough_evidence`), granting one fix round on contradictions.
4. **Budget closeout:** Ten turns before an explicit turn budget ends, non-write tools close until `report.md` is updated; unverified drafts are stamped `> **Not verified.**`. Verified reports copy to `.wt/<id>.report.md` and `--report-to`.

## Multi-surface coordination and dashboard

Run separate surfaces side by side across repositories or plain folders. Each running surface registers its name, folder, PID, binary fingerprint, and local URL in `$BLYTE_STATE_DIR`:

```bash
blyte surfaces [--json] [--stopped]                 # list running or stopped surfaces
blyte open [NAME] [--open-in app|browser]           # open a surface (defaults to current folder)
blyte tell [--folder PATH] [NAME] "<msg>" [--from L]# send a peer message (or auto-start in PATH)
blyte reload [NAME | --all]                         # gracefully reload onto the installed binary
blyte stop [NAME | --all] [--force]                 # stop surfaces cleanly
blyte rebuild --reload                              # reinstall from checkout and reload stale surfaces
```

Inside chat, the conversation model also has `surfaces` and `tell` tools. Peer messages run as sandboxed, non-YOLO turns and can never invoke `!`/`!!`, `web_fetch`/`web_search`, `browser`, `publish`, or `land`.

- **Usage reporting (`/usage` and `blyte cost`):** Every surface turn, implementer run, and model review appends token counts and USD spend to `$BLYTE_USAGE_LOG` (`~/.local/state/blyte/usage.jsonl`). Inspect from the terminal via `blyte cost` or in the web UI at `/usage` (7 d / 30 d / all-time UTC charts by surface, kind, repo, and model).
- **Cross-repo dashboard:** `blyte dashboard [--open] [--root DIR] [--runs-dir DIR] [--hours 24] [--port 7171]` serves a `127.0.0.1` monitor (5 s refresh) reading `$BLYTE_STATE_DIR/repos` and `~/.config/blyte/dashboard.toml` (`roots`, `runs_dirs`), with **Needs attention** and **Plans** views.

## Cleanup and maintenance

- **Worktree and cache cleanup:** `blyte clean [--dry-run] [--older-than 14] [--all] [--caches]` removes clean worktrees that are merged (via ancestry, `cherry-pick -x`, `git cherry`, `git merge-tree`, or squash subjects), `redone`, `no_changes`, copied research runs, or older than `--older-than` days while keeping `.wt/<id>.*` records intact. Pass `--caches` to reclaim `.wt/land-target` and `.wt/base-check/target`.
- **Low-disk cache auto-prune:** Before `dispatch`, `combine`, and `land`, `blyte` automatically prunes unlocked build caches when free disk space drops below `5 GiB` (failing fast below `2 GiB`; configure via `BLYTE_MIN_FREE_BYTES` / `BLYTE_MIN_FREE_GIB`, or `0` to disable).
- **Upgrades:** Release installs upgrade via `blyte update` (`--check` to inspect, `--rollback` to restore `blyte.prev`); local checkouts rebuild and reload stale surfaces via `blyte rebuild --reload`.
