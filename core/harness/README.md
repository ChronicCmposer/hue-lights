# core/harness

This package builds three related pieces:

- `//core/harness:hue_harness_core` (`hue_harness_core`): the NgRx-style state
  store, Hue backend adapter, bounded parallel bridge worker pool, background
  SSE listener, scheduler host adapter and worker, startup resolution, and
  state-update log.
- `//core/harness:hue_harness_host` (`hue_harness_host`): the command-line host
  adapter that wraps the pinned `libharness` shared session C ABI, resolves the
  scheduler store path, and exposes the 34 `hue_tools` tool definitions.
- `//core/harness:hue_harness` (`hue_harness`): the stripped `hue-harness`
  executable built from `src/main.rs`.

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
| `textColor` | no | `#ffffff` | Shared UI text color as `#RRGGBB` |
| `thinkingTextColor` | no | `#b0b0b0` | Shared reasoning section color as `#RRGGBB` |
| `toolCallColor` | no | `#ffffff` | Shared tool call/result color as `#RRGGBB` |
| `agentResponseColor` | no | `#ffffff` | Shared agent response color as `#RRGGBB` |
| `notificationColor` | no | `#ffffff` | Shared scheduler notification block color as `#RRGGBB` |

All five color fields are part of the shared `CommonConfig` schema, accept
case-insensitive `#RRGGBB` values, and fail validation with a field-specific
error that never echoes the input. They map to the prompt/text, thinking,
tool-call, agent-response, and notification ANSI roles when color output is
enabled.

Unknown fields, wrong types, and invalid values fail config loading. With
`bootstrap = 1`, a missing config on an interactive TTY prompts for the optional
`apiToken` and required `baseUrl`, validates before writing, and writes
atomically with mode `0600`. A missing config on non-TTY stdin fails without
prompting or writing. Invalid input never writes a file, and config errors never
include token values.

## Startup and fail-fast order

The host runs startup in this order:

1. `--help` and `--version`, which work before config or trust inputs exist.
2. `libharness_config_load` with bootstrap enabled, then
   `libharness_config_resolve_path` for the path reported as `configPath`.
3. Hue trust validation from `HUE_BRIDGE_CERT_SHA256` and
   `HUE_APPLICATION_KEY`.
4. Bridge resolution: `--bridge`, then `HUE_BRIDGE_HOST`, then SSDP discovery.
5. State-log path resolution and `FileStateLogger::open`, then metrics path
   resolution beside the state log and best-effort `FileToolMetricsLogger::open`,
   then scheduler store path resolution.
6. `Harness::start`: acquire the exclusive scheduler owner lock, run the
   authenticated seed, start the background listener, recover the scheduler
   store, and start the scheduler worker.
7. Startup snapshot build and handoff to the shared session runner with the
   snapshot as `initial_context`.
8. Shared session runner (`libharness_session_run`) in one-shot or interactive
   REPL mode.

Any failure in steps 2 through 7, or a shared session setup failure in step 8,
prints a redacted `hue-harness: startup failed: ...` message to stderr and exits
`1` before reading input or calling the model. Session turn errors are reported
as redacted `hue-harness: ...` lines and do not end the REPL.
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
| `HOME` | state log, config, scheduler store | Fallback log at `$HOME/.local/state/hue-lights/state-updates.jsonl`; fallback config at `$HOME/.config/hue-lights/config.json`; fallback scheduler store at `$HOME/.local/share/hue-lights/scheduler.json` |
| `XDG_CONFIG_HOME` | config | Default config at `$XDG_CONFIG_HOME/hue-lights/config.json` |
| `XDG_DATA_HOME` | scheduler store | Default scheduler store at `$XDG_DATA_HOME/hue-lights/scheduler.json` |
| `HUE_LIVE_BRIDGE` | live tests | Set to `1` to enable opt-in live-bridge tests |
| `HUE_LIVE_MUTATE` | live tests | Set to `1` with `HUE_LIVE_BRIDGE=1` to enable state-restoring live mutations |

## State store

`Store` models state as an NgRx-style store: callers send `StoreAction` values,
`reduce(&state, action, timestamp)` returns a pure immutable `Transition` with
the next `StoreState` and a list of `Effect` values, and effects run outside the
reducer behind `StoreEffects`. `Store::dispatch` reads the injected `Clock` once
per dispatch and passes the formatted UTC timestamp both to the reducer and to
the state-update record.

`Store::dispatch` serializes dispatches with a dispatch gate, clones and reduces
state under an `RwLock`, commits the new state, writes one state-update record
through the injected `StateUpdateLogger` (when one is configured), and only then
runs the transition's effects. Logger failures return `StateLogError` to the
caller. `StoreState` contains:

- `resources`: a map keyed by `<resource_type>/<id>` with JSON object snapshots;
  each snapshot stores its resource fields plus `updated_at`, the timestamp from
  the injected `Clock` when the snapshot was last seeded, fetched, or applied by
  an event.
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
| `ResourcesStored` | Optionally replaces all resources and inserts the given snapshots | none |

Stale seed results, duplicate seed results, and live-fetch results without a
pending fetch are ignored. `StoreState` selectors decode snapshots into
`BridgeResource`, lights, unified groups, scenes, smart scenes, behavior
scripts, behavior instances, and diagnostic event resources, and return
`not_found` for missing entries. `StoreState::oldest_updated_at` returns the oldest non-empty
`updated_at` among snapshots of the requested resource types; the backend uses
it for read freshness metadata.

`SeedSucceeded`, `LiveFetchSucceeded`, `ResourcesStored`, and `add`/`update`
events stamp the snapshots they store with the dispatch timestamp; `update`
merges fields first and then stamps the merged snapshot. Other actions leave
snapshot timestamps unchanged.

`update` events merge snapshot fields recursively. Nested JSON objects merge
key by key, incoming `null` values and empty `{}` objects mean absent and leave
cached fields unchanged, `id` and `type` stay immutable, and incoming arrays and
scalars replace the cached value. Seed results, live fetches, and
`ResourcesStored` replace snapshots wholesale, and `add` events replace an
existing snapshot instead of merging it.

## State-update JSONL log

The host resolves the log path with `resolve_state_log_path`:

1. `HUE_STATE_LOG`, when set and non-empty.
2. `$XDG_STATE_HOME/hue-lights/state-updates.jsonl`, when `XDG_STATE_HOME` is
   set and non-empty.
3. `$HOME/.local/state/hue-lights/state-updates.jsonl`, when `HOME` is set and
   non-empty.

If none is available, startup fails with exit code `1`. `FileStateLogger::open`
creates parent directories, opens the file in create-and-append mode, and fails
startup before the seed when it cannot. Startup logs a `session_started` record
before the seed; a failure to write that record also fails startup before the
seed. Each `Store::dispatch` that changes state appends exactly one JSON object
per line and flushes it, including reentrant dispatches. Dispatches whose delta
is empty (no-op, ignored, or unchanged state) are not logged and do not consume
a sequence number. Records are append-only and contain no configuration
credentials.

Record fields:

| Field | Meaning |
| --- | --- |
| `sequence` | Per-session counter starting at 1; counts emitted records only |
| `timestamp` | UTC time from the injected `Clock`, formatted as `YYYY-MM-DDTHH:MM:SS.mmmZ` |
| `action` | Snake_case action type name string with no payload; `session_started` for the session boundary record |
| `delta` | Object with `resources`, `state`, and `fetches` maps describing the state transition |

`delta` sections and presence semantics:

| Section | Key | Entry |
| --- | --- | --- |
| `delta.resources` | `type/id` | Optional full `before` and `after` resource snapshots. A missing `before` means the resource was added, a missing `after` means it was removed, and a change carries both. Snapshots include `updated_at`. |
| `delta.state` | `listener_status`, `seed_status`, or `seed_generation` | `before` and `after` values for each changed field |
| `delta.fetches` | `type/id` | Optional `before` and `after` fetch-status entries, with the same presence rules as `delta.resources` |

Every session begins with a `session_started` record at `sequence` 1 with a
timestamp and an empty delta (`{"resources": {}, "state": {}, "fetches": {}}`).
Replay resets to the default empty `StoreState` on this record, the first state
delta in a session has `sequence` 2, and sequence numbers reset per session;
file order is authoritative. Records do not carry full `before` or `after`
states, `changed`, `effects`, or action payloads.

`HueStoreBackend` returns a `config` `HueError` if a dispatch during a tool call
fails to log. `MemoryStateLogger` is the deterministic test sink, `FixedClock`
injects time, and `SystemClock` is the default.

## Tool-call metrics JSONL

The host resolves the metrics path with `resolve_metrics_log_path`: the file
`tool-metrics.jsonl` in the same directory as the resolved state-update log. It
opens the file in create-and-append mode after the state log opens. An open
failure prints a redacted `hue-harness: tool metrics log unavailable: ...`
warning to stderr and disables metrics without failing startup.

`ToolExecutor` (used by the host tool callback and available through
`Harness::tool_executor`) writes exactly one JSON object per tool call after the
tool outcome is computed, in call order. Records are flushed, append-only, never
reach the model, and contain no arguments, messages, configuration credentials,
application keys, or certificate fingerprints. Unrecognized tool names are
recorded as `unknown`. If a write fails, the executor prints a non-secret
stderr warning and returns the unchanged tool outcome.

