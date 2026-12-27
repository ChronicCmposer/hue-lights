# Defect Log — Hue tool API correctness and round-trip reduction

Format: `T<phase>-NN` entries for Hue tool API phases, with severity (`Critical`/`High`/`Medium`/`Low`/`Info`), category, status (`open`/`fixed`/`deferred`/`blocked`), evidence, description, and resolution or next step. Critical or High defects block the next phase.

The implementing phase owns implementation verification, review, defect classification, and defect logging for its scope. Append entries; never rewrite historical entries. Mirror entries to `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`. Write `No defects found.` plus what was checked when a phase finds none.

Completed phases: T1, T2, T3, T4, T5, T6, T7, T8.

## Phase T1 — Event-confirmed light and group writes with advisory bridge errors — 2026-12-27

### T1-01
- Severity: Medium
- Category: Write confirmation / relative and transient state fields
- Status: deferred
- Evidence: `LightState` and `GroupedLightState` accept `dimming_delta`, `alert`, `dynamics`, and `signaling`, while cached light and grouped-light state snapshots expose only persisted fields such as `on`, `dimming`, `color`, `color_temperature`, and `mode`. `HueStoreBackend::confirm_write` compares every requested JSON field in `matches_requested`, so a literal `hue_set_light` or `hue_set_group` using only relative or transient fields can time out with `unconfirmed` even when the bridge accepted the PUT. Phase T1 covers absolute `on`, dimming, color, and color-temperature confirmation with hermetic tests; the live-bridge environment was unavailable for a bridge-specific check of transient-field events.
- Description: Confirmation matching does not translate relative deltas into expected absolute state or define completion semantics for transient commands.
- Resolution or next step: Deferred to a follow-up after the T4/T5 composite writer work: derive expected absolute brightness for `dimming_delta` from the pre-PUT cache, define confirmation semantics for `alert`, `dynamics`, and `signaling`, and add regression tests. Existing no-op and absolute-state writes are unaffected.

### T1-02
- Severity: Low
- Category: Bounded wait / injected timeout overflow
- Status: fixed
- Evidence: Review of the initial confirmation loop found that `Instant::now() + self.confirmation_timeout` could panic for an injected timeout near `Duration::MAX`. The loop now stores `Instant::now()` and compares `elapsed >= confirmation_timeout` with `saturating_sub` for the remaining sleep. `backend_test` includes `huge_confirmation_timeout_waits_for_event_without_overflow`, which confirms a write under `Duration::MAX` after a confirming SSE event and passes.
- Description: Computing a deadline by adding an arbitrary injected duration could overflow `Instant` instead of remaining bounded by elapsed time.
- Resolution or next step: Fixed in `core/harness/src/backend.rs` with the regression test above.

Verification note (not a code defect): opt-in live bridge checks for whether a no-op write emits an event and for the exact error-array envelope were environment-blocked. The repository-root `.env` is absent, and `HUE_LIVE_BRIDGE`, `HUE_LIVE_MUTATE`, `HUE_BRIDGE_CERT_SHA256`, `HUE_APPLICATION_KEY`, and `HUE_BRIDGE_HOST` are unset. Hermetic loopback tests cover no-op immediate confirmation, advisory HTTP 2xx errors with and without a confirming event, and live-GET fallback. No open Critical or High defect remains.


## Phase T2 — Cache merge safety for partial events — 2026-12-27

### T2-01
- Severity: Info
- Category: Cache merge / empty-object semantics
- Status: deferred
- Evidence: `merge_value` in `core/harness/src/state.rs` treats every incoming empty object `{}` as absent, matching `null`. `//core/harness:store_test` `event_update_with_empty_objects_preserves_cached_state_and_adds_nothing` shows `on: {}`, `dimming: {}`, `color_temperature: {}`, `color: {"xy": {}, "gamut": {}}`, and an absent `dynamics: {}` leave the cached snapshot unchanged. `event_update_replaces_arrays_and_scalars_while_merging_objects` shows arrays, including an empty array, replace the cached value while nested objects merge, and `event_update_with_null_gamut_preserves_cached_color_fields` covers the `gamut: null` reproduction. Recursion depth is bounded by the JSON nesting limit applied when seed and event bodies are parsed into `serde_json::Value`.
- Description: A future CLIP v2 field whose legitimate value is an empty object cannot be stored or cleared through an `update` event, because `{}` is interpreted as absent by the settled merge rule (design decision Q11).
- Resolution or next step: Deferred by design; revisit only if a concrete state field needs an empty object as a meaningful value, and keep the rule documented in `core/harness/README.md`.

