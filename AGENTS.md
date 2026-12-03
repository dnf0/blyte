# Repository rules (blyte)

- Rust workspace under `crates/`; `blyte` CLI is in `crates/blyte-cli` and the agent runtime in `crates/blyte-agent`.
- Run quick checks before committing: `cargo fmt --all --check && cargo clippy --all-targets -- -D warnings` plus targeted tests or `python3 scripts/test-changed.py`.
- Use `scripts/land.sh` as the repository's landing check script.
- Use conventional commit messages (e.g. `feat(...)`, `fix(...)`, `refactor(...)`).
- Do NOT run `cargo publish`, `release-plz`, or anything that creates a git tag or release.