Record fields:

| Field | Meaning |
| --- | --- |
| `tool` | Known tool name, or `unknown` for an unrecognized name |
| `target_count` | Resolved write targets in the call; `0` for reads and pre-backend validation failures |
| `put_count` | PUT requests issued; skipped targets and reads count `0` |
| `accept_ms` | Milliseconds from tool call start to the end of the PUT phase, from the injected `Clock`; `0` when no PUT was attempted |
| `event_ms` | Milliseconds from the end of the PUT phase to confirmation completion; `0` when confirmation was not attempted |
| `total_ms` | Milliseconds from tool call start to the tool outcome, including validation, live fetches, and confirmation |
| `outcome` | `ok` for success, otherwise the stable tool error category |

Timing fields use the harness `Clock` so tests with an injected clock are
deterministic. `FileToolMetricsLogger` and `MemoryToolMetricsLogger` implement
`ToolMetricsLogger`; tests pass a logger and warning sink through
`HarnessOptions::with_tool_metrics(logger, warning)`. Reads that hit the cache
still write one record with `put_count` and phase timings at `0`.

## Backend cache behavior

`HueStoreBackend` implements `hue_tools::HueBackend` over the store and a
bounded parallel `HueService` pool (4 workers by default, up to 16, sharing a
bounded command queue of 32 pending calls). Each worker owns its async Hue
client runtime; independent tool calls and scheduler jobs may overlap while
each composite write keeps its own sequential ordering, and shutdown drains
and joins every worker.

| Backend method | Behavior |
| --- | --- |
| `bridge_info` / `bridge_info_fresh` | Uses the cached bridge when connected, present, and not forced stale; otherwise fetches live and stores the snapshot |
| `list_lights`, `list_groups`, `list_scenes`, `list_smart_scenes`, `list_behavior_scripts`, `list_behavior_instances`, `list_resources` | Refreshes all resources when disconnected or when the `_fresh` variant forces or exceeds `max_age_ms`; then reads from the cache |
| `get_light` / `get_light_fresh` | Uses the cache when connected, present, and not forced stale; otherwise starts a live fetch and returns the fetched light or the fetch error |
| `get_group` / `get_group_fresh` | Uses the cache when connected, present, and not forced stale; otherwise refreshes all resources and reads the group |
| `get_smart_scene`, `get_behavior_script`, `get_behavior_instance`, `get_resource` | Same cached-or-live single-resource freshness behavior as other reads, with `_fresh` variants taking `fresh` and optional `max_age_ms` |
| `create_smart_scene`, `update_smart_scene`, `delete_smart_scene`, `create_behavior_instance`, `update_behavior_instance`, `delete_behavior_instance`, `create_scene`, `delete_scene` | Send the mutation after libhue validation, then confirm through events or a bounded live read under the shared write/verify contract; return `verified`, `status`, `reason`, pre/expected/post state, `changed_fields`, `observed`, and diagnostics |
| `create_group`, `update_group`, `delete_group` | Resolve nested `group` selectors by ID or case-insensitive exact name with optional kind against the store, reporting candidate lists on selector errors; create resolves optional `add` members into device children for rooms (mapping lights to their owning devices and enforcing `allow_room_reassign` by default) or light children for zones and always sends `metadata` plus `children`; update sends `metadata` only; delete always refreshes scenes, smart scenes, and behavior instances before preflight, refuses referenced groups unless `force` is true, allows deleting non-empty groups, and reports detached children and the grouped-light ID. All three confirm through the shared event-primary/live-GET-fallback write pipeline and return group write state with metadata, children or detached children, and grouped-light ID when known |
| `set_group_members` | Always performs a live pre-read of rooms, zones, devices, lights, scenes, smart scenes, and behavior instances per target; resolves member selectors by ID or case-insensitive exact name and kind, maps room lights to owning devices while collapsing duplicate devices, rejects zone device selectors, non-member removals, and resolved add/remove overlaps, enforces per-target `allow_empty` and `allow_room_reassign`, and returns `unchanged`/`no_change` with empty verification attempts and no PUT when the desired children set matches; accepted targets send the full replacement `children` list sequentially under one shared confirmation deadline, comparing `children` as a set and confirming grouped-light presence through events with live-list fallback, reporting pre/expected/post state, light, device, prior-room, and affected scene/smart-scene/behavior-instance IDs, and grouped-light ID/presence. A post-write mismatch or concurrent clobber returns an unverified result with diagnostics and never rolls back automatically |
| `set_light`, `set_group` | Sends the Hue mutation without an optimistic cache update, then waits for the cache to match the requested fields from a confirming event, cached no-op match, or disconnected-listener live GET; returns `verified`, `status`, `reason`, `pre_state`, `expected`, `post_state`, `changed_fields`, `affected_light_ids`, `skipped_light_ids`, `written_at`, `observed`, and diagnostics |
| `set_targets` | Resolves target selectors by explicit ID or case-insensitive exact name with optional kind; chooses one `grouped_light` PUT or member-light fan-out; sends sequential PUTs and waits for all confirmations under one shared deadline; returns per-target best-effort results with their `path` |
| `adjust_brightness` | Resolves selectors, expands rooms and zones to member lights, reads each light's confirmed cached brightness, computes `factor` multiplication or signed `brightness_delta` addition, rounds to the nearest integer, clamps to 0–100, skips off lights unless `include_off` is set, and sends member-light PUTs through the sequential PUT and shared confirmation pipeline |
| `recall_scene` | Derives expected member-light state from the scene's stored actions (with recall `dimming` overriding expected brightness), sends the recall mutation, confirms matching cached lights immediately or waits for confirming light events under the shared deadline, falls back to per-light live GETs when disconnected, and returns per-light verification and observations |

