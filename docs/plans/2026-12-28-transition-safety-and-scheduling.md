---
status: complete
phase: 8
updated: 2026-12-28
---

# Implementation Plan — Transition safety and scheduling resources

## Goal

Fix the seven defects in the `hue_set` long-transition bug report and map the bridge's scheduling
resources (`smart_scene`, `behavior_instance`, `behavior_script`) plus scene create/delete and
read-only device diagnostics, so models can compose multi-hour fades from the bridge's own tools.

The finished work has these results:

- `MAX_TRANSITION_DURATION_MS = 6_000_000` is enforced client-side in `libhue`, published as the
  schema `maximum` for every transition duration field, and exposed as
  `capabilities.max_transition_ms` in `hue_bridge_info`.
- Any non-empty bridge error envelope makes a write fail with `ok: false`, top-level error category
  `rejected`, per-target status `rejected` (nothing applied) or `partial` (some fields landed),
  bridge diagnostics, and the real post-write state in `observed`/`post_state`/`changed_fields`. No
  automatic rollback. No transition timing is recorded for rejected writes.
- After every write attempt (accepted, rejected, or `verify: false`) the harness settles briefly or
  does one live read before filling `observed`/`post_state`/`changed_fields`.
- Default verification `max_ms` is a flat 5000 ms regardless of `duration`; explicit
  `verify.max_ms` still allows a longer wait up to the schema maximum.
- Non-2xx HTTP responses read and parse the bridge error body into diagnostics, falling back to a
  bounded, redacted body string.
- Out-of-cap durations fail pre-flight with no PUT and no state change; multi-hour fades are
  composed by the model through the new scheduling tools, with no harness-side chunking or timers.
- New tools: `hue_list_smart_scenes`, `hue_get_smart_scene`, `hue_create_smart_scene`,
  `hue_update_smart_scene`, `hue_delete_smart_scene`, `hue_list_behavior_scripts`,
  `hue_get_behavior_script`, `hue_list_behavior_instances`, `hue_get_behavior_instance`,
  `hue_create_behavior_instance`, `hue_update_behavior_instance`,
  `hue_delete_behavior_instance`, `hue_create_scene`, `hue_delete_scene`,
  `hue_list_resources`, and `hue_get_resource`. Model tool count goes from 12 to 28.
- `hue_list_resources`/`hue_get_resource` accept only the closed allowlist `device`,
  `zigbee_connectivity`, `device_power`, `device_software_update` and reject other types with a
  validation error listing the allowed types.
- New read tools use the existing cached-store freshness contract (`source`, `as_of`, `stale`,
  `fresh`, `max_age_ms`). New writes use the existing write/verify contract and default 5000 ms
  confirmation cap.
- `behavior_instance.configuration` is validated strictly against the referenced
  `behavior_script.configuration_schema` when that schema is usable; unsupported or missing schemas
  fall back to bridge-side validation.
- The startup snapshot stays unchanged (lights and groups only); new resources are discovered
  through the read tools. Store seeding and event capture already cover all resource types.
- Sensors, entertainment, ecosystem (`homekit`, `matter`, `geolocation`), and `bridge_home` remain
  unmapped. No release, push, tag, or publish is part of this plan.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four
responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix
   failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including
   contract compatibility, error and secret handling, bounded state and buffers, comment-free
   sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in
   Bazel actions.
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN` for phases 1-8.
   Record an entry for every defect and write `No defects found.` when none are found. Each entry
   states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`,
   `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open
   `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a
   regression test.

Defect logs, appended to and never rewritten:

- Repository log: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`
- Run-local mirror: `/root/dev/hue-lights/.ralph/20261228T023618Z-transition-safety-and-scheduling/defects.md`

Git and repository rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy in any phase. This plan needs no release.
- Never force-push and never rewrite existing history.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package
  manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through
  environment variables and are not part of the default verify gate.
- Use `--jobs=1` for heavy Rust compilation or linking.
- Keep the run-local and repository plan copies synchronized:
  `.ralph/20261228T023618Z-transition-safety-and-scheduling/implementation-plan.md` and
  `docs/plans/2026-12-28-transition-safety-and-scheduling.md`.

## Context and Decisions

Settled by design grilling on 2026-12-28 (Q1-Q18), then confirmed by the user.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Fix all seven reported issues in one plan | User scope decision | Grilling Q1 |
| Duration cap is a hardcoded `MAX_TRANSITION_DURATION_MS = 6_000_000` in `libhue`, validated in `state.validate()`, used as schema maximum, exposed as `capabilities.max_transition_ms` in `hue_bridge_info` | No documented limits endpoint; probing mutates lights | Grilling Q2 |
| Rejected writes return `ok: false` with category `rejected`, per-target `rejected`/`partial`, diagnostics, real post-write state, no rollback and no transition timing | Callers must distinguish applied from rejected; rollback writes can fail and surprise | Grilling Q3 |
| Every write attempt is followed by a bounded settle or live read before filling `observed`/`post_state`/`changed_fields` | Response must match a fresh read, including `verify: false` and rejections | Grilling Q4 |
| Default verify `max_ms` is flat 5000 ms; explicit `verify.max_ms` still allows longer waits | Default verification confirms transition start, not completion | Grilling Q5 |
| Non-2xx bodies are parsed as CLIP error envelopes into diagnostics with a bounded redacted fallback; `HueError` carries optional diagnostics and plain failures emit them | Preserves bridge error detail for 400s | Grilling Q6 |
| Multi-hour fades: pre-flight reject over-cap durations; model composes ramps with `smart_scene`/`behavior_instance` tools; no harness-side chunking or timer | User wants tools exposed, model composes; thin host stays non-durable | Grilling Q7 |
| Endpoint scope: `smart_scene`, `behavior_instance`, `behavior_script`, scene create/delete, read-only device diagnostics (`device`, `zigbee_connectivity`, `device_power`, `device_software_update`) | Scheduling plus the minimal write/read support for ramps and diagnostics | Grilling Q8 |
| Surface: generic read pair for diagnostic types; dedicated tools for scheduling resources and scene create/delete | Keeps tool count controlled and validates structured arguments | Grilling Q9 |
| `smart_scene`: full list/get/create/update/delete with validated schema and capped `transition_duration` | Model needs to build and clean up ramp schedules | Grilling Q10 |
| `behavior_instance`: full list/get/create/update/delete with schema-validated configuration; `behavior_script`: list/get | User chose full CRUD; bridge POST/PUT/DELETE confirmed by invalid-payload probes | Grilling Q11 |
| New reads follow cached-store freshness contract | Matches existing tools and store already seeds/events all types | Grilling Q12 |
| New writes follow existing write/verify result contract with 5000 ms default cap | Consistency and reuse of fixed rejection logic | Grilling Q13 |
| Scenes: create + delete only (no update) | Ramp cleanup and creation; updates can delete-and-recreate | Grilling Q14 |
| Startup snapshot unchanged | Avoids growing never-truncated prompt; discovery via read tools | Grilling Q15 |
| Behavior-instance configuration: strict validation when script schema is usable, bridge-side fallback otherwise | Catches typos without blocking on unknown schema constructs | Grilling Q16 |
| Generic diagnostic tools use a closed allowlist of the four diagnostic types | Intentional surface with clear validation error | Grilling Q17 |
| Top-level error category for bridge envelope rejections is new `rejected` | Keeps `http` for transport and `validation` for pre-flight | Grilling Q18 |
| Bridge behavior verified: `behavior_instance` and `smart_scene` accept routes for POST/PUT/DELETE; invalid probe payloads left the bridge unchanged | Confirms option feasible before planning writes | Live probe 2026-12-28 |

## Acceptance Tests From the Bug Report

| Report test | Phase |
|-------------|-------|
| 1. `duration: 10800000` -> hard error naming the max, no state change | P1 validation, P2 schema/tool pre-flight, P3 zero-PUT/harness test |
| 2. Any rejected write -> `ok: false`, lights untouched, `observed` equals pre-write state | P1 envelope rejection, P2 tool error, P3 harness state/result tests |
| 3. `duration: 6000000` accepted, `status: transitioning`, `ends_at` approx now + 100 min | P2 schema acceptance, P3 transition timing test |
| 4. Rejected duration absent from subsequent `dynamics` read | P3 no-transition-on-reject test |
| 5. `observed`/`changed_fields` after write match fresh live read | P3 post-write refresh test |
| 6. `verify` omitted on a long write returns within about 5 s | P2 default `max_ms` test, P3 harness test |
| 7. Pre-flight validation rejects out-of-range duration without a PUT | P1/P2 validation tests, P3 put-count test |

## Phases

### Phase P1: libhue duration cap, rejection diagnostics, and HTTP error bodies

- [x] P1.1 In `core/libhue/src/state.rs`, add public `MAX_TRANSITION_DURATION_MS: u32 = 6_000_000`
  and enforce it in dynamics validation for lights and grouped lights and in scene recall duration
  validation. Validation errors are category `validation` and name the maximum.
- [x] P1.2 In `core/libhue/src/error.rs`, add `ErrorCategory::Rejected` (`"rejected"`) and optional
  diagnostics to `HueError` with a constructor and accessor; keep existing constructors working.
- [x] P1.3 In `core/libhue/src/client.rs`, read the response body on non-2xx responses within the
  response-size bound, parse CLIP error envelope `errors[].description` into redacted diagnostics,
  and fall back to a bounded redacted body snippet. Preserve retry policy and existing timeout and
  malformed-body behavior.
- [x] P1.4 In `core/libhue/src/mutations.rs`, treat any non-empty envelope error list as
  `HueError::rejected` with diagnostics instead of returning `Ok` with diagnostics; only a clean
  envelope proceeds to target confirmation. Update `resources.rs` envelope errors to carry
  diagnostics on their returned errors. Keep `MutationResult` diagnostics behavior coherent (empty
  for accepted mutations).
- [x] P1.5 Update and add tests in `core/libhue/tests/state_test.rs`, `mutation_test.rs`,
  `client_test.rs`, `resource_test.rs`: 6,000,000 accepted, 6,000,001 rejected before any request,
  envelope error -> rejected error with diagnostics and no confirmation success, HTTP 400 body
  parsed and fallback truncated/redacted, advisory diagnostics no longer surface as success.
- [x] P1.6 Verify: `bazel build //core/libhue:libhue --jobs=1` and
  `bazel test //core/libhue:state_test //core/libhue:mutation_test //core/libhue:client_test //core/libhue:resource_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.7 Review and log defects (`P1-NN` or `No defects found.` with what was checked); commit
  locally.

### Phase P2: Tools schemas, verify default cap, and rejected write result contract

- [x] P2.1 In `core/tools/src/schema.rs`, use `MAX_TRANSITION_DURATION_MS` as the `maximum` for
  every transition duration field (`hue_set`, `hue_adjust`, light dynamics, grouped dynamics, scene
  recall) while leaving `signaling.duration` at its own cap. Update `verify` description to the
  flat 5000 ms default and explicit override semantics.
- [x] P2.2 In `core/tools/src/backend.rs`, make `Verification::max_ms` default to the base maximum
  (5000 ms) regardless of `duration_ms`; explicit values stay clamped to `MAX_VERIFY_MAX_MS`. Keep
  `with_duration` for callers only if still needed.
- [x] P2.3 In `core/tools/src/read_tools.rs`, add `capabilities: {"max_transition_ms": 6000000}` to
  the `hue_bridge_info` result using the libhue constant.
- [x] P2.4 In `core/tools/src/mutation_tools.rs` and `outcome.rs`, surface rejected/partial target
  statuses and diagnostics from failed write results with `ok: false` and top-level category
  `rejected` when applicable; keep accepted-but-unverified `ok: true` behavior unchanged. Add any
  status mapping helpers needed by later phases.
- [x] P2.5 Update and add tests in `core/tools/tests/read_tools_test.rs` and
  `mutation_tools_test.rs`: schema maxima, bridge-info capabilities, default verify cap independent
  of long duration, explicit longer `verify.max_ms`, rejected diagnostics in error envelope.
- [x] P2.6 Verify: `bazel build //core/tools/tools --jobs=1` and
  `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P2.7 Review and log defects; commit locally.

### Phase P3: Harness write rejection, transition recording, and observed refresh

- [x] P3.1 In `core/harness/src/backend.rs`, stop recording transition timing for rejected writes:
  only accepted writes push pending transitions and call `record_transition`. Rejected envelope
  errors surface as target failures, never as `applied_unverified`.
- [x] P3.2 Classify rejected writes: `rejected` when no requested field changed, `partial` when at
  least one requested field changed in the post-write live state. Preserve bridge diagnostics and
  never auto-rollback.
- [x] P3.3 Add a bounded post-write observed refresh used after every write attempt including
  rejected writes and `verify: false`: settle through the existing confirmation loop when possible
  or perform one live read, then set `observed`, `post_state`, and `changed_fields` from that
  snapshot. Keep the injectable clock and mock service deterministic; do not break sequence-clock
  tests.
- [x] P3.4 Ensure out-of-cap durations fail before any bridge request (zero PUT metric) and leave
  state untouched; ensure rejected durations never appear in later `dynamics`/transition reads.
- [x] P3.5 Add tests in `core/harness/tests/backend_test.rs` covering acceptance tests 2, 4, 5, and
  7, accepted 6,000,000 transition timing, and `verify: false`/omitted write observed accuracy and
  timing.
- [x] P3.6 Verify: `bazel build //core/harness:harness_lib --jobs=1` and
  `bazel test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P3.7 Review and log defects; commit locally.

### Phase P4: libhue scheduling and diagnostic resource APIs with validation

- [x] P4.1 Add typed `SmartSceneResource`, `BehaviorInstanceResource`, and
  `BehaviorScriptResource` models plus request types in `core/libhue/src/models.rs` (or a new source
  registered in `core/libhue/BUILD.bazel`), and extend `EventResource`/resource type support as
  needed. Keep raw generic JSON reads for the four allowlisted diagnostic resource types.
- [x] P4.2 Add client methods: smart_scene list/get/create/update/delete; behavior_instance
  list/get/create/update/delete; behavior_script list/get; scene create/delete; generic diagnostic
  list/get. Add `post` and `delete` client operations with the same bounded body, retry, redaction,
  and non-2xx body diagnostics as P1. Confirm returned identifiers match target type/id.
- [x] P4.3 Add structural validation: smart_scene requires valid group kind, `metadata.name`,
  well-formed `week_timeslots` (supported start time kinds `time`, `sunrise`, `sunset`; valid
  recurrence days; scene rtype targets), capped `transition_duration`, and valid `state`; scene
  create validates name/group/actions/speed; behavior instance requires `script_id`, boolean
  `enabled`, and object `configuration`.
- [x] P4.4 Add a bounded JSON-schema subset validator for `behavior_script.configuration_schema`
  covering object type, required keys, properties, enum, arrays/items, booleans/numbers/strings,
  and additionalProperties when present. Validate behavior_instance configuration strictly when
  the fetched script schema is usable; pass through to bridge validation when the script is missing
  or the schema uses unsupported constructs.
- [x] P4.5 Add tests in `core/libhue/tests/models_test.rs`, `resource_test.rs`,
  `mutation_test.rs`, and `state_test.rs` for CRUD request methods, envelope rejections,
  smart-scene validation cases, scene validation, and strict/fallback configuration validation.
- [x] P4.6 Verify: `bazel build //core/libhue:libhue --jobs=1` and
  `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:mutation_test //core/libhue:state_test //core/libhue:event_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P4.7 Review and log defects; commit locally.

### Phase P5: Tools read surface and harness read implementations

- [x] P5.1 Extend the `HueBackend` trait in `core/tools/src/backend.rs` with read methods for smart
  scenes, behavior scripts, behavior instances, and generic allowlisted resources, accepting
  `fresh`/`max_age_ms` and returning `HueReadResult` with freshness. Implement them in
  `core/harness/src/backend.rs` from the generic store snapshots with live fallback, matching
  existing read methods.
- [x] P5.2 Add schemas and tool definitions in `core/tools/src/schema.rs` and read tools in
  `core/tools/src/read_tools.rs` for `hue_list_smart_scenes`, `hue_get_smart_scene`,
  `hue_list_behavior_scripts`, `hue_get_behavior_script`, `hue_list_behavior_instances`,
  `hue_get_behavior_instance`, `hue_list_resources`, and `hue_get_resource`. Use compact row plus
  `detail: true` style consistent with existing list tools, freshness arguments on all reads, and
  closed diagnostic-type allowlist with validation error listing allowed types.
- [x] P5.3 Add tests in `core/tools/tests/read_tools_test.rs` and
  `core/harness/tests/backend_test.rs` (as needed for new store read methods): definitions,
  compact/detail shapes, freshness/stale/`fresh`/`max_age_ms`, allowlist rejection, missing ids,
  and secret redaction.
- [x] P5.4 Verify: `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` and
  `bazel test //core/tools:read_tools_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P5.5 Review and log defects; commit locally.

