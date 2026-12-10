# Getting started

Install `blyte`, add a provider credential, generate `blyte.toml`, and ship your first verified change.

In a git repository, each delegated run works in an isolated `.wt/<id>` worktree behind your repository's sealed checks. Outside git, `blyte` edits in place with automatic snapshots reversible via `blyte undo`.

## 1. Install

```bash
cargo install blyte --locked
blyte --version
```

Prebuilt binaries (with `.sha256` checksums) are also on [GitHub Releases](https://github.com/dnf0/blyte/releases) for `aarch64-apple-darwin`, `x86_64-apple-darwin`, and `x86_64-unknown-linux-musl`.

- **Upgrade release installs:** `blyte update` (`--check` to inspect, `--rollback` to restore `blyte.prev`; `BLYTE_NO_UPDATE_CHECK=1` disables notices).
- **Rebuild from a local checkout:** `blyte rebuild --reload` reinstalls and gracefully reloads stale surfaces.

## 2. Add credentials

Store your API key in `~/.config/blyte/env` (or `$XDG_CONFIG_HOME/blyte/env`), readable only by you (`0600`):

```bash
mkdir -p ~/.config/blyte
printf 'GEMINI_API_KEY=...\n' > ~/.config/blyte/env
chmod 600 ~/.config/blyte/env
```

Shell exports take precedence; override the path with `BLYTE_ENV_FILE` (or set it empty to disable). Keys are never printed or passed to model shells. Any supported provider works — set a default model with `BLYTE_MODEL` or `-m` / `--model` (see [Providers](providers.md)).

On startup, `blyte` runs deterministic, zero-token health checks against your provider credentials and any custom `[[surface.auth_checks]]` (such as AWS SSO or `gcloud`), surfacing a banner with a one-click **Re-authenticate** action if expired.

## 3. Generate checks (`blyte init`)

```bash
cd your-repo
blyte init
```

`blyte init` inspects `.github/workflows/` (or Cargo, Python, Node, Go, Makefile) and proves each check inside a sandboxed worktree at `HEAD`, writing `[dispatch] gate` to `blyte.toml`.

| Step result | Behavior |
|---|---|
| `passed` | Written to `[dispatch] gate` in `blyte.toml` |
| `left out` | CI-only or missing tool; commented out |
| `failed on HEAD` | Written with a warning (exit `3`); fix before dispatching |

Flags: `--print` (stdout only), `--force` (overwrite), `--no-verify` (skip `HEAD` run). Skip `blyte init` in non-git folders or when using user defaults in `~/.config/blyte/config.toml` (see [Running tasks](usage.md)).

## 4. Launch the live surface

```bash
blyte                 # dedicated app window (default)
blyte --terminal      # same surface in your terminal (/help, /exit)
```

Common flags: `--open-in browser`, `--no-open`, `--port N`, `--name NAME`, `--resume NAME`, `--yolo` (auto-approve surface actions; see [Security](security.md)).

| Area | What's inside |
|---|---|
| **Workspace rail (`Cmd+\`)** | Collapsible `SURFACES` rail for 0 ms single-tab switching across repos, waiting indicators, `×` quick-close, inline `+` new-surface form (`Tab` folder completion & two-click folder creation), and `Reload all stale` |
| **Top bar** | Model & thinking selector, context ring (`% cached`, TTFT, `Reset context`), `N running` pill, **Integrations** drawer, `/usage` |
| **Main pane** | `Design` (borderless SSE chat, `@` file autocomplete, `/` slash commands, inline `!` shell output with `Background`/`Kill`, queued-card `Edit`/`Cancel`, inline browser screenshot previews), `Review` (diffstat/model/cost cards), `Activity` (event feed) |
| **Inspector pane (`Cmd+.`)** | `Summary` (rolling status via `update_summary` with one-click `Refresh`), `Runs` (live log tailing + active PRs/requests), `Map` (`System` / `Data` code map), `Changes (N)` (live working-tree git diff) |

Enabled by default before your first prompt: **`AGENTS.md` rules** (`~/.config/blyte/AGENTS.md` + `<repo>/AGENTS.md`, live-reloaded between turns), **SSRF-safe `web_fetch`/`web_search`**, **built-in pure-Rust CDP `browser` automation** (`[surface] browser = true`, persistent profile, `wait`/`upload`/`select`/`hover`, toggleable in **Integrations**), and **native MCP** (stdio/HTTP, OAuth 2.1 PKCE, one-click Notion/Slack presets).

### Surface keyboard shortcuts

Use `Cmd` on macOS and `Ctrl` on Linux/Windows (except `Ctrl+Shift+↑/↓`, `Ctrl+Enter`, and `Ctrl+B`).

| Shortcut | Action |
|---|---|
| `[` / `]` or `Ctrl+Shift+↑/↓` | Cycle previous / next running surface (0 ms single-tab switch) |
| `Cmd+J` | Jump to next surface waiting on you |
| `Cmd+Shift+O` | Open or start a new surface (`Tab` completes paths; confirm to create missing folders) |
| `Cmd+\` | Toggle `SURFACES` workspace rail |
| `Cmd+.` | Toggle inspector pane (`Summary` / `Runs` / `Map` / `Changes (N)`) |
| `Cmd+K` | Command palette (switch surfaces, resume stopped surfaces, actions) |
| `Cmd+Shift+F` | Search chat history |
| `Alt+1..5` / `Alt+I` | Switch inspector tabs / open **Integrations** drawer |
| `/` | Focus composer (type `/clear`, `/model`, `/effort`, `/yolo`, `/reload`, `/cost`, `/new`, `/shortcuts` for slash commands; `@` for workspace file autocomplete) |
| `?` or `Cmd+/` | Open keyboard shortcuts modal |
| `Ctrl+Enter` | Interrupt active turn & send (`Enter` sends, `Shift+Enter` newline) |
| `Ctrl+B` | Background running `!` shell command so you can keep chatting (`Kill` stops it) |
| `Escape` | Close modal or cancel active turn / `!` command |

### Surface UI tour

New users see a non-blocking welcome prompt on first visit; replay the interactive 7-step spotlight tour anytime via the top-bar menu or `Cmd+K` (`Ctrl+K`) → **Welcome to blyte tour**.

| Step | Component | What it does | Why it exists |
|---|---|---|---|
| 1 | **Composer & shell mode** | Chat with the model, `@` file autocomplete, `/` slash commands, attach files/screenshots, run `! <cmd>` (`Ctrl+B` to background, `!! <cmd>` quietly), `Edit`/`Cancel` queued cards, `Ctrl+Enter` to interrupt & send, `Escape` to stop | Keeps conversation, shell verification, queue control, and fast interrupts in one input |
| 2 | **Context window, Model & Effort** | Click the context ring for tokens, cache hit %, TTFT, or `Reset context` while keeping scrollback; switch model & effort mid-session | Makes prompt health visible while trading speed vs. reasoning depth per turn |
| 3 | **Design, Review & Activity** | Track delegated runs and rolling status across `Summary`/`Runs`/`Map`/`Changes (N)`, inspect Review diffstats with one-click Accept/Redo, and tail live logs | Runs execute in isolated sandboxed worktrees behind sealed gates with rolling summaries, live diffs, and actionable reviews |
| 4 | **Surface Switcher** | Run multiple repos side by side in one tab (`[`/`]`, `Cmd+J`), start/create folders with `Tab` completion, close rows with `×`, resume stopped surfaces via `Cmd+K`, and reload stale surfaces in one click | Coordinates multiple repositories without missing approvals or running outdated binaries |
| 5 | **Integrations** | Connect MCP tools (Notion, Slack, custom) and toggle Web Access & Browser Automation | Keeps external tools isolated to the surface conversation, never exposed to offline worktree runs |
| 6 | **YOLO & safety boundaries** | Opt-in auto-approval for direct user turns (commands, writes, MCP, publish, land) | Removes approval friction in trusted sessions while keeping sealed gates, landing checks, OS sandboxes, and `tell` isolation enforced |
| 7 | **Keyboard shortcuts** | `Cmd+K` Command Palette, `Cmd+Shift+F` chat search, `?` / `Cmd+/` shortcuts modal, `Alt+1..5` inspector switching, `Ctrl+B` background shell | Keeps navigation, history search, and session actions under your fingertips |

## 5. Prompt, review, and land

1. **Ask in `Design`** — small edits (≤3 files) run as scoped direct edits; larger work dispatches to isolated `.wt/<id>` worktrees behind the sealed gate. Prefix `! <cmd>` to run a host shell command and wake the model, or `!! <cmd>` to run quietly without waking it.
2. **Watch & review** — click `N running` to tail live logs. Finished runs land in `Review` with `+N -M` diffstats, model, and USD cost; click `Details` to inspect and `Accept`, `Send back`, `Redo`, or `Hold` (`Undo` outside git).
3. **Publish & land** — accepted runs combine onto `blyte/<request>` and re-run the gate. Push and open a PR from `Requests` or chat (`[surface] publish = "auto"` by default, or `"ask"`). Landing verifies PR state, runs `[surface] land_check`, asks your approval, squash-merges via `gh`, and fast-forwards your local default branch.

## Using blyte under another harness

Use `blyte` as a sealed-gate implementer underneath Claude Code or Codex CLI:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

Flags: `--project` (repo-local), `--model ID` (save `BLYTE_MODEL`), `--no-default`, `--force`, `--no-statusline`, `--no-autocompact`. `blyte update` refreshes unedited skills automatically; remove with `blyte skill uninstall`.

## Next steps

- [The workflow](workflow.md) — daily workstation loop, parallel plans, research runs, multi-surface control.
- [Writing tasks](writing-tasks.md) — sizing work, task files, and research briefs.
- [Running tasks](usage.md) — layered config (`config.toml` / `blyte.toml` / `--config`), MCP CLI, budgets, headless runs.
- [Providers](providers.md) & [Security](security.md) — model routing, caching, sandbox boundaries, YOLO invariants.