Every read method returns `hue_tools::HueReadResult` with the value, a `source`
of `cache` when no live refresh happened or `live` when the method fetched or
refreshed resources, `as_of` set to the newest snapshot `updated_at` among the
resources read for that result, and a per-resource `Freshness` map carrying
`source`, `as_of`, and `stale` (true when that snapshot is older than the newest
row in the same result, older than a supplied `max_age_ms` cutoff, or a cached
row served while the listener is disconnected). A group read spans room, zone, grouped_light, and light
snapshots because all four contribute to the unified group view; light, scene,
bridge, scheduling, and diagnostic reads use their resource type. When no snapshot exists for an empty
result, `as_of` falls back to the read time from the store clock. The `_fresh`
variants accept a force-live flag and an optional maximum cache age; forced,
expired, or missing snapshots refresh live before serving. The bridge model has
no absolute clock field (`time_zone` only), so write `written_at` uses the
injected harness clock. Read resources carry optional `dynamics` (`status`,
`speed`, `duration`) and derive `color_mode` (`xy` or `color_temperature`).
Successful writes with a positive `dynamics.duration` record an observed
transition in `HueStoreBackend` from the injected clock; reads for the written
light, grouped light, and affected member lights return a per-resource
`TransitionTiming` (`duration_ms`, `started_at`, `ends_at`, `remaining_ms`) in
`HueReadResult::transitions`, and the tools layer merges it into compact and
detailed `dynamics` fields. Expired transitions are pruned on read, and an
immediate write clears the target's recorded transition. The
`hue_tools` list tools turn reads into compact rows by default, accept optional
`detail: true` for full resources, an `ids` filter, and `fresh`/`max_age_ms`, and
`hue_list_lights` accepts an optional `on` boolean filter; smart scenes,
behavior scripts, behavior instances, and the diagnostic allowlist follow the
same cached-store freshness path, and row shapes and result fields are
documented in `core/tools/README.md`.

Write confirmation is controlled per call by `hue_tools::Verification`: by
default it polls every 500 ms for a flat 5000 ms window regardless of
transition duration; an explicit `max_ms` overrides the window and
`verify: false` skips waiting and reports `verification_disabled`. Attempts record the observed cache state at each poll
and verified writes report `confirmed_at`. The base window defaults to 5 seconds
and can be injected through `HarnessOptions::with_write_confirmation_timeout`
for tests; tests can also inject a confirmation sleeper through
`HarnessOptions::with_confirmation_sleeper`. A write whose
requested fields are already present in the cache confirms immediately. If the
listener is disconnected after the PUT, the backend performs one live GET and
reports the fresh observed state. The backend captures the pre-write state, the
confirmation expectation, the post-verdict observed state, the expected keys
that changed, affected and skipped member light IDs for grouped-light writes,
and an injected-clock `written_at` timestamp. When the timeout expires without a
match, the backend returns `verified: false`, `status: applied_unverified`,
`reason: no_state_echo`, and the refreshed observed state; the tools layer keeps
that as an `ok: true` result. Transport errors keep `status: transport_error`
with a `transport_error` reason and a failure envelope. Any non-empty bridge
error envelope, including on HTTP 2xx, rejects the write: the target reports
`status: rejected` when no requested field changed or `partial` when at least
one did, carries the redacted bridge diagnostics, refreshes
`observed`/`post_state`/`changed_fields` after every write attempt, performs no
automatic rollback, and records no transition timing. Out-of-cap durations fail
pre-flight before any PUT or state change.
`recall_scene` uses the same confirmation timeout and live-GET fallback for each
scene member light under one shared deadline. Confirmation ignores transient
`alert`, `dynamics`, and `signaling` fields. A relative `dimming_delta` with
action `up` or `down` and an explicit `brightness_delta` is converted to an
expected absolute `dimming.brightness` from the pre-write cached brightness and
clamped to 0–100; a `stop` action or omitted `brightness_delta` is treated as
transient. A write whose only requested fields are transient confirms once the
PUT is accepted and the resource is present in the cache.

