---
status: in-progress
phase: 1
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
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN` for phases 1-9.
   Record an entry for every defect and write `No defects found.` when none are found. Each
   entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status
   (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next
   step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable
   behavior get a regression test.

Defect logs, appended to and never rewritten:

- Repository log: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`
- Run-local mirror: `/root/dev/hue-lights/.ralph/20261228T043658Z-deferred-scheduled-writes/defects.md`
- For Phases P6 and P7, also append the harness-repo entries to
  `/root/dev/harness/docs/defects/2026-12-26-libharness.md`.

Git and repository rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- For Phases P6 and P7, commit locally in `/root/dev/harness` as required by that phase.
- Do not push, tag, publish, or deploy in hue-lights in any phase. The libharness release in
  Phase P7 is the sole pre-approved release action in this plan.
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

Settled by design grilling on 2026-12-28 (Q1-Q19), then confirmed by the user.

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

## Acceptance Tests

| Acceptance test | Phase |
|-----------------|-------|
| 1. Two-piece 2.5 h ramp can be composed: piece 1 accepted with 4.5M ms, piece 2 scheduled with `after_transition_of` for the four lights and returns immediately with a `job_id` and expected times | P2 schema/control plane, P4 anchor, P5 hosted e2e |
| 2. `after_job` waits for predecessor success plus transition completion; predecessor failure/cancel/drift cascades cancellation to dependents | P4 |
| 3. A due time job fires once, records pre-state/write result, and persists `fired`; no turn is blocked while it waits | P2, P3 |
| 4. Drift before fire aborts by default with per-light diff; `on_drift: "proceed"` writes; off lights are skipped unless `include_off`; tolerance accepts bounded differences | P3 |
| 5. Bridge failure retries 3 times within 30 seconds, then marks `failed`; restart after a due time marks `missed`; interrupted dispatch does not duplicate a write | P3 |
| 6. Pending cap, 24 h limit, past `run_at` rejection, `request_id` idempotency across restart, 100-terminal retention, and recursive cancel all hold | P1-P2, P4 |
| 7. Terminal job writes one durable notification with a stable ID; idle session drains one synthetic message per model turn, oldest first, and acknowledges it after a successful turn | P3, P6-P8 |
| 8. libharness delivers an idle notification from both injected and process/TTY input paths without waiting for a user line; one-shot mode does not interrupt | P6 |
| 9. libharness release and hue-lights pin update verify with matching archive/header/binary hashes and the hue harness links the new hook | P7-P8 |
| 10. Hermetic deterministic two-piece ramp at compressed times verifies linear progression and drift abort instead of a second ramp | P3-P4, P8; optional opt-in live version is not in the default gate |

## Phases

### Phase P1: Scheduler model, durable store, and validation foundations

- [x] P1.1 Add a scheduler module under `core/harness/src/` (registered in
  `core/harness/BUILD.bazel`) with versioned durable types for jobs, triggers, baselines,
  terminal results, and notifications. Define terminal statuses `fired`, `failed`,
  `aborted_state_drift`, `cancelled`, and `missed`, plus pending/dispatching internal states.
  Store stable job IDs, `request_id`, timestamps, target specs, validated write spec, trigger
  data, captured pre-state, optional anchor expected state/end time, and terminal result.
- [x] P1.2 Implement validation helpers for exactly one trigger, at most 32 pending jobs, a
  24-hour maximum future time, no past `run_at`, duration `0..=MAX_TRANSITION_DURATION_MS`,
  non-empty unique targets, bounded `drift_tolerance` values, and non-empty job/request IDs.
  Implement deterministic ID generation that never reuses IDs after restart.
- [x] P1.3 Implement the durable JSON store at the injected path (host resolves
  `$XDG_DATA_HOME/hue-lights/scheduler.json`, fallback
  `~/.local/share/hue-lights/scheduler.json`): create directories, bounded file read, schema
  version check, atomic temp-file write and rename, fsync where available, short store lock
  around read-modify-write, retention of the latest 100 terminal jobs and 100 delivered
  notifications, and `request_id` idempotency across retained jobs. Add the scheduler-owner
  lock file contract and never hold a lock across bridge I/O.
- [x] P1.4 Add pure tests (new `//core/harness:scheduler_test`) for model parsing/validation,
  trigger exclusivity, retention eviction, idempotency after reload, atomic write and corrupt
  file handling, lock contention, bounded notification history, and encoded/decoded JSON
  shapes.
