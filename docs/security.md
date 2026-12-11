# Security and the sandbox

`blyte` assumes any command a model chooses can be wrong or prompt-injected, and enforces OS-level sandboxing, secret redaction, SSRF protection, and approval boundaries by default on every host command (`bash` and the gate).

!!! note "What the sandbox protects"
    The sandbox protects **your machine and credentials** from model commands. It does not validate code correctness — always review diffs before landing.

## Threat model and boundary matrix

| Boundary | macOS (Seatbelt) | Linux (Landlock) | Override / invariant |
|---|---|---|---|
| **Filesystem writes** | Workspace, git common dir, temp dirs, tool caches; `PATH`/config/blyte state/git hooks carved out | Allowlist of workspace, git common dir, temp dirs, cache subtrees (`~/.rustup`, `~/go/bin`, `~/.local/bin`, `~/.cargo/bin\|config*\|credentials*\|env*` omitted) | `--sandbox=off` disables; non-git folders edit in place with snapshots |
| **Credential reads** | Denies `file-read-data` (`stat` still works) on `~/.ssh`, `~/.aws`, `~/.azure`, `~/.config/gcloud`, `~/.config/gh`, `~/.config/blyte/env`, surface token dir, `~/.kube`, `~/.gnupg`, `~/.docker/config.json`, `~/.git-credentials`, `~/.netrc`, `~/.pypirc`, cargo creds, `~/.codex`, keychains, browser profiles, and `.env` | Allowlist-only reads (system dirs, workspace, tool caches) omitting all credential stores; fails fast if workspace/granted dir contains a protected path | `--allow-read PATH` grants back (never surface token dir or `~/.config/blyte/env`). Linux shell can read workspace `.env`; `read`/`glob`/`grep` refuse `.env` on both OSes |
| **Environment** | Strips provider keys, `BLYTE_*` (except `BLYTE_SESSION`, `BLYTE_SURFACE_ID`, and `BLYTE_SURFACE_NAME`), AWS profile vars, inline-password URLs, and names containing `TOKEN`, `SECRET(S)`, `PASS(WD\|WORD)`, `KEY`, `CREDENTIAL(S)`, `AUTH`, `COOKIE`, `SESSION` | Same | `--pass-env NAME` keeps credential-like vars (lifting macOS `SSH_AUTH_SOCK` socket deny); never passes provider keys or stripped `BLYTE_*` |
| **Network (`--network=off`)** | Blocks non-local TCP/UDP + Docker sockets (localhost & DNS allowed) | Blocks all TCP `connect()` incl. localhost (kernel 6.7+); UDP/Unix sockets not covered (warned) | Refused if sandbox off/unavailable or `--container`; model API calls unaffected |
| **Sealed gate** | Harness-owned, outside model tools; `--rollback` resets tree on failure | Same | Implementers cannot invoke, alter, or bypass the gate; never overridden by `Trusted` or `Auto` (YOLO) |
| **Secret redaction** | Scrubs known, encoded, line-wrapped, pattern, and opaque assigned secrets from tool results, gate output, logs, and outgoing LLM prompts | Same | Always on (including `Trusted`/`Auto`, browser, web, and MCP outputs) |
| **Surface `tell` turns** | Cannot invoke `web_fetch`/`web_search`, `browser`, `!`/`!!`, `publish`, `land`, MCP approvals, or unsandboxed commands | Same | Hard invariant — enforced in every permission mode (`ask`, `trusted`, `auto`) |

## Filesystem sandbox details

