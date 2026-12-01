# Surfaces stopped before 0.84 cannot be resumed

**Problem (2026-12-01).** v0.84.0 (#499) added `SurfaceRuntimeInfo` (`version`, `binary_fingerprint`,
`boot_id`), flattened, to `SurfaceRecord` in `crates/blyte-cli/src/surface_dir.rs`. Every `surface.json`
written by blyte 0.83 or older has none of these keys, so `parse_record_text` fails with
"missing field `version`". `blyte --resume <name>` fails, and so does a bare `blyte`, because loading
the folder's stopped surfaces stops at the first unreadable record. Upgrading blyte leaves every
stopped surface unusable.

**Decision.** Remove `runtime` from `SurfaceRecord`. Nothing reads it: the only uses are
`record.runtime.validate()` in `write_record_in` and `parse_record_text`. The running surface's runtime
lives in `Surface.runtime` (serve.rs) and in the registry entry (`surface_registry::RegistryEntry`),
which keeps it and keeps requiring it. A stopped surface's record describes a process that has exited,
so the binary it ran is not needed to resume it. `SurfaceRecord` has no `deny_unknown_fields`, so records
written by 0.84 and 0.85 (which have the keys) still parse; the keys are ignored.

## Task S1: drop the runtime from the surface record

**Depends on:** none.

**Goal.** `surface.json` files written by any blyte version, with or without `version`,
`binary_fingerprint` and `boot_id`, load again, so surfaces stopped before 0.84 can be resumed.

**Files.**
- `crates/blyte-cli/src/surface_dir.rs`: remove the `#[serde(flatten)] pub runtime: SurfaceRuntimeInfo`
  field from `SurfaceRecord`, the `record.runtime.validate()?;` line in `write_record_in`, the
  `if let Err(e) = record.runtime.validate() { ... }` block in `parse_record_text`, and the
  `use crate::surface_version::SurfaceRuntimeInfo;` import if it becomes unused.
- `crates/blyte-cli/src/serve.rs`: remove `runtime: runtime.clone(),` from the `SurfaceRecord { ... }`
  literal (around line 3084). Leave the `RegistryEntry` and `Surface` literals as they are.
- Every test that builds a `SurfaceRecord { ... }` literal: remove its `runtime: ...` field. These are in
  `crates/blyte-cli/tests/`: `test_surfaces_stopped.rs`, `test_review_notify.rs`, `test_clean_surfaces.rs`,
  `test_surface_dir.rs`, `test_serve.rs`, `test_surface_in_place_runs.rs`, `test_surface_liveness.rs`,
  `test_surface_resume_memory.rs`, `test_surface_version.rs`, `test_dispatch_notify.rs`,
  `test_surface_notify.rs`, `test_requests.rs` (find them with `grep -rln "SurfaceRecord {" crates/`). Only
  the field inside `SurfaceRecord` literals goes: `RegistryEntry`, `Surface` and other structs keep their
  `runtime`. Remove any import or local variable that becomes unused as a result. Let
  `cargo build --tests` find each site rather than editing files you have not confirmed need it.
- `crates/blyte-cli/tests/test_surface_version.rs`: rewrite the test as described below.

**What to build.** Only the field removal above. Do not add a default, an `Option`, or a placeholder
version for records: the record no longer carries a runtime at all. Do not change `RegistryEntry`, its
validation, or the registry's treatment of entries without runtime fields (those stay rejected, as
the existing registry assertions and `test_surfaces_cmd.rs` check). No fallbacks.

**Tests.**
1. In `test_surface_version.rs`, rename
   `surface_record_and_registry_entry_round_trip_runtime_and_reject_missing_fields` to
   `surface_record_omits_runtime_and_registry_entry_requires_it` and change only its `SurfaceRecord`
   half:
   - build the record without `runtime`, write it with `write_record_in`, and assert that the raw JSON
     has no `version`, `boot_id` or `binary_fingerprint` key (`raw_record.get("version").is_none()`, and
     likewise for the other two);
   - `read_record_in` returns a record equal to the one written;
   - the legacy `surface.json` already in the test
     (`{"id":"s00000000000000a2","name":"legacy","pid":123,"port":0,"session_id":"s","started_at":1}`)
     now loads: `read_record_in(&legacy_dir, "s00000000000000a2")` is `Ok`, with name `legacy`,
     pid `123`, session_id `s` and started_at `1`;
   - add a record as written by 0.85, with the runtime keys present, in a third directory
     `s00000000000000a3`:
     `{"id":"s00000000000000a3","name":"newer","pid":7,"port":0,"session_id":"s3","started_at":2,"version":"0.85.0 (055df959)","binary_fingerprint":{"path":"/x/blyte","size":1,"modified_secs":1,"modified_nanos":0},"boot_id":"b"}`
     and assert that it loads with name `newer` and pid `7`.
   - Keep the registry half of the test unchanged: it still writes the runtime keys into the entry and
     still rejects the legacy registry entry.
2. In `crates/blyte-cli/tests/test_surfaces_stopped.rs`, add a test
   `stopped_surface_written_before_runtime_fields_is_listed`. Use the existing helpers in that file to
   set up a main checkout and its surface directory the way the neighbouring tests do; write the legacy
   JSON above (with an id and name valid for that setup, pid of a process that is not running) directly
   to `<surface dir>/surface.json`, then call the same listing function the neighbouring tests call for
   stopped surfaces and assert that it succeeds and lists that surface by name. Read the neighbouring
   tests first and follow their pattern exactly.

Run: `cargo test -p blyte-cli --test test_surface_version --test test_surfaces_stopped --test test_surface_dir`,
then the full gate.

Both new assertions on loading the legacy record fail on the current code ("missing field `version`").

**How.** The field removal in tests is mechanical. Delete the `runtime:` line(s) inside each
`SurfaceRecord { ... }` literal by hand, using `cargo build --tests -p blyte-cli` to list the remaining
sites. Some literals pass the runtime over several lines (for example
`runtime: blyte_cli::surface_version::SurfaceRuntimeInfo::current().unwrap(),`). Remove the whole
field, not just its first line.

**Constraints.** Registry behaviour and its tests are unchanged. Apart from the files named above,
existing tests pass unmodified. No new comments.

**Commit message:**

```
fix(surface): load surface records written before 0.84

Surface records no longer carry the runtime info added in 0.84; nothing
read it, and requiring it made every surface stopped by an older blyte
unreadable, so neither `blyte --resume` nor a bare `blyte` could start.
The registry entry keeps and still requires the runtime.
```