### Phase P6: Write tools and harness write implementations for scheduling resources and scenes

- [x] P6.1 Extend `HueBackend` and write result types in `core/tools/src/backend.rs` for smart scene
  create/update/delete, behavior instance create/update/delete, and scene create/delete, reusing
  the existing write contract fields (`ok`, `verified`, `observed`, `post_state`,
  `changed_fields`, `diagnostics`, `request_id`, verification attempts, 5000 ms default).
- [x] P6.2 Add tool schemas and handlers (`hue_create_smart_scene`, `hue_update_smart_scene`,
  `hue_delete_smart_scene`, `hue_create_behavior_instance`, `hue_update_behavior_instance`,
  `hue_delete_behavior_instance`, `hue_create_scene`, `hue_delete_scene`) with validated arguments
  including `verify` and `request_id`. Pre-flight schema errors remain category `validation`; bridge
  envelope errors map to category `rejected` with per-target status/diagnostics.
- [x] P6.3 Implement the corresponding harness store-backend writes in
  `core/harness/src/backend.rs`: call the P4 libhue operations, confirm through events/store reads
  with the existing verification loop, refresh `observed` after every attempt, record no
  transition timing, and never auto-rollback. Behavior-instance writes validate configuration
  against the referenced script schema when usable.
- [x] P6.4 Add tests in `core/tools/tests/mutation_tools_test.rs` and
  `core/harness/tests/backend_test.rs`: happy-path create/update/delete, event-confirmed
  verification, `verify: false`, rejected bridge response (`ok: false`), invalid configuration
  rejected pre-flight without a request, scene create/delete, and default verify cap behavior.