`set_targets` resolves explicit IDs anywhere or exact names case-insensitively
with an optional light, room, or zone kind filter; unknown names and ambiguity
return validation errors listing candidates. A room or zone target is written
with one `grouped_light` PUT when equivalent; the backend fans out to member
light PUTs when the group has an off member and the state requests `on: true`,
or when the group has no grouped-light resource. Resolution errors abort before
any PUT. All PUTs run sequentially, then every pending confirmation shares one
confirmation deadline. Failures are reported per target with `verified`,
`observed`, an optional `error`, and the `path` (`grouped_light` or `lights`)
that was used; the tools layer reports partial failure as an error envelope
while keeping every target result.

`adjust_brightness` always writes individual member lights, never a
`grouped_light`; each PUT contains only the computed `dimming` and
`dynamics.duration` (default 0 ms when the caller omits duration), so it does
not turn a light on or off. Brightness arithmetic uses the confirmed cached
state after a live refresh when the listener is disconnected. Off lights are
returned as skipped results without a PUT by default; `include_off: true`
adjusts their stored brightness and leaves them off. Missing light brightness,
empty groups, unknown selectors, and duplicate resolved lights are validation
errors before any PUT. Skipped results have `skipped: true`, and partial PUT
failures or unconfirmed targets are reported per target under the shared
confirmation deadline.

`recall_scene` resolves the scene from the cache (refreshing all resources
first when disconnected) and derives expected state for each scene action that
targets a light from `on`, `dimming`, `color_temperature`, and `color`; a recall
`dimming` overrides the expected brightness for every member light. It sends the
recall PUT, confirms cached already-matching members immediately, waits for
confirming light events for the rest under the shared confirmation deadline,
and confirms each remaining light with one live GET when the listener is
disconnected. The result reports per-light `verified` and `observed` values with
`verified: true` only when every member is confirmed, per-light fallback errors
when a live GET fails, and the recall PUT's diagnostics.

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
`Harness::shutdown` stops and joins the scheduler worker first, cancels and
joins the listener, drains and joins the service pool, and drops the scheduler
owner lock; `Drop` performs the same cleanup on a best-effort basis.

## Scheduler store and worker

The host resolves the durable scheduler store to
`$XDG_DATA_HOME/hue-lights/scheduler.json`, falling back to
`$HOME/.local/share/hue-lights/scheduler.json`; if neither variable is set,
startup fails with a redacted `startup failed:` error before any seed or model
request. `Harness::start` acquires the non-blocking exclusive owner lock
(`scheduler.json.owner.lock`) before the seed, so only one harness process owns
a scheduler store and a busy lock fails startup redacted. If recovery or any
later startup step fails, the lock, listener, service pool, and store are
released. `Harness::shutdown` stops and joins the scheduler worker before
dropping the owner lock.

When a scheduler store is configured, `Harness::start` also constructs
`SchedulerControl` over the existing backend and wires it into
`HueStoreBackend`, so `hue_set_at`, `hue_list_scheduled`, and
`hue_cancel_scheduled` work through the `HueBackend` trait. It recovers overdue
and interrupted jobs before starting one dedicated `hue-scheduler` worker
thread off the libharness session thread. The worker drives the
runtime-agnostic `hue_scheduler` engine through injected bridge-time,
target-resolver, transition-tracker, observed-state, write-executor,
clock, and sleeper adapters; bridge work is submitted through the parallel
`HueService` pool and no scheduler store lock is held across bridge I/O. See
`core/scheduler/README.md` for the scheduler model, store, control plane,
engine, and injected host contracts.

`HarnessOptions` exposes scheduler store, clock, sleeper, and scheduled-write
executor setters for deterministic tests. Without a scheduler store, the
control plane is absent and no scheduler worker starts.

The worker thread never polls: it asks the engine for the next readiness
deadline and blocks on the shared scheduler store wake signal with that
duration (no timeout when nothing is scheduled). Store writes notify the signal,
and shutdown sets the stop flag and notifies the signal before joining.

The host passes the scheduler store path and `SchedulerStore` from
`core/harness/src/host/state_path.rs` and `host/mod.rs`; open, lock, recovery,
and resolution failures all surface as redacted startup failures.

### Scheduler notifications

