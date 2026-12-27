---
status: in-progress
phase: 3
updated: 2026-12-27
---

# Implementation Plan — hue-lights: Hue tool API correctness and round-trip reduction

## Goal

Make the Hue tool surface in `core/tools` and `core/harness` trustworthy and cheap in model round trips, based on the observations and design grilling of 2026-12-27. The finished work has these results:

- Writes are event-confirmed: `hue_set_light`, `hue_set_group`, and every new writer wait for the confirming SSE event under a bounded deadline instead of optimistically merging requested fields into the cache.
- A bridge `errors` entry on an HTTP 2xx write response is advisory; the confirming event decides the verdict and the bridge text is diagnostic only. An unconfirmed write returns a stable `unconfirmed` error category with per-target results.
- Cache merges are safe for partial events: nested objects merge recursively, and `null` or `{}` never erases cached data.
- List tools return compact rows by default (`hue_list_lights` with an `on` filter, `hue_list_groups`, `hue_list_scenes`), with `detail: true` for the full shape and `source`/`as_of` metadata on reads.
- New `hue_set` (declarative selectors, batch targets, optional `duration`) and `hue_adjust` (per-light relative brightness) tools execute server-side on new `HueBackend` methods, with the off-light policy, per-target results, and one shared confirmation deadline.
- `hue_recall_scene` uses the same event-confirmed model via the scene's stored actions.
- Every tool call writes one secret-free record to a per-call metrics JSONL beside the state log, with accept, event, and total timings.
- The existing nine tools remain, with the changed output and confirmation contracts documented in `core/tools/README.md` and `core/harness/README.md`.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including contract compatibility, error and secret handling, bounded waits and buffers, comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in the phase's defect log. Use IDs `T<phase>-NN` in `/root/dev/hue-lights-hue-tool-api/docs/defects/2026-12-26-hue-lights.md` and in the run-local `.ralph/<run>/defects.md` when a run directory exists. Record an entry for every defect and write `No defects found.` when none are found. Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a regression test.

Git and release rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy in any phase. This plan needs no `libharness` release and changes no shared config schema.
- Never force-push and never rewrite existing history.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through environment variables and are not part of the default verify gate.
- Use `--jobs=1` for heavy Rust compilation or linking.

## Context and Decisions

