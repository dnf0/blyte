# Architecture deep dive

[How it works](how-it-works.md) gives the short version. This page follows a session and a
dispatched run through the `v0.110` codebase: which crate owns what, how the live web surface
streams turns and wires tools, what happens on each turn in the agent loop, how the gate, shell,
and sandbox work, and how `blyte dispatch`, direct edits, and landing sit above it all.

## The crates and their seams

```mermaid
flowchart TB
    subgraph cli["blyte-cli (the binary)"]
        main["main.rs / cli.rs: flags, subcommands"]
        serve["serve + session: live surface HTTP/SSE, detached lifecycle"]
        assets["assets/surface/*.js: modular web UI"]
        web["web_tools: surface web_fetch & web_search"]
        mcp["mcp: stdio/HTTP client, OAuth 2.1, mcp_load_tools"]
        auth["auth_checks: custom CLI health & re-auth"]
        disp["dispatch, direct_edit, review, combine, land, clean"]
        tr["task_runner: headless & implementer runs"]
        cfg["config: blyte.toml & AGENTS.md assembly"]
    end
    subgraph agent["blyte-agent (the loop)"]
        run["run: Runner, streaming hooks, the gate, budgets"]
        ctx["context: Folded (incremental digest cache), Conversational"]
        tools["tools: read write edit bash grep glob + surface adapters"]
        shell["shell: persistent sessions, env filter"]
        redact["redact: known, pattern, encoded & opaque redaction"]
        rules["rules & conversation: AGENTS.md loading & prompt assembly"]
        fs["fs: Local, Container, Session"]
        sb["sandbox: Seatbelt, Landlock"]
        slots["gate_slots"]
    end
    subgraph prov["blyte-provider"]
        reg["registry: model name to provider"]
        p["Gemini/Vertex, Anthropic, OpenAI-compatible, Ollama, ChatGPT"]
        health["health: deterministic non-LLM credential probes"]
        price["pricing"]
    end
    main --> serve & disp & tr
    serve --> assets & web & mcp & auth & cfg
    serve --> run
    tr --> run
    disp -->|"spawns child blyte"| main
    run --> ctx & tools & slots & redact
    tools --> shell & fs & redact
    shell --> sb
    run --> reg
    serve --> health
    reg --> p
```

`blyte-agent` does not know which model it talks to, where commands run, or how the prompt is
shaped. It depends on four core traits (plus optional surface tool hooks for web and MCP), and
`blyte-cli` wires concrete implementations for each:

| trait | what it abstracts | implementations |
|---|---|---|
| `Provider` (`blyte-provider`) | one model call: `complete` and `complete_streaming` | Gemini / Vertex AI, Anthropic, OpenAI-compatible (OpenAI, OpenRouter), Ollama, ChatGPT |
| `Shell` | running a command: `exec` (the harness's own commands) and `exec_user` (the model's `bash`) | `PersistentShell` (local, sandboxed or container), `LocalShell`, `ContainerShell` |
| `Fs` | reading, writing, and resolving files | `LocalFs`, `SessionFs` (through the shell session), `ContainerFs` |
| `ContextStrategy` | turning history into the prompt | `Folded` (default, with incremental digest caching), `Conversational` |

The `Shell` seam ensures the model always sees one `bash` tool whether it runs locally in a
sandbox or inside a container, with no prose wrapper instructions to forget. The environment probe
(`available_binaries`) also runs through the seam, so container runs report what is installed
inside the container rather than on the host.

## The live surface

Bare `blyte` launches a local HTTP server bound to `127.0.0.1` (detached in its own session by
default, with `--foreground` to keep it attached and `--terminal` to use the terminal front end).

### Modular web surface assets

The web UI is embedded in `blyte-cli` from `crates/blyte-cli/assets/surface/` as focused,
dependency-free modules rather than a monolithic script:

- `index.html` and `styles.css` — layout, panes, health banner, and review cards.
- `state.js` — client state store, session/auth headers, and server snapshot hydration.
- `chat.js` — transcript rendering, live SSE streaming updates, composer, attachments, `!` bash
  shortcuts, and context-window popover (`Reset context` divider).
- `review.js` — run inspection, diff/checks/verdict cards, optimistic clearing, `Dismiss`/`Archive`,
  and publish/land approval flows.