- [x] P6.5 Verify: `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` and
  `bazel test //core/tools:mutation_tools_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P6.6 Review and log defects; commit locally.

### Phase P7: Host integration, documentation, and focused end-to-end coverage

- [x] P7.1 Update tool-count and definition assertions in `core/harness/tests/host_test.rs`,
  `host_binary_test.rs`, and `e2e_test.rs` from 12 to 28 model tools, and add focused assertions
  for the new tool names and descriptions. Keep the startup snapshot unchanged.
- [x] P7.2 Add hermetic loopback/fixture coverage in `core/harness/tests/e2e_test.rs` or
  `host_test.rs` for listing smart scenes/behavior instances/resources through the model tools
  where the existing harness fixtures support it, without requiring a live bridge.
- [x] P7.3 Update `core/libhue/README.md`, `core/tools/README.md`, and `core/harness/README.md`:
  transition cap and `capabilities.max_transition_ms`, rejected/partial error semantics, HTTP
  error body diagnostics, flat 5000 ms default verification, new tools and diagnostic allowlist,
  scheduling validation and fallback rule, and unchanged startup snapshot.
- [x] P7.4 Verify: `bazel build //core/... --jobs=1` and
  `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P7.5 Review and log defects; commit locally.

### Phase P8: Final verification and defect audit

- [x] P8.1 Run the full gate:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`.
- [x] P8.2 Audit the complete plan diff for acceptance tests 1-7 coverage, ownership/modes
  (`999:992`, directories `0770`, files `0660`), comment-free sources, no host tools in Bazel
  actions, docs/README accuracy, synchronized run-local and repository plan copies, clean
  `git diff --check`, and no open `Critical` or `High` defect.