- **Allowed write targets:** Workspace, git common dir (commits in worktrees), `/tmp`, `/var/tmp`, `$TMPDIR`, `/private/var/folders`, `/dev`, and caches (`.cargo`, `.cache`, `.npm`, `Library/Caches`, `.gradle`, `.m2`, `go/pkg`, `.docker/buildx`, `.local`).
- **Carved-out read-only paths on macOS:** `~/.cargo/{bin,config*,credentials*,env*}`, `~/.local/{bin,lib,state/blyte,share/{uv/tools,mise,pipx,keyrings}}`, `~/.gradle/init.d`, `~/.m2/settings.xml`, and dispatch `<git-common-dir>/{hooks,config}`. Tool installs (`cargo install`, `go install`, `uv tool install`, `rustup`) fail inside runs; builds work via writable caches. On Linux, Landlock cannot carve out subpaths inside allowed trees, so `uv/tools`, `mise`, `pipx`, `keyrings`, `gradle/init.d`, `m2/settings.xml`, and git `hooks`/`config` remain writable there.
- **Linux temp/system isolation:** If `/tmp`, `/var/tmp`, or `$TMPDIR` contains a protected path, the run gets a private `TMPDIR`. If a workspace or `--allow-read` path contains a protected path (e.g. `$HOME`), the run refuses to start.

## Secret redaction

Applied to every tool result, gate step, log, and outgoing model request (main model, research claim check, fresh model review), reading known secrets fresh from harness provider keys, withheld env vars, workspace + main-checkout `.env`, and configured MCP secrets/OAuth tokens (`~/.config/blyte/mcp-auth.json`, mode `0600`):

- **Known secrets (≥8 bytes):** Exact `[redacted NAME]` replacement (longest first), plus base64/base64url/hex encodings (and decoded blobs containing the secret) and line-wrapped/indented splits.
- **Unknown high-confidence patterns:** PEM private keys (including truncated), GitHub tokens (`gh[pousr]_`, `github_pat_`), AWS keys (`AKIA`/`ASIA` + 16 chars), provider/API keys (`sk-ant-`, `sk-proj-`, `sk_live_`, `rk_live_`, `sk-` ≥20 chars, Google `AIza`, Slack `xox[baprs]-`), inline URL passwords, `Authorization`/`Proxy-Authorization: Bearer` headers, line-wrapped variants, and base64/hex-encoded blobs (`[redacted encoded secret]`).
- **Opaque assigned secrets:** High-entropy ≥20-char values assigned directly to secret keys (`API_KEY`, `SECRET_KEY`, `ACCESS_TOKEN`, `PRIVATE_KEY`, `CLIENT_SECRET`, `PASSWORD`, `BEARER_TOKEN`, etc.) → `[redacted secret]`, filtering out UUIDs, URLs, commit hashes, paths, and placeholders.
- **Boundaries:** Bare unlabeled unknown tokens outside secret assignments/headers, custom encodings/compression, and short (<8 B known / <20 chars opaque) values are not caught.

## Surface approvals, `tell` isolation, and permission modes

- **Conversation sandbox:** `--converse` / surface `bash` runs sandboxed with `--network=off` by default. `blyte` orchestration tools run on the host in the main checkout so child implementers can start their own sandboxes. Unsandboxed shell commands require explicit approval (or prefix allowlisting in `~/.config/blyte/allow-unsandboxed`, absent by default).
- **Publish and land:** `[surface] publish = "auto"` pushes combined `blyte/<request>` branches and opens PRs (set `"ask"` to prompt first); nothing touches the default branch without `land`, which verifies PR state, runs `[surface] land_check`, asks approval, and squash-merges with `--match-head-commit`.
- **Permission modes (`--mode <ask|trusted|auto>`, `[surface] permission_mode`, composer footer pill, `Shift+Tab`, or `/mode`; `--yolo` / `[surface] yolo = true` / `/yolo` remain backward-compatible aliases for `auto`):**
  - **`ask`** *(default)*: Prompts before unsandboxed commands, writes, mutating MCP tools, `publish` (when set to `"ask"`), and `land`.
  - **`trusted`**: Auto-approves workspace writes, repo commands, and read-only tools on direct user turns while still asking before `publish`, `land`, and risky actions.
  - **`auto`** *(YOLO)*: Auto-approves unsandboxed commands, writes, MCP tools, `publish`, and `land` for **direct user turns only** while still logging and redacting.
  - Four hard invariants always hold across all permission modes:
    1. **`tell` isolation:** Inter-surface `tell` turns never inherit `trusted` or `auto` permissions and always refuse `unsandboxed`, MCP approvals, `publish`, `land`, `!`/`!!`, `browser`, and web tools.
    2. **Sandboxed dispatches:** Implementer and research runs remain sandboxed in isolated worktrees.
    3. **Sealed checks:** Verification gates and `[surface] land_check` always run and abort on failure.
    4. **Secret redaction and SSRF checks:** Remain fully enforced.