The durable notification inbox lives in the scheduler store at
`$XDG_DATA_HOME/hue-lights/scheduler.json` (fallback
`$HOME/.local/share/hue-lights/scheduler.json`) and shares its exclusive owner
lock with the scheduler. Each terminal job admits one notification with the
stable ID `notification-<job_id>`, durable metadata, and a persisted result
reference; re-admitting or restarting does not duplicate it. A delivered
notification keeps its `delivered_at_ms` record for history and is never sent
again.

The host registers the `libharness` external-message callbacks only after
`Harness::start` succeeds and only for interactive REPL mode (TTY editor and
non-TTY stdin); one-shot mode never polls, displays, injects, or acknowledges
notifications. At the top of each agent step boundary, before context
projection and the next model request, `libharness` calls the external-message
callback repeatedly. The host returns every pending scheduler notification in
oldest-first order, each at most once per process until acknowledged, and the
shared session promotes the whole batch into the active turn with `steer`
semantics: every notification stays its own synthetic message, not a normal
user instruction, labelled `[synthetic_event origin="external"
source="hue-scheduler" kind="scheduled_job_terminal" id="..."
metadata={...}]` with the redacted notification text and host metadata, so the
next model step sees the batch in one request. A pending user prompt and
pending notifications at an idle boundary share the same model step.

Before the model step that includes a notification, `libharness` prints one
two-line block per notification oldest-first: the banner
`[notification] <redacted frame text> · <completed_at UTC>` and the compact
full synthetic frame JSON on the next line. The whole block uses
`notificationColor` when ANSI output is enabled and stays unstyled on plain
non-TTY output. The frame carries the job ID, request ID, status, trigger and
anchor details, created, scheduled, and completed UTC instants, bridge time
zone, per-target result summaries, skipped and drift details, diagnostics, and
a `result_ref` pointing to the scheduler store file, job ID, and notification
ID. `hue_list_scheduled` and its detail view continue to show terminal jobs
while notifications drain. Frame text and metadata, including the banner
`text` and `completed_at` fields, are redacted for the configured model
`apiToken` and Hue application key before entering model history or display.

When the shared scheduler store hint reports no pending notification, the
callback returns without reading the store file. The host also registers the
`libharness` external-message wake callback: the session passes a nonblocking
wake-pipe write descriptor, the host records it in the scheduler store, and a
store write that leaves a pending notification writes one byte so the shared
input wait blocks on the descriptor instead of timing out every 100 ms. Newly
admitted notices refresh the pending hint and wake the descriptor. The host
closes the descriptor and clears it from the store when the session ends.

The host tracks injected notification IDs in memory and acknowledges each
batch ID independently through the acknowledgement callback, updating the
scheduler store only for the acknowledged ID and clearing its injected
tracking on success. A notification batch is acknowledged only after the model
step that first includes its messages completes successfully. A failed or
cancelled step leaves `delivered_at_ms` unset so the notification stays
pending; its injected synthetic messages stay in history without re-injection,
polling continues, and the next successful model step acknowledges them.
Injected tracking is also cleared when the session notification state is torn
down. A failed or partially failed acknowledgement surfaces through the
existing `libharness` error path without losing pending notifications.
Notification poll, frame, and acknowledgement errors are reported as redacted
`hue-harness: ...` stderr lines and do not acknowledge the pending item.

## Host command-line interface

Usage:

```text
hue-harness [--help | --version | [--config <path>] [--bridge <host[:port]>] [prompt]]
```

- `--help` prints usage and option help and exits `0`.
- `--version` prints `hue-harness <version> (<commit>)` and exits `0`.
- `--config <path>` selects an explicit config file.
- `--bridge <host[:port]>` overrides bridge resolution.
- An optional prompt runs one model turn through the shared session runner and
  exits.

Exit codes: `0` for success, `1` for startup, config, secret, bridge, state-log,
seed, snapshot, session setup, turn, or write failures, and `2` for unknown
arguments, missing option values, duplicate options, non-UTF-8 arguments, or
extra arguments. Usage errors print the usage line to stderr. A forced shutdown
(a second signal while shutting down) exits `130`.

### Shared session behavior

The host is a thin adapter over `libharness`: `hue_harness_host` supplies config and
tool JSON, the redacting Hue tool executor, the startup snapshot, the
`hue-harness` program label, the optional one-shot prompt, and the Hue
application key as a shared redaction secret. `libharness` owns agent creation,
the renderer/observer wiring, stats, prompt and input selection, the REPL and
one-shot loops, commands, and graceful/forced shutdown.

- **One-shot mode** (`hue-harness <prompt>`) sends the prompt through the shared
  renderer, prints reasoning/response sections, tool call lines, indented tool
  results, and per-step assistant/tool stats, and exits. It prints no prompt,
  starts no editor, accepts no REPL commands, and prints no session summary.
