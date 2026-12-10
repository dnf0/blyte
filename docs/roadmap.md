# Roadmap

What is planned next for blyte, what has shipped through `v0.154.0`, and what is parked. Full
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

## Shipped (through v0.154.0)

Major milestones delivered in recent releases (see `CHANGELOG.md` for version-by-version details):

- **Rolling surface `Summary` tab (`v0.151`):** per-surface rolling **`Summary`** tab in the
  Inspector (`Summary · Runs · Map · Changes`) backed by the `update_summary` tool and one-click
  `Refresh` (PR #749).
- **Multi-account GitHub support (`v0.153–v0.154`):** automatic per-repo GitHub account selection
  via `[surface] gh_user` and `[surface.gh_users]` owner-to-account mapping in
  `~/.config/blyte/config.toml` (PRs #761, #764).
- **Surface polish, reliability & live reload (`v0.151–v0.154`):** live YOLO toggle persistence
  across reloads, scrollable/expandable approval scripts, per-surface `!` shell history isolation,
  coalesced burst `!` shell follow-ups, automatic pre-`git init` `.wt/surfaces` migration on
  `/reload`, instant `Runs` refresh on dispatch/publish/land, `dispatch_pid` visibility during
  review/fix rounds, and deduplicated combine errors (PRs #751–#766).
- **Live Inspector diffs, queue controls & background `!` shell (`v0.143–v0.150`):** live Inspector
  `Changes (N)` git diff tab (`Alt+1..5`), two-click `×` quick-close on workspace rail rows,
  `Edit`/`Cancel` on queued cards, human-first queue priority, and `Background` (`Ctrl+B`) + `Kill`
  controls on live `!` host shell commands.
- **Harness unhobbling, friction telemetry & low-disk guard (`v0.146–v0.149`):** visible `[budget:]`
  signals on configured unattended implementer/research runs, `report_issue` friction tool logged
  to `$XDG_STATE_HOME/blyte/issues.jsonl` + `blyte issues` CLI, default
  `[dispatch] comments = "review"`, and low-disk build-cache auto-prune guard
  (`BLYTE_MIN_FREE_BYTES` / `BLYTE_MIN_FREE_GIB`).
- **Programmatic parallel plan runner (`v0.144`):** `blyte plan --run <plan.md>` (`--max-parallel`,
  `--dry-run`) executes pending plan tasks wave-by-wave in parallel worktrees with stacked `--base`
  chaining.
- **Composer autocomplete, slash commands & folder creation (`v0.139–v0.143`):** `@` workspace file
  autocomplete, `/` slash commands (`/clear`, `/model`, `/effort`, `/yolo`, `/reload`, `/cost`,
  `/new`, `/shortcuts`), shell-style `Tab` folder completion, and two-click missing-folder creation
  in the inline rail new-surface form.
- **Browser interaction & inline previews (`v0.139–v0.140`):** native CDP `browser` `wait`,
  `upload`, `select`, and `hover` actions plus inline screenshot previews in chat.
- **Built-in pure-Rust CDP browser automation (`v0.130–v0.138`):** zero-Node/Playwright `browser`
  tool (`open`, `snapshot`, `click`, `type`, `press`, `scroll`, `eval`, `console`, `tabs`,
  `network`, `screenshot`, `close`), multimodal PNG vision across all 5 providers, persistent locked
  XDG profile (`~/.local/state/blyte/browser-profile`), animated cursor & `blyte is working here`
  overlay, and **Integrations** toggle (`[surface] browser = true`).
- **0 ms single-tab surface switching & calm workstation UI (`v0.134–v0.138`):** same-origin reverse
  proxy (`/api/proxy/<id>/api/*`), windowed `tail=120` transcript loading + immutable gzipped
  assets, collapsible `SURFACES` workspace rail (`Cmd+\`) and inspector pane (`Cmd+.`), borderless
  prose, `[` / `]` & `Ctrl+Shift+↑/↓` surface cycling, `Cmd+J` jump to waiting, `Cmd+Shift+O` new
  surface, `Cmd+K` resume stopped surfaces, `?` / `Cmd+/` shortcuts modal, queued message `Cancel`,
  and folder-targeted `tell(folder=...)` / `blyte tell --folder <PATH>`.
- **Hardening & provider parity (`v0.125–v0.128`):** 40-item security/reliability hardening pass (no
  unquoted `glob` shell fallback, unpaired `ToolCall` backfill, `FolderLock` Drop unlock,
  `StreamTiming` + `cache_write` + Claude/OpenAI pricing, APFS case-insensitive run-ID protection,
  unread notifications preserved across reloads).
- **Live `!` shell streaming & instant `Escape` cancel (`v0.123`):** `!` / `!!` host shell commands
  stream redacted stdout/stderr live over SSE (`/api/session/stream`), `Escape` aborts in-flight
  provider HTTP calls and retry sleeps in `< 200 ms`, and duplicate combine-ready publish notices
  are silenced when a request is already published.
- **Unhobble pass, stacked-base combine & away-only notifications (`v0.122`):** preserves prose on
  `MAX_TOKENS` cutoffs, resets `READ_LOOP_LIMIT` on fold, preserves multi-line user instructions in
  fold digests, adds capped-of-total notices for `glob`/`grep` (500 matches), raises Anthropic
  default `max_tokens` to 64k, unifies `408`/`429`/`500`/`529` retries with `Retry-After` and
  jitter, adds Ollama NDJSON streaming, preserves MCP `structured_content` with 120s default
  `tools/call` timeout, switches `!shell` to head+tail 48–128 KiB, raises `web_fetch` to 4 MiB raw
  / 48 KiB text, supports combining stacked and advancing-base runs in `combine`, defaults
  `land_check` to `scripts/land.sh` or `gh pr checks {pr} --watch`, and adds away-only OS desktop
  notifications with a top-bar bell toggle and switcher attention dots.
- **200k default fold budget, 4-way benchmarks & cross-surface MCP sync (`v0.120–v0.121`):** raised
  default `--fold-budget` to `200k` (clamped by context window) backed by 54/54 paired `blyte-eval`
  benchmarks (`docs/benchmarks.md`), removed 500-char per-line tool clipping under 60 KB, added
  file-locked cross-surface `USER` MCP OAuth token sync, GitHub-style green/red Review diffs,
  rendered Markdown in Review details, and fixed Welcome tour spotlight CSS tokens.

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
