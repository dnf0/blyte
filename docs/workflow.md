# Surface & Workflow

Your daily guide to the `blyte` workstation: navigating the two-pane layout, juggling multiple repositories in one tab, running quick shell commands inline, connecting browser and MCP tools, and landing verified pull requests.

Looking for headless CLI runs, task or research templates, or Claude Code / Codex CLI skills? See [Config & Automation](automation.md). For exact CLI flags and TOML keys, see [CLI, Config & Reports](reference/cli.md).

## The two-pane rhythm

Launch `blyte` inside any git repository or plain folder (or pass `--terminal` for the interactive terminal view). On startup, `blyte` checks your provider credentials without spending tokens and surfaces a one-click **Re-authenticate** banner if a login has expired.

The workspace splits into two calm panes:

- **Left — Main workspace:**
  - **Design:** Your live chat with the repo. Replies stream as they arrive, alongside collapsible thinking notes, inline shell output, and browser screenshots.
  - **Review:** Completed background runs with `+N -M` diffstats, model, and USD cost visible up front. Expand **Details** to read the colored diff and decide whether to accept, send back, or redo.
  - **Activity:** Live feed of tool calls and workspace events.
- **Right — Collapsible Inspector (`Cmd+.`):**
  - **Summary:** A rolling status note of where the session stands, with one-click **Refresh**.
  - **Runs:** Live log tailing for active background runs, plus open requests and PRs.
  - **Map:** A navigable `System` and `Data` code map of the repository.
  - **Changes:** Live git diff of your current working tree.

Across the top bar you'll find the model and thinking-effort picker, a context ring (showing active tokens, cache hit rate, and a **Reset context** button that keeps your scrollback), the `N running` pill, the **Integrations** drawer, the YOLO toggle, and `/usage` for spend history.

!!! tip "Interactive welcome tour"
    First-time visitors get a short, non-blocking walkthrough. Replay the 7-step spotlight tour anytime from the top-bar menu or via `Cmd+K` → **Welcome to blyte tour**.

## Juggling multiple repos in one tab

You don't need a separate browser window for every project. Open the collapsible `SURFACES` rail (`Cmd+\`) to keep multiple repositories or folders running side by side inside a single tab:

- **Instant zero-reload switching:** Move between active surfaces with `[` / `]` (or `Ctrl+Shift+↑/↓`), jump straight to the next repo waiting on your input with `Cmd+J`, or search and resume stopped surfaces in the command palette (`Cmd+K`).
- **Open or create folders on the fly:** Press `Cmd+Shift+O` (or click `+` in the rail) and type a path with `Tab` completion. If the folder doesn't exist yet, confirm once to create it and start a fresh surface there. Close surfaces you're done with using `×`.
- **Reload after updates:** When a newer `blyte` binary is installed, click **Reload all** in the rail to restart stale surfaces in place while keeping your conversation history and URL.

## Inline shell (`!` / `!!`) and backgrounding (`Ctrl+B`)

Run quick commands in your repository root directly from the chat composer — no terminal switching required:

- **`! <cmd>`:** Runs in the repo root, streams redacted output live in chat, adds the result to context, and wakes the model so it can respond to what happened.
- **`!! <cmd>`:** Runs quietly for your eyes only without waking the model or spending a turn.
- **Background long commands (`Ctrl+B`):** If a `!` command takes longer than expected, press `Ctrl+B` to move it to the background and keep chatting (click **Kill** anytime to stop it).
- **Queued messages:** Send follow-up thoughts while the model is still working. Queued messages appear as cards with **Edit** and **Cancel** buttons, and your messages always take priority over automated run notifications.

Prefer working entirely in your terminal? Run `blyte --terminal` for the same live session with `/help` and `/exit` (`Ctrl+C` interrupts a running turn or exits when idle).

## Built-in tools and integrations