- **Interactive REPL** (no prompt) runs until `/exit`, `/quit`, EOF, or
  shutdown. Blank lines are skipped. On a TTY stdin the shared raw-mode
  multiline Vim-style editor is active with `[I]> `, `[N]> `, and `[V]> `
  mode indicators: Enter submits, Ctrl+J (or Shift+Enter where the terminal
  reports it) inserts a newline, Escape leaves Insert mode, Normal/Visual
  motions, operators, undo/redo, registers, and `/` or `?` search with `n`/`N`
  repeat are available, Up/Down and Ctrl+P/Ctrl+N navigate history, and Ctrl+L
  or `/clear` clears the screen. On a non-TTY stdin the shared session uses
  line-based input with the same `[I]> ` prompt. Ctrl+C cancels the current
  input with the shared notice; a second consecutive Ctrl+C leaves the REPL. A
  SIGINT/SIGTERM triggers graceful shutdown with the shared notice and session
  summary, and a forced shutdown (a second signal while shutting down) exits
  `130` with the terminal restored.
- **Commands** are matched on the trimmed line: `/exit` and `/quit` end the
  session with exit code `0` and print the session summary; `/clear` clears the
  screen and continues. Turn errors print a redacted `hue-harness: ...` line to
  stderr and keep the REPL running.
- **Output and stats**: the shared renderer writes to stdout with ANSI colors
  only when stdout is a terminal whose TERM supports 256 colors, and plain
  output on non-TTY streams. A TTY with an unsupported TERM fails session setup
  with the shared `terminal does not support 256 colors` error (including the
  TERM value) before model calls. Output includes reasoning and response
  sections, `[tool] {compact arguments}` call lines, indented tool results,
  `[stats] assistant step=...`, `[stats] tool step=...`, context-pruning
  lines, and a `[stats] summary wall=... turns=...` summary with per-tool
  totals on REPL exit. One-shot mode prints per-step stats without a
  prompt or session summary.
- **Redaction**: `apiToken` and the injected Hue application key are replaced
  with `[REDACTED]` in every displayed text/reasoning fragment (including
  secrets split across streaming deltas), tool name, tool argument, tool
  result, stats/notice/error line, and session setup error. Tool output is also
  redacted at the Hue executor boundary before it enters model history, and the
  state-update JSONL log applies JSON-escaped redaction for the same secrets.
  The application key is passed to the shared session redaction secret list
  and is never printed or stored in any host log.
- **Removed Hue display layer**: the host no longer owns a `HostObserver`,
  `TurnTextSink`, `HostToolLogSink`, line input loop, or turn execution loop.
  It passes a null observer tee; all session display comes from `libharness`.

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
fields are omitted. The snapshot stays lights-and-groups only: scheduling and
diagnostic resources are discovered through the read tools, and the snapshot is
never truncated. `libharness` sends it as a
separate user-role context message after the system prompt and before
conversation history, counts it in prompt tokens, drops it first during pruning,
and fails agent creation when it cannot fit the prompt budget. A snapshot
overflow therefore fails startup with exit code `1` before any model request.

## C ABI integration

`//core/harness:hue_harness_host` links the pinned
`//third_party/libharness:libharness` static archive and calls
`libharness_config_load`, `libharness_config_resolve_path`, and
`libharness_session_run`. It passes config JSON,
Hue tool definitions JSON from `hue_tools::tool_definitions()`, a redacting
tool executor backed by `HueStoreBackend` through the harness `ToolExecutor`
(which calls `hue_tools::execute_tool_json` and appends one metrics record per
call), a null policy, a null observer tee, the startup
snapshot as `initial_context`, program label `hue-harness`, the optional
one-shot prompt, and a redaction secret derived from the same injected
credential lookup as `BridgeTrustConfig` through the redaction secret option.
That secret is never printed or written to a host log.

The host supplies `build_info_json` as
`{"version": <stamped VERSION>, "commit": <stamped COMMIT>}` from the same
build-info constants used by `--version`, and passes the path returned by
`libharness_config_resolve_path("hue-lights", <explicit --config or null>)` as
`config_path`. The resolved path is reported as `configPath`; config contents
are never included. `libharness` auto-registers the read-only `build_info` tool
in the shared session, so the tool definitions sent to the model contain
`build_info` in addition to the 34 `hue_tools` definitions, for 35 model tools. Its output is
`{"version", "commit", "configPath", "libharness": {"version", "commit"}}`, and
the tool description is `Return build and configuration information for this
harness.` The tool takes an empty object and reports no secrets. Normal binary execution
passes null session I/O so the shared runner uses process stdio, the raw-mode
TTY editor, theme, and signal handling. Injected test streams pass line-read,
write, is-tty, and clear-screen callbacks to the same runner. The policy
callback is null, which allows every tool call. All callback boundaries contain
panics. The binary links with
`-Clink-arg=-Wl,--allow-multiple-definition` because the bundled libharness
archive includes dependency objects that overlap Bazel rlibs. The binary is
built with `-Cstrip=symbols` by default, so it has no `.debug_*`, `.symtab`, or
`.strtab` sections while `--version` still reports stamped metadata.

