# Roadmap

What is planned next for blyte, what has shipped through `v0.110.0`, and what is parked. Full
release notes for every version live in `CHANGELOG.md`.

## Next

The end-to-end surface loop—plan, dispatch, review, combine, publish, and land—runs daily on
blyte's own repository. Current priorities:

- **Provider auth and multi-provider resilience:** expand proactive non-LLM health probes and
  one-click recovery flows across additional provider backends as new models and auth methods land.
- **Daily self-hosting ergonomics:** tighten multi-run review, long-session navigation, and landing
  workflows as friction surfaces in real use.
- **Surface extensibility:** refine MCP integration UX, deferred tool discovery, and custom auth
  check diagnostics across larger repositories and tool catalogs.

## Shipped (through v0.110.0)

Major milestones delivered in recent releases (see `CHANGELOG.md` for version-by-version details):

- **Modular web surface and live SSE streaming:** refactored the web UI into focused modules under
  `crates/blyte-cli/assets/surface/*.js` (`state.js`, `chat.js`, `review.js`, `map.js`, `mcp.js`,
  `palette.js`, `boot.js`), added end-to-end token-by-token SSE streaming (`/api/session/stream`)
  across Gemini/Vertex, Anthropic, OpenAI/OpenRouter, and ChatGPT, live `Runs` pane, clickable
  context-window popover with `Reset context` divider, auto-responding `!` bash commands, and
  Review card metadata with optimistic clearing.
- **Detached surfaces and graceful live reload:** detached-by-default surface launcher (`setsid`
  with runtime logs in `$XDG_STATE_HOME/blyte/surface/<id>.log`, `--foreground`, `--new`,
  interactive pre-launch resume/open/stop picker), clean shutdown (`blyte stop`, `POST /api/stop`),
  binary fingerprint staleness detection, and graceful in-place reload (`blyte reload`,
  `blyte rebuild --reload`, `POST /api/reload`, automatic browser reload on `boot_id` change).
- **MCP integrations with OAuth 2.1 PKCE, per-tool overrides, and deferred tool loading:** user
  (`~/.config/blyte/mcp.json`) and fingerprinted project (`.mcp.json`) server configuration, stdio
  and Streamable HTTP transports, OAuth 2.1 PKCE browser flow (`blyte mcp auth|logout`),
  per-server (`read_only`, `auto`, `ask`) and per-tool (`tool_approvals`: `auto`, `ask`, `deny`)
  approval policies, deferred schema loading via `mcp_load_tools` for large catalogs, and the web
  surface **Integrations** drawer with Notion and Slack presets.
- **Built-in surface web tools with SSRF protections:** `web_fetch` and `web_search` for surface
  conversations (`[surface] web = true`, live-toggleable, disabled on `tell` turns and never
  exposed to dispatched implementers), enforcing HTTPS-only URLs, DNS and per-redirect IP
  validation, size/time bounds, and secret redaction.
- **Vertex AI explicit context caching and provider performance:** Vertex AI `cachedContents`
  explicit context caching (`BLYTE_VERTEX_EXPLICIT_CACHE`, `BLYTE_VERTEX_CACHE_TTL_SECS`),
  background Vertex ADC token refresh, default-off Gemini thought summaries
  (`BLYTE_GEMINI_THOUGHT_SUMMARIES`), and incremental fold/digest caching.
- **Deterministic non-LLM provider and custom CLI auth health checks:** zero-token provider probes
  (`GET /api/health/provider`), custom CLI auth checks (`[[surface.auth_checks]]` in `blyte.toml`
  and `~/.config/blyte/auth-checks.toml`), surface health banner, and one-click re-authentication
  (`POST /api/health/provider/reauth`).
- **`AGENTS.md` standardisation and configurable default process:** standardised personal
  (`~/.config/blyte/AGENTS.md`) and repository (`AGENTS.md`) rules with automatic skill-block
  stripping, streamlined built-in prompts, and `[surface] include_default_process = false` to omit
  the default workflow process prompt.
- **Direct edits and automatic post-land worktree cleanup:** gated 3-file direct edits in isolated
  worktrees, `Dismiss`/`Archive` review bookkeeping, fresh request IDs after land, automatic
  post-land worktree and branch cleanup (`clean_after_land`), and `blyte clean --caches` for
  reclaiming cached build targets.
- **Extended secret redaction:** known-secret, high-confidence pattern, line-split, encoded
  (base64/base64url/hex), and opaque high-entropy assigned-secret redaction across tool results,
  gate output, logs, and outgoing model requests.
- **Multi-surface coordination, non-git folders, and publishing/landing:** multiple named surfaces
  per machine (`blyte surfaces`, `blyte open`, `blyte tell`), non-git folder snapshots and
  `blyte undo`, full terminal surface (`blyte --terminal`), machine-wide usage reporting, and
  end-to-end `combine` → `publish` → `land`.
- **Open-source release and docs hosting:** public repository at `github.com/dnf0/blyte`, automated
  crates.io publishing, and GitHub Pages documentation at <https://dnf0.github.io/blyte/>.

## Parked

- **Shared Cargo build directory across worktrees:** skipped for now because sharing a single
  target directory introduces Cargo lock contention across parallel dispatches and requires wider
  sandbox write allowances; per-repo `.wt/` caches and `blyte clean --caches` cover current needs.
- **Custom documentation domain:** GitHub Pages serves the docs cleanly today; a custom domain
  remains optional to keep URLs stable if the repository ever moves.
- **Contributor agreement / DCO policy:** Apache-2.0 section 5 already covers submitted
  contributions; reconsider a DCO or CLA only if external pull requests become regular.
