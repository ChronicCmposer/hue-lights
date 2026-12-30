---
status: complete
phase: 7
updated: 2026-12-30
---

# Implementation Plan — Room/zone membership, group lifecycle, zigbee discovery read, and light read completeness

## Goal

Add safe room/zone membership editing and the supporting CLIP v2 library surface, plus the
requested read-model utilities, without adding unsafe replacement writes or losing existing tool
contracts.

- Bundle 1: room/zone children updates, membership tool, room/zone create/metadata update/delete,
  single-resource room/zone/grouped-light reads, and group write models.
- Room/zone read and write methods in `libhue` are resource-specific public methods over shared
  write models and internal helpers. Rooms validate `device` children; zones validate `light`
  children.
- New harness tools: `hue_create_group`, `hue_update_group`, `hue_delete_group`, and
  `hue_set_group_members`. Existing `hue_get_group` / `hue_list_groups` result shapes remain
  unchanged.
- `hue_set_group_members` uses add/remove deltas over a `targets` array (1–32), resolves lights
  and devices for rooms and lights only for zones, maps room lights to their owning device,
  always performs a live pre-read, rejects emptying and room reassignment unless the per-target
  flags are true, and returns an `unchanged`/`no_change` result when nothing is written.
- Membership writes are SSE-confirmed with live-GET fallback; membership compares `children` as
  a set and checks `grouped_light` presence. All write tools reuse the shared verification
  pipeline and default 500 ms poll / 5000 ms window.
- `hue_delete_group` refuses when scenes, smart scenes, or behavior instances reference the
  group unless `force: true`; non-empty deletion is allowed and reports detached children.
  Membership results report affected scene/smart-scene/behavior-instance IDs best-effort.
- `zigbee_device_discovery` is readable through the existing diagnostic allowlist and
  `hue_list_resources` / `hue_get_resource`; no new tools are added for it.
- `LightResource` exposes all observed bridge fields as typed read models:
  `alert`, `color_temperature_delta`, `content_configuration`, `dimming_delta`, `effects`,
  `effects_v2`, `gradient`, `identify`, `powerup`, `product_data`, `service_id`, `signaling`,
  `timed_effects`, and expanded `dynamics` fields. Compact light rows stay unchanged; no new
  writable light fields are added.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four
responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands. Fix failures before proceeding, or record
   an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules,
   including contract compatibility, error and secret handling, bounded state and buffers,
   comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`),
   and no host tools in Bazel actions.
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN`. Record an entry
   for every defect and write `No defects found.` when none are found. Each entry states severity
   (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`,
   `deferred`, or `blocked`), evidence, description, and resolution or next step. Open
   `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a
   regression test.

Defect logs, appended to and never rewritten:

- Run-local mirror for all phases:
  `/root/dev/hue-lights/.ralph/20261230T064351Z-group-membership-and-room-zone-api/defects.md`
- Repository log for all phases:
  `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`

Git and repository rules:

- All work happens in `/root/dev/hue-lights`. Commit locally at the end of each phase after
  review and defect logging.
- Do not push, tag, publish, or deploy in any phase. Do not rewrite history.
- Keep the run-local and repository plan copies synchronized:
  `/root/dev/hue-lights/.ralph/20261230T064351Z-group-membership-and-room-zone-api/implementation-plan.md`
  and `/root/dev/hue-lights/docs/plans/2026-12-30-group-membership-and-room-zone-api.md`.
- Do not add a `WORKSPACE` file. Keep all Starlark, Rust, Go, C, and header source files
  comment-free. Use no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from
  Bazel actions.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through
  `HUE_LIVE_BRIDGE=1` and, for mutations, `HUE_LIVE_MUTATE=1`; restore original bridge state.
- Use `--jobs=1` for heavy Rust compilation or the full verification gate.

## Context and Decisions

Settled by design grilling on 2026-12-30 (Q1–Q25), then confirmed by the user.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Scope is group-management family plus `zigbee_device_discovery` read and `LightResource` read completeness | Cohesive group surface plus the two requested utilities | Q1, user selection |
| All bundle-1 capabilities get tools; single-resource libhue reads remain internal unless already exposed | Matches existing destructive delete tools and makes lifecycle usable | Q2 |
| Membership tool accepts add/remove deltas with light selectors, not raw children replacement | Natural idempotency and avoids stale-list clobbering | Q3 |
| Membership uses a `targets` array (1–32), one result per resolved group | Matches `hue_set` / `hue_adjust` multi-target semantics | Q4 |
| Unified tools `hue_create_group`, `hue_update_group`, `hue_delete_group`, `hue_set_group_members` | Matches existing `hue_list_groups` / `hue_get_group` vocabulary | Q5 |
| Metadata exposes `name`, `archetype`, `appdata`, `image`; create requires name + archetype; update requires at least one field | Complete CLIP metadata; bridge requires archetype on create | Q6, bridge probe |
| Member selectors accept lights and devices for rooms; lights only for zones | Covers non-light room members and maps room lights to owner devices | Q7 |
| `hue_create_group` accepts optional `add` members and allows empty groups; bridge `children` field is sent as `[]` | Mirrors bridge `POST` requirements and supports create-with-members | Q8, bridge probe |
| `hue_delete_group` preflights scenes/smart scenes/behavior instances and requires `force: true` when dependents exist; deleting non-empty groups is allowed | Bridge silently cascades scene deletion; guard surprises but keep normal cleanup usable | Q9, Q23, bridge probe |
| Membership safety flags `allow_empty` and `allow_room_reassign` default false and are per target | Prevent grouped-light ID churn and silent moves of devices from other rooms | Q10, Q18 |
| `hue_update_group` changes metadata only, never children | One write path per concern; membership owns children | Q11 |
| Create follows existing create-tool convention: optional `request_id` echo only; duplicate names allowed | Consistent with scene/smart-scene/behavior-instance creates | Q12 |
| All writes reuse shared verification pipeline: SSE-primary, live-GET fallback, shared `verify` timeout/poll controls | Consistent confirmation semantics and test seams | Q13, user correction |
| libhue room/zone APIs are resource-specific methods over shared `GroupCreate`, `GroupUpdate`, `GroupMetadataInput` and archetype enum | Matches existing `list_rooms` / `list_zones` naming while avoiding duplicated validation | Q14, Q22 |
| Archetype is validated locally against the CLIP room-archetype enum | Matches enum validation in existing schemas; bridge also rejects unknown values | Q15 |
| `zigbee_device_discovery` is added to `DiagnosticResourceType`; existing diagnostic tools expose it; no new tools | Reuses freshness/validation/error plumbing and the closed read-only allowlist | Q16 |
| `LightResource` uses fully typed optional read structs; compact light rows unchanged; no new writable fields | Complete read model without schema/output churn | Q17, Q25 |
| Membership pre-read is always live, never cache-only | No conditional writes, so stale children reads are the main clobber risk | Q19 |
| Membership no-op returns new `unchanged` status and `no_change` reason | Distinguishes no-write idempotent success from applied writes | Q20 |
| Membership results include best-effort affected scene/smart-scene/behavior-instance IDs; no refusal gate | Informs downstream automations without blocking ordinary edits | Q21 |
| Update/delete tools take a nested `group` selector (`id` or `name`, optional `kind`) | Reuses selector semantics and candidate-list errors | Q24 |
| `hue_delete_group` still verifies removal via SSE delete event / GET 404 fallback | Consistent with shared write contract | Q13 |

Bridge facts established during feasibility work: room and zone `children` writes replace the
full list; there is no ETag/`If-Match` support; rooms accept only `device` refs and zones accept
only `light` refs; empty groups are allowed but lose their `grouped_light` service and re-adding
creates a new grouped-light ID; deleting a zone cascades deletion of scenes referencing it;
adding a device to a room removes it from its previous room; removing a light from a group
temporarily suppresses its action in scenes tied to that group and re-adding restores it.

## Acceptance Tests

| Acceptance test | Phase |
|-----------------|-------|
| 1. `LightResource` decodes and exposes every observed light field with typed accessors; missing/empty optional objects behave as absent; compact rows unchanged | P1 |
| 2. `zigbee_device_discovery` is accepted by the diagnostic allowlist and returned by existing diagnostic reads without adding a tool | P1, P3 |
| 3. libhue room/zone methods validate child `rtype`, metadata, archetype, and create/update/delete/get round-trip against a mock bridge | P2 |
| 4. `hue_create_group`, `hue_update_group`, `hue_delete_group` validate inputs, resolve id/name selectors, reject dependent deletes unless `force: true`, and encode write results | P3, P5 |
| 5. `hue_set_group_members` validates targets and member selectors, computes room light-to-device mapping, supports batch targets, and returns per-target `unchanged`/`no_change` no-ops without PUTs | P4, P6 |
| 6. Membership safety gates reject empty results and room reassignment by default and permit them with per-target flags | P4, P6 |
| 7. Membership writes send the full replacement children list computed from a live pre-read and confirm via SSE update events with live-GET fallback, comparing children as a set and checking grouped-light presence | P6 |
| 8. Lifecycle and membership tools report affected scene/smart-scene/behavior-instance IDs best-effort; delete conflict includes dependents | P5, P6 |
| 9. End-to-end host tests expose all four tools with schemas, dispatch, freshness/verification, and redacted errors | P7 |
| 10. Full repository verification passes with no open Critical or High defect | P7 |

## Phases

### Phase P1: libhue light read completeness and zigbee discovery diagnostic read

- [x] P1.1 Extend `core/libhue/src/models.rs` (and exports in `lib.rs`) so `LightResource`
  decodes and exposes typed optional fields for `alert`, `color_temperature_delta`,
  `content_configuration`, `dimming_delta`, `effects`, `effects_v2`, `gradient`, `identify`,
  `powerup`, `product_data`, `service_id`, `signaling`, and `timed_effects`, plus
  `dynamics.status_values` and `dynamics.speed_valid`. Preserve existing optional/empty-object
  normalization and add accessors for every new field. Do not add writable light state fields or
  change compact light rows.
- [x] P1.2 Add a typed `ZigbeeDeviceDiscoveryResource` model (id, owner, status, action
  action-type values, type) and extend `DiagnosticResourceType` with `ZigbeeDeviceDiscovery`
  including `ALL`, parse/display, and its diagnostic read path. Export the model. Update the
  existing diagnostic tool schema/tests only where the expanded allowlist changes test
  expectations; do not add new tool names.
- [x] P1.3 Add hermetic tests in `core/libhue/tests/models_test.rs`,
  `core/libhue/tests/resource_test.rs`, and `core/tools/tests/read_tools_test.rs` covering full
  light-field decoding/accessors/missing-object behavior, zigbee discovery typed reads, and the
  diagnostic allowlist. Update `core/libhue/README.md` and `core/tools/README.md` for the new
  read fields and diagnostic type.
- [x] P1.4 Verify:
  `bazel build //core/libhue/... //core/tools/... --jobs=1` and
  `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:state_test //core/tools:read_tools_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.5 Review the diff, classify and log defects (`P1-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P2: libhue room/zone lifecycle and group write models

- [x] P2.1 Add group write models in `core/libhue/src/scheduling.rs` or a focused module
  exported from `lib.rs`: CLIP room-archetype enum, `GroupMetadataInput` (`name`, `archetype`,
  `appdata`, `image`), `GroupCreate`, and `GroupUpdate`. Validate names, archetype enum,
  non-empty update, optional fields, and serialize only set fields. Add shared child-reference
  validation: rooms accept `rtype: "device"`; zones accept `rtype: "light"`; reject duplicates.
- [x] P2.2 Add resource-specific client methods in `core/libhue/src/resources.rs` and
  `core/libhue/src/mutations.rs`: `get_room`, `get_zone`, `get_grouped_light`, `create_room`,
  `update_room`, `delete_room`, `create_zone`, `update_zone`, `delete_zone`. Create methods use
  `POST` and return the new `ResourceId`; update/delete use the existing mutation envelope
  handling and return `Result<(), HueError>`. Reuse shared internal group request helpers.
- [x] P2.3 Add hermetic tests in `core/libhue/tests/mutation_test.rs`,
  `core/libhue/tests/resource_test.rs`, and `core/libhue/tests/state_test.rs` if validation lives
  there, covering create/update/delete/get for rooms and zones, metadata validation, archetype
  rejection, child-type rejection, empty children, and bridge error propagation. Add opt-in
  live mutation coverage in `core/libhue/tests/live_test.rs` that captures and restores original
  group children/metadata and deletes any temporary group/scene. Update `core/libhue/README.md`.
- [x] P2.4 Verify:
  `bazel build //core/libhue/... --jobs=1` and
  `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:mutation_test //core/libhue:state_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P2.5 Review the diff, classify and log defects (`P2-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P3: core/tools group lifecycle tools

- [x] P3.1 Add schema constants and definitions for `hue_create_group`, `hue_update_group`, and
  `hue_delete_group` in `core/tools/src/schema.rs`: strict additional-properties-false schemas,
  create `kind` (`room`/`zone`), shared four-field metadata with local archetype enum (name +
  archetype required on create; optional appdata/image), optional `add` member selectors,
  `allow_room_reassign`, nested `group` selector for update/delete (exactly one of id/name,
  optional kind), metadata-only update with at least one field, delete `force`, and standard
  `request_id`/`verify`.
- [x] P3.2 Extend the `HueBackend` trait and shared request/result types in
  `core/tools/src/backend.rs` for create/update/delete group lifecycle operations, including
  verification variants, selector/member input types, delete dependent-conflict error context,
  and result data needed for detached children/grouped-light reporting. Implement argument
  parsing and handlers in `core/tools/src/mutation_tools.rs` with strict validation and existing
  error envelopes; reuse `HueWriteResult` serialization; these lifecycle tools use existing write statuses, while the `unchanged`/`no_change` enum extension lands with the membership tool in P4.
- [x] P3.3 Update tool registration/execution and fake-backend tests in
  `core/tools/tests/mutation_tools_test.rs` and `core/tools/tests/read_tools_test.rs` for the
  new tool count, schema validation, selector parsing, metadata fields, create optional members,
  delete force flag, request-id echo, and error envelopes. Update `core/tools/README.md` tool
  table and API list.
- [x] P3.4 Verify:
  `bazel build //core/tools/... --jobs=1` and
  `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P3.5 Review the diff, classify and log defects (`P3-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P4: core/tools membership tool and no-op result contract

- [x] P4.1 Add `WriteStatus::Unchanged` and `WriteReason::NoChange` (or equivalent serialized
  `unchanged` / `no_change` values) to the shared `core/tools/src/backend.rs` result contract
  and update existing status/reason serialization tests/docs without changing existing write
  meanings.
- [x] P4.2 Add the `hue_set_group_members` schema and definition in
  `core/tools/src/schema.rs`: `targets` array 1–32; per-target `group` selector, optional `add`
  and `remove` arrays (member selector id/name plus kind `light`|`device`), per-target
  `allow_empty` and `allow_room_reassign` defaulting false, plus top-level `request_id`/`verify`.
  Reject empty target changes; keep strict unknown-field and enum validation.
- [x] P4.3 Extend `HueBackend` and handler in `core/tools/src/mutation_tools.rs` with a
  membership request/result model covering per-target deltas, safety flags, changed/added/
  removed/affected IDs, device IDs, affected scene/smart-scene/behavior-instance IDs, and
  no-op `unchanged`/`no_change` results. Validate selectors and target overlaps at the tool
  boundary; leave resolution-dependent validation to the backend.
- [x] P4.4 Add fake-backend tests in `core/tools/tests/mutation_tools_test.rs` for schema
  validation, multiple targets, member selector kinds, per-target flags, no-op serialization,
  request-id echo, and error envelopes. Update `core/tools/README.md`.
- [x] P4.5 Verify:
  `bazel build //core/tools/... --jobs=1` and
  `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P4.6 Review the diff, classify and log defects (`P4-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P5: harness backend group lifecycle execution

- [x] P5.1 Implement the lifecycle `HueBackend` methods in `core/harness/src/backend.rs`:
  resolve nested group selectors by id/name/kind against the store with candidate-list
  validation errors; call libhue create/update/delete; send create metadata/children and update
  metadata only; implement create/update/delete verification through the shared resource write
  pipeline (SSE-primary, live-GET fallback, `verify` controls, `request_id` echo). On delete,
  freshly read scenes, smart scenes, and behavior instances and reject when any reference the
  group unless `force: true`, returning dependent IDs/counts in the error context. Allow
  deleting non-empty groups and report detached children and grouped-light ID.
- [x] P5.2 Wire the new backend methods through `HueService`/service helpers where needed and
  ensure all bridge errors map to the stable tool envelopes without echoing the application key
  or rejected values.
- [x] P5.3 Add hermetic tests in `core/harness/tests/backend_test.rs` (and `service_test.rs` if
  the service layer changes) for create/update/delete success, selector/name resolution,
  metadata verification, dependent-refusal and forced delete, non-empty delete reporting, SSE
  confirmation and disconnected live-GET fallback. Update `core/harness/README.md` if tool
  behavior documentation lives there.
- [x] P5.4 Verify:
  `bazel build //core/harness/... --jobs=1` and
  `bazel test //core/harness:backend_test //core/harness:service_test //core/harness:host_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P5.5 Review the diff, classify and log defects (`P5-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P6: harness backend membership execution

- [x] P6.1 Implement `hue_set_group_members` in `core/harness/src/backend.rs`: for each target,
  always perform a live read of the target room/zone (and live room/device ownership data needed
  for resolution and reassignment checks); resolve member selectors by id/name/kind; map room
  lights to owner devices and collapse duplicate devices while reporting all affected light IDs;
  reject device selectors for zones; reject selectors that resolve to non-members; reject
  overlaps; compute the desired complete `children` list preserving existing order and appending
  adds.
- [x] P6.2 Apply per-target safety gates: reject an empty resulting children list unless
  `allow_empty: true`; reject adding a room device currently in another room unless
  `allow_room_reassign: true` and report the prior room; detect no-ops per target (desired set
  equals current set) and return `unchanged`/`no_change` with empty verification attempts and no
  PUT. Send accepted targets' full replacement children list through libhue room/zone update
  methods, sequentially with the shared confirmation deadline.
- [x] P6.3 Add membership-specific confirmation and reporting: compare `children` as a set and
  verify `grouped_light` presence through SSE events with disconnected live-GET fallback; report
  pre/expected/post states, added/removed/affected light IDs, device IDs, prior room, grouped
  light ID/presence, and best-effort affected scene/smart-scene/behavior-instance IDs from
  current reads. A post-write mismatch/concurrent clobber returns a partial/unverified result
  with diagnostics and no automatic rollback.
- [x] P6.4 Add hermetic tests in `core/harness/tests/backend_test.rs` (and `store_test.rs` /
  `service_test.rs` where refresh paths change) covering room light-to-device mapping, zone
  device rejection, name resolution and ambiguity, live pre-read/no cache path, batch targets,
  no-op no-PUT, both safety gates and flags, closed-clobber detection, affected IDs, SSE
  confirmation, and disconnected fallback. Add opt-in live mutation coverage where safe with
  restoration.
- [x] P6.5 Verify:
  `bazel build //core/harness/... --jobs=1` and
  `bazel test //core/harness:backend_test //core/harness:store_test //core/harness:host_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P6.6 Review the diff, classify and log defects (`P6-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P7: end-to-end coverage, documentation, full verification, and plan close

- [x] P7.1 Add/update host and end-to-end tests (`core/harness/tests/e2e_test.rs`,
  `host_test.rs`, `host_binary_test.rs`, and any tool-list assertions) so all four new tools are
  exposed with correct schemas, dispatch, verification outcomes, error envelopes, and
  diagnostic allowlist behavior. Ensure fake/mock bridge fixtures cover create/update/delete
  group and membership flows without real network access.
- [x] P7.2 Synchronize documentation: `core/libhue/README.md`, `core/tools/README.md`,
  `core/harness/README.md`, and any tool-count/known-limitation text; confirm documented tool
  names, parameter shapes, statuses, safety defaults, SSE/verification behavior, and capability
  limits match implementation.
- [x] P7.3 Run the full verification gate serially:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`. Fix all failures before closing.
- [x] P7.4 Review the complete diff against the loaded philosophy skills and repository rules,
  including comment-free sources, ownership/modes, bounded buffers, no host tools in Bazel
  actions, plan-copy synchronization, and contract compatibility. Classify and log final
  defects (`P7-NN` or `No defects found.`) in both logs.
- [x] P7.5 Mark all phase boxes complete, set `status: complete` and `phase: 7` in both plan
  copies, update the repository defect log if needed, and commit locally.

## Notes

- 2026-12-30: Phase P1 complete (P1.1-P1.5). `LightResource` now decodes and exposes typed optional read models for `alert`, `color_temperature_delta`, `content_configuration`, `dimming_delta`, `effects`, `effects_v2`, `gradient`, `identify`, `powerup`, `product_data`, `service_id`, `signaling`, and `timed_effects`, plus `dynamics.status_values` and `dynamics.speed_valid`; missing and empty optional objects still decode as absent, compact light rows are unchanged, and no writable light fields were added. Added `ZigbeeDeviceDiscoveryResource` with `action_type_values`, added `ResourceType::ZigbeeDeviceDiscovery`, extended `DiagnosticResourceType` with `zigbee_device_discovery` (ALL, parse, display, and diagnostic list/get paths), and added typed `list_zigbee_device_discoveries`/`get_zigbee_device_discovery` client reads. Updated diagnostic tool schema descriptions and tests for the expanded allowlist without adding tools. Verification: `bazel build //core/libhue/... //core/tools/... --jobs=1` passed (14 targets, 28 actions, after bootstrapping `workspace_status`); `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:state_test //core/tools:read_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; affected harness description assertions rechecked with `bazel test //core/harness:host_test //core/harness:e2e_test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P2 may proceed.


- 2026-12-30: Phase P2 complete (P2.1-P2.5). Added `core/libhue/src/groups.rs` with the 40-value `RoomArchetype` enum, `GroupMetadataInput` (`name`, `archetype`, `appdata`, `image`), `GroupCreate`, and `GroupUpdate`; metadata, archetype, non-empty update, set-field-only serialization, and room `device`/zone `light` child-reference validation with duplicate rejection are enforced locally. Added `get_room`, `get_zone`, and `get_grouped_light` client reads and `create_room`, `update_room`, `delete_room`, `create_zone`, `update_zone`, and `delete_zone` writes over shared internal room/zone request helpers with POST/PUT/DELETE envelope confirmation, error mapping, and redaction. Added hermetic coverage in `state_test.rs`, `mutation_test.rs`, and `resource_test.rs` plus opt-in live mutation coverage in `live_test.rs` that restores original room metadata/children and deletes temporary room/zone groups; updated `core/libhue/README.md`. Verification: `bazel build //core/libhue/... --jobs=1` passed (11 targets); `bazel test //core/libhue:models_test //core/libhue:resource_test //core/libhue:mutation_test //core/libhue:state_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P3 may proceed.

- 2026-12-30: Phase P3 complete (P3.1-P3.5). Added `hue_create_group`, `hue_update_group`, and `hue_delete_group` tool constants, strict additional-properties-false schemas, group metadata input with the 40-value local room-archetype enum, group/member selector schemas with exactly one of id or name, and tool definitions in resource order. Extended `HueBackend` with create/update/delete group lifecycle methods and verification variants plus `GroupSelector`, `GroupMemberSelector`, `GroupMemberKind`, `GroupCreateRequest`, `GroupWriteState`/`GroupWriteResult`, and `group_delete_dependents_error` carrying dependent counts and IDs. Implemented strict argument parsing and handlers in `mutation_tools.rs` reusing libhue validation and `HueWriteResult` serialization; lifecycle tools use the existing write statuses. Added fake-backend and schema tests covering tool order/count, metadata and archetype validation, optional create members and `allow_room_reassign`, update selector resolution and metadata-only updates, delete `force`, verification forwarding, request-id echo, result state reporting, validation errors without backend calls, and error envelopes; updated `core/tools/README.md`. Verification: `bazel build //core/tools/... --jobs=1` passed (3 targets); `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P4 may proceed.

- 2026-12-30: Phase P4 complete (P4.1-P4.6). Added `WriteStatus::Unchanged` (`unchanged`, non-failure) and `WriteReason::NoChange` (`no_change`) with serialization/no-op contract tests and updated the harness scheduler status mapping for the new variant without changing existing write meanings. Added the `hue_set_group_members` tool constant, strict schema (1-32 targets, per-target `group` selector, optional `add`/`remove` member arrays up to 64, `allow_empty`/`allow_room_reassign` booleans, top-level `request_id`/`verify`), tool definition in resource order, and handler dispatch. Added `GroupMembershipTarget`, `GroupMembershipWriteState`/`GroupMembershipResult`, and `HueBackend::set_group_members`/`set_group_members_with_verification` with a default validation error until P6 implements the backend; result state covers per-target deltas, safety flags, added/removed/affected light IDs, device IDs, prior room IDs, affected scene/smart-scene/behavior-instance IDs, and grouped-light ID/presence. Tool-boundary validation rejects empty target changes, duplicate/overlapping member selectors, duplicate targets, explicit-zone device selectors, unknown fields, malformed selectors, and target/member limits without calling the backend; resolution-dependent validation stays with P6. Handler preserves existing write result fields and error envelopes with `results`, diagnostics, and request-id echo, and aggregates `unchanged`/`applied_*`/failure statuses. Added fake-backend and schema tests for tool order/count (34 tools), schema strictness, multiple targets, member selector kinds, per-target flags, no-op `unchanged`/`no_change` serialization, result state builders, request-id echo, error/validation envelopes, and backend validation-error mapping; updated `core/tools/README.md`. Verification: `bazel build //core/tools/... --jobs=1` passed (3 targets); `bazel test //core/tools:read_tools_test //core/tools:mutation_tools_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P5 may proceed.

- 2026-12-30: Phase P5 complete (P5.1-P5.5). Implemented `HueBackend` group lifecycle execution in `core/harness/src/backend.rs` for `hue_create_group`/`hue_update_group`/`hue_delete_group`: nested group selectors resolve by ID or case-insensitive exact name with optional room/zone kind against the store and report candidate lists without echoing rejected values; create resolves optional add members for rooms (mapping lights to owning devices, deduplicating devices, rejecting zone device members and room reassignment unless `allow_room_reassign` is true) or lights for zones and always sends metadata plus children; update rejects children and sends metadata only; delete always refreshes scenes, smart scenes, and behavior instances, refuses referenced groups unless `force` is true with dependent counts/IDs in the error context, allows non-empty deletes, and reports detached children plus the grouped-light ID; all three use the shared event-primary/live-GET-fallback resource write pipeline with verification controls and tool-layer request-id echo. Wired room/zone create/update/delete through `HueService` worker helpers. Added hermetic backend and service tests covering create/update/delete success, room light-to-device mapping, zone light members and empty creates, selector/name resolution and ambiguity, metadata-only updates, room reassign and member validation, dependent refusal with fresh reads, forced non-empty delete reporting, SSE confirmation, and disconnected live-GET fallback; updated `core/harness/README.md` and the stale host/binary/e2e model tool-count assertions to 35. Verification: `bazel build //core/harness/... --jobs=1` passed (14 targets); `bazel test //core/harness:backend_test //core/harness:service_test //core/harness:host_test //core/harness:e2e_test //core/harness:host_binary_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel build //... --jobs=1` passed (257 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 128/128; `bazel run //tools:verify --jobs=1` passed 128/128. Review classified one Low fixed harness test-expectation defect (P5-01); no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P6 may proceed.

- 2026-12-30: Phase P6 complete (P6.1-P6.6). Implemented `hue_set_group_members` execution in `core/harness/src/backend.rs`: live target and ownership pre-reads; member selector resolution with bounded candidate errors; room light-to-device mapping and deduplication; zone device rejection; non-member and resolved-overlap rejection; desired full-children computation preserving order and appending adds; per-target `allow_empty` and `allow_room_reassign` gates with prior-room reporting; no-op `unchanged`/`no_change` results without PUTs; sequential accepted-target writes under one shared confirmation deadline; set-based children verification with grouped-light presence checks through SSE events or disconnected live-GET fallback; affected ID reporting; and unverified clobber diagnostics without automatic rollback. Added hermetic backend coverage and opt-in live restoration coverage; updated `core/harness/README.md`. Verification: `bazel build //core/harness/... --jobs=1` passed (14 targets); `bazel test //core/harness:backend_test //core/harness:store_test //core/harness:host_test --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P7 may proceed.

- 2026-12-30: Phase P7 complete (P7.1-P7.5). Added tool-definition and schema assertions for `hue_create_group`, `hue_update_group`, `hue_delete_group`, and `hue_set_group_members` across the e2e, host, and host-binary harness tests; added a host validation test proving malformed group arguments return validation envelopes without bridge writes; extended the e2e mock bridge with room/zone POST/PUT/DELETE, `zigbee_device_discovery` reads, and group/grouped-light/light fixtures; and added e2e coverage for create, metadata update, confirmed membership with mapping and no-op no-PUT, `allow_empty` rejection, dependent-delete refusal with force-only deletion, detached children, request-id echo, and diagnostic allowlist rejection. Updated harness tool counts (34 Hue tools, 35 model tools) and capability-limit text in `core/harness/README.md` and `core/tools/README.md`. Full serial gate passed: `bazel build //... --jobs=1` (257 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` (128/128); `bazel run //tools:verify --jobs=1` (128/128). Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`.