No other defects found. Checked recursive nested-object merge and immutable `id`/`type` handling, `null` and empty-object skipping, array and scalar replacement, add/update/delete and wholesale-replacement paths, bounded recursion, comment-free Rust sources, ownership/modes (`999:992`, files `0660`), focused `//core/harness` build and tests, and synchronized plan copies. No open Critical or High defect. Phase T2 gate: passed.

## Phase T3 — Compact read output and read freshness metadata — 2026-12-27

### T3-01
- Severity: Info
- Category: Read freshness metadata / conservative timestamps
- Status: deferred
- Evidence: `HueStoreBackend::read_timestamp` reports the oldest `updated_at` across the resource types read for a result, and `hue_list_lights` applies its optional `on` filter in `core/tools/src/read_tools.rs` after the backend returns the light list. `//core/tools:read_tools_test` `list_lights_on_filter_selects_matching_lights` and `compact_rows_omit_absent_optional_fields_without_nulls` cover filtering and omission; `//core/harness:backend_test` `read_results_report_cache_or_live_source_and_snapshot_timestamp` covers `cache`/`live` source, exact `as_of`, bridge/light/group/scene reads, and live fallback; `//core/harness:store_test` `snapshots_track_last_update_time_from_the_injected_clock` covers clock-driven snapshot timestamps and `oldest_updated_at`.
- Description: For a filtered light list, `as_of` is the oldest timestamp among all cached light snapshots before filtering, and for group reads it spans all room, zone, grouped_light, and light snapshots rather than only the requested group. The timestamp can therefore be older than the returned rows (conservative, never fresher than the data), and `core/tools/README.md` and `core/harness/README.md` document this behavior.
- Resolution or next step: Deferred; if per-row or per-group timestamps become necessary, extend the read result or backend read API to carry metadata per snapshot and recompute after filtering.

No other defects found. Checked strict list schemas and rejection of `fresh_within_ms` and wrong-type/unknown arguments, compact null-free rows for lights/groups/scenes, `on` filter behavior for compact and detailed output, full-shape `detail` parity, `get_light`/`get_group` full output with metadata, injected-clock timestamp determinism in store and backend tests, cache/live source reporting, absence of secrets in new metadata and logs, comment-free changed Rust sources, ownership/modes (`999:992`, files `0660`), focused `//core/tools` and `//core/harness` build and tests, and synchronized plan copies. No open Critical or High defect. Phase T3 gate: passed.

## Phase T4 — `hue_set` declarative and batch writer — 2026-12-27

### T4-01
- Severity: Low
- Category: Error handling / rejected-value echo
- Status: fixed
- Evidence: Review of `core/harness/src/backend.rs` found resolved duplicate-target errors constructed as `duplicate target: light {id}` and `duplicate target: grouped_light {id}`, echoing a requested ID or resolved identifier. The messages now report only the target index and resource kind; `//core/harness:backend_test` `set_targets_rejects_duplicates_that_resolve_to_the_same_resource` asserts `target 2: duplicate target: light`, rejects both `light-1` and `Desk` from the message, and confirms no PUT. Tool-level duplicate selectors reject before the backend call with only the argument path.
- Description: Duplicate resolved target diagnostics could echo an input resource ID, contrary to the fail-without-echo rule.
- Resolution or next step: Fixed in `HueStoreBackend::build_plans` with a target-index prefix and no identifier echo; regression test added.

