# Hue MCP server

`hue-lights-mcp` is a standalone MCP server that exposes the existing Hue tools over loopback HTTP at `/mcp`.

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

## Environment

- `HUE_BRIDGE_CERT_SHA256` and `HUE_APPLICATION_KEY` are required.
- `HUE_BRIDGE_HOST` supplies the bridge endpoint when `--bridge` is absent.
- SSDP discovery runs only when neither the flag nor the environment sets a bridge endpoint.
- `XDG_STATE_HOME` and `XDG_DATA_HOME` follow the harness layout when `--state-dir` is absent. `HUE_STATE_LOG` overrides the state log path.

## Discovery

After the owner lock, bridge seed, SSE listener, scheduler worker, and loopback HTTP bind all succeed, the server advertises the service type `_hue-lights-mcp._tcp.local.` with instance name `Hue Lights MCP`, the bound loopback port, and TXT records `path=/mcp` and `v=1`. Startup fails if registration fails. The advertisement contains no bridge address, application key, or certificate fingerprint, and it is unregistered on graceful shutdown and drop.

Set `HUE_MCP_LIVE_MDNS=1` to run the opt-in live mDNS integration test.

## Protocol

The server uses MCP protocol version `2026-07-28` in stateless JSON mode. Each request must include `_meta` protocol metadata and the `Mcp-Method` header; `tools/call` also needs `Mcp-Name`. Tool names, descriptions, and input schemas match the harness `hue_tools` definitions.

Tool results use one text content block with the same payload as the harness tools. Redaction replaces the application key with `[REDACTED]` before results are returned, and the state log uses the same redaction.

When a `tools/call` request carries `_meta["ai.opencode/sessionID"]`, the server stamps that value as the scheduled job origin for `hue_set_at` jobs. Invalid or absent session values are ignored. Session identifiers are not added to tool results or logs.

Requests to `/mcp` are handled by the MCP transport; other paths return `404`. Send `SIGTERM` or `SIGINT` for a graceful shutdown.

## Events

The server advertises the MCP Events extension `io.modelcontextprotocol/events` in its server capabilities as `{"events":{"types":["hue.scheduled_job.finished"]}}`. `events/list` returns the single `hue.scheduled_job.finished` event type with `push` delivery.

The event type input schema accepts only a valid `session_id` and rejects extra or echoed arguments. The event payload schema describes top-level `session_id` and `description` plus the harness notification frame fields `id`, `source`, `kind`, `text`, and `metadata`.

`events/stream` requires the event name and matching `session_id` arguments. It returns an `active` notification with the subscription cursor, `truncated`, and `heartbeatMs`, then pushes matching `event` notifications carrying `eventId`, `name`, `timestamp`, `data`, `cursor`, and subscription metadata. Heartbeats repeat on the fixed interval with the latest cursor. Unknown event types and invalid arguments are rejected as JSON-RPC errors.

Each stream has a bounded buffer; overflow or hub shutdown ends the stream with a `terminated` error notification. A JSON-RPC `notifications/cancelled` notification cancels the matching stream and removes its subscription. The subscription also cleans up when the client disconnects.

Scheduler notifications are the durable event source and replay cursor store. A background notifier wakes on scheduler store changes, builds bounded, redacted `hue-scheduler` `scheduled_job_terminal` frames for `hue.scheduled_job.finished`, delivers matching-session events before acknowledging the scheduler notification, and acknowledges jobs without an origin session or with malformed origin metadata without emitting an event. Each event ID and cursor is the scheduler notification ID.

The stream replays retained pending and delivered scheduler notifications for its session in stable order, from the requested cursor or from the earliest retained notification when no cursor is given; duplicate event IDs are safe for clients that deduplicate by `eventId`. A requested cursor that is no longer retained is reported with `active` `truncated: true` before the retained events are replayed. The scheduler store retention bounds remain the only replay bounds; no extra state file is written.

## Container image

`//core/mcp:hue_lights_mcp_image` is a Linux/arm64 scratch OCI image with entrypoint `/bin/hue-lights-mcp`. The image contains the static `hue-lights-mcp` binary at `/bin/hue-lights-mcp` with mode `0755`, plus empty `/state` and `/data` directories and `XDG_STATE_HOME=/state` and `XDG_DATA_HOME=/data` environment defaults.

Build the Docker-archive tarball tagged `hue-lights-mcp:latest` with:

```sh
bazel build --config=release --jobs=1 //core/mcp:hue-lights-mcp-container.tar
```

`//core/mcp:image_test` verifies the archive tag, image entrypoint and environment, the binary path and mode, and that the binary is a static AArch64 executable suited to the scratch image.