- [x] P8.3 Mark this plan complete (`status: complete`, phase 8) in both copies, log defects
  (`P8-NN` or `No defects found.`), and commit locally. No push, tag, publish, deploy, or release.

## Notes

- 2026-12-28: Phase P1 complete (P1.1-P1.7). Verification: `bazel build //core/libhue:libhue --jobs=1` passed; `bazel test //core/libhue:state_test //core/libhue:mutation_test //core/libhue:client_test //core/libhue:resource_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; `bazel build //core/... //tools/... --jobs=1` passed 50 targets. Review found no code defect; defect P1-01 fixed the Phase P1.6 build target typo. No open Critical or High defect; Phase P2 may proceed.

- 2026-12-28: Phase P2 complete (P2.1-P2.7). Verification: `bazel build //core/tools/tools --jobs=1` passed; `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; compatibility check `bazel build //core/... //tools/... --jobs=1` passed 50 targets. Review found no defects; no open Critical or High defect. Phase P3 may proceed.

- 2026-12-28: Phase P3 complete (P3.1-P3.7). Verification: `bazel build //core/harness:harness_lib --jobs=1` passed; `bazel test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4. Review found no code defects; obsolete advisory-success tests were updated to the rejected-write contract. No open Critical or High defect; Phase P4 may proceed.

- 2026-12-28: Phase P4 complete (P4.1-P4.7). Verification: `bazel build //core/libhue:libhue --jobs=1` passed; `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:mutation_test //core/libhue:state_test //core/libhue:event_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 7/7; `bazel test //core/libhue/... --jobs=1 --nocache_test_results --test_output=errors` passed 10/10; compatibility `bazel build //core/... //tools/... --jobs=1` passed 50 targets. Review found no code defects; defect P4-01 fixed the Phase P4.6 build target typo. No open Critical or High defect; Phase P5 may proceed.