All decisions come from the design grilling of 2026-12-27; the existing plan `docs/plans/2026-12-26-hue-lights.md` is complete.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Target the repository's `hue_tools` nine-tool surface and `HueStoreBackend`; treat only real gaps, not already-present behavior (SSE mirror, pooled client, sequential requests) | The transcript described a different client stack; several suggestions are already implemented here | Design grilling Q1 |
| Fix correctness (event-confirmed writes, safe merge) before compact output, composite tools, and metrics | New composite tools would inherit the optimistic-echo bug if it stayed | Design grilling Q2 |
| Reproduce each observation first as hermetic failing-then-passing regression tests; use one-off opt-in live runs only for bridge-specific facts | Committed tests protect the fix; the loopback e2e mock covers most behavior | Design grilling Q8, Q19 |
| Writes wait for the confirming SSE event under a shared bounded timeout (default about 1 s, injectable for tests); reply carries `verified` and observed state; no optimistic `SetApplied` | A false `ok` is worse than a slower true answer | Design grilling Q9 |
| Bridge `errors` in an HTTP 2xx write response are advisory: the confirming event decides; error text is surfaced only when confirmation fails; already-matching cached state counts as confirmed; real HTTP/transport failures remain errors | Removes false "communication issues" without hiding real failures | Design grilling Q10 |
| `ResourceSnapshot::merged` recursively merges nested objects, treats `null` and `{}` as absent, and replaces scalars and arrays; full snapshots still replace wholesale | Partial CLIP v2 events must not erase cached fields | Design grilling Q11 |
| Add two writers: `hue_set` (declarative selectors, batch targets, optional `duration`) and `hue_adjust` (`factor` and/or `brightness_delta`); no separate `hue_fade` | Tool definitions cost prompt tokens; `duration` covers fades and `hue_adjust` covers relative arithmetic | Design grilling Q12 |
| Composite writes execute through new `HueBackend` methods implemented in `HueStoreBackend`; `hue_tools` only validates and forwards | Only the harness holds the store, listener, and group data needed for resolution and confirmation | Design grilling Q4 |
| Selectors accept an ID or a case-insensitive exact name with optional `kind`; ambiguity is a validation error listing candidates; explicit IDs always accepted | Removes the read-before-write turn without risking a wrong light | Design grilling Q13 |
| Group policy: use one grouped-light PUT when equivalent; fan out to member lights when the request must affect currently-off members (for example `on: true` or an off-member target); report which path was taken | Group writes skip off lights; the harness owns that rule and makes it visible | Design grilling Q5 |
| Grouped-light writes confirm against the grouped-light event; fan-out confirms per light | The reply describes the write actually made | Design grilling Q26 |
| Existing `hue_set_light`/`hue_set_group` stay literal one-PUT low-level writers; `hue_set`/`hue_adjust` carry the policy | Two subtly different room semantics would be a trap | Design grilling Q22 |
| `hue_set` takes one uniform `targets: [{target, state}]` list; `duration` is optional and defaults to 0 on the new writers; `duration` together with `state.dynamics` is a validation error; existing tools keep the bridge default | One strict schema shape; immediate toggles by default, explicit fades | Design grilling Q20, Q25 |
| New tools default to `dynamics.duration = 0`; existing writers pass caller state literally (no injection) | Matches the "snappy by default on new tools" decision while keeping primitives literal | Design grilling Q6, Q25 |
| Composite writes send PUTs sequentially, then wait for all confirming events under one shared deadline; per-target results are best effort; top-level `ok` only when all confirmed | Collapses confirmation latency without stressing the bridge CPU | Design grilling Q15, Q16 |
| `hue_adjust` computes per-light brightness from the confirmed cache, rounds to the nearest integer, clamps 0–100; skips off lights by default and reports them as `skipped`; `include_off: true` adjusts without turning on | Deterministic and verifiable; "make everything less bright" means visible lights | Design grilling Q14, Q27 |
| `hue_recall_scene` becomes event-confirmed using the scene's stored actions as expected state; already-matching members need no event | One confirmation model across every mutating tool | Design grilling Q24 |
| List tools return compact rows by default (lights: id, name, on, brightness, color; groups: id, name, kind, grouped_light_id, on, brightness; scenes: id, name, group_id); `detail: true` restores the full shape; `hue_get_*` stays full by default; `hue_list_lights` gains an `on` filter | Cuts the 27-light payload to actionable rows | Design grilling Q3, Q23 |
| Reads return `source: cache|live` and `as_of`; no `fresh_within_ms` argument | The event-confirmed cache is fresh while connected; metadata shows when it is not | Design grilling Q17 |
| Unconfirmed writes return `ok: false` with the new `unconfirmed` error category, per-target results, and bridge diagnostics | Distinguishes "no confirming event" from `timeout` (bridge never answered) | Design grilling Q18 |
| Metrics land last, in a separate append-only JSONL beside the state log: one record per tool call with tool, target count, PUT count, `accept_ms`, `event_ms`, `total_ms`, outcome, no secrets | Keeps the state-log record shape pure and adds no prompt tokens | Design grilling Q7, Q21 |

## Phases

### Phase T1: Event-confirmed light and group writes with advisory bridge errors

