# Documentation: lead with the surface

## Why

The README and the first pages of the documentation describe blyte as it was: an implementer that
runs under another harness. Since then blyte has its own surface: run `blyte` in a repository and
you plan with a model in a page (or in the terminal with `blyte --terminal`), and that
conversation dispatches implementers, reviews them, combines, publishes and lands. An audit on
2026-11-29 (`docs/research/2026-11-29-docs-audit/`) found the old framing and a list of wrong or
missing statements on each page.

## Decisions

1. **The README and the documentation lead with the surface.** The first thing a reader learns is:
   run `blyte` in a repository; plan with the model; it dispatches implementers, each in its own
   worktree, and the repository's own checks decide whether each is done.
2. **Using blyte under another harness comes second**, as one way to use it (Claude Code, Codex):
   a section, not the frame.
3. **Rewrite**: `README.md`, `docs/index.md`, `docs/getting-started.md`, `docs/how-it-works.md`,
   `docs/workflow.md`, `docs/writing-tasks.md`. **Correct only**: `docs/usage.md`.
4. **Every statement is checked against the code.** A command, flag, file or behaviour appears in a
   page only if it exists in this repository at the time of writing. Measured claims keep their
   link to `docs/evidence.md`; no new numbers.
5. **Each page has one reader and one job:**
   - `README.md`: someone deciding whether to try blyte. What it is, a two-minute start, what
     keeps it safe, where the evidence is. Short; links out for the rest.
   - `docs/index.md`: the documentation's front page. What blyte is in a paragraph, then where to
     go for what.
   - `docs/getting-started.md`: a new user, from install to a first landed change through the
     surface.
   - `docs/how-it-works.md`: a reader who wants the model: surface, conversation, dispatch,
     worktree, gate, review, land.
   - `docs/workflow.md`: someone using blyte daily: planning, dispatching in parallel, reviewing,
     combining, publishing, landing; then the same under another harness.
   - `docs/writing-tasks.md`: whoever writes tasks, a person or a model.
   - `docs/usage.md`: the reference; corrected, not restructured.
6. **Plain writing.** Short sentences, no marketing words, no claim without a source in the code or
   in `docs/evidence.md`. Costs are in USD and say so.

## Out of scope

`docs/architecture.md`, `docs/security.md`, `docs/providers.md`, `docs/evidence.md`,
`docs/reports.md`, `docs/roadmap.md`, the banner images, and the site's navigation.
