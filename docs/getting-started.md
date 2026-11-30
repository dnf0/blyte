# Getting started

This guide takes you from a fresh install to a first landed change with `blyte`.

blyte runs on macOS and Linux. In a git repository, each task runs in an isolated git worktree so blyte can combine runs, push branches, open pull requests, and land changes. In an ordinary folder without git, blyte edits files in place and keeps a snapshot so you can undo any run.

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

To upgrade later, run `blyte update`. Pass `--check` to compare your build with the latest release without replacing it, or `--rollback` to restore the previous build (`blyte.prev`). Set `BLYTE_NO_UPDATE_CHECK=1` to turn off update notices.

## 2. Add a model key

Store your provider API key in `~/.config/blyte/env` (or `$XDG_CONFIG_HOME/blyte/env` when `XDG_CONFIG_HOME` is set):

```bash
mkdir -p ~/.config/blyte
cat > ~/.config/blyte/env << 'EOF'
GEMINI_API_KEY=...
EOF
chmod 600 ~/.config/blyte/env
```

blyte loads this file automatically at startup. Any variable already exported in your shell takes precedence. You can point blyte at a different file with `BLYTE_ENV_FILE`, or set `BLYTE_ENV_FILE=` (empty) to turn file loading off.

The file must not be readable by other users. If its permissions are wider than `0600`, blyte warns and refuses to load it until you run `chmod 600`.

Keys are never printed by blyte. Credential-like environment variables are stripped from commands the agent runs and redacted from tool output. See [Security](security.md) for the details.

You can use any supported provider key (`GEMINI_API_KEY`, `ANTHROPIC_API_KEY`, `OPENAI_API_KEY`, and others). To choose a model, set `BLYTE_MODEL` in `~/.config/blyte/env` or your shell, or pass `-m` / `--model` on the command line. See [Providers](providers.md) for the full list of providers and model names.

## 3. Set up checks with `blyte init`

Inside a git repository (for example `alpha`), generate `blyte.toml`:

```bash
cd alpha
blyte init
```

`blyte init` reads your CI workflows under `.github/workflows/` if present, or detects standard checks for your toolchain (Makefile targets, Rust, Python, Node, Go). It then creates a temporary worktree at `HEAD` and runs each check inside the sandbox to verify that it works on this machine.

For each step, `blyte init` prints one of three results:

- `passed`: the step succeeded on `HEAD` and is written to `[dispatch] gate` in `blyte.toml`.
- `left out`: the step could not run in this environment (for example, a missing tool or a CI-only step). It is recorded as a comment in `blyte.toml` and omitted from the gate.
- `failed on HEAD`: the step ran and failed on your current commit. It is still written to `blyte.toml`, `blyte init` prints a warning with the failing lines, and the command exits with code `3`. Fix the failure before starting work.

Useful flags for `blyte init`:

- `--print`: print the generated `blyte.toml` to stdout without writing it.
- `--force`: overwrite an existing `blyte.toml`.
- `--no-verify`: skip running checks on `HEAD`.

Commit `blyte.toml` or keep it local. Every implementer run checks its changes against the gate in `blyte.toml` before finishing.

If you are working in an ordinary folder without git (for example `notes`), skip `blyte init` and start `blyte` directly.

## 4. Start the surface

From your project directory, run:

```bash
blyte
```

`blyte` starts a local server on `127.0.0.1` (using a free port by default), prints its URL, and opens the surface in an app window.

Useful flags for starting the surface:

- `--open-in browser`: open the page in your default browser instead of an app window (`--open-in app` is the default).
- `--no-open`: start the server and print its URL without opening a window.
- `--port N`: listen on port `N` instead of a random free port.
- `--name NAME`: give this surface a name (defaults to the directory name).
- `--resume NAME`: restart a stopped surface by name or id with its previous transcript. Run `blyte surfaces --stopped` to list stopped surfaces for the current folder.

The page has two panes:

- **Left pane (Work surface):** `Design` for talking to the conversation model, `Review` for finished runs waiting on your decision, and `Activity` for the live event feed.
- **Right pane (System map):** `Runs` for active and finished runs grouped by area, `Requests` for combined request branches and pull requests, `System` for the codebase map, and `Data` for data structure references.

