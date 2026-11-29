# Usage page: plan

Spec: `docs/specs/2026-11-29-usage-page.md`.

Order: U1 and U3 in parallel; U2 after U1; U4 after U2 and U3.

Rules for every task: no fallbacks (when something is missing or does not match, fail with an error
that names it; never substitute a default, a guess or an empty result); no added comments apart
from documentation comments; existing tests pass, changed only where a task says so; example
surface names in code, tests and text are `alpha` and `notes`.

## The `/api/usage` contract (U2 builds it, U3 reads it)

`GET /api/usage` or `GET /api/usage?since=<unix seconds>`.

```json
{
  "generated_at": 1795990000,
  "since": null,
  "log": "/home/u/.local/state/blyte/usage.jsonl",
  "log_exists": true,
  "unreadable_lines": 0,
  "totals": { "cost_usd": 12.5, "unpriced": 1, "lines": 40, "runs": 6,
              "input": 1000, "cached": 800, "output": 200, "thinking": 50 },
  "by_day":     [ { "day": "2026-11-28", "cost_usd": 0.0, "unpriced": 0, "lines": 0, "runs": 0, "input": 0, "cached": 0, "output": 0, "thinking": 0 } ],
  "by_kind":    [ { "kind": "conversation", "...": "the same eight fields" } ],
  "by_surface": [ { "surface": "s0123456789abcdef", "name": "alpha", "last_ts": 1795980000, "...": "the same eight fields" },
                  { "surface": null, "name": null, "last_ts": 1795000000, "...": "the same eight fields" } ],
  "by_repo":    [ { "repo": "/work/alpha", "...": "the same eight fields" } ],
  "by_model":   [ { "model": "m1", "...": "the same eight fields" } ]
}
```

The eight fields of a group: `cost_usd` (sum of the prices that are present), `unpriced` (lines
whose `cost_usd` is absent or null), `lines`, `runs`, `input`, `cached`, `output`, `thinking`.

### Task U1

**Goal.** Each usage line written by a surface, or by a run started from one, records the surface's
id and name, so usage can be reported by surface.

**Depends on:** none. **Siblings:** U3 adds `crates/blyte-cli/assets/usage/index.html` separately;
it is not in this worktree and nothing here needs it.

**Files.** `crates/blyte-cli/src/usage_log.rs`, `crates/blyte-cli/src/task_runner.rs`,
`crates/blyte-cli/src/model_review.rs`, `crates/blyte-cli/src/serve.rs`,
`crates/blyte-cli/src/surface_start.rs`, `crates/blyte-agent/src/shell.rs`; any other file only
to add the two new fields to an existing `usage_log::Entry` literal; new tests
`crates/blyte-cli/tests/test_usage_surface.rs` and `crates/blyte-agent/tests/test_shell_env_surface.rs`.

**What to build.**

1. `usage_log::Entry` gains, after `session`:
   ```rust
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub surface: Option<String>,
   #[serde(default, skip_serializing_if = "Option::is_none")]
   pub surface_name: Option<String>,
   ```
2. In `usage_log.rs`:
   ```rust
   pub const SURFACE_ID_ENV: &str = "BLYTE_SURFACE_ID";
   pub const SURFACE_NAME_ENV: &str = "BLYTE_SURFACE_NAME";
   /// The surface a usage line belongs to: `(id, name)`.
   pub fn surface_from(id: Option<String>, name: Option<String>) -> (Option<String>, Option<String>)
   ```
   A value that is empty after trimming counts as absent. When the id is absent the result is
   `(None, None)` whatever the name is. When the id is present the name is returned as given
   (`None` if absent): an id with no name is recorded as it is, never given a made-up name.
3. Both places that build an `Entry` (`build_usage_entry` in `task_runner.rs`, and
   `record_model_review_usage` in `model_review.rs`) set the two fields from
   `surface_from(std::env::var(SURFACE_ID_ENV).ok(), std::env::var(SURFACE_NAME_ENV).ok())`.
4. `serve.rs`: where a surface sets `BLYTE_SESSION` at start, it also sets `BLYTE_SURFACE_ID` to
   its surface id and `BLYTE_SURFACE_NAME` to its surface name. Always, replacing any inherited
   value (unlike `BLYTE_SESSION`, which is kept when already set).
