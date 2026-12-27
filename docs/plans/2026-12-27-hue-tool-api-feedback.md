---
status: complete
phase: 6
updated: 2026-12-27
---

# Implementation Plan — hue-lights: write outcome taxonomy, freshness, and transition visibility

## Goal

Address the model feedback on the Hue tool surface, treating each observation as a hypothesis to verify with hermetic tests before changing behavior. The finished work has these results:

- Accepted writes that are not yet echoed by the bridge no longer read as failures: the envelope returns `ok: true` with `verified: false`, a stable per-target `status` (`applied_verified`, `applied_unverified`, `partial`, `rejected`, `transport_error`), and a per-target `reason` code. Genuinely failed writes keep `ok: false`.
- Write results report `pre_state`, `expected`, and `post_state` explicitly alongside the existing `observed` field, plus `changed_fields`, `affected_light_ids`, `skipped_light_ids`, `written_at`, and an echoed `request_id`.
- A `verify` switch (`false` or `{poll_ms, max_ms}`) controls confirmation polling, defaults to on, scales `max_ms` with the requested transition duration, and returns `verification_attempts` and `confirmed_at`.
- Reads report per-resource freshness (`source`, `as_of`, `stale`), fix the `as_of` freeze so it advances with the resource actually read, and accept `fresh: true` and `max_age_ms`.
- Reads expose transition state (`dimming` current/target, `dynamics` status, duration, started/ends/remaining) and `color_mode`/`min_dim_level` on compact rows by default, with the group-versus-member reporting asymmetry and transition cancel rule documented.
- List tools accept an `ids` filter; clamp and rounding rules are documented.
- Any bridge-specific fact (dynamics read fields, bridge clock, cancel behavior, color mode values) is confirmed from committed fixtures or an opt-in live bridge check before it is modeled; unverified facts are documented as limitations instead of invented.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests. Reproduce each reported gap first with a failing-then-passing hermetic test using committed fixtures, loopback mock servers, injected clocks, and injectable timeouts. Use opt-in live-bridge checks only for bridge-specific facts (`HUE_LIVE_BRIDGE=1`; mutations also need `HUE_LIVE_MUTATE=1` and must restore original state).
2. **Verify** using the phase's exact Bazel commands. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules: contract compatibility, error and secret handling, bounded waits and buffers, lock scope, comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in `docs/defects/2026-12-26-hue-lights.md`. Use IDs `F<phase>-NN`. Record an entry for every defect and write `No defects found.` when none are found.

Git and release rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy in any phase. No `libharness` release or shared config schema change is expected.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Preserve existing tool names. Existing fields stay present and keep their meaning; new fields and arguments are additive except where recorded in Decisions below.

## Decisions

| Decision | Rationale | Source |
|----------|-----------|--------|
| Accepted-but-unverified writes return `ok: true` with `verified: false` and per-target `status`/`reason`; rejected or transport failures stay `ok: false` | Keeps callers reading `ok` from seeing an applied write as failure without breaking the documented `ok` meaning for hard failures | User answer 2026-12-27 |
| Read work includes per-resource freshness (`source`, `as_of`, `stale`) and `fresh: true` / `max_age_ms` controls | The frozen `as_of` made a brightness ramp unprovable; a live-read control removes cache ambiguity | User answer 2026-12-27 |
| Transition fields appear on compact read rows by default | Answers the fade question in one call | User answer 2026-12-27 |
| Verification is on by default with `poll_ms` 500 and `max_ms` 5000, and default `max_ms` grows to cover an explicit transition duration plus a margin | Short writes get confirmation; long fades are not cut off | User answer 2026-12-27 |
| The plan covers all feedback items; bridge-specific claims are verified or documented as limitations instead of invented | Treat feedback as observations, not instructions | User answer 2026-12-27 |
| Existing `observed` field, `verified`, `path`, `skipped`, and tool names are preserved | Additive contract evolution avoids breaking current consumers | api-contracts-philosophy |

## Phases

### Phase F1: Write outcome taxonomy and explicit write state