- [x] P1.5 Verify:
  `bazel build //core/harness:harness_lib //core/harness:scheduler_test --jobs=1` and
  `bazel test //core/harness:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.6 Review and log defects (`P1-NN` or `No defects found.`); commit locally.

### Phase P2: Tool schemas, backend control plane, and job list/cancel

- [ ] P2.1 Add schemas and constants in `core/tools/src/schema.rs` for `hue_set_at`,
  `hue_list_scheduled`, and `hue_cancel_scheduled`. `hue_set_at` reuses `hue_set` target/state
  validation, `MAX_SET_TARGETS`, and the duration maximum; it requires exactly one of `run_at`,
  `delay_ms`, `after_transition_of`, or `after_job`, and accepts `on_drift`, `include_off`,
  `drift_tolerance`, and `request_id`. `hue_list_scheduled` uses the existing compact/detail
  list convention; `hue_cancel_scheduled` requires a job ID.
- [ ] P2.2 Extend `HueBackend` and add typed requests/results in `core/tools/src/backend.rs` and
  a new tools handler module (for example `core/tools/src/schedule_tools.rs`) for schedule
  create, list, and cancel. Implement argument parsing, validation errors with stable category
  `validation`, request-id propagation, and result JSON including `job_id`, trigger, captured
  pre-state, scheduled/expected times, and cascade-cancelled IDs.
- [ ] P2.3 Implement the control plane in `core/harness/src/backend.rs` using the P1 store:
  resolve targets through the existing `hue_set` target resolution, capture current observed
  baseline state, enforce all creation bounds, persist time-trigger jobs, list compact/detail
  rows, cancel pending jobs only, and recursively cancel `after_job` dependents. Anchor
  creation validation and evaluation remains in Phase P4; reject unsupported anchor creation
  cleanly until then.
- [ ] P2.4 Add tests in `core/tools/tests/mutation_tools_test.rs` (or a new schedule tools
  test) and `core/harness/tests/scheduler_test.rs` for schema shape, validation errors,
  time-trigger create/list/cancel, idempotent create, pending cap, 24 h bound, past `run_at`,
  cancel cascade, and non-pending cancel rejection.
- [ ] P2.5 Verify:
  `bazel build //core/tools:tools //core/harness:harness_lib --jobs=1` and
  `bazel test //core/tools:mutation_tools_test //core/harness:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P2.6 Review and log defects; commit locally.

### Phase P3: Background scheduler engine for due time jobs

- [ ] P3.1 Add an injectable scheduler clock and bounded wait seam in
  `core/harness/src/scheduler` and start one background worker from `Harness::start` when a
  scheduler store is configured. The worker wakes for the next due job, never holds a lock
  across bridge calls, and stops/joins cleanly from `Harness::shutdown`. Add `HarnessOptions`
  setters for the store path and test clock/sleeper.
- [ ] P3.2 Implement due-job dispatch: claim a due job as `dispatching` under the store lock,
  read current observed target state with a bounded live refresh when needed, compare against
  the creation baseline (default abort on drift; `proceed` override; tolerance), skip off
  targets unless `include_off`, and call the existing target write path with default
  verification semantics. A job with all targets skipped ends `fired` with every target
  recorded skipped and no write.
- [ ] P3.3 Persist per-target pre-state, post-state, changed fields, diagnostics, verification,
  written/confirmed times, and resulting transition timing. Retry a failed write up to 3
  attempts within 30 seconds with bounded backoff, then mark `failed`; bounded retry uses the
  same idempotent state write and never duplicates a successful transition record.
- [ ] P3.4 Add durable dispatch recovery: on startup mark pending time jobs whose fire time is
  past as `missed`, and mark persisted `dispatching` jobs interrupted by a crash as `missed`
  rather than firing a duplicate write. Admit one stable-ID notification for every terminal
  outcome (`fired`, `failed`, `aborted_state_drift`, `missed`) in the same store transaction.
- [ ] P3.5 Add deterministic tests with fake clock and mock backend for due firing, no-blocking
  scheduling, drift abort/proceed/tolerance, off skip, all-skipped result, retry success and
  exhaustion, missed-on-restart, interrupted dispatch, notification admission, and clean
  shutdown. Use the existing `DEFAULT_VERIFY_MAX_MS` semantics and assert zero bridge writes
  for aborted/drift/skipped cases.
- [ ] P3.6 Verify:
  `bazel build //core/harness:harness_lib //core/harness:scheduler_test --jobs=1` and
  `bazel test //core/harness:scheduler_test //core/harness:backend_test //core/harness:store_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P3.7 Review and log defects; commit locally.

### Phase P4: Transition and predecessor anchored jobs

- [ ] P4.1 Extend tracked transition records in `core/harness/src/backend.rs` to carry optional
  expected end-state snapshots per affected light for writes whose target is known. Pass
  expected state through all supported write paths (direct light writes, grouped writes that
  expand to member lights, target sets, and scene recall where the target is known); leave
  unknown targets as unknown rather than guessing.
- [ ] P4.2 Implement `after_transition_of` creation validation: require at least one listed
  light to have an active harness-recorded transition with a known target, record each light's
  expected completion state (or creation-time baseline when not transitioning), persist the
  anchor metadata and expected end time from bridge timing, and reject no-tracked-transition
  requests without creating a job.
- [ ] P4.3 Implement `after_job` creation validation and chain rules: exactly one existing
  predecessor ID, no self/unknown ID, no cycle (new job only points to an older job), reject a
  terminal failed/cancelled/missed predecessor, and persist dependency metadata. The worker
  fires a dependent only after the predecessor is `fired` and its written transition has
  finished; non-`fired` terminal predecessors recursively cancel pending dependents.
- [ ] P4.4 Implement anchor evaluation in the scheduler worker: trigger `after_transition_of`
  when every listed anchored light no longer reports `dynamics.status == "transitioning"`,
  and fire `after_job` when predecessor completion plus transition end is observed. Use
  bridge dynamics and bounded live reads; on startup, anchored jobs whose expected completion
  time passed while down become `missed`; dependency failures cascade `cancelled`.
- [ ] P4.5 Add deterministic tests for both anchors, expected baseline drift, predecessor
  success/failure/cancel/drift cascades, pending-only cancellation, cycle/unknown predecessor
  rejection, missed anchored jobs after restart, and the compressed two-piece ramp test.
- [ ] P4.6 Verify:
  `bazel build //core/harness:harness_lib //core/harness:scheduler_test --jobs=1` and
  `bazel test //core/harness:scheduler_test //core/harness:backend_test //core/tools:mutation_tools_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P4.7 Review and log defects; commit locally.

### Phase P5: Host data-path wiring, tool counts, e2e coverage, and docs

- [ ] P5.1 Add the data-directory resolver in `core/harness/src/host/state_path.rs`
  (`$XDG_DATA_HOME/hue-lights/scheduler.json`, fallback
  `$HOME/.local/share/hue-lights/scheduler.json`, explicit error if neither is set). Pass the
  path and store setup into `HarnessOptions` from `host/mod.rs`; report open/lock failures as
  redacted `startup failed:` errors. Ensure the worker and owner lock stop in `Harness::shutdown`
  and no secret appears in store errors.
- [ ] P5.2 Update `core/harness/tests/host_test.rs`, `host_binary_test.rs`, and `e2e_test.rs`
  tool-count and name assertions from 28 to 31 model tools. Add hermetic e2e coverage using a
  temporary `XDG_DATA_HOME` and loopback bridge for `hue_set_at` create/list/cancel, store
  persistence, future-time cancellation without firing, and the unchanged lights-and-groups
  startup snapshot.
- [ ] P5.3 Update `core/tools/README.md` and `core/harness/README.md` for the three tools,
  trigger forms, store path/locking, caps/retention, drift/off/retry/missed semantics, bridge
  time authority, and list/detail behavior. Keep notification-delivery docs for Phase P8.
- [ ] P5.4 Verify:
  `bazel build //core/... --jobs=1` and
  `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P5.5 Review and log defects; commit locally.

### Phase P6: libharness generic idle external-message hook

- [ ] P6.1 In `/root/dev/harness`, add a trailing optional external-message callback pair to
  the public session ABI in `core/framework/include/libharness.h` and
  `core/framework/src/c_api.rs`: fetch the next pending frame and acknowledge delivery for a
  stable message ID. Define a bounded JSON frame shape containing a non-empty ID, source,
  synthetic kind, text, and metadata; reject malformed frames with a clear error. Keep the
  existing fields and `build_info_json`/`config_path` trailing ABI compatible.
- [ ] P6.2 Thread idle-message polling through the shared session runtime (`session.rs`,
  `input.rs`, `editor.rs`): poll before prompting and at the existing ~100 ms input waits for
  TTY editor and non-TTY/injected paths without requiring a user line; deliver one synthetic
  message per new model turn, oldest first from the host source; do not poll during an active
  turn; do not drain in one-shot mode. On successful turn completion call the acknowledge
  callback; on cancelled/failed turn leave the message pending for retry.
- [ ] P6.3 Represent the synthetic message distinctly in history/prompt rendering (additive
  origin/kind metadata and an explicit synthetic event label in the rendered prompt, not a
  normal user instruction), redact configured secrets before exposing content, and keep
  existing user/assistant/tool rendering unchanged. Document the hook contract in
  `core/framework/libharness/README.md` and `core/framework/README.md`.
- [ ] P6.4 Add tests in `core/framework/tests/c_api_test.rs`, `session_test.rs`, `input_test.rs`,
  and `editor_test.rs` for callback validation, idle delivery in injected and editor poll
  paths, one-per-turn ordering, metadata/label rendering, ack only on success, pending retry
  after failure, shutdown behavior, one-shot non-drain, and secret redaction.
- [ ] P6.5 Verify in `/root/dev/harness`:
  `bazel build //core/framework/... --jobs=1` and
  `bazel test //core/framework:c_api_test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:build_info_test --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P6.6 Review and log defects in the hue-lights and harness defect logs; commit locally in
  `/root/dev/harness`.

### Phase P7: libharness release and hue-lights pin update

- [ ] P7.1 In `/root/dev/harness`, follow the harness release workflow: finish the committed
  libharness change on clean `main` synced to all remotes, bootstrap `workspace_status` if
  needed, run `bazel run //:bump_version -- patch` to create the next annotated patch tag
  (expected next after `v0.3.32`; never reuse a published tag), then
  `bazel build --config=release --jobs=1 //:harness_opencode_arm64_deployment //:libharness_linux_aarch64_musl`
  and `bazel run --config=release --jobs=1 //:publish`.
