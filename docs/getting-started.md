# Getting started

This guide takes you from a fresh install to your first landed change with `blyte`.

`blyte` runs on macOS and Linux. In a git repository, each delegated task runs in an isolated git worktree under `.wt/<id>` so `blyte` can combine runs, push branches, open pull requests, and land changes cleanly. In an ordinary folder without git, `blyte` edits files in place and keeps a snapshot so you can roll back any run with `blyte undo`.

## 1. Install

Download a prebuilt binary from [GitHub Releases](https://github.com/dnf0/blyte/releases):

- macOS (Apple Silicon): `blyte-aarch64-apple-darwin`
- macOS (Intel): `blyte-x86_64-apple-darwin`
- Linux (x86_64 static musl): `blyte-x86_64-unknown-linux-musl`

Each binary has a matching `.sha256` file. Make the binary executable and place it on your `PATH` as `blyte`.

Or build from source with Cargo:

```bash
cargo install blyte --locked
```

Confirm the install:

```bash
blyte --version
```

To upgrade a release install later, run `blyte update` (`--check` compares versions without replacing the binary; `--rollback` restores `blyte.prev`; set `BLYTE_NO_UPDATE_CHECK=1` to suppress update notices). When hacking on `blyte` from a local checkout, run `blyte rebuild --reload` to reinstall and gracefully reload every stale running surface.

## 2. Add credentials

Store your provider API key in `~/.config/blyte/env` (or `$XDG_CONFIG_HOME/blyte/env` when `XDG_CONFIG_HOME` is set):

```bash
mkdir -p ~/.config/blyte
cat > ~/.config/blyte/env << 'EOF'
GEMINI_API_KEY=...
EOF
chmod 600 ~/.config/blyte/env
```

`blyte` loads this file automatically at startup, with variables already exported in your shell taking precedence. Point `blyte` at a different file with `BLYTE_ENV_FILE`, or set `BLYTE_ENV_FILE=` (empty) to disable file loading.

The file must not be readable by other users. If permissions are wider than `0600`, `blyte` warns and refuses to load it until you run `chmod 600`.

Keys are never printed, are stripped from model shell commands, and are redacted from tool output. See [Security](security.md) for details.

Any supported provider works (`GEMINI_API_KEY`, Vertex AI ADC, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, `OPENROUTER_API_KEY`, Ollama, or ChatGPT OAuth). Pick a default model with `BLYTE_MODEL` or pass `-m` / `--model`. See [Providers](providers.md) for the full list.

On startup, the surface runs non-LLM provider health checks (validating credentials and endpoints without spending tokens) and surfaces an actionable banner with a remediation command if a provider token or a custom CLI session (such as AWS SSO or `gcloud`, configured via `[[surface.auth_checks]]`) has expired.

## 3. Set up checks with `blyte init`

Inside a git repository, generate `blyte.toml`:

```bash
cd your-repo
blyte init
```

`blyte init` inspects `.github/workflows/` if present, or detects standard checks for your toolchain (Makefile targets, Rust, Python, Node, Go). It then creates a temporary worktree at `HEAD` and runs each check inside the sandbox to confirm it works locally.

Each step prints one of three results:

- `passed`: succeeded on `HEAD` and written to `[dispatch] gate` in `blyte.toml`.
- `left out`: could not run locally (for example, a missing tool or CI-only step); recorded as a comment and omitted from the gate.
- `failed on HEAD`: ran and failed on your current commit; written to `blyte.toml` with a warning and exit code `3`. Fix the failure before starting work.

Useful flags:

- `--print`: print the generated `blyte.toml` to stdout without writing it.
- `--force`: overwrite an existing `blyte.toml`.
- `--no-verify`: skip running checks on `HEAD`.

Commit `blyte.toml` or keep it local. Every implementer run must pass `[dispatch] gate` before it finishes.

Working in a plain folder without git? Skip `blyte init` and start `blyte` directly.

## 4. Start the live surface

From your project directory, run:

```bash
blyte
```

`blyte` starts a local server on `127.0.0.1` (choosing a free port by default), prints its URL, and opens the surface in an app window.

Useful flags:

- `--open-in browser`: open in your default browser instead of an app window (`--open-in app` is the default).
- `--no-open`: print the URL without opening a window.
- `--port N`: listen on port `N`.
- `--name NAME`: name this surface (defaults to the folder name).
- `--resume NAME`: resume a stopped surface with its previous transcript (`blyte surfaces --stopped` lists resumable surfaces).

The workstation has a top bar and two panes:

- **Top bar:** Surface Switcher (switch between surfaces, stop any surface, or click `Reload all stale`), model and thinking-effort selectors, clickable context-window ring popover (`% cached`, TTFT latency, and `Reset context`), conditional `N running` pill whenever background runs are active, `Integrations` drawer, and `/usage` spend view.
- **Left pane (Work surface):** `Design` for live SSE-streaming chat, `Review` for finished runs waiting on your decision, and `Activity` for the live event feed.
- **Right pane (System map):** `Runs` for active and finished runs grouped by area, `Requests` for combined branches and pull requests, `System` for the codebase map, and `Data` for data structure references.

Press `Cmd+K` (or `Ctrl+K` on Linux) anywhere in the surface to open the **Command Palette** for switching tabs, models, surfaces, opening run logs, or triggering reloads without leaving the keyboard.

## 5. Rules, web tools, and MCP integrations

Before your first prompt, three workstation defaults are already active:

- **Standard `AGENTS.md` rules:** `blyte` loads your personal rules from `~/.config/blyte/AGENTS.md` (or `$XDG_CONFIG_HOME/blyte/AGENTS.md`) and your repository's `AGENTS.md` automatically.
- **Built-in web tools:** SSRF-safe, zero-key `web_fetch` and `web_search` are enabled out of the box (`[surface] web = true` in `blyte.toml`) and can be toggled from the **Integrations** panel.
- **MCP servers:** Open **Integrations** in the top bar (or use `blyte mcp add`) to connect stdio or Streamable HTTP MCP servers with one-click **Notion** and **Slack** presets, OAuth 2.1 PKCE login, deferred tool schema loading, and per-tool **Always allow** approvals.

## 6. Ask for a change — or run a shell command inline

In `Design`, describe the change you want in plain language:

> Add a `--json` flag to the `notes` export command and tests for empty input.

Press Return to send (`Shift+Return` inserts a newline; `Ctrl+Return` interrupts an active turn). Replies stream live token-by-token over SSE.

Need to run a quick command yourself without leaving chat? Prefix the prompt with `!` (for example, `! git status` or `! cargo test --lib`). `blyte` runs the command directly in your workspace, shows the output inline in chat, adds it to conversation context, and automatically wakes the model to respond.

For documentation or clear edits up to three files, the conversation model edits directly (`blyte edit-start` / `blyte edit-finish`). For larger changes, it writes a task file and dispatches an implementer run into an isolated `.wt/<id>` worktree on `wip/<id>`.

## 7. Watch live run logs

While runs are active, the top bar shows an `N running` pill. Click it — or click `View live log` on any running item in `Runs` — to slide open the **live run log tailing drawer** showing streaming tool calls, gate status, and elapsed time. When the run finishes, a banner links straight to `Review`.

Before a run completes, `blyte` executes the sealed `[dispatch] gate` from `blyte.toml` outside the model's tools. If checks fail, the implementer fixes the failure and tries again within its budget.

## 8. Review the result

Finished runs appear in `Review`, each with a compact header strip showing its diffstat (`+N -M`), model, and USD cost:

- Click `Details` to inspect changed files, the unified diff, and the run report.
- Clean runs show `Accept`.
- Runs with failed checks or review flags show `Accept`, `Send back` (prompts for a one-line note), `Redo`, and `Hold`.
- Research runs show `Read report`, `Mark read`, and `Hold`.

In a plain folder without git, finished runs include an `Undo` button (or run `blyte undo <id>` from the CLI).

## 9. Publish and land

In a git repository, once every run for a request is accepted, `blyte` combines them onto a request branch (`blyte/<request>`) and verifies the combined result against the gate.

Open `Requests` to publish:

1. Click `Push branch` to push the combined branch to your remote.
2. Click `Open pull request` to open the PR (requires `gh`, signed in).

You can also ask the model in `Design` to publish. By default `[surface] publish = "auto"` lets it publish without prompting; set `publish = "ask"` in `blyte.toml` to require approval first.

When the PR is ready to merge, ask the model to land it. Before merging, `blyte`:

1. Verifies the PR is open, not a draft, mergeable, and still at the commit `blyte` pushed.
2. Runs `[surface] land_check` from `blyte.toml` in a temporary detached worktree, if configured.
3. Asks for your explicit approval (landing always requires approval).
4. Squash-merges the PR via `gh` and fast-forwards your local default branch if it is checked out and clean.

## Working in the terminal

Prefer the CLI over a window? Run the same surface in your terminal:

```bash
blyte --terminal
```

Type requests and read replies inline. Two slash commands are built in:

- `/help`: list terminal commands.
- `/exit`: stop the terminal session (`Ctrl-D` also exits).

Approval prompts appear directly in the terminal. If stdin is not interactive (for example, piped input), `blyte` declines approval requests automatically.

## Using blyte under another harness

You can also run `blyte` as a sealed-gate implementer underneath Claude Code or Codex CLI, where that harness leads the conversation and delegates tasks to `blyte dispatch`:

```bash
blyte skill install                    # Claude Code
blyte skill install --harness codex    # Codex CLI (or --harness all)
```

Useful flags for `blyte skill install`:

- `--no-default`: install the skill without making `blyte` the default implementer.
- `--project`: install into the current repository instead of your home directory.
- `--model ID`: save a default implementer model to `~/.config/blyte/env`.
- `--force`: overwrite an existing modified skill file.
- `--no-statusline`: do not configure the Claude Code status line.
- `--no-autocompact`: do not configure the Claude Code auto-compact window.

`blyte update` refreshes unedited installed skills automatically. Remove the integration anytime with `blyte skill uninstall` (pass `--project` or `--harness` to match install flags).

## Next steps

- [The workflow](workflow.md) for the live workstation features, integrations, rules, and multi-surface orchestration.
- [How tasks are written](writing-tasks.md) for scoping direct edits, task files, and research runs.
- [Running tasks](usage.md) for `blyte.toml`, auth checks, MCP CLI, prompt ablation, and single-shot runs.
- [Providers](providers.md) and [Security](security.md) for model routing, caching, and sandbox guarantees.
