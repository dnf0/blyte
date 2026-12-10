# Architecture & Manifesto

Component map, runtime loops, isolation boundaries, and the design principles that govern `blyte`.

## How a change moves through blyte

`blyte` keeps a hard wall between **steering** (the live conversation surface) and **execution** (a lean, mechanical implementer loop behind a sealed gate):

1. **Surface and conversation:** Bare `blyte` starts a detached `127.0.0.1` HTTP/SSE server (`--terminal` attaches a CLI front end; `--foreground` stays attached). The conversation model reads files, searches, runs read-only commands, uses surface-only integrations (`web_fetch`, `web_search`, `browser`, MCP), and plans changes with you.
2. **Direct edit or dispatch:** Small self-contained edits (≤3 files) run as gated direct edits (`edit-start` / `edit-finish`) in `.wt/<id>`. Larger changes dispatch via `blyte dispatch <id>` into an isolated `.wt/<id>` git worktree on branch `wip/<id>` (or under a folder lock with pre-run snapshots outside git).
3. **Implementer loop and sandbox:** Inside the worktree, the implementer runs a synchronous tool loop (`read`, `write`, `edit`, `bash`, `glob`, `grep`, plus `report_issue` on unattended runs) under OS sandboxing (macOS Seatbelt / Linux Landlock), env credential scrubbing, and secret redaction.
4. **Sealed gate and second-model review:** When the implementer stops, the harness verifies the worktree against the configured gate outside the model's tool surface. Passed runs undergo mechanical checks (`.wt/<id>.checks.json`); flagged runs, `[review] risky` paths, or fallback candidates trigger a fresh second-model review (`.wt/<id>.model-review.json`) and one optional `[dispatch] fix_round`.
5. **Verdict, combine, publish, and land:** Accepted runs combine onto `blyte/<request>` (`blyte combine`), re-verify the combined tree, push and open/update a PR (`publish`), run `[surface] land_check`, squash-merge on your approval (`land`), fast-forward your default branch, and clean up finished worktrees (`clean_after_land`).

## Workspace and trait seams

```mermaid
flowchart TB
    subgraph cli["blyte-cli (binary, surface & orchestration)"]
        main["main / cli: flags & subcommands"]
        serve["serve + session: HTTP/SSE surface, YOLO, !/!!"]
        assets["assets/surface/*.js: modular web UI"]
        ext["web_tools + browser (CDP) + mcp + auth_checks"]
        orch["dispatch, direct_edit, review, combine, land, clean"]
        tr["task_runner & config: layered TOML + AGENTS.md live reload"]
    end
    subgraph agent["blyte-agent (loop & sandbox)"]
        run["run: Runner, streaming, sealed gate, budgets"]
        ctx["context: Folded (append-only digest), Conversational"]
        tools["tools + shell + fs + redact"]
        sb["sandbox (Seatbelt / Landlock) + gate_slots"]
    end
    subgraph prov["blyte-provider (adapters)"]
        reg["registry: Gemini/Vertex, Anthropic, OpenAI/OpenRouter, Ollama, ChatGPT"]
        hp["health (non-LLM probes) + pricing"]
    end
    main --> serve & orch & tr
    serve --> assets & ext & tr & run & hp
    tr --> run
    orch -->|"spawns child blyte"| main
    run --> ctx & tools & sb & reg
    tools --> sb
```

`blyte-agent` stays decoupled from model backends, execution hosts, and prompt layouts through four core traits:

| Trait | Role | Implementations |
|---|---|---|
| `Provider` | Blocking `complete` and `complete_streaming` over pooled `ureq` (no async runtime) | Gemini / Vertex AI (explicit caching + ADC refresh), Anthropic (prompt caching), OpenAI-compatible (OpenAI, OpenRouter), Ollama (NDJSON streaming), ChatGPT |
| `Shell` | Harness `exec` (subshell) and model `exec_user` (`bash`) + binary probes | `PersistentShell` (local/sandboxed/container), `LocalShell`, `ContainerShell` |
| `Fs` | Workspace-resolved file reads and writes | `LocalFs`, `SessionFs`, `ContainerFs` |
| `ContextStrategy` | History → prompt messages | `Folded` (default, append-only incremental digest), `Conversational` |

## Live surface architecture

