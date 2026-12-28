---
status: complete
phase: 3
updated: 2026-12-28
---

# Implementation Plan — State log delta records

## Goal

Replace the state-update JSONL record format with replayable delta records so the log grows with the size of each state change rather than with the size of the entire bridge cache.

The finished work has these results:

- Each state-log record has the envelope `sequence`, `timestamp`, `action`, and `delta`. The `action` field is only the action type name string. Records no longer carry full `before`/`after` states, action payloads, `effects`, or `changed`.
- `delta` is a map-form object with `resources`, `state`, and `fetches` sections. Each changed entry carries `before` and/or `after`; a missing `before` means added and a missing `after` means removed.
- `delta.resources` stores the full `before`/`after` resource snapshot for each affected resource key (`type/id`). `delta.state` stores before/after values for changed `listener_status`, `seed_status`, and `seed_generation`. `delta.fetches` stores before/after fetch-status entries for affected resource keys.
- Dispatches whose delta is empty are not logged and do not consume a sequence number.
- Every harness session starts with a `session_started` record (`sequence: 1`, timestamp, action `"session_started"`, empty delta). Replay resets to the default empty `StoreState` on this record; the first emitted state delta in the session has `sequence: 2`. Sequence numbers reset per session and file order is authoritative.
- The delta is derived by diffing the store's `before` and `after` states, reusing the comparison needed to decide whether a dispatch changed state.
- No public replay helper or delta export is added. Tests use a small private replay helper that applies deltas in order and verifies the reconstructed state equals the live store.
- `core/harness/tests/store_test.rs`, `host_test.rs`, `host_binary_test.rs`, `e2e_test.rs`, and `core/harness/README.md` reflect the new format. No schema marker is added.

## Phase protocol

Every phase completes in one context window, runs in sequence, and ends only after all four responsibilities are complete:

1. **Implement** the phase tasks and focused tests.
2. **Verify** using the phase's exact Bazel commands and any stated manual or query checks. Fix failures before proceeding, or record an environment-blocked result with evidence.
3. **Review** the phase diff against the loaded philosophy skills and repository rules, including contract compatibility, error and secret handling, bounded state and buffers, comment-free sources, ownership and modes (`999:992`, directories `0770`, files `0660`), and no host tools in Bazel actions.
4. **Classify and log defects** in the phase's defect log. Use IDs `S<phase>-NN` for phases 1-3. Record an entry for every defect and write `No defects found.` when none are found. Each entry states severity (`Critical`, `High`, `Medium`, `Low`, or `Info`), category, status (`open`, `fixed`, `deferred`, or `blocked`), evidence, description, and resolution or next step. Open `Critical` or `High` defects block the next phase. Fixed defects with testable behavior get a regression test.

Defect logs, appended to and never rewritten:

- Repository log: `/root/dev/hue-lights/docs/defects/2026-12-26-hue-lights.md`
- Run-local mirror: `/root/dev/hue-lights/.ralph/20261228T012108Z-state-log-deltas/defects.md`

Git and repository rules:

- Commit locally in hue-lights at the end of each phase after review and defect logging.
- Do not push, tag, publish, or deploy in any phase. This plan needs no release.
- Never force-push and never rewrite existing history.
- Do not add a `WORKSPACE` file. Run no host `tar`, `unzip`, `patch`, `curl`, compiler, or package manager from Bazel actions.
- Keep all Starlark, Rust, Go, C, and header source files comment-free.
- Hermetic tests use committed fixtures and loopback mocks. Live-bridge tests are opt-in through environment variables and are not part of the default verify gate.
- Use `--jobs=1` for heavy Rust compilation or linking.
- Keep the run-local and repository plan copies synchronized: `.ralph/20261228T012108Z-state-log-deltas/implementation-plan.md` and `docs/plans/2026-12-28-state-log-deltas.md`.

## Context and Decisions

Settled by design grilling on 2026-12-28 (Q1-Q14), then confirmed by the user.