## SSRF-safe web tools (`web_fetch` and `web_search`)

Surface-only (`[surface] web = true` default; never exposed to implementers or `tell` turns):

- **Transport and URL rules:** `https://` only; rejects `http://`, `file://`, and embedded `user:pass@` credentials.
- **DNS pinning and redirect validation:** Resolves DNS before connecting and on every redirect (max 5 hops), pinning TCP/TLS to the validated IP to defeat DNS rebinding. Blocks loopback (`127.0.0.0/8`, `::1`), RFC 1918 private nets, link-local & cloud metadata (`169.254.0.0/16`, `fe80::/10`), CGNAT (`100.64.0.0/10`), IPv6 ULA (`fc00::/7`), unspecified/multicast/broadcast/reserved ranges, and unwrapped IPv4-mapped IPv6 (`::ffff:0:0/96`).
- **Bounds and search:** `30 s` timeout, `4 MiB` raw body cap, `48 KiB` extracted text cap; `web_search` uses `BRAVE_SEARCH_API_KEY`, `TAVILY_API_KEY`, or DuckDuckGo HTML over the same SSRF-checked client, then redacts output.

## Built-in Browser (`browser` tool)

Surface-only (`[surface] browser = true` default; toggleable in **Integrations**; never exposed to implementers or `tell` turns):

- **Dedicated locked profile:** Launches a managed Chromium process with its own user-data directory at `~/.local/state/blyte/browser-profile` (or `$XDG_STATE_HOME/blyte/browser-profile`), separate from your personal browser profiles, cookies, and saved passwords. A non-blocking `flock` (`browser-profile.lock`) serializes access and falls back to an isolated ephemeral profile if another surface holds the lock.
- **Surface-only boundary:** Dispatched implementer runs and peer `tell` turns never receive the `browser` tool and cannot read `~/.local/state/blyte` or personal browser profiles under OS sandboxing.
- **Process lifecycle and redaction:** The managed browser starts lazily on first use, shuts down its process group cleanly when closed or when the surface exits, and runs text outputs (`eval`, `console`, `network`, DOM snapshots) through `blyte`'s secret redactor.

## MCP security

- **Project trust (`.mcp.json`):** Repo-defined servers load as `untrusted_project` until explicitly approved (**Trust & Connect**). Approvals fingerprint command, args, env, URL, headers, and overrides in `~/.config/blyte/mcp-trust.json`; any edit invalidates trust.
- **Per-server and per-tool approvals:** Defaults to `read_only` (only `readOnlyHint: true`, non-destructive tools run without asking); supports server policies (`read_only`, `auto`, `ask`) and per-tool `tool_approvals` (`auto`, `ask`, `deny`).
- **Credential secrecy:** MCP headers, stdio env, OAuth `client_secret`, and tokens (`mcp-auth.json`, `0600`) enter the redaction set and are never returned by `/api/mcp/*`.

## Containers, auditing, and reporting

- **Containers (`--container`):** Host sandbox and host env do not apply; isolate container network (`--network none`), mounts, and user directly.
- **Audit trail:** Every `--report` logs `sandbox`, `network`, `allow_read`, `pass_env`, and `withheld_env` (see [Run reports](reference/cli.md#run-reports)).
- **Vulnerability reporting:** See [`SECURITY.md`](https://github.com/dnf0/blyte/blob/main/SECURITY.md).
