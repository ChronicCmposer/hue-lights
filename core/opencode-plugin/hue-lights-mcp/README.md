# hue-lights-mcp OpenCode plugin

Project-local OpenCode plugin that discovers the local Hue Lights MCP server
over multicast DNS and registers it as the remote MCP server named
`hue-lights`.

The plugin resolves `_hue-lights-mcp._tcp.local.` with `node:dgram`, using
PTR, SRV, TXT, and A queries with a bounded timeout and retry budget. The
default UDP socket sets the multicast interface to `127.0.0.1` before sending
each query so it discovers the loopback-only server advertisement. It
accepts only the instance `Hue Lights MCP` with TXT records `path=/mcp` and
`v=1`, ignores the resolved interface address, and registers the server at
`http://127.0.0.1:<SRV-port>/mcp` with protocol `2026-07-28`.

Discovery runs in the background: it retries until the service is found and
then re-resolves about every 30 seconds. The synchronous transform reads the
latest discovered URL, so the plugin calls `ctx.mcp.reload()` only when the URL
changes. When no URL is discovered, no `hue-lights` server is registered. All
timers, in-flight queries, and the transform registration are owned by the
plugin setup scope and stopped or disposed on plugin reload and cancellation.

## Per-session scheduled-job wakeup

The plugin registers a `ctx.session.hook("context")` hook. On each model
request it lists automations for the session and, while no matching Hue event
watch exists, appends a system part with a concise instruction containing the
exact session ID and the exact `automation_create` request to create:

- automation name `hue-lights scheduled jobs <sessionID>`;
- event trigger `{ "type": "event", "server": "hue-lights", "event":
  "hue.scheduled_job.finished", "args": { "session_id": "<sessionID>" } }`;
- prompt action with the owning session as its default target and the prompt
  `A scheduled Hue job finished. Use the event JSON below to report the result
  and take any follow-up action the user asked for.`

The model creates the watch from its local session, which satisfies
OpenCode's `opencode_watch_mcp_event` permission; the plugin cannot create the
watch itself. The instruction is not injected again once a matching Hue event
watch exists. Listing failures, malformed listings, permission denial, and
service errors leave the plugin running without injecting a duplicate
instruction.

The plugin subscribes to `session.deleted` and, for the deleted session's
directory, removes only automations named for that session with the matching
Hue event trigger. Unrelated automations are never removed, and delete or list
failures are limited to the affected automation. The hook registration, event
subscription, discovery timers, and transform registration are owned by the
plugin setup scope and disposed on plugin reload.

### Live OpenCode check (opt-in)

The live OpenCode automation flow is a manual check outside the default gate.
Prerequisites:

- a running `hue-lights-mcp` server with valid bridge trust inputs;
- the bundled plugin staged under an OpenCode plugin directory;
- an OpenCode session using protocol `2026-07-28`;
- a local session permitted to create the `hue.scheduled_job.finished` event
  watch.

With those prerequisites, the session should show the instruction, create the
named Hue event watch after approval, and receive `hue.scheduled_job.finished`
prompts only for its own scheduled jobs. The default test suite uses mocked
plugin context, session, automation service, and event stream and needs no
OpenCode runtime.

Modules:

- `index.ts` registers the transform, context hook, and `session.deleted`
  subscription, starts discovery, and returns the scope cleanup function.
- `automation.ts` defines the per-session automation name, create request,
  instruction text, matching rules, and `session.deleted` cleanup.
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
DNS sockets and plugin context, including `contract.test.ts`, which checks the
automation trigger, event name, payload fields, protocol, and discovery
identity against the committed server event fixture
`core/mcp/tests/fixtures/events_opencode_2_6_7.json`; `bundle_test` checks the
Bazel-produced `:index` bundle with `node:dgram` kept external. Test files are
not loaded as plugins: OpenCode discovers the directory as one plugin whose
entry is `index.js`.
