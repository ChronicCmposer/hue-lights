---
status: complete
phase: 13
updated: 2026-12-28
---

# Implementation Plan — Deferred scheduled writes and synthetic notifications

## Goal

Add a durable, user-level scheduler for Hue state writes so a model can compose a long
multi-piece transition without blocking a turn open. The finished work has these results:

- New model tools `hue_set_at`, `hue_list_scheduled`, and `hue_cancel_scheduled`. The model
  tool count goes from 28 to 31 (30 Hue tools plus the built-in `build_info` tool).
- `hue_set_at` accepts exactly one trigger: absolute `run_at`, relative `delay_ms`,
  `after_transition_of` for harness-tracked active transitions, or `after_job` with one
  predecessor job ID.
- The scheduler is a standalone `core/scheduler` package (`hue_scheduler`) containing the
  durable model, store, validation, control plane, and runtime-agnostic engine. Host
  boundaries are dependency-injected: bridge time/zone, target resolution and baseline
  capture, observed-state reads, scheduled write execution, clock/sleeper, and notification
  intake. `core/tools` owns tool schemas, parsing, and JSON formatting; `core/harness`
  implements the Hue host and worker lifecycle. Scheduler code does not depend on
  `core/tools` or `core/harness`.
- Scheduler execution is independent of the libharness session thread. The harness drives
  the scheduler engine on its own worker thread or bounded thread pool, and the scheduler
  engine remains runtime-agnostic so tests can drive it synchronously with fakes.
- `HueService` uses a bounded parallel worker pool, with a separate client/runtime per
  worker and a shared bounded command queue. Independent bridge calls from tools and the
  scheduler can overlap, while each composite write keeps its own sequential ordering.
- Jobs persist in `$XDG_DATA_HOME/hue-lights/scheduler.json` (fallback
  `~/.local/share/hue-lights/scheduler.json`) with a lock file, so pending work survives a
  harness restart. A job whose fire time passes while no harness is running becomes `missed`.
- The active harness process owns one background scheduler and drains a durable notification
  inbox. Notifications are OpenCode-style synthetic event messages with stable IDs and metadata,
  delivered one at a time, oldest first, at an idle boundary, never as a user instruction.
- `hue_set_at` reuses the `hue_set` target, state, and duration validation. Pending jobs are
  capped at 32, delays at 24 hours, and terminal history at the latest 100 jobs. `request_id`
  creates are idempotent across restarts.
- Fire-time drift aborts the job by default (`on_drift: "abort"`, optional `"proceed"`), with
  optional `drift_tolerance`; off lights are skipped unless `include_off: true`.
- A failed job retries up to 3 times within 30 seconds, then ends `failed`. Any `after_job`
  dependent is cancelled when its predecessor fails, is rejected, aborts on drift, or is
  cancelled. There is no `orphan_policy` override.
- Absolute times use the bridge's HTTP `Date` header as the UTC authority. Responses report UTC
  instants plus the bridge time-zone identifier; host wall-clock time is never used as the
  authority for a bridge transition.
