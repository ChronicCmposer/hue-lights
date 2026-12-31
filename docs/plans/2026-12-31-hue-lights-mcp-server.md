---
status: complete
phase: 13
updated: 2026-12-31
---

# Implementation Plan — Hue Lights MCP server, OpenCode plugin, session wakeup, and deployment

## Goal

Add a standalone Hue Lights MCP server target to the repository and connect it to OpenCode without
packaging MCP into the harness binary or container image.

- Add a Rust `core/mcp` crate with binary `hue-lights-mcp`, reusing `core/harness` startup,
  `core/libhue`, `core/tools`, and `core/scheduler`. The server binds `127.0.0.1:0`, exposes the
  existing `core/tools` surface unchanged over Streamable HTTP MCP at `/mcp`, uses no
  authentication, fails fast on bridge startup failure, and advertises mDNS only after startup
  succeeds.
- Advertise `_hue-lights-mcp._tcp.local.` with instance `Hue Lights MCP` and TXT records
  `path=/mcp` and `v=1`; keep the plugin's mDNS resolution in the OpenCode plugin so no stdio shim
  or fixed configured URL is required.
- Add an OpenCode plugin under `core/opencode-plugin/hue-lights-mcp/` that resolves the
  service with `node:dgram`, registers the discovered `remote` MCP server named `hue-lights`
  through synchronous `ctx.mcp.transform`, re-resolves periodically, and cleans up all timers and
  background work across plugin reloads.
- Carry an optional origin session ID on scheduled Hue jobs and expose terminal notifications
  through the experimental MCP Events extension (`io.modelcontextprotocol/events`) as event type
  `hue.scheduled_job.finished`, filtered by `session_id`. The scheduler notification store is the
  durable event source and replay cursor store.
- Add a per-session OpenCode automation instruction through the session context hook so the model
  creates a local-session event watch for its own session; the event action uses a prompt action
  with the automation's owning session as target. Automations are named per session and cleaned
  up when the session is deleted.
- Add a Rust `deploy/` tool, systemd unit, encrypted systemd env-file credential, scratch
  `rules_oci` container image, and self-contained deployment archive
  `hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz`. Shared `//:publish` publishes it to
  `~/Downloads` as `hue-lights-mcp-linux-aarch64-musl-deployment-vX.Y.Z.tar.gz`; the deploy tool
  stages the plugin and prints `systemctl` guidance only for `hue-lights-mcp.service`, with no
  OpenCode restart note.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four
responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands. Fix failures before proceeding, or record
   an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules,
   including contract compatibility, error and secret handling, bounded state and buffers,
   comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and
   no host tools in Bazel actions.
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN`. Record an entry
   for every defect and write `No defects found.` plus what was checked when none are found.
   Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status
   (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next
   step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable
   behavior get a regression test.

Defect logs, appended to and never rewritten:

- Run-local mirror for all phases:
  `/root/dev/hue-lights/.ralph/20261231T005243Z-hue-lights-mcp-server/defects.md`
- Repository log for all phases:
  `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`

Git and repository rules:

- All work happens in `/root/dev/hue-lights`. Commit locally at the end of each phase after
  review and defect logging.
- Do not push, tag, publish, or deploy in any phase. Do not rewrite history.
- Keep the run-local and repository plan copies synchronized:
  `/root/dev/hue-lights/.ralph/20261231T005243Z-hue-lights-mcp-server/implementation-plan.md`
  and
  `/root/dev/hue-lights/docs/plans/2026-12-31-hue-lights-mcp-server.md`.
- Do not add dependency, crate, or tool version numbers to README or other documentation files;
  versions belong only in `pin.json` and pinned configuration files (maintainability hazard).
- Do not add a `WORKSPACE` file. Load every rule symbol explicitly from its module. Keep all
  Starlark, Rust, Go, C, and header source files comment-free. Use no host `tar`, `unzip`,
  `patch`, `curl`, compiler, or package manager from Bazel actions.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through
  `HUE_LIVE_BRIDGE=1` and, for mutations, `HUE_LIVE_MUTATE=1`; restore original bridge state.
- Use `--jobs=1` for heavy Rust compilation or the full verification gate.

## Context and Decisions

Settled by design grilling on 2026-12-30 and 2026-12-31 (Q1–Q46), then confirmed by the user.

| Decision | Rationale | Source |
|----------|-----------|--------|
| MCP lives in the Hue Lights repository as its own deployable under `core/mcp`; not part of the harness binary or harness container image | Separate deployable with a clean service boundary while reusing shared core libraries | Q1, Q45 |
| Model after `dev/reminders` split: HTTP MCP server plus OpenCode plugin; no local stdio shim | Avoids x509 setup and avoids editing `opencode.jsonc`; OpenCode has no built-in MCP discovery | Q2–Q4 |
| OpenCode plugin performs mDNS discovery and registers a `remote` server named `hue-lights` through `ctx.mcp.transform` | OpenCode 2.6.7 offers only `local`/`remote` MCP types and exposes the MCP transform/reload hook | Q4, Q22 |
| mDNS service: `_hue-lights-mcp._tcp.local.`, instance `Hue Lights MCP`, TXT `path=/mcp`, `v=1` | Matches the reminders service-discovery convention; one Hue bridge expected | Q6 |
| Server listens on `127.0.0.1:0` (ephemeral loopback), no authentication | Loopback bind is the trust boundary; advertised port is dynamic | Q11, Q12 |
| Server runs in its own OCI container with host networking (`--net-host`); OpenCode container is also host-networked | Loopback and mDNS are reachable without a published port or host adapter | Q7, Q20 |
| Server stack is Rust with pinned `rmcp` 3.17.0 and pinned `mdns-sd` 0.23.1; minimal server features; no hand-rolled MCP protocol | `rmcp` supports MCP 2026-07-28, capabilities extensions, and custom requests; avoids protocol edge-case ownership | Q8, Q16, Q45 |
| Full existing `core/tools` surface unchanged; same schemas/execution path; tool results use the harness JSON text envelope, `isError`, and application-key redaction | `core/tools` remains the single tool source of truth | Q9, Q25 |
| Config is environment and CLI only: required `HUE_BRIDGE_CERT_SHA256` and `HUE_APPLICATION_KEY`; optional `HUE_BRIDGE_HOST`/`--bridge`, `--port` default `0`, `--state-dir`, `--help`, `--version` | Matches harness trust inputs and a systemd env-file credential | Q10, Q17, Q33 |
| Bridge resolution chain: `--bridge`, then `HUE_BRIDGE_HOST`, then SSDP discovery | Same behavior as `hue-harness` | Q24 |
| Startup is fail-fast; advertise mDNS only after owner lock, bridge seed, SSE listener, scheduler worker, and HTTP bind succeed | A failed service must not advertise a dead endpoint; systemd retries | Q23 |
| Server has its own state/data roots: `/var/lib/hue-lights-mcp/state` → `/state` (`XDG_STATE_HOME=/state`) and `/var/lib/hue-lights-mcp/data` → `/data` (`XDG_DATA_HOME=/data`) using existing `hue-lights` paths | Independent from `hue-harness` state and scheduler owner lock | Q10, Q21 |
| Plugin resolver is a small TypeScript DNS-SD client using `node:dgram`, bounded timeout; no new npm dependency or helper binary | Self-contained and deployable as one bundled plugin file | Q14 |
| Discovery lifecycle: non-blocking background retry until found, register transform immediately with unset URL, re-resolve ~30 s, reload only on URL change; scope-owned cleanup | OpenCode plugin activation must not block on an optional service; plugin reloads must stop old timers | Q31, Q32, Q15 |
| Deploy uses Rust `deploy/` binary, systemd unit and encrypted env-file credential; deploy never invokes `systemctl`; prints guidance only for `hue-lights-mcp.service` | Follows harness deployment pattern; OpenCode 2.6.7 hot-reloads plugin directory changes so no OpenCode restart guidance | Q13, Q17–Q20, Q26, Q31 |
| Credential lifecycle: rewrite only when both required trust values are supplied, otherwise preserve an existing valid credential, fail closed when absent | Safe redeploys without losing existing credentials | Q18, Q19 |
| Container image is a `rules_oci` 2.3.5 scratch image with `/bin/hue-lights-mcp` mode `0755`, exported as `hue-lights-mcp-container.tar` tagged `hue-lights-mcp:latest` | Same image pattern as harness | Q30 |
| Deployment archive is `hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz` containing `deploy`, container tar, plugin, unit, and `BUILD-INFO.txt`; shared `//:publish` appends version | Self-contained operator bundle; publish tool unchanged | Q27–Q29 |
| Scheduled jobs gain optional origin metadata carrying the OpenCode session ID; hidden from `hue_list_scheduled` output | Durable single source for event routing without changing the shared tool surface | Q35, Q44 |
| Job completions publish event type `hue.scheduled_job.finished` with required `session_id` input filter and push delivery; payload reuses the harness notification frame plus `session_id` and `description` | Matches harness notifications and keeps event size bounded/redacted | Q40 |
| Scheduler notifications are the durable event source and replay cursor store; cursor is notification ID; pruned cursors produce `active` with `truncated: true`; duplicate delivery is safe by `eventId` | Reuses existing bounded scheduler persistence and avoids a second event log | Q41 |
| Jobs without an origin session are acknowledged without publishing an event | Non-OpenCode MCP clients still work; no consumer exists for the notification | Q43 |
| Wakeup uses per-session OpenCode automation; context hook injects an instruction while no matching automation exists; model creates the local-session event watch; prompt action targets the owning session; plugin manages naming and `session.deleted` cleanup | Uses OpenCode's authorized MCP event automation path without a custom plugin subscription API | Q34, Q36–Q39, Q42 |
| MCP Events protocol is implemented through `rmcp` custom requests (`on_custom_request`) and extension capability `io.modelcontextprotocol/events`; contract must match OpenCode's client and fixtures | Keeps the server on `rmcp` while supporting the required beta extension | Q36, Q37 |
| Verification uses hermetic Rust protocol/bridge tests, Bun plugin tests with mocked context/automation/dgram, and a documented opt-in live OpenCode check | Deterministic default gate without requiring a running OpenCode instance | Q46 |

