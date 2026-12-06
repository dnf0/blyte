# Roadmap

What is planned next for blyte, what has shipped through `v0.119.0`, and what is parked. Full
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

## Shipped (through v0.119.0)

Major milestones delivered in recent releases (see `CHANGELOG.md` for version-by-version details):

- **YOLO mode with hard safety invariants:** opt-in `--yolo`, `[surface] yolo = true`, and a
  top-bar UI toggle auto-approve direct user turns (unsandboxed commands, writes, MCP tools,
  `publish`, and `land`) while preserving `tell` isolation, OS sandboxes, sealed gates,
  `land_check`, and secret redaction.
- **3-layer configuration and `--config`:** layered TOML merging (`~/.config/blyte/config.toml` →
  optional `<repo>/blyte.toml` → `--config` / `BLYTE_CONFIG` → CLI flags), preserved across
  detach and live reload.
- **Opt-in dispatch time/turn budgets:** `max_seconds` and `max_turns` are opt-in (unlimited by
  default) on dispatches so complex runs are not cut short prematurely while `max_cost` remains
  enforced.
- **Surface ergonomics and onboarding:** `Escape`-to-cancel for active model turns and `!` host
  commands, `!! <cmd>` quiet host shell mode, `Cmd+Shift+F` / `Ctrl+Shift+F` chat history search,
  an interactive **Welcome to blyte** UI tour (`?` button and palette entry), live `AGENTS.md`
  reload between turns, and a top-bar version pill shown only when an update is available.
- **Streamlined init, publish, and review:** `blyte init` auto-detection of `[surface] land_check`,
  on-demand `combine` inside `publish` (plus updating existing open PRs on republish), clearer
  publish waiting states and comment-mode hints, and expanded `blyte review` output.
- **Modular web surface and live SSE streaming:** dependency-free modular UI under
  `crates/blyte-cli/assets/surface/*.js` (`state`, `chat`, `review`, `map`, `mcp`, `palette`,
  `tour`, `boot`), end-to-end token-by-token SSE streaming (`/api/session/stream`), live `Runs`
  pane, context-window popover with `Reset context`, and Review card metadata.
- **Detached surfaces and graceful live reload:** detached-by-default surface launcher (`setsid`,
  `--foreground`, `--new`, resume/open/stop picker), clean shutdown (`blyte stop`), binary
  fingerprint staleness detection, and in-place reload (`blyte reload`, `blyte rebuild --reload`).
- **MCP integrations with OAuth 2.1 PKCE and deferred loading:** user (`~/.config/blyte/mcp.json`)
  and fingerprinted project (`.mcp.json`) servers over stdio and Streamable HTTP, OAuth 2.1 PKCE
  (`blyte mcp auth|logout`), per-server and per-tool approval policies, deferred schema loading
  (`mcp_load_tools`), and the **Integrations** drawer with Notion and Slack presets.
- **Built-in surface web tools with SSRF protections:** `web_fetch` and `web_search` on surface
  user turns (`[surface] web = true`, disabled on `tell` turns and never exposed to implementers),
  with HTTPS-only, DNS/redirect IP checks, size/time bounds, and secret redaction.
- **Vertex AI explicit context caching and non-LLM health probes:** Vertex `cachedContents`
  caching, background ADC token refresh, zero-token provider probes (`GET /api/health/provider`),
  custom CLI auth checks (`[[surface.auth_checks]]` and `~/.config/blyte/auth-checks.toml`), and
  one-click re-authentication.
- **Direct edits, secret redaction, and post-land cleanup:** gated 3-file direct edits in isolated
  worktrees, known/encoded/opaque secret redaction, automatic post-land worktree and branch
  cleanup (`clean_after_land`), `blyte clean --caches`, multi-surface `blyte tell`, non-git folder
  snapshots with `blyte undo`, terminal mode (`blyte --terminal`), and automated crates.io and
  GitHub Pages publishing.

## Parked

- **Shared Cargo build directory across worktrees:** skipped for now because sharing a single
  target directory introduces Cargo lock contention across parallel dispatches and requires wider
  sandbox write allowances; per-repo `.wt/` caches and `blyte clean --caches` cover current needs.
- **Custom documentation domain:** GitHub Pages serves the docs cleanly today; a custom domain
  remains optional to keep URLs stable if the repository ever moves.
- **Contributor agreement / DCO policy:** Apache-2.0 section 5 already covers submitted
  contributions; reconsider a DCO or CLA only if external pull requests become regular.
