# core/libhue

`libhue` is an async Rust client for the Philips Hue bridge local CLIP v2 HTTPS
API. It covers certificate-fingerprint trust inputs, bridge resolution and mDNS
discovery with SSDP helpers, typed read models, writable light and grouped-light state, scene
recall, scheduling resources (`smart_scene`, `behavior_instance`,
`behavior_script`) and scene create/delete, read-only diagnostic resources,
and the SSE event stream.

## Trust closure and environment

The trust closure is exactly two injected values. There is no pairing command
and no trust-on-first-use.

| Variable | Required | Format | Purpose |
| --- | --- | --- | --- |
| `HUE_BRIDGE_CERT_SHA256` | yes | 64 lowercase hex characters | SHA-256 of the bridge leaf certificate DER |
| `HUE_APPLICATION_KEY` | yes | 1 to 256 visible ASCII characters | Value sent in the `hue-application-key` header |
| `HUE_BRIDGE_HOST` | no | `host[:port]` | Optional bridge endpoint override |

`BridgeTrustConfig::from_env` and `BridgeTrustConfig::from_lookup` read the two
required variables and fail with a `config` error when either is missing or
invalid. `BridgeFingerprint::parse` rejects wrong lengths and non-hex or
uppercase characters; `ApplicationKey::parse` rejects empty, too-long, and
non-visible values. TLS verification requires the bridge leaf certificate DER
SHA-256 fingerprint to match the injected value. There is no certificate,
hostname, or IP bypass. The application key and any error text that may contain
it are redacted; `Debug` and `Display` show `[REDACTED]`.

## Bridge resolution

`resolve_bridge_override(explicit, lookup)` applies this order:

1. The explicit value passed to it, such as the host CLI `--bridge` flag.
2. `HUE_BRIDGE_HOST`, when set and non-empty.
3. `None`, which tells the caller to run mDNS discovery.

`BridgeEndpoint::parse` accepts `host`, `host:port`, and bracketed IPv6 forms
such as `[fe80::1]:4430`. The default port is 443. It rejects whitespace,
control characters, paths, queries, fragments, user info, unbracketed IPv6
with multiple colons, invalid IPv4-looking values, invalid hostname labels, and
port `0` or values above `65535`.

`discover_bridge` browses `_hue._tcp.local.` with the pinned `mdns_sd`
`ServiceDaemon` and waits up to `DEFAULT_MDNS_TIMEOUT` (2 seconds) for resolved
service events. For each resolved service it takes the IPv4 address from the
resolved A records (`ScopedIp::V4`), not the UDP packet source address; IPv6
addresses are ignored for the endpoint and IPv4 addresses are selected
deterministically. The endpoint uses that IPv4 address and the SRV port. The
TXT `bridgeid`, when present, is validated and recorded for identity and
deduplication with case-insensitive comparison; missing `bridgeid` falls back
to endpoint identity. Repeated resolved events for one bridge are
deduplicated. Exactly one unique bridge must be advertised; zero matches return
a `discovery` or `timeout` error, malformed or incomplete resolved events
return a `discovery` error, and multiple distinct bridges return a `discovery`
error that lists the candidates. The SSDP helpers remain available as
`ssdp::discover_bridge`, `ssdp::discover_bridge_with_timeout`,
`discover_bridge_at`, `parse_ssdp_response`, and `select_bridge`.

The hermetic tests cover advertisement validation, IPv4 and IPv6 address
selection, bridge deduplication and selection, zero-timeout validation, and
override precedence. The `mdns_sd` browse path still needs live verification on
the host through the Parallels VM network.

## Public API

