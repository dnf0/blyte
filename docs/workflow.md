# Surface & Workflow

Your daily guide to the `blyte` workstation: navigating the two-pane layout, juggling multiple repositories in one tab, running quick shell commands inline, connecting browser and MCP tools, and landing verified pull requests.

Looking for headless CLI runs, task or research templates, or Claude Code / Codex CLI skills? See [Config & Automation](automation.md). For exact CLI flags and TOML keys, see [CLI, Config & Reports](reference/cli.md).

<div class="blyte-demo" data-blyte-demo>
  <div class="blyte-demo-walkthrough">
    <div class="blyte-demo-walkthrough-top">
      <div class="blyte-demo-steps" role="tablist" aria-label="Surface walkthrough steps">
        <button type="button" class="blyte-demo-step-pill is-active" data-demo-step="1" role="tab" aria-selected="true">1. Parallel runs</button>
        <button type="button" class="blyte-demo-step-pill" data-demo-step="2" role="tab" aria-selected="false">2. Inline ! shell</button>
        <button type="button" class="blyte-demo-step-pill" data-demo-step="3" role="tab" aria-selected="false">3. Review diff</button>
        <button type="button" class="blyte-demo-step-pill" data-demo-step="4" role="tab" aria-selected="false">4. Summary &amp; Land</button>
        <button type="button" class="blyte-demo-step-pill" data-demo-step="5" role="tab" aria-selected="false">5. Multi-repo</button>
      </div>
      <div class="blyte-demo-nav">
        <button type="button" class="blyte-demo-nav-btn" data-demo-prev disabled>Prev</button>
        <span class="blyte-demo-step-count" data-demo-step-count>Step 1 of 5</span>
        <button type="button" class="blyte-demo-nav-btn blyte-demo-nav-btn-primary" data-demo-next>Next</button>
      </div>
    </div>
    <div class="blyte-demo-caption" data-demo-caption><strong>Step 1 — Chat &amp; parallel dispatch:</strong> Ask for two independent changes and the model launches disjoint background runs (<code>RATE_LIMIT</code>, <code>DOCS_UPDATE</code>) in isolated worktrees while chat stays unblocked.</div>
  </div>
  <div class="blyte-demo-window" role="region" aria-label="Interactive blyte workstation simulation">
    <div class="blyte-demo-chrome">
      <span class="blyte-demo-dots" aria-hidden="true">
        <span class="blyte-demo-dot blyte-demo-dot-close"></span>
        <span class="blyte-demo-dot blyte-demo-dot-min"></span>
        <span class="blyte-demo-dot blyte-demo-dot-max"></span>
      </span>
      <span class="blyte-demo-url" data-demo-url>localhost:7331/s/acme-api</span>
      <span class="blyte-demo-chrome-hint">Interactive preview · click tabs, repos, or Accept</span>
    </div>
    <div class="blyte-demo-app">
      <aside class="blyte-demo-rail" aria-label="SURFACES rail">
        <div class="blyte-demo-rail-head">
          <span class="blyte-demo-rail-title">SURFACES</span>
          <span class="blyte-demo-rail-plus" aria-hidden="true">+</span>
        </div>
        <div class="blyte-demo-rail-list" data-demo-rail-list>
          <button type="button" class="blyte-demo-rail-item is-active" data-demo-repo="acme-api" aria-current="true">
            <span class="blyte-demo-rail-top">
              <span class="blyte-demo-status-dot is-running" aria-hidden="true"></span>
              <span class="blyte-demo-rail-name">acme-api</span>
            </span>
            <span class="blyte-demo-rail-branch">feat/rate-limit</span>
          </button>
          <button type="button" class="blyte-demo-rail-item" data-demo-repo="acme-web">
            <span class="blyte-demo-rail-top">
              <span class="blyte-demo-status-dot is-waiting" aria-hidden="true"></span>
              <span class="blyte-demo-rail-name">acme-web</span>
            </span>
            <span class="blyte-demo-rail-branch">feat/checkout-ui</span>
          </button>
          <button type="button" class="blyte-demo-rail-item" data-demo-repo="docs-site">
            <span class="blyte-demo-rail-top">
              <span class="blyte-demo-status-dot" aria-hidden="true"></span>
              <span class="blyte-demo-rail-name">docs-site</span>
            </span>
            <span class="blyte-demo-rail-branch">main</span>
          </button>
        </div>
      </aside>
      <div class="blyte-demo-shell">
        <header class="blyte-demo-bar">
          <div class="blyte-demo-bar-left">
            <span class="blyte-demo-brand">
              <svg viewBox="0 0 100 100" width="16" height="16" aria-hidden="true">
                <rect class="m-i" x="10" y="10" width="24" height="24" rx="3"/>
                <rect class="m-i" x="38" y="10" width="24" height="24" rx="3"/>
                <rect class="m-i" x="66" y="10" width="24" height="24" rx="3"/>
                <rect class="m-i" x="10" y="38" width="24" height="24" rx="3"/>
                <rect class="m-s" x="38" y="38" width="24" height="24" rx="3"/>
                <rect class="m-r" x="66" y="38" width="24" height="24" rx="3"/>
                <rect class="m-i" x="10" y="66" width="24" height="24" rx="3"/>
                <rect class="m-r" x="38" y="66" width="24" height="24" rx="3"/>
                <rect class="m-r" x="66" y="66" width="24" height="24" rx="3"/>
              </svg>
              <span class="blyte-demo-brand-word">blyte</span>
            </span>
            <span class="blyte-demo-repo-pill" data-demo-active-repo>acme-api</span>
            <span class="blyte-demo-branch" data-demo-active-branch>feat/rate-limit</span>
          </div>
          <div class="blyte-demo-bar-right">
            <span class="blyte-demo-ctx" title="Context window usage">
              <svg viewBox="0 0 20 20" width="14" height="14" aria-hidden="true">
                <circle class="blyte-demo-ctx-track" cx="10" cy="10" r="7" fill="none" stroke-width="2.5"></circle>
                <circle class="blyte-demo-ctx-fill" data-demo-ctx-fill cx="10" cy="10" r="7" fill="none" stroke-width="2.5" stroke-dasharray="43.982" stroke-dashoffset="36.065" transform="rotate(-90 10 10)"></circle>
              </svg>
              <span data-demo-ctx-text>18%</span>
            </span>
            <span class="blyte-demo-chip">gemini-4-neon</span>
            <span class="blyte-demo-chip">medium</span>
            <button type="button" class="blyte-demo-chip blyte-demo-chip-btn" data-demo-integrations aria-expanded="false">Integrations <span class="blyte-demo-badge">2</span></button>
            <button type="button" class="blyte-demo-yolo" data-demo-yolo data-yolo="off" aria-pressed="false">YOLO</button>
          </div>
          <div class="blyte-demo-popover" data-demo-integrations-popover hidden>
            <span class="blyte-demo-popover-title">Connected integrations</span>
            <div class="blyte-demo-popover-row"><span>Web search &amp; fetch</span><span class="blyte-demo-pill-on">on</span></div>
            <div class="blyte-demo-popover-row"><span>Chrome browser</span><span class="blyte-demo-pill-on">on</span></div>
            <div class="blyte-demo-popover-row"><span>Notion · Slack MCP</span><span class="blyte-demo-pill-muted">preset</span></div>
          </div>
        </header>
        <div class="blyte-demo-workspace">
          <section class="blyte-demo-main" aria-label="Main workspace pane">
            <div class="blyte-demo-pane-head">
              <div class="blyte-demo-tabs" role="tablist" aria-label="Main workspace views">
                <button type="button" class="blyte-demo-tab is-active" data-demo-main-tab="design" role="tab" aria-selected="true">Design</button>
                <button type="button" class="blyte-demo-tab has-alert" data-demo-main-tab="review" role="tab" aria-selected="false">Review (1)</button>
                <button type="button" class="blyte-demo-tab" data-demo-main-tab="activity" role="tab" aria-selected="false">Activity</button>
              </div>
            </div>
            <div class="blyte-demo-main-body" data-demo-main-body>
              <div class="blyte-demo-msg blyte-demo-msg-user">
                <div class="blyte-demo-msg-head">
                  <span class="blyte-demo-msg-role">you</span>
                  <span>09:41</span>
                </div>
                <p class="blyte-demo-msg-text">Add per-IP sliding-window rate limiting to <code>/v1/events</code> and update the API reference docs.</p>
              </div>
              <div class="blyte-demo-msg">
                <div class="blyte-demo-msg-head">
                  <span class="blyte-demo-msg-role is-model">blyte · gemini-4-neon</span>
                  <span>09:41</span>
                </div>
                <p class="blyte-demo-msg-text">Starting 2 disjoint background runs in isolated worktrees while keeping this chat unblocked:</p>
                <div class="blyte-demo-dispatch-row">
                  <span class="blyte-demo-run-pill is-running">RATE_LIMIT · turn 4/6</span>
                  <span class="blyte-demo-run-pill is-running">DOCS_UPDATE · turn 2/4</span>
                </div>
              </div>
            </div>
            <form class="blyte-demo-composer" data-demo-composer>
              <div class="blyte-demo-composer-row">
                <input type="text" class="blyte-demo-input" data-demo-input placeholder="Message acme-api or run ! command..." autocomplete="off" aria-label="Simulated composer input">
                <button type="submit" class="blyte-demo-send">Send</button>
              </div>
              <div class="blyte-demo-composer-hint">! shell · !! quiet · @ file · / cmds</div>
            </form>
          </section>
          <aside class="blyte-demo-inspector" aria-label="Inspector pane">
            <div class="blyte-demo-pane-head">
              <div class="blyte-demo-tabs" role="tablist" aria-label="Inspector views">
                <button type="button" class="blyte-demo-tab" data-demo-inspector-tab="summary" role="tab" aria-selected="false">Summary</button>
                <button type="button" class="blyte-demo-tab is-active" data-demo-inspector-tab="runs" role="tab" aria-selected="true">Runs</button>
                <button type="button" class="blyte-demo-tab" data-demo-inspector-tab="map" role="tab" aria-selected="false">Map</button>
                <button type="button" class="blyte-demo-tab" data-demo-inspector-tab="changes" role="tab" aria-selected="false">Changes (2)</button>
              </div>
            </div>
            <div class="blyte-demo-inspector-body" data-demo-inspector-body>
              <div class="blyte-demo-card">
                <div class="blyte-demo-card-head">
                  <span class="blyte-demo-card-title">RATE_LIMIT</span>
                  <span class="blyte-demo-pill-muted">running</span>
                </div>
                <div class="blyte-demo-progress"><div class="blyte-demo-progress-bar" style="width:68%"></div></div>
                <span class="blyte-demo-meta">turn 4/6 · editing src/middleware/rate_limit.rs</span>
              </div>
              <div class="blyte-demo-card">
                <div class="blyte-demo-card-head">
                  <span class="blyte-demo-card-title">DOCS_UPDATE</span>
                  <span class="blyte-demo-pill-muted">running</span>
                </div>
                <div class="blyte-demo-progress"><div class="blyte-demo-progress-bar" style="width:45%"></div></div>
                <span class="blyte-demo-meta">turn 2/4 · updating docs/api.md</span>
              </div>
              <div class="blyte-demo-card">
                <div class="blyte-demo-card-head">
                  <span class="blyte-demo-section-label">Active Request</span>
                  <span class="blyte-demo-meta">blyte/rate-limit</span>
                </div>
                <span class="blyte-demo-meta">Disjoint file scopes · 0 merge conflicts</span>
              </div>
            </div>
          </aside>
        </div>
      </div>
    </div>
  </div>
