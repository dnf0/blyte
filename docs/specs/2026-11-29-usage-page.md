# Usage page

## Why

Usage is recorded on this machine, one JSON line per model call or run, in
`~/.local/state/blyte/usage.jsonl`. `blyte cost` prints totals from it, but there is no page, and
no way to see usage by surface: a usage line names a session, and a surface gets a new session each
time it starts, so the link from usage to a surface is lost when the surface is resumed or removed.

## Decisions

1. **Record the surface on each usage line.** From now on a line written by a surface, or by a run
   started from a surface, carries `surface` (the surface id) and `surface_name`. A surface exports
   `BLYTE_SURFACE_ID` and `BLYTE_SURFACE_NAME`; the model's shell keeps them, as it keeps
   `BLYTE_SESSION`, so `blyte dispatch` run from a surface records them too.
2. **Older lines stay unattributed.** The page groups lines with no surface under "Not from a
   surface". Nothing guesses a surface from the repository, the session or the time.
3. **The server aggregates.** `GET /api/usage` on any surface reads the whole log and returns
   totals and groups (by day, kind, surface, repository and model). Raw lines are not sent to the
   browser. The route needs the surface token like every other `/api/` route.
4. **A dedicated page, `/usage`, served by every surface**, reporting all surfaces and all
   repositories on the machine. The top bar links to it. It opens in the same tab, because the
   token is kept in that tab's session storage.
5. **Days are UTC days**, and the page says so.
6. **Nothing is hidden.** Lines that cannot be parsed are counted and shown. Lines with no price
   are counted as unpriced, not as costing nothing. If the log is switched off
   (`BLYTE_USAGE_LOG=off`) the route says so with an error.
7. **Costs are in USD**, always labelled.

## Kinds

Each line has one kind, decided in this order:

1. `review`: `outcome` is `model_review`.
2. `research`: `research` is true.
3. `implementer`: `dispatch` is set.
4. `conversation`: everything else.

A line counts as a run when `dispatch` is set and `outcome` is neither `turn` nor `model_review`
(the rule `blyte cost` uses).

## Out of scope

- Budgets, limits and alerts.
- Attributing lines written before this change.
- Charts beyond one bar per day.