| Item | Role |
| --- | --- |
| `HueClient`, `HueClientOptions`, `HttpTimeouts`, `RetryPolicy`, `HueResponse` | HTTPS client, request limits, and retry policy |
| `BridgeEndpoint`, `BridgeHost`, `resolve_bridge_override` | Endpoint parsing and override resolution |
| `BridgeTrustConfig`, `BridgeFingerprint`, `ApplicationKey` | Trust inputs |
| `ErrorCategory`, `HueError`, `FingerprintError` | Error model, including `ErrorCategory::Rejected` and optional `HueError::diagnostics()` |
| `ResourceId`, `ResourceType`, `ResourceIdentifier`, `ResourceEnvelope`, `ResourceError`, resource models | Typed CLIP v2 read models, including `SmartSceneResource`, `BehaviorScriptResource`, and `BehaviorInstanceResource` |
| `DiagnosticResourceType` | Closed allowlist of read-only diagnostic resource types |
| `LightState`, `GroupedLightState`, `SceneRecall` and nested state types | Writable state models |
| `SmartSceneCreate`, `SmartSceneUpdate`, `BehaviorInstanceCreate`, `BehaviorInstanceUpdate`, `SceneCreate`, `MAX_TRANSITION_DURATION_MS` | Scheduling and scene write inputs with validation |
| `GroupCreate`, `GroupUpdate`, `GroupMetadataInput`, `RoomArchetype` | Room and zone write inputs, metadata, and CLIP room-archetype enum |
| `MutationResult` | Result of a light, grouped-light, or scene mutation |
| `GroupView`, `GroupKind`, `build_group_views` | Unified room and zone views |
| `EventStream`, `EventBatch`, `EventMessage`, `EventResource`, `EventOperation` | SSE event stream |
| `discover_bridge`, `discover_bridge_with_timeout` | Default mDNS bridge discovery |
| `discover_bridge_mdns`, `discover_bridge_mdns_with_timeout`, `build_mdns_advertisement`, `select_mdns_bridge`, `HUE_SERVICE_TYPE`, `DEFAULT_MDNS_TIMEOUT` | mDNS discovery |
| `discover_bridge_at`, `parse_ssdp_response`, `select_bridge`, `BridgeAdvertisement`, `SSDP_M_SEARCH_REQUEST`, `DEFAULT_SSDP_TIMEOUT` | SSDP discovery helpers |
| `bridge_tls_config` | Rustls client configuration pinned to a fingerprint |

`HueClient::new` uses `HueClientOptions::default()`. `HueClient::with_options`
lets callers set timeouts and retries:

- `HttpTimeouts`: connect 5 seconds, read 10 seconds, total 30 seconds. Each
  timeout must be greater than zero, and connect and read must not exceed total.
- `RetryPolicy`: 3 attempts, base delay 200 ms, maximum delay 2 seconds,
  exponential with jitter. `max_attempts` must be 1 to 8 and `max_delay` at
  most 30 seconds. Only `GET` retries retryable network and timeout errors;
  `PUT` is sent once.
- Responses are read as UTF-8 and bounded to 8 MiB. Non-2xx responses return an
  `http` error with the status code and parsed diagnostics: CLIP error envelope
  `errors[].description` values when present, otherwise a bounded redacted body
  snippet (at most 256 characters). Failures map to `timeout`, `tls`, `http`,
  `protocol`, `rejected`, or `discovery` categories as appropriate.

### Read methods

| Method | Return |
| --- | --- |
| `all_resources()` | `Vec<EventResource>` from one `GET /clip/v2/resource` |
| `get_resource(resource_type, id)` | One `EventResource` from `GET /clip/v2/resource/<type>/<id>` |
| `bridge_info()` | `BridgeResource` |
| `list_lights()`, `get_light(id)` | `Vec<LightResource>`, `LightResource` |
| `list_zigbee_device_discoveries()`, `get_zigbee_device_discovery(id)` | `Vec<ZigbeeDeviceDiscoveryResource>`, `ZigbeeDeviceDiscoveryResource` |
| `list_rooms()`, `get_room(id)` | `Vec<RoomResource>`, `RoomResource` |
| `list_zones()`, `get_zone(id)` | `Vec<ZoneResource>`, `ZoneResource` |
| `list_grouped_lights()`, `get_grouped_light(id)` | `Vec<GroupedLightResource>`, `GroupedLightResource` |
| `list_scenes()` | `Vec<SceneResource>` |
| `list_groups()`, `get_group(id)` | Unified `GroupView` values built from rooms, zones, grouped lights, and lights |
| `list_smart_scenes()`, `get_smart_scene(id)` | `Vec<SmartSceneResource>`, `SmartSceneResource` |
| `list_behavior_scripts()`, `get_behavior_script(id)` | `Vec<BehaviorScriptResource>`, `BehaviorScriptResource` |
| `list_behavior_instances()`, `get_behavior_instance(id)` | `Vec<BehaviorInstanceResource>`, `BehaviorInstanceResource` |
| `list_diagnostic_resources(type)`, `get_diagnostic_resource(type, id)` | `Vec<EventResource>`, `EventResource` for the closed allowlist `device`, `zigbee_connectivity`, `zigbee_device_discovery`, `device_power`, `device_software_update` |

