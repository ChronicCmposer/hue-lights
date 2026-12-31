# hue-lights-mcp OpenCode plugin

Project-local OpenCode plugin that discovers the local Hue Lights MCP server
over multicast DNS and registers it as the remote MCP server named
`hue-lights`.

The plugin resolves `_hue-lights-mcp._tcp.local.` with `node:dgram`, using
PTR, SRV, TXT, and A queries with a bounded timeout and retry budget. It
accepts only the instance `Hue Lights MCP` with TXT records `path=/mcp` and
`v=1`, ignores the resolved interface address, and registers the server at
`http://127.0.0.1:<SRV-port>/mcp` with protocol `2026-07-28`.

Discovery runs in the background: it retries until the service is found and
then re-resolves about every 30 seconds. The synchronous transform reads the
latest discovered URL, so the plugin calls `ctx.mcp.reload()` only when the URL
changes. When no URL is discovered, no `hue-lights` server is registered. All
timers, in-flight queries, and the transform registration are owned by the
plugin setup scope and stopped or disposed on plugin reload and cancellation.

Modules:

- `index.ts` registers the transform, starts discovery, and returns the scope
  cleanup function.
- `resolver.ts` encodes and parses DNS-SD messages, validates the service
  identity and TXT records, and builds the loopback URL.
- `discovery.ts` owns the retry, periodic refresh, change notification, and
  cancellation lifecycle.

The plugin adds no npm dependency or helper binary. The committed source lives
in this source tree. It is not staged for this repository's OpenCode
sessions; the deploy tool installs the bundled `index.js` as
`/var/lib/opencode/plugins/hue-lights-mcp/index.js` and the deployment archive
packs it at `plugins/hue-lights-mcp/index.js`.

Verification tooling lives in this directory as well:

```sh
bazel test //core/opencode-plugin/hue-lights-mcp:bun_test \
           //core/opencode-plugin/hue-lights-mcp:bundle_test
```

`bun_test` runs the TypeScript tests under the pinned Bun runtime with mocked
DNS sockets and plugin context; `bundle_test` checks the Bazel-produced
`:index` bundle with `node:dgram` kept external. Test files are not loaded as
plugins: OpenCode discovers the directory as one plugin whose entry is
`index.js`.