- [ ] P7.2 Create/upload the matching GitHub release asset for the libharness archive under the
  pre-approved release decision, record the asset URL, size, SHA-256, archive header/binary
  hashes, tag, and tag commit in the harness README/AGENTS and defect log. Verify the archive
  is stripped, contains the new header declarations/symbols, and matches the published
  digest. Do not touch prior tags or assets.
- [ ] P7.3 In hue-lights, update `third_party/libharness/pin.json` to the new version, URL,
  asset name, and archive/binary/header SHA-256 values; update
  `third_party/README.md`, `AGENTS.md`, and `tools/smoke/libharness_smoke_test.rs` for the new
  version, commit, and new link symbol. Run the pin overlay/verification and smoke tests.
- [ ] P7.4 Verify in hue-lights:
  `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` and
  `bazel test //third_party:third_party_verification //third_party:verifier_test //third_party:pin_overlay_test //tools/smoke:libharness_smoke_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P7.5 Review and log defects in the hue-lights and harness defect logs; commit locally in
  hue-lights (no hue-lights push, tag, or release).

### Phase P8: Scheduler notification delivery through the libharness hook

- [ ] P8.1 Mirror the new libharness session-option callback fields in
  `core/harness/src/host/ffi.rs` and `core/harness/src/host/mod.rs`. Have the host feed the
  scheduler durable inbox's oldest pending notification as a synthetic frame, acknowledge only
  after a successful turn, keep failed notifications pending for retry, and redact secrets in
  both frame content and metadata.
- [ ] P8.2 Format scheduler terminal notifications with stable IDs and metadata (job ID, status,
  trigger/anchor, scheduled and completed UTC times, bridge time zone, per-target result
  summary, skipped/drift details, diagnostics) and persisted result references. Ensure one
  notification per terminal job, no duplicates after restart, and no normal-user wording.
- [ ] P8.3 Add host/e2e coverage with injected IO and the real harness binary using temporary
  data directories and loopback model fixtures: preloaded pending notification drains at idle,
  becomes a synthetic turn, acknowledges and disappears; a second pending item drains on the
  next idle turn; failed turn leaves it pending; `hue_list_scheduled` still shows terminal
  jobs; no notification interrupts an active turn.
- [ ] P8.4 Update `core/harness/README.md` and any relevant hue-lights docs for the notification
  contract, durable inbox path, synthetic message labeling, idle-only/REPL-only behavior, and
  ack/retry semantics.
- [ ] P8.5 Verify:
  `bazel build //core/harness/... --jobs=1` and
  `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //core/harness:scheduler_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [ ] P8.6 Review and log defects; commit locally.

### Phase P9: Final verification and defect audit

- [ ] P9.1 Run the full hue-lights gate:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`.
- [ ] P9.2 Run the full harness-repo gate in `/root/dev/harness`:
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`.
- [ ] P9.3 Audit the complete plan diff across both repositories for the acceptance tests,
  ownership/modes (`999:992`, directories `0770`, files `0660`), comment-free sources, no host
  tools in Bazel actions, README/AGENTS accuracy, synchronized run-local and repository plan
  copies, clean `git diff --check`, release provenance, and no open `Critical` or `High`
  defect.
- [ ] P9.4 Mark this plan complete (`status: complete`, phase 9) in both copies, log defects
  (`P9-NN` or `No defects found.`), and commit locally. No hue-lights push, tag, publish, or
  deploy.

## Notes

- 2026-12-28: Plan created after design grilling Q1-Q19. No implementation phase has started.

- 2026-12-28: Phase P1 complete (P1.1-P1.6). Verification: `bazel build //core/harness:harness_lib //core/harness:scheduler_test --jobs=1` passed; `bazel test //core/harness:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 3/3. Review found no code defects (no P1 defect entries); no open Critical or High defect. Phase P2 may proceed.