5. `blyte-agent/src/shell.rs`: `scrub_harness` keeps `BLYTE_SURFACE_ID` and `BLYTE_SURFACE_NAME`
   as well as `BLYTE_SESSION`. Put the three names in one
   `pub const KEPT_BLYTE_ENV: &[&str]` and use it in the loop; update the two documentation
   comments that say "except `BLYTE_SESSION`".
6. `surface_start.rs`: add both names to `STRIPPED_ENV_VARS`.

**Tests.**

`crates/blyte-cli/tests/test_usage_surface.rs`:
- `surface_from(Some("s1"), Some("alpha"))` is `(Some("s1"), Some("alpha"))`.
- `surface_from(None, Some("alpha"))` and `surface_from(Some("  "), Some("alpha"))` are `(None, None)`.
- `surface_from(Some("s1"), None)` and `surface_from(Some("s1"), Some(""))` are `(Some("s1"), None)`.
- An `Entry` with both fields set, appended with `usage_log::append` to a file in a temporary
  directory and read back with `usage_log::read`, is equal to the original, and the line on disk
  contains `"surface":"s1"` and `"surface_name":"alpha"`.
- An `Entry` with both `None` serialises with no `surface` key at all.
- A line as written before this change (no `surface`, no `surface_name`) is read with both `None`.
- `STRIPPED_ENV_VARS` contains both names.

`crates/blyte-agent/tests/test_shell_env_surface.rs`: `KEPT_BLYTE_ENV` is exactly
`["BLYTE_SESSION", "BLYTE_SURFACE_ID", "BLYTE_SURFACE_NAME"]`; and, with `BLYTE_SURFACE_ID`,
`BLYTE_SURFACE_NAME` and `BLYTE_OTHER_THING` set in the process environment, a
`std::process::Command` passed through `scrub_harness` has an explicit removal
(`get_envs()` yields `(name, None)`) for `BLYTE_OTHER_THING` and none for the two surface names.

Unit test in `task_runner.rs` beside the existing tests of `build_usage_entry` (use the existing
`usage_log::ENV_LOCK`): with both variables set, the entry carries them; with neither set, both are
`None`. Restore the environment afterwards.

Run: `python3 scripts/test-changed.py`.

**Commit message:** `feat: usage lines record the surface they came from`

### Task U2

**Goal.** A surface answers `GET /api/usage` with the aggregated report in "The `/api/usage`
contract" above, built from the machine's usage log.

**Depends on:** U1 (it reads `Entry::surface` and `Entry::surface_name`). **Siblings:** U3 writes
the page; U4 serves the page at `/usage`. Do neither here.

**Files.** New `crates/blyte-cli/src/usage_report.rs`; the module declaration beside
`usage_log`'s; `crates/blyte-cli/src/serve.rs` (the route only); new test
`crates/blyte-cli/tests/test_usage_report.rs`; `docs/usage.md` (one short paragraph on the route).

**What to build.**

```rust
pub struct Group { cost_usd: f64, unpriced: u64, lines: u64, runs: u64, input: u64, cached: u64, output: u64, thinking: u64 }
pub struct Report { /* the fields of the contract, serialisable with serde */ }
/// `log` is the usage log's path; `since` keeps lines with `ts >= since`.
pub fn build(log: &Path, since: Option<u64>, now: u64) -> Result<Report, String>
pub fn kind_of(entry: &usage_log::Entry) -> &'static str
pub fn utc_day(ts: u64) -> String   // "2026-11-28"
```

- Read the file line by line. A blank line is ignored. A line that does not parse as an `Entry`
  adds one to `unreadable_lines` (counted over the whole file, whatever `since` is) and is
  otherwise left out. Do not use `usage_log::read`, which drops such lines without counting them.
- The file not existing is not an error: `log_exists` is false and every group is empty or zero.
  Any other error opening or reading it is `Err` naming the path and the error.
- `kind_of`: `review` when `outcome == "model_review"`; else `research` when `research`; else
  `implementer` when `dispatch` is `Some`; else `conversation`.