List and single queries validate every returned resource type, map per-resource
bridge errors into `HueError`, and map missing resources to `not_found`.
Resource IDs are 1 to 128 ASCII alphanumeric, `-`, or `_` characters. Optional
read-model state fields decode an empty object (`{}`) as absent (`None`), so
grouped lights that expose no color or color-temperature state still decode;
non-empty malformed state objects remain errors. `LightResource` and
`GroupedLightResource` expose optional read `dynamics` (`status`, `speed`,
`duration`; lights also expose `status_values` and `speed_valid`) and derive
`color_mode` (`xy` or `color_temperature` from color
presence and `color_temperature.mirek_valid`). `LightResource` also exposes
typed optional read models for the remaining observed bridge fields:
`alert`, `color_temperature_delta`, `content_configuration`, `dimming_delta`,
`effects`, `effects_v2`, `gradient`, `identify`, `powerup`, `product_data`,
`service_id`, `signaling`, and `timed_effects`. Empty or missing optional
objects decode as absent, and none of these read fields are writable through
`LightState`. `ZigbeeDeviceDiscoveryResource` exposes `id`, `id_v1`, `owner`,
`status`, `type`, and an optional `action` with `action_type_values`; older
bridge firmware that omits `action` still decodes. The bridge resource carries only
`time_zone`, not an absolute clock timestamp; transition timing fields are
derived by the harness from observed writes and its injected clock.

### Mutation methods

| Method | Request | Validation |
| --- | --- | --- |
| `set_light(id, state)` | `PUT /clip/v2/resource/light/<id>` | `LightState::validate` |
| `set_group(grouped_light_id, state)` | `PUT /clip/v2/resource/grouped_light/<id>` | `GroupedLightState::validate` |
| `recall_scene(scene_id, recall)` | `PUT /clip/v2/resource/scene/<id>` | `SceneRecall::validate` |
| `create_smart_scene(request)` | `POST /clip/v2/resource/smart_scene` | `SmartSceneCreate::validate` |
| `update_smart_scene(id, request)` | `PUT /clip/v2/resource/smart_scene/<id>` | `SmartSceneUpdate::validate` |
| `delete_smart_scene(id)` | `DELETE /clip/v2/resource/smart_scene/<id>` | Resource ID validated at parse |
| `create_behavior_instance(request)` | `POST /clip/v2/resource/behavior_instance` | `BehaviorInstanceCreate::validate` plus configuration schema check |
| `update_behavior_instance(id, request)` | `PUT /clip/v2/resource/behavior_instance/<id>` | `BehaviorInstanceUpdate::validate` plus configuration schema check |
| `delete_behavior_instance(id)` | `DELETE /clip/v2/resource/behavior_instance/<id>` | Resource ID validated at parse |
| `create_scene(request)` | `POST /clip/v2/resource/scene` | `SceneCreate::validate` |
| `delete_scene(id)` | `DELETE /clip/v2/resource/scene/<id>` | Resource ID validated at parse |
| `create_room(request)` | `POST /clip/v2/resource/room` | `GroupCreate::validate(GroupKind::Room)` |
| `update_room(id, request)` | `PUT /clip/v2/resource/room/<id>` | `GroupUpdate::validate(GroupKind::Room)` |
| `delete_room(id)` | `DELETE /clip/v2/resource/room/<id>` | Resource ID validated at parse |
| `create_zone(request)` | `POST /clip/v2/resource/zone` | `GroupCreate::validate(GroupKind::Zone)` |
| `update_zone(id, request)` | `PUT /clip/v2/resource/zone/<id>` | `GroupUpdate::validate(GroupKind::Zone)` |
| `delete_zone(id)` | `DELETE /clip/v2/resource/zone/<id>` | Resource ID validated at parse |

State mutations return `MutationResult` with `resource_id()`,
`resource_type()`, the applied state (or recall), and empty `diagnostics()`.
Scheduling, scene, room, and zone create calls return the new `ResourceId`;
update and delete calls return `Ok(())`. A state payload must set at least one
field, and it serializes only the fields that were set. Omitted fields stay
unchanged.

Room and zone writes use the shared `GroupCreate`, `GroupUpdate`, and
`GroupMetadataInput` models. Metadata accepts optional `name`, `archetype`,
`appdata`, and `image`; `name` is 1 to 32 characters, `appdata` is 1 to 16
characters, and `archetype` is the CLIP room-archetype enum (`RoomArchetype`,
40 values such as `living_room`, `kitchen`, `top_floor`, and `other`) validated
locally. Create requires metadata `name` and `archetype` and always serializes a
`children` array, which may be empty. Update requires at least one non-empty
field and accepts metadata, a full replacement `children` list, or both; only
set fields are serialized. Room children accept only `device` references and
zone children accept only `light` references, with duplicate references
rejected before any request. Children writes replace the whole list and the
bridge supports no conditional write, so callers must do a live
read-modify-write; emptying a group deletes its grouped-light service.