OpenCode 2.6.7 facts confirmed during grilling:

- Plugins under each config root's `plugin/` or `plugins/` directories hot-reload through the
  plugin supervisor (100 ms debounce), so staging the plugin needs no OpenCode restart note.
- `ctx.mcp.transform` callbacks are synchronous; discovery must complete or be driven outside
  the callback before registering/calling `ctx.mcp.reload()`.
- MCP calls carry `_meta["ai.opencode/sessionID"]`; OpenCode exposes MCP Events only on protocol
  `2026-07-28` with capability `extensions["io.modelcontextprotocol/events"]`.
- OpenCode automation event watches require creation from a local session tool call and permission
  `opencode_watch_mcp_event`; event payloads are fenced as untrusted data and prompt actions
  default to the automation's owning session.
- `session.deleted` does not automatically remove automations; plugin cleanup is required.

## Acceptance Tests

| Acceptance test | Phase |
|-----------------|-------|
| 1. Pinned `mdns-sd` and its closure build hermetically without build scripts or host tools | P1 |
| 2. Pinned `rmcp` 3.17.0 and its minimal server closure build hermetically with extension/custom-request support | P2, P3 |
| 3. Scheduler jobs round-trip optional origin metadata across persistence and terminal notifications; old stores load; `hue_list_scheduled` output shape is unchanged | P4 |
| 4. `core/mcp` starts via the shared harness startup path, binds loopback ephemeral port, fails fast on startup errors, and exposes the unchanged `core/tools` surface with harness outcome encoding and redaction | P5 |
| 5. The server stamps `_meta["ai.opencode/sessionID"]` into scheduled job origin and never leaks the application key or session IDs into tool output | P5 |
| 6. mDNS advertisement identity, timing after startup, and shutdown unregistration are correct | P6 |
| 7. MCP Events advertises `io.modelcontextprotocol/events`, lists `hue.scheduled_job.finished`, filters by `session_id`, streams events with replay/cursors/truncation, handles cancellation, and emits bounded heartbeats | P7, P8 |
| 8. Scheduler notification notifier acknowledges no-origin jobs without events, publishes matching-origin events once, replays retained notifications from cursor, and reports pruned gaps as truncated | P8 |
| 9. Plugin mDNS resolver discovers `_hue-lights-mcp._tcp.local.`, builds `http://127.0.0.1:<port>/mcp`, retries/re-resolves, reloads only on URL change, and cleans up on reload | P9 |
| 10. Plugin context hook injects the per-session automation instruction only while no matching automation exists; naming, ownership, prompt action default target, and `session.deleted` cleanup are correct | P10 |
| 11. Container image contains `/bin/hue-lights-mcp` with correct mode and tag; release binary target builds for linux/aarch64 musl | P11 |
| 12. Deploy tool stages plugin/unit/credential/image, preserves valid credentials when trust inputs are absent, fails closed when absent and no credential exists, creates the deployment archive, and prints only the server systemctl guidance | P12 |
| 13. Full repository verification passes with no open Critical or High defect and documentation matches the implementation | P13 |

## Phases

### Phase P1: pin mdns-sd and its dependency closure

- [x] P1.1 Add per-crate pins under `third_party/` for `mdns_sd` 0.23.1 and its required closure
  (`fastrand`, `flume`, `if_addrs`, `socket_pktinfo`; use pinned companion versions from the
  proven reminders pin layout when compatible). Generate each pin's `pin.json`,
  `*-module-extension.bzl`, and `BUILD.bazel` using the repository's existing read-only pin
  pattern: `ctx.download_and_extract` only, no Cargo/build scripts, and no host tools. Enable
  only the features required by the server (`async` and required logging behavior); declare
  every dependency explicitly in the rendered BUILD file. Update existing `mio`, `socket2`,
  `log`, or related pins only if their feature/version contract requires it, keeping existing
  pinned versions stable where possible.
- [x] P1.2 Wire the new module extensions into `MODULE.bazel` using the existing repeated
  `use_extension` + `archive` + `use_repo` style. Update `third_party/README.md` with the new
  pin group, rationale, and any changed feature flags. Ensure every new file/directory uses
  owner:group `999:992`, directories `0770`, files `0660`.
