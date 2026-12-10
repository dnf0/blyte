# Config & Automation

Set up personal defaults and repo checks once, choose and tune LLM providers, run `blyte` headlessly in CI or containers, write plans and research briefs, drive `blyte` from Claude Code or Codex CLI, and coordinate multiple repositories.

For exact tables of every CLI flag, TOML key, environment variable, and JSON report field, see [CLI, Config & Reports](reference/cli.md).

## Configuration guide: what goes where

Every file `blyte` reads has one clear job:

| File or folder | Scope | Committed to Git? | Purpose |
|---|---|---|---|
| `~/.config/blyte/config.toml` | Machine-wide | No | Your personal defaults: default model, web/browser/YOLO preferences, GitHub account mapping |
| `<repo>/blyte.toml` | One repository | Optional (recommended) | Verification gate (`[dispatch] gate`), risky paths, and repo-specific land check |
| `~/.config/blyte/env` | Machine-wide | No (`chmod 600`) | API keys for model providers; never exposed to model shell commands |
| `~/.config/blyte/AGENTS.md` & `<repo>/AGENTS.md` | Personal + repo | Repo file only | Standing instructions and style rules; hot-reloaded between turns |
| `.wt/` | One repository | No (gitignored) | Isolated worktrees, logs, diffs, and build caches; auto-cleaned after landing |

### Layered configuration

`blyte.toml` is optional. Settings merge field-by-field across four precedence layers (lowest to highest):

1. **User defaults:** `~/.config/blyte/config.toml` (ignored if absent).
2. **Repository config:** `<repo>/blyte.toml` (ignored if absent; linked worktrees fall back to the main checkout).
3. **Explicit override:** `--config <path>` or `BLYTE_CONFIG` (`--config` wins; fails fast if missing; preserved across reloads).
4. **CLI flags:** `--gate`, `--model`, `--yolo`, and other invocation flags.

A few merge rules make layering predictable:

- Omitted fields in higher layers never wipe out lower layers.
- Key-value tables (`[surface.gh_users]`, `[dispatch.env]`) merge key-by-key. Set a key to `""` in a higher layer to remove an inherited entry.
- List fields (`[dispatch] allow_read`, `[review] risky`) append and deduplicate across layers.
- Background implementers can never weaken or override the sealed gate.

#### Example personal config (`~/.config/blyte/config.toml`)

Configure your default model, tool preferences, and multi-account GitHub routing once across all repositories:

```toml
[dispatch]
model = "gemini-3.8-flash-high"

[surface]
publish = "auto"
web = true
browser = true
yolo = false

# Automatically pick the right `gh` account from each repo's `origin` owner
[surface.gh_users]
personal-org = "personal-acct"
acme-corp = "work-acct"
```

When `GH_TOKEN` is unset, `publish`, `land`, and `land_check` resolve a token via `gh auth token --user <user>` using `[surface] gh_user` first, then `[surface.gh_users]` matched against the lowercase `origin` owner.

#### Example repository config (`<repo>/blyte.toml`)

Run `blyte init` to detect checks from `.github/workflows/` or project toolchains and prove them on `HEAD`, or write `blyte.toml` by hand:

```toml
[dispatch]
# Order fast checks first; retries run failing steps first.
gate = """
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
"""
comments = "review"   # "review" flags added non-doc comments; "gate" fails the gate

[review]
risky = ["src/auth/**", "migrations/**"]

[surface]
# Optional: when omitted, blyte auto-uses `scripts/land.sh --check {pr}`
# if present, otherwise `gh pr checks {pr} --watch`.
land_check = "gh pr checks {pr} --watch"
```