| Subsystem | Module(s) | Behavior |
|---|---|---|
| **Web UI** | `assets/surface/{index.html,styles.css}` + `{state,chat,review,map,mcp,palette,tour,boot}.js` | Dependency-free modular UI with 0 ms same-origin surface proxy (`/api/proxy/<id>/api/*`), windowed transcript tailing, guided tour, `Cmd+Shift+F` search, and auto-reload on binary or `boot_id` change |
| **SSE streaming** | `serve.rs` (`GET /api/session/stream`) | Fans out `Provider::complete_streaming` token deltas, `!` shell stdout/stderr, tool progress, and turn completion |
| **Layered config** | `config.rs` | Merges `~/.config/blyte/config.toml` → `<repo>/blyte.toml` → `--config`/`BLYTE_CONFIG` → CLI flags |
| **Prompt and live rules** | `conversation_text.rs`, `blyte-agent/src/rules.rs` | Assembles tool reference + optional `process.md` + user/repo `AGENTS.md` (`48,000`-char cap per file, skill blocks stripped); checks file metadata between turns for hot reload |
| **Host shell shortcuts** | `serve.rs`, `session.rs` | `! <cmd>` runs via `sh -c`, streams redacted output, and wakes the model; `!! <cmd>` runs quietly without waking the model; `Ctrl+B` backgrounds live commands |
| **Approvals and YOLO** | `session.rs`, `land.rs`, `requests.rs` | Per-action approvals (`ask`, `ask_publish`, `ask_land`, `ask_mcp_tool`); `--yolo`/`[surface] yolo`/UI toggle auto-approve direct user turns while enforcing `tell` isolation, sandboxes, and sealed checks |
| **Web, Browser, and MCP** | `web_tools.rs`, `browser/`, `mcp/` | SSRF-pinned `web_fetch` (`30 s` / `4 MiB` raw / `48 KiB` extracted) and `web_search`; pure-Rust CDP `browser` with locked profile; stdio/HTTP MCP with OAuth 2.1 PKCE, fingerprinted `.mcp.json` trust, and deferred schema loading via `mcp_load_tools` (`>30` tools or `>48 KiB` schemas; `32`-tool LRU) |
| **Health and re-auth** | `blyte-provider/src/health.rs`, `auth_checks.rs` | Zero-token provider probes + `[[surface.auth_checks]]` (`GET /api/health/provider`, 60 s cache) + async `POST /api/health/provider/reauth` |
| **Direct edits** | `direct_edit.rs` | Scoped edits ≤3 files (`edit-start`/`edit-finish`) in `.wt/<id>` behind the sealed gate |

## Turn loop, sealed gate, and context folding

```mermaid
sequenceDiagram
    participant R as Runner
    participant C as ContextStrategy
    participant P as Provider
    participant T as Tools (redacted)
    participant G as Sealed Gate
    R->>R: Build constant system prompt & checkpoint
    loop Each turn (while within budgets)
        R->>C: build(history)
        C-->>R: append-only messages
        R->>P: complete / complete_streaming
        P-->>R: text and/or tool calls + usage
        alt Has tool calls
            R->>T: Execute in order (bounded + redacted)
            T-->>R: Results appended to history
        else No tool calls (model stopped)
            R->>G: Acquire flock slot -> run gate steps
            alt All steps pass
                G-->>R: Outcome: verified
            else Any step fails
                G-->>R: Redacted failures (+ rollback if enabled)
            end
        end
    end
```

- **Prompt-cache-friendly turns:** The system prompt is built once and stays constant. `Folded` keeps `[system] [task] [digest 1..k] [verbatim tail]` strictly append-only, folding the older half into deterministic one-line digests without splitting call/result pairs once the tail crosses the fold budget: default `min(200_000, context_window * 3 / 4)` (`150,000` for 200k models, `96,000` for 128k models).
- **Loop safeguards:**
  - `MAX_TOKENS` / `length` / `incomplete` truncated replies **preserve prose** and nudge the model to continue when no tool calls were cut off; if tool calls were truncated, those calls are skipped and the model is nudged to split into smaller steps (`truncated_turns`).
  - Repeated identical `read`/`grep`/`glob` calls between workspace edits trigger a warning at `READ_LOOP_WARN = 20` on **research runs** and stop at `READ_LOOP_LIMIT = 30` (`read_loop`), resetting on context folds.
  - Transient `408`/`429`/`5xx`/`529` responses retry up to 6× (`2, 4, 8, 16, 32, 60` s ±15% jitter, honoring `Retry-After` up to `120 s`), while auth and quota errors fail immediately.
- **Sealed gate (`gate_slots.rs`):** Runs outside model tools. Attempt 1 runs every line/step; retries run previously failing steps first. `[dispatch] comments` defaults to `"review"` (flagging added non-doc comments during review rather than failing the gate unless set to `"gate"`). Parallel dispatches share machine-wide `flock` slots (`BLYTE_GATE_SLOT_DIR`, default `$TMPDIR/blyte-gate-slots`, `BLYTE_GATE_SLOTS` default `max(1, cpus / 8)`, `__BLYTE_IN_GATE=1` prevents nested deadlock). Single-shot runs roll back failed trees (`git reset --hard && git clean -fd`); dispatches keep rollback off for incremental commits.

## Tools and persistent shell

