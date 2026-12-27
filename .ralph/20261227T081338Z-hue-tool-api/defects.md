# Defect Log — Hue tool API correctness and round-trip reduction

Format: `T<phase>-NN` entries for Hue tool API phases, with severity (`Critical`/`High`/`Medium`/`Low`/`Info`), category, status (`open`/`fixed`/`deferred`/`blocked`), evidence, description, and resolution or next step. Critical or High defects block the next phase.

The implementing phase owns implementation verification, review, defect classification, and defect logging for its scope. Append entries; never rewrite historical entries. Mirror entries to `/root/dev/hue-lights-hue-tool-api/docs/defects/2026-12-26-hue-lights.md`. Write `No defects found.` plus what was checked when a phase finds none.

Completed phases: T1, T2.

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
