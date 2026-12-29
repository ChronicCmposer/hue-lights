---
status: complete
phase: 8
updated: 2026-12-29
---

# Implementation Plan — Mid-turn scheduler notifications, steer batching, and configurable color

## Goal

Make scheduler terminal notifications visible in stdout and actionable by the model during a
running turn, using the OpenCode 2.6.7 inbox/steer model, and make notification text color
configurable through the shared chat color settings.

- Scheduler notifications are inspected at the top of every agent loop iteration, before context
  projection and the next model request. They are never printed on scheduler arrival and never
  interrupt an in-flight model stream or tool call.
- All pending notifications at a safe step boundary are promoted together, oldest first, as a
  batch. Each notification stays a distinct `SyntheticEvent`/synthetic message with its own ID,
  text, and metadata; the next model step sees the whole batch in one request.
- A notification batch is promoted into the active turn (`steer` semantics). A pending user prompt
  and pending notifications at an idle boundary share the same model step.
- Before the model step that includes a batch, each notification prints as a two-line block:
  `[notification] <redacted frame text> · <completed_at UTC>` followed by the compact full
  synthetic frame JSON. The block uses `notificationColor`.
- `notificationColor` is a fifth shared color field in the libharness `CommonConfig`, default
  `#ffffff`, validated as `#RRGGBB`, mapped to `StyleRole::Notification`, and applied to the whole
  notification block only when the shared renderer has ANSI enabled. Non-TTY/plain output stays
  unstyled.
- Notification display is interactive-REPL only (TTY editor and non-TTY stdin). One-shot mode
  never polls or displays external notifications.
- A batch is acknowledged only after the model step that first includes its injected synthetic
  messages completes successfully. If that step fails, the injected messages stay in history and
  are tracked as delivered-but-unacknowledged: they are not re-injected, polling continues, and
  the next successful model step acknowledges them.
- The change is layered: libharness owns the safe step hook, batch promotion, history retention,
  notice rendering, color field/theme role, and acknowledgement timing; hue-lights supplies the
  redacted synthetic frame content through the existing external-message callback and performs
  the durable scheduler-inbox acknowledgement. No new exported C link symbol is required.
- A new libharness release (`v0.3.38`) is produced and pinned into hue-lights. This release and the
  dependency bump are approved by the user as part of this plan (grilling Q21). No hue-lights
  release is authorized by this plan.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four
responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix
   failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules,
   including contract compatibility, error and secret handling, bounded state and buffers,
   comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and
   no host tools in Bazel actions.