</div>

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

Across the top bar you'll find the model and thinking-effort picker, a context ring (showing active tokens, cache hit rate, and a **Reset context** button that keeps your scrollback), the `N running` pill, the **Integrations** drawer, and `/usage` for spend history. Right next to **Attach** in the composer footer sits the clickable permission mode pill (`Ask` / `Trusted` / `Auto`).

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
- **`/` slash commands:** Type `/` for quick session actions: `/clear`, `/model`, `/effort`, `/mode`, `/yolo`, `/reload`, `/cost`, `/new`, and `/shortcuts`.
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

### Permission modes (Ask / Trusted / Auto)

Switch permission modes anytime via the clickable pill next to **Attach** in the composer footer, `Shift+Tab` while focused in the composer, `/mode [ask|trusted|auto]`, `Cmd+K` → **Cycle permission mode**, `--mode <ask|trusted|auto>`, or `[surface] permission_mode`. (`--yolo`, `[surface] yolo = true`, and `/yolo` remain available as aliases for `auto`.)

| Mode | Behavior on your direct turns |
|---|---|
| **`Ask`** *(default)* | Prompts before unsandboxed shell commands, writes, mutating MCP tools, `publish` (when set to `"ask"`), and `land` |
| **`Trusted`** | Auto-approves workspace writes, repo commands, and read-only tools; still asks before `publish`, `land`, and risky actions |
| **`Auto`** *(YOLO)* | Auto-approves unsandboxed shell commands, writes, MCP tool calls, `publish`, and `land` |
| **Always protected (all modes)** | Peer `tell` messages stay restricted; background implementers remain sandboxed in isolated worktrees; sealed verification gates and `[surface] land_check` still run and abort on failure; secret redaction and SSRF checks stay active |

See [Security](security.md#surface-approvals-tell-isolation-and-permission-modes) for the full boundary breakdown.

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
| `Shift+Tab` | Cycle permission mode (`Ask` → `Trusted` → `Auto`) in the composer |
| `?` or `Cmd+/` | Open the keyboard shortcuts modal |
| `Enter` / `Shift+Enter` / `Ctrl+Enter` | Send message / newline / interrupt active turn and send |
| `Ctrl+B` | Move a running `!` shell command to the background |
| `Escape` | Close modal or cancel an active turn or `!` command |