- [x] P1.3 Verify:
  `bazel build @mdns_sd//:mdns_sd @fastrand//:fastrand @flume//:flume @if_addrs//:if_addrs @socket_pktinfo//:socket_pktinfo --jobs=1` and
  `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.4 Review the diff, classify and log defects (`P1-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P2: pin rmcp protocol and schema support closure

- [x] P2.1 Add pins for `rmcp` 3.17.0, `rmcp_macros` 3.17.0, and the direct/proc-macro/schema
  support crates needed by the minimal server feature set: `pastey`, `schemars`,
  `schemars_derive`, `dyn_clone`, `ref_cast`, `ref_cast_impl`, `serde_derive_internals`,
  `serde_path_to_error` (only if activated), `thiserror`/its companion crate if separate, and
  `unicode_general_category`; add any other crate proven necessary by the generated `rmcp`
  dependency graph. Do not add client/auth/reqwest/chrono/skill-digest optional crates.
- [x] P2.2 Render the `rmcp` BUILD target with the minimal explicit `crate_features` set:
  `macros`, `server`, `server-side-http`, `tower`, `transport-async-rw`,
  `transport-streamable-http-server`, `transport-streamable-http-server-session`,
  `transport-worker`, and `schemars` (plus any mandatory feature for the server binary). Keep
  feature lists and `--check-cfg` aligned with Cargo metadata; do not enable client features or
  `reqwest` unless an actual server requirement proves them necessary. Follow the existing
  `rmcp` pin extension pattern; never run build scripts.
- [x] P2.3 Wire the new pins into `MODULE.bazel`, update `third_party/README.md`, and verify
  pins/builds:
  `bazel build @rmcp_macros//:rmcp_macros @schemars//:schemars @thiserror//:thiserror --jobs=1`
  (adjust target list to the pinned crates actually added) and
  `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P2.4 Review the diff, classify and log defects (`P2-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P3: complete rmcp runtime closure and verify pinned builds

- [x] P3.1 Add the remaining crates required by the minimal `rmcp` server/transport feature set:
  `async_trait`, `futures`, `jiff` and `jiff_core` as needed, `rand` and `rand_core`, `sse_stream`,
  `tokio_stream`, `uuid`, and any closure member discovered by the generated dependency graph.
  Add or update only the existing pin features needed by `rmcp` (for example `tokio` `macros`,
  `tokio_util` `codec`, `serde` `rc`, and `indexmap` serde support) while preserving existing
  consumers' behavior. No crate build scripts or host tools are allowed.
- [x] P3.2 Complete the `rmcp` rendered `BUILD.bazel` dependency list and feature flags from
  P2/P3, wire all remaining module extensions into `MODULE.bazel`, and update
  `third_party/README.md`. If a crate requires a committed patch or overlay, declare it in
  `third_party/BUILD.bazel` and add verifier inputs.
- [x] P3.3 Verify the complete pinned stack builds:
  `bazel build @rmcp//:rmcp @mdns_sd//:mdns_sd --jobs=1`,
  `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1` after the affected targets build.