4. **Classify and log defects** in the phase defect log. Use IDs `P<phase>-NN`. Record an entry for
   every defect and write `No defects found.` when none are found. Each entry states severity
   (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`,
   `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical`
   or `High` defects block the next phase. Fixed defects with testable behavior get a regression
   test.

Defect logs, appended to and never rewritten:

- Run-local mirror for all phases: `/root/dev/hue-lights/.ralph/20261229T065854Z-notification-steer-display-and-color/defects.md`
- Harness repository log for Phases P1-P4: `/root/dev/harness/docs/defects/2026-12-26-libharness.md`
- Hue-lights repository log for Phases P5-P8: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`

Git and repository rules:

- Harness work happens in a clean worktree `/root/dev/harness-wake` created from tag
  `v0.3.37` (commit `60a5520400b6a38ddfd5d3aa1d537f0e2c1db3b9`), not in the unrelated dirty
  `/root/dev/harness` checkout. Commit locally in that worktree at the end of each phase after
  review and defect logging.
- Hue-lights work happens in `/root/dev/hue-lights`; commit locally there at the end of each phase
  after review and defect logging.
- In Phase P4 only, follow the harness release workflow to bump, tag, push, and publish
  `libharness v0.3.38`; this is the sole pre-approved push/tag/publish action in this plan. Never
  force-push and never rewrite existing history or reuse a published tag.
- Do not push, tag, publish, or deploy hue-lights in any phase.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package
  manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through
  environment variables and are not part of the default verify gate.
- Use `--jobs=1` for heavy Rust compilation or linking.
- Keep the run-local and repository plan copies synchronized:
  `/root/dev/hue-lights/.ralph/20261229T065854Z-notification-steer-display-and-color/implementation-plan.md`
  and `/root/dev/hue-lights/docs/plans/2026-12-29-notification-steer-display-and-color.md`.

## Context and Decisions

Settled by design grilling on 2026-12-29 (Q1-Q21), then confirmed by the user. OpenCode behavior
was checked against the v2.6.7 source tree (tag commit
`e78283a2217c8c7501c5b45a4687ab1781f8e8c2`), not the binary.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Notifications are checked at the top of each agent loop iteration, before context projection and the next model request | This is the safe point after model/tool output has finished and before the next request | Q1, Q5, Q16 |
| A notification becomes visible when it is popped for processing, not when the scheduler admits it | The notice reflects processing, not background arrival | Q2 |
| At a safe point, dequeue all pending notifications oldest-first into one batch; each stays its own synthetic message; one model step/request sees them all | Matches OpenCode 2.6.7 `steer` batching: `inbox.plan` promotes all leading steered prompts together | Q9, Q11; OpenCode `specs/v2/session.md:18-21`, `packages/core/src/session/inbox.ts:567-579`, `runner/to-llm-message.ts:383-384` |
| Pending user prompt and pending notifications at an idle boundary share the same model step | Matches OpenCode steer promotion and avoids an extra round trip | Q19 |
| Notifications are promoted into the active turn (`steer`) rather than deferred to a later synthetic turn | Exact OpenCode steer semantics; active turn continues with the injected messages | Q16 |
| Show banner `[notification] <frame text> · <completed_at UTC>`, then the compact full frame JSON as the next line | Concise banner plus exact model-frame parity in one predictable block | Q14, Q15 |
| Whole notification block uses shared `notificationColor`, default `#ffffff`, `#RRGGBB`, mapped to `StyleRole::Notification`; ANSI only | Matches the four existing shared chat color fields and keeps plain output unstyled | Q13 |
| Interactive REPL only (TTY editor and non-TTY stdin); one-shot polling behavior unchanged | Matches where synthetic messages already exist and avoids changing one-shot semantics | Q7 |
| Acknowledge a batch only after the model step that first includes its messages completes successfully | Preserves hue's durable delivery guarantee without losing the batched step behavior | Q12, Q17 |
| On a failed step, keep injected messages in history, mark them delivered-but-unacknowledged, do not re-inject, keep polling, and acknowledge on the next successful step | Avoids duplicate injections and repeated-failure loops while retaining durable acknowledgement | Q18, Q20 |
| libharness owns the step hook, batch promotion, history retention, rendering, color role, and acknowledgement timing; hue-lights supplies redacted frame content and durable ack | Only libharness knows safe boundaries and renderer/prompt state; scheduler durability stays in hue-lights | Q8 |
| OpenCode consumes inbox rows at promotion; hue keeps acknowledgement after success | Preserves scheduler notification durability across failed turns, as explicitly chosen | Q12 |
| No new exported C link symbol is required; existing external-message callbacks carry redacted frame content, and hue-lights tracks injected IDs in memory | Keeps the pinned ABI stable while adding batch/steer behavior; libharness formats the approved banner from the redacted event text and `completed_at` metadata | Q8, Q21 |
| New libharness release `v0.3.38` and hue-lights pin update are approved | Required because the behavior and shared color field live in the pinned libharness | Q21 |

## Acceptance Tests

| Acceptance test | Phase |
|-----------------|-------|
| 1. `notificationColor` accepts/defaults to `#ffffff`, rejects invalid values, round-trips through config JSON, and maps to ANSI output for the whole notification block; plain output is unstyled | P1 |
| 2. Three pending notifications at a safe point render three banner+frame blocks oldest-first and appear as three separate synthetic messages in one model step/request | P2, P6, P7 |
| 3. Notifications arriving mid-turn are injected at the next safe step boundary; in-flight model/tool output is not interrupted or corrupted | P2, P3, P7 |
| 4. A pending user prompt and pending notifications at an idle boundary share one model step | P3, P7 |
| 5. A batch is acknowledged only after its including step succeeds; on failure messages remain in history, are not re-injected, polling continues, and the next successful step acknowledges them | P2, P3, P6, P7 |
| 6. Interactive TTY and non-TTY REPL paths display notifications; one-shot mode never polls or displays them | P3, P7 |
| 7. `libharness v0.3.38` archives have recorded hashes, hue-lights pins that release, and the smoke test links the new surface | P4, P5 |
| 8. Hue-lights host returns each pending notification once per process until acknowledged, keeps the wake/pending hint correct, and acknowledges the whole batch on success | P6 |
| 9. Full harness and hue-lights verification gates pass and no open Critical or High defect remains | P4, P8 |

## Phases

### Phase P1: Harness shared notification color and renderer block

- [x] P1.1 Extend the libharness shared configuration in `core/framework/src/config_file.rs`:
  add `notification_color` to `CommonConfig` and `ColorSettings`, default constant
  `DEFAULT_NOTIFICATION_COLOR = "#ffffff"`, `notificationColor` parsing, validation,
  serialization, and `COMMON_CONFIG_FIELDS` membership. Update
  `core/harness_cli/src/config.rs` so CLI config carries and serializes the new field while
  preserving existing config compatibility (absent field defaults to `#ffffff`).
- [x] P1.2 Add `StyleRole::Notification` and the `Theme` notification color in
  `core/framework/src/theme.rs`; map it to `notificationColor`. Add a renderer operation in
  `core/framework/src/render.rs` for a notification block that writes the banner line and compact
  frame line as one section with `StyleRole::Notification`, preserving blank-line/section
  behavior and plain non-TTY output.
- [x] P1.3 Update framework and CLI tests (`config_file_test.rs`, `theme_test.rs`,
  `render_test.rs`, `c_api_test.rs`, `session_test.rs` where color fixtures are enumerated, and
  `core/harness_cli/src/config.rs` tests) for defaulting, validation, round-trip, ANSI styled
  block, and plain block output. Update `core/framework/README.md` if it documents the shared
  color fields.
- [x] P1.4 Verify:
  `bazel build //core/framework:framework_core //core/framework:framework_session //core/framework:framework //core/harness_cli/... --jobs=1` and
  `bazel test //core/framework:config_file_test //core/framework:theme_test //core/framework:render_test //core/framework:c_api_test //core/framework:session_test //core/harness_cli:config_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P1.5 Review the diff, classify and log defects (`P1-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/harness-wake`.

### Phase P2: Harness agent step hook, batch promotion, display, and ack lifecycle

- [x] P2.1 Extend the framework agent loop with a step-boundary notification hook that runs at the
  top of every iteration before cancellation/projection/model request. The hook must pull all
  currently pending external notifications in one batch (oldest-first as supplied by the
  provider), render each notification block through the shared renderer, and inject each event as
  its own synthetic message at the next model step. Do not render or inject on scheduler arrival
  and do not interrupt an in-flight stream or tool call.
- [x] P2.2 Update the conversation history/projection model so injected synthetic messages at a
  step boundary are valid alongside an active user turn and multiple consecutive synthetic
  messages, and so a failed turn retains injected synthetic messages instead of rolling them back
  with the normal turn snapshot. Keep ordinary user-turn rollback behavior unchanged where no
  injected notifications exist.
- [x] P2.3 Track delivered-but-unacknowledged notification IDs in the session. Acknowledge every
  ID in a batch only after the model step that first includes those messages completes
  successfully. On step failure, retain the messages in history, do not re-inject them on retry or
  a later turn, continue polling normally, and acknowledge those IDs on the next successful model
  step that includes them. Preserve existing redaction and acknowledgement-error handling. Add
  tests for batch order, one-request batching, mid-turn injection, history retention, no duplicate
  injection, ack-on-success, ack-after-failure recovery, and provider error handling.
- [x] P2.4 Verify:
  `bazel build //core/framework/... --jobs=1` and
  `bazel test //core/framework:agent_test //core/framework:session_test //core/framework:types_test //core/framework:render_test //core/framework:redaction_test //core/framework:contracts_test //core/framework:parallel_test --jobs=1 --nocache_test_results --test_output=errors`
  (adjust only if a listed target name is not present; record the exact command run).
- [x] P2.5 Review the diff, classify and log defects (`P2-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/harness-wake`.

### Phase P3: Harness REPL/idle integration, scope, and callback compatibility

- [x] P3.1 Change the REPL idle path so external notifications are no longer consumed one at a
  time through `run_external_turn` as separate pre-printed turns. At an idle wake with
  notifications, start a turn that promotes the whole batch at its first step; when a user line
  and pending notifications are both available at an idle boundary, include the notifications in
  that same user turn's first model step. Ensure the wake descriptor and existing
  `external_message_next`/`external_message_ack` callbacks remain compatible, including callback
  errors and ack failures.
- [x] P3.2 Ensure the step hook is active only for interactive REPL execution (TTY editor and
  non-TTY stdin). One-shot mode must not poll, display, inject, or acknowledge external
  notifications. Keep injected/tool-input/tests behavior deterministic and verify the existing
  idle-wake behavior still blocks without polling.
- [x] P3.3 Update session, input, editor, C API, and CLI tests for: idle notification-only batch,
  user-prompt plus notification batch, mid-turn arrival display before next step, TTY and non-TTY
  paths, one-shot no-polling behavior, and callback errors. Update libharness README/CLI docs
  that describe external messages and shared color fields.
- [x] P3.4 Verify:
  `bazel build //core/framework/... //core/harness_cli/... --jobs=1` and
  `bazel test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:c_api_test //core/framework:render_test //core/harness_cli:cli_test //core/harness_cli:config_test //core/harness_cli:session_test //core/harness_cli:e2e_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P3.5 Review the diff, classify and log defects (`P3-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/harness-wake`.

### Phase P4: Harness full verification and libharness v0.3.38 release

- [x] P4.1 Sync the harness release branch before verification: fetch `github` and `origin`,
  fast-forward or merge any commits already on `github/main` into local `main` without dropping
  prior harness history or P1-P3 commits, resolve conflicts preserving both sides, and push the
  synced `main` only as part of the P4 release workflow. Then run the complete harness verification
  gate after all P1-P3 changes and the sync are committed: materialize the workspace-status tool with
  `bazel build --remote_download_outputs=all --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`,
  then `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`. Fix any failures before release.
- [x] P4.2 Follow the harness release workflow in `/root/dev/harness-wake`: run
  `bazel run //:bump_version -- patch` to create `v0.3.38`, build
  `//:libharness_linux_aarch64_musl` and `//:harness_opencode_arm64_deployment` with
  `--config=release --jobs=1`, run `bazel run --config=release --jobs=1 //:publish`, publish the
  GitHub release asset(s), and verify the archive and embedded `lib/libharness.a` and
  `include/libharness.h` SHA-256 values. Record the tag commit, asset URL, sizes, and hashes in
  the phase report and defect log evidence.
- [x] P4.3 Review release artifacts and repository state; classify and log defects (`P4-NN` or
  `No defects found.`) in both defect logs; commit any local release documentation updates and
  leave the release tag/push exactly as required by the harness release workflow.
- [x] P4.4 Verify the release unit tests and smoke tests remain green after any release metadata
  changes, and record the exact release commands/results in the run-local plan and defects notes.

### Phase P5: Hue-lights pin update to libharness v0.3.38 and ABI/smoke adaptation

- [x] P5.1 Update `third_party/libharness/pin.json` to `0.3.38` with the P4 verified archive,
  `libharness.a`, and header hashes/URLs; update `AGENTS.md`, `third_party/README.md`, and
  `docs/plans/2026-12-29-notification-steer-display-and-color.md` pin records. Update
  `tools/smoke/libharness_smoke_test.rs` for any surface or configuration expectation changed by
  the new release (including `notificationColor` where applicable).
- [x] P5.2 Adapt `core/harness/src/host/ffi.rs` and any minimal compile-only host code to the
  v0.3.38 headers/behavior. Do not yet change hue-lights notification batching/ack semantics;
  preserve existing callback registration and wake behavior so P6 has a clean behavioral diff.
- [x] P5.3 Verify:
  `bazel build //core/harness/... //tools/smoke:libharness_smoke_test --jobs=1` and
  `bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P5.4 Review the diff, classify and log defects (`P5-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/hue-lights`.

### Phase P6: Hue-lights host notification inbox batching, display data, and ack lifecycle

- [x] P6.1 Extend `core/harness/src/notification_inbox.rs` and the host callback path so each
  pending scheduler notification is returned by the existing external-message callback at most
  once per process until acknowledged. Fetch all pending notifications for a batch in oldest-first
  order, keep the pending-notification hint and wake fd correct for newly admitted notices, and
  clear injected tracking on successful acknowledgement and state teardown. Preserve durable
  redaction of the full synthetic frame and its metadata.
- [x] P6.2 Make the host acknowledgement callback accept each batch ID independently and update
  the scheduler store only for acknowledged IDs; a failed or partially failed acknowledgement must
  surface through the existing libharness error path without losing pending notifications. Add
  unit tests for oldest-first batching, injected-once tracking, ack clearing, wake/hint refresh,
  malformed/redacted frames, and acknowledgement errors.
- [x] P6.3 Update `core/harness/src/host/notifications.rs` helpers/tests so the full compact frame
  and the information needed for the libharness banner (`text` and `completed_at` metadata) remain
  redacted and available. Update `core/harness/README.md` and host test fixtures for the new
  notification color/config and batch behavior.
- [x] P6.4 Verify:
  `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` and
  `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:scheduler_worker_test //core/harness:startup_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P6.5 Review the diff, classify and log defects (`P6-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/hue-lights`.

### Phase P7: Hue-lights end-to-end coverage and documentation

- [x] P7.1 Extend the hue-lights harness end-to-end tests with committed fixtures/loopback mocks
  to cover: three pending notifications displayed as three banner+compact-frame blocks in
  oldest-first order and delivered as separate synthetic messages in one model step; mid-turn
  arrival printed and injected at the next safe step without corrupting output; pending user
  prompt plus notifications sharing one step; ack-on-step-success; failed-step retention with no
  duplicate injection and acknowledgement on the next successful step; one-shot no-display
  behavior; non-TTY plain output; and `notificationColor` ANSI configuration through the shared
  config JSON.
- [x] P7.2 Update `core/harness/README.md`, `core/scheduler/README.md` if affected, and any
  shared configuration tables to document `notificationColor` and notification display behavior.
  Keep the plan and defect logs synchronized.
- [x] P7.3 Verify:
  `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` and
  `bazel test //core/harness:e2e_test //core/harness:host_binary_test //core/harness:host_test //core/harness:scheduler_worker_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors`.
- [x] P7.4 Review the diff, classify and log defects (`P7-NN` or `No defects found.`) in both
  defect logs, and commit locally in `/root/dev/hue-lights`.

### Phase P8: Hue-lights full verification, defect audit, and plan close

- [x] P8.1 Run the complete hue-lights verification gate after P5-P7:
  `bazel build --remote_download_outputs=all --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`,
  `bazel build //... --jobs=1`,
  `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`,
  and `bazel run //tools:verify --jobs=1`. Record exact results.
- [x] P8.2 Audit all changed files for ownership `999:992`, directories `0770`, files `0660`,
  comment-free source rules, synchronized plan copies, and complete defect-log history. Verify
  no unauthorized hue-lights push/tag/publish occurred.
- [x] P8.3 Review final diff and classify/log defects (`P8-NN` or `No defects found.`); if the
  release and dependency bump are complete and all acceptance tests pass, mark this plan
  `status: complete` and commit locally in `/root/dev/hue-lights`. Do not release hue-lights.

## Notes

- 2026-12-29: Phase P1 complete (P1.1-P1.5). `notificationColor` is now a fifth shared color field in `framework_core` and `harness_cli` (`#ffffff` default, `#RRGGBB` validation with field name, absent-field default compatibility, round-trip serialization, `COMMON_CONFIG_FIELDS` membership, and all CLI config conversions), with `StyleRole::Notification`, the `Theme` notification color mapping, and a `Renderer::notification` section-framed block that renders the `[notification] <text> · <completed_at>` banner and compact frame line under the notification color with unchanged blank-line behavior and unstyled plain output. Verification: `bazel build //core/framework:framework_core //core/framework:framework_session //core/framework:framework //core/harness_cli/... --jobs=1` passed; `bazel test //core/framework:config_file_test //core/framework:theme_test //core/framework:render_test //core/framework:c_api_test //core/framework:session_test //core/harness_cli:config_test --jobs=1 --nocache_test_results --test_output=errors` passed 6/6. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/harness-wake` at `84f8fd9`; Phase P2 may proceed.
- 2026-12-29: Phase P2 complete (P2.1-P2.5). The framework agent loop now polls pending notifications at each step boundary into one oldest-first batch, renders each through the observer notification hook, injects each as its own synthetic message before the next projection/model request, retains injected messages on failed turns without re-injection, and acknowledges each delivered batch ID only after the including step succeeds with retry after partial or failed acknowledgement. The session notification source redacts events and errors while preserving original ack IDs and buffering partial batches, and the history/projection model supports active-turn and retained synthetic injections with unchanged ordinary rollback. Verification: `bazel build //core/framework/... --jobs=1` passed (41 targets); `bazel test //core/framework:agent_test //core/framework:session_test //core/framework:types_test //core/framework:render_test //core/framework:redaction_test //core/framework:contracts_test //core/framework:parallel_test --jobs=1 --nocache_test_results --test_output=errors` passed 7/7. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/harness-wake`; Phase P3 may proceed.
- 2026-12-29: Phase P3 complete (P3.1-P3.5). The REPL idle path now installs the shared agent step hook only for interactive REPL (TTY editor and non-TTY stdin), removes the old per-turn external-turn pre-poll path, batches pending notifications into the first step of an idle notification turn or a shared user-prompt turn, prefers ready stdin over wake polling, and disables polling/display/injection/acknowledgement/wake binding in one-shot mode. Wake descriptors and `external_message_next`/`external_message_ack` callbacks stay compatible, including provider/ack errors and partial batches. Docs describe batching, interactive-only scope, acknowledgement timing, banners/color, and wake behavior. Verification: `bazel build //core/framework/... //core/harness_cli/... --jobs=1` passed; `bazel test //core/framework:session_test //core/framework:input_test //core/framework:editor_test //core/framework:c_api_test //core/framework:render_test //core/harness_cli:cli_test //core/harness_cli:config_test //core/harness_cli:session_test //core/harness_cli:e2e_test --jobs=1 --nocache_test_results --test_output=errors` passed 9/9; additional `//core/framework:agent_test` passed. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/harness-wake` at `db87d10`; Phase P4 may proceed.
- 2026-12-29: Phase P4 complete (P4.1-P4.4). Synced `main` by merging `github/main` (`14315f4`, P18-P21) into local `main` at clean merge commit `86bd41684f2527d065a7dcd8245d7c1d41f70f36` without dropping P1-P3, pushed synced `main` to `github` and `origin`, and passed the full Harness gate: `bazel build --remote_download_outputs=all --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1`; `bazel build //... --jobs=1` (133 actions after shutting down an idle `/root/dev/harness` Bazel server to avoid an OOM-killed link); `bazel test //third_party/... //core/... //tools/... //deploy/... //plugins/... --jobs=1 --nocache_test_results --test_output=errors` (250/250 passed); `bazel run //tools:verify --jobs=1` (248/248 passed). Released `libharness v0.3.38`: `bazel run //:bump_version -- patch` created and pushed annotated tag `v0.3.38` at `86bd41684f2527d065a7dcd8245d7c1d41f70f36`; `bazel build --config=release --jobs=1 //:libharness_linux_aarch64_musl //:harness_opencode_arm64_deployment` and `bazel run --config=release --jobs=1 //:publish` passed after bootstrapping release-config `workspace_status`; published `/root/Downloads/libharness-linux-aarch64-musl-v0.3.38.tar.gz` (17,385,918 bytes, SHA-256 `df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`) and `/root/Downloads/harness-opencode-arm64-deployment-v0.3.38.tar.gz` (274,872,211 bytes, SHA-256 `03bda4c243c10927c5d888886324fdbdc5b3873ef43e4e721cc63d33808828a1`). Extracted archive: `BUILD-INFO.txt` `GIT_TAG=v0.3.38`/`GIT_COMMIT=86bd41684f2527d065a7dcd8245d7c1d41f70f36`, `lib/libharness.a` (56,028,208 bytes, SHA-256 `fe95bd729101160e6e6eac793adc8a4e7ed1351950acb9d590c836071727cf46`), `include/libharness.h` (4,111 bytes, SHA-256 `fac35b233c72734408fcb003c54a709b5445b0817e1de6a149e4a7e3c872c06c`, unchanged ABI), `README.md` (16,737 bytes, SHA-256 `cef54df1bdacef41517a5bbe9668a96ddf5b1ebac227e757cd1ca232bfdebd75`). GitHub release `https://github.com/ChronicCmposer/harness/releases/tag/v0.3.38` asset `libharness-linux-aarch64-musl-v0.3.38.tar.gz` matches size 17,385,918 bytes and digest `sha256:df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`. Updated `README.md` release provenance to `v0.3.38` (P4-03 Low fixed) and logged P4-01/P4-02 Info fixed environment notes (OOM-killed link and release-config `workspace_status` bootstrap). Post-release verification: `bazel test //tools/dot-opencode/... //tools/bump_version:bump_version_test //tools/libharness_archive:archive_test //core/framework:build_info_test //core/framework:c_api_test //core/framework:session_test //core/framework:config_file_test --jobs=1 --nocache_test_results --test_output=errors` passed 9/9; `bazel run //tools:verify --jobs=1` passed 248/248. Review: P4-01 Info fixed, P4-02 Info fixed, P4-03 Low fixed; no open Critical or High defect; release docs committed locally in `/root/dev/harness-wake`; Phase P5 may proceed.

- 2026-12-29: Phase P5 complete (P5.1-P5.4). Updated `third_party/libharness/pin.json` to `0.3.38` with archive SHA-256 `df979c35f8aa4b1d8e6ea37a2e29f44d48e4d3146a53500787417ad919c1b70b`, `lib/libharness.a` SHA-256 `fe95bd729101160e6e6eac793adc8a4e7ed1351950acb9d590c836071727cf46`, and unchanged `include/libharness.h` SHA-256 `fac35b233c72734408fcb003c54a709b5445b0817e1de6a149e4a7e3c872c06c`; updated the `AGENTS.md` provenance and shared-color record (five fields including `notificationColor`) and the `third_party/README.md` pin record. `include/libharness.h` is byte-identical to v0.3.37 (`LibharnessSessionOptions` and callback ABI unchanged), so `core/harness/src/host/ffi.rs` needed no adaptation and callback registration and wake behavior are preserved unchanged for P6. Extended `tools/smoke/libharness_smoke_test.rs` for pinned version `0.3.38`/commit `86bd41684f2527d065a7dcd8245d7c1d41f70f36` and added `libharness_config_load` checks accepting `notificationColor` and rejecting `#12345`. Verification: `bazel build //core/harness/... //tools/smoke:libharness_smoke_test --jobs=1` passed (14 targets, 3,991 actions after bootstrapping `workspace_status`); `bazel test //tools/smoke:libharness_smoke_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1; `bazel test //third_party:third_party_verification //third_party:verifier_test --jobs=1 --nocache_test_results --test_output=errors` passed 89/89. Review: P5-01 Info fixed environment note; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P6 may proceed.

- 2026-12-29: Phase P6 complete (P6.1-P6.5). `SchedulerInbox` now returns pending notifications oldest-first and tracks injected IDs in memory so each pending notification is returned by the existing external-message callback at most once per process until acknowledged, clearing tracking on successful acknowledgement and notification-state teardown; `pending_batch`/`next_pending` cover oldest-first batching and the host callback preserves the pending hint, wake fd refresh for newly admitted notices, and redacted synthetic frames. The host acknowledgement callback acknowledges each batch ID independently, updates the scheduler store only for acknowledged IDs, surfaces failures through libharness without losing pending notifications, and keeps banner `text` and `completed_at` metadata redacted and available. `core/harness/README.md` documents `notificationColor` and the batch/ack lifecycle. Verification: `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` passed (15 targets); `bazel test //core/harness:host_test //core/harness:host_binary_test //core/harness:scheduler_worker_test //core/harness:startup_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5; `bazel test //core/harness:notifications_test --jobs=1 --nocache_test_results --test_output=errors` passed 1/1. Review found no defects; no open Critical or High defect; Phase P7 may proceed.

- 2026-12-29: Phase P7 complete (P7.1-P7.4). Extended `core/harness/tests/e2e_test.rs` with loopback-model and loopback-Hue coverage for three pending notifications rendered as three banner+compact-frame blocks oldest-first and injected as separate synthetic messages in one plain non-TTY step, mid-turn notification arrival displayed and injected at the next safe step without output corruption, a pending user prompt sharing one model step with notifications, failed-step retention with no duplicate injection and acknowledgement on the next successful step, one-shot no-display and no-ack behavior, and `notificationColor` ANSI block output through the shared config JSON on a PTY; updated the existing notification e2e input from `/quit` to EOF so notification polling runs before exit. Updated `core/harness/README.md` verification coverage and `core/scheduler/README.md` notification delivery documentation. Verification: `bazel build //core/harness/... //core/scheduler:scheduler --jobs=1` passed (15 targets); `bazel test //core/harness:e2e_test //core/harness:host_binary_test //core/harness:host_test //core/harness:scheduler_worker_test //core/scheduler:scheduler_test --jobs=1 --nocache_test_results --test_output=errors` passed 5/5. Review found no defects; no open Critical or High defect; committed locally in `/root/dev/hue-lights`; Phase P8 may proceed.

- 2026-12-29: Phase P8 complete (P8.1-P8.3). Full hue-lights verification gate passed: `bazel build --remote_download_outputs=all --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` (1 target up-to-date); `bazel build //... --jobs=1` passed (257 targets, 5,159 actions); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 128/128; `bazel run //tools:verify --jobs=1` passed 128/128. Audit of all P5-P7 changed files and phase records confirmed owner:group `999:992`, directories `0770`, files `0660`, comment-free sources (`tools/lint/c:no_comments` and `tools/lint/starlark:no_comments` passed), synchronized plan copies, and complete defect-log history P1-P8; `git describe` is `v0.1.9-3-g6fd4f4e` with no new tag, `origin/main` and `github/main` remain at `e287044`, and no hue-lights push, tag, publish, or release occurred. Review found no defects; plan marked `status: complete`; committed locally in `/root/dev/hue-lights`. All acceptance tests 1-9 pass; no open Critical or High defect.
