# Contributing to blyte

Thanks for helping. blyte has one rule that shapes everything else: **every feature earns its place
in measurement, or it goes.** Read the [manifesto](https://github.com/dnf0/blyte/blob/main/MANIFESTO.md) before proposing something large.

## Set up

```bash
git clone https://github.com/dnf0/blyte.git blyte
cd blyte
cargo build
cargo install --path crates/blyte-cli --locked   # optional: put `blyte` on your PATH
```

blyte builds on macOS and Linux. The Rust version is pinned in `rust-toolchain.toml` (1.100.0, with rustfmt and
clippy); `rustup` installs it the first time you run `cargo` in the repository, and CI and release builds use
the same version. To move to a newer Rust, change it there and in every `toolchain:` line of
`.github/workflows` (a test keeps them equal).

## The checks

These are the checks CI runs on the code, on macOS and Linux. A change is ready when all three pass:

```bash
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
python3 scripts/test-parallel.py -- --workspace --all-targets
```

The sandbox has platform-specific code. On macOS you can also compile the Linux path (Landlock)
with a cross-check, if you have `zig` installed and the target added
(`rustup target add aarch64-unknown-linux-gnu`); a two-line wrapper that calls
`zig cc -target aarch64-linux-gnu` and drops cargo's `--target=` flag is enough as the C compiler:

```bash
CC_aarch64_unknown_linux_gnu=<your-wrapper> \
  cargo clippy --target aarch64-unknown-linux-gnu --workspace --all-targets -- -D warnings
```

CI runs the Linux tests on Ubuntu, where Landlock is required to be present.

The docs site builds with [MkDocs Material](https://squidfunk.github.io/mkdocs-material/):

```bash
uvx --with mkdocs-material mkdocs serve     # live preview at http://127.0.0.1:8000
uvx --with mkdocs-material mkdocs build --strict
```

## How changes are made here

- **Tests first.** A fix starts with a test that fails for the reason the bug report gives. Test
  files open with a doc comment saying what went wrong and when, so the reason for the test
  survives.
- **Measure claims.** "Faster" or "cheaper" needs a paired comparison: the same task, from the same
  commit, with the same model and timeout, with and without the change (or head-to-head against
  another harness in `blyte-eval`). A pull request that claims a speed-up should say how it was
  measured.
- **Small and deletable.** Prefer a mechanical rule to a clever mechanism, and a deletion to an
  addition. If a feature stops paying for itself, remove it.
- **Keep the boundary.** Keep the implementer (`blyte-agent`) thin and mechanical: isolated
  worktree, offline sandbox, sealed gate, zero orchestration bloat. Conversation, MCP and web
  tools, review, combine, publish, and land belong on the live surface (`blyte-cli`) and must not
  leak into the implementer loop.

## Commits and pull requests

- [Conventional Commits](https://www.conventionalcommits.org/): `feat:`, `fix:`, `docs:`,
  `style:`, `refactor:`, `perf:`, `test:`, `build:`, `ci:`, `chore:`, `revert:`. `scripts/land.sh`
  checks the PR title, dependency licences (`cargo deny check licenses`), formatting, lint, tests,
  `cargo doc`, and `mkdocs build --strict` before merging; GitHub Actions runs CI on Linux and
  publishes the docs site.
- One logical change per PR. Say what changed, why, and how you verified it.
- Update the docs (`docs/`, `README.md`) in the same PR when behaviour or flags change.

## Layout

```
crates/blyte-agent/     the implementer loop, folded context, tools, persistent shell, fs seams, search, redaction, sandbox
crates/blyte-provider/  model providers, streaming, caching, non-LLM health probes, and pricing
crates/blyte-cli/       the binary: live web & terminal surface, dispatch/review/combine/publish/land, MCP & web tools, headless runs, reports
docs/                   the docs site; research write-ups; architecture decisions (`adr/`, `plans/`, `specs/`, `superpowers/` hold historical records)
```

## Security issues

Please do not open a public issue for a vulnerability; see [SECURITY.md](https://github.com/dnf0/blyte/blob/main/SECURITY.md).

## Licence

By contributing you agree that your contribution is licensed under the project's licence, the
Apache License 2.0.

## Releases

Every merge to `main` is released automatically (`.github/workflows/release-on-merge.yml`). The
squash-merge title is the commit message, so the pull request title decides the release: `feat:`
bumps the minor version, `fix:`, `refactor:` and `perf:` the patch, and a breaking change (`!` or a
`BREAKING CHANGE:` footer) the minor while the version is 0.x; `docs:`, `ci:`, `chore:`, `test:` and
`style:` do not release. The workflow updates the version and `CHANGELOG.md` through a
`chore(release): vX.Y.Z` pull request, tags `vX.Y.Z`, publishes the GitHub release, attaches the
static binaries and publishes the crates to crates.io. The rules are in `.cz.toml` (commitizen).