See [blyte init](reference/cli.md#blyte-init) and [Configuration keys](reference/cli.md#configuration-keys) for every supported key.

### Rules (`AGENTS.md`) and `.wt/` lifecycle

- **`AGENTS.md`:** `blyte` loads both `~/.config/blyte/AGENTS.md` (your personal preferences) and `<repo>/AGENTS.md` (repo conventions) and hot-reloads them between turns whenever you edit, create, or delete either file. Set `[surface] include_default_process = false` if you want to replace `blyte`'s built-in workflow instructions entirely.
- **`.wt/` worktrees and cleanup:** Every dispatched run gets its own worktree under `.wt/<id>` (branch `wip/<id>`). Merged, `redone`, `no_changes`, copied research, and stale (>14 days) worktrees clean up automatically when PRs land or on subsequent dispatches. Reclaim space manually anytime with:
  ```bash
  blyte clean --dry-run          # preview what would be removed
  blyte clean --caches           # also reclaim .wt/land-target and base-check caches
  ```
  Before `dispatch`, `combine`, and `land`, `blyte` automatically prunes unlocked caches if free disk space drops below `5 GiB` (failing fast below `2 GiB`).
- **Upgrades:** Update release installs with `blyte update` (`--check` / `--rollback`), or reinstall from a local checkout and reload stale surfaces with `blyte rebuild --reload`.

## Providers, routing, and pricing

The model name (`--model`, `BLYTE_MODEL`, or `[dispatch] model`) selects the provider. `blyte` reads credentials from shell exports or `~/.config/blyte/env` (`0600`) and strips them from every model shell command.

| Model pattern | Provider | Credentials |
|---|---|---|
| `gemini-3.8-flash-high` *(default)*, `gemini-4-*`, `gemini-2.5-*`, `gemini/<model>` | Google Gemini (`-low` / `-medium` / `-high` thinking) | `GEMINI_API_KEY` (or `GOOGLE_API_KEY`) |
| `vertex/<model>` (e.g. `vertex/gemini-4-argon`) | Google Vertex AI (explicit context caching) | `gcloud auth application-default login`, `GOOGLE_CLOUD_PROJECT`, `GOOGLE_CLOUD_LOCATION` (default `global`) |
| `claude-…`, `anthropic/<model>` | Anthropic (automatic prompt caching) | `ANTHROPIC_API_KEY` |
| `openai/<model>` | OpenAI or OpenAI-compatible (vLLM, LM Studio) | `OPENAI_API_KEY`, `OPENAI_BASE_URL` |
| `openrouter/<vendor>/<model>` | OpenRouter | `OPENROUTER_API_KEY` |
| `<name>:<tag>`, `ollama/<model>` | Ollama, local or cloud (add `+think` for thinking) | `OLLAMA_HOST` or `OLLAMA_API_KEY` |
| `chatgpt/<model>` (e.g. `chatgpt/gpt-5.5`) | ChatGPT subscription via Codex CLI login (read-only) | `~/.codex/auth.json` from `codex login` |

### Caching, streaming, and built-in pricing

- **Live streaming everywhere:** Every provider streams replies incrementally on the live surface.
- **Prompt caching out of the box:** Vertex AI enables explicit context caching by default (with automatic ADC token refresh), and Anthropic sets prompt-cache breakpoints automatically on tool definitions and recent turns. See [Environment variables](reference/cli.md#environment-variables) to tune cache TTLs or enable Gemini thought summaries.
- **Built-in USD pricing:** Token counts are always recorded. Built-in list pricing (accounting for cache reads and Anthropic cache writes) computes `cost_usd` and enforces `--max-cost` across **Gemini** (including Vertex), **Anthropic Claude**, and **OpenAI**. For models outside those tables, `cost_usd` is `null` and `--max-cost` fails fast instead of silently ignoring your cap.
- **Ollama tip:** Set `OLLAMA_CONTEXT_LENGTH` above your fold budget (for example `32768` with `--fold-budget 16000`).

### Auth health checks and re-authentication

`blyte` verifies credentials deterministically with **zero LLM calls** on startup and before dispatches:

- Checks Vertex AI ADC tokens and project config, ChatGPT `auth.json` expiry, required API keys, and any custom `[[surface.auth_checks]]` you configure (such as AWS SSO or Vault).
- Expired credentials display a banner with the exact login command and a one-click **Re-authenticate** button. See [Custom CLI auth checks](reference/cli.md#custom-cli-auth-checks).

### Retries and timeouts

Transient HTTP errors (`408`, `429`, `5xx`, `529`) and dropped connections retry up to 6× with exponential backoff and jitter, honoring provider retry hints. Auth failures and exhausted quotas stop immediately with the recovery command or reset time. Adjust call and stream timeouts via [Environment variables](reference/cli.md#environment-variables).

## Headless runs, plans, and research

Use `blyte` directly from scripts, CI pipelines, or isolated containers without opening the web surface.

### Single-shot runs, CI, and containers

```bash
blyte -g "cargo fmt --all --check && cargo test" --report run.json "Fix empty input handling"
blyte --container my-dev-box --container-workdir /workspace -g "pytest" "Fix parser"
```

- **Sealed gate & concurrency slots:** Multi-line gates run every step on the first try and run failing steps first on retries (up to `--max-gates`, default `10`). Machine-wide lock slots prevent parallel test suites from saturating your host, and wait time never counts against `--max-seconds`. Single-shot runs roll back failed attempts by default (`--rollback=false` disables), so start from a clean tree.
- **Context folding:** `--context folded` (default) keeps prompts append-only for high prefix-cache hit rates and folds older turns into one-line digests past `200,000` tokens, clamped automatically to `min(200_000, context_window * 3 / 4)` for smaller-context models.
- **Containers (`--container`):** Runs inside an existing container via `docker exec` without inheriting host environment variables, host `AGENTS.md`, or the host sandbox — isolate the container's network, mounts, and user directly.
- **Unattended telemetry (`blyte issues`):** Unattended implementer and research runs can log non-blocking friction reports (`task`, `environment`, `tool`, `gate`) via `report_issue`. Inspect or clear them anytime with `blyte issues`.

### Plans and parallel dispatch

For multi-part features, write a plan file with `### Task` headings and `**Depends on:**` lines, then inspect or execute waves automatically:

```bash
blyte plan docs/plans/alpha.md                            # inspect task states
blyte plan docs/plans/alpha.md --run --max-parallel 4     # run ready waves in parallel
blyte dispatch T1 --plan docs/plans/alpha.md --plan-task "Task T1"
```

| Plan state | Meaning |
|---|---|
| `merged` | Task is merged |
| `review` | Run finished; ready for `blyte review <id>` |
| `running` / `dead` | Active or stopped without a summary (`blyte status <id>`) |
| `ready` | Dependencies satisfied; ready to dispatch |
| `waiting` | Waiting on earlier tasks |

- `--plan-task` matches headings cleanly (so `"Task T1"` matches `### Task T1: ...` without matching `### Task T10`).
- Monitor scripted runs with `blyte status <id> [--json]` and `blyte wait <ids...> [--any]`, inspect and record verdicts with `blyte review <id> [--diff] [--verdict accepted|fixed|redone|dismissed]`, and combine verified runs with `blyte combine <request>`.

### Writing manual task briefs

Dispatched implementers see only the task text and the repository — never your prior chat history. Match the workflow to the size of the work:

| Work shape | Best route |
|---|---|
| Quick question (≤5 file reads) | Ask directly in chat |
| Deep investigation (>5 reads) | `blyte dispatch <id> brief.md --research` |
| Small edit (≤3 files) | Direct edit in the surface |
| Single clear feature or fix | One `blyte dispatch` run |
| Multi-part feature | Plan file (`### Task`) + `blyte plan --run` |
| Mechanical edit (>20 files) | Name a script (`git mv`, `sed`, Python) in **How** |
| Open design ambiguity or deploys | Handle yourself — never delegate without a reliable gate |

Keep one cohesive change per task so every task passes the gate on its own. For hand-written tasks or plan files, include clear boundaries and verbatim tests:

```markdown
### Task T1: reject empty notes

Empty input panics during parsing when a user saves a blank note.

**Goal:** Return `NotesError::Empty` when `parse_note` receives `""`.
**Files:** `src/notes.rs`, `tests/notes_empty.rs` (new).
**What to build:**
- `parse_note("")` returns `Err(NotesError::Empty)`.
- `NotesError::Empty` displays `"empty note"`.
**Tests** (add verbatim; `cargo test --test notes_empty`):
    #[test]
    fn empty_note_is_an_error() { assert_eq!(parse_note(""), Err(NotesError::Empty)); }
**How:** Edit `src/notes.rs` directly.
**Constraints:** Existing tests pass unmodified. No new dependencies.
**Depends on:** none.
**Siblings:** T2 adds `format_note` in `src/format.rs` (not in this worktree; do not add it).
**Commit message:** `fix(notes): return an error on empty input`
```

A few guardrails that save turns:

- **Order checks fast-to-slow:** Put format and lint before full test suites in `[dispatch] gate`.
- **State intentional fallbacks:** `blyte review` scans diffs for silent fallback patterns and triggers fresh model review (plus an automatic `[dispatch] fix_round` on confirmed issues). If a fallback is deliberate, say so and test it.
- **Allow external reads explicitly:** Task references outside the repo warn before dispatch unless granted with `--allow-read` or `[dispatch] allow_read`.

### Research mode and briefs

```bash
blyte dispatch Q1 question.md --research --report-to docs/notes.md
```

Research runs work in a scratch directory with your repository mounted read-only. Run `blyte dispatch Q1 --research` with no file to print the 4-section template (keep each brief focused on one subsystem):

```markdown
# Question: how does alpha load notes configuration?

## Objective
Find where `alpha` reads notes config and its defaults before adding a new flag.

## Start from
/abs/path/to/alpha/src/notes.rs
/abs/path/to/alpha/src/config.rs

## Out of scope
CLI argument parsing and formatting.

## Answer format
Table of config key, default, and `path:line`, plus a short summary (<80 lines).
```

When the run finishes, `blyte` verifies every `path:line` citation and fenced quote against the real files, then runs a fresh model check to verify claims against those cited lines (granting one fix round on contradictions). Unverified drafts are stamped `> **Not verified.**` and refused as inputs to later runs unless overridden.

### Dispatch outcomes and exit codes

| Exit | Outcome | Meaning |
|---|---|---|
| `0` | `verified` / `finished` | Gate passed (`verified`) or ungated non-git run finished with changes (`finished`) |
| `4` | `no_changes` | Run completed with no file changes |
| `5` | `blocked` | Base commit gate failed or worktree/environment setup failed |
| `1` | `gate_failed` / `budget_exhausted` / `error` | Gate retries exhausted, budget cap reached, or provider/runtime error |
| `2` | *(none)* | Usage, config, or missing-gate setup error |

## Using blyte under Claude Code or Codex CLI

Already planning in Claude Code or Codex CLI? Install the bundled `blyte` skill so your existing harness delegates implementation to `blyte dispatch`, reviews verified diffs, and merges them:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

Pass `--project` for a repo-local install, `--model <id>` to choose the default implementer, `--no-default` to install without making `blyte` the default, or `blyte skill uninstall` to remove it.

A personal Claude Code install writes the skill, default delegation block, status line integration, and `BLYTE_MODEL` in `~/.config/blyte/env` (skip optional pieces with `--no-statusline` or `--no-autocompact`). `blyte update` keeps unedited skills fresh automatically.

**Typical loop:** `blyte plan` → `blyte dispatch` & `blyte wait --any` → `blyte review` → `git merge --ff-only wip/<id>` (or `git cherry-pick -x`).

## Multi-surface coordination and dashboard

Run separate surfaces side by side across repositories and coordinate them from your terminal or directly inside chat:

```bash
blyte surfaces [--stopped]                          # list running (or stopped) surfaces
blyte open [NAME]                                   # focus a running surface
blyte tell [NAME] "<msg>"                           # send a message to another surface
blyte tell --folder ../other-repo "<msg>"           # message a folder (auto-opens if stopped)
blyte reload [NAME | --all]                         # gracefully reload onto the installed binary
blyte stop [NAME | --all]                           # stop running surfaces cleanly
```

Inside chat, the model has `surfaces` and `tell` tools for the same cross-repo coordination. Peer `tell` messages always run as sandboxed, non-YOLO turns and can never invoke `!`/`!!`, web tools, `browser`, `publish`, or `land`.

- **Spend tracking (`blyte cost` and `/usage`):** Every surface turn, background run, and model review logs tokens and USD spend. Query from the terminal with `blyte cost` or inspect 7-day, 30-day, and all-time charts at `/usage` in the web UI.
- **Cross-repo dashboard (`blyte dashboard`):** Serves a local live monitor (`127.0.0.1:7171`) across your repositories with **Needs attention** and **Plans** views. Pass `--open` to launch it right away, or configure roots in `~/.config/blyte/dashboard.toml`.
