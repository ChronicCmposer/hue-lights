# Hue MCP server

`hue-lights-mcp` is a standalone MCP server that exposes the existing Hue tools over loopback HTTP at `/mcp`.

The server links the pinned `libmcp` static library through small Rust FFI
declarations. `core/mcp` owns the Hue-specific parts: CLI/env parsing, bridge
resolution and seed, harness/scheduler/notifier startup, tool definitions and
executor, scheduler event definitions and replay callback, service identity and
TXT records, and the state and metrics paths. `libmcp` owns the loopback
listener, `/mcp` transport, `/health`, bounded tool bridge, mDNS registration
lifecycle, and Events capability, stream, framing, and replay validation.

## Run

```sh
HUE_BRIDGE_CERT_SHA256=<fingerprint> \
HUE_APPLICATION_KEY=<application-key> \
bazel run //core/mcp:hue-lights-mcp -- --bridge 192.0.2.10 --port 0
```

The server binds `127.0.0.1` only and prints the chosen `http://127.0.0.1:<port>/mcp` address on startup.

## Options

- `--bridge <host[:port]>` selects the Hue bridge endpoint.
- `--port <u16>` selects the loopback port. `0` uses an ephemeral port.
- `--state-dir <path>` selects the directory for `state-updates.jsonl`, `tool-metrics.jsonl`, and `scheduler.json`.
- `--help` and `--version` print usage or version information.

## Environment and state paths

- `HUE_BRIDGE_CERT_SHA256` and `HUE_APPLICATION_KEY` are required trust inputs.
- `HUE_BRIDGE_HOST` supplies the bridge endpoint when `--bridge` is absent.
- SSDP discovery runs only when neither the flag nor the environment sets a bridge endpoint.
- `--state-dir <path>` places `state-updates.jsonl`, `tool-metrics.jsonl`, and
  `scheduler.json` in that directory.
- Without `--state-dir`, the state log is `HUE_STATE_LOG` when set, otherwise
  `$XDG_STATE_HOME/hue-lights/state-updates.jsonl`, otherwise
  `$HOME/.local/state/hue-lights/state-updates.jsonl`; the metrics log is
  `tool-metrics.jsonl` in the same directory.
- Without `--state-dir`, the scheduler store is
  `$XDG_DATA_HOME/hue-lights/scheduler.json`, otherwise
  `$HOME/.local/share/hue-lights/scheduler.json`.
- The server keeps its own state and scheduler owner lock, separate from
  `hue-harness`. The container mounts host state at `/state` and host data at
  `/data` with `XDG_STATE_HOME=/state` and `XDG_DATA_HOME=/data`.

The server reuses the shared harness startup resolution, `ToolExecutor`,
state-update log, tool-call metrics log, and scheduler store. See
`core/harness/README.md` for the shared runtime and `deploy/README.md` for the
deployment archive, systemd unit, credential flow, and release publish wiring.

## Discovery

After the owner lock, bridge seed, SSE listener, scheduler worker, and loopback HTTP bind all succeed, `libmcp` starts the listener and advertises the service type `_hue-lights-mcp._tcp.local.` with instance name `Hue Lights MCP`, the bound loopback port, and TXT records `path=/mcp` and `v=1`. `libmcp` registers the advertisement only after the listener is ready; startup fails if registration fails. The advertisement contains no bridge address, application key, or certificate fingerprint, and it is unregistered on graceful shutdown and free.

The opt-in live mDNS integration check is a manual check outside the default gate; see Verification.

## Protocol

The server uses MCP protocol version `2026-07-28` in stateless JSON mode. Each request must include `_meta` protocol metadata and the `Mcp-Method` header; `tools/call` also needs `Mcp-Name`. Tool names, descriptions, and input schemas match the harness `hue_tools` definitions.

Tool results use one text content block with the same payload as the harness tools. Redaction replaces the application key with `[REDACTED]` before results are returned, and the state log uses the same redaction.

When a `tools/call` request carries `_meta["ai.opencode/sessionID"]`, the server stamps that value as the scheduled job origin for `hue_set_at` jobs. Invalid or absent session values are ignored. Session identifiers are not added to tool results or logs.

Requests to `/mcp` are handled by the MCP transport; other paths return `404`. Send `SIGTERM` or `SIGINT` for a graceful shutdown.

## Events

The server advertises the MCP Events extension `io.modelcontextprotocol/events` in its server capabilities as `{"events":{"types":["hue.scheduled_job.finished"]}}`. `events/list` returns the single `hue.scheduled_job.finished` event type with `push` delivery.

The server supplies the event type definition through the libmcp `events_json` contract; libmcp owns the Events capability, stream framing, matching, heartbeats, cancellation, cleanup, and replay page validation. The event type input schema accepts only a valid `session_id` and rejects extra or echoed arguments. The event payload schema describes top-level `session_id` and `description` plus the harness notification frame fields `id`, `source`, `kind`, `text`, and `metadata`.