- `map.js` — live `Runs` pane and request/worktree topology.
- `mcp.js` — the **Integrations** drawer (Notion/Slack presets, custom HTTP/stdio servers, OAuth
  status polling, trust approval, per-server and per-tool approval controls).
- `palette.js` — keyboard command palette and surface switcher.
- `boot.js` — initialization, health banner polling, and automatic browser reload when `boot_id`
  or binary version changes after `blyte reload`.

### Live SSE streaming (`/api/session/stream`)

While a surface turn is running, the provider streams incremental text deltas via
`Provider::complete_streaming` (supported across Gemini/Vertex, Anthropic, OpenAI/OpenRouter, and
ChatGPT). `serve.rs` fans those events out over Server-Sent Events at `GET /api/session/stream`
(authenticated with the surface session token), so tokens, tool call progress, and turn completion
appear in the browser immediately without polling.

### Rules loading (`AGENTS.md`) and prompt assembly

`blyte-agent/src/rules.rs` and `conversation.rs` assemble the surface conversation model's system
prompt from deterministic sources:

1. The built-in `blyte` tool reference and answer-mode line (person vs. nobody).
2. The built-in default workflow process (`process.md`), unless the repository sets
   `[surface] include_default_process = false` in `blyte.toml`.
3. Personal rules from `$XDG_CONFIG_HOME/blyte/AGENTS.md` (default `~/.config/blyte/AGENTS.md`).
4. Repository rules from `<repo>/AGENTS.md` (falling back to the main checkout's `AGENTS.md` when
   started in a linked git worktree).

Each `AGENTS.md` file is capped at 12,000 characters, and external-harness skill blocks
(`<!-- blyte:default -->` and `<!-- blyte:context -->`) installed by `blyte skill install` are
stripped automatically so blyte runs never read instructions telling them to delegate back to
blyte.

### Surface-only tools: web access, MCP, and direct edits

In addition to the core sandboxed file/search/shell tools and orchestration tools (`blyte`,
`surfaces`, `tell`, `publish`, `land`), the surface conversation model has access to:

- **`web_fetch` and `web_search` (`crates/blyte-cli/src/web_tools.rs`):** enabled by default via
  `[surface] web = true` and live-toggleable from the surface UI. Both enforce HTTPS-only URLs,
  DNS + per-redirect IP SSRF validation, bounded download/output sizes, and secret redaction. They
  are wired only into surface conversations (never dispatched implementers) and are disabled for
  turns initiated by another surface via `tell`.
- **MCP client (`crates/blyte-cli/src/mcp/`):** connects to stdio and Streamable HTTP MCP servers
  (with OAuth 2.1 PKCE discovery/login and fingerprinted `.mcp.json` project trust). Server-level
  approval policies (`read_only`, `auto`, `ask`) and per-tool overrides (`tool_approvals`: `auto`,
  `ask`, `deny`) gate every tool call. When connected servers expose more than 10 tools or more
  than 16 KB of serialized tool schemas, `McpManager` switches to deferred schema loading: the
  model receives a compact catalog and calls `mcp_load_tools` to activate full schemas on demand
  (up to 16 active tools with LRU eviction).
- **Direct edits (`crates/blyte-cli/src/direct_edit.rs`):** for small, focused changes touching up
  to 3 files (`MAX_DIRECT_EDIT_FILES = 3`), the conversation model runs `blyte edit-start` and
  `blyte edit-finish` to apply changes in an isolated `.wt/<id>` worktree on `wip/<id>`, run the
  repository's verification gate, and record the same run artifacts as a dispatch.

### Deterministic non-LLM health checks

`crates/blyte-provider/src/health.rs` and `crates/blyte-cli/src/auth_checks.rs` provide
zero-token, bounded-timeout credential checks exposed at `GET /api/health/provider` (cached for
60 seconds; `?force=1` bypasses the cache):

- **LLM provider probes** inspect local credentials and non-inference auth paths (such as
  `gcloud auth application-default print-access-token` for Vertex AI, `~/.codex/auth.json`
  expiration for ChatGPT, and API key/endpoint configuration for API-key providers) without
  spending inference tokens.