- [x] T1.1 Reproduce first (red): add hermetic tests that fail on current behavior — a `hue_set_light` reply returns before any confirming event and an immediate read shows the requested state (optimistic echo), and a PUT that returns HTTP 200 with an `errors` entry while the confirming event shows the requested state returns an error. If the opt-in live bridge environment is available, run one-off checks for whether a no-op write emits an event and for the exact error-array envelope; otherwise record the environment-blocked evidence.
- [x] T1.2 Rework `core/harness` write confirmation: remove the optimistic `SetApplied` dispatch from `HueStoreBackend::set_light`/`set_group` and delete the unused `SetApplied` action/reducer arm if nothing else uses it. After a PUT is accepted, wait for an event-applied cache state matching the requested fields on the written resource under an injectable timeout (default about 1 s). An already-matching cached state confirms immediately; a disconnected listener falls back to one live GET and compares.
- [x] T1.3 Make HTTP 2xx mutation responses with bridge `errors` advisory in `core/libhue` and `core/harness`: capture the error messages as diagnostics and let the event/live-GET confirmation decide. Keep non-2xx, transport, TLS, empty/malformed envelope, and protocol failures as errors.
- [x] T1.4 Update the tool contract: add the `unconfirmed` error category on the existing envelope/ToolFailure path; carry `verified` and `observed` on successful `hue_set_light`/`hue_set_group` results alongside `resource_id`, `resource_type`, and `state`; return `ok: false`, category `unconfirmed`, per-target results, and bridge diagnostics when confirmation fails. Never echo rejected values or secrets. Extend the `HueBackend` write result contract so diagnostics reach the tool layer.
- [x] T1.5 Add and update tests: confirmed write, optimistic read during the wait, instant no-op confirmation, `unconfirmed` timeout with diagnostics, advisory error array with confirming event, real HTTP failure, disconnected-listener live-GET fallback, state log without `set_applied`, and tool envelope field/category tests.
- [x] T1.6 Update `core/tools/README.md` and `core/harness/README.md` for confirmation, advisory errors, `unconfirmed`, and the reply shape.
- [x] T1.7 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/libhue:mutation_test //core/libhue:client_test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T1.8 Review and log defects: review wait bound and shutdown behavior, lock scope, confirmation matching, error-category mapping, secret handling, state-log changes, comment-free sources, ownership and modes; log `T1-NN`; commit locally.

### Phase T2: Cache merge safety for partial events

- [x] T2.1 Change `ResourceSnapshot::merged` to merge nested objects recursively, skip `null` and empty `{}` incoming values, keep `id`/`type` immutable, and replace scalars and arrays when present. Keep seed, live fetch, and `ResourcesStored` wholesale replacement, and keep `Add` events replacing the snapshot.
- [x] T2.2 Add hermetic regression tests for the `gamut: null` reproduction, empty-object events, nested partial updates preserving untouched fields, array and scalar replacement, and add/delete/update behavior; update any existing merge expectations.
- [x] T2.3 Update `core/harness/README.md` for the merge rules.
- [x] T2.4 Verify: `bazel test //core/harness:store_test //core/harness:backend_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` and `bazel build //core/harness/... --jobs=1`.
- [x] T2.5 Review and log defects: review merge edge cases (empty object as legitimate value, arrays, deep nesting), bounded behavior, comment-free sources, ownership and modes; log `T2-NN`; commit locally.

### Phase T3: Compact read output and read freshness metadata