No other defects found. Checked selector resolution, candidate-listing ambiguity and unknown-name errors without requested-name echo, per-resolved-kind state validation, duration injection and conflict, duplicate rejection, grouped-versus-fan-out decisions including off membership and `on: true`, missing grouped-light fallback, sequential PUTs with one shared confirmation deadline, partial PUT failures and unconfirmed targets, per-target result fields and path reporting, bounded loops, secret and rejected-value handling, comment-free sources, ownership and modes, focused build, tests and lints, and synchronized plan copies. No open Critical or High defect. Phase T4 gate: passed.

## Phase T5 — `hue_adjust` relative brightness writer — 2026-12-27

No defects found. Checked `factor` multiplication and signed `brightness_delta` addition with round-to-nearest and 0–100 clamping, mutually exclusive adjustment validation, selector and duplicate rejection without value echo, room and zone expansion to member lights, off-light skip reporting and `include_off` behavior without `on`, confirmed-cache brightness reads, duration default 0, reuse of the sequential PUT and shared confirmation deadline pipeline, partial PUT failure and unconfirmed results, skipped result payload fields, bounded target counts, comment-free sources, ownership and modes (`999:992`, files `0660`), focused build, seven-target test/lint run, and synchronized plan copies. No open Critical or High defect. Phase T5 gate: passed.

## Phase T6 — Event-confirmed scene recall — 2026-12-27

### T6-01
- Severity: Low
- Category: Expected-state derivation / read-model serialization
- Status: fixed
- Evidence: Initial `//core/harness:backend_test` run failed four recall tests because serializing `libhue` read-model scene action states wrote `dimming.min_dim_level: null` (and would write null optional `color_temperature` and `color` fields), so expected state never matched the cached light state. `scene_action_fields` now builds expected fields from accessors (`on`, `brightness`, `mirek`, `xy`) without null optional fields; `//core/harness:backend_test`, `//core/harness:e2e_test`, `//core/tools:mutation_tools_test`, and `//core/tools:read_tools_test` pass.
- Description: The scene recall expected-state derivation initially used the read models' derived serialization, whose absent optional fields serialize as JSON nulls instead of being omitted, preventing confirmation matching.
- Resolution or next step: Fixed during implementation in `core/harness/src/backend.rs` by explicitly constructing expected wire-state objects from scene action accessors and recall `dimming` brightness.

No other defects found. Checked expected member-light state from scene `on`, `dimming`, `color_temperature`, and `color` actions plus recall `dimming` override, non-light action skipping, deterministic light ordering, member lookup, immediate confirmation of matching cached members, partial confirmation, shared confirmation deadline and overflow-safe remaining time, disconnected live-GET fallback with per-light errors, scene lookup and not-found behavior, `hue_recall_scene` argument compatibility, success and failure envelope shapes, advisory diagnostics and rejected-value absence, comment-free sources, ownership and modes (`999:992`, files `0660`), focused build, five-target test/lint run, affected read-tools test, and synchronized plan copies. No open Critical or High defect. Phase T6 gate: passed.

## Phase T7 — Per-tool-call metrics JSONL — 2026-12-27

No defects found. Checked append-only `tool-metrics.jsonl` resolution beside the state-update log and create-append-open behavior; one flushed record per tool call in call order with exact fields `tool`, `target_count`, `put_count`, `accept_ms`, `event_ms`, `total_ms`, and `outcome`; known-tool mapping and `unknown` for unrecognized names; injected-clock determinism for single writes, composite writes, skipped adjust targets, scene recalls, cache reads, and live-fetch reads; PUT and target counts, zero phases for reads and skipped targets, validation and unknown-tool outcomes, and bounded `u64` conversion; secret and rejected-value absence from records and warnings; open failure warning without startup failure, write failure warning without changing the tool result, and redacted host warnings; file append after existing content; comment-free sources; ownership and modes (`999:992`, files `0660`); focused build and six-target test/lint run (`6/6`); full `//tools:verify` run; and synchronized plan copies. No open Critical or High defect. Phase T7 gate: passed.