## Shared MCP server reuse

`core/mcp` (`hue-lights-mcp`) reuses `hue_harness_core` without linking
`libharness`: startup resolution through the shared bridge-resolution chain,
`Harness` and `ToolExecutor`, the state-update log, the tool-call metrics log,
and the scheduler store and owner lock. `ToolExecutor::execute_json_with_job_origin`
stamps a validated scheduled-job origin on `hue_set_at` calls and logs metrics
through the same executor path. The shared `notification_frame` module builds
bounded, redacted scheduler notification frames with configurable limits so the
harness keeps its defaults while MCP event payloads fit the event limits.

The MCP server has its own state and data roots and its own scheduler owner
lock, separate from `hue-harness`; see `core/mcp/README.md` for its CLI/env
surface, state paths, protocol, events, discovery, and known limitations.

## Verification

```sh
bazel build //core/harness/... --jobs=1
bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:live_test //core/harness:startup_test //core/harness:store_test //core/harness:backend_test --jobs=1 --nocache_test_results --test_output=errors
bazel test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors
bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors
bazel run //tools:verify
```

The `host_test` and `host_binary_test` targets cover shared session parity:
color-role ANSI mapping, plain non-TTY output, invalid-color and TTY capability
errors, reasoning/tool/response rendering, per-step stats, REPL summary,
one-shot stats without prompt or summary, REPL commands, PTY raw-mode editor
behavior, terminal restoration, exit codes, and Hue-specific redaction.
`e2e_test` drives the real stripped binary against loopback Hue TLS and model
SSE mocks with committed certificate fixtures, including scheduler notification
batch display and single-step injection, mid-turn arrival at the next safe step,
shared user-prompt and notification steps, failed-step retention and later
acknowledgement, one-shot non-delivery, plain non-TTY output, and
`notificationColor` ANSI blocks on a TTY. `live_test` in this package and
in `//core/libhue` stays `#[ignore]` by default and requires `HUE_LIVE_BRIDGE=1`
plus the trust variables; mutation tests also require `HUE_LIVE_MUTATE=1` and
restore the original state. `//tools/smoke:libharness_smoke_test` links the
pinned archive and verifies its version, commit, `libharness_session_run`, and
`libharness_config_resolve_path` symbols. The full repository gate is `bazel run //tools:verify`.

## Known limitations

- Live-bridge tests are opt-in and never run in the default gate.
- The host speaks CLIP v2 over HTTPS only; there is no pairing command and no
  trust-on-first-use.
- The startup snapshot stays lights-and-groups only and must fit the model
  prompt budget; large installations can fail startup with an initial-context
  overflow error rather than truncating context. Scheduling and diagnostic
  resources are reached through read tools only.
- Grouped-light state excludes `gradient` and `effects`, and grouped-light
  `dynamics` accepts `duration` only.
- Write confirmation derives `dimming_delta` brightness only for `up` or `down`
  actions with an explicit `brightness_delta` and a cached pre-write brightness;
  `stop`, omitted `brightness_delta`, `alert`, `dynamics`, and `signaling` are
  treated as transient and do not wait for a state event. The default
  confirmation window is 5000 ms regardless of transition duration, with an
  explicit `verify.max_ms` override and `verify: false` to skip waiting.
- `update` events treat an empty object `{}` as absent, matching `null`, so a
  future state field whose legitimate value is `{}` cannot be stored or cleared
  through an update event.
- Read `as_of` is conservative: it is the oldest snapshot timestamp across the
  resource types read for the result, and for a filtered light list it covers
  all cached lights before filtering, so it can be older than the returned rows.
- The scheduler store has one owning harness per user store; a second harness
  fails startup while the owner lock is held.
- Scheduled jobs fire only while a harness worker is running; an overdue time
  job or anchored job is marked `missed` on recovery rather than fired late.
  Pending jobs are capped at 32, delays at 24 hours, and terminal history at
  100 jobs.
- Room and zone `children` writes replace the whole list and the bridge has no
  conditional write; membership always performs a live pre-read, but a
  concurrent edit after that read can still clobber the list and is reported
  as an unverified result with diagnostics rather than rolled back. Emptying a
  group removes its `grouped_light` service, room children accept `device`
  references only, zone children accept `light` references only, and deleting
  a zone cascades to scenes that reference it.
- The `libharness` release pin targets `linux/aarch64` musl only.