- A line is a run when `dispatch` is `Some` and `outcome` is neither `turn` nor `model_review`.
- `cost_usd` of a group is the sum over lines whose price is present; a line with no price adds
  one to `unpriced` and nothing to the sum.
- `by_day`: one group per UTC day that has lines, ascending by day. `by_kind`, `by_surface`,
  `by_repo`, `by_model`: descending by `cost_usd`, ties broken by the key ascending (in
  `by_surface` the group with no surface sorts last among ties).
- `by_surface` groups by `Entry::surface`. `name` is the `surface_name` of the group's line with
  the greatest `ts` that has one, else null. `last_ts` is the greatest `ts` in the group. Lines
  with no surface form one group with `surface` and `name` null; it is present only when such
  lines exist.
- `totals` covers every counted line. `since` and `generated_at` (`now`) are echoed.
- Route, in `serve.rs`: `GET /api/usage` (other methods: the existing method-not-allowed
  response). It is under `/api/`, so the existing token check already covers it; add it to the
  list `authenticated_api_get_routes` returns if that list is how such routes are enumerated for
  tests. Query `since`: absent means no lower bound; present and not a base-10 `u64` is a 400 with
  `since must be unix seconds, got <value>`. When `usage_log::default_path()` is `None` the answer
  is a 404 with `the usage log is switched off (BLYTE_USAGE_LOG=off)`. An `Err` from `build` is a
  500 with its message. Use the file's existing helpers for JSON responses, errors and query
  parameters.

**Tests** (`crates/blyte-cli/tests/test_usage_report.rs`, each writing its own log in a temporary
directory):
- `kind_of` for the four kinds, including a line with `research` true and `outcome`
  `model_review` (it is `review`).
- `utc_day(0)` is `1970-01-01`; `utc_day(86399)` is `1970-01-01`; `utc_day(86400)` is
  `1970-01-02`; `utc_day(1795996800)` equals the date `date -u -r 1795996800 +%F` prints (work it
  out and write the literal).
- A log of six lines (two surfaces `alpha` and `notes`, one line with no surface, two days, two
  repositories, two models, one line with no price, one `turn` line, one `model_review` line)
  gives the exact `totals` and the exact groups in the exact order, checked field by field.
- A surface whose name changed: `name` is the later one.
- `since` drops earlier lines from every group and from `totals`, and keeps a line whose `ts`
  equals `since`.
- A log with one valid line, one blank line and two lines of rubbish: `unreadable_lines` is 2 and
  `totals.lines` is 1.
- A path that does not exist: `log_exists` false, `totals.lines` 0, every list empty.
- A path that is a directory: `Err` whose message contains the path.
- Route, using the helpers the existing route tests in this crate use (see
  `tests/test_surface_page.rs` and the tests of `/api/surfaces`): 403 without the token; 200 with
  it, the body parsing to the contract's keys; 400 for `since=abc` with the message above; 405 for
  `POST`.

Run: `python3 scripts/test-changed.py`.

**Commit message:** `feat: a surface reports usage across the machine at /api/usage`

### Task U3

**Goal.** A single-file usage page that reads `/api/usage` and shows usage across every surface on
the machine.

**Depends on:** none. **Siblings:** U1 changes what is recorded and U2 builds `/api/usage`; neither
is in this worktree. U4 will serve this file at `/usage` and link to it. Write the page against
the contract above; do not add a route.

**Files.** New `crates/blyte-cli/assets/usage/index.html`; new test
`crates/blyte-cli/tests/test_usage_page.rs`.

**What to build.** One HTML file with inline CSS and one inline script, no external requests
apart from the shared assets the surface page (`crates/blyte-cli/assets/surface/index.html`)
already loads. Take the colour variables, fonts and light/dark handling from that page so the two
look alike. Title `Usage - blyte`.

Layout, top to bottom:
- A bar: `<a id="usage-back" href="/">Back to the surface</a>`, the heading `Usage`, and a range
  control `#usage-range` with three buttons `data-range="7d"`, `"30d"`, `"all"` (labels
  `7 days`, `30 days`, `All time`; `30d` selected at first; the selected one has
  `aria-pressed="true"`).