- **Custom CLI auth checks** configured under `[[surface.auth_checks]]` in `blyte.toml` and/or
  `~/.config/blyte/auth-checks.toml` (merged by `name`, repo overriding user) run arbitrary check
  commands via `sh -c` with bounded timeouts and secret-redacted output.
- **One-click re-authentication** (`POST /api/health/provider/reauth`) launches the configured
  recovery or login command asynchronously and invalidates the health cache once complete.

## One run, turn by turn

`Runner::run` (in `crates/blyte-agent/src/run.rs`) executes both surface turns and dispatched
implementer runs. The CLI builds a `Runner` from a provider, shell, file system, context strategy,
budget, and rollback setting, then passes a `State` holding the goal and gate command.

```mermaid
sequenceDiagram
    participant R as Runner
    participant C as ContextStrategy
    participant P as Provider
    participant T as tools
    participant G as gate
    R->>R: system prompt (built once, constant, so it caches)
    R->>R: checkpoint = git rev-parse HEAD
    loop each turn, until a budget runs out
        R->>R: check deadline and cost cap
        R->>C: build(history)
        C-->>R: messages
        R->>P: complete / complete_streaming(system, messages, tool specs)
        P-->>R: text and/or tool calls, usage
        alt the response has tool calls
            R->>T: execute each call, in order
            T-->>R: bounded, redacted results appended to history
        else no tool calls: the model has stopped
            R->>G: run the gate
            alt passed
                G-->>R: verified, the run ends
            else failed
                G-->>R: every failure
                R->>R: rollback to checkpoint (if on)
                R->>R: append redacted failures as an observation, go on
            end
        end
    end
```

Details that matter:

- **The system prompt is built once** and never changes during a run, so every provider's prompt
  cache (including Vertex AI explicit context caching and Anthropic prompt caching) can serve it.
- **No tool calls means "I'm done."** The model has no `finish` tool and cannot self-certify
  completion. When a response has no tool calls, the runtime runs the gate.
- **A truncated reply gets another turn instead of being acted on.** When a reply hits the output
  token limit (`MAX_TOKENS`, `CONTINUATION`, `max_tokens`, `length`, or `incomplete`), its partial
  text and tool calls are discarded, a harness note asks the model to reply more briefly, and
  `truncated_turns` is incremented.
- **A turn's tool calls run in order, and their results come back together.** The history records
  all of a turn's calls first, then all of their results, preserving provider constraints (such as
  Gemini signing only the first call of a parallel batch).
- **Transient provider errors** (burst rate limits, 5xx, dropped connections) are retried up to
  6 times with backoff or the server's retry hint, never past the deadline. Exhausted quotas and
  authentication failures end immediately rather than retrying.
