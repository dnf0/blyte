# A terminal surface is a full surface

Date: 2026-11-29. Status: proposed; open questions at the end need the user's answer before a plan.

## The problem

`blyte --terminal` is a separate program path from the page surface. It runs `repl::run_repl`,
which builds a conversation in memory and nothing else: no surface record, no registry entry, no
request store, no watcher for finished runs, no `surfaces`, `tell`, `publish` or `land` tools, and
no log of entries on disk. So a terminal surface cannot open a pull request or land one, other
surfaces cannot see or message it, and it cannot be resumed. (Research runs TS1 and TS2,
2026-11-29, on `main` at 6c7e5d5d; task PT1 of `docs/plans/2026-11-28-publish-default.md` stopped
on this.)

## The decision

A terminal surface is the same surface as a page surface, with the terminal as its front end
instead of the browser. `blyte --terminal` starts the surface exactly as `blyte` does
(`serve::run_inner`) and then, instead of opening the page, runs a terminal front end against the
same `Session`.

It is not a second implementation of requests, publishing or approvals. Everything below follows
from sharing the one start-up path.

### What a terminal surface gets

- The surface record and registry entry, so `blyte surfaces` lists it and `blyte tell` reaches it.
- The request store, per-turn requests, combining of finished runs, and wake-ups when a run finishes.
- The same tools as a page surface, including `surfaces`, `tell`, `publish` and `land`.
- The entries log on disk, so `blyte --terminal --resume <name>` continues a conversation, including
  one started on the page.
- The local HTTP server still runs, on loopback, because three things depend on it: the liveness
  probe that keeps the registry entry, the immediate wake-up when a run finishes, and messages from
  other surfaces. The browser is not opened. The page stays reachable for anyone who has its
  address, and shows the same conversation.

### The terminal front end

Two loops over the existing `Session` interface, with no HTTP call to itself:

- **Output:** follow `Session::entries_after` and print each entry as text: the model's replies,
  one line per activity, messages from other surfaces, run results, and the turn's cost line.
- **Input:** read lines from standard input and queue each as a user message, as the page's
  message box does. A line can be typed while the surface is working; it is queued.

### Approvals in the terminal

An approval entry is printed as the same card the page shows, as text, followed by a prompt:

```
MERGE PULL REQUEST #475
fix: one unreadable surface record no longer hides the other surfaces
https://github.com/dnf0/blyte/pull/475
blyte/r1795948801526-68924-0-1 -> main, commit 13a10fe364df
Landing check passed: scripts/land.sh --check 475
Approve once? [y/N]
```

The answer goes to `Session::answer_approval`, the same call the page makes. This covers all three
kinds: a command outside the sandbox, publishing (only when `[surface] publish = "ask"`), and
landing.

- Anything other than `y` or `yes` refuses.
- If the page answers first, the terminal prints that it was answered there and drops its prompt.
- If standard input is not a terminal, an approval is refused with the message
  `approval needs a terminal: standard input is not one`. It is never assumed.
- No setting waives the approval to merge. This is unchanged from
  `docs/specs/2026-11-28-publish-and-land-approval.md`.

### Starting and stopping

- `--terminal` accepts `--name`, `--resume`, `--days` and `--port`, which it refuses today. It still
  refuses `--open-in`; `--no-open` is implied.
- Ctrl-C while the surface is working stops the current turn (`Session::stop_run`). Ctrl-C or
  Ctrl-D when it is idle stops the surface, removing its registry entry as a page surface does.
- Piped input (`echo "..." | blyte --terminal`) sends each line as a message, waits until the
  surface is idle with no run working, then stops the surface and exits. Exit code 0 if every turn
  finished, non-zero if a turn failed.

### What goes away

- The separate terminal path (`repl::run_repl`, `run_repl_stream`) and `TtyApprover`. The shared
  parts of `ReplSession` that the surface already uses stay.
- A terminal session with only the base tools. A terminal surface always has the surface's tools,
  as the page does (`converse` is forced on, as `serve::run_inner` does today).

## Not in scope

- A richer terminal interface (panes, a run list, colours beyond what exists). The front end is
  plain lines.
- Any change to what the page does.
- Unattended landing.

## Verify before planning

- That `Session` can be driven without the HTTP routes for everything the front end needs: queue a
  message, follow entries, answer an approval, stop a turn (TS1 section 4 says yes; confirm each
  call's name and visibility).
- What `blyte --terminal` is used for today that this would change: the `--converse` flag combined
  with `--terminal`, `--dispatch-cmd`, and the tests that cover piped input.
- Whether `/help` (the only slash command the terminal has) should remain.

## Open questions for the user

1. **One front end at a time, or both?** This spec leaves the page reachable while the terminal is
   attached, so either can send messages and answer approvals. The alternative is to refuse page
   input while a terminal is attached. Leaning: both, because it is less code and the page is useful
   for reading long output.
2. **Should the old plain terminal chat survive under another flag?** Leaning: no. One kind of
   surface, two front ends.
3. **Piped input.** Is "send the lines, wait for idle, exit" the behaviour wanted for scripts, or
   should piped input be refused for a surface and left to one-shot `blyte "<task>"`?