- [x] T3.1 Change list tools to compact default rows: `hue_list_lights` rows with id, name, on, brightness, and present color fields (xy or color temperature, omitting absent fields rather than emitting nulls) plus an optional `on` boolean filter; `hue_list_groups` rows with id, name, kind, grouped_light_id, on, brightness; `hue_list_scenes` rows with id, name, group_id. `detail: true` on each list tool returns the existing full shape; `hue_get_light`/`hue_get_group` stay full by default.
- [x] T3.2 Track last-update time per snapshot in the store (using the existing injected clock) and add `source: "cache"|"live"` plus `as_of` to read results; do not add a `fresh_within_ms` argument.
- [x] T3.3 Update strict schemas and handlers in `core/tools`, and update focused tests for compact rows, `on` filter, `detail`, null-free rows, source metadata, and full-shape detail parity.
- [x] T3.4 Update `core/tools/README.md` and `core/harness/README.md` for compact shapes, filters, detail, and freshness metadata.
- [x] T3.5 Verify: `bazel build //core/tools/... //core/harness/... --jobs=1` and `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T3.6 Review and log defects: review schema strictness, backward documentation, filter semantics, timestamp determinism in tests, secret handling, comment-free sources, ownership and modes; log `T3-NN`; commit locally.

### Phase T4: `hue_set` declarative and batch writer

- [x] T4.1 Extend `HueBackend` with composite write methods and implement them in `HueStoreBackend`: selector resolution (explicit ID anywhere, or case-insensitive exact name with optional `kind`; ambiguity or unknown name is a validation error listing candidates), grouped-light-versus-fan-out policy per Q5, sequential PUTs followed by one shared confirmation deadline, per-target best-effort results, and a reported path (`grouped_light` or `lights`).
- [x] T4.2 Add the `hue_set` schema and handler in `core/tools`: `targets: [{target, state}]` uniform list, target selector object, `LightState`/`GroupedLightState` validation per resolved kind, optional `duration` defaulting to 0 (reject `duration` together with `state.dynamics`), duplicate target rejection or merge, and the `unconfirmed`/per-target result envelope from T1.
- [x] T4.3 Keep `hue_set_light`/`hue_set_group` as literal one-PUT writers; do not apply name resolution or fan-out policy to them.
- [x] T4.4 Add deterministic tests for selector resolution, ambiguity and unknown-name errors, schema validation, duration default and conflict, grouped-versus-fan-out decisions (including off membership and `on: true`), shared confirmation deadline, partial failures, per-target results, path reporting, and no secret or rejected-value echo.
- [x] T4.5 Update `core/tools/README.md` and `core/harness/README.md` for the new tool, selector rules, group policy, confirmation deadline, and result shape.
- [x] T4.6 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T4.7 Review and log defects: review selector ambiguity handling, fan-out correctness, confirmation deadline sharing, partial-failure reporting, bounded loops, comment-free sources, ownership and modes; log `T4-NN`; commit locally.

### Phase T5: `hue_adjust` relative brightness writer

- [x] T5.1 Add the `hue_adjust` schema and handler: target selectors (same selector object as `hue_set`), mutually exclusive `factor` and `brightness_delta`, optional `duration` defaulting to 0, optional `include_off` defaulting to false.
- [x] T5.2 Implement adjustment in `HueStoreBackend`: expand room/zone targets to member lights, read each light's confirmed brightness, compute factor multiplication or delta addition, round to the nearest integer, clamp 0–100, skip off lights by default and report them as `skipped`, adjust stored brightness without turning on when `include_off: true`, and reuse the T4 write/confirmation pipeline and per-target results.
- [x] T5.3 Add deterministic tests for factor and delta math, rounding, clamping, mutual exclusion, group expansion, off-light skip and `include_off`, skipped result entries, duration default, confirmation and partial failure.
- [x] T5.4 Update `core/tools/README.md` and `core/harness/README.md`.
- [x] T5.5 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T5.6 Review and log defects: review arithmetic bounds, off-light policy, target expansion, confirmation reuse, comment-free sources, ownership and modes; log `T5-NN`; commit locally.

### Phase T6: Event-confirmed scene recall

- [x] T6.1 Make `hue_recall_scene` event-confirmed: wait for confirming events on the scene's member lights using the scene's stored actions as expected state under the shared deadline, treat already-matching members as confirmed, fall back to a live GET confirmation when the listener is disconnected, and report `verified`, observed per-light results, or `unconfirmed` with diagnostics.
- [x] T6.2 Update the `HueBackend` recall contract, `core/tools` handler/reply envelope, and keep the existing recall arguments unchanged.
- [x] T6.3 Add tests for confirmed recall, no-op recall, partial confirmation, unconfirmed timeout, disconnected fallback, and bridge error diagnostics.
- [x] T6.4 Update both package READMEs.
- [x] T6.5 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T6.6 Review and log defects: review expected-state derivation from scene actions, member lookup, deadline behavior, envelope compatibility, comment-free sources, ownership and modes; log `T6-NN`; commit locally.

### Phase T7: Per-tool-call metrics JSONL

- [x] T7.1 Add a metrics writer in `core/harness` that appends one secret-free JSONL record per tool call to `tool-metrics.jsonl` beside the resolved state-update log, with tool name, target count, PUT count, `accept_ms`, `event_ms`, `total_ms`, and outcome. A metrics write failure prints a non-secret warning to stderr and does not change the tool result.
- [x] T7.2 Instrument the write paths and tool-executor boundary to record accept, event, and total timings for single and composite writes, recalls, and reads that trigger a live fetch, using the injected clock so tests are deterministic.
- [x] T7.3 Add tests for record shape, ordering, timing fields, read/write/recall coverage, no secrets in records, and failure behavior when the metrics file cannot be opened or written.
- [x] T7.4 Document the metrics path, record fields, and failure behavior in `core/harness/README.md`.
- [x] T7.5 Verify: `bazel build //core/... --jobs=1` and `bazel test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test //core/harness:host_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] T7.6 Review and log defects: review secret absence, bounded records, deterministic timing, failure handling, comment-free sources, ownership and modes; log `T7-NN`; commit locally.

