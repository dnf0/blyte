# Documentation, surface first: plan

Spec: `docs/specs/2026-11-29-docs-surface-first.md`. Audit: `docs/research/2026-11-29-docs-audit/`.

All seven tasks are independent (one file each) and run in parallel.

### Task D1

**Goal.** Rewrite `README.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D2, D3, D4, D5, D6, D7 each change one other documentation page; change only `README.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `README.md` only.

**What to write.** Keep the banner and badge block at the top unchanged. Replace the diagram with one that starts from the surface (you and the conversation model in the surface; it dispatches implementers in parallel, one worktree and one gate each; review; land). Sections, in this order: what blyte is (three or four sentences); start in two minutes (install, `blyte init`, `blyte`, and `blyte --terminal`); what you get (the page, parallel dispatch, the gate, review, publishing and landing, the usage page); safety (the sandbox on macOS and on Linux, what is never done); using blyte under another harness (Claude Code, Codex: `blyte skill install`); providers (every provider the code supports); evidence (link to `docs/evidence.md`, keeping the measured claims the present README links there); documentation links. Aim for 150 lines or fewer below the badges.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/readme.md`. Every row of its "wrong or out-of-date" table that names `README.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: the README leads with the surface`

### Task D2

**Goal.** Rewrite `docs/index.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D3, D4, D5, D6, D7 each change one other documentation page; change only `docs/index.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/index.md` only.

**What to write.** One paragraph on what blyte is, the shortest start (`blyte init`, `blyte`), then a guide to the pages: which page answers which question. Keep any front-matter and any markup the site theme needs at the top of the present file.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/start-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/index.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: the documentation front page leads with the surface`

### Task D3

**Goal.** Rewrite `docs/getting-started.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D2, D4, D5, D6, D7 each change one other documentation page; change only `docs/getting-started.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/getting-started.md` only.

**What to write.** From nothing to a first landed change: install; the model key (where it goes, never printed); `blyte init` and what its summary means; `blyte` and what the page shows; asking for a change; watching a run; reviewing it; publishing and landing. Then two short sections: the terminal (`blyte --terminal`), and using blyte under another harness (`blyte skill install`).

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/start-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/getting-started.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: getting started goes through the surface`

### Task D4

**Goal.** Rewrite `docs/how-it-works.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D2, D3, D5, D6, D7 each change one other documentation page; change only `docs/how-it-works.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/how-it-works.md` only.

**What to write.** The model of the system, in the order a change moves through it: surface and conversation model; dispatch; the worktree; the implementer and its sandbox; the gate; the second-model review; verdicts; combining, publishing and landing; several surfaces on one machine and how they message each other; what is recorded on the machine (run records, the usage log). One short paragraph each, with a link to the page that has the detail.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/start-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/how-it-works.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: how it works starts from the surface`

### Task D5

**Goal.** Rewrite `docs/workflow.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D2, D3, D4, D6, D7 each change one other documentation page; change only `docs/workflow.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/workflow.md` only.

**What to write.** The daily workflow in the surface first: spec, plan with `### Task` sections, `blyte plan`, dispatching independent tasks in parallel, `blyte status` and `blyte wait`, `blyte review` and verdicts, follow-up tasks, combining, publishing, landing, `blyte clean`, research runs. Then one section on doing the same from another harness, which is the present page's subject: keep what is still true of it.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/guide-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/workflow.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: the workflow page starts from the surface`

### Task D6

**Goal.** Rewrite `docs/writing-tasks.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D2, D3, D4, D5, D7 each change one other documentation page; change only `docs/writing-tasks.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/writing-tasks.md` only.

**What to write.** What a task must contain and why (goal, files, what to build, tests, how, constraints, depends on, siblings, commit message); tasks as `### Task <ID>` sections of a plan and `--plan`/`--plan-task`; what the gate can and cannot check; no comments; no fallbacks; sizing (one commit, about 20 files at most without a script); research questions and their four sections.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/guide-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/writing-tasks.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: writing tasks is for whoever writes them, a person or a model`

### Task D7

**Goal.** Correct `docs/usage.md` as the spec `docs/specs/2026-11-29-docs-surface-first.md` decides (read it first: decisions 1, 2, 4, 5 and 6 bind this page).

**Depends on:** none. **Siblings:** D1, D2, D3, D4, D5, D6 each change one other documentation page; change only `docs/usage.md`, and do not "fix" another page even where it disagrees with this one.

**Files.** `docs/usage.md` only.

**What to write.** Do not restructure the page. Fix each row the audit lists for this page, and add a short entry for each capability the audit lists as missing that belongs in a reference. Leave every other line as it is.

**Rules.**
- Read `docs/research/2026-11-29-docs-audit/guide-pages.md`. Every row of its "wrong or out-of-date" table that names `docs/usage.md` must be put right, and every capability it lists as missing must be either covered or, if it does not belong on this page, left out on purpose and named in your final message.
- Check every statement against the code before writing it: each command and flag against `crates/blyte-cli/src/cli.rs`, each behaviour against the code that does it. The audit's line numbers are from an earlier version; find the code again rather than trusting them. If the code and the audit disagree, the code wins: say so in your final message.
- No fallbacks in the writing either: if you cannot confirm a statement in the code, leave it out; do not write a guess.
- Keep every measured claim's link to `docs/evidence.md`; add no new numbers. Costs are in USD and say so.
- Example names are `alpha` and `notes`. No names of other projects, companies or people.
- Plain writing: short sentences, no marketing words, no em dashes.
- Every relative link must resolve. Links from `README.md` to documentation pages use the form the present README uses.

**Checks.** `mkdocs build --strict --quiet --site-dir "$(mktemp -d)"` passes, and the repository's own checks pass. In your final message list, for each command or flag the page names, the file and line that defines it.

**Commit message:** `docs: correct the usage reference`
