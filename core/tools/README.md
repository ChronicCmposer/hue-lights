# core/tools

`hue_tools` defines the nine Hue model tools, their strict JSON Schemas and
handlers, and the `HueBackend` trait they call. It depends on `libhue` for
resource and state types and does not depend on the host's state store. A host
implements `HueBackend` over its own cache, live client, and error mapping.

## Public API

| Item | Role |
| --- | --- |
| `HueBackend`, `HueResult`, `HueWriteResult` | Object-safe synchronous backend trait implemented by the host, plus the confirmed-write result type |
| `tool_definitions()` | Returns the nine `ToolDefinition` values in tool-table order |
| `ToolDefinition` | `name()`, `description()`, `parameters()`, `to_json()` for OpenAI-style function definitions |
| `execute_tool(backend, name, arguments)` | Runs one tool with a parsed JSON value |
| `execute_tool_json(backend, name, arguments_json)` | Runs one tool from a JSON string; empty input means `{}` |
| `ToolOutcome` | `content()` JSON envelope and `is_error()` flag |
| Schema constants | `BRIDGE_INFO_TOOL`, `LIST_LIGHTS_TOOL`, `GET_LIGHT_TOOL`, `SET_LIGHT_TOOL`, `LIST_GROUPS_TOOL`, `GET_GROUP_TOOL`, `SET_GROUP_TOOL`, `LIST_SCENES_TOOL`, `RECALL_SCENE_TOOL` |

`read_tools` re-exports `execute_tool`, `execute_tool_json`, and `ToolOutcome`
for callers that used the earlier module path. `mutation_tools`, `read_tools`,
`backend`, and `schema` remain public modules.

## Result envelopes and errors

Every outcome is a JSON string in one of two shapes:

- Success: `{"ok":true,"result":{...}}` with `is_error() == false`.
- Failure: `{"ok":false,"error":{"category":"<category>","message":"<message>"}}`
  with `is_error() == true`.
- Unconfirmed write failure:
  `{"ok":false,"error":{"category":"unconfirmed","message":"...","results":[{...}],"diagnostics":["..."]}}`
  with `is_error() == true`.

Error categories are `validation` for argument and schema failures,
`unknown_tool` for an unknown tool name, `internal` for result-encoding
failures, `unconfirmed` when a write times out awaiting confirmation, and the
`libhue::ErrorCategory` strings `config`, `tls`, `timeout`, `http`,
`discovery`, `protocol`, and `not_found` when a backend call fails.

For an `unconfirmed` write, `results` carries one per-target object with
`resource_id`, `resource_type`, `verified: false`, and the currently `observed`
state; `diagnostics` carries redacted advisory bridge messages. Rejected
requested values and secrets are never echoed in the failure envelope.

Validation rejects non-object arguments, unknown fields, missing required
fields, wrong JSON types, out-of-range values, unknown enum values, and
mutually exclusive field pairs before any backend call. Error messages name the
argument path and expected shape but never echo the rejected value. Malformed
arguments JSON returns the `validation` message `arguments must be valid JSON`.

## Tools

| Tool | Arguments | Success `result` | Behavior |
| --- | --- | --- | --- |
| `hue_bridge_info` | `{}` | `{"bridge": BridgeResource}` | Reads bridge metadata |
| `hue_list_lights` | `{}` | `{"lights": [LightResource]}` | Lists lights with state and metadata |
| `hue_get_light` | `{"id": string}` | `{"light": LightResource}` | Gets one light by resource ID |
| `hue_set_light` | `{"id": string, "state": LightState}` | `{"resource_id", "resource_type", "state", "verified", "observed"}` | Sends a light state patch and waits for confirmation |
| `hue_list_groups` | `{}` | `{"groups": [GroupView]}` | Lists unified rooms and zones with member light IDs and grouped-light state |
| `hue_get_group` | `{"id": string}` | `{"group": GroupView}` | Gets one room or zone by its room/zone resource ID |
| `hue_set_group` | `{"id": string, "state": GroupedLightState}` | `{"resource_id", "resource_type", "state", "verified", "observed"}` | Sets a grouped light by grouped-light resource ID and waits for confirmation |
| `hue_list_scenes` | `{}` | `{"scenes": [SceneResource]}` | Lists scenes with group and action definitions |
| `hue_recall_scene` | `{"id": string, "recall": SceneRecall}` | `{"resource_id", "resource_type", "recall"}` | Recalls a scene with optional duration and brightness |

`hue_get_group` addresses a room or zone; `hue_set_group` addresses the
grouped-light resource reported in `grouped_light` of `hue_list_groups` or
`hue_get_group`. `hue_recall_scene` returns `recall` instead of `state`.
Successful light and group state writes report `verified: true` and the fresh
`observed` state alongside `state`; advisory bridge diagnostics are returned
only in the `unconfirmed` failure envelope.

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
| `dynamics` | `{"duration"?: integer, "speed"?: number}` | Light dynamics: duration 0 to `u32::MAX` ms, speed 0 to 1, at least one field; grouped-light dynamics require `duration` only |
| `signaling` | `{"signal": string, "duration"?: integer, "color"?: [color]}` | Signal `no_signal`, `on_off`, `on_off_color`, `alternating`; duration 0 to 65,534,000 ms; 1 or 2 colors |

A `state` object must set at least one field. `dimming` and `dimming_delta` are
mutually exclusive, and `color` and `color_temperature` are mutually exclusive.
`GroupedLightState` excludes `gradient` and `effects`.

`recall` has required `action` (`active`, `dynamic_palette`, `static`), optional
`duration` from 0 to `u32::MAX` ms, and optional `dimming` with brightness 0 to
100.

## Security and bounds

Handlers pass only the requested fields to the backend, map backend failures to
the stable envelope without adding credentials, and never echo rejected values
or the application key. The tool registry and backend are synchronous and
`Send + Sync`, so a host can call them from its tool executor callback.

## Verification

```sh
bazel build //core/tools/...
bazel test //core/tools/... --nocache_test_results --test_output=errors --jobs=1
```

The full repository gate is `bazel run //tools:verify`.
