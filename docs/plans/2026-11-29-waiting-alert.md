# Plan: the top bar says which other surface is waiting on you

Date: 2026-11-29. Spec: `docs/specs/2026-11-29-waiting-alert.md`.

Verified on `main` at 5a175609: the page (`crates/blyte-cli/assets/surface/index.html`) has
`isSurfaceWaiting(s)` and `updateSwitcherWaitingDot(surfaces)`, called after both `/api/surfaces`
fetches; each surface has string `name`, `state`, boolean `current`, and `url` (string or null).
Page tests run the inline script under node (`tests/test_surface_page_runs_working.rs`).

### Task WA1

**Goal:** next to the surface switcher, show which other surfaces are waiting on you and why, and
make it a way to get there. Why: the dot alone does not say which surface or whether it is blocked.

**Depends on:** none.

**Files:** `crates/blyte-cli/assets/surface/index.html`; create
`crates/blyte-cli/tests/test_surface_page_waiting_alert.rs`.

**What to build:**

- Markup: directly after the `#surface-switcher` button, a
  `<button id="surface-waiting-alert" class="surface-waiting-alert" type="button" hidden></button>`.
  Style it as a small pill in the page's existing tokens (rust border and text, as the
  `waiting on you` badge in the dropdown), `[hidden]` hides it, text does not wrap and is cut with
  an ellipsis at 40 characters' width.
- `waitingSurfaces(surfaces)`: pure. Returns the entries that are objects, not `current`, and for
  which `isSurfaceWaiting` is true, sorted with `approval` before `replied`, then by `name`.
- `formatWaitingAlert(waiting)`: pure. Empty list: `""`. One: `{name} needs your approval` for
  `approval`, `{name} replied` for `replied`. More: `{n} waiting: {name} (approval), {name}
  (replied)` in the given order.
- `waitingAlertTarget(waiting)`: pure. The `url` when exactly one is waiting and its `url` is a
  non-empty string; otherwise `null`.
- `updateSwitcherWaitingAlert(surfaces)`: sets the button's text and `title` (the full text) and
  hides it when the text is empty. Call it wherever `updateSwitcherWaitingDot` is called. Like that
  function, it returns at once when `document` is undefined or the element is missing.
- Click: if `waitingAlertTarget` of the latest list is a string, `window.location.assign` it;
  otherwise open the switcher dropdown the way a click on `#surface-switcher` does.
- Leave the dot and `updateSwitcherWaitingDot` as they are.

No fallbacks: a surface whose state is not `approval` or `replied` is never listed; nothing is
guessed for a missing `url` (the dropdown opens instead, as specified). Add no comments.
Existing tests pass unmodified.

**Tests** (`tests/test_surface_page_waiting_alert.rs`; copy the node harness helpers from
`tests/test_surface_page_runs_working.rs`, do not import across test files):

1. `waitingSurfaces` drops the current surface, idle and working surfaces, and non-objects, and
   orders `[b replied, c approval, a replied]` as `c, a, b`.
2. `formatWaitingAlert([])` is `""`.
3. One approval: `alpha needs your approval`. One reply: `alpha replied`.
4. Two: `2 waiting: alpha (approval), notes (replied)`.
5. `waitingAlertTarget`: one with `url` `http://127.0.0.1:1/#token=x` gives that string; one with
   `url` null gives `null`; two with addresses give `null`.
6. With a fake `document` holding the element: `updateSwitcherWaitingAlert` with one waiting
   surface sets the text and `hidden` false; with none, `hidden` true and empty text.
7. The page's HTML contains `id="surface-waiting-alert"` immediately after the switcher button's
   closing tag.

Run: `cargo test -p blyte --test test_surface_page_waiting_alert` and
`cargo test -p blyte --test test_surface_page`.

**Commit message:** `feat: the top bar names the other surfaces waiting on you`