| Decision | Rationale | Source |
|----------|-----------|--------|
| Keep a per-dispatch record envelope and add `delta`; no full `before`/`after` states | Removes store-wide duplication while keeping a familiar record | Design grilling Q1 |
| Delta granularity is the full before/after snapshot for each affected resource; added resources carry only `after`, removed resources only `before` | Easy to inspect and replay; avoids field-level diff complexity | Design grilling Q2 |
| Delta covers `resources`, top-level state (`listener_status`, `seed_status`, `seed_generation`), and `fetches` | Non-resource state transitions must remain replayable | Design grilling Q3 |
| `action` is only the action type name string; no action payload and no `effects` | Action payloads duplicate the delta and do not help state replay | Design grilling Q4 |
| Initial session boundary is an explicit `session_started` reset record; each session starts from the default empty `StoreState` | Append-only files span fresh processes; replay must reset at session boundaries | Design grilling Q5 |
| Delta is derived by diffing `before` and `after` in the store or a dedicated internal delta module | No reducer API change; delta cannot drift from the actual transition | Design grilling Q6, Q8 |
| No schema marker is added | Requested by the user | Design grilling Q7 |
| Keep `sequence` and `timestamp`, drop `changed` | Empty delta already means unchanged; sequence and time aid diagnosis | Design grilling Q8 |
| Delta JSON uses per-section maps keyed by resource/field name with `before`/`after` presence semantics | Compact, deterministic via `BTreeMap`, straightforward to apply | Design grilling Q9 |
| Dispatches with an empty delta are skipped; sequence counts emitted records | Keeps replay log aligned with real state transitions | Design grilling Q10 |
| `session_started` is a normal record with `sequence: 1`, empty delta; first real delta is `sequence: 2`; sequence resets per session | Uniform envelope; replay resets on the action name | Design grilling Q11 |
| No public replay helper or public export; a private test-only helper applies deltas and verifies replay | Defers a replay tool/API until a real consumer exists | Design grilling Q12-Q14 |
| Rotation, size caps, opt-out, action-payload slimming, schema markers, and replay CLI are out of scope | Keep this change focused on the record format and its verification | Design grilling Q7, Q12-Q14 |

## Phases

### Phase S1: Delta record model, store emission, and replay tests

- [x] S1.1 In `core/harness/src/state_log.rs`, replace `StateUpdateRecord` with the new envelope (`sequence`, `timestamp`, `action` string, `delta`) and add internal delta types serializing as map-form `delta: {"resources": {...}, "state": {...}, "fetches": {...}}`. Resource and fetch entries use optional `before`/`after` (`before` absent means added, `after` absent means removed); state entries carry `before`/`after` values. Keep deterministic ordering, remove obsolete `before`/`after`/`effects`/`changed` fields and accessors, and keep the new delta types internal rather than adding public exports.
- [x] S1.2 Add a compact action type-name mapping for every `StoreAction` variant matching the current snake_case action names. Remove payload serialization from the record path; remove the `Serialize` implementation for `StoreAction` if no other code uses it.
- [x] S1.3 Add `Store::start_session` (or equivalent store-owned session start) that logs the `session_started` record with sequence 1, timestamp from the injected clock, action `"session_started"`, and empty delta, without a reducer transition. Call it from `Harness::start` after store creation and before `SeedStarted`, mapping a state-log error to the existing startup failure path. Ensure sequence numbers advance only for emitted records and reset per `Store` instance.
- [x] S1.4 Rewrite `Store::dispatch` to compute the delta by diffing `before` and `after` (in a small internal delta module or store helper), skipping logger calls and sequence increments when the delta is empty. Preserve the dispatch gate, state-lock release before logger I/O, effect execution order, reentrant dispatch behavior, and `StateLogError` propagation.
- [x] S1.5 Update `MemoryStateLogger` and `FileStateLogger` for the new record shape while preserving JSONL encoding, append mode, per-record flush, parent-directory creation, and secret redaction.
- [x] S1.6 Rewrite the state-log tests in `core/harness/tests/store_test.rs` for the new envelope and delta shape: resource add/update/remove snapshots, state field before/after changes, fetch entry add/remove/update, no-op skip, per-session sequence with a `session_started` first record, absence of old fields (`before`, `after`, `effects`, `changed`) and action payloads, secret redaction, and file logger append/flush. Add a private test-only replay helper that applies logged deltas in order to `StoreState`, resets to the default state on `session_started`, and tests that mid-stream and final reconstructed states match the live store.
- [x] S1.7 Verify: `bazel build //core/harness:harness_lib //core/harness:store_test --jobs=1` and `bazel test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`. Host/e2e state-log assertions are updated in Phase S2.
- [x] S1.8 Review and log defects (`S1-NN` or `No defects found.` with what was checked); commit locally.