- [x] F1.1 Reproduce first (red): add hermetic tests in `//core/harness:backend_test` and `//core/tools:mutation_tools_test` that fail on current behavior — an accepted PUT with no confirming event returns `ok:false`/`unconfirmed` instead of `ok:true` with `status: applied_unverified` and a reason; a write result has no `pre_state`/`expected`/`post_state`/`changed_fields`/`affected_light_ids`/`skipped_light_ids`/`written_at`/`request_id`.
- [x] F1.2 Extend `core/tools` write result types: add a stable per-target `WriteStatus` (`applied_verified`, `applied_unverified`, `partial`, `rejected`, `transport_error`) and `reason` code (`confirmed`, `no_state_echo`, `poll_window_expired`, `verification_disabled`, `http_error`, `transport_error`, and other categories as needed) owned by `core/tools`, plus `pre_state`, `expected`, `post_state`, `changed_fields`, `affected_light_ids`, `skipped_light_ids`, `written_at`, and `request_id` on `HueWriteResult` and `TargetWriteResult`. Keep `observed`, `verified`, `path`, and `skipped` unchanged in meaning.
- [x] F1.3 Update `HueStoreBackend` to capture pre-write state, expected confirmation fields, post-verdict state, the set of fields that differed between requested/expected and observed, and, for grouped-light writes, the member light IDs affected or skipped because they are off. Record `written_at` from the injected harness clock. Derive the per-target status and reason from the actual PUT outcome and confirmation result; do not invent bridge timestamps.
- [x] F1.4 Update tool envelopes in `core/tools`: accepted writes, including accepted-but-unverified ones, return `ok: true` with `verified` and per-target `status`/`reason`; hard failures (validation, PUT rejection, transport error) keep `ok: false` with per-target results. Accept an optional `request_id` argument on write tools (bounded visible string) and echo it in the write result; apply the same per-light status/reason to `hue_recall_scene` results while preserving its envelope rules. Never echo rejected values or secrets.
- [x] F1.5 Add regression tests for confirmed, accepted-unverified, rejected, transport-error, partial-target, group fan-out with skipped off members, `request_id` echo, `written_at`, changed-field calculation, and secret-free output.
- [x] F1.6 Update `core/tools/README.md` and `core/harness/README.md` for the new statuses, reasons, fields, and `request_id`.
- [x] F1.7 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:mutation_tools_test //core/tools:read_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] F1.8 Review and log defects (`F1-NN`); commit locally.

### Phase F2: Verification switch and poll observations

- [x] F2.1 Reproduce first (red): add hermetic tests with an injected clock and sleeper that fail on current behavior — write tools reject `verify`, return no `verification_attempts` or `confirmed_at`, and cannot poll at a caller-supplied interval or window.
- [x] F2.2 Add the `verify` argument to `hue_set_light`, `hue_set_group`, `hue_set`, and `hue_adjust`: `false` disables waiting, or an object with optional `poll_ms` (positive bounded integer, default 500) and `max_ms` (positive bounded integer, default `max(5000, duration + margin)` when a duration is supplied). Add strict schema validation and `additionalProperties: false`.
- [x] F2.3 Replace the fixed confirmation loop in `core/harness/src/backend.rs` with a per-call bounded poll loop using the injected clock and a test sleeper seam: one shared deadline across all targets, bounded attempts, no lock held across waits, and cancellation limited to the call. Return `verification_attempts` (ordered `{at_ms, observed}` entries), `confirmed_at` (injected-clock timestamp or absent), and the `verification_disabled` reason when verification is off. Keep the live-GET fallback for a disconnected listener and the existing transient-field confirmation rules.
- [x] F2.4 Add tests for default-on verification, `verify: false`, custom `poll_ms`/`max_ms`, long-duration default `max_ms` scaling, one shared deadline, attempt cap, `confirmed_at`, and timeout when the poll window expires.
- [x] F2.5 Update both package READMEs for the `verify` argument, defaults, scaling rule, and response fields.
- [x] F2.6 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] F2.7 Review and log defects (`F2-NN`); commit locally.

### Phase F3: Read freshness, advancing `as_of`, and live-read controls

- [x] F3.1 Reproduce first (red): add hermetic tests in `//core/harness:backend_test`, `//core/harness:store_test`, and `//core/tools:read_tools_test` that fail on current behavior — a group read whose grouped-light brightness changed reports the old `as_of` from an unchanged member/room snapshot; read results lack per-resource `source`/`stale`; `fresh: true` and `max_age_ms` are rejected as unknown arguments.
- [x] F3.2 Fix `as_of` semantics: a read's `as_of` advances to the newest snapshot timestamp among the resources actually returned, and each returned resource carries its own `source` (`cache` or `live`), `as_of`, and `stale` flag. Define `stale` in the README (cached while the listener is disconnected, or older than a supplied `max_age_ms`). Keep a single coherent snapshot for one list response.
- [x] F3.3 Add `fresh: true` and `max_age_ms` (non-negative integer) to read tools (`hue_list_lights`, `hue_get_light`, `hue_list_groups`, `hue_get_group`, `hue_list_scenes`, `hue_bridge_info`) with strict schema validation: `fresh: true` forces a live refresh/fetch before returning; `max_age_ms` forces it when the returned snapshots are older than the threshold; both together is a validation error or `fresh` wins, decided in the task and documented. Update `HueBackend` read methods so the forced fetch goes through the same bounded live-fetch path.
- [x] F3.4 Add tests for advancing `as_of`, per-resource source/stale, mixed live/cache lists, forced `fresh`, `max_age_ms` below and above snapshot age, invalid arguments, and deterministic timestamps with the injected clock.
- [x] F3.5 Update both package READMEs for freshness fields and read controls, replacing the previous `fresh_within_ms`-excluded note.
- [x] F3.6 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] F3.7 Review and log defects (`F3-NN`); commit locally.

