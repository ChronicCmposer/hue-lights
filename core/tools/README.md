# core/tools

`hue_tools` defines the 34 Hue model tools, their strict JSON Schemas and
handlers, and the `HueBackend` trait they call. It depends on `libhue` for
resource and state types and does not depend on the host's state store. A host
implements `HueBackend` over its own cache, live client, and error mapping.

## Public API

| Item | Role |
| --- | --- |
| `Freshness` | Per-resource read freshness carrying `source`, `as_of`, and `stale` |
| `HueBackend`, `HueResult`, `HueWriteResult` | Object-safe synchronous backend trait implemented by the host, plus the write result type with status, reason, pre/expected/post state, changed fields, affected/skipped light IDs, and `written_at`; the trait also exposes `create_scheduled`, `list_scheduled`, and `cancel_scheduled` |
| `Verification`, `VerificationAttempt` | Per-write confirmation polling control (`poll_ms`, `max_ms`, with a flat 5000 ms default independent of transition duration) and one observed cache snapshot at each poll |
| `WriteStatus`, `WriteReason` | Stable per-target write outcomes (`applied_verified`, `applied_unverified`, `unchanged`, `partial`, `rejected`, `transport_error`) and reason codes (`confirmed`, `no_state_echo`, `no_change`, `verification_disabled`, `http_error`, `transport_error`) |
| `SceneRecallResult`, `SceneLightResult` | Event-confirmed scene recall result with per-light verification, status, reason, observations, errors, and diagnostics |
| `HueReadResult`, `HueReadSource` | Read value plus freshness metadata: `source` (`cache` or `live`) and `as_of` snapshot timestamp |
| `TargetKind`, `TargetSelector`, `TargetWrite`, `TargetState`, `TargetWriteResult`, `WritePath` | Composite write inputs and per-target results for `set_targets` and `adjust_brightness`; results expose `skipped()` |
| `GroupSelector`, `GroupMemberSelector`, `GroupMemberKind`, `GroupCreateRequest`, `GroupWriteState`, `GroupWriteResult` | Group lifecycle inputs, member selectors (`light` or `device`), and the typed write state carrying group `kind`, optional `metadata`, `children`, `detached_children`, and `grouped_light_id` |
| `GroupMembershipTarget`, `GroupMembershipWriteState`, `GroupMembershipResult` | Per-target membership change inputs (add/remove deltas plus `allow_empty` and `allow_room_reassign`) and the typed write state carrying `kind`, `changed`, added/removed/affected light IDs, device IDs, prior room IDs, affected scene/smart-scene/behavior-instance IDs, and optional grouped-light ID/presence |
| `group_delete_dependents_error` | Builds the validation error listing dependent scene, smart-scene, and behavior-instance counts and IDs when a delete lacks `force` |
| `BrightnessAdjustment` | Relative brightness input for `adjust_brightness`: `Factor(f64)` or `Delta(f64)` |
| `tool_definitions()` | Returns the 34 `ToolDefinition` values in tool-table order |
| `ToolDefinition` | `name()`, `description()`, `parameters()`, `to_json()` for OpenAI-style function definitions |
| `execute_tool(backend, name, arguments)` | Runs one tool with a parsed JSON value |
| `execute_tool_json(backend, name, arguments_json)` | Runs one tool from a JSON string; empty input means `{}` |
| `ToolOutcome` | `content()` JSON envelope and `is_error()` flag |
| Schema constants | `BRIDGE_INFO_TOOL`, `LIST_LIGHTS_TOOL`, `GET_LIGHT_TOOL`, `SET_LIGHT_TOOL`, `LIST_GROUPS_TOOL`, `GET_GROUP_TOOL`, `SET_GROUP_TOOL`, `LIST_SCENES_TOOL`, `RECALL_SCENE_TOOL`, `LIST_SMART_SCENES_TOOL`, `GET_SMART_SCENE_TOOL`, `CREATE_SMART_SCENE_TOOL`, `UPDATE_SMART_SCENE_TOOL`, `DELETE_SMART_SCENE_TOOL`, `LIST_BEHAVIOR_SCRIPTS_TOOL`, `GET_BEHAVIOR_SCRIPT_TOOL`, `LIST_BEHAVIOR_INSTANCES_TOOL`, `GET_BEHAVIOR_INSTANCE_TOOL`, `CREATE_BEHAVIOR_INSTANCE_TOOL`, `UPDATE_BEHAVIOR_INSTANCE_TOOL`, `DELETE_BEHAVIOR_INSTANCE_TOOL`, `CREATE_SCENE_TOOL`, `DELETE_SCENE_TOOL`, `LIST_RESOURCES_TOOL`, `GET_RESOURCE_TOOL`, `HUE_SET_TOOL`, `HUE_ADJUST_TOOL`, `HUE_SET_AT_TOOL`, `HUE_LIST_SCHEDULED_TOOL`, `HUE_CANCEL_SCHEDULED_TOOL`, `CREATE_GROUP_TOOL`, `UPDATE_GROUP_TOOL`, `DELETE_GROUP_TOOL`, `SET_GROUP_MEMBERS_TOOL`, `MAX_SET_TARGETS` |