### Phase S2: Host integration, end-to-end coverage, and documentation

- [x] S2.1 Update state-log assertions in `core/harness/tests/host_test.rs`, `host_binary_test.rs`, and `e2e_test.rs` for the new record shape: `action` is a string, records have no `changed` or old fields, sequence starts at 1 with `session_started` and counts emitted records, and logs contain delta entries for seed/event transitions. Keep action-name wait checks and secret-free log assertions working.
- [x] S2.2 Confirm the host startup path emits `session_started` before the seed in both REPL and one-shot modes and surfaces a state-log open/write failure as a startup failure; adjust or add host tests for those behaviors. Ensure failure of the marker write is not swallowed.
- [x] S2.3 Extend the private store replay test coverage with a multi-session reset scenario (two store sessions in one file or replay sequence resetting on `session_started`) and a no-op interleaved scenario if Phase S1 did not already cover them. Keep the helper test-only and unexported.
- [x] S2.4 Update the `State-update JSONL log` section and record-field table in `core/harness/README.md` for the new envelope, delta map shape and presence semantics, `session_started`, skipped no-ops, per-session sequence, and removal of `before`/`after`/`effects`/`changed` and action payloads.
- [x] S2.5 Verify: `bazel build //core/harness/... --jobs=1` and `bazel test //core/harness:store_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors`.
- [x] S2.6 Review and log defects (`S2-NN` or `No defects found.` with what was checked); commit locally.

### Phase S3: Final verification and defect audit

- [x] S3.1 Run the full hue-lights gate: bootstrap `bazel build --workspace_status_command=/bin/true //third_party/workspace-tools:workspace_status --jobs=1` once if needed, then `bazel build //... --jobs=1`, `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors`, and `bazel run //tools:verify --jobs=1`. Record any environment-blocked result with evidence rather than masking it.
- [x] S3.2 Audit the complete diff: comment-free sources, ownership/modes (`999:992`, directories `0770`, files `0660`), no unrelated edits, no public replay/delta export, README current, run-local and repository plan copies synchronized, `git diff --check` clean, and no open Critical or High defect.
- [x] S3.3 Update plan status in the run-local `implementation-plan.md` and `docs/plans/2026-12-28-state-log-deltas.md`; log `S3-NN` (`No defects found.` if none); commit locally; report completion.

## Notes

- 2026-12-28: Plan created from design grilling Q1-Q14. No implementation changes have been made.
- Option two (rotation, retention, opt-out) is a separate future change and is not part of this plan.
- The state log remains append-only with per-record flush and secret redaction; only the record payload shape and emitted-record selection change.
- 2026-12-28: Phase S1 complete (S1.1-S1.8). Verification: `bazel build //core/harness:harness_lib //core/harness:store_test --jobs=1` passed; `bazel test //core/harness:store_test //core/harness:backend_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 4/4. Review found no defects; no open Critical or High defect.
- 2026-12-28: Phase S2 complete (S2.1-S2.6). Host/e2e state-log assertions now validate the envelope, per-session sequence, and seed/event/fetch deltas, and cover `session_started` before the seed in one-shot and REPL modes plus startup failure on marker write (`/dev/full`). Phase S1's store tests already covered multi-session replay reset and interleaved no-op skipping, so S2.3 required no test change. Verification: `bazel build //core/harness/... --jobs=1` passed; `bazel test //core/harness:store_test //core/harness:host_test //core/harness:host_binary_test //core/harness:e2e_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors` passed 6/6. Review found no defects; no open Critical or High defect.
- 2026-12-28: Phase S3 complete (S3.1-S3.3). Full gate: `bazel build //... --jobs=1` passed (252 targets, 931 actions); `bazel test //third_party/... //core/... //tools/... --jobs=1 --nocache_test_results --test_output=errors` passed 124/124; `bazel run //tools:verify --jobs=1` passed 124/124. Audit checked comment-free sources, ownership/modes `999:992`, directories `0770`, files `0660`, no unrelated edits, no public replay or delta export, current README, synchronized plan copies, and clean `git diff --check`. Review found no defects; no open Critical or High defect. Plan complete.
