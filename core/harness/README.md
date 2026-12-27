# core/harness

This package builds three related pieces:

- `//core/harness:harness_lib` (`hue_harness`): the NgRx-style state store, Hue
  backend adapter, background SSE listener, startup resolution, state-update
  log, and host observer.
- `//core/harness:host` (`hue_host`): the command-line host that wraps the
  pinned `libharness` C ABI and exposes the `hue_tools` tool definitions.
- `//core/harness:harness`: the stripped `hue-harness` binary built from
  `src/main.rs`.

## Configuration and bootstrap

The host loads the shared common config schema through
`libharness_config_load("hue-lights", path, bootstrap = 1, ...)`. The config
path is `--config <path>` when given; otherwise it resolves
`$XDG_CONFIG_HOME/hue-lights/config.json`, then
`$HOME/.config/hue-lights/config.json`.

Known fields, defaults, and validation:

| Field | Required | Default | Notes |
| --- | --- | --- | --- |
| `baseUrl` | yes | none | Absolute `http` or `https` URL with a host; no whitespace or control characters |
| `apiToken` | no | `""` | Model API token; redacted from errors and event logs |
| `model` | no | `minicpm5-2b` | Model name sent to the model endpoint |
| `systemPrompt` | no | `""` | Optional system prompt |
| `contextWindowTokens` | no | `131072` | Prompt budget |
| `reservedOutputTokens` | no | `8192` | Reserved model output budget |
| `safetyMarginTokens` | no | `64` | Must be greater than zero |
| `maxToolOutputBytes` | no | `16384` | Tool result truncation limit |
| `maxToolRounds` | no | `16` | Must be greater than zero |

Unknown fields, wrong types, and invalid values fail config loading. With
`bootstrap = 1`, a missing config on an interactive TTY prompts for the optional
`apiToken` and required `baseUrl`, validates before writing, and writes
atomically with mode `0600`. A missing config on non-TTY stdin fails without
prompting or writing. Invalid input never writes a file, and config errors never
include token values.

## Startup and fail-fast order

The host runs startup in this order:

1. `--help` and `--version`, which work before config or trust inputs exist.
2. `libharness_config_load` with bootstrap enabled.
3. Hue trust validation from `HUE_BRIDGE_CERT_SHA256` and
   `HUE_APPLICATION_KEY`.
4. Bridge resolution: `--bridge`, then `HUE_BRIDGE_HOST`, then SSDP discovery.
5. State-log path resolution and `FileStateLogger::open`.
6. Authenticated seed and background listener start (`Harness::start`).
7. Startup snapshot build and agent creation with the snapshot as
   `initial_context`.
8. The input loop (one-shot prompt or line REPL).

Any failure in steps 2 through 7 prints a redacted `hue-harness: startup failed:
...` message to stderr and exits `1` before reading input or calling the model.
The state log is opened before the seed, so a seed failure still leaves
`seed_started` and `seed_failed` records. SSE failures do not fail startup: the
listener marks itself disconnected, read tools fall back to live fetches, and
the listener retries in the background.

### Environment variables

| Variable | Used by | Behavior |
| --- | --- | --- |
| `HUE_BRIDGE_CERT_SHA256` | trust | Required 64 lowercase hex fingerprint of the bridge leaf certificate DER |
| `HUE_APPLICATION_KEY` | trust | Required 1 to 256 visible ASCII application key |
| `HUE_BRIDGE_HOST` | bridge resolution | Optional `host[:port]` override used when `--bridge` is absent |
| `HUE_STATE_LOG` | state log | Non-empty override path for the state-update JSONL log |
| `XDG_STATE_HOME` | state log | Default log at `$XDG_STATE_HOME/hue-lights/state-updates.jsonl` |
| `HOME` | state log, config | Fallback log at `$HOME/.local/state/hue-lights/state-updates.jsonl`; fallback config at `$HOME/.config/hue-lights/config.json` |
| `XDG_CONFIG_HOME` | config | Default config at `$XDG_CONFIG_HOME/hue-lights/config.json` |
| `HUE_LIVE_BRIDGE` | live tests | Set to `1` to enable opt-in live-bridge tests |
| `HUE_LIVE_MUTATE` | live tests | Set to `1` with `HUE_LIVE_BRIDGE=1` to enable state-restoring live mutations |

## State store

`Store` models state as an NgRx-style store: callers send `StoreAction` values,
`reduce(&state, action)` returns a pure immutable `Transition` with the next
`StoreState` and a list of `Effect` values, and effects run outside the reducer
behind `StoreEffects`.

`Store::dispatch` serializes dispatches with a dispatch gate, clones and reduces
state under an `RwLock`, commits the new state, writes one state-update record
through the injected `StateUpdateLogger` (when one is configured), and only then
runs the transition's effects. Logger failures return `StateLogError` to the
caller. `StoreState` contains:

- `resources`: a map keyed by `<resource_type>/<id>` with JSON object snapshots.
- `listener_status`: `connected` or `disconnected`.
- `seed_status`: `idle`, `loading`, `ready`, or `failed` with error details, and
  `seed_generation`.
- `fetches`: a bounded map of live-fetch statuses (`loading` or `failed`),
  capped at `MAX_FETCH_STATES = 64` with eviction that prefers non-loading
  entries.

Actions and reducer behavior:

| Action | Reducer behavior | Effects |
| --- | --- | --- |
| `SeedStarted` | Increments `seed_generation` and sets `seed_status` to `loading` | `LoadSeed { generation }` |
| `SeedSucceeded` | Accepted only for the current `loading` generation; replaces all resources, clears fetch statuses, sets `ready` | none |
| `SeedFailed` | Accepted only for the current `loading` generation; sets `failed` with the error | none |
| `EventReceived` | Applies add (insert), update (merge fields into an existing snapshot), and delete (remove) per event resource; clears matching fetch statuses | none |
| `ListenerConnected` / `ListenerDisconnected` | Sets `listener_status` | none |
| `LiveFetchStarted` | Marks the resource key `loading` | `FetchResource { key }` |
| `LiveFetchSucceeded` | Accepted only for a pending `loading` fetch; inserts the snapshot and clears its fetch status | none |
| `LiveFetchFailed` | Accepted only for a pending `loading` fetch; records the failure | none |
| `SetApplied` | Merges the applied fields into an existing snapshot and clears its fetch status; no-op if the resource is not cached | none |
| `ResourcesStored` | Optionally replaces all resources and inserts the given snapshots | none |

Stale seed results, duplicate seed results, and live-fetch results without a
pending fetch are ignored. `StoreState` selectors decode snapshots into
`BridgeResource`, lights, unified groups, and scenes, and return `not_found` for
missing entries.

## State-update JSONL log

The host resolves the log path with `resolve_state_log_path`:

1. `HUE_STATE_LOG`, when set and non-empty.
2. `$XDG_STATE_HOME/hue-lights/state-updates.jsonl`, when `XDG_STATE_HOME` is
   set and non-empty.
3. `$HOME/.local/state/hue-lights/state-updates.jsonl`, when `HOME` is set and
   non-empty.

If none is available, startup fails with exit code `1`. `FileStateLogger::open`
creates parent directories, opens the file in create-and-append mode, and fails
startup before the seed when it cannot. Each `Store::dispatch` appends exactly
one JSON object per line and flushes it, including no-op, ignored, and
reentrant dispatches. Records are append-only and contain no configuration
credentials.

Record fields:

| Field | Meaning |
| --- | --- |
| `sequence` | Monotonic counter starting at 1 |
| `timestamp` | UTC time from the injected `Clock`, formatted as `YYYY-MM-DDTHH:MM:SS.mmmZ` |
| `action` | Serialized `StoreAction`, with `"type"` set to the snake_case variant name |
| `changed` | `true` when the serialized before and after states differ |
| `effects` | Array of effects; each has `type` `load_seed` with `generation`, or `fetch_resource` with `key` |
| `before` | Full `StoreState` before reduction |
| `after` | Full `StoreState` after reduction |

`HueStoreBackend` returns a `config` `HueError` if a dispatch during a tool call
fails to log. `MemoryStateLogger` is the deterministic test sink, `FixedClock`
injects time, and `SystemClock` is the default.

## Backend cache behavior

`HueStoreBackend` implements `hue_tools::HueBackend` over the store and a
single-threaded `HueService` that owns the async Hue client runtime.

| Backend method | Behavior |
| --- | --- |
| `bridge_info` | Uses the cached bridge when connected and present; otherwise fetches live and stores the snapshot |
| `list_lights`, `list_groups`, `list_scenes` | Refreshes all resources when disconnected; then reads from the cache |
| `get_light` | Uses the cache when connected and present; otherwise starts a live fetch and returns the fetched light or the fetch error |
| `get_group` | Uses the cache when connected and present; otherwise refreshes all resources and reads the group |
| `set_light`, `set_group` | Sends the Hue mutation, then dispatches `SetApplied` with the requested fields on success; failures leave the cache unchanged |
| `recall_scene` | Sends the Hue mutation and returns the result without changing the cache |

The listener reseeds the store after a reconnect so cache contents match the
bridge again.

## Background SSE listener

`Harness::start` seeds resources once, then spawns the `hue-sse-listener`
thread with its own Tokio runtime. The listener opens the SSE stream, dispatches
`ListenerConnected`, applies each batch as `EventReceived`, and dispatches
`ListenerDisconnected` on stream end or error. Connect and decode failures mark
the listener disconnected and retry with the reconnect `RetryPolicy` (default 3
attempts, 200 ms base delay, 2 s maximum). After a connected stream ends, the
listener marks the store for reseed (`SeedStarted`) before reconnecting.
`Harness::shutdown` cancels the listener, joins it, and shuts down the service
thread; `Drop` performs the same cleanup on a best-effort basis.

