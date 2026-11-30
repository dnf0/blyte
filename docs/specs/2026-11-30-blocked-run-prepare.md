# A blocked run offers to prepare the environment

## The problem

A run ends `blocked` when `[dispatch] setup` or the repository's check fails on the untouched
commit, before the model has changed anything. A common cause is the environment: the sandbox has
no network and a dependency is not in the local download cache. Today the conversation model is
told only `Run <id> did not pass: blocked.` and to read `blyte review <id>`. Nothing tells it that
redoing the run unchanged fails the same way, or that it can ask to run the install command outside
the sandbox. The user has to leave the surface, work out the cause and run the command by hand.

## What already exists (checked 2026-11-30, research runs EA and EB)

- The conversation model's `bash` tool takes `unsandboxed: true` with a `reason`. The user sees a
  "Command outside the sandbox" card with the exact command and approves or refuses it once. An
  approved command runs in the repository root with the host's network and environment (provider
  keys and `BLYTE_*` are removed; other variables, including ones the user exported for a private
  package index, are kept), for at most 300 seconds.
- `[dispatch] setup` in `blyte.toml` is the repository's declared install command. `blyte init`
  writes it when it recognises a lockfile, and leaves it commented out when it failed.
- The summary of a blocked run holds the cause in `final_message`: the failing step and the last
  20 lines of its output. The message sent to the conversation model leaves it out.
- The server has no way to dispatch a run itself; every dispatch goes through the conversation
  model.

## Decisions

1. **The cause goes to the conversation model.** For a run that ended `blocked`, the message blyte
   sends includes the last 20 lines of the summary's `final_message` and says the run stopped
   before any change was made.
2. **The process says what to do.** A new "A blocked run" section in the default process: when the
   failing lines show a dependency that could not be downloaded or installed, ask to run the
   repository's install command outside the sandbox, once, quoting the failing line as the reason;
   on success record the run as redone and dispatch it again.
3. **One approval, on the existing card.** No new button and no new route: the user's single action
   is approving the "Command outside the sandbox" card.
4. **No guessing.** The command is `[dispatch] setup` from `blyte.toml`, or else the install command
   the repository documents. If neither exists the model asks the user which command to run.
5. **Credentials stay the user's.** If the command fails for want of credentials, or the user
   refuses, the model tells the user the exact command and what it needs, and stops. It does not
   look for tokens.

## Not in this change

A button on the blocked run card, a server-side re-dispatch, and any detection of the install
command from failure output.