- **Budgets are checked before each turn**: turns, wall-clock time (`--max-seconds`), and cost
  (`--max-cost`, priced from the provider's reported usage). The harness stops cleanly and writes
  its report rather than being killed externally.
- **Empty turns and repeated reads are tracked.** Turns that produce neither text nor tool calls
  are recorded as empty turns. Identical `read`, `grep`, or `glob` calls without an intervening
  workspace change trigger a harness warning from the 3rd repeat on and stop the run as
  `budget_exhausted` (`read_loop: true`) at 30 repeats.

A gated run ends in one of five outcomes: `verified` (the gate passed; the only success),
`gate_failed` (the gate failed `--max-gates` times), `budget_exhausted`, `blocked` (the model says
it cannot go on, the tree is unchanged since the last gate, and the failing steps also fail at the
starting commit), or `error` (provider or environment failure). An ungated run (`--converse`) that
stops by itself ends `finished`.

## The gate

The gate is a harness-owned command, not a tool. The model is told what check decides completion,
but nothing in its tool surface can invoke or bypass `run_gate`.

```mermaid
flowchart TD
    stop["the model stops calling tools"] --> slot{"gate slots on, and not nested?"}
    slot -->|yes| wait["take a machine-wide slot (flock), recording any wait"]
    slot -->|no| steps
    wait --> steps["split the gate into steps: its non-blank lines"]
    steps --> first{"a retry?"}
    first -->|"first attempt"| all["run every step and collect every failure"]
    first -->|retry| failing["run the steps that failed last time first"]
    failing --> still{"any still failing?"}
    still -->|yes| stopnow["stop this attempt and list the steps not re-run"]
    still -->|no| rest["run the other steps"]
    all --> verdict{"all passed?"}
    rest --> verdict
    stopnow --> fail
    verdict -->|yes| ok["verified"]
    verdict -->|no| fail["failures back to the model, rollback if on"]
```

- **Steps.** A multi-line gate is several steps. On the first attempt every step runs so the model
  receives all failures together.
- **Failing first on retries.** Retries run previously failing steps first; if any still fail, the
  attempt stops without re-running slower passing steps and lists which steps were skipped.
- **Gate slots** (`gate_slots.rs`). Parallel dispatches share a pool of machine-wide `flock` slots
  in `$TMPDIR/blyte-gate-slots` (defaulting to a quarter of the machine's CPU cores, minimum 2,
  configurable via `BLYTE_GATE_SLOTS`) so heavy builds and tests do not thrash the machine. Gate
  commands run with `__BLYTE_IN_GATE=1` so nested `blyte` invocations inside a gate never deadlock
  on their parent's slot.
- **Rollback.** With rollback on (the default for direct single-shot runs), a failed gate resets
  the tree to the starting commit (`git reset --hard` and `git clean -fd`). `blyte dispatch` turns
  rollback off so implementers can commit incrementally.
- **Failure is an observation.** Redacted failure output goes back to the model as a user message
  with the rule to fix the change—never the host machine—or report an environment blocker and stop.
- **No gate.** When no gate is configured, the prompt instructs the model to verify its own work
  before stopping.

## Context: what each turn sends

Every turn re-sends the conversation, so prompt layout controls cache hit rates and latency.
`Folded`, the default strategy, keeps the prompt **append-only** so provider prefix caches stay
valid:

```text
[system] [opening: the task] [digest 1] … [digest k] [recent turns, verbatim]
```

When the verbatim tail passes the fold budget (48K tokens by default, 180K for research runs,
estimated as characters ÷ 4), its older half becomes a deterministic harness-written digest (one
line per tool call, cached incrementally so unchanged prefixes are not recomputed). Fold boundaries
are computed greedily from the start of history and never split a tool call from its result, so
every turn reproduces earlier digests byte-for-byte and only appends at the end.

The run report records whether each turn's prompt was strictly appended (`appended`) alongside
fresh vs. cached input tokens so cache misses are visible. `Conversational` sends the full history
unchanged as an uncompacted baseline.

## Core implementer tools

Six synchronous tools, with no background job registry or polling loop—a slow command consumes
wall-clock time rather than extra model turns:

| tool | implementation | bounds |
|---|---|---|
| `read` | through `Fs`, whole file or a line range | 2,000 lines, 2,000 characters a line |
| `write` / `edit` | through `Fs`; `edit` requires a unique exact match | |
| `bash` | the persistent user session (`exec_user`) | 5-minute deadline, 400 lines (head and tail) |
| `grep` | local: in-process with ripgrep's libraries; container: `rg` if present, else `grep -rnIE` | 200 matches; long lines cut to excerpts around up to 5 matches |
| `glob` | local: in-process, respecting `.gitignore`; container: `git ls-files` matched in-process (`pattern`, optional `path` under workspace or read root) | 200 matches |

Every path is resolved against the workspace and protected-path rules first. Every tool result
passes through one bounding step (`tools::execute`, capped at 60K characters) and secret redaction
(`redact.rs`).

## The shell: one long-lived bash per purpose

A `PersistentShell` maintains two `bash -l` sessions:

- the **user** session runs the model's `bash` calls, so `cd` and `export` persist across calls;
- the **harness** session runs blyte's own commands (gate steps, checkpoints, probes), each in a
  subshell so none of them mutate the model's session.

The session protocol (`Session::run`) sends each command as a nonce-delimited heredoc, runs it via
`eval` with stdout/stderr redirected to scratch files, and returns a fixed byte-counted header
(`__BLYTE_<id>__ <exit> <stdout bytes> <stderr bytes>`) followed by exact byte payloads. This
avoids spawning a new login shell per command and returns binary or marker-like output intact. If a
command times out or the shell exits, buffered output is recovered from the scratch files and the
next call transparently starts a fresh session in the workspace root.

When a local session starts:

- **The inherited `PATH` is restored** ahead of macOS `path_helper` reordering.
- **The environment is filtered.** Provider keys, credential-looking variables, URLs with inline
  credentials, and every `BLYTE_*` variable except `BLYTE_SESSION` are withheld. `--pass-env` can
  keep a credential-looking variable but can never pass a provider key or `BLYTE_*` variable.
  Container commands never inherit the host environment.

## The sandbox

Local sessions start under a platform sandbox (`sandbox.rs`):

| | macOS: Seatbelt | Linux: Landlock |
|---|---|---|
| mechanism | `sandbox-exec` with a generated SBPL profile | rules applied in the child before `bash` starts |
| writes | the workspace, the git common directory, temp directories, and standard tool caches (with `PATH`/config/blyte state carved out) | allowlist of workspace, git common directory, temp directories, and cache subtrees |
| reads | everything except credential stores and `.env` files (denied as `file-read-data`, so `stat` still works), plus `--allow-read` grants | allowlist of system directories, workspace, tool caches under `$HOME`, and `--allow-read` |
| `--network=off` | outbound denied; loopback and Unix sockets allowed; Docker sockets denied | outbound TCP denied (Landlock ABI 4, Linux 6.7+) |

Container runs rely on the container's own isolation instead, and `--network=off` is refused there
(configure the container's network directly). See [Security](security.md) for the complete policy.

## Providers

`registry::resolve_provider` maps a model name to an adapter:

- explicit prefix: `anthropic/`, `gemini/`, `vertex/`, `openai/`, `openrouter/`, `ollama/`,
  `chatgpt/`;
- otherwise inferred from model family (`claude…`, `gemini…`, or a `:` tag for Ollama);
- with no model given, credentials in the environment decide.

Each adapter translates the neutral `Request`, `Message`, and `ToolSpec` into its wire format and
supports both blocking (`complete`) and streaming (`complete_streaming`) calls over a pooled
blocking HTTP client (`ureq`, no async runtime). `ToolCall` preserves opaque provider signatures
(required verbatim by Gemini), `Usage` separates cached input from fresh input, and Vertex AI
supports explicit context caching (`cachedContents`) plus background ADC token refresh. See
[Providers](providers.md).

## Dispatch, combine, and post-land cleanup

`blyte dispatch <id> <task>` is how a surface or external harness hands blyte an isolated task
([the workflow](workflow.md)):

```mermaid
flowchart LR
    o["conversation model"] -->|"blyte dispatch T1 task.md"| d["dispatch"]
    d --> start[".wt/T1.start.json (written first)"]
    d --> wt["git worktree .wt/T1 on branch wip/T1"]
    d --> child["child blyte in worktree: dispatch rules, gate, rollback off, report"]
    child --> log[".wt/T1.log and report"]
    child --> sum["JSON summary: outcome, commits, changed files, final message, cost"]
    sum --> o
    log -.->|"blyte status T1"| o
    o -->|"blyte review T1 --diff"| rev["review, combine, publish, land"]
    rev -->|"clean_after_land"| cln["remove combine & merged run worktrees + prune"]
```

- **The gate** comes from `--gate` or `blyte.toml`. A code dispatch with neither is refused; a
  `--research` dispatch uses `test -s report.md`.
- **Defaults:** 300 turns, one hour (30 minutes for `--research`), rollback off. Tasks are wrapped
  in fixed workspace/commit/verification rules.
- **The outcome** mirrors the run report, except a verified code run with no commits becomes
  `no_changes` (exit 4).
- **Parallelism** is one OS process and worktree per task, coordinated by machine-wide gate slots.
- **Post-land cleanup (`clean_after_land`):** once `land` merges a combined request's PR and syncs
  the default branch, blyte automatically removes the `.wt/combine-<request>` worktree and
  `blyte/<request>` branch along with each merged run's `.wt/<id>` worktree and `wip/<id>` branch
  (skipping any worktree still in use by a live process) and runs `git worktree prune`.

## Measuring harness overhead

```bash
cargo run --release -p blyte-agent --example harness_bench
```

measures blyte's own per-command and per-turn overhead locally with no model calls involved.