- [x] P3.4 Review the diff, classify and log defects (`P3-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P4: scheduler origin metadata and notification provenance

- [x] P4.1 Add an optional serializable origin type to `core/scheduler` (for example
  `ScheduledJobOrigin { session_id: String }`) on the persisted job/creation request models,
  with backward-compatible serde defaults so existing `scheduler.json` files load unchanged.
  Validate session IDs as bounded non-empty strings and reject oversized/control-character
  values without echoing rejected values. Keep origin serialization optional and omitted for
  harness jobs.
- [x] P4.2 Include the optional origin session ID in terminal scheduler notification metadata
  (or the notification record if that is the cleaner existing seam), using bounded/redacted
  handling. Do not add origin to the public `hue_list_scheduled` tool result or compact/detail
  output; ensure detail serialization explicitly omits it. Preserve scheduler retention and
  notification ordering/caps.
- [x] P4.3 Add hermetic tests for old-store loading without origin, new-job round-trip, origin
  rejection bounds, notification metadata presence/absence, harness job compatibility, and
  unchanged `core/tools` scheduled-tool output. Add a small test seam/helper on the scheduler
  create request if the MCP backend decorator needs it; do not change tool schemas.
- [x] P4.4 Verify:
  `bazel build //core/scheduler/... //core/harness/... //core/tools/... --jobs=1`,
  `bazel test //core/scheduler/... //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test --jobs=1 --nocache_test_results --test_output=errors`
  (adjust to the actual Bazel target names).
- [x] P4.5 Review the diff, classify and log defects (`P4-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P5: core/mcp crate and MCP server runtime

- [x] P5.1 Create `core/mcp/` with package/crate `hue_mcp` and binary `hue-lights-mcp`
  (`//core/mcp:...` targets), depending on `hue_harness_core`/the shared harness core library,
  `hue_tools`, `hue_scheduler`, `hue_libhue`, `rmcp`, and the other required pinned crates. Do
  not depend on `libharness` or link the harness binary. Add `core/mcp/README.md` describing the
  standalone server and state layout.
- [x] P5.2 Implement the minimal CLI and environment surface: `--bridge <host[:port]>`,
  `--port <u16>` default `0`, `--state-dir`, `--help`, `--version`; required
  `HUE_BRIDGE_CERT_SHA256` and `HUE_APPLICATION_KEY`; optional `HUE_BRIDGE_HOST` and XDG state/
  data roots. Resolve bridge address in the order `--bridge`, `HUE_BRIDGE_HOST`, then SSDP.
  Reuse the shared harness core startup path for owner lock, state log, bridge seed, SSE
  listener, scheduler worker, and loopback HTTP bind; fail fast nonzero on any startup error and
  do not advertise mDNS yet.
- [x] P5.3 Implement the `rmcp` Streamable HTTP MCP server at `/mcp` using the minimal pinned
  feature set and protocol 2026-07-28. Advertise the tools capability and delegate `tools/list`
  to the existing `core/tools` definitions without changing names, descriptions, or schemas.
  Delegate `tools/call` through the shared `execute_tool` path, returning one `text` content item
  with the harness JSON envelope, MCP `isError` from `ToolOutcome::is_error()`, and application
  key redaction; do not emit `structuredContent`.
- [x] P5.4 Capture `_meta["ai.opencode/sessionID"]` from each tool call's request context. Wrap
  or decorate the shared backend so scheduled-job creation stamps this optional origin session
  ID on the scheduler request while leaving all other tools and tool schemas unchanged. Ignore
  malformed/absent session IDs and never expose raw session metadata in tool results or logs.
  Handle graceful shutdown and bounded request/task cleanup.
- [x] P5.5 Add hermetic tests using a raw loopback JSON-RPC/MCP client and mock bridge fixtures:
  CLI/env validation, startup success and fail-fast nonzero exits, loopback ephemeral bind, tool
  list equality with `core/tools`, `tools/call` outcome envelopes/`isError`/redaction, absent
  session ID behavior, and session origin stamping on schedule creation. Keep tests
  comment-free, owned `999:992`/`0660`.
- [x] P5.6 Verify:
  `bazel build //core/mcp/... --jobs=1` and the new `core/mcp` test targets with
  `--jobs=1 --nocache_test_results --test_output=errors`.
- [x] P5.7 Review the diff, classify and log defects (`P5-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P6: mDNS service advertisement

- [x] P6.1 Add a small advertiser abstraction in `core/mcp` backed by pinned `mdns_sd`. After all
  P5 startup steps succeed and the HTTP listener has its final ephemeral port, register service
  type `_hue-lights-mcp._tcp.local.`, instance `Hue Lights MCP`, the bound loopback port, and
  TXT records `path=/mcp` and `v=1`. Do not include the bridge address, application key, or
  certificate digest in mDNS metadata. Fail startup if registration fails; unregister on
  graceful shutdown and drop.
- [x] P6.2 Add hermetic tests with a fake advertiser proving registration happens only after
  bridge seed, SSE listener, scheduler worker, and HTTP bind success, uses the exact service
  identity/port/TXT, and unregisters on shutdown. Add an opt-in or bounded loopback mDNS
  integration test if the crate can be exercised without making the default gate flaky; do not
  put a live network/OpenCode dependency in the default gate.
- [x] P6.3 Verify:
  `bazel build //core/mcp/... --jobs=1` and the `core/mcp` mDNS/runtime tests with
  `--jobs=1 --nocache_test_results --test_output=errors`.
- [x] P6.4 Review the diff, classify and log defects (`P6-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P7: MCP Events protocol surface and stream contract

- [x] P7.1 Advertise MCP Events through the server capability extension
  `io.modelcontextprotocol/events` on protocol 2026-07-28 (verify the exact `rmcp` capability/
  extension representation and `server/discover` output against OpenCode 2.6.7). Implement the
  custom request methods `events/list` and `events/stream` through `rmcp`'s custom-request
  handler, with cancellation and stream lifecycle cleanup scoped to the request/session.
- [x] P7.2 Define event type `hue.scheduled_job.finished` with a readable description, delivery
  `["push"]`, input schema requiring a string `session_id` (bounded, strict object), and payload
  schema matching the agreed payload: harness notification frame fields (`id`, `source`,
  `kind`, `text`, `metadata`) plus top-level `session_id` and `description`. Implement
  `events/list` pagination shape compatible with OpenCode's client and stable schema.
- [x] P7.3 Implement `events/stream` filtering by event name and argument match, initial
  `notifications/events/active` with cursor/heartbeat metadata, bounded period
  `notifications/events/<name>` event delivery carrying `eventId`, `timestamp`, `cursor`, and
  `data`, and termination/error shapes compatible with OpenCode's fixture/test client. Support
  `cursor`/`maxAgeMs` replay requests and cancellation by client notification; drop subscribers
  on disconnect without affecting other streams.
- [x] P7.4 Add hermetic tests using a raw JSON-RPC client covering capability advertisement,
  `events/list` schema, unknown/malformed event rejection, filter mismatch, stream
  active/event/cursor/heartbeat/terminated messages, cancellation, multiple subscribers, and
  bounded cleanup. Include a fixture test mirroring OpenCode 2.6.7's expected messages.
- [x] P7.5 Verify:
  `bazel build //core/mcp/... --jobs=1` and the new event protocol tests with
  `--jobs=1 --nocache_test_results --test_output=errors`.
- [x] P7.6 Review the diff, classify and log defects (`P7-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P8: scheduler notifier, event replay, and origin routing

- [x] P8.1 Add a background notifier task in `core/mcp` that wakes from the scheduler store's
  wake/notification hint (with a bounded poll fallback if needed), reads pending notifications,
  builds the harness-compatible notification frame using existing redaction/size bounds
  (`source: hue-scheduler`, `kind: scheduled_job_terminal`, text, metadata, description, and
  optional session_id), and routes it to active `hue.scheduled_job.finished` streams whose
  `session_id` filter matches. Keep buffers, subscriber queues, and metadata bounded.
- [x] P8.2 Acknowledge scheduler notifications with correct ordering: deliver/enqueue matching
  events before marking delivered; acknowledge jobs without an origin session without emitting
  an event; never publish an event for malformed origin data. Ensure notifier shutdown is clean
  and does not race scheduler worker/store updates.
- [x] P8.3 Use the scheduler notification store as the replay source: event ID and cursor are
  the notification ID; replay pending plus retained delivered notifications in stable order;
  when a requested cursor has been pruned, emit `active` with `truncated: true`; duplicate
  delivery is safe because OpenCode dedupes by `eventId`. Enforce existing scheduler retention
  bounds with no new state file.
- [x] P8.4 Add hermetic tests with a temporary scheduler store and raw MCP event streams:
  matching origin routes only to matching session streams, no-origin jobs are acknowledged
  without events, notification text/secret redaction, event frame shape/size bounds, replay
  from cursor, pruned cursor truncation, duplicate event IDs, notifier wake/shutdown, and
  scheduler store stability across concurrent reads.
- [x] P8.5 Verify:
  `bazel build //core/mcp/... --jobs=1` and the notifier/event tests with
  `--jobs=1 --nocache_test_results --test_output=errors`.
- [x] P8.6 Review the diff, classify and log defects (`P8-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P9: OpenCode plugin mDNS resolver and server registration

- [x] P9.1 Create `core/opencode-plugin/hue-lights-mcp/` with the plugin entrypoint and
  focused modules for the DNS-SD resolver, discovery lifecycle, and MCP registration, bundled
  similarly to the existing release plugin. Do not add an npm dependency or helper binary. The
  resolver uses `node:dgram` with bounded timeout/retry, queries PTR/SRV/TXT/A records for
  `_hue-lights-mcp._tcp.local.`, validates instance `Hue Lights MCP` and TXT `path=/mcp`/`v=1`,
  and builds `http://127.0.0.1:<SRV-port>/mcp` (ignoring the resolved interface address).
- [x] P9.2 Implement the plugin lifecycle: register a synchronous `ctx.mcp.transform` that
  supplies the `remote` server named `hue-lights` using the current discovered URL (unset means
  no server), start a non-blocking scope-owned discovery loop that retries until found, then
  re-resolves periodically (~30 s); update the transform and call `ctx.mcp.reload()` only when
  the URL changes. Ensure timers/loops are cleaned up on plugin reload and cancellation.
- [x] P9.3 Add Bun unit tests with mocked `node:dgram` sockets and mocked plugin context for PTR/
  SRV/TXT parsing, timeout/bounded query behavior, retry-until-found, periodic re-resolution,
  URL-change reload, unchanged URL no reload, malformed/missing TXT rejection, and cleanup on
  plugin scope disposal. Add bundling/build tests matching the release plugin pattern.
- [x] P9.4 Verify the plugin build/tests with `bazel build //core/opencode-plugin/hue-lights-mcp/... --jobs=1`
  and `bazel test //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors`
  (adjust to actual target names).
- [x] P9.5 Review the diff, classify and log defects (`P9-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P10: per-session automation instruction and cleanup

- [x] P10.1 Confirm the exact OpenCode 2.6.7 model-facing automation creation tool name/request
  shape and plugin API (`ctx.session.hook("context")`, `ctx.experimental.automation.list/delete`,
  event subscription for `session.deleted`). Implement the context hook so that when a session
  has no existing matching automation, it appends a system part with a concise instruction that
  contains the exact session ID and asks the model to create an event automation for that
  session: trigger `{ type: "event", server: "hue-lights", event:
  "hue.scheduled_job.finished", args: { session_id: <sessionID> } }`, action prompt using the
  owning session default target, with the agreed safe prompt text. Do not inject a duplicate
  instruction once a matching automation exists; avoid exposing unrelated session data.
- [x] P10.2 Use the naming convention `hue-lights scheduled jobs <sessionID>` for plugin-created
  automations. Handle model permission denial, malformed listings, duplicate automations, and
  automation-service errors without crashing the plugin. On `session.deleted`, list and remove
  only matching Hue-named automations for that session/directory; never remove unrelated
  automations. Ensure all event subscriptions and timers are scope-owned and cleaned up.
- [x] P10.3 Add Bun tests with mocked plugin context/session/automation service covering first
  context injection with exact session ID, no injection when a matching automation exists,
  prompt/trigger request shape, repeated requests/idempotence, tool/permission failure handling,
  naming, deletion cleanup scope, and reload/disposal cleanup. Keep the live automation check
  documented as an opt-in manual verification (no default OpenCode runtime dependency).
- [x] P10.4 Verify the plugin build/tests with
  `bazel build //core/opencode-plugin/hue-lights-mcp/... --jobs=1` and
  `bazel test //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P10.5 Review the diff, classify and log defects (`P10-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P11: container image and release binary

- [x] P11.1 Add `rules_oci` 2.3.5 as a `bazel_dep` in `MODULE.bazel` and wire it according to
  the repository's existing pinned/module rules. Add a release-config-compatible
  `hue-lights-mcp` binary target and an `oci_image` scratch image containing
  `/bin/hue-lights-mcp` mode `0755`; export/load as `hue-lights-mcp-container.tar` tagged
  `hue-lights-mcp:latest`. Mirror the harness `oci_image` + `oci_load` pattern and keep all
  actions hermetic (no host tools).
- [x] P11.2 Verify the release binary and container targets:
  `bazel build //core/mcp/... --jobs=1`,
  `bazel build --config=release --jobs=1 //core/mcp:hue-lights-mcp-container.tar`
  (adjust to actual target names; use `--config=release`/linux aarch64 musl rules already used
  by the repository). Inspect the tart/archive metadata from the Bazel action output without
  running host tooling in a Bazel action. Add tests/assertions for image tag, path, and mode if
  the repository has an existing OCI verification pattern.
- [x] P11.3 Review the diff, classify and log defects (`P11-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P12: deploy tool, systemd unit, credential flow, deployment archive, and publish

- [x] P12.1 Add the Rust `deploy/` tool modeled on the reminders/harness deploy pattern. It
  must:
  - stage the bundled plugin at `/var/lib/opencode/plugins/hue-lights-mcp/index.js` (OpenCode
    hot-reloads it; print no OpenCode restart note);
  - install the systemd unit for `hue-lights-mcp.service`, using
    `LoadCredentialEncrypted` and `ctr run --rm --net-host --env-file
    ${CREDENTIALS_DIRECTORY}/hue-lights-mcp-env`, with the container launched as
    `hue-lights-mcp:latest` and host mounts `/var/lib/hue-lights-mcp/state` → `/state` and
    `/var/lib/hue-lights-mcp/data` → `/data`; create state/data directories with the required
    ownership/modes;
  - import/tag `hue-lights-mcp-container.tar` as `hue-lights-mcp:latest` using the existing
    ctr/import pattern;
  - provision `/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred` with
    `systemd-creds encrypt --with-key=host --name=hue-lights-mcp-env`: rewrite only when both
    `HUE_APPLICATION_KEY` and `HUE_BRIDGE_CERT_SHA256` are supplied, preserve an existing valid
    credential when absent, and fail closed with remediation when absent and none exists;
  - never invoke `systemctl`; print concise `systemctl` guidance only for
    `hue-lights-mcp.service` (no OpenCode restart guidance).
- [x] P12.2 Add the systemd unit source and deployment archive target producing
  `hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz` containing exactly `deploy`,
  `hue-lights-mcp-container.tar`, `plugins/hue-lights-mcp/index.js` bundled from
  `//core/opencode-plugin/hue-lights-mcp:index`,
  `systemd/hue-lights-mcp.service`, and `BUILD-INFO.txt`, with no `README.md` archive member.
  Include it in shared `//:publish` so a
  published run produces `hue-lights-mcp-linux-aarch64-musl-deployment-vX.Y.Z.tar.gz` in
  `~/Downloads` without changing the publish tool. Follow the repository's archive/BUILD-INFO
  conventions and use Bazel-native archive rules only.
- [x] P12.3 Add hermetic Rust deploy tests with temporary roots/fake command runners covering
  plugin/unit staging, image import/tag invocation, credential rewrite/preserve/fail-closed
  cases, directory ownership/modes, archive membership, no `systemctl` invocation, and exact
  printed guidance. Add build tests for the archive and publish target wiring.
- [x] P12.4 Verify:
  `bazel build //deploy/... //core/mcp/... --jobs=1`,
  `bazel test //deploy/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel build --config=release --jobs=1 //:hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz`
  (adjust target names to the final root BUILD rules).
- [x] P12.5 Review the diff, classify and log defects (`P12-NN` or `No defects found.`), update
  the plan copies, and commit locally.

### Phase P13: end-to-end coverage, documentation, full verification, and plan close

- [x] P13.1 Add or consolidate end-to-end hermetic coverage connecting the MCP server, raw
  MCP client, scheduler store/notifier, event stream, and plugin mock contract: tool surface
  equality, session origin stamping, `hue.scheduled_job.finished` delivery/replay/truncation,
  no-origin acknowledgement, no secret leaks, mDNS identity, and plugin discovery/automation
  instruction behavior. Ensure all fixtures are committed and loopback-only.
- [x] P13.2 Synchronize documentation: `core/mcp/README.md`, `core/harness/README.md` (shared
  startup/state references), `core/scheduler/README.md` (optional origin), `core/tools/README.md`
  (unchanged tool surface and scheduler behavior), `third_party/README.md`, deploy
  README/operator instructions, and the plan copies. Confirm service identity, config/env,
  state paths, event schema, automation lifecycle, deployment archive contents, credential
  behavior, and known limitations match implementation. Document the opt-in live OpenCode check
  and its prerequisites.
- [x] P13.3 Run the full verification gate serially:
  `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status`,
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`. Fix all failures before closing.
- [x] P13.4 Review the complete diff against the loaded philosophy skills and repository rules,
  including comment-free sources, ownership/modes `999:992`/`0770`/`0660`, bounded buffers,
  secret handling, no host tools in Bazel actions, plan-copy synchronization, and contract
  compatibility. Classify and log final defects (`P13-NN` or `No defects found.`) in both logs.
- [x] P13.5 Mark all phase boxes complete, set `status: complete` and `phase: 13` in both plan
  copies, update the repository defect log if needed, and commit locally.

## Notes

- 2026-12-31: Phase P13 complete (P13.1-P13.5). Added the consolidated hermetic `//core/mcp:e2e_test` covering raw MCP client tool-surface equality against `core/tools`, fixed mDNS identity/TXT/port and shutdown unregistration, no application-key or certificate-fingerprint leakage in tool output, state log, or advertisement, session origin stamping on `hue_set_at`, persisted scheduler job origin, real delay-job firing through the loopback TLS bridge mock, `hue.scheduled_job.finished` delivery to the matching session stream, no-origin acknowledgement without an event, replay from retained notifications, and pruned-cursor `active` truncation. The mock bridge returns a current HTTP Date header so bridge-time job creation aligns with the scheduler clock. Added the plugin `contract.test.ts` against the committed server event fixture for capability/event name, trigger args, payload fields, protocol, and discovery identity. Synchronized `core/mcp/README.md`, `core/harness/README.md`, `core/scheduler/README.md`, `core/tools/README.md`, `third_party/README.md`, `deploy/README.md`, and the plugin README with state paths, shared reuse, origin/event routing, unchanged tool surface, container/deployment inputs, unchanged deployment archive contents, release publish naming, operator prerequisites, opt-in live OpenCode check prerequisites, and known limitations, without adding dependency, crate, or tool version numbers. Verification: `bazel build //... --jobs=1` passed (362 targets); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 178/178; `bazel run //tools:verify --jobs=1` passed 178/178. Review found no defects; no open Critical or High defect; plan closed with status complete and phase 13.
- 2026-12-31: Phase P12 rework. Removed the `README.md` archive member from `//:hue_lights_mcp_linux_aarch64_musl_deployment` and its membership tests so the deployment archive contains exactly `deploy` (mode `0755`), `hue-lights-mcp-container.tar` (mode `0644`), `plugins/hue-lights-mcp/index.js` (mode `0644`), `systemd/hue-lights-mcp.service` (mode `0644`), and `BUILD-INFO.txt` (mode `0644`); `deploy/README.md` remains repository documentation only. Added exact file-membership assertions that reject unexpected archive members and a `README.md` regression check. Verification: `bazel build --remote_download_outputs=all --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment` passed; `tar -tzvf` listed the five files plus `plugins/`, `plugins/hue-lights-mcp/`, and `systemd/` directories; `bazel test --remote_download_outputs=all --jobs=1 --nocache_test_results --test_output=errors //tools/release:deployment_archive_test //tools/release:archive_test //deploy:deploy_test` passed 3/3. Defect `P12-02` logged as fixed.
- 2026-12-31: Phase P12 complete (P12.1-P12.5). Added the Rust `deploy/` binary and library for the Hue Lights MCP deployment archive: it validates the archive, stages the bundled plugin from `plugins/hue-lights-mcp/index.js` to `/var/lib/opencode/plugins/hue-lights-mcp/index.js` with mode `0644`, installs `systemd/hue-lights-mcp.service` to `/etc/systemd/system/hue-lights-mcp.service` with mode `0644`, creates `/var/lib/hue-lights-mcp/state` and `/var/lib/hue-lights-mcp/data` with mode `0700` and root ownership when root, imports `hue-lights-mcp-container.tar` with `ctr images import`, ensures and verifies the `hue-lights-mcp:latest` reference using the local/fallback tag sequence, and installs the encrypted credential at `/etc/hue-lights-mcp/credentials/hue-lights-mcp.env.cred`. Credential handling writes a private temporary env file containing `HUE_APPLICATION_KEY` and `HUE_BRIDGE_CERT_SHA256`, runs `systemd-creds encrypt --with-key=host --name=hue-lights-mcp-env`, redacts secret values from errors, installs the encrypted file atomically with mode `0600` and root ownership when root, preserves an existing valid regular non-empty credential when both variables are absent, and fails closed before staging or image import for missing, partial, empty, directory, or symlinked credentials. The deploy tool never invokes `systemctl`; on success it prints exact guidance for `hue-lights-mcp.service` only and prints no OpenCode restart instruction. Added the comment-free `systemd/hue-lights-mcp.service` unit using `LoadCredentialEncrypted`, `ctr run --rm --net-host --env-file ${CREDENTIALS_DIRECTORY}/hue-lights-mcp-env`, the image `hue-lights-mcp:latest`, and host mounts `/var/lib/hue-lights-mcp/state` -> `/state` and `/var/lib/hue-lights-mcp/data` -> `/data`. Added the root `pkg_tar` deployment archive `//:hue_lights_mcp_linux_aarch64_musl_deployment` (and the `.tar.gz` alias) containing `deploy` mode `0755`, `README.md`, `plugins/hue-lights-mcp/index.js` built from `//core/opencode-plugin/hue-lights-mcp:index`, `systemd/hue-lights-mcp.service`, `hue-lights-mcp-container.tar`, and stamped `BUILD-INFO.txt`, and added it to shared `//:publish` without changing the publish tool. Added hermetic Rust tests with temporary roots and fake command runners for CLI parsing, staging paths/modes/ownership, import and tag fallback, credential write/preserve/fail-closed/redaction/cleanup, exact printed guidance, no `systemctl` invocation, and no OpenCode restart guidance; added Go tests for archive membership/modes/ELF/plugin bundle/unit metadata and `//:publish` target/release wiring; documented deployment and credential behavior in `deploy/README.md`. Verification: `bazel build //deploy/... //core/mcp/... --jobs=1` passed (17 targets); `bazel test //deploy/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //deploy/... //tools/release/... --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; `bazel build --config=release --workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment //:publish //:hue-lights-mcp-linux-aarch64-musl-deployment.tar.gz` passed; the literal `bazel build --config=release --jobs=1 //:hue_lights_mcp_linux_aarch64_musl_deployment //:publish` is environment-blocked by the stamped workspace-status gate on a dirty feature branch and logged as `P12-01` blocked; `bazel run //tools:verify --jobs=1` passed 177/177. Review found no implementation defects and no open Critical or High defect; committed locally; Phase P13 may proceed.
- 2026-12-31: Phase P11 complete (P11.1-P11.3). Added the `rules_oci` module dependency and lockfile entries; wired the `core/mcp` scratch container image with a `pkg_tar` rootfs containing `/bin/hue-lights-mcp` mode `0755`, empty `/state` and `/data` directories, `XDG_STATE_HOME=/state` and `XDG_DATA_HOME=/data` environment defaults, Linux/arm64 image metadata, entrypoint `/bin/hue-lights-mcp`, and the `oci_load` Docker-archive tarball tagged `hue-lights-mcp:latest` exported as `//core/mcp:hue-lights-mcp-container.tar`. Added a hermetic Go image test that decodes the archive and verifies the repo tag, architecture, OS, entrypoint, environment, single-layer file set, `/bin/hue-lights-mcp` mode `0755`, AArch64 ELF machine, and static linkage with no interpreter or imported libraries; documented the image and verification in `core/mcp/README.md`. Verification: `bazel build //core/mcp/... --jobs=1` passed (14 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; `bazel build --config=release --workspace_status_command=./bazel-bin/third_party/workspace-tools/workspace_status --jobs=1 //core/mcp:hue-lights-mcp-container.tar` passed and produced `bazel-bin/core/mcp/hue_lights_mcp_tarball/tarball.tar`; the literal `bazel build --config=release --jobs=1 //core/mcp:hue-lights-mcp-container.tar` is environment-blocked by the stamped workspace-status gate on a dirty feature branch (expects clean tagged `main` synced to both remotes), logged as `P11-01` blocked; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no implementation defects and no open Critical or High defect; committed locally; Phase P12 may proceed.
- 2026-12-31: Phase P10 complete (P10.1-P10.5). Implemented the per-session automation wakeup in the `hue-lights-mcp` OpenCode plugin: `automation.ts` defines the settled session instruction, `automation_create` request name `hue-lights scheduled jobs <sessionID>`, event trigger `{ server: "hue-lights", event: "hue.scheduled_job.finished", args: { session_id } }`, prompt action with the agreed prompt text and default owning-session target, matching rules, and `session.deleted` cleanup; `index.ts` registers a `ctx.session.hook("context")` that lists session automations and appends the instruction system part only while no matching Hue watch exists, subscribes to `session.deleted` to delete only Hue-named watches for the deleted session's directory with per-entry error isolation, tolerates listing, permission, delete, and service failures without crashing, and owns the hook registration, event subscription, timer, and transform cleanup in the setup scope. Added Bun tests with mocked plugin context, session, automation service, and event stream covering first injection with the exact session ID, request shape, no injection when a matching watch exists, repeated-request behavior, malformed and failed listing handling, matching helpers, deletion scope and directory preference, delete/list failure continuation, and disposal cleanup; documented the opt-in live OpenCode check and updated the bundle assertions and README. Verification: `bazel build //core/opencode-plugin/hue-lights-mcp/... --jobs=1` passed (13 targets); `bazel test //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally; Phase P11 may proceed.
- 2026-12-31: Phase P9 review rework. Moved the deployable `hue-lights-mcp` OpenCode plugin source from `tools/dot-opencode/plugins/hue-lights-mcp/` to the product location `core/opencode-plugin/hue-lights-mcp/`, removed its `tools/dot-opencode` stage entry and README bullet so this repository's sessions no longer stage it, and kept the bundle/test targets at `//core/opencode-plugin/hue-lights-mcp/...`. Phase P12 deployment still bundles `plugins/hue-lights-mcp/index.js` from `//core/opencode-plugin/hue-lights-mcp:index`. Verification: `bazel build //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1` passed (13 targets); `bazel test //core/opencode-plugin/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2.
- 2026-12-31: Phase P9 complete (P9.1-P9.5). Added the project-local `hue-lights-mcp` OpenCode plugin under `tools/dot-opencode/plugins/hue-lights-mcp/` with a `node:dgram` DNS-SD resolver, a scope-owned discovery lifecycle, and the `ctx.mcp.transform` registration that supplies the remote `hue-lights` server (protocol 2026-07-28) using the current discovered URL and removes it when no service is found. The resolver encodes DNS queries and parses PTR/SRV/TXT/A responses with compression, loop and size bounds, bounded timeout/retry, exact instance `Hue Lights MCP` validation, exact TXT `path=/mcp` and `v=1` validation, and loopback `http://127.0.0.1:<SRV-port>/mcp` construction ignoring the resolved interface address; discovery retries until found, refreshes about every 30 seconds, reports only URL changes, aborts in-flight queries, and stops timers on cleanup. Added Bun tests with mocked UDP sockets, scheduler, and plugin context for record parsing, malformed/missing TXT rejection, wrong-instance rejection, bounded timeout/retry, abort, retry-until-found, periodic re-resolution, URL-change reload, unchanged URL no reload, and scope disposal; added the release-plugin-style bundle and Go test targets plus stage entry and README updates. Verification: `bazel build //tools/dot-opencode/plugins/hue-lights-mcp/... --jobs=1` passed (4 targets); `bazel test //tools/dot-opencode/plugins/hue-lights-mcp/... //tools/dot-opencode/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally; Phase P10 may proceed.
- 2026-12-31: Phase P8 complete (P8.1-P8.6). Added the `core/mcp` scheduler notifier background thread that waits on the scheduler store wake generation with a bounded poll fallback, processes pending notifications oldest-first, acknowledges no-origin and malformed-origin notifications without events, builds harness-compatible bounded redacted `hue-scheduler`/`scheduled_job_terminal` frames for valid origins, publishes events only to active matching `session_id` streams before acknowledging, and stops cleanly before harness shutdown. Moved the harness notification frame builder into `hue_harness_core` as a shared `notification_frame` module with configurable `NotificationFrameLimits` so harness defaults stay unchanged and event frames fit event text/metadata/data bounds. Used the scheduler notification store as the replay source with notification IDs as event IDs and cursors, stable ordering, retained pending plus delivered replay, `active` `truncated: true` for pruned cursors, bounded replay queues, and no new state file; replay acknowledges pending notifications only after enqueueing and leaves the stream live after gap truncation. Added hermetic notifier tests with a temporary scheduler store and raw MCP event stream tests covering origin routing, no-origin/malformed acknowledgement, redaction, frame size bounds, cursor/pruned replay, duplicate event IDs, notifier wake/shutdown, concurrent store reads, and gap-truncated live delivery; documented the notifier, replay contract, and cursor semantics in `core/mcp/README.md`. Verification: `bazel build //core/mcp/... --jobs=1` passed (8 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //core/mcp:events_test //core/mcp:notifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; `bazel test //core/harness:notifications_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review fixed two Medium defects (`P8-01` gap truncation terminating live event delivery and `P8-02` harness frame defaults exceeding event bounds); no open Critical or High defect; committed locally; Phase P9 may proceed.
- 2026-12-31: Phase P7 complete (P7.1-P7.6). Advertised the MCP Events extension `io.modelcontextprotocol/events` in the server capabilities extension map and implemented `events/list` and `events/stream` through `rmcp` custom requests. Defined `hue.scheduled_job.finished` with push delivery, strict bounded `session_id` input schema, top-level `session_id`/`description` plus harness frame fields in the payload schema, and OpenCode-compatible active/event/heartbeat/terminated notifications keyed by the stream subscription id. Added an event hub with session filtering, multiple subscribers, bounded per-stream queues, subscriber cap, termination on overflow or hub shutdown, cancellation notification interception scoped to the JSON-RPC request key, and cleanup on client disconnect. Validated cursor/maxAgeMs requests without fake replay, documented the event contract in `core/mcp/README.md`, and added hermetic raw JSON-RPC `events_test` coverage plus an OpenCode-compatible fixture. Verification: `bazel build //core/mcp/... --jobs=1` passed (7 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 4/4; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review fixed two Medium defects (`P7-01` payload shape mismatch and `P7-02` numeric/string request-id cancellation key collision); no open Critical or High defect; committed locally; Phase P8 may proceed.
- 2026-12-31: Phase P6 complete (P6.1-P6.4). Added the `hue_mcp` advertiser abstraction backed by the pinned `mdns_sd` crate with a fixed service record (`_hue-lights-mcp._tcp.local.`, instance `Hue Lights MCP`, TXT `path=/mcp` and `v=1`) carrying only the bound loopback port. The server now advertises only after owner lock, bridge seed, SSE listener, scheduler worker, and loopback HTTP bind all succeed, fails startup and cleans up resources when registration fails, unregisters on graceful shutdown and drop with bounded daemon unregister/shutdown waits, and never includes the bridge address, application key, or certificate fingerprint in advertisement metadata. Added a hermetic fake-advertiser test suite covering startup ordering, exact identity/port/TXT, shutdown and drop unregistration, registration-failure cleanup, and skipped registration on HTTP bind, bridge seed, scheduler lock, and scheduler recovery failures; added `advertisement_test` with exact-record assertions and an opt-in live mDNS integration test gated by `HUE_MCP_LIVE_MDNS=1`; documented discovery in `core/mcp/README.md`. Verification: `bazel build //core/mcp/... --jobs=1` passed (6 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; `bazel test //core/mcp:advertisement_test --jobs=1 --nocache_test_results --test_output=errors --test_env=HUE_MCP_LIVE_MDNS=1 --test_timeout=60` passed 1/1; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally; Phase P7 may proceed.
- 2026-12-31: Phase P5 complete (P5.1-P5.7). Added `core/mcp` crate `hue_mcp` and `hue-lights-mcp` binary with CLI/env parsing, loopback ephemeral HTTP bind, state/data path resolution, shared harness startup reuse, and fail-fast nonzero exits. Added the `rmcp` stateless Streamable HTTP MCP server at `/mcp` on protocol 2026-07-28 with tools capability, unchanged `hue_tools` tool definitions, `ToolExecutor` execution with harness JSON envelope, `isError` from `ToolOutcome::is_error()`, application-key redaction, no `structuredContent`, serialized tool execution, and bounded graceful shutdown. Captured `_meta["ai.opencode/sessionID"]` per tool call, added harness `ToolExecutor::execute_json_with_job_origin` with an origin-decorating `HueBackend` wrapper so `hue_set_at` stamps valid origins while malformed or absent values are ignored, and kept session IDs out of tool results and logs. Added a source-only `httpdate` pin for the `hyper` server feature and `rt-multi-thread` to the shared `tokio` pin; updated `third_party/README.md`. Added hermetic raw JSON-RPC/MCP and mock-bridge tests plus CLI/binary tests covering CLI/env validation, startup success and fail-fast nonzero exits, ephemeral loopback bind, tool-list equality, outcome envelopes/`isError`/redaction/no `structuredContent`, absent and malformed session IDs, origin stamping, and SIGTERM graceful shutdown. Verification: `bazel build //core/mcp/... --jobs=1` passed (5 targets); `bazel test //core/mcp/... --jobs=1 --nocache_test_results --test_output=errors` passed 2/2; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 130/130; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review fixed four Low defects (`P5-01` to `P5-04`); no open Critical or High defect; committed locally; Phase P6 may proceed.
- 2026-12-31: Phase P1 complete (P1.1-P1.4). Added source-only per-crate pins for `mdns_sd`, `fastrand`, `flume`, `if_addrs`, `socket_pktinfo`, and `spin` under `third_party/`; wired their extensions into `MODULE.bazel`; documented the mDNS pin closure in `third_party/README.md`. Verification: `bazel build @mdns_sd//:mdns_sd @fastrand//:fastrand @flume//:flume @if_addrs//:if_addrs @socket_pktinfo//:socket_pktinfo @spin//:spin --jobs=1` passed (6 targets); `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 96/96. Review found no defects; no open Critical or High defect; committed locally; Phase P2 may proceed.
- 2026-12-31: Phase P2 complete (P2.1-P2.4). Added source-only per-crate pins for `rmcp`, `rmcp_macros`, and the schema/proc-macro support closure (`pastey`, `schemars`, `schemars_derive`, `dyn_clone`, `ref_cast`, `ref_cast_impl`, `serde_derive_internals`, `thiserror`, `thiserror_impl`, `unicode_general_category`, `darling`, `darling_core`, `darling_macro`, `ident_case`, `strsim`); `serde_path_to_error` stays unpinned because the client feature is disabled. Updated the shared `base64` pin for the server-side-http feature and the shared `syn` pin features for the macro crates. Rendered the `rmcp` BUILD target with the minimal server feature set plus the implicit `base64` and `uuid` features and full feature check-cfg values. Wired all new extensions into `MODULE.bazel`, added verifier inputs for the committed patches and overlays, and documented the closure in `third_party/README.md`. Verification: `bazel build @rmcp_macros//:rmcp_macros @schemars//:schemars @thiserror//:thiserror @pastey//:pastey @schemars_derive//:schemars_derive @dyn_clone//:dyn_clone @ref_cast//:ref_cast @ref_cast_impl//:ref_cast_impl @serde_derive_internals//:serde_derive_internals @thiserror_impl//:thiserror_impl @unicode_general_category//:unicode_general_category @darling//:darling @darling_core//:darling_core @darling_macro//:darling_macro @ident_case//:ident_case @strsim//:strsim @base64//:base64 --jobs=1` passed (17 targets); `bazel query @rmcp//:rmcp` passed; `bazel build @reqwest//:reqwest @hyper_util//:hyper_util --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 113/113. Review fixed one Low verifier-input defect (`P2-01`); no open Critical or High defect; committed locally; Phase P3 may proceed.
- 2026-12-31: Phase P3 complete (P3.1-P3.4). Added source-only per-crate pins for `async_trait`, `chacha20`, `futures`, `futures_executor`, `futures_io`, `futures_macro`, `getrandom_04`, `jiff`, `jiff_core`, `rand`, `rand_core`, `sse_stream`, `tokio_macros`, `tokio_stream`, `tracing_attributes`, and `uuid`; updated shared pin features for `futures_channel`, `futures_task`, `futures_util`, `indexmap`, `serde`, `serde_core`, `syn`, `tokio`, `tracing`, and `rmcp` dependencies; wired their module extensions into `MODULE.bazel` and documented the runtime closure in `third_party/README.md` without version numbers. Verification: `bazel build @rmcp//:rmcp @mdns_sd//:mdns_sd --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test --jobs=1 --nocache_test_results --test_output=errors` passed 129/129; `bazel run //tools:verify --jobs=1` passed 167/167 after a serial rerun of two timing-sensitive harness tests (logged as P3-01, deferred). Review found no open Critical or High defect; committed locally; Phase P4 may proceed.
- 2026-12-31: Phase P4 complete (P4.1-P4.5). Added optional `ScheduledJobOrigin { session_id }` with `MAX_SESSION_ID_LEN` and non-echoing validation to the scheduler model, creation request, job options, and persisted jobs; old `scheduler.json` stores load unchanged and absent origins serialize omitted. Added `origin_session_id` to terminal notification metadata when present, bounded by metadata fitting and preserved in the minimal fallback; public compact and detail job views and `hue_list_scheduled` tool output omit origin. Added hermetic scheduler, tools, and harness tests for old-store loading, round-trip, rejection bounds, presence/absence in notification metadata, harness compatibility, and unchanged tool output. Verification: `bazel build //core/scheduler/... //core/harness/... //core/tools/... --jobs=1` passed (19 targets); `bazel test //core/scheduler/... //core/tools:read_tools_test //core/tools:mutation_tools_test //core/harness:backend_test //core/harness:store_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 2/2. Review found no defects; no open Critical or High defect; committed locally; Phase P5 may proceed.