## Host command-line interface

Usage:

```text
hue-harness [--help | --version | [--config <path>] [--bridge <host[:port]>] [prompt]]
```

- `--help` prints usage and option help and exits `0`.
- `--version` prints `hue-harness <version> (<commit>)` and exits `0`.
- `--config <path>` selects an explicit config file.
- `--bridge <host[:port]>` overrides bridge resolution.
- An optional prompt runs one model turn and exits.

Without a prompt, the host runs the shared session runner as a line-based
REPL from stdin. Empty lines are skipped, `/exit`, `/quit`, and EOF end the
session with exit code `0`, and other lines run model turns. Turn errors print
a redacted `hue-harness: ...` message to stderr and the REPL continues.

Exit codes: `0` for success, `1` for startup, config, secret, bridge, state-log,
seed, snapshot, or session failures, and `2` for unknown arguments, missing
option values, duplicate options, non-UTF-8 arguments, or extra arguments.
Usage errors print the usage line to stderr.

Output behavior:

- The shared session renderer writes to stdout, using colors only when stdout
  is a terminal whose term supports color and plain output otherwise. It prints
  `[I]> ` prompts in the REPL, response and reasoning sections, `[tool]
  {arguments}` call lines with indented results, per-step stats, and the REPL
  summary. One-shot mode prints per-step stats without a prompt or summary.
- Tool activity and model output are redacted before display; `apiToken` and
  the injected Hue application key are redacted from every displayed fragment
  and error message.
- The host no longer has its own observer, text stream sink, tool log sink, or
  REPL execution loop.

### Startup snapshot

After the seed and before the first model call, the host builds a snapshot from
the store and passes it to `libharness` as `initial_context`. The snapshot has
this compact form:

```text
Lights:
- id=<light-id> name="<json-escaped name>"
Groups:
- id=<group-id> name="<json-escaped name>"
```

Lights are sorted by name then ID. Groups are sorted by name then ID. Each entry
lists only its ID and JSON-escaped name; state, group kind, members, and other
fields are omitted. The snapshot is never truncated. `libharness` sends it as a
separate user-role context message after the system prompt and before
conversation history, counts it in prompt tokens, drops it first during pruning,
and fails agent creation when it cannot fit the prompt budget. A snapshot
overflow therefore fails startup with exit code `1` before any model request.

## C ABI integration

`//core/harness:host` links the pinned
`//third_party/libharness:libharness` static archive and calls
`libharness_config_load` and `libharness_session_run`. It passes config JSON,
Hue tool definitions JSON from `hue_tools::tool_definitions()`, a redacting
tool executor backed by `HueStoreBackend` and
`hue_tools::execute_tool_json`, a null policy, a null observer tee, the startup
snapshot as `initial_context`, program label `hue-harness`, the optional
one-shot prompt, and a redaction secret derived from the same injected
credential lookup as `BridgeTrustConfig` through the redaction secret option.
That secret is never printed or written to a host log. Normal binary execution
passes null session I/O so the shared runner uses process stdio, the raw-mode
TTY editor, theme, and signal handling. Injected test streams pass line-read,
write, is-tty, and clear-screen callbacks to the same runner. The policy
callback is null, which allows every tool call. All callback boundaries contain
panics. The binary links with
`-Clink-arg=-Wl,--allow-multiple-definition` because the bundled libharness
archive includes dependency objects that overlap Bazel rlibs. The binary is
built with `-Cstrip=symbols` by default, so it has no `.debug_*`, `.symtab`, or
`.strtab` sections while `--version` still reports stamped metadata.

## Verification

```sh
bazel build //core/harness/...
bazel test //core/harness/... --nocache_test_results --test_output=errors --jobs=1
bazel test //core/harness:e2e_test --nocache_test_results --test_output=all --jobs=1
```

The `e2e_test` target drives the real binary against loopback Hue TLS and model
SSE mocks with committed certificate fixtures. `live_test` in this package and
in `//core/libhue` stays `#[ignore]` by default and requires `HUE_LIVE_BRIDGE=1`
plus the trust variables; mutation tests also require `HUE_LIVE_MUTATE=1` and
restore the original state. The full repository gate is
`bazel run //tools:verify`.

## Known limitations

- Live-bridge tests are opt-in and never run in the default gate.
- The host speaks CLIP v2 over HTTPS only; there is no pairing command and no
  trust-on-first-use.
- The startup snapshot must fit the model prompt budget; large installations
  can fail startup with an initial-context overflow error rather than truncating
  context.
- Grouped-light state excludes `gradient` and `effects`, and grouped-light
  `dynamics` accepts `duration` only.
- The `libharness` release pin targets `linux/aarch64` musl only.