### Phase F4: Transition state, color mode, and transition documentation

- [x] F4.1 Evidence first: inspect committed fixtures and, when the environment is configured, run an opt-in live-bridge read of a light and grouped light while a transition is running to record the exact CLIP v2 fields for `dimming` (current and any target) and `dynamics` (`status`, `speed`, and any duration fields). Record environment-blocked evidence when the live bridge is unavailable. Build committed fixtures from confirmed payload shapes only.
- [x] F4.2 Extend `core/libhue` read models additively for confirmed fields: optional `dynamics` read state on `LightResource` and `GroupedLightResource`, optional target/duration fields only if evidenced, and expose `color_mode` from the existing `mode` field. Absent or empty-object bridge fields stay absent, matching the merge rules.
- [x] F4.3 Surface transition state on reads: compact light and group rows include `dimming` current/target (when known), `dynamics` status plus duration/started/ends/remaining derived from the injected clock and observed writes where the bridge does not supply them, `min_dim_level`, and `color_mode`; full rows (`hue_get_*`, `detail: true`) include the same information. Never emit null optional fields.
- [x] F4.4 Document the group-versus-member reporting asymmetry (grouped light may report interpolated brightness while member lights report the target) in tool descriptions and READMEs, and verify the exact behavior from fixtures or opt-in live output before stating it. Document the transition cancel rule from verified bridge behavior; do not add a `dynamics.cancel` field unless the evidence shows CLIP v2 supports it.
- [x] F4.5 Document the brightness clamping/rounding rule and that brightness is the 0–100 percentage (`min_dim_level` varies per model), noting there is no separate raw unit in CLIP v2.
- [x] F4.6 Add hermetic fixture tests for the new read fields on compact and detailed rows, transition state derivation with the injected clock, absent-field omission, `color_mode`, and tool-description/README assertions where testable.
- [x] F4.7 Update both package READMEs.
- [x] F4.8 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/libhue:models_test //core/libhue:client_test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] F4.9 Review and log defects (`F4-NN`); commit locally.

### Phase F5: List `ids` filter, bridge time evidence, and remaining small friction

- [x] F5.1 Reproduce first (red): tests that fail on current behavior — list tools reject `ids`, `hue_bridge_info` has no `bridge_time`, and write results lack an interpolation expectation helper if one is warranted.
- [x] F5.2 Add an optional `ids` array filter (bounded, unique resource IDs validated at the boundary) to `hue_list_lights`, `hue_list_groups`, and `hue_list_scenes`; return one coherent snapshot with per-row freshness, omit-filtered behavior documented, and reject unknown or duplicate IDs consistently (decided in task and documented).
- [x] F5.3 Evidence first for bridge time: inspect committed fixtures and, when configured, run an opt-in live check for a bridge clock field. If the bridge exposes a time value, add `bridge_time` to `hue_bridge_info` and align write `written_at` with it; if not, document the harness-clock `written_at` limitation instead of inventing a bridge field. Add predicted interpolated-value documentation only if transition math is evidenced from F4.
- [x] F5.4 Add tests for `ids` filtering, validation errors without rejected-value echo, snapshot coherence, and the bridge-time or documented-limitation behavior.
- [x] F5.5 Update both package READMEs.
- [x] F5.6 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] F5.7 Review and log defects (`F5-NN`); commit locally.

### Phase F6: Documentation, final audit, and completion

- [x] F6.1 Update `core/tools/README.md`, `core/harness/README.md`, `core/libhue/README.md` if changed, and plan notes for the final tool surface, schemas, statuses, reasons, freshness controls, transition fields, and known limitations.
- [x] F6.2 Audit changed files for comments, `WORKSPACE`, secret literals, ownership `999:992`, directories `0770`, files `0660`, and unrelated edits.
- [x] F6.3 Run final verification: `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`, and `bazel run //tools:verify --jobs=1`.
- [x] F6.4 Review the complete diff and defect logs, classify remaining defects, mark the plan complete only when no open Critical or High defects remain, and commit locally without pushing, tagging, publishing, or deploying.