## 5. Ask for a change

Open the `Design` tab and describe the change you want in plain language. For example:

> Add a `--json` flag to the `notes` export command and tests for empty input.

Press Return to send (Shift+Return inserts a new line).

The conversation model reads your codebase, plans the work, and dispatches one or more implementer runs. In a git repository, each run gets its own worktree under `.wt/<id>` on a `wip/<id>` branch so your main checkout stays clean.

## 6. Watch a run

Switch to `Runs` on the right pane or `Activity` on the left pane while work is underway.

Each active run shows its current turn count, what it is doing, and when its verification gate is running. Before a run finishes, blyte runs the full gate from `blyte.toml` and checks the diff. If the gate fails, the implementer fixes the failure and tries again within its budget.

## 7. Review the result

When a run finishes, it appears in the `Review` tab and the tab counter updates.

- Click `Details` on any run to inspect its changed files, diff, and report.
- Runs that passed checks with no flags show `Accept`.
- Runs that failed checks or raised flags show `Accept`, `Send back` (prompts for a one-line note), `Redo`, and `Hold` (prompts for a one-line note).
- Research runs show `Read report`, `Mark read`, and `Hold`.

In an ordinary folder without git, finished runs also show an `Undo` button to restore the files the run edited. You can also roll back an in-place run from the command line with `blyte undo <id>`.

## 8. Publish and land

In a git repository, once every active run for a request has been accepted, blyte combines those runs onto a request branch and runs the repository's check on the combined result.

Open the `Requests` tab to publish from the page:

1. Click `Push branch` to push the combined branch to your remote.
2. Click `Open pull request` to create the pull request (requires the GitHub CLI `gh` to be installed and signed in).

You can also ask the conversation model in `Design` to publish the request. By default, `[surface] publish = "auto"` in `blyte.toml` allows the model to publish a combined request without asking first. Set `publish = "ask"` under `[surface]` in `blyte.toml` if you want blyte to ask for your approval before pushing or opening a pull request.

When the pull request is ready to merge, ask the conversation model to land it. Before merging, blyte:

1. Verifies that the pull request is open, not a draft, mergeable, and still at the commit blyte pushed.
2. Runs `[surface] land_check` from `blyte.toml` in a temporary detached worktree, if you configured one.
3. Asks for your approval. Landing always requires approval.
4. Squash-merges the pull request with `gh` and fast-forwards your local default branch if it is checked out and clean.

## Working in the terminal

If you prefer not to open the page, run the same surface in your terminal:

```bash
blyte --terminal
```

Type your request at the prompt and read replies inline. Two slash commands are available:

- `/help`: list the terminal commands.
- `/exit`: stop the terminal session (Ctrl-D also exits).

When an action needs your approval, the terminal prompts you directly. If standard input is not an interactive terminal (for example, piped input), blyte declines approval requests automatically.

## Using blyte under another harness

You can also use blyte as an implementer underneath Claude Code or Codex, where that harness leads the conversation and delegates tasks to `blyte dispatch`.

Install the skill:

```bash
blyte skill install
```

By default this configures Claude Code and tells it to delegate implementation to blyte. Pass `--harness codex` for Codex, or `--harness all` for both.

Useful flags for `blyte skill install`:

- `--no-default`: install the skill without making blyte the default implementer.
- `--project`: install into the current repository instead of your home directory.
- `--model ID`: save a default implementer model to `~/.config/blyte/env`.
- `--force`: overwrite an existing modified skill file.
- `--no-statusline`: do not configure the Claude Code status line.
- `--no-autocompact`: do not configure the Claude Code auto-compact window.

When you run `blyte update` later, blyte refreshes any unedited installed skill automatically. To remove the installed skill and configuration block, run `blyte skill uninstall` (with `--project` or `--harness` if used at install time).

## Next steps

- [How it works](how-it-works.md) for the gate, worktrees, and review flow.
- [Providers](providers.md) for supported models, keys, and pricing in USD.
- [CLI reference](usage.md) for all commands and flags.
- [Security](security.md) for the sandbox, credential stripping, and network controls.