### Phase T8: Documentation, final audit, and completion

- [ ] T8.1 Update `core/tools/README.md`, `core/harness/README.md`, `AGENTS.md` only if a rule changed, and the plan notes for the final tool surface, schemas, confirmation model, merge rules, metrics, and known limitations.
- [ ] T8.2 Audit changed files: no comments in Starlark, Rust, Go, C, or header sources; no `WORKSPACE`; ownership `999:992`, directories `0770`, files `0660`; no secret literals; no unrelated edits; docs synchronized with behavior.
- [ ] T8.3 Run final verification: `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`, and `bazel run //tools:verify`. Run opt-in live tests if the environment is configured and record the evidence; otherwise record environment-blocked evidence.
- [ ] T8.4 Review the complete diff and defect logs, fix or classify remaining defects, log `T8-NN`, and mark the plan complete only when no open Critical or High defects remain; commit locally without pushing, tagging, publishing, or deploying.
- [ ] T8.5 Record completion notes in this plan: final tool list and schemas, confirmation and merge behavior, metrics path, verification evidence, and known limitations.

## Notes

- Created 2026-12-27 from the completed design grilling Q1–Q27. No implementation has started.
- Phases run in sequence T1 through T8; each phase ends with its verification commands, review, defect log entries (`T<phase>-NN`), and a local commit.
- No `libharness` change, pin update, or release is needed by this plan. The confirmation timeout and metrics writer are internal to `core/harness`; no shared config fields or new third-party crates are added.
- The existing nine tools keep their names. Their list outputs, write confirmation fields, error categories, and read metadata change as specified in the decisions above.
- Hermetic tests must stay deterministic: use the loopback e2e mock bridge for SSE events and PUT responses, the injected clock for timestamps and timings, and injected short confirmation timeouts for timeout tests.
- All sources stay comment-free, and all new or changed files use owner `999:992`, directories `0770`, files `0660`.
- Phase T1 gate: passed 2026-12-27. Red regression tests proved the optimistic echo and advisory-error false failure; `SetApplied` was removed, writes confirm from cache/event/live GET under an injectable 1 s default timeout, HTTP 2xx bridge errors are diagnostics, and tools return `verified`/`observed` or an `unconfirmed` envelope. `bazel build //core/... --jobs=1` succeeded; the T1.7 eight-target test/lint command passed 8/8; `bazel test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1. Opt-in live bridge checks were environment-blocked: `.env` is absent in the repository root and `HUE_LIVE_BRIDGE`, `HUE_LIVE_MUTATE`, `HUE_BRIDGE_CERT_SHA256`, `HUE_APPLICATION_KEY`, and `HUE_BRIDGE_HOST` are unset. Review found no open Critical or High defect; T1-01 is Medium deferred, and T1-02 was fixed during review.
- Phase T2 gate: passed 2026-12-27. `ResourceSnapshot::merged` now merges nested objects recursively, skips incoming `null` and empty `{}` values, keeps `id`/`type` immutable, and replaces arrays and scalars through `merge_value`; seed, live-fetch, and `ResourcesStored` wholesale replacement and `add` event replacement are unchanged. `//core/harness:store_test` adds regression coverage for `gamut: null`, empty-object updates, nested partial merges, array and scalar replacement including an empty array, and add/update/delete behavior. `bazel build //core/harness/... --jobs=1` succeeded; `bazel test //core/harness:store_test //core/harness:backend_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. Review found no open Critical or High defect; T2-01 is Info deferred for the intentional empty-object-as-absent interpretation.
- Phase T3 gate: passed 2026-12-27. Read tools return `source: "cache"|"live"` and `as_of` from per-snapshot store timestamps; list tools default to compact null-free rows, `detail: true` restores full shapes, and `hue_list_lights` supports the `on` boolean filter with strict schemas and no `fresh_within_ms` argument. `ResourceSnapshot` carries clock-stamped `updated_at` on seed, live fetch, `ResourcesStored`, and add/update events, and `StoreState::oldest_updated_at` supplies list and group timestamps. `bazel build //core/tools/... //core/harness/... --jobs=1` succeeded; `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. README updates document compact shapes, filters, detail, and freshness metadata. Review found no open Critical or High defect; T3-01 is Info deferred.
- Phase T4 gate: passed 2026-12-27. `HueBackend::set_targets` resolves explicit IDs or case-insensitive exact names with optional kind, rejects unknown and ambiguous selectors with candidate lists, validates grouped-light constraints for group targets, rejects duplicate resolved targets, and reports `grouped_light` or `lights` paths. `hue_set` validates a uniform `targets` list, rejects duplicate selectors, injects `duration` default 0, rejects `duration` with `state.dynamics`, and returns success or partial-failure per-target results through the existing envelope. Group writes use one grouped-light PUT unless an off member must be turned on or no grouped-light resource exists, sequential PUTs share one confirmation deadline, and `hue_set_light`/`hue_set_group` remain literal one-PUT writers. `bazel build //core/... --jobs=1` succeeded; the exact T4 focused test and lint command passed 7/7. README updates document the new tool, selectors, group policy, deadline, and result shape. Review fixed T4-01 (duplicate-target echo), added its regression test, and found no open Critical or High defect.
- Phase T5 gate: passed 2026-12-27. `HueBackend::adjust_brightness` and `HueStoreBackend` expand room and zone targets to member lights, read confirmed cached brightness, apply `factor` multiplication or signed `brightness_delta` addition with round-to-nearest and 0–100 clamp, skip off lights by default with `skipped` results, and adjust off lights without `on` when `include_off` is true. `hue_adjust` validates selector-shaped targets, exactly one of `factor` or `brightness_delta`, duration default 0, and `include_off` default false, and returns adjusted/skipped per-target results through the `hue_set` sequential PUT and shared confirmation pipeline. `bazel build //core/... --jobs=1` succeeded; the exact T5 focused test and lint command passed 7/7. README updates document the new tool and backend behavior. Review found no defects and no open Critical or High defect.
- Phase T6 gate: passed 2026-12-27. `HueBackend::recall_scene` returns `SceneRecallResult` with `verified`, per-light `SceneLightResult` observations and optional errors, and advisory diagnostics; `HueStoreBackend` refreshes when disconnected, derives expected member-light state from scene actions (`on`, `dimming`, `color_temperature`, `color`) with recall `dimming` overriding brightness, confirms already-matching members immediately, waits for member-light events under the shared confirmation deadline, and falls back to per-light live GETs when the listener is disconnected. `hue_recall_scene` keeps its `id`/`recall` arguments, returns `verified` and per-light `results` on success, and returns an `unconfirmed` or first per-light error envelope with `results` and diagnostics on failure. `bazel build //core/... --jobs=1` succeeded; the exact T6 focused test and lint command passed 5/5; `//core/tools:read_tools_test` passed 1/1. README updates document the recall confirmation contract. Review fixed T6-01 (null-bearing read-model serialization in expected state) and found no other defect and no open Critical or High defect.
- Phase T7 gate: passed 2026-12-27. `core/harness/src/tool_metrics.rs` adds `FileToolMetricsLogger`, `MemoryToolMetricsLogger`, and `ToolExecutor`; the host resolves `tool-metrics.jsonl` beside the resolved state-update log and opens it best-effort, warning and continuing on open failure. Each tool call writes one flushed secret-free JSONL record with `tool`, `target_count`, `put_count`, `accept_ms`, `event_ms`, `total_ms`, and `outcome`, using the injected clock; single and composite writes, scene recalls, skipped writes, cache and live-fetch reads, validation failures, unknown tools, and logger write failures are covered. `bazel build //core/... --jobs=1` succeeded; the exact T7 focused six-target test/lint command passed 6/6; `bazel run //tools:verify` passed all 118 tests. README updates document the metrics path, record fields, timings, and failure behavior. Review found no open Critical or High defect.
