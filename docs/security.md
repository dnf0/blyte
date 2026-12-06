# Security and the sandbox

A coding agent runs commands a model chose. blyte assumes those commands can be wrong, or steered
by something the model read, and limits what they can reach. The limits are on by default and
apply to every command the model runs on the host: `bash`, and the gate.

!!! note "What the sandbox protects"
    It protects **your machine and your credentials** from the commands. It does not review the
    code the model writes: a gated, sandboxed run can still produce a bad change. Review the diff.

## The layers

| layer | macOS | Linux | turn off / adjust |
|---|---|---|---|
| **Writes** only inside the workspace, its git directory, temp directories and tool caches | Seatbelt | Landlock (kernel 5.13+) | `--sandbox=off` |
| **Credential reads** refused: `~/.ssh`, `~/.aws`, `~/.azure`, `~/.config/gcloud`, `~/.config/gh`, `~/.config/blyte/env`, the surface token directory (`$XDG_STATE_HOME/blyte/surface` or `~/.local/state/blyte/surface`), `~/.kube`, `~/.gnupg`, `~/.docker/config.json`, `~/.git-credentials`, `~/.netrc`, `~/.pypirc`, cargo credentials, `~/.codex`, keychains, cookies and browser profiles, and any file named `.env` | Seatbelt | Landlock: reads are confined to an allow-list that leaves these out (see below) | `--allow-read PATH` grants one back (except blyte's own surface token directory and `~/.config/blyte/env`) |
| **Environment**: variables that look like credentials, and the AWS profile variables, are withheld from commands | yes | yes | `--pass-env NAME` keeps one |
| **Network**: commands cannot connect out | Seatbelt | Landlock (kernel 6.7+) | opt in with `--network=off` |

blyte's own provider keys (`GEMINI_API_KEY`, `ANTHROPIC_API_KEY`, …) and `BLYTE_*` variables are
always removed from commands, sandbox or not, and `--pass-env` cannot keep them. The one exception is
`BLYTE_SESSION`, the session id, which is kept so that dispatches started by a command are counted
with their session.

## Writes

Commands may write under:

- the workspace (the directory blyte runs in) and its git common directory, so commits work in a
  worktree;
- system temp directories (`/tmp`, `/var/tmp`, `$TMPDIR`, and macOS's `/private/var/folders`);
- tool caches under `$HOME`: `.cargo`, `.cache`, `.npm`, `Library/Caches`, `.gradle`, `.m2`,
  `go/pkg`, `.docker/buildx`, and `.local` (with program and configuration folders carved out,
  below);
- `/dev` (for `/dev/null` and terminals).

`~/.rustup` and `~/go` as a whole are not granted for writes (only `~/go/pkg` is). On macOS,
Seatbelt also denies writes to program directories, tool configuration, and blyte's state inside
the granted trees:

- `~/.cargo/bin`, `~/.cargo/config`, `~/.cargo/config.toml`, `~/.cargo/credentials`,
  `~/.cargo/credentials.toml`, and `~/.cargo/env`, `~/.cargo/env.fish`, `~/.cargo/env.nu` (the
  files shells load at start);
- `~/.local/bin`, `~/.local/lib`, `~/.local/state/blyte`, `~/.local/share/uv/tools`,
  `~/.local/share/mise`, `~/.local/share/pipx`, `~/.local/share/keyrings`;
- `~/.gradle/init.d`, `~/.m2/settings.xml`;
- `<git common dir>/hooks` and `<git common dir>/config` in a dispatch (the rest of the git
  directory stays writable so commits work).

Because these paths are read-only, installing programs (`cargo install`, `go install`,
`uv tool install`, `pip install --user`, rustup toolchain or component installs) fails inside a
run; install tools on the host beforehand, or run outside the sandbox when needed. Builds and
existing toolchains continue to work because the caches (`~/.cargo/registry`, `~/.cargo/git`,
`~/.cargo/.package-cache`, `~/go/pkg`, `~/.cache`, `~/.local/share/uv/python`, `~/.gradle/caches`,
`~/.m2/repository`) stay writable and the protected directories remain readable.

On Linux, Landlock can only *allow* paths and cannot carve deny rules out of an allowed directory.
`~/.rustup`, `~/go/bin` (only `~/go/pkg` is granted), `~/.local/bin`, `~/.local/lib`,
`~/.local/state/blyte`, `~/.cargo/bin`, `~/.cargo/config*`, `~/.cargo/credentials*`, and
`~/.cargo/env*` are not writable there because they are omitted from the allow-list (only the
non-protected `~/.cargo` cache children are granted). However, subpaths inside granted trees —
`~/.local/share/uv/tools`, `~/.local/share/mise`, `~/.local/share/pipx`,
`~/.local/share/keyrings`, `~/.gradle/init.d`, `~/.m2/settings.xml`, and
`<git common dir>/hooks` and `<git common dir>/config` — remain writable on Linux.

Anything else fails with "Operation not permitted". This is what stops a model that "fixes" a
failing test by clearing a system cache, editing your shell profile, installing trojaned binaries
on `PATH`, or writing into another checkout.

## Credential reads

The paths in the table above are denied as `file-read-data`: their contents and directory listings
are refused, but `stat` still works, so tools that check whether `.env` exists (pytest does while
collecting) keep working. `--allow-read PATH` (repeatable) grants a path back, for a task that
legitimately needs, say, a kubeconfig.

Linux's Landlock can only *allow* paths, not carve holes in an allowed tree, so on Linux reads are
confined to an allow-list instead: the system directories (`/usr`, `/lib`, `/bin`, `/etc`, `/opt`,
`/proc`, `/sys`, `/dev`, `/run`, `/var`, `/tmp`, `/snap`, `/nix`), the workspace and the other
writable paths, and tool directories under `$HOME` (`~/.cargo` granted by its children, without
`credentials` and `credentials.toml`, plus `.rustup`, `.cache`, `.npm`, `.nvm`, `.pyenv`,
`.local/bin`, `.local/lib`, `go`, the git and shell configuration files, and similar). The
credential stores in the table are outside that list, so they cannot be read; `--allow-read PATH`
adds a path. A temp folder (`/tmp`, `/var/tmp`, `$TMPDIR`) that contains a protected path is not
granted and the run gets a private `TMPDIR`. When `/var` or `/opt` contains a protected path, the
run is granted everything in them except the home folder and the protected paths. A run whose
workspace, `--allow-read` path or another system folder contains a protected path does not start,
with the error `on Linux the sandbox cannot protect <path>: granted path <path> contains it` (for
example a workspace at `$HOME`).

One limit remains on Linux: a `.env` file in the workspace is readable by shell commands, because
Landlock cannot deny a file inside the granted workspace; blyte's own `read`, `glob` and `grep`
tools refuse it on both platforms. The environment filter and the write sandbox apply on both.

## The environment filter

A variable is withheld when a `_`-separated part of its name is one of `TOKEN`, `SECRET`,
`SECRETS`, `PASSWORD`, `PASSWD`, `PASS`, `KEY`, `CREDENTIAL`, `CREDENTIALS`, `AUTH`, `COOKIE` or
`SESSION` (so `GITHUB_TOKEN`, `AWS_SECRET_ACCESS_KEY` and `SSH_AUTH_SOCK` are withheld, while
`TOKENIZERS_PARALLELISM` and `PATH` are not), or when its value contains a URL with an inline
password (`postgres://user:pass@host`). blyte prints the withheld names (never values) once at
start, and `--pass-env NAME` keeps one. Passing `--pass-env SSH_AUTH_SOCK` also lifts the macOS
sandbox's deny on that socket, which lets a run push over ssh (on Linux Landlock cannot block unix
sockets by path, so only environment scrubbing applies).

## Output redaction

Before a tool result or a gate step's output is shown to the model or written to the log, blyte
replaces every occurrence of a known secret value with `[redacted NAME]` (longest value first).
Values shorter than 8 bytes are skipped so ordinary text is not rewritten. For each known secret
value (length ≥ 8 bytes), blyte also redacts:

- **encoded forms**: standard base64 and URL-safe base64 (both padded and unpadded), and lowercase
  and uppercase hexadecimal encodings, as well as whole base64/base64url/hex blobs whose decoded
  UTF-8 text contains the secret;
- **line-split / wrapped occurrences**: known secrets (and their precomputed encodings) split
  across line breaks (`\n`, `\r\n`, backslash continuations `\\\n`, and leading indentation
  whitespace).

The known values are read fresh for each result from three sources:

- blyte's own harness environment variables (`GEMINI_API_KEY`, `ANTHROPIC_API_KEY`, …);
- the credential-looking process environment variables withheld by the environment filter;
- entries in the workspace's `.env` that match the same credential-looking test (if `.env` exists
  and cannot be read, the tool result or gate step fails with an error naming the path).

