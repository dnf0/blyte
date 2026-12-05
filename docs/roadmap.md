# Roadmap

What is planned next for blyte, what is waiting on something, and what is parked. Dated items are
decisions; the evidence behind them is in `docs/evidence.md` and the design plans. Every release
is listed in `CHANGELOG.md`.

## In progress

- **Unknown-secret encoded, line-split, and opaque redaction:** wrapping up extended redaction for
  opaque unknown tokens and encoded/split forms (base64, hex, line-split) without hurting edits or
  quote checks (`docs/security.md`).

## Next

The goal is a surface that does a whole change alone, on Gemini: plan, dispatch, review, publish
and land. The full end-to-end loop is proven on live PRs (#495, #497); next priorities:

- **Finish unknown-secret encoded/line-split/opaque redaction** and verify zero regressions on edits
  and quote checks.
- **Provider auth & multi-provider resilience:** expand proactive health probes and recovery flows
  across remaining provider backends as new models land.
- **Surface polish from daily self-hosting:** tighten remaining multi-run review, landing, and
  long-session ergonomics as friction shows up in real use.

## Done

Kept for about the last four weeks; older items are in `CHANGELOG.md` and the git history.

- **2026-12-04 to 2026-12-05** Major `v0.95–v0.99` wave across build/test speed, prompts,
  bookkeeping, and surface chat/review UX:
  - **~12× faster builds, tests, and landing:** test profile `debug = 0`, LPT parallel test
    scheduling, `nice +10` + bounded `CARGO_BUILD_JOBS` + repo-local `.wt/sccache`, integration
    test consolidation from 327 to 109 binaries, and skipping redundant base/land checks.
  - **Standardized `AGENTS.md` rules and ~65% trimmed prompts** for tighter, lower-latency agent
    runs.
  - **Bookkeeping integrity and automatic post-land worktree cleanup:** `Dismiss` and `Archive`
    controls, automatic cleanup of landed worktrees, and fresh request IDs after land.
  - **Chat latency and UX overhaul:** disabled unused Gemini `includeThoughts`, background Vertex
    ADC token refresh, Vertex AI explicit context caching, incremental fold/digest caching,
    end-to-end live SSE token-by-token streaming, live `Runs` pane, clickable context-window
    popover with `Reset context` divider, auto-responding `!` bash commands, Review card metadata
    with instant optimistic clearing, and the surface provider auth health banner
    (`GET /api/health/provider`).

- **2026-12-02** MCP integrations across CLI and surfaces: user `~/.config/blyte/mcp.json` and
  fingerprinted project `.mcp.json` trust approval, stdio and Streamable HTTP transports, OAuth 2.1
  PKCE browser flow (`blyte mcp auth|logout`), `McpManager` conversation model tool wiring with
  `read_only`/`auto`/`ask` approval policies and secret redaction, authenticated `/api/mcp/*`
  surface HTTP API, and the web surface **Integrations** drawer with Notion and Slack quick-add
  presets.
- **2026-12-01** Detached-by-default surfaces (`setsid` background launcher with runtime logs in
  `$XDG_STATE_HOME/blyte/surface/<id>.log`, `--foreground` escape hatch, `--new`, interactive
  pre-launch resume/open/stop picker on TTY), and clean surface shutdown (`POST /api/stop`,
  `blyte stop [<name-or-id> | --all]`, and the web switcher Stop control). Surface version
  tracking, binary fingerprint staleness detection, and graceful live reload (`POST /api/reload`,
  `blyte reload [<name-or-id> | --all]`, top-bar Reload button, and automatic browser reload on
  `boot_id`/version change). `land` proven end-to-end on live PRs (#495, #497).
- **2026-11-30** High-confidence unknown-secret pattern redaction across tool results, gate output
  and outgoing model requests (`docs/security.md`), and auto-copy on text selection in the web
  surface chat transcript. Blocked runs tell the conversation model why they stopped and the
  process explains how to prepare the environment (#492). README and docs lead with the surface and
  report measured surface outcomes (#487, #491); the surface page shows the blyte tab icon (#490)
  and names work by what it did rather than commit hashes (#488).
- **2026-11-29** Landing from a surface (`land` tool, `[surface] land_check`, approval card and
  default-branch sync), publish in-flight guard, and request-level known-secret redaction on every
  outgoing model request (#471, #476). `blyte --terminal` as a full surface with the terminal as
  its front end (#481). Top-bar alerts naming other waiting surfaces (#483). Machine-wide usage
  page across every surface (#484).
- **2026-11-28** `publish` defaults to `auto` unless `blyte.toml` sets `ask` (#469). Known secrets
  redacted from tool results and gate output (#467). On Linux a run's shell is not granted folders
  that hold credentials: every grant is compared with the protected paths before a profile is
  returned (#462). The surface shows what is waiting on the user, starts in another folder, and
  opens as an app window (#458).
- **2026-11-25 to 2026-11-27** Every `blyte` start is its own surface that owns its runs; a
  machine-wide list of surfaces (`blyte surfaces`, `blyte open`); surfaces message each other with
  `tell` (#425, #427, #429). A surface starts, dispatches, reviews and undoes runs in a folder that
  is not a git repository (#435, #448). A surface can ask to publish with the user's approval, and
  the gaps from the self-hosting trial are closed. Images, files and long text can be dropped into
  the surface (#444); a resumed surface's model remembers the conversation (#454).
- **2026-11-21 to 2026-11-24** Bare `blyte` starts a live surface (#377). The conversation model's
  shell is sandboxed (#382). A request for work is one run by default and blyte combines a
  request's runs (#402). Direct edits for small changes, gated and recorded as a run (#406). The
  check tests only the crates a change affects (#407).
- **2026-11-18 to 2026-11-20** Research reports quote code by reference, state what was read and
  are marked when unverified (#332, #334, #344). The gate fails on comments a run adds (#364); a
  run stops as blocked when the gate cannot run (#362). The default dispatch model is
  `gemini-4-neon` (#365). `blyte mock` replays real runs through the surface (#371).
- **2026-11-04** `blyte skill install` sets Claude Code's auto-compact window to 200k (#324).

## Parked

- **A shared Cargo build directory for worktrees.** Measured 2026-10-01: a warm build is 15 s of a
  gate of about two minutes, which the test run dominates (its two slowest tests were then cut from
  32 s to 1 s each). Worth it only if builds come to dominate; it would need a sandbox allowance,
  and parallel dispatches would queue on cargo's lock.
- **Codex as the planner, step 2.** The blocker (Codex's 5-minute MCP tool timeout) is fixed in
  blyte-eval #93; rerunning the Codex + blyte against Claude Code + blyte comparison is parked
  (2026-10-02): the failures were likely down to the Codex subscription level.

- **Open-sourcing blyte:** done. The repository is public at `github.com/dnf0/blyte` and every release
  publishes the crates to crates.io. `test_public_names` still fails on any internal name
  in the files.
- **Docs hosting:** done. GitHub Pages serves the docs at <https://dnf0.github.io/blyte/>, deployed by a
  workflow on merge to `main`. Still open: a custom domain (about USD 10-50 a year), which would keep
  links stable if the repository moves.
- **Still open now that the repository is public:**
  - Contributions: a DCO sign-off or a CLA. Put off on 2026-11-28: no outside contributions are
    expected, and Apache-2.0 section 5 already puts a submitted contribution under the project's
    licence. Decide when the first outside pull request arrives; a CLA is needed only to keep the
    option of relicensing.