## Notes

- Created 2026-12-27 from the model feedback on the completed hue-tool-api plan. Decisions from the four clarifying questions are recorded above.
- Phases run F1 through F6 in sequence; each ends with its verification commands, review, defect log entries (`F<phase>-NN`), and a local commit.
- Hermetic tests use committed fixtures, loopback mock bridge/model servers, injected clocks, injected sleepers, and injectable timeouts. Opt-in live checks stay excluded from the default gate.
- Existing tool names and fields are preserved; new fields and arguments are additive except the accepted-but-unverified write envelope rule, which the user approved.
- Phase F6 gate: passed 2026-12-27. Documentation matches the implemented surface: all read tools accept `fresh`/`max_age_ms`; list tools accept bounded unique `ids`; compact and detailed rows expose `min_dim_level`, `color_mode`, and `dynamics`; grouped-vs-member asymmetry, brightness scaling, absent cancel field, and bridge clock limitation are documented. Audit confirmed comment-free changed sources, no `WORKSPACE`, no secret literals, ownership `999:992`, directories `0770`, files `0660`. Final verification passed: `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` (124/124), and `bazel run //tools:verify --jobs=1`. Review found and fixed F6-01; no open Critical or High defect. Plan complete.
- Phase F4/F5 gate: passed 2026-12-27. Read models expose optional `dynamics` on lights/grouped lights; compact and detailed rows include `min_dim_level`, derived `color_mode`, and `dynamics`; tool descriptions document grouped-vs-member transition asymmetry and grouped-light off-member skipping; brightness 0-100 scaling, no separate raw unit, no cancel field, and no bridge clock (`time_zone` only, so `written_at` is harness time) are documented. List tools accept a bounded unique `ids` filter with validation errors that do not echo rejected values, and all read tools accept `fresh`/`max_age_ms`. `bazel build //core/... --jobs=1` succeeded; focused tests including libhue and comment lints pass. Review found and fixed F5-01; no open Critical or High defect.
- Phase F4/F3 follow-up gate: passed 2026-12-27. Implemented F4.3/F4.6 transition timing derivation from the injected clock and observed writes (`duration_ms`, `started_at`, `ends_at`, `remaining_ms`, with `status: transitioning` fallback) on writes, group/fan-out writes, scene recall, and reads; expired transitions prune and immediate writes clear timing. Aligned `stale` with F3.2 (older than newest row, older than supplied `max_age_ms`, or cached while listener disconnected) and updated all package READMEs. Added hermetic tests in `//core/tools:read_tools_test` and `//core/harness:backend_test` for derived timing on compact/detail/group rows, group/member propagation, expiry and clearing, and kept F3/F4 tests passing. Logged follow-up defect F4-02; no open Critical or High defect.
- Phase F4 gate: passed 2026-12-27. `fresh: true` and `max_age_ms` are accepted on `hue_get_light` and `hue_get_group`, forwarded through backend freshness methods, serve young cache, and trigger live reads for forced, expired, or missing snapshots. `fresh_within_ms` remains rejected. `bazel build //core/... --jobs=1` succeeded; focused tests and comment lints pass. Review found and fixed F4-01; no open Critical or High defect.
- Phase F3 gate: passed 2026-12-27. Read `as_of` now uses the newest contributing snapshot timestamp so grouped reads advance when grouped-light state changes; every read row and single-resource object carries per-resource `source`, `as_of`, and `stale`, with `stale` flagging rows older than the newest row in the same result. `bazel build //core/... --jobs=1` succeeded; focused tests and comment lints pass. Review found and fixed F3-01; no open Critical or High defect.
- Phase F2 gate: passed 2026-12-27. Write tools accept `verify` (boolean or bounded `poll_ms`/`max_ms` window), default to 500 ms polls over a 5000 ms window scaled by write duration, return `verification_attempts` and `confirmed_at`, and use injected-clock-free monotonic boundary timing with an injectable confirmation sleeper. `bazel build //core/... --jobs=1` succeeded; focused tests and comment lints pass. Review found and fixed F2-01 and F2-02; no open Critical or High defect.
- Phase F1 gate: passed 2026-12-27. Write results carry `status`, `reason`, `pre_state`, `expected`, `post_state`, `changed_fields`, `affected_light_ids`, `skipped_light_ids`, `written_at`, and echoed `request_id`; accepted-but-unverified writes return `ok: true` with `verified: false`, while PUT rejection and transport errors keep `ok: false`. `bazel build //core/... --jobs=1` succeeded; the focused seven-target test and lint command passed 7/7. Review fixed F1-01 and F1-02; no open Critical or High defect.
