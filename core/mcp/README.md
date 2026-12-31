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
