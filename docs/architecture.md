# Architecture

Component map, runtime loops, and isolation boundaries of `blyte` (`v0.119.0`). See [How it works](how-it-works.md) for the high-level overview.

## Workspace & trait seams

```mermaid
flowchart TB
    subgraph cli["blyte-cli (binary, surface & orchestration)"]
        main["main / cli: flags & subcommands"]
        serve["serve + session: HTTP/SSE surface, YOLO, !/!!"]
        assets["assets/surface/*.js: modular web UI"]
        ext["web_tools + mcp + auth_checks"]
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

`blyte-agent` stays decoupled from models, execution hosts, and prompt layouts through four core traits:

| Trait | Role | Implementations |
|---|---|---|
| `Provider` | Blocking `complete` and `complete_streaming` over pooled `ureq` (no async runtime) | Gemini / Vertex AI (explicit caching + ADC refresh), Anthropic (prompt caching), OpenAI-compatible (OpenAI, OpenRouter), Ollama, ChatGPT |
| `Shell` | Harness `exec` (subshell) and model `exec_user` (`bash`) + binary probes | `PersistentShell` (local/sandboxed/container), `LocalShell`, `ContainerShell` |
| `Fs` | Workspace-resolved file reads and writes | `LocalFs`, `SessionFs`, `ContainerFs` |
| `ContextStrategy` | History → prompt messages | `Folded` (default, append-only incremental digest), `Conversational` |

## Live surface architecture (`serve.rs` & `session.rs`)

Bare `blyte` runs a local `127.0.0.1` HTTP/SSE server (detached by default; `--terminal` attaches a CLI front end).

| Subsystem | Module(s) | Behavior |
|---|---|---|
| **Web UI** | `assets/surface/{index.html,styles.css}` + `{state,chat,review,map,mcp,palette,tour,boot}.js` | Dependency-free modular UI with guided tour, `Cmd+Shift+F` search, and `Escape` cancel; auto-reloads when `boot_id` or binary changes after `blyte reload` |
| **SSE streaming** | `serve.rs` (`GET /api/session/stream`) | Fans out `Provider::complete_streaming` token deltas, tool progress, and turn completion |
| **Layered config** | `config.rs` | Merges `~/.config/blyte/config.toml` → `<repo>/blyte.toml` → `--config`/`BLYTE_CONFIG` → CLI flags |
| **Prompt & live rules** | `conversation_text.rs`, `blyte-agent/src/rules.rs` | Assembles tool ref + optional `process.md` + user/repo `AGENTS.md` (12K cap, skill blocks stripped); checks `metadata()` mtime/size between turns for hot reload |
| **Host shell shortcuts** | `serve.rs`, `session.rs` | `! <cmd>` runs via `sh -c`, appends redacted output, and wakes model; `!! <cmd>` runs quietly without waking model |
| **Approvals & YOLO** | `session.rs`, `land.rs`, `requests.rs` | Per-action approvals (`ask`, `ask_publish`, `ask_land`, `ask_mcp_tool`); `--yolo`/`[surface] yolo`/UI toggle auto-approve direct user turns while enforcing `tell` isolation, sandboxes, and sealed checks |
| **Web & MCP** | `web_tools.rs`, `mcp/` | SSRF-pinned `web_fetch`/`web_search`; stdio/HTTP MCP with OAuth 2.1 PKCE, fingerprinted `.mcp.json` trust, `read_only`/`auto`/`ask` + per-tool overrides, and deferred schema loading via `mcp_load_tools` (>10 tools or >16 KB; 16-tool LRU) |
| **Health & re-auth** | `blyte-provider/src/health.rs`, `auth_checks.rs` | Zero-token provider probes + `[[surface.auth_checks]]` (`GET /api/health/provider`, 60 s cache) + async `POST /api/health/provider/reauth` |
| **Direct edits** | `direct_edit.rs` | Scoped edits ≤3 files (`edit-start`/`edit-finish`) in `.wt/<id>` behind the sealed gate |

## Turn loop, sealed gate & context folding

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

- **Prompt-cache-friendly turns:** System prompt is built once and stays constant. `Folded` keeps `[system] [task] [digest 1..k] [verbatim tail]` strictly append-only (folding the older half past `48K` tokens, or `180K` in research, without splitting call/result pairs) so prefix caches hit across turns.
- **Safeguards:** Truncated output replies are discarded with a brevity note (`truncated_turns`); repeated identical `read`/`grep`/`glob` calls without workspace edits warn at 3 and stop at 30 (`read_loop`); transient 429/5xx retry up to 6× while auth/quota errors fail immediately.
- **Sealed gate (`gate_slots.rs`):** Runs outside model tools. First attempt runs every line/step; retries run previously failing steps first. Parallel dispatches share machine-wide `flock` slots (`$TMPDIR/blyte-gate-slots`, default `max(2, cores/4)`, `__BLYTE_IN_GATE=1` prevents nested deadlock). Single-shot runs roll back failed trees (`git reset --hard && git clean -fd`); dispatches keep rollback off for incremental commits.

## Tools & persistent shell

| Tool | Scope | Implementation & bounds |
|---|---|---|
| `read` / `write` / `edit` | All runs | Via `Fs`; `read` capped at 2,000 lines & 2,000 chars/line; `edit` requires unique exact match |
| `bash` | All runs | Persistent `bash -l` user session (`cd`/`export` carry over); 5 min timeout, 400-line head/tail; separate harness subshell runs gates/probes |
| `grep` / `glob` | All runs | In-process ripgrep/ignore locally (container fallback `rg`/`grep`/`git ls-files`); 200 matches, 500-char line excerpts |
| `blyte`, `surfaces`, `tell`, `publish`, `land` | Surface only | Host orchestration, inter-surface messaging, PR publishing, gated squash-merge landing |
| `web_fetch`, `web_search`, `mcp_load_tools` + MCP tools | Surface user turns | SSRF-checked web access and deferred/approved MCP integrations |

`PersistentShell` uses nonce-delimited heredocs with byte-counted headers (`__BLYTE_<id>__ <exit> <out> <err>`) and scratch files to preserve binary output and recover output on timeout. Every tool result is capped at 60K chars and scrubbed by `redact.rs`.

## Dispatch lifecycle & artifacts

```mermaid
flowchart LR
    o["Surface / Harness"] -->|"blyte dispatch T1"| d["dispatch"]
    d --> wt[".wt/T1 (branch wip/T1)"]
    d --> child["Child blyte: sandbox + sealed gate + report"]
    child --> art[".wt/T1.{start.json,task.md,log,report.json,checks.json}"]
    art --> rev["review -> combine (blyte/<req>) -> publish -> land"]
    rev -->|"clean_after_land"| cln["Remove combine & merged worktrees + prune"]
```

- **Dispatch defaults:** Unlimited turns and wall-clock time (opt-in via `--max-turns` / `--max-seconds` or `[dispatch]` config), `$25` max cost, rollback off, sealed `[dispatch] gate` (or `test -s report.md` + quote/claim checks for `--research`). Verified code runs with zero commits become `no_changes` (exit `4`).
- **Post-land cleanup:** After `land` squash-merges and fast-forwards the default branch, `clean_after_land` removes `.wt/combine-<request>`, `blyte/<request>`, and merged `.wt/<id>` / `wip/<id>` worktrees/branches (skipping active PIDs) and prunes git worktrees.
- **Local overhead benchmark:** `cargo run --release -p blyte-agent --example harness_bench`.