## Phase T8 — Documentation, final audit, and completion — 2026-12-27

### T8-01
- Severity: Low
- Category: Repository hygiene / file ownership and modes
- Status: fixed
- Evidence: Final audit of the changed paths since plan commit `ba99134` found ten tracked files at mode `0600` and worktree directories at mode `0700` instead of the required `0660` and `0770` (`core/harness/BUILD.bazel`, `core/harness/src/actions.rs`, `core/harness/src/harness.rs`, `core/harness/src/lib.rs`, `core/harness/src/host/mod.rs`, `core/harness/src/host/state_path.rs`, `core/libhue/README.md`, `core/libhue/src/error.rs`, `core/libhue/src/mutations.rs`, `core/libhue/tests/mutation_test.rs`). After normalizing repository files to `0660` and directories to `0770` under owner:group `999:992`, the worktree reports 440 files at `0660` and 131 directories at `0770`, with every changed tracked path at `999:992 0660`.
- Description: Changed files and worktree directories did not consistently match the repository rule (`999:992`, directories `0770`, files `0660`).
- Resolution or next step: Fixed by applying `chmod 0660` to repository files and `chmod 0770` to repository directories; no content changed and no regression test applies to filesystem metadata.

### T8-02
- Severity: Low
- Category: Documentation / known limitations completeness
- Status: fixed
- Evidence: Final documentation review found that `core/harness/README.md` and `core/tools/README.md` documented the implemented contracts but their known-limitations coverage omitted the deferred confirmation, empty-object merge, and conservative `as_of` limitations recorded as T1-01, T2-01, and T3-01. Both READMEs now list those limitations, including the literal-writer `dimming_delta`/`alert`/`signaling` confirmation caveat, ignored `dynamics`, empty-object merge semantics, conservative read timestamps, and the fixed 1-second confirmation deadline. `bazel build //... --jobs=1`, the 118-test full suite with `--nocache_test_results`, and `bazel run //tools:verify` all pass.
- Description: Final user-facing documentation did not consolidate the known behavioral limitations from earlier phases.
- Resolution or next step: Fixed in `core/harness/README.md` Known limitations and a new `core/tools/README.md` Known limitations section; plan copies synchronized.

No other defects found. Checked all changed files for comments in Starlark, Rust, Go, C, and header sources (comment lints pass), absence of `WORKSPACE`, no secret literals, no unrelated edits, synchronized package READMEs and plan copies, ownership/modes (`999:992`, directories `0770`, files `0660`), final `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` (118/118), and `bazel run //tools:verify`; opt-in live tests are environment-blocked (`.env` absent and all `HUE_LIVE_*` and trust variables unset). No open Critical or High defect. Phase T8 gate: passed.

## T1-01 follow-up — 2026-12-27

### T1-01
- Severity: Medium
- Category: Write confirmation / relative and transient state fields
- Status: fixed
- Evidence: Added seven hermetic `//core/harness:backend_test` regressions that failed before the fix: derived `dimming_delta` `up` and clamped `down`, `stop` without a brightness event, transient-only `alert`/`dynamics`/`signaling`, `set_group` derived delta, and light and grouped composite `set_targets` derived deltas. All seven pass after the fix, along with the full `backend_test`, `store_test`, `e2e_test`, `read_tools_test`, and `mutation_tools_test` targets.
- Description: Literal light and group writes and composite writes that requested relative `dimming_delta` or transient `alert`/`signaling` fields timed out as `unconfirmed` even when the bridge accepted the PUT, because confirmation matched only persisted cached state.
- Resolution or next step: Fixed in `core/harness/src/backend.rs`. Confirmation fields now omit transient `alert`, `dynamics`, and `signaling`; `dimming_delta` with action `up` or `down` and an explicit `brightness_delta` is converted to expected absolute `dimming.brightness` from the pre-write cached brightness, clamped to 0–100; `stop` and omitted `brightness_delta` are treated as transient. A write whose remaining confirmation fields are empty confirms once the PUT is accepted and the resource exists in the cache. README and plan known-limitations notes updated.