`read_tools` re-exports `execute_tool`, `execute_tool_json`, and `ToolOutcome`
for callers that used the earlier module path. `mutation_tools`, `read_tools`,
`backend`, and `schema` remain public modules.

## Result envelopes and errors

Every outcome is a JSON string in one of two shapes:

- Success: `{"ok":true,"result":{...}}` with `is_error() == false`.
- Failure: `{"ok":false,"error":{"category":"<category>","message":"<message>"}}`
  with `is_error() == true`.
- Per-target write failure:
  `{"ok":false,"error":{"category":"<category>","message":"...","results":[{...}],"diagnostics":["..."],"request_id":"..."}}`
  with `is_error() == true`. The category is the first failed target's error
  category. A write whose PUTs were accepted but not echoed is not a failure:
  it returns `ok: true` with `verified: false` and per-target `status` and
  `reason` values (see below).

Every read success `result` also carries `source` and `as_of` beside its
payload. `source` is `"cache"` when the host served the read from its cache and
`"live"` when the read triggered a live fetch or full refresh. `as_of` is the
newest snapshot update timestamp among the resource types contributing to the
read, formatted as `YYYY-MM-DDTHH:MM:SS.mmmZ`, so a read advances when any
contributing resource changes; when no snapshot exists it is the read time.
Each read row or single-resource object also carries per-resource `source`,
`as_of` (that snapshot's update timestamp), and `stale` fields. `stale` is true
when the row's snapshot timestamp is older than the newest row in the same read
result, when it is older than a supplied `max_age_ms` cutoff, or when a cached
row is served while the listener is disconnected (the default read path
refreshes live while disconnected, so that last case is a guard rather than a
normally produced state). Read failures carry no freshness metadata. All read tools accept `fresh: true` to force a live read and `max_age_ms` to
require cached snapshots no older than that age; an expired or missing snapshot
triggers a live read with `source: "live"`. There is no `fresh_within_ms`
argument; unknown arguments such as it are rejected as `validation` errors.

Error categories are `validation` for argument and schema failures,
`unknown_tool` for an unknown tool name, `internal` for result-encoding
failures, `unconfirmed` when a backend call reports that category, `rejected`
when a bridge error envelope rejects a write, and the remaining
`libhue::ErrorCategory` strings `config`, `tls`, `timeout`, `http`, `discovery`,
`protocol`, and `not_found` when a backend call fails. Non-2xx bridge responses
carry diagnostics parsed from the CLIP error envelope, or a bounded redacted
body snippet when no envelope is present.

Write results carry `verified`, `status`, `reason`, `pre_state`, `expected`,
`post_state`, `changed_fields`, `affected_light_ids`, `skipped_light_ids`,
`observed`, `written_at`, `verification_attempts`, and `confirmed_at`. `status` is `applied_verified` when the write was
confirmed, `applied_unverified` when the bridge accepted the PUT but no
confirming echo arrived, `rejected` when the bridge rejected the PUT and none
of the requested fields changed, `partial` when a rejected write left some
requested fields changed or a multi-target result mixes statuses,
`transport_error` when the request failed in transport, and `unchanged` when
a membership target already matches the requested members and no write is
sent. The `no_change` reason accompanies `unchanged`; the other existing write
meanings are unchanged. A rejected write
returns `ok: false` with top-level category `rejected`, bridge diagnostics, no
automatic rollback, and no transition timing; every write attempt, including
rejected writes and `verify: false`, refreshes `observed`, `post_state`, and
`changed_fields` from a bounded settle or live read. `pre_state` is
the cached state before the write, `expected` is the confirmation expectation,
and `post_state` is the state observed at the verdict. `changed_fields` lists
the expected keys whose post-write value differs from `pre_state`.
`affected_light_ids` and `skipped_light_ids` describe member lights for a
grouped-light write (off members are skipped by the bridge) or the written light
and skipped off lights for `hue_adjust`. `written_at` is the harness-clock
accept timestamp formatted as `YYYY-MM-DDTHH:MM:SS.mmmZ`. `verification_attempts`
lists one `{at_ms, observed}` entry per poll check, with `confirmed_at` set to
the confirmation timestamp when verified. `verify: false` disables waiting and
returns `verified: false`, `status: "applied_unverified"`, empty attempts, and
`reason: "verification_disabled"`; the default polls every 500 ms with a flat
5000 ms window regardless of transition duration, and an explicit `max_ms`
overrides the window up to 86400000 ms. Write tools also
accept an optional `request_id` (1 to 128 characters of letters, digits,
underscore, or hyphen) and echo it at the top level of the result or error
object.

`hue_set_light` and `hue_set_group` return one result with `resource_id`,
`resource_type`, `state`, `verified`, `status`, `reason`, `observed`, the state
fields above, and `diagnostics` only when the write is unverified.
`hue_set` returns one result per target: each has `resource_id`,
`resource_type`, `path` (`"grouped_light"` or `"lights"`), `skipped`, `status`,
`reason`, `verified` (non-skipped), `observed`, the state fields, and `state` on
success; a target whose PUT failed also has
`error: {"category": "...", "message": "..."}` and omits `state`. Success
results include top-level `verified` and `status`; unverified targets add
`diagnostics`. Rejected requested values and secrets are never echoed in the
failure envelope.

`hue_adjust` returns one result per resolved light with the same fields.
Skipped off lights have `resource_id`, `resource_type`, `path`, `skipped: true`,
and the state fields, with no `state`, `verified`, `status`, or `reason`. A
skipped target does not make the call fail; the top-level outcome fails only
when a non-skipped target has an error, with the first-error category and
shared diagnostics.

`hue_recall_scene` returns `resource_id`, `resource_type`, `recall`, `verified`,
`status`, and a `results` array with one per-member-light entry: `resource_id`,
`verified`, `status`, `reason`, and `observed`, ordered by light ID. When a
member light has a confirmation error, the tool returns `ok: false` with the
first per-light error category, per-light `results`, and the recall request's
diagnostics. Accepted-but-unverified recall returns `ok: true` with
`verified: false`, per-light statuses, and diagnostics.

Validation rejects non-object arguments, unknown fields, missing required
fields, wrong JSON types, out-of-range values, unknown enum values, and
mutually exclusive field pairs before any backend call. Error messages name the
argument path and expected shape but never echo the rejected value. Malformed
arguments JSON returns the `validation` message `arguments must be valid JSON`.

## Tools

| Tool | Arguments | Success `result` | Behavior |
| --- | --- | --- | --- |
| `hue_bridge_info` | `{"fresh"?: boolean, "max_age_ms"?: integer}` | `{"bridge": BridgeResource, "source", "as_of"}` | Reads bridge metadata; fresh/max_age_ms force or bound a live read |
| `hue_list_lights` | `{"on"?: boolean, "detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"lights": [CompactLight \| LightResource], "source", "as_of"}` | Lists lights as compact rows by default, optionally filtered by `on` |
| `hue_get_light` | `{"id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"light": LightResource, "source", "as_of"}` | Gets one full light by resource ID |
| `hue_set_light` | `{"id": string, "state": LightState, "request_id"?: string, "verify"?: boolean | VerifyWindow}` | `{"resource_id", "resource_type", "state", "verified", "observed"}` | Sends a light state patch and waits for confirmation |
| `hue_list_groups` | `{"detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"groups": [CompactGroup \| GroupView], "source", "as_of"}` | Lists unified rooms and zones as compact rows by default |
| `hue_get_group` | `{"id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"group": GroupView, "source", "as_of"}` | Gets one full room or zone by its room/zone resource ID |
| `hue_set_group` | `{"id": string, "state": GroupedLightState, "request_id"?: string, "verify"?: boolean | VerifyWindow}` | `{"resource_id", "resource_type", "state", "verified", "observed"}` | Sets a grouped light by grouped-light resource ID and waits for confirmation |
| `hue_create_group` | `{"kind": "room" \| "zone", "metadata": GroupMetadataInput, "add"?: [GroupMemberSelector], "allow_room_reassign"?: boolean, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "state", "verified", "observed", ...}` | Creates a room or zone with validated metadata and optional initial members |
| `hue_update_group` | `{"group": GroupSelector, "metadata": GroupMetadataInput, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "state", "verified", "observed", ...}` | Updates group metadata only; children are never changed |
| `hue_delete_group` | `{"group": GroupSelector, "force"?: boolean, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "state", "verified", "observed", ...}` | Deletes a room or zone, gating dependent references behind `force` and reporting detached children |
| `hue_set_group_members` | `{"targets": [{"group": GroupSelector, "add"?: [GroupMemberSelector], "remove"?: [GroupMemberSelector], "allow_empty"?: boolean, "allow_room_reassign"?: boolean}], "request_id"?: string, "verify"?: ...}` | `{"results": [{"resource_id", "resource_type", "state", "verified", "status", "reason", ...}], "verified", "status"}` | Adds or removes members on one to 32 rooms or zones with per-target safety flags and `unchanged`/`no_change` no-ops |
| `hue_list_scenes` | `{"detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"scenes": [CompactScene \| SceneResource], "source", "as_of"}` | Lists scenes as compact rows by default |
| `hue_recall_scene` | `{"id": string, "recall": SceneRecall, "request_id"?: string}` | `{"resource_id", "resource_type", "recall", "verified", "results"}` | Recalls a scene with optional duration and brightness and waits for member-light confirmation |
| `hue_list_smart_scenes` | `{"detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"smart_scenes": [CompactSmartScene \| SmartSceneResource], "source", "as_of"}` | Lists smart scenes as compact rows by default, including state, transition duration, and active timeslot |
| `hue_get_smart_scene` | `{"id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"smart_scene": SmartSceneResource, "source", "as_of"}` | Gets one full smart scene including week timeslots |
| `hue_create_smart_scene` | `{"metadata": ResourceMetadataInput, "group": RoomOrZoneRef, "week_timeslots": [DayTimeslots], "transition_duration"?: integer, "recall"?: SmartSceneRecall, "request_id"?: string, "verify"?: boolean \| VerifyWindow}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Creates a validated smart scene schedule with a capped transition duration |
| `hue_update_smart_scene` | `{"id": string, "metadata"?: ..., "week_timeslots"?: ..., "transition_duration"?: integer, "recall"?: ..., "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Updates a smart scene when at least one field is supplied |
| `hue_delete_smart_scene` | `{"id": string, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Deletes a smart scene and confirms removal |
| `hue_list_behavior_scripts` | `{"detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"behavior_scripts": [CompactBehaviorScript \| BehaviorScriptResource], "source", "as_of"}` | Lists behavior scripts as compact rows by default |
| `hue_get_behavior_script` | `{"id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"behavior_script": BehaviorScriptResource, "source", "as_of"}` | Gets one behavior script including its configuration schema |
| `hue_list_behavior_instances` | `{"detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"behavior_instances": [CompactBehaviorInstance \| BehaviorInstanceResource], "source", "as_of"}` | Lists behavior instances as compact rows by default |
| `hue_get_behavior_instance` | `{"id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"behavior_instance": BehaviorInstanceResource, "source", "as_of"}` | Gets one behavior instance including configuration and state |
| `hue_create_behavior_instance` | `{"script_id": string, "enabled": boolean, "configuration": object, "metadata"?: {"name": string}, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Creates a behavior instance after configuration schema validation when usable |
| `hue_update_behavior_instance` | `{"id": string, "enabled"?: boolean, "configuration"?: object, "metadata"?: ..., "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Updates a behavior instance when at least one field is supplied |
| `hue_delete_behavior_instance` | `{"id": string, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Deletes a behavior instance and confirms removal |
| `hue_create_scene` | `{"metadata": ResourceMetadataInput, "group": RoomOrZoneRef, "actions": [SceneAction], "speed"?: number, "auto_dynamic"?: boolean, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Creates a scene with light actions after schema validation |
| `hue_delete_scene` | `{"id": string, "request_id"?: string, "verify"?: ...}` | `{"resource_id", "resource_type", "verified", "observed", ...}` | Deletes a scene and confirms removal |
| `hue_list_resources` | `{"type": "device" \| "zigbee_connectivity" \| "zigbee_device_discovery" \| "device_power" \| "device_software_update", "detail"?: boolean, "ids"?: [string], "fresh"?: boolean, "max_age_ms"?: integer}` | `{"resources": [CompactResource \| EventResource], "source", "as_of"}` | Lists read-only diagnostic resources of an allowed type |
| `hue_get_resource` | `{"type": ...allowlist..., "id": string, "fresh"?: boolean, "max_age_ms"?: integer}` | `{"resource": EventResource, "source", "as_of"}` | Gets one read-only diagnostic resource by type and ID |
| `hue_set` | `{"targets": [{"target": TargetSelector, "state": LightState}], "duration"?: integer, "request_id"?: string, "verify"?: boolean | VerifyWindow}` | `{"results": [{"resource_id", "resource_type", "path", "state", "verified", "observed"}]}` | Resolves targets, applies the group policy, and writes one or more targets |
| `hue_adjust` | `{"targets": [TargetSelector], "factor"?: number, "brightness_delta"?: number, "duration"?: integer, "include_off"?: boolean, "request_id"?: string, "verify"?: boolean | VerifyWindow}` | `{"results": [AdjustResult]}` | Adjusts each resolved light's brightness relative to its confirmed cached brightness |
| `hue_set_at` | `{"targets": [...], "duration"?: integer, "run_at"?: string, "delay_ms"?: integer, "after_transition_of"?: [string], "after_job"?: string, "on_drift"?: "abort" | "proceed", "include_off"?: boolean, "drift_tolerance"?: object, "request_id": string}` | `{"created", "job_id", "request_id", "status", "trigger", ...job detail, "bridge_time_ms", "bridge_time", "bridge_time_zone"}` | Schedules a Hue write for an absolute time, relative delay, tracked transition end, or predecessor job |
| `hue_list_scheduled` | `{"detail"?: boolean}` | `{"detail", "jobs": [...], "bridge_time_ms", "bridge_time", "bridge_time_zone"}` | Lists scheduled jobs as compact summaries or detailed views |
| `hue_cancel_scheduled` | `{"job_id": string}` | `{"job_id", "cancelled_job_ids", "cascade_cancelled_ids", "cancelled_jobs", "bridge_time_ms", "bridge_time", "bridge_time_zone"}` | Cancels a pending scheduled job and its pending dependents |

The list tools return compact rows when `detail` is absent or `false`, and the
original full resource shape when `detail` is `true`. The get tools always
return the full resource shape. `hue_list_lights`
accepts an optional `on` boolean filter that selects lights by current on state
for both compact and detailed output; absent means all lights.

Compact light rows have `id`, `name`, `on`, and optional `brightness`,
`min_dim_level`, `color` (`{"xy": {"x": number, "y": number}}`),
`color_temperature` (`{"mirek": integer}`), `color_mode`, and `dynamics`
(`status`, `speed`, and `duration` when the bridge provides them). Compact
group rows have `id`, `name`, `kind` (`room` or `zone`), and optional
`grouped_light_id`, `on`, `brightness`, `min_dim_level`, `color_mode`, and
`dynamics` from `grouped_light`. Compact scene rows have `id`, `name`, and
`group_id`. Compact smart scene rows have `id`, `name`, `group_id`, `state`,
and optional `transition_duration` and `active_timeslot` (`timeslot_id`,
`weekday`). Compact behavior script rows have `id` and optional `name`,
`category`, `version`, and `description`. Compact behavior instance rows have
`id` and optional `name`, `script_id`, `enabled`, and `status`. Compact
diagnostic resource rows have `id`, `type`, and optional `name` and
`owner_id`. Optional fields whose state is absent are omitted from the row and
are never emitted as `null`. Detailed rows omit nothing from the underlying
resource shape; light and grouped-light objects also carry derived `color_mode`.

All list tools accept an optional `ids` array of 1 to 64 unique valid resource
IDs. Only rows whose `id` matches are returned; empty, duplicate, oversized,
invalid, or unknown IDs are `validation` errors without echoing the rejected
value. A result keeps one coherent snapshot with per-row freshness.
`hue_list_lights` also accepts an optional `on` boolean filter that selects
lights by current on state for both compact and detailed output; absent means
all lights.

`color_mode` is derived as `color_temperature` when
`color_temperature.mirek_valid` is true, otherwise `xy` when `color` is
present, otherwise `color_temperature` when a color-temperature object exists.
Hue brightness is the 0-100 percent scale; `min_dim_level` varies per fixture,
`hue_adjust` results round to the nearest integer and clamp to 0-100, and there
is no separate raw brightness unit in CLIP v2. The bridge read model exposes no
absolute clock timestamp (`time_zone` only), so write `written_at` uses the
harness clock. For a write that sets a positive `dynamics.duration` (including
fade writes), the host records the accept instant from the same injected clock
and derives `duration_ms`, `started_at`, `ends_at`, and `remaining_ms` while
the transition is active; reads surface that timing on the written light,
grouped light, and affected member lights, and omit it once `ends_at` passes or
an immediate write replaces the transition. `status` becomes `transitioning`
when the bridge does not supply a separate active status (or reports `none`)
and the derived transition is active; a bridge-supplied status such as
`dynamic_palette` is preserved. The bridge model exposes no brightness target
or `started_at`/`ends_at`/`remaining_ms` fields of its own, so those read
fields are derived only from observed writes rather than guessed for
externally started transitions. During transitions Hue may report interpolated
brightness on a grouped light while member lights report target brightness, and
grouped-light writes skip member lights that are off. CLIP v2 writes in the
committed model have no `cancel` field, so no cancel argument or field is
exposed; halt a transition by writing new state, and an immediate write clears
the derived transition timing.

`hue_get_group` addresses a room or zone; `hue_set_group` addresses the
grouped-light resource reported in `grouped_light` of `hue_list_groups` or
`hue_get_group`. `hue_update_group` and `hue_delete_group` address a room or
zone with a nested `group` selector that sets exactly one of `id` or `name`
plus an optional `kind` (`room` or `zone`), matching the name rules of the
`hue_set` selector. `hue_create_group` takes a `kind`, four-field metadata
(`name` and `archetype` required on create, optional `appdata` and `image`),
and an optional `add` array of up to 64 member selectors by `id` or `name`
with a required `kind` of `light` or `device`; zones accept light selectors
only, and duplicate selectors are rejected. `allow_room_reassign` defaults to
`false`. Create always sends the complete `children` list, which may be empty.
`hue_update_group` requires a non-empty `metadata` object with at least one of
`name`, `archetype`, `appdata`, or `image` and never sends `children`.
`hue_delete_group` accepts `force` defaulting to `false`; the backend preflights
scenes, smart scenes, and behavior instances that reference the group and
rejects the delete with dependent counts and IDs unless `force` is true, while
deleting a non-empty group is allowed. Group lifecycle results use the shared
write result shape; `state` carries the group `kind` plus optional `metadata`,
`children`, `detached_children`, and `grouped_light_id` when known, and
lifecycle tools use the existing write status and reason values.

`hue_set_group_members` takes one to `MAX_SET_TARGETS` (32) `targets` entries.
Each target has a nested `group` selector, optional `add` and `remove` arrays
of up to 64 member selectors (`id` or `name` plus required `kind` of `light` or
`device`), and per-target booleans `allow_empty` and `allow_room_reassign`
that both default to `false`. Each target must add or remove at least one
member; duplicate member selectors, a selector present in both `add` and
`remove`, duplicate targets, and device selectors on an explicit zone group
are rejected at the tool boundary before any backend call. Resolution-dependent
validation, room light-to-owning-device mapping, name resolution, and
children ordering stay with the backend. A target whose desired membership
already matches the current group returns `status: "unchanged"` and
`reason: "no_change"` with empty `verification_attempts` and no write. The
result returns one `results` entry per target, with top-level `verified`,
`status`, optional `diagnostics`, and `request_id` echo; each entry's `state`
carries the group `kind`, `changed`, added/removed/affected light IDs, device
IDs, prior room IDs, affected scene/smart-scene/behavior-instance IDs, and
optional grouped-light ID/presence. `hue_recall_scene` returns `recall` and per-light confirmation
results instead of `state`. Confirmed light and group state writes report
`verified: true`, `status: "applied_verified"`, and the fresh `observed` state
alongside `state`; accepted-but-unverified writes report `verified: false`,
`status: "applied_unverified"`, and `diagnostics` with `ok: true`.

### Scheduled writes

`hue_set_at` schedules a Hue write without contacting the bridge until the
trigger fires. It reuses `hue_set` target, target-state, and duration
validation: one to `MAX_SET_TARGETS` (32) targets, target selectors by ID or
case-insensitive exact name with optional kind, `duration` defaulting to 0 ms,
and no `duration` together with `state.dynamics`. `request_id` is required and
is 1 to 128 characters of letters, digits, underscore, or hyphen; a duplicate
`request_id` returns the existing job with `created: false`, including across
restarts.

Exactly one trigger field is required:

- `run_at`: ISO-8601 UTC or explicit-offset timestamp; it must not be in the
  past and must be at most 24 hours ahead.
- `delay_ms`: relative delay in milliseconds, at most 24 hours.
- `after_transition_of`: non-empty unique list of up to 32 light IDs; creation
  is fail-closed and rejects the request without creating a job unless at
  least one listed light has an active harness-tracked transition with a known
  expected end state.
- `after_job`: one existing older predecessor job ID; self, unknown IDs,
  cycles, and terminal failed, cancelled, missed, or state-drift-aborted
  predecessors are rejected, while a fired predecessor is accepted.

`on_drift` defaults to `"abort"` and accepts `"proceed"`; `include_off`
defaults to `false` so off lights are skipped unless requested; optional
`drift_tolerance` accepts numeric `brightness`, `mirek`, and `xy` tolerances
within their bounded ranges, with omitted fields and an absent object using
Hue quantization defaults: brightness `0.5`, mirek `1`, and xy `0.005`.
Successful creation returns the job detail plus
`created`, `bridge_time_ms`, `bridge_time`, and `bridge_time_zone`. Job detail
adds `write_spec`, `pre_state`, and any stored `drift_tolerance`,
`anchor_expected_state`, `anchor_expected_end_at`, and `terminal_result` to the
summary fields. Absolute times use the bridge's HTTP `Date` header as the UTC
clock authority, and responses report UTC instants plus the bridge time-zone
identifier.

`hue_list_scheduled` returns all jobs oldest-first as compact summaries
(`job_id`, `request_id`, `status`, `trigger`, timestamps, drift options,
`include_off`, and `target_count`) or, with `detail: true`, full job detail
views. Scheduled jobs may carry an internal optional origin session used for
terminal notification metadata; it is never serialized in compact or detailed
job views or tool output. The MCP server exposes these same 34 tools with the
same names, descriptions, input schemas, and execution results, without
changing the scheduled tool surface. `hue_cancel_scheduled` cancels one pending job by `job_id` and cascades
cancellation to its pending `after_job` dependents; terminal jobs fail with
`not_pending`, and unknown IDs fail with `not_found`. Its result lists
`cancelled_job_ids`, `cascade_cancelled_ids`, and `cancelled_jobs` with status
and completion time, plus the bridge time fields.

Scheduled jobs are bounded to 32 pending jobs and the latest 100 terminal jobs.
Status is `pending` while waiting, `dispatching` only during an in-flight
attempt, and terminal `fired` (including an all-skipped job with zero bridge
writes), `failed` after three total attempts within 30 seconds, or
`aborted_state_drift`, `cancelled`, or `missed`. Fire-time drift aborts with
zero writes by default; off lights are skipped unless `include_off` is true.
A pending time job or anchored job whose expected completion passed while no
harness was running is reported `missed` on recovery rather than fired late.
A predecessor failure, rejection, drift abort, or cancellation fails closed by
cancelling its pending `after_job` dependents; there is no `run_anyway`
override. Scheduled control failures use the tool error envelope with
categories `validation`, `not_found`, `not_pending`, `host`, or `store`, and
`hue_set_at` echoes its `request_id` on failure. Terminal jobs also admit one
durable notification with stable metadata and a persisted result reference;
the harness delivers it as a synthetic event at a REPL idle boundary and
acknowledges it only after a successful turn.

### Scheduling and diagnostic tools

`hue_list_smart_scenes`, `hue_get_smart_scene`, `hue_list_behavior_scripts`,
`hue_get_behavior_script`, `hue_list_behavior_instances`,
`hue_get_behavior_instance`, `hue_list_resources`, and `hue_get_resource` read
from the cached store and use the same freshness contract as the other read
tools.

`hue_create_smart_scene` and `hue_update_smart_scene` validate metadata names
(1 to 32 characters), a room or zone group reference, non-empty week timeslots
(weekday recurrence, ordered time or sunrise/sunset start entries, and scene
targets), and an optional transition duration capped at 6,000,000 ms.
`hue_create_scene` validates metadata, a room or zone group reference, up to 64
light actions with non-empty light-style action state fields (dynamics accepts
only a capped duration), optional speed 0 to 1, and optional `auto_dynamic`.
`hue_delete_scene`, `hue_delete_smart_scene`, and `hue_delete_behavior_instance`
confirm initialization and removal through the shared write pipeline.

`hue_create_behavior_instance` and `hue_update_behavior_instance` pass
configuration through the libhue schema check: when the referenced behavior
script exposes a usable `configuration_schema`, invalid configuration fails
pre-flight with a `validation` error; a missing script or schema, or a schema
using unsupported constructs, falls back to bridge-side validation. Writes use
the shared write/verify contract (default flat 5000 ms confirmation window,
`request_id` echo, rejected/partial semantics with no rollback), and rejected
writes never record transition timing. Multi-hour fades are composed by the
model from these scheduling tools; the harness adds no chunking or timers.

`hue_list_resources` and `hue_get_resource` accept only the closed diagnostic
allowlist `device`, `zigbee_connectivity`, `zigbee_device_discovery`,
`device_power`, and `device_software_update`; other types fail validation with
an error listing the allowed types.

### Declarative writes with `hue_set`

`hue_set` accepts one to `MAX_SET_TARGETS` (32) `targets` entries. Each entry
has a `target` selector object and a `state` patch.

A selector sets exactly one of `id` or `name`, plus an optional `kind`
(`light`, `room`, or `zone`). An explicit `id` matches the resolved resource
anywhere in the cache, optionally narrowed by `kind`. A `name` matches
case-insensitively and exactly, optionally narrowed by `kind`; an unknown or
ambiguous name is a `validation` error whose message lists candidate resources
with their kind, ID, and name. Unknown IDs are `validation` errors. Duplicate
selectors are rejected before the backend call; selectors that resolve to the
same resource are rejected by the backend as a validation error.

The top-level optional `duration` defaults to 0 ms. It is injected as
`dynamics.duration` for any target state that does not set `dynamics`. Setting
`duration` together with any target's `state.dynamics` is a validation error.
`hue_set_light` and `hue_set_group` stay literal one-PUT writers: they accept
only IDs, perform no name resolution or fan-out, and pass caller state without
injecting a default duration.

When a target resolves to a room or zone, the state is validated as a
grouped-light state: `gradient` and `effects` are rejected, and `dynamics`
accepts `duration` only. The backend uses one `grouped_light` PUT when that is
equivalent to the request. It fans out to individual member-light PUTs when
the group has an off member and the state requests `on: true`, or when the
group has no grouped-light resource; it confirms per light in that case. Every
result reports its `path`: `"grouped_light"` or `"lights"`.

Composite writes send their PUTs sequentially and then wait for all pending
confirmations under one shared confirmation deadline. Per-target results are
best effort: a failed or unconfirmed target does not stop other targets, and
the top-level outcome succeeds only when every target is verified.

Write confirmation ignores transient `alert`, `dynamics`, and `signaling`
fields. A relative `dimming_delta` with action `up` or `down` and an explicit
`brightness_delta` confirms against an absolute `dimming.brightness` derived
from the pre-write cached brightness and clamped to 0–100; `stop` and omitted
`brightness_delta` are treated as transient. A write whose only fields are
transient confirms once the PUT is accepted and the resource exists in the
cache.

### Relative brightness with `hue_adjust`

`hue_adjust` accepts one to `MAX_SET_TARGETS` (32) `targets` selector objects
using the same `id`/`name`/`kind` rules as `hue_set`. It requires exactly one
of `factor` (a non-negative multiplier applied to each light's confirmed
cached brightness) or `brightness_delta` (signed percentage points added to
each light's confirmed cached brightness); setting both is a validation error.
The optional `duration` defaults to 0 ms, and optional `include_off` defaults
to `false`.

Rooms and zones expand to member lights, and every write is a light PUT with
`dimming` and `dynamics.duration` only; `hue_adjust` never uses a
`grouped_light` write. Each new brightness is rounded to the nearest integer
and clamped to 0–100. Off lights are skipped and reported with
`skipped: true` by default. With `include_off: true`, off lights are adjusted
in place without sending `on`, so they stay off. Duplicate resolved lights,
unknown selectors, missing brightness, and empty groups are validation errors
before any PUT. Writes reuse the sequential PUT and shared confirmation
deadline pipeline of `hue_set`.

### Event-confirmed scene recall

`hue_recall_scene` keeps its `id` and `recall` arguments unchanged. The backend
derives each scene member light's expected state from the scene's stored
actions (`on`, `dimming`, `color_temperature`, `color`), replacing expected
`dimming` with `recall.dimming` when the recall supplies one. A member whose
cached state already matches counts as confirmed without an event. Remaining
members wait for confirming events under the shared confirmation deadline;
when the listener is disconnected, each remaining member is confirmed with a
live light GET. A scene with no light actions is confirmed immediately with an
empty `results` list.

## Schemas and validation

All schemas are JSON objects with `additionalProperties: false` and
`required` exactly matching the arguments above. Resource IDs use
`minLength: 1`, `maxLength: 128`, and pattern `^[A-Za-z0-9_-]+$`, matching
`libhue::ResourceId`.

Shared state schemas import their numeric bounds and enum tables from
`libhue::state`:

| Field | Shape | Bounds and rules |
| --- | --- | --- |
| `on` | `{"on": bool}` | Required boolean |
| `dimming` | `{"brightness": number}` | 0 to 100 |
| `dimming_delta` | `{"action": "up"\|"down"\|"stop", "brightness_delta"?: number}` | `brightness_delta` is 0 to 100 |
| `color` | `{"xy": {"x": number, "y": number}}` | `x` and `y` are 0 to 1 |
| `color_temperature` | `{"mirek": integer}` | 153 to 500 |
| `gradient` | `{"points": [{"color": ...}], "mode"?: ...}` | 2 to 5 points; modes `interpolated_palette`, `interpolated_palette_mirrored`, `random_pixelated`, `segmented_palette` |
| `effects` | `{"effect": string}` | `prism`, `opal`, `glisten`, `sparkle`, `fire`, `candle`, `no_effect`, `underwater`, `cosmos`, `sunbeam`, `enchant` |
| `alert` | `{"action": "breathe"}` | Fixed action |
| `dynamics` | `{"duration"?: integer, "speed"?: number}` | Light dynamics: duration 0 to `MAX_TRANSITION_DURATION_MS` (6,000,000) ms, speed 0 to 1, at least one field; grouped-light dynamics require `duration` only |
| `signaling` | `{"signal": string, "duration"?: integer, "color"?: [color]}` | Signal `no_signal`, `on_off`, `on_off_color`, `alternating`; duration 0 to 65,534,000 ms; 1 or 2 colors |

A `state` object must set at least one field. `dimming` and `dimming_delta` are
mutually exclusive, and `color` and `color_temperature` are mutually exclusive.
`GroupedLightState` excludes `gradient` and `effects`. `hue_set` validates each
target state as `LightState` at the tool layer and as a grouped-light state
once the target resolves to a room or zone; its `duration` property is an
integer from 0 to `MAX_TRANSITION_DURATION_MS` (6,000,000). `hue_adjust` takes
`factor` as a number of at least 0 and `brightness_delta` as a number, mutually
exclusive with each other; its `duration` is an integer from 0 to
`MAX_TRANSITION_DURATION_MS` (6,000,000).

`recall` has required `action` (`active`, `dynamic_palette`, `static`), optional
`duration` from 0 to `MAX_TRANSITION_DURATION_MS` (6,000,000) ms, and optional
`dimming` with brightness 0 to 100. `hue_set`, `hue_adjust`, and scene-action
dynamics use the same 6,000,000 ms cap; `signaling.duration` keeps its own
65,534,000 ms cap.

`hue_list_smart_scenes`, `hue_list_behavior_scripts`,
`hue_list_behavior_instances`, and `hue_list_groups` accept only optional
`detail`, `ids`, `fresh`, and `max_age_ms`; `hue_list_lights` also accepts an
optional `on` boolean, and `hue_list_scenes` keeps its optional `detail`, `ids`,
`fresh`, and `max_age_ms`. `hue_list_resources` requires `type` from the
five-value diagnostic allowlist and accepts optional `detail`, `ids`, `fresh`,
and `max_age_ms`; `hue_get_resource` requires `type` and `id`. Get tools accept
an `id` plus optional `fresh` and `max_age_ms`. Read tools have no
`fresh_within_ms` argument; read freshness is returned through `source` and
`as_of` in the success result.

## Security and bounds

Handlers pass only the requested fields to the backend, map backend failures to
the stable envelope without adding credentials, and never echo rejected values
or the application key. Selector errors list cached candidate resources but do
not echo the requested unknown name or ID. The tool registry and backend are
synchronous and `Send + Sync`, so a host can call them from its tool executor
callback.

## Known limitations

- Write confirmation windows are bounded to 86400000 ms (`verify.max_ms`, with a flat 5000 ms default independent of duration) and poll intervals to 60000 ms. `written_at`
  comes from the harness clock; the bridge exposes no clock field in the current
  model. Relative `dimming_delta` is
  confirmed from an absolute expected brightness only for `up`/`down` actions
  with `brightness_delta`; `stop`, omitted `brightness_delta`, `alert`,
  `dynamics`, and `signaling` are transient and do not wait for a state event.
- Read `as_of` is conservative: for a filtered `hue_list_lights` result it is
  the oldest timestamp among all cached lights before filtering, and for groups
  it spans room, zone, grouped_light, and light snapshots, so it can be older
  than the returned rows.
- The host-side cache treats an incoming empty object `{}` in an update event as
  absent, matching `null`; see `core/harness/README.md` for the merge rules.
- Room and zone `children` writes replace the full member list and the bridge
  exposes no conditional write; membership uses a live pre-read and reports a
  concurrent clobber as an unverified result with diagnostics rather than
  rolling back. Emptying a group removes its `grouped_light` service, room
  children accept `device` references only, zone children accept `light`
  references only, and deleting a zone cascades to scenes referencing it.

## Verification

```sh
bazel build //core/tools/...
bazel test //core/tools/... --nocache_test_results --test_output=errors --jobs=1
```

The full repository gate is `bazel run //tools:verify`.
