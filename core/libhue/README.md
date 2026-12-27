# core/libhue

`libhue` is an async Rust client for the Philips Hue bridge local CLIP v2 HTTPS
API. It covers certificate-fingerprint trust inputs, bridge resolution and SSDP
discovery, typed read models, writable light and grouped-light state, scene
recall, and the SSE event stream.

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
3. `None`, which tells the caller to run SSDP discovery.

`BridgeEndpoint::parse` accepts `host`, `host:port`, and bracketed IPv6 forms
such as `[fe80::1]:4430`. The default port is 443. It rejects whitespace,
control characters, paths, queries, fragments, user info, unbracketed IPv6
with multiple colons, invalid IPv4-looking values, invalid hostname labels, and
port `0` or values above `65535`.

`discover_bridge` sends an SSDP `M-SEARCH` to `239.255.255.250:1900` and waits
up to `DEFAULT_SSDP_TIMEOUT` (2 seconds). It accepts at most 64 response
datagrams and 64 headers per datagram. Exactly one unique bridge endpoint must
be advertised; zero matches return a `discovery` or `timeout` error, and
multiple distinct bridges return a `discovery` error that lists the candidates.

## Public API

| Item | Role |
| --- | --- |
| `HueClient`, `HueClientOptions`, `HttpTimeouts`, `RetryPolicy`, `HueResponse` | HTTPS client, request limits, and retry policy |
| `BridgeEndpoint`, `BridgeHost`, `resolve_bridge_override` | Endpoint parsing and override resolution |
| `BridgeTrustConfig`, `BridgeFingerprint`, `ApplicationKey` | Trust inputs |
| `ErrorCategory`, `HueError`, `FingerprintError` | Error model |
| `ResourceId`, `ResourceType`, `ResourceIdentifier`, `ResourceEnvelope`, `ResourceError`, resource models | Typed CLIP v2 read models |
| `LightState`, `GroupedLightState`, `SceneRecall` and nested state types | Writable state models |
| `MutationResult` | Result of a light, grouped-light, or scene mutation |
| `GroupView`, `GroupKind`, `build_group_views` | Unified room and zone views |
| `EventStream`, `EventBatch`, `EventMessage`, `EventResource`, `EventOperation` | SSE event stream |
| `discover_bridge`, `discover_bridge_with_timeout`, `discover_bridge_at`, `parse_ssdp_response`, `select_bridge` | SSDP discovery |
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
  `http` error with the status code. Failures map to `timeout`, `tls`, `http`,
  `protocol`, or `discovery` categories as appropriate.

### Read methods

| Method | Return |
| --- | --- |
| `all_resources()` | `Vec<EventResource>` from one `GET /clip/v2/resource` |
| `get_resource(resource_type, id)` | One `EventResource` from `GET /clip/v2/resource/<type>/<id>` |
| `bridge_info()` | `BridgeResource` |
| `list_lights()`, `get_light(id)` | `Vec<LightResource>`, `LightResource` |
| `list_rooms()`, `list_zones()`, `list_grouped_lights()` | Typed resource lists |
| `list_scenes()` | `Vec<SceneResource>` |
| `list_groups()`, `get_group(id)` | Unified `GroupView` values built from rooms, zones, grouped lights, and lights |

List and single queries validate every returned resource type, map per-resource
bridge errors into `HueError`, and map missing resources to `not_found`.
Resource IDs are 1 to 128 ASCII alphanumeric, `-`, or `_` characters. Optional
read-model state fields decode an empty object (`{}`) as absent (`None`), so
grouped lights that expose no color or color-temperature state still decode;
non-empty malformed state objects remain errors. `LightResource` and
`GroupedLightResource` expose optional read `dynamics` (`status`, `speed`,
`duration`) and derive `color_mode` (`xy` or `color_temperature` from color
presence and `color_temperature.mirek_valid`). The bridge resource carries only
`time_zone`, not an absolute clock timestamp; transition timing fields are
derived by the harness from observed writes and its injected clock.

### Mutation methods

| Method | Request | Validation |
| --- | --- | --- |
| `set_light(id, state)` | `PUT /clip/v2/resource/light/<id>` | `LightState::validate` |
| `set_group(grouped_light_id, state)` | `PUT /clip/v2/resource/grouped_light/<id>` | `GroupedLightState::validate` |
| `recall_scene(scene_id, recall)` | `PUT /clip/v2/resource/scene/<id>` | `SceneRecall::validate` |

Each returns `MutationResult` with `resource_id()`, `resource_type()`, the
applied state (or recall), and `diagnostics()`. A state payload must set at
least one field, and it serializes only the fields that were set. Omitted fields
stay unchanged.

HTTP 2xx mutation responses that contain bridge `errors` are advisory successes:
the envelope and target identifier are still parsed, error descriptions are
captured as redacted diagnostics on `MutationResult`, and callers use event or
live-GET state to judge whether the write actually applied. Non-2xx responses,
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
| `dynamics` | `{"duration"?: integer, "speed"?: number}` | `duration` 0 to `u32::MAX` ms; `speed` 0 to 1; at least one field |
| `signaling` | `{"signal": string, "duration"?: integer, "color"?: [color]}` | Signal `no_signal`, `on_off`, `on_off_color`, `alternating`; duration 0 to 65,534,000 ms; 1 or 2 colors |

`dimming` and `dimming_delta` are mutually exclusive, and `color` and
`color_temperature` are mutually exclusive. `LightState` supports all fields
above. `GroupedLightState` omits `gradient` and `effects`, and grouped-light
`dynamics` accepts `duration` only.

`SceneRecall` takes `action` (`active`, `dynamic_palette`, `static`), optional
`duration` in milliseconds, and optional `dimming` brightness.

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
trust variables, plus either `HUE_BRIDGE_HOST` or a reachable SSDP bridge.
Mutation roundtrip tests additionally require `HUE_LIVE_MUTATE=1`; each captures
the original state, applies a scoped change, and restores the original state.
The full repository gate is `bazel run //tools:verify`.