Any non-empty bridge `errors` list in a mutation response is a rejection: the
call returns `HueError::rejected` with the redacted `errors[].description`
values as diagnostics, and no write is reported as applied. Only a clean
envelope proceeds to target confirmation. Non-2xx responses carry diagnostics
parsed from the CLIP error envelope or a bounded redacted body snippet;
transport and TLS failures, empty or malformed envelopes, missing target
confirmations without bridge errors, and protocol violations remain `HueError`
failures. `unconfirmed` is available as an error category for callers that
enforce state confirmation.

Writable state fields and bounds:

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
| `dynamics` | `{"duration"?: integer, "speed"?: number}` | `duration` 0 to `MAX_TRANSITION_DURATION_MS` (6,000,000) ms; `speed` 0 to 1; at least one field |
| `signaling` | `{"signal": string, "duration"?: integer, "color"?: [color]}` | Signal `no_signal`, `on_off`, `on_off_color`, `alternating`; duration 0 to 65,534,000 ms; 1 or 2 colors |

`dimming` and `dimming_delta` are mutually exclusive, and `color` and
`color_temperature` are mutually exclusive. `LightState` supports all fields
above. `GroupedLightState` omits `gradient` and `effects`, and grouped-light
`dynamics` accepts `duration` only.

`SceneRecall` takes `action` (`active`, `dynamic_palette`, `static`), optional
`duration` in milliseconds (0 to `MAX_TRANSITION_DURATION_MS`, 6,000,000), and
optional `dimming` brightness. The same transition cap applies to light and
grouped-light `dynamics.duration`, smart-scene `transition_duration`, and scene
action `dynamics.duration`; out-of-cap values fail validation before any
request is sent.

### Scheduling and diagnostic resources

`SmartSceneCreate` requires metadata, a room or zone `group` reference, and
non-empty `week_timeslots` (per-day recurrence plus time or sunrise start
entries with target resource identifiers). Optional `transition_duration` is
capped at `MAX_TRANSITION_DURATION_MS`, and optional `recall` uses
`SmartSceneRecall`. `SmartSceneUpdate` requires at least one of metadata,
`week_timeslots`, `transition_duration`, or recall. Names in scheduling metadata
are at most `MAX_RESOURCE_NAME_LEN` (32) characters.

`BehaviorInstanceCreate` requires a `script_id`, `enabled`, and a
`configuration` object; `BehaviorInstanceUpdate` requires at least one of
`enabled`, `configuration`, or metadata. When the referenced
`behavior_script.configuration_schema` is present and usable, configuration is
validated strictly against the supported JSON Schema subset and a mismatch
fails with a `validation` error naming the schema problem. Missing schemas,
missing scripts, and schemas using unsupported types or keywords fall back to
bridge-side validation. Schema traversal is bounded by depth 16, node count
1024, validation steps 4096, and 16 collected errors.

`SceneCreate` requires metadata, a room or zone `group` reference, and an
`actions` list of target/action pairs (light-style action state with the same
transition cap); `speed` is 0 to 1 and `auto_dynamic` is optional. Diagnostic
reads use `DiagnosticResourceType`, which accepts only `device`,
`zigbee_connectivity`, `zigbee_device_discovery`, `device_power`, and
`device_software_update`; other types return a `validation` error listing the
allowed values.

## SSE event stream

`HueClient::event_stream()` opens `GET /eventstream/clip/v2` with
`Accept: text/event-stream`, the injected application key, and the pinned TLS
configuration. The response must be 2xx with content type
`text/event-stream`. `EventStream::next_batch()` parses incremental SSE frames
into `EventBatch` values with typed `add`, `update`, and `delete` messages and
resource payloads. Parser limits are 64 KiB per line, 256 KiB per event data
block, and 64 pending frames; oversized or malformed input returns a redacted
`protocol` error. The stream is a plain value with no internal tasks or
channels, so the caller owns reconnect and cancellation. It ends with `Ok(None)`
on clean EOF; dropping it drops the response.

## Verification

```sh
bazel build //core/libhue/...
bazel test //core/libhue/... --nocache_test_results --test_output=errors --jobs=1
```

Live-bridge tests are marked `#[ignore]` and are not part of the default gate.
Run them with `--test_arg=--ignored` after setting `HUE_LIVE_BRIDGE=1` and the
trust variables, plus either `HUE_BRIDGE_HOST` or a reachable mDNS bridge.
Mutation roundtrip tests additionally require `HUE_LIVE_MUTATE=1`; each captures
the original state, applies a scoped change, and restores the original state.
Room and zone lifecycle mutation coverage also restores the first room's original
metadata and children and deletes any temporary room or zone it creates.
The full repository gate is `bazel run //tools:verify`.