- **`@` file autocomplete:** Type `@` in the composer to fuzzy-search and attach repository files or screenshots to your message.
- **`/` slash commands:** Type `/` for quick session actions: `/clear`, `/model`, `/effort`, `/yolo`, `/reload`, `/cost`, `/new`, and `/shortcuts`.
- **Live-reloaded `AGENTS.md`:** Personal rules (`~/.config/blyte/AGENTS.md`) and repo rules (`AGENTS.md`, up to `48,000` characters per file) load automatically and hot-reload between turns whenever you edit them — no restart required.
- **Built-in web search and fetch:** Ready out of the box with no API keys required (`web_search` and `web_fetch`). Toggle anytime in **Integrations** (`Alt+I`); never exposed to background implementers or peer `tell` messages.
- **Built-in Chrome `browser`:** Automate web pages, inspect console and network logs, and take screenshots that render inline in chat — powered by a dedicated managed Chrome profile with no Node or Playwright setup. Ask the model to pass `visible: true` whenever you want to watch or sign in manually; logins stay in `blyte`'s isolated profile between runs. See [Built-in Browser isolation](security.md#built-in-browser-browser-tool).
- **Native MCP (Notion, Slack, and custom servers):** Connect one-click **Notion** and **Slack** presets in **Integrations** (`Alt+I`), or register any stdio or HTTP MCP server with [`blyte mcp`](reference/cli.md#blyte-mcp). Read-only tools run smoothly; mutating tools prompt for approval and can remember **Always allow** per tool.

## Reviewing, publishing, and landing

Background runs work in isolated worktrees and cannot push branches or merge PRs. When work finishes, you stay in charge of every step:

1. **Review:** Passed runs appear in **Review** with their diffstat, model, and cost. Expand **Details** to read the diff, then choose **Accept**, **Send back** (with notes), **Redo**, or **Hold**. Outside a git repo, **Undo** restores the pre-run snapshot.
2. **Combine:** Accepted runs belonging to the same request combine automatically onto a single `blyte/<request>` branch and re-run your repo's verification gate on the combined tree.
3. **Publish:** Ask the model to publish (or leave `[surface] publish = "auto"` enabled) to push `blyte/<request>` and open or update a PR via `gh`.
4. **Land:** Say "land it" when you're ready to merge. `blyte` verifies PR state, runs your repo's land check (defaulting automatically to `scripts/land.sh --check {pr}` if present, otherwise `gh pr checks {pr} --watch`), asks your approval, squash-merges via `gh`, fast-forwards your local default branch, and removes the finished worktrees.

### YOLO mode

Enable **YOLO mode** with `--yolo`, `[surface] yolo = true`, or the top-bar toggle when you want a hands-free session without approval prompts.

| Area | In YOLO mode |
|---|---|
| **Auto-approved on your direct turns** | Unsandboxed shell commands, writes, MCP tool calls, `publish`, and `land` |
| **Always protected (never bypassed)** | Peer `tell` messages stay restricted; background implementers remain sandboxed in isolated worktrees; sealed verification gates and `[surface] land_check` still run and abort on failure; secret redaction and SSRF checks stay active |

See [Security](security.md#surface-approvals-tell-isolation-and-yolo-mode) for the full boundary breakdown.

## Keyboard shortcuts

Use `Cmd` on macOS and `Ctrl` on Linux/Windows (except `Ctrl+Shift+↑/↓`, `Ctrl+Enter`, and `Ctrl+B`).

| Shortcut | Action |
|---|---|
| `[` / `]` or `Ctrl+Shift+↑/↓` | Switch to previous / next running surface |
| `Cmd+J` | Jump to the next surface waiting on you |
| `Cmd+Shift+O` | Open or create a surface (`Tab` completes paths) |
| `Cmd+\` | Toggle the `SURFACES` rail |
| `Cmd+.` | Toggle the Inspector pane (`Summary`, `Runs`, `Map`, `Changes`) |
| `Cmd+K` | Open the command palette |
| `Cmd+Shift+F` | Search chat history |
| `Alt+1` .. `Alt+5` | Switch views: `Alt+1` **Design**, `Alt+2` **Review**, `Alt+3` **Activity**, `Alt+4` **Runs**, `Alt+5` **Changes** |
| `Alt+I` | Open the **Integrations** drawer |
| `/` | Focus the composer (or open slash commands) |
| `?` or `Cmd+/` | Open the keyboard shortcuts modal |
| `Enter` / `Shift+Enter` / `Ctrl+Enter` | Send message / newline / interrupt active turn and send |
| `Ctrl+B` | Move a running `!` shell command to the background |
| `Escape` | Close modal or cancel an active turn or `!` command |