| Tool | Scope | Implementation and bounds |
|---|---|---|
| `read` / `write` / `edit` | All runs | Via `Fs`; `read` has no per-line clipping, bounded by `2,000` lines and `MAX_OUTPUT_CHARS = 60,000`; `edit` requires a unique exact match |
| `bash` | All runs | Persistent `bash -l` user session (`cd`/`export` carry over); 5 min timeout, no per-line clipping, bounded by `MAX_OUTPUT_CHARS = 60,000` and `400`-line head/tail distillation when over 60k chars; separate harness subshell runs gates and probes |
| `grep` / `glob` | All runs | In-process `ripgrep`/`ignore` locally (container fallback `rg`/`grep`/`git ls-files`); `500` max matches (reporting total cut), `1,500`-char match-centered `grep` line excerpts |
| `report_issue` | Unattended implementer & research runs | Non-blocking friction reporter (`task`, `environment`, `tool`, `gate`) written redacted to `$XDG_STATE_HOME/blyte/issues.jsonl` |
| `blyte`, `surfaces`, `tell`, `publish`, `land`, `update_summary` | Surface only | Host orchestration, inter-surface messaging, PR publishing, gated squash-merge landing, and rolling inspector summary |
| `web_fetch`, `web_search`, `browser`, `mcp_load_tools` + MCP tools | Surface user turns only | SSRF-checked web access, pure-Rust CDP browser automation, and deferred/approved MCP integrations |

`PersistentShell` uses nonce-delimited heredocs with byte-counted headers (`__BLYTE_<id>__ <exit> <out> <err>`) and scratch files to preserve binary output and recover output on timeout. Every tool result is capped at `60,000` characters (keeping head and tail) and scrubbed by `redact.rs`.

## Dispatch lifecycle and artifacts

```mermaid
flowchart LR
    o["Surface / Harness"] -->|"blyte dispatch T1"| d["dispatch"]
    d --> wt[".wt/T1 (branch wip/T1)"]
    d --> child["Child blyte: sandbox + sealed gate + report"]
    child --> art[".wt/T1.{start.json,task.md,log,report.json,checks.json}"]
    art --> rev["review -> combine (blyte/<req>) -> publish -> land"]
    rev -->|"clean_after_land"| cln["Remove combine & merged worktrees + prune"]
```

- **Repository artifacts (`.wt/`):** `.wt/<id>.start.json`, `.wt/<id>.task.md`, `.wt/<id>.json`, `.wt/<id>.report.json`, `.wt/<id>.log`, `.wt/<id>.checks.json`, `.wt/<id>.model-review.json`, `.wt/<id>.verdict.json`, and combined records in `.wt/combined/`.
- **Machine state (`$BLYTE_STATE_DIR`):** Surface transcripts, runtime logs, active surface registry, non-git snapshots, `usage.jsonl` (spend log for `blyte cost` and `/usage`), `issues.jsonl`, and `browser-profile/`.
- **Post-land cleanup:** After `land` squash-merges and fast-forwards the default branch, `clean_after_land` removes `.wt/combine-<request>`, `blyte/<request>`, and merged `.wt/<id>` / `wip/<id>` worktrees and branches (skipping active PIDs) and prunes git worktree metadata.

## Design principles and parked trade-offs

Blyte is built around eight core rules detailed in the full [Manifesto](https://github.com/dnf0/blyte/blob/main/MANIFESTO.md) and the single-loop implementer decision record ([ADR 0003](https://github.com/dnf0/blyte/blob/main/docs/adr/0003-one-loop-implementer.md)):

1. **The model does the work; the harness decides the bill.** Get out of the model's way instead of wasting its turns.
2. **The turn is the unit of cost.** Every turn re-sends the prompt; design tools (`read` whole files, multi-step gate reports) to save turns.
3. **The environment decides truth.** Done means the sealed verification gate exits `0`, never model confidence.
4. **Every feature earns its place, or it is deleted.** Plausible mechanisms that do not win in paired runs are removed.
5. **Mechanical beats clever.** Deterministic folding digests and fixed output bounds beat LLM summaries and complex recovery tools.
6. **Harness time rounds to zero.** Persistent shells and in-process search eliminate local tool overhead.
7. **Separate the work from the steering.** Keep `blyte-agent` thin and offline while `blyte-cli` handles conversation, integrations, review, and landing.
8. **Measure what you claim.** Only same-model, paired evaluations in `blyte-eval` count as evidence.

### Deliberately parked trade-offs

- **Shared Cargo `target/` across worktrees:** Parked because sharing one target directory creates Cargo lock contention across parallel dispatches and requires wider sandbox write grants; per-repo `.wt/` caches, automatic `sccache` wrapping, and `blyte clean --caches` cover current needs.
- **Custom documentation domain:** GitHub Pages serves the site reliably with stable URLs tied to the repository.
- **DCO / CLA process:** Apache-2.0 section 5 already governs contributions without extra ceremony.

### Release history and contributing

- **Release notes:** See [`CHANGELOG.md`](https://github.com/dnf0/blyte/blob/main/CHANGELOG.md) and [GitHub Releases](https://github.com/dnf0/blyte/releases).
- **Contributing:** See [`CONTRIBUTING.md`](https://github.com/dnf0/blyte/blob/main/CONTRIBUTING.md) for local setup, CI checks, and PR guidelines.