`events/stream` requires the event name and matching `session_id` arguments. It returns an `active` notification with the subscription cursor, `truncated`, and `heartbeatMs`, then pushes matching `event` notifications carrying `eventId`, `name`, `timestamp`, `data`, `cursor`, and subscription metadata. Heartbeats repeat on the fixed interval with the latest cursor. Unknown event types and invalid arguments are rejected as JSON-RPC errors.

Each stream has a bounded buffer; overflow or hub shutdown ends the stream with a `terminated` error notification. A JSON-RPC `notifications/cancelled` notification cancels the matching stream and removes its subscription. The subscription also cleans up when the client disconnects.

Scheduler notifications are the durable event source and replay cursor store. A background notifier wakes on scheduler store changes, builds bounded, redacted `hue-scheduler` `scheduled_job_terminal` frames for `hue.scheduled_job.finished`, publishes them through `libmcp_server_publish_event` before acknowledging the scheduler notification, and acknowledges jobs without an origin session or with malformed origin metadata without emitting an event. libmcp routes published events to matching session streams. Because libmcp publish reports acceptance rather than a subscriber count, acknowledgement follows an accepted publish while pending and delivered notifications both stay retained for replay. Each event ID and cursor is the scheduler notification ID.

The replay callback returns retained pending and delivered scheduler notifications for the requested session in stable order, from the requested cursor or from the earliest retained notification when no cursor is given; duplicate event IDs are safe for clients that deduplicate by `eventId`. A requested cursor that is no longer retained is reported with `active` `truncated: true` before the retained events are replayed. The scheduler store retention bounds remain the only replay bounds; no extra state file is written.

## Container image

`//core/mcp:hue_lights_mcp_image` is a Linux/arm64 scratch OCI image with entrypoint `/bin/hue-lights-mcp`. The image contains the static `hue-lights-mcp` binary at `/bin/hue-lights-mcp` with mode `0755`, plus empty `/state` and `/data` directories and `XDG_STATE_HOME=/state` and `XDG_DATA_HOME=/data` environment defaults.

Build the Docker-archive tarball tagged `hue-lights-mcp:latest` with:

```sh
bazel build --config=release --jobs=1 //core/mcp:hue-lights-mcp-container.tar
```

`//core/mcp:image_test` verifies the archive tag, image entrypoint and environment, the binary path and mode, and that the binary is a static AArch64 executable suited to the scratch image.

## Verification

```sh
bazel build //core/mcp/... --jobs=1
bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors
bazel test //core/opencode-plugin/hue-lights-mcp/... --jobs=1 --nocache_test_results --test_output=errors
```

`//core/mcp:e2e_test` is the consolidated hermetic end-to-end coverage. It
drives the live server through a raw MCP client against a committed loopback
TLS bridge mock and covers tool-surface equality, mDNS identity, no secret
leaks, session origin stamping, scheduled-job firing, `hue.scheduled_job.finished`
delivery, replay from retained notifications, pruned-cursor truncation, and
no-origin acknowledgement. `//core/mcp:events_test` checks the committed
OpenCode event fixture, and the plugin `contract.test.ts` checks the plugin
automation trigger, event name, payload fields, and identity constants against
the same committed server fixture. Default tests use only committed fixtures
and loopback mocks.

The opt-in live mDNS integration check is manual and outside the default gate:

```sh
bazel test //core/mcp:e2e_test --jobs=1 --nocache_test_results --test_output=errors --test_env=HUE_MCP_LIVE_MDNS=1 --test_timeout=60
```

Live Hue bridge tests remain opt-in through `HUE_LIVE_BRIDGE=1` (and
`HUE_LIVE_MUTATE=1` for mutations) and are excluded from the default gate.

### Live OpenCode check (opt-in)

The live OpenCode automation flow is a manual check outside the default gate.
Prerequisites: a running `hue-lights-mcp` server with valid bridge trust
inputs, the bundled plugin staged under an OpenCode plugin directory, an
OpenCode session using the `2026-07-28` protocol, and a local session allowed
to create the `hue.scheduled_job.finished` event watch. In that session the
context hook should inject the Hue automation instruction, the model creates
the named Hue event watch after approval, and only that session should receive
`hue.scheduled_job.finished` prompts for its own scheduled jobs.

## Known limitations

- The server is loopback-only (`127.0.0.1`) with no authentication; the
  loopback bind is the trust boundary.
- The release artifacts target Linux aarch64 musl only, and the container image
  is a scratch image with the static server binary.
- One Hue bridge is expected; bridge trust requires the certificate fingerprint
  and application key, with no pairing command or trust-on-first-use.
- Live bridge, live mDNS, and live OpenCode checks are opt-in and never run in
  the default gate.
- Events are delivered through the experimental MCP Events extension, and
  replay is bounded by the scheduler store retention limits.