- 2026-12-28: Phase P5 complete (P5.1-P5.5). Verification: `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` passed; `bazel test //core/tools:read_tools_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //core/tools:mutation_tools_test //core/harness:store_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; compatibility `bazel build //core/... //tools/... --jobs=1` passed 50 targets. Review found no code defects; defect P5-01 fixed the Phase P5.4 build target typo. No open Critical or High defect; Phase P6 may proceed.

- 2026-12-28: Phase P6 complete (P6.1-P6.6). Verification: `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` passed; `bazel test //core/tools:mutation_tools_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; extra read/store/mutation checks and compatibility `bazel build //core/... //tools/... --jobs=1` passed. Review found no open code defects; defect P6-01 fixed the Phase P6.5 build target typo. No open Critical or High defect; Phase P7 may proceed.

- 2026-12-28: Phase P7 complete (P7.1-P7.5). Verification: `bazel build //core/... --jobs=1` passed; `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:startup_test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 8/8. Host and e2e assertions now check 28 model tools and the new scheduling/diagnostic tool names and descriptions; new hermetic e2e coverage lists smart scenes, behavior instances, behavior scripts, and diagnostic resources; READMEs document the transition cap, rejected/partial semantics, HTTP body diagnostics, flat 5000 ms verification, new tools and allowlist, scheduling validation fallback, and unchanged startup snapshot. Review found no code defects (no P7 defect entries); no open Critical or High defect. Phase P8 may proceed.

- 2026-12-28: Phase P8 complete (P8.1-P8.3). Final verification: `bazel build //... --jobs=1` passed 252 targets; `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124 tests; `bazel run //tools:verify --jobs=1` passed. Audit confirmed acceptance tests 1-7 coverage in libhue/tools/harness tests, ownership/modes `999:992` with directories `0770` and files `0660`, comment-free sources, no host tools in Bazel actions, README/plan accuracy, synchronized plan copies, and clean `git diff --check`. Review found no defects (no P8 defect entries); no open Critical or High defect. Plan complete.