After known-secret replacement (so known values keep their `[redacted NAME]` label) and without
altering already-redacted `[redacted ...]` markers, blyte also redacts unknown secrets:

- PEM private key blocks (`-----BEGIN ... PRIVATE KEY-----` through `-----END ... PRIVATE KEY-----`,
  including truncated blocks starting with the BEGIN header);
- GitHub tokens (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`);
- AWS access key IDs (`AKIA` or `ASIA` followed by 16 uppercase alphanumerics on word boundaries);
- provider and API keys (`sk-ant-...`, `sk-proj-...`, `sk_live_...`, `rk_live_...`, `sk-` with at
  least 20 token characters, Google `AIza` keys, and Slack `xox[baprs]-` tokens);
- inline URL passwords (`scheme://user:password@host`, preserving scheme, user, and host);
- `Authorization: Bearer <token>` and `Proxy-Authorization: Bearer <token>` headers
  (case-insensitive, token at least 8 non-whitespace characters, ignoring obvious placeholders);
- **line-split / wrapped high-confidence secrets**: provider/API keys, GitHub tokens, and AWS
  access key IDs split across `\n`, `\r\n`, backslash continuations (`\\\n`), or indentation
  whitespace between lines;
- **encoded unknown secrets**: base64, base64url, and hex blobs (including line-wrapped blobs)
  whose decoded UTF-8 text matches a high-confidence secret format, replaced with
  `[redacted encoded secret]` without altering ordinary base64 payloads, hashes, or code;
- **opaque high-entropy tokens in explicit secret-assignment contexts**: unknown tokens of at least
  20 characters with sufficient character diversity and Shannon entropy when assigned directly to
  an explicit secret key (`API_KEY`, `API_SECRET`, `SECRET_KEY`, `ACCESS_TOKEN`, `AUTH_TOKEN`,
  `PRIVATE_KEY`, `CLIENT_SECRET`, `REFRESH_TOKEN`, `PASSWORD`, `BEARER_TOKEN`, case-insensitive,
  including camelCase and kebab-case forms) in `KEY=val`, `KEY: val`, `"key": "val"`, or
  `key = "val"` syntax, replaced with `[redacted secret]`.

Redaction applies to every tool result and every gate step, and again to every request just
before it is sent to a model (the run's own model, the research claim check and the second-model
review), which covers text that reaches a prompt by another route: setup step output, git errors,
diffs, task and plan text, rules files and attached reports. A linked worktree uses the main
checkout's `.env` as well as its own. Opaque-token detection is restricted to explicit
secret-assignment contexts and filters out short values, booleans, URLs, file paths, UUIDs,
ordinary code identifiers, standalone commit hashes, and placeholder values (such as
`your_api_key_here`, `example_token_...`, `test-token`, `dummy_secret`, `changeme`, `REDACTED`,
and `EXAMPLE`) so normal code editing, diffs, and quote checks are not broken.

Remaining boundaries: unlabeled opaque unknown tokens that appear outside an explicit secret
assignment or bearer header (for example, printed bare to stdout without a known prefix),
encodings or obfuscation beyond base64/base64url/hex (such as compressed, encrypted, or custom
transformations), and values shorter than the minimum thresholds (under 8 bytes for known secrets
or under 20 characters / low entropy for opaque assigned tokens) are not caught.

## Network (`--network=off`)

For code that must not leave the machine. blyte's own model calls are unaffected; only the
commands it runs are cut off.

- **macOS:** outbound connections to any non-local host are refused, over TCP and UDP. Localhost
  servers and DNS lookups still work. The Docker daemon's sockets are refused too, since a
  container could otherwise reach the network for the command.
- **Linux (6.7+):** every TCP `connect()` is refused, localhost included. UDP and unix sockets
  (so Docker) are not covered; blyte says so when it starts.

`--network=off` is refused, never silently ignored, when the sandbox is off or unavailable, with
`--container` (set the container's network instead), or on a Linux kernel without Landlock
network support. Package installs need the network, so install dependencies before an offline run.

## The conversation model

Under `--converse`, the conversation model's `bash` shell runs inside the same host sandbox as any
other run, with `--network=off` by default (`--network=on` turns the network back on;
`--sandbox=off` turns the sandbox off). When started from a linked git worktree, writes are also
allowed in the main checkout's `.wt/` and the git common directory.

blyte's own commands (`dispatch`, `wait`, `status`, `review`, `plan`, `init`, `clean`) are run
through the `blyte` tool on the host in the main checkout, outside the shell's sandbox, so
dispatched implementers can start their own sandboxes.

A shell command that must leave the sandbox (for example `git push` or `gh`) can be requested with
`unsandboxed: true` and a one-line `reason`. In a conversation at a terminal, blyte prompts on
`/dev/tty` and runs the command outside the sandbox only when you answer `y` or `yes`. In a
one-shot run, or when no terminal is attached, it is refused.

To allow specific command prefixes without prompting, list them one per line in
`$XDG_CONFIG_HOME/blyte/allow-unsandboxed` (or `~/.config/blyte/allow-unsandboxed`). Blank lines are
ignored. By default no file exists and nothing is allowed in advance.

By default (`[surface] publish = "auto"` in `blyte.toml`), the surface's `publish` tool pushes a
combined request's branch and opens a pull request without asking the user first, recording a notice
with the branch and pull request URL in the surface's log. That means untrusted text the model read
can lead to a branch being pushed and a pull request opened with no person in between. The branch is
one blyte combined from this surface's own verified runs, turns started by another surface are
refused, and nothing reaches the default branch without a person merging it. Set
`[surface] publish = "ask"` in `blyte.toml` to require explicit user approval before every publish.

### YOLO mode (`--yolo`, `[surface] yolo = true`, or top-bar toggle)

Interactive surfaces support an opt-in **YOLO mode** for trusted sessions where you want zero-nag
auto-approval. Enable it at startup with `blyte --yolo` (preserved across live reloads), persist it
for a repository via `[surface] yolo = true` in `blyte.toml`, or toggle it live from the top-bar
**YOLO** pill (two-click confirm to enable, single click to disable) or the `Cmd+K` Command Palette.

When YOLO mode is enabled on a surface, direct user turns auto-approve unsandboxed shell commands,
writes, MCP tool calls, `publish` (even when `[surface] publish = "ask"`), and `land` merges
without prompting while continuing to log executions and redact secrets. Three hard safety
invariants always remain enforced:

- **Inter-surface `tell` isolation:** Turns initiated by another surface via `tell` never use YOLO
  mode and continue to refuse approval-requiring operations (`unsandboxed` commands, MCP approvals,
  `publish`, and `land`).
- **Sandboxed worktree dispatches:** Dispatched implementer and research runs remain completely
  sandboxed and offline; YOLO mode applies only to the interactive surface conversation session.
- **Sealed landing checks:** `land` always runs the repository's landing check
  (`[surface] land_check` / `scripts/land.sh --check`) first and aborts if it fails; YOLO mode
  only skips the merge confirmation prompt after the landing check passes.

## Built-in web tools (`web_fetch` and `web_search`)

Surface conversations include built-in `web_fetch` and `web_search` tools for reading public
documentation and searching the web (enabled by default via `[surface] web = true` in `blyte.toml`
and toggleable live in the surface UI). They are isolated by strict SSRF and scope controls:

- **Surface-only and disabled during `tell`:** `web_fetch` and `web_search` are only exposed to
  direct user turns on a surface. Dispatched implementer runs never receive them, and turns
  initiated by another surface via `tell` cannot invoke them (just as `tell` turns cannot call
  `publish` or `land`).
- **HTTPS-only and no embedded credentials:** `web_fetch` accepts only `https://` URLs; `http://`,
  `file://`, and other schemes are rejected, as are URLs containing embedded credentials
  (`user:pass@host`).
- **DNS and per-redirect IP validation:** Before connecting—and again on every redirect hop (up to
  5 redirects)—blyte resolves the host's DNS records and validates every returned IP address,
  pinning the TCP/TLS connection to the validated address to prevent DNS rebinding. Requests are
  blocked if any resolved address falls in:
  - loopback (`127.0.0.0/8`, `::1`);
  - private RFC 1918 networks (`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`);
  - link-local and cloud instance metadata ranges (`169.254.0.0/16`, `fe80::/10`);
  - carrier-grade NAT / CGNAT (`100.64.0.0/10`);
  - IPv6 Unique Local Addresses / ULA (`fc00::/7`);
  - unspecified (`0.0.0.0/8`, `::`), multicast, broadcast, and reserved/documentation/benchmark
    ranges;
  - IPv4-mapped IPv6 addresses (`::ffff:0:0/96`), which are unwrapped and checked against the same
    IPv4 blocklist.
- **Bounded and redacted responses:** Fetches enforce a 15-second timeout, a 512 KB raw download
  cap, and a 24 KB extracted text cap. `web_search` uses `BRAVE_SEARCH_API_KEY` or `TAVILY_API_KEY`
  when configured (or falls back to DuckDuckGo HTML over HTTPS) through the same SSRF-checked
  transport, and all web tool outputs pass through blyte's secret redactor before reaching the
  model.

## MCP integrations

Surfaces can connect external tools over the Model Context Protocol (stdio or Streamable HTTP with OAuth 2.1 PKCE). Three safeguards apply by default:

- **Untrusted `.mcp.json` protection:** Servers defined in a repository's `.mcp.json` are never spawned or connected automatically. They load in an `untrusted_project` state and require explicit user trust (**Trust & Connect** in the web surface Integrations panel). Approvals are fingerprinted against the server definition—including command, arguments, environment, URL, headers, and per-tool approval overrides—and saved in `~/.config/blyte/mcp-trust.json`, so any change invalidates prior trust until you approve it again.
- **Approval policies and per-tool overrides:** Every MCP server defaults to `approval = "read_only"`, which only allows tools annotated as read-only (`readOnlyHint: true` and non-destructive) to execute without asking; mutating or unannotated tools require approval. Set `approval = "ask"` to require approval for every tool call on a server, or `approval = "auto"` only for integrations you want the model to invoke freely. Individual tools can override the server default via `tool_approvals` in `mcp.json`/`.mcp.json` (or in the web surface Integrations drawer) using `"auto"`, `"ask"`, or `"deny"`—so you can keep a server on `read_only` while explicitly approving one safe mutation or denying a dangerous tool altogether.
- **Secret redaction and isolation:** Configured MCP HTTP header values, stdio environment values, OAuth `client_secret` values, and stored OAuth tokens (`~/.config/blyte/mcp-auth.json`, written `0600`) are included in blyte's redaction set so they are scrubbed from tool results, logs, and outgoing model requests, and are never returned by the surface's `/api/mcp/*` HTTP endpoints.

## Containers

With `--container`, commands run inside that container and the host sandbox does not apply.
Container commands never inherit the host environment. Isolate the container itself: its network
(`--network none`, or an internal network), its mounts and its user.

## Auditing a run

Every `--report` records the settings the run actually had: `sandbox` (`seatbelt`, `landlock`,
`landlock-offline`, `container` or `off`), `network`, `allow_read`, `pass_env` and `withheld_env`.
See [Run reports](reports.md).

## Reporting a vulnerability

See [`SECURITY.md`](https://github.com/dnf0/blyte/blob/main/SECURITY.md).