- The libharness package gains a generic idle external-message hook with stable IDs,
  synthetic-message marking, and acknowledgement. A new libharness release is published and
  pinned into hue-lights, then hue-harness drains scheduler notifications through the hook.
  This release is pre-approved as part of this plan (grilling Q19).

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four
responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix
   failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules,
   including contract compatibility, error and secret handling, bounded state and buffers,
   comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`),
   and no host tools in Bazel actions.
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN` for phases 1-13.
   Record an entry for every defect and write `No defects found.` when none are found. Each
   entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status
   (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next
   step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable
   behavior get a regression test.

Defect logs, appended to and never rewritten:

- Repository log: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`
- Run-local mirror: `/root/dev/hue-lights/.ralph/20261228T043658Z-deferred-scheduled-writes/defects.md`
- For Phases P10 and P11, also append the harness-repo entries to
  `/root/dev/harness/docs/defects/2026-12-26-libharness.md`.

Git and repository rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- For Phases P10 and P11, commit locally in `/root/dev/harness` as required by that phase.
- Do not push, tag, publish, or deploy in hue-lights in any phase. The libharness release in
  Phase P11 is the sole pre-approved release action in this plan.
- Never force-push and never rewrite existing history or reuse a published tag.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or
  package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through
  environment variables and are not part of the default verify gate.
- Use `--jobs=1` for heavy Rust compilation or linking.
- Keep the run-local and repository plan copies synchronized:
  `.ralph/20261228T043658Z-deferred-scheduled-writes/implementation-plan.md` and
  `docs/plans/2026-12-28-deferred-scheduled-writes.md`.

## Context and Decisions

Settled by design grilling on 2026-12-28 (Q1-Q19), then confirmed by the user. Architecture
direction added by the user on 2026-12-28.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Durable background scheduler owned by the running hue-harness, with persisted jobs; overdue jobs become `missed`, not fired late | A 2.5 h ramp cannot hold a model turn open; restart must not silently distort the ramp | Q1 |
| Triggers: absolute `run_at`, relative `delay_ms`, `after_transition_of`, or single-predecessor `after_job` (exactly one) | Covers one-shot deferred writes and both linear-ramp anchors without a job graph | Q2-Q4 |
| `after_job` takes one predecessor ID and waits for predecessor success plus transition completion; fails closed | Keeps a ramp linear without a dependency DAG; stops a later piece firing onto a stale scene | Q3-Q4 |
| Fire-time drift check; baseline is creation-time state for time jobs and expected completion state for transition/predecessor anchors; default `abort`, optional `proceed`, optional `drift_tolerance`; skip off lights unless `include_off` | Preserves linearity and matches `hue_adjust` skip semantics | Q5 |
| `after_transition_of` requires a harness-recorded active transition with a known target for at least one listed light; reject otherwise | External transitions have no known completion state, so the drift guarantee would be hollow | Q16 |
| Failure: 3 attempts within 30 seconds, then `failed`; dependents cancel fail-closed; overdue or interrupted persisted jobs become `missed` | Bounded retry; no late ramp or orphaned chain after failure or restart | Q6, Q1 |
| Bridge HTTP `Date` is UTC authority; responses report UTC plus bridge time-zone identifier; transition timing from bridge `dynamics` | Avoids host clock skew and DST arithmetic | Q7 |
| Tools: `hue_set_at`, `hue_list_scheduled`, `hue_cancel_scheduled`; compact list rows with `detail: true` | Small discovery surface matching existing list-tool style | Q8 |
| Retention: latest 100 terminal jobs, all pending jobs capped at 32; delivered notification history bounded at 100 | Bounds the durable file and listing without time-based cleanup | Q9 |
| Cancel only pending jobs; recursive cascade along `after_job` chains; no `run_anyway` override | Safe fail-closed linear chains | Q10-Q11 |
| Creation bounds: max 32 pending, max 24 h future delay, reject past `run_at`, same validation as `hue_set`, idempotent `request_id` across restarts | Keeps pending work finite and retries safe | Q12 |
| Durable user-level store under `$XDG_DATA_HOME/hue-lights/` with lock files; shared by invocations; one scheduler owner; notifications drained by the active session | Durable application data belongs in the XDG data directory, not the state/log directory | Q15, Q18 |
| Drift is checked only at fire time | Works without event volume dependence; reverted-change blind spot accepted for v1 | Q18 |
| Notifications: durable inbox, stable IDs and metadata, drained one per idle turn, oldest first, synthetic event not user instruction | OpenCode v2.6.7 durable inbox model; lets the model report completion without a user ping | Q14, Q17 |
| Libharness idle-message hook, new libharness release, and hue-lights pin update are pre-approved as part of this plan | User delegated release approval to the agreed plan, with no separate approval date needed | Q19 |
| OpenCode v2.6.7 reference: durable records + session inbox with stable synthetic IDs and wake-up state; no general automation engine copied | Keep scope to Hue scheduled writes and idle delivery | Research 2026-12-28 |
| Scheduler is a standalone `core/scheduler` package (`hue_scheduler`) with injected host boundaries; tools adapt schema/JSON only and harness implements the Hue host and lifecycle | Keeps scheduler domain independent of presentation and transport, avoids a tools dependency inversion, and lets a harness worker or thread pool drive it off the main session thread | User direction 2026-12-28 |
| `HueService` becomes a bounded parallel worker pool with a client/runtime per worker and a shared bounded queue; independent callers overlap while one composite write stays ordered | Removes the single bridge-thread bottleneck for concurrent tool and scheduler calls while bounding concurrency and preserving per-operation ordering | User direction 2026-12-28 |

## Acceptance Tests

| Acceptance test | Phase |
|-----------------|-------|
| 1. Two-piece 2.5 h ramp can be composed: piece 1 accepted with 4.5M ms, piece 2 scheduled with `after_transition_of` for the four lights and returns immediately with a `job_id` and expected times | P4 schema/control plane, P7 anchor creation, P9 hosted e2e |
| 2. `after_job` waits for predecessor success plus transition completion; predecessor failure/cancel/drift cascades cancellation to dependents | P7-P8 |
| 3. A due time job fires once, records pre-state/write result, and persists `fired`; no turn is blocked while it waits | P4, P5-P6 |
| 4. Drift before fire aborts by default with per-light diff; `on_drift: "proceed"` writes; off lights are skipped unless `include_off`; tolerance accepts bounded differences | P5-P6 |
| 5. Bridge failure retries 3 times within 30 seconds, then marks `failed`; restart after a due time marks `missed`; interrupted dispatch does not duplicate a write | P5-P6 |
| 6. Pending cap, 24 h limit, past `run_at` rejection, `request_id` idempotency across restart, 100-terminal retention, and recursive cancel all hold | P3-P4, P7-P8 |
| 7. Terminal job writes one durable notification with a stable ID; idle session drains one synthetic message per model turn, oldest first, and acknowledges it after a successful turn | P5, P10-P12 |
| 8. libharness delivers an idle notification from both injected and process/TTY input paths without waiting for a user line; one-shot mode does not interrupt | P10 |
| 9. libharness release and hue-lights pin update verify with matching archive/header/binary hashes and the hue harness links the new hook | P11-P12 |
| 10. Hermetic deterministic two-piece ramp at compressed times verifies linear progression and drift abort instead of a second ramp | P5-P6, P8-P9, P12; optional opt-in live version is not in the default gate |
| 11. Scheduler model/store/control/engine live in `core/scheduler`; scheduler depends only on `libhue` and primitives; tools and harness invoke it through injected host contracts; no scheduler logic lives in tools | P1, P3-P4, P6 |
| 12. Bounded parallel bridge pool overlaps independent calls, preserves per-write ordering, enforces its queue bound, isolates job panics, and joins all workers on shutdown | P2, P6, P9 |

## Phases

### Phase P1: Extract scheduler library, DI contracts, and package boundaries

- [x] P1.1 Create the standalone `core/scheduler` Bazel package with
  `//core/scheduler:scheduler` (crate `hue_scheduler`) and `//core/scheduler:scheduler_test`.
  Move the existing scheduler model/store/validation code and tests from `core/harness` into
  the new package. Remove the scheduler module, BUILD entries, and re-exports from
  `core/harness`. Scheduler dependencies are limited to `//core/libhue:libhue` and primitives
  such as serde, serde_json, and libc; it must not depend on `core/tools` or `core/harness`.
  Replace scheduler use of `hue_tools::MAX_SET_TARGETS` with a scheduler-owned constant so no
  tools type leaks across the boundary.
- [x] P1.2 Define the scheduler-owned dependency-injection contracts in `core/scheduler`
  (modules or traits are the implementer's choice): bridge time/time-zone source, target
  resolution and baseline capture, observed-state reads, scheduled write execution with
  verification/transition result, clock/sleeper seams, and notification intake. Cross-thread
  host dependencies are `Send + Sync`. Keep the contract minimal for Phases P3-P6 and
  P10-P12; extend it additively in later phases. Fakes belong in tests, not production deps.
- [x] P1.3 Keep the moved model/store behavior and tests intact under `hue_scheduler`, adding
  package-boundary tests or checks that assert the scheduler does not refer to
  `core/tools` or `core/harness` types. Preserve the existing store file shape, lock rules,
  retention, and validation semantics.
- [x] P1.4 Verify:
  `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test //core/harness:hue_harness_core //core/tools:tools --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.5 Review and log defects (`P1-NN` or `No defects found.`); commit locally.

### Phase P2: Parallel bridge worker pool

- [x] P2.1 Convert `HueService` from one worker thread to a bounded worker pool (initially 4
  workers, configurable for tests) with one `HueClient` and Tokio runtime per worker and a
  shared bounded command queue. Keep the synchronous caller API, per-job panic isolation, and
  deterministic startup/drop behavior. Shutdown stops accepting work and joins every worker;
  construction fails cleanly if a worker cannot start.
- [x] P2.2 Preserve ordering rules: independent callers may execute bridge calls concurrently,
  while a single caller's sequential method calls and a composite write's internal steps
  remain ordered. Ensure queue saturation applies backpressure without spawning unbounded
  threads. If a test seam is needed, keep it internal to the service module and hermetic.
- [x] P2.3 Add `//core/harness:service_test` coverage using committed loopback TLS fixtures or
  an equivalent hermetic server: two blocked requests overlap, sequential calls stay ordered,
  queue bound is enforced, panics are isolated, and shutdown joins all workers.
- [x] P2.4 Verify:
  `bazel build //core/harness:hue_harness_core //core/harness:service_test --jobs=1` and
  `bazel test //core/harness:service_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P2.5 Review and log defects (`P2-NN` or `No defects found.`); commit locally.

### Phase P3: Scheduler control-plane library

- [x] P3.1 Add scheduler-owned request/result/error contracts and UTC timestamp helpers in
  `core/scheduler` for scheduled-write create, list, and cancel: targets, state, triggers,
  `on_drift`, `include_off`, `drift_tolerance`, `request_id`, compact/detail job views, UTC
  times with bridge time zone, and cancellation results. Reject unsupported anchor creation
  cleanly until Phase P7. No tools or harness types appear in these contracts.
- [x] P3.2 Implement the scheduler control plane in `hue_scheduler` using the injected store
  and host contracts: idempotent `request_id` lookup across retained jobs, bridge-time source,
  target resolution and baseline capture through the host, creation bounds and validation,
  time-trigger persistence, compact/detail listing, and pending-only cancellation with
  recursive `after_job` cascade. Hold the store lock only around short read-modify-write
  windows, never across host or bridge work.
- [x] P3.3 Add deterministic `scheduler_test` coverage with fake host/store dependencies for
  validation errors, time create/list/cancel, idempotent create after reload, pending cap,
  24-hour bound, past `run_at` rejection, cancel cascade, non-pending cancel rejection, and
  unsupported anchor rejection.
- [x] P3.4 Verify:
  `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P3.5 Review and log defects (`P3-NN` or `No defects found.`); commit locally.

### Phase P4: Tools and harness control-plane integration

- [x] P4.1 Add schemas and constants in `core/tools/src/schema.rs` for `hue_set_at`,
  `hue_list_scheduled`, and `hue_cancel_scheduled`. `hue_set_at` reuses `hue_set` target/state
  validation, `MAX_SET_TARGETS`, and the duration maximum; it requires exactly one of `run_at`,
  `delay_ms`, `after_transition_of`, or `after_job`, and accepts `on_drift`, `include_off`,
  `drift_tolerance`, and `request_id`. `hue_list_scheduled` uses the existing compact/detail
  list convention; `hue_cancel_scheduled` requires a job ID.
- [x] P4.2 Make `core/tools` depend on `//core/scheduler:scheduler`. Add a tools handler module
  (for example `core/tools/src/schedule_tools.rs`) that parses arguments into scheduler-owned
  request types and formats scheduler results as tool JSON. Extend `HueBackend` with typed
  scheduler methods using scheduler contracts. Tools own no scheduling, storage, time, or
  validation logic beyond tool-argument parsing; validation failures use category
  `validation`. Result JSON includes `job_id`, trigger, captured pre-state, scheduled and
  expected times, and cascade-cancelled IDs.
- [x] P4.3 In `core/harness`, implement a `SchedulerHost` adapter over the existing store,
  service, target planning/resolution, and baseline capture; wire an injectable scheduler
  store into `HueStoreBackend`/harness. Implement the `HueBackend` scheduler methods as thin
  delegations to `SchedulerControl`. Anchor creation remains rejected cleanly until Phase P7.
- [x] P4.4 Add tests in `core/tools/tests/mutation_tools_test.rs` (or a new schedule tools
  test) for schema shape, argument errors, result JSON, and request-id forwarding; add
  harness backend tests for adapter create/list/cancel, target resolution, baseline capture,
  and unsupported anchor errors. Keep tools tests free of harness code.
- [x] P4.5 Verify:
  `bazel build //core/scheduler:scheduler //core/tools:tools //core/harness:hue_harness_core --jobs=1` and
  `bazel test //core/tools:mutation_tools_test //core/scheduler:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P4.6 Review and log defects (`P4-NN` or `No defects found.`); commit locally.

### Phase P5: Time-triggered scheduler engine

- [x] P5.1 Extend the scheduler host contracts for engine execution: read current observed
  target state with a bounded refresh request, execute a scheduled target write with default
  verification and transition timing, and admit one notification per terminal result in the
  same store transaction. Add injectable clock and sleeper seams and a runtime-agnostic engine
  API that can be driven synchronously or by a harness-owned worker; scheduler code creates
  no threads and never holds a store lock across host calls.
- [x] P5.2 Implement time-trigger due-job lifecycle in `hue_scheduler`: choose the next due
  time job, atomically claim it as `dispatching` under the store lock, evaluate drift at fire
  time against the creation baseline (default abort, `proceed` override, optional tolerance),
  skip off lights unless `include_off`, record every-skipped jobs as `fired` without a
  write, call the host write path, persist per-target pre/post state, changed fields,
  diagnostics, verification, timing, retries, and terminal status. Retry a failed write up to
  3 attempts within 30 seconds using the injected clock/sleeper, then mark `failed`.
- [x] P5.3 Implement durable recovery: pending time jobs whose fire time passed while down
  become `missed`; persisted `dispatching` jobs interrupted by a crash become `missed` rather
  than firing a duplicate write. Admit one stable-ID notification for every terminal outcome
  (`fired`, `failed`, `aborted_state_drift`, `missed`) in the same store transaction.
- [x] P5.4 Add deterministic fake-host/clock/sleeper tests for due firing once, non-blocking
  readiness API, drift abort/proceed/tolerance, off skip, all-skipped result, retry success
  and exhaustion within 30 seconds, missed-on-restart, interrupted dispatch, notification
  admission, and zero bridge writes for aborted/skipped cases.
- [x] P5.5 Verify:
  `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P5.6 Review and log defects (`P5-NN` or `No defects found.`); commit locally.

### Phase P6: Harness scheduler worker and execution adapter

- [x] P6.1 Implement the harness engine host adapter: bridge UTC/time-zone source using the
  Hue client HTTP `Date` header, current observed target reads with bounded freshness,
  scheduled target write execution through the existing write path with default verification
  and transition recording, and error mapping to scheduler host errors. Add the bridge date
  support in `core/libhue/src/client.rs` and `HueService` if not already present.
- [x] P6.2 Start the scheduler engine worker from `Harness::start` when a scheduler store is
  configured. The worker runs off the libharness session thread (one dedicated worker or a
  bounded pool behind the injected executor boundary), wakes for the next due job through the
  clock/sleeper seam, never holds a store lock across bridge calls, and stops and joins
  cleanly from `Harness::shutdown` and `Drop`. Add `HarnessOptions` setters for the store,
  test clock/sleeper, and executor; the worker submits bridge work through the parallel
  `HueService` pool.
- [x] P6.3 Add harness integration tests with a loopback bridge or injected deterministic
  backend for due firing once, persisted terminal/notification records, non-blocking start,
  clean shutdown/join, no worker when the store is absent, and bridge pool concurrency from
  the worker plus a tool-style caller.
- [x] P6.4 Verify:
  `bazel build //core/harness:hue_harness_core --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P6.5 Review and log defects (`P6-NN` or `No defects found.`); commit locally.

### Phase P7: Anchor creation and transition tracking

- [x] P7.1 Extend tracked transition records in `core/harness/src/backend.rs` to carry
  optional expected end-state snapshots per affected light for writes whose target is known.
  Pass expected state through direct light writes, grouped writes that expand to member
  lights, target sets, and scene recall where the target is known; leave unknown targets as
  unknown rather than guessing. Expose a read-only host query for a light's tracked
  transition and expected completion state.
- [x] P7.2 Implement scheduler control-plane anchor creation: `after_transition_of` requires
  at least one listed light to have an active harness-recorded transition with a known target,
  records each light's expected completion state (or creation-time baseline when not
  transitioning), persists anchor metadata and expected end time from bridge timing, and
  rejects no-tracked-transition requests without creating a job. `after_job` takes exactly
  one existing predecessor ID, rejects self/unknown IDs, cycles (new job only points to an
  older job), and terminal failed/cancelled/missed predecessors, and persists dependency
  metadata.
- [x] P7.3 Add scheduler fake-host tests and harness backend tests for transition expected
  state propagation through each write path, anchor metadata persistence, anchor creation
  rejection cases, predecessor validation, pending-only cancellation, and cycle/unknown
  predecessor rejection. Firing behavior remains Phase P8.
- [x] P7.4 Verify:
  `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core //core/harness:hue_harness_host //core/harness:hue_harness --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
  Also verify the approved harness target/crate rename: runtime library
  `//core/harness:hue_harness_core` (`hue_harness_core`), host adapter
  `//core/harness:hue_harness_host` (`hue_harness_host`), and executable
  `//core/harness:hue_harness` (`hue_harness`), with no aliases; remaining stage
  prompts and later verification commands must use these new names.
- [x] P7.5 Review and log defects (`P7-NN` or `No defects found.`); commit locally.

### Phase P8: Anchor firing and fail-closed cascades

- [x] P8.1 Implement anchor evaluation in the scheduler engine: trigger `after_transition_of`
  when every listed anchored light no longer reports `dynamics.status == "transitioning"` via
  bounded live observed-state reads; fire `after_job` only when the predecessor is `fired`
  and its written transition has ended; use bridge timing and injected clock/sleeper.
- [x] P8.2 Implement anchor recovery and cascade rules: on startup, anchored jobs whose
  expected completion time passed while down become `missed`; persisted `dispatching` jobs
  become `missed` without duplicate writes; a terminal failed/cancelled/missed/drift-aborted
  predecessor recursively cancels pending dependents; cancellation is pending-only and there
  is no `run_anyway` override.
- [x] P8.3 Add deterministic scheduler tests and harness backend tests for both anchors,
  expected-baseline drift, predecessor success/failure/cancel/drift cascades, missed anchored
  jobs after restart, interrupted dispatch, compressed two-piece ramp linear progression, and
  no second write after drift or cancellation.
- [x] P8.4 Verify:
  `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P8.5 Review and log defects (`P8-NN` or `No defects found.`); commit locally.

### Phase P9: Host data-path wiring, tool counts, e2e coverage, and docs

- [x] P9.1 Add the data-directory resolver in `core/harness/src/host/state_path.rs`
  (`$XDG_DATA_HOME/hue-lights/scheduler.json`, fallback
  `$HOME/.local/share/hue-lights/scheduler.json`, explicit error if neither is set). Pass the
  path and store/worker setup into `HarnessOptions` from `host/mod.rs`; report open/lock
  failures as redacted `startup failed:` errors. Ensure the worker and owner lock stop on
  startup failure and in `Harness::shutdown`; no secret appears in store errors.
- [x] P9.2 Update `core/harness/tests/host_test.rs`, `host_binary_test.rs`, and `e2e_test.rs`
  tool-count and name assertions from 28 to 31 model tools. Add hermetic e2e coverage using a
  temporary `XDG_DATA_HOME` and loopback bridge for `hue_set_at` create/list/cancel, store
  persistence, future-time cancellation without firing, and the unchanged lights-and-groups
  startup snapshot.
- [x] P9.3 Add `core/scheduler/README.md` documenting the standalone package, dependency
  injection boundary, thread-pool/worker independence, store path/locking, validation,
  caps/retention, drift/off/retry/missed semantics, and bridge time authority. Update
  `core/tools/README.md` and `core/harness/README.md` for the three tools, trigger forms,
  scheduler adapter, parallel bridge worker pool, and list/detail behavior. Keep
  notification-delivery docs for Phase P12.
- [x] P9.4 Verify:
  `bazel build //core/... --jobs=1` and
  `bazel test //core/scheduler:scheduler_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:backend_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P9.5 Review and log defects (`P9-NN` or `No defects found.`); commit locally.

### Phase P10: libharness generic idle external-message hook

- [x] P10.1 In `/root/dev/harness`, add a trailing optional external-message callback pair to
  the public session ABI in `core/framework/include/libharness.h` and
  `core/framework/src/c_api.rs`: fetch the next pending frame and acknowledge delivery for a
  stable message ID. Define a bounded JSON frame shape containing a non-empty ID, source,
  synthetic kind, text, and metadata; reject malformed frames with a clear error. Keep the
  existing fields and `build_info_json`/`config_path` trailing ABI compatible.
- [x] P10.2 Thread idle-message polling through the shared session runtime (`session.rs`,
  `input.rs`, `editor.rs`): poll before prompting and at the existing ~100 ms input waits for
  TTY editor and non-TTY/injected paths without requiring a user line; deliver one synthetic
  message per new model turn, oldest first from the host source; do not poll during an active
  turn; do not drain in one-shot mode. On successful turn completion call the acknowledge
  callback; on cancelled/failed turn leave the message pending for retry.
- [x] P10.3 Represent the synthetic message distinctly in history/prompt rendering (additive
  origin/kind metadata and an explicit synthetic event label in the rendered prompt, not a
  normal user instruction), redact configured secrets before exposing content, and keep
  existing user/assistant/tool rendering unchanged. Document the hook contract in
  `core/framework/libharness/README.md` and `core/framework/README.md`.
- [x] P10.4 Add tests in `core/framework/tests/c_api_test.rs`, `session_test.rs`, `input_test.rs`,
  and `editor_test.rs` for callback validation, idle delivery in injected and editor poll
  paths, one-per-turn ordering, metadata/label rendering, ack only on success, pending retry
  after failure, shutdown behavior, one-shot non-drain, and secret redaction.
- [x] P10.5 Verify in `/root/dev/harness`:
  `bazel build //core/framework/... --jobs=1` and
  `bazel test //core/framework:c_api_test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:build_info_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P10.6 Review and log defects (`P10-NN` or `No defects found.`) in the hue-lights and
  harness defect logs; commit locally in `/root/dev/harness`.

### Phase P11: libharness release and hue-lights pin update

- [x] P11.1 In `/root/dev/harness`, follow the harness release workflow: finish the committed
  libharness change on clean `main` synced to all remotes, bootstrap `workspace_status` if
  needed, run `bazel run //:bump_version -- patch` to create the next annotated patch tag
  (expected next after `v0.3.32`; never reuse a published tag), then
  `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl`
  and `bazel run --config=release --jobs=1 //:publish`.
- [x] P11.2 Create/upload the matching GitHub release asset for the libharness archive under
  the pre-approved release decision, record the asset URL, size, SHA-256, archive header/binary
  hashes, tag, and tag commit in the harness README/AGENTS and defect log. Verify the archive
  is stripped, contains the new header declarations/symbols, and matches the published
  digest. Do not touch prior tags or assets.
- [x] P11.3 In hue-lights, update `third_party/libharness/pin.json` to the new version, URL,
  asset name, and archive/binary/header SHA-256 values; update
  `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` for the new
  version, commit, and new link symbol. Run the pin overlay/verification and smoke tests.
- [x] P11.4 Verify in hue-lights:
  `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` and
  `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P11.5 Review and log defects (`P11-NN` or `No defects found.`) in the hue-lights and
  harness defect logs; commit locally in hue-lights (no hue-lights push, tag, or release).

### Phase P12: Scheduler notification delivery through the libharness hook

- [x] P12.1 Mirror the new libharness session-option callback fields in
  `core/harness/src/host/ffi.rs` and `core/harness/src/host/mod.rs`. Have the host feed the
  scheduler durable inbox's oldest pending notification as a synthetic frame, acknowledge only
  after a successful turn, keep failed notifications pending for retry, and redact secrets in
  both frame content and metadata.
- [x] P12.2 Format scheduler terminal notifications with stable IDs and metadata (job ID,
  status, trigger/anchor, scheduled and completed UTC times, bridge time zone, per-target
  result summary, skipped/drift details, diagnostics) and persisted result references. Ensure
  one notification per terminal job, no duplicates after restart, and no normal-user wording.
- [x] P12.3 Add host/e2e coverage with injected IO and the real harness binary using temporary
  data directories and loopback model fixtures: preloaded pending notification drains at idle,
  becomes a synthetic turn, acknowledges and disappears; a second pending item drains on the
  next idle turn; failed turn leaves it pending; `hue_list_scheduled` still shows terminal
  jobs; no notification interrupts an active turn.
- [x] P12.4 Update `core/harness/README.md` and any relevant hue-lights docs for the notification
  contract, durable inbox path, synthetic message labeling, idle-only/REPL-only behavior, and
  ack/retry semantics.
- [x] P12.5 Verify:
  `bazel build //core/harness/... --jobs=1` and
  `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/scheduler:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P12.6 Review and log defects (`P12-NN` or `No defects found.`); commit locally.

### Phase P13: Final verification and defect audit

- [x] P13.1 Run the full hue-lights gate:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`.
- [x] P13.2 Run the full harness-repo gate in `/root/dev/harness`:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`.
- [x] P13.3 Audit the complete plan diff across both repositories for the acceptance tests,
  scheduler package boundaries and injected host seams, no scheduler logic in tools, parallel
  bridge pool ordering/shutdown, ownership/modes (`999:992`, directories `0770`, files
  `0660`), comment-free sources, no host tools in Bazel actions, README/AGENTS accuracy,
  synchronized run-local and repository plan copies, clean `git diff --check`, release
  provenance, and no open `Critical` or `High` defect.
- [x] P13.4 Mark this plan complete (`status: complete`, phase 13) in both copies, log defects
  (`P13-NN` or `No defects found.`), and commit locally. No hue-lights push, tag, publish, or
  deploy.

## Notes

- 2026-12-28: Plan created after design grilling Q1-Q19. No implementation phase has started.
- 2026-12-28: Plan revised after architecture review: the scheduler becomes a standalone
  `core/scheduler` package with dependency-injected host boundaries, scheduler execution runs
  independently of the libharness session thread, and `HueService` becomes a bounded parallel
  bridge worker pool. The phase count expands to 13. The prior scheduler model/store/validation
  implementation under `core/harness` (commit `401c5bd`) is the baseline that Phase P1 moves
  into the new package; it is not counted as completion of the revised Phase P1.
- 2026-12-28: Phase P1 complete and gate passed. `core/scheduler` (`hue_scheduler`) now owns the moved scheduler model/validation (`src/model.rs`), durable store/locks (`src/store.rs`), and the injected host contracts (`src/host.rs`: bridge time/time-zone, target resolution and baseline capture, observed-state reads, scheduled write execution, clock/sleeper, notification intake) with `MAX_WRITE_TARGETS` replacing the tools constant; `core/harness` dropped the scheduler module, BUILD entry, re-exports, and scheduler test. Verification: `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test //core/harness:hue_harness_core //core/tools:tools --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No defects found.
- 2026-12-28: Phase P2 complete and gate passed. `HueService` is now a bounded parallel worker pool (default 4 workers, internal test-configurable worker/queue limits, max 16 workers) with one `HueClient` and Tokio runtime per worker, a shared bounded 32-command condvar queue with blocking backpressure, per-job panic isolation, deterministic construction failure cleanup, and shutdown that stops accepting work, drains queued jobs, and joins every worker. Ordering holds because each synchronous caller waits for its reply before issuing its next call, so sequential method calls and composite-write steps stay ordered while independent callers overlap. Added `//core/harness:service_test` with committed loopback TLS fixtures covering overlapping blocked requests, sequential ordering, queue-bound backpressure, panic isolation, shutdown/join and closed-service rejection, and construction bounds. Verification: `bazel build //core/harness:hue_harness_core //core/harness:service_test --jobs=1` passed; `bazel test //core/harness:service_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; adjacent harness tests `host_test`, `host_binary_test`, `e2e_test`, `startup_test` also passed. No defects found.
- 2026-12-28: Phase P3 complete and gate passed. `core/scheduler` now has scheduler-owned control-plane contracts and UTC helpers (`src/control.rs` create/list/cancel requests, compact/detail job views, UTC times with bridge time zone, cancellation/cascade results, `ControlError`; `src/time.rs` ISO-8601 UTC parse/format), and `SchedulerControl` implements idempotent `request_id` lookup across retained jobs, bridge-time authority, host target resolution and baseline capture, time-trigger creation with validation/bounds, compact and detail listing, and pending-only cancellation with recursive `after_job` cascade; anchor creation is rejected cleanly until Phase P7. Store locking is limited to short read and read-modify-write windows (`SchedulerStore::update_checked` adds atomic domain-error updates without writes), never across host/bridge work. Added deterministic control tests with fake host and temporary stores covering validation, time create/list/cancel, idempotency after time advance and reload, pending cap, 24 h bound, past `run_at`, cascade, non-pending and dispatching cancel rejection, unsupported anchors, UTC helpers, and `Send + Sync`. Verification: `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. No defects found.
- 2026-12-28: Phase P5 complete and gate passed. `core/scheduler` (`hue_scheduler`) now has the time-triggered engine (`src/engine.rs`) over the existing injected seams: `EngineHost` combines target resolution, bounded observed-state reads, scheduled write execution with default verification, and injectable clock/sleeper; `SchedulerEngine` exposes non-blocking `readiness`, atomic `run_due_job`/`run_due_jobs`, and durable `recover`. Due jobs are claimed as `dispatching` under the short store lock (never across host calls), drift is diffed at fire time against the creation baseline with default abort, `proceed` override, and bounded tolerance, off lights are skipped unless `include_off`, all-skipped jobs become `fired` with zero writes, host results are sanitized/validated into per-target pre/post state, changed fields, drift, diagnostics, verification, timing, and attempts, failed writes retry up to 3 total attempts within 30,000 ms through the injected clock/sleeper, and each terminal outcome's status update plus stable-ID durable notification are written in one store transaction. Recovery marks overdue pending time jobs and interrupted `dispatching` jobs `missed` without duplicate writes, with notifications. Observed-state host contract bounded reads were added additively; 12 deterministic fake-host/clock/sleeper engine tests cover firing once, earliest-due ordering, non-blocking readiness, drift abort/proceed/tolerance, off skip, all-skipped, retry success/exhaustion, missed recovery, interrupted dispatch, resolution failure, notification admission, and zero writes for aborted/skipped jobs. Verification: `bazel build //core/scheduler:scheduler //core/scheduler:scheduler_test --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 3/3; dependent `//core/tools:tools` and `//core/harness:hue_harness_core` built. No defects found.
- 2026-12-28: Phase P6 complete and gate passed. `core/libhue` `HueClient` now parses the bridge response HTTP `Date` header (`HueResponse::server_time_ms`, `HueClient::bridge_time_ms`) and `HueService` exposes it; `SchedulerHost` uses that bridge time with the bridge time zone, bounded-freshness observed light reads, and the harness adapter executes scheduled target writes through the existing `set_targets_with_verification` path with default verification, transition timing, diagnostics, and pre/post state. `HarnessOptions` adds scheduler clock/sleeper/executor setters; `Harness::start` starts one dedicated scheduler worker when a store is configured (submitting bridge work through the `HueService` pool), and `Harness::shutdown`/`Drop` stop and join it; no worker starts without a scheduler store. Integration tests cover due firing once with persisted terminal and stable-ID notification records, non-blocking start, clean shutdown/join, absent-store behavior, and worker plus tool-style caller overlap through the bridge pool. At P6 the Bazel library target was `//core/harness:hue_harness` (`crate_name = "hue_harness"`) with no alias. Phase P7 renamed the runtime library to `//core/harness:hue_harness_core` (`hue_harness_core`), the host adapter to `//core/harness:hue_harness_host` (`hue_harness_host`), and the executable to `//core/harness:hue_harness` (`hue_harness`), with no aliases; all current verification commands and remaining stage prompts use the new names. Verification: `bazel build //core/harness:hue_harness_core --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/harness:store_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 6/6; `bazel test //core/libhue:client_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1. No open Critical or High defect.
- 2026-12-28: Phase P7 complete and gate passed. `core/harness/src/backend.rs` tracked transition records now carry optional per-light expected end-state snapshots only where the write target is known (direct light writes, grouped writes expanding to affected members, target sets, and scene recall; unknown targets and grouped dimming-delta members stay unknown), and the scheduler host exposes a read-only tracked-transition/expected-state query. `core/scheduler` control-plane anchor creation now implements `after_transition_of` (requires at least one listed light with an active tracked transition and known target, records known expected state or creation-time baseline only for non-transitioning lights, persists anchor metadata and bridge-time expected end, rejects no-transition requests without creating a job) and `after_job` (exactly one existing older predecessor, rejects self/unknown IDs, cycles, and terminal failed/cancelled/missed/drift-aborted predecessors, accepts fired predecessors). The approved harness target/crate rename is included: runtime library `//core/harness:hue_harness_core` (`hue_harness_core`), host adapter `//core/harness:hue_harness_host` (`hue_harness_host`), and executable `//core/harness:hue_harness` (`hue_harness`), both READMEs, root packaging, all Rust references/tests, and both plan copies updated with no aliases; remaining stage prompts and later verification commands must use the new names. Fixed defects P7-01 (unknown active transition target no longer falls back to baseline) and P7-02 (lazy transition clock read); no open Critical or High defect. Verification: `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core //core/harness:hue_harness_host //core/harness:hue_harness --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel build //core/... --jobs=1` passed 28 targets. Host/e2e tests that assert the prior 28-tool count remain Phase P9 work. Phase P8 may proceed.
- 2026-12-28: Phase P8 complete and gate passed. The scheduler engine now evaluates anchors at fire time through injected clock/sleeper and bounded observed-state reads: `after_transition_of` becomes ready only after every listed light no longer reports `dynamics.status == "transitioning"`, `after_job` becomes ready only after its predecessor fired and the predecessor's written transition end passed, and both apply anchor expected-state baselines for fire-time drift so expected-baseline drift aborts with zero writes instead of a second ramp. Recovery reports overdue anchored jobs whose expected completion passed while down as `missed`, marks interrupted `dispatching` jobs `missed` without duplicate writes, and cascades pending dependents; terminal failed/cancelled/missed/drift-aborted outcomes recursively cancel pending `after_job` dependents in the same store transaction, cancellation is pending-only, and no `run_anyway` override exists. Deterministic scheduler fake-host/clock/sleeper tests cover both anchor types, expected-baseline drift, success/failure/cancel/drift cascades, missed anchored recovery, interrupted dispatch, pending-only cancellation, no `run_anyway` override, and no second write; harness loopback backend tests cover transition-anchor firing, transition-end job-anchor firing, compressed two-piece ramp progression, drift-abort cascade, failure cascade, and control cancel cascade. Verification: `bazel build //core/scheduler:scheduler //core/harness:hue_harness_core --jobs=1` passed; `bazel test //core/scheduler:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. No defects found.
- 2026-12-28: Phase P9 complete and gate passed. `core/harness` now resolves the scheduler store at `$XDG_DATA_HOME/hue-lights/scheduler.json` (fallback `$HOME/.local/share/hue-lights/scheduler.json`, explicit missing-environment error), passes the store through `HarnessOptions` from `host/mod.rs`, acquires the exclusive owner lock before seed, reports resolution/open/lock/recovery failures as redacted startup errors, and stops the scheduler worker and releases the owner lock on startup failure and in `Harness::shutdown`. Host, binary, and e2e assertions now expect 31 model tools (30 Hue tools plus `build_info`); hermetic e2e coverage uses a temporary `XDG_DATA_HOME` and loopback bridge for `hue_set_at` create/list/cancel, on-disk persistence, future-time cancellation with zero writes, and the unchanged lights-and-groups startup snapshot. Added `core/scheduler/README.md` and updated `core/tools/README.md` and `core/harness/README.md` for the standalone scheduler package, dependency injection boundary, worker/thread independence, store path/locking, validation, caps/retention, drift/off/retry/missed semantics, bridge time authority, parallel bridge pool, the three scheduled tools, trigger forms, and list/detail behavior; notification delivery remains for Phase P12. Fixed P9-01 (SSE mock keepalives) and P9-02 (e2e mock bridge current UTC `Date`); no open Critical or High defect. Verification: `bazel build //core/... --jobs=1` passed 28 targets; `bazel test //core/scheduler:scheduler_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:backend_test //core/harness:service_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 8/8.
- 2026-12-28: Phase P10 complete and gate passed. `/root/dev/harness` now has the generic idle external-message hook: trailing optional `external_message_next` / `external_message_ack` callbacks on `libharness_session_options` (both-or-neither validation), bounded required-field JSON synthetic frames with stable non-echoing validation errors, idle polling before prompts and at the ~100 ms TTY editor and non-TTY/injected input waits without active-turn, one-shot, or shutdown polling, one synthetic message per new model turn oldest-first, acknowledgement only after a successful turn with the original stable ID, pending retry with polling paused after failed/cancelled turns, additive `ChatMessage::SyntheticEvent` history/prompt rendering with explicit `[synthetic_event ...]` origin/source/kind/id/metadata labeling, secret redaction across all frame fields, and README hook documentation; tests cover callback validation/panics, malformed frames, injected/editor idle delivery, one-per-turn ordering, metadata/label rendering, ack success/failure, retry after failure, shutdown, one-shot non-drain, and secret redaction. Fixed P10-01 (unknown-field error echoed frame key); no open Critical or High defect. Verification: `bazel build //core/framework/... --jobs=1` passed (41 targets); `bazel test //core/framework:c_api_test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:build_info_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; additional `bazel test //core/framework/... --jobs=1 --nocache_test_results --test_output=errors` passed 28/28. Committed locally in `/root/dev/harness`; no push, tag, publish, or deploy; Phase P11 may proceed.

- 2026-12-28: Phase P11 complete and gate passed. Harness `main` (`7cb1f28a4b77e1127f895e9d808c3d52f51d6021`, idle external-message hook) was pushed to `origin` and `github`; `bazel run //:bump_version -- patch` created and pushed annotated tag `v0.3.36` (after existing `v0.3.33`-`v0.3.35`); `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl` and `bazel run --config=release --jobs=1 //:publish` passed, producing `/root/Downloads/libharness-linux-aarch64-musl-v0.3.36.tar.gz` (17,060,626 bytes, SHA-256 `81b2393b2f38287e6403a7887db03be048207dc5bd47ff49c7ddcdc45148c184`; `lib/libharness.a` SHA-256 `db1e576d287dad21ae2223e8b4c482a7815aa0c6f0a74c65428cf25f195089b8`; `include/libharness.h` SHA-256 `fcdc6b5eba6cac6facc852a15c3dbe3dfc37797518fd1b393377230a16fd2cad`). GitHub release `v0.3.36` was created with the matching asset (asset URL `https://github.com/ChronicCmposer/harness/releases/download/v0.3.36/libharness-linux-aarch64-musl-v0.3.36.tar.gz`, digest and size match; published 2026-12-28T07:19:06Z) and prior tags/assets were untouched; harness README provenance was updated. Verified the archive is stripped (zero `.debug_*` sections across 1,894 members), carries `BUILD-INFO.txt` `GIT_TAG=v0.3.36`/`GIT_COMMIT=7cb1f28a4b77e1127f895e9d808c3d52f51d6021`, and `include/libharness.h` declares the `external_message_next`/`external_message_ack` hook fields. Hue-lights `third_party/libharness/pin.json`, `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` were updated to `0.3.36`/commit `7cb1f28a4b77e1127f895e9d808c3d52f51d6021`; logged `P11-01` (stale expected-next-tag note), `P11-02` (release-config `workspace_status` bootstrap), and `P11-03` (hook adds struct fields, not a new link symbol), all Info/fixed; no open Critical or High defect. Verification: `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` passed; `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 93/93; `bazel build //core/harness:hue_harness --jobs=1` passed. Harness and hue-lights phase commits are local-only; no hue-lights push, tag, release, or deploy; Phase P12 may proceed.

- 2026-12-28: Phase P12 complete and gate passed. `core/harness` now mirrors the pinned libharness trailing `external_message_next`/`external_message_ack` session-option callbacks and feeds the durable scheduler store notification inbox to idle synthetic turns: the host reads the oldest undelivered notification, builds a bounded `[synthetic_event origin="external" source="hue-scheduler" kind="scheduled_job_terminal" ...]` frame containing the stable notification ID, status, trigger/anchor details, created/scheduled/completed UTC instants, bridge time zone, per-target result summaries, skipped/drift details, diagnostics, and a `result_ref` for the scheduler store file/job/notification, redacts both frame text and metadata for the model `apiToken` and Hue application key, and acknowledges `delivered_at_ms` only after a successful turn; failed/cancelled turns stay pending for retry, acknowledged notifications are not replayed after restart, startup failure cannot acknowledge, and one-shot/active turns never poll. Scheduler terminal notifications now persist stable per-job IDs and bounded metadata with idempotent admission in one terminal transaction, and job records capture the bridge time zone for notification metadata. Host and e2e tests cover ordered idle drain, synthetic-turn rendering and redaction, failed-turn pending retry, terminal detail visibility through `hue_list_scheduled`, restart non-replay, startup failure non-ack, and synthetic-turn tool calls; READMEs document the notification contract, durable inbox path, synthetic labeling, REPL-idle-only behavior, and ack/retry semantics. Logged P12-01 (Info/fixed: host loopback bridge tests lacked an HTTP `Date` header so bridge-time scheduler tool calls are covered in e2e instead). Verification: `bazel build //core/harness/... --jobs=1` passed; `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/scheduler:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 7/7; `bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` passed. No open Critical or High defect; Phase P13 may proceed.

- 2026-12-28: Phase P13 complete and plan complete. Full hue-lights gate passed on the final code tree: `bazel build //... --jobs=1` succeeded; `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 126/126; `bazel run //tools:verify --jobs=1` passed. Full harness-repo gate passed in `/root/dev/harness`: `bazel build //... --jobs=1` succeeded; `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors` passed 248/248; `bazel run //tools:verify --jobs=1` passed. The first harness build attempt failed linking `//core/harness_cli:harness_cli` with clang++ `Killed` under about 3.1 GiB available memory; after shutting down the idle hue-lights Bazel server (about 4.7 GiB available) the same command passed. Audit checked acceptance tests 1-12, standalone scheduler package boundaries and injected host seams, tools-only schema/parsing/JSON, bounded parallel bridge pool ordering/shutdown, ownership/modes (`999:992`, directories `0770`, files `0660`), comment-free sources, no host tools in Bazel actions, README/AGENTS accuracy, synchronized run-local/repository plan and defect copies, clean `git diff --check`, libharness `v0.3.36` release provenance, and no open Critical or High defect. Fixed P13-01 (idle notification poll store I/O widened the post-prompt input-loss window; shared pending-notification store hint), P13-02 (stale tool-count test name), and P13-03 (AGENTS package documentation list); logged P13-04 (harness link OOM environment rerun), all fixed. Local hue-lights commit only; no push, tag, publish, or deploy.