- `#usage-status`: hidden when all is well; otherwise the error text.
- `#usage-totals`: four figures: cost, runs, lines, and tokens (input + output + thinking, with
  cached shown beside it).
- `#usage-notes`: one line per condition that holds: `{n} lines have no price and are not in the
  cost`, `{n} lines in the log could not be read`, `No usage recorded yet at {log}` (when
  `log_exists` is false).
- `#usage-days`: one bar per entry of `by_day`, height in proportion to `cost_usd`, each with a
  `title` of `{day}: {cost}`; a caption `Days are UTC days`.
- Four tables: `#usage-by-surface` (Surface, Cost, Runs, Lines, Last used), `#usage-by-kind`,
  `#usage-by-repo`, `#usage-by-model` (Name, Cost, Runs, Lines).

Behaviour:
- The token is `window.sessionStorage.getItem("blyte.surface.token")`; send it in the header the
  surface page uses for its `/api/` requests (read the name there). No token: show
  `Open this page from a surface: its token is missing` in `#usage-status` and make no request.
- A response that is not 200: show `Could not load usage: {status} {error text from the body}` in
  `#usage-status` and clear the figures; do not show zeros in their place.
- Choosing a range reloads.

Functions, top level in the script, pure, pinned by the tests:
- `formatUsd(n)`: `USD 0.00`, `USD 12.50`, `USD 2,847.27`; a value that is not a finite number
  throws `Error("not a cost: " + n)`.
- `formatCount(n)`: `0`, `999`, `19,780`.
- `rangeSince(range, nowSecs)`: `"7d"` gives `nowSecs - 7 * 86400`, `"30d"` gives
  `nowSecs - 30 * 86400`, `"all"` gives `null`; anything else throws
  `Error("unknown range: " + range)`.
- `usageUrl(since)`: `/api/usage` for `null`, `/api/usage?since=<n>` otherwise.
- `surfaceLabel(row)`: `row.name` when present; else `row.surface` when present; else
  `Not from a surface`.
- `usageNotes(report)`: the array of note strings above, in that order, empty when none holds.
- `barHeights(days, maxPx)`: for each day `Math.round(maxPx * cost_usd / greatest cost_usd)`;
  all zero when the greatest is zero; `[]` for no days.

**Tests** (`crates/blyte-cli/tests/test_usage_page.rs`): run the inline script under node the way
`crates/blyte-cli/tests/test_surface_page_runs_working.rs` does (copy its helpers into this file,
pointed at the usage page), and assert every value and every thrown error listed above for the
seven functions, plus: the file contains each id named in the layout, the three `data-range`
values, the text `Days are UTC days`, and no `http://` or `https://` URL.

Run: `python3 scripts/test-changed.py`.

**Commit message:** `feat: a usage page for every surface on the machine`

### Task U4

**Goal.** Every surface serves the usage page at `/usage` and its top bar links to it.

**Depends on:** U2 and U3.

**Files.** `crates/blyte-cli/src/serve.rs`, `crates/blyte-cli/assets/surface/index.html`, new
test `crates/blyte-cli/tests/test_usage_route.rs`, `docs/usage.md`.

**What to build.**
- `serve.rs`: `const USAGE_HTML: &str = include_str!("../assets/usage/index.html");` and
  `GET /usage` answering with it as HTML, beside the handling of `/` (no token needed, as for `/`;
  other methods: method not allowed).
- Surface page: in the top bar, at the far end from the surface switcher, a link
  `<a id="usage-link" class="usage-link" href="/usage">Usage</a>`, styled like the bar's other
  quiet controls. No `target`: it opens in the same tab, where the token is.
- `docs/usage.md`: a short section on the usage page: where it is, what it shows, that surfaces
  are named only on lines recorded from this version on, that days are UTC and costs are in USD.

**Tests** (`crates/blyte-cli/tests/test_usage_route.rs`): `GET /usage` without a token is 200,
HTML, and contains `id="usage-totals"`; `POST /usage` is 405; the surface page contains
`id="usage-link"` with `href="/usage"` and no `target=` on that element.

Run: `python3 scripts/test-changed.py`.

**Commit message:** `feat: surfaces serve the usage page and link to it`
