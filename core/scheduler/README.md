# core/scheduler

`hue_scheduler` is the standalone durable scheduled-write engine for
hue-lights. It owns the versioned scheduler model, JSON store and file locks,
control plane, and runtime-agnostic execution engine. It depends on `libhue`
data types plus `serde`, `serde_json`, and `libc`; it does not depend on
`core/tools` or `core/harness`, performs no bridge I/O, creates no threads, and
reads no wall clock of its own. All bridge access, time, sleeping, and target
operations are injected through the traits in `host.rs`.

## Public API

| Item | Role |
| --- | --- |
| `SchedulerStore`, `SchedulerOwnerLock`, `scheduler_store_lock_path`, `scheduler_owner_lock_path` | Durable store access, short read-modify-write store lock, and non-blocking exclusive owner lock |
| `SchedulerData`, `NewJob`, `ScheduledJob`, `WriteSpec`, `TargetWriteSpec`, `TargetSpec`, `TargetKind` | Versioned persisted job model and validated write specifications |
| `Trigger`, `TriggerSelection`, `OnDrift`, `DriftTolerance`, `JobOptions`, `Baseline`, `ScheduledJobOrigin`, `TerminalResult`, `TerminalStatus`, `JobStatus` | Trigger selection and validation, drift policy, optional scheduled-job origin metadata, job snapshots, and terminal outcomes |
| `SchedulerControl`, `CreateScheduledRequest`, `ListScheduledRequest`, `CancelScheduledRequest`, `CreateScheduledResult`, `ListScheduledResult`, `CancelScheduledResult`, `ScheduledJobSummary`, `ScheduledJobDetail`, `ScheduledJobView`, `ControlError` | Host-callable create, list, and cancel control plane with compact and detailed views |
| `SchedulerEngine`, `EngineHost`, `EngineReadiness`, `RecoveryReport`, `JobRunReport`, `EngineError` | Non-blocking readiness checks, due-job execution, anchored-job evaluation, terminal finalization, and startup recovery |
| `BridgeTimeSource`, `BridgeTime`, `TargetResolver`, `ResolvedTarget`, `ResolvedTargets`, `TransitionTracker`, `TrackedTransition`, `ObservedStateReader`, `ObservedState`, `ObservedStateRequest`, `ScheduledWriteExecutor`, `ScheduledWriteRequest`, `ScheduledWriteOutcome`, `WriteVerification`, `LightWrite`, `NotificationIntake`, `SchedulerClock`, `SchedulerSleeper`, `HostError` | Injected host boundaries for bridge time, targets, tracked transitions, bounded observed reads, writes and verification, clock/sleep, and notification intake |
| `parse_utc_timestamp`, `format_utc_ms` | ISO-8601 UTC parsing and millisecond UTC formatting |

Model constants include `MAX_WRITE_TARGETS = 32`, `MAX_PENDING_JOBS = 32`,
`MAX_TERMINAL_JOBS = 100`, `MAX_JOB_DELAY_MS = 24 hours`,
`MAX_SCHEDULER_FILE_BYTES = 4 MiB`, `MAX_SESSION_ID_LEN = 128`, and
`SCHEDULER_SCHEMA_VERSION = 1`.

## Store and locks

`SchedulerStore` persists one pretty-printed JSON document with
`schema_version: 1` at the configured path. Missing files load as an empty
default store; oversized, malformed, unknown-schema, or invalid data fails
with a typed `SchedulerError`. Writes encode the complete document, write a
temporary sibling, `fsync` it, atomically rename it into place, and `fsync`
the parent directory. Store updates enforce retention, validate the whole
document, and keep at most 32 pending jobs and the latest 100 terminal jobs
(oldest terminal first evicted). Native file operations stay behind the
committed crate/dependency boundary and use only `std` and `libc`.

Two advisory `flock` locks surround the store:

- The owner lock (`<store>.owner.lock`) is acquired non-blocking by
  `SchedulerOwnerLock::acquire` and held for the life of the owning harness.
  A second owner fails with `SchedulerError::OwnerLockBusy`.
- The short store lock (`<store>.lock`) is held only around a load, atomic
  update, or save window, with a default 2000 ms timeout. It is never held
  across injected host calls or bridge I/O.

Parent directories are created on demand. Lock files remain in place after
release; ownership is determined by the advisory lock, not file presence. The
host resolves the path to `$XDG_DATA_HOME/hue-lights/scheduler.json`, falling
back to `$HOME/.local/share/hue-lights/scheduler.json`. `SchedulerStore` also
keeps a shared pending-notification hint across clones, refreshed under the
short store lock on every load or successful write, so the owning harness can
skip an idle store read when the hint is clear. `SchedulerStore::load_shared`
returns an `Arc<SchedulerData>` from an in-memory cache keyed by the file's
device, inode, size, and modification time. Every read stats the file under the
short store lock and re-decodes only when the key changed, so repeated engine
readiness polls do not re-read and re-validate an unchanged `scheduler.json`.
Callers must treat the shared data as read-only. Each clone also shares a wake
generation and condition variable: `wake_generation` and `wait_for_wake(seen,
timeout)` let the worker block on an OS wait, and every successful store write
notifies all waiters. The store lock is always acquired before the cache lock.

## Jobs, triggers, and outcomes

A `WriteSpec` holds one to 32 validated target writes, each with a target
selector (`id` or exact `name`, optionally narrowed by light, room, or zone
kind) and a `LightState`. States reuse libhue validation, including the
6,000,000 ms transition-duration cap. `Trigger` is exactly one of:

- `Delay { delay_ms }`: relative delay up to 24 hours.
- `At { run_at_ms }`: absolute timestamp; past times and times more than 24
  hours ahead are rejected. Absolute times are computed from the injected
  bridge UTC time, never a host wall clock.
- `AfterTransitionOf { lights }`: 1 to 32 unique light IDs; creation requires
  at least one listed light to have an active tracked transition with a known
  expected state and stores the anchor expected baseline and end time.
- `AfterJob { job_id }`: exactly one existing older predecessor; self,
  unknown, cyclic, and failed, cancelled, missed, or drift-aborted predecessors
  are rejected, while a fired predecessor is accepted.

Requests also carry a unique `request_id` (duplicate creates return the
existing job with `created: false` across restarts), `on_drift` defaulting to
`abort` with opt-in `proceed`, `include_off` defaulting to `false`, and an
optional bounded `drift_tolerance` for brightness, mirek, and xy fields;
omitted fields and an absent object use Hue quantization defaults (brightness
0.5, mirek 1, xy 0.005). Pending
capacity is capped at 32 jobs. Job IDs are stable `job-000000000001`-style
identifiers persisted with the job.

Jobs and creation requests accept an optional `ScheduledJobOrigin`
(`session_id` bounded to a non-empty printable string of at most
`MAX_SESSION_ID_LEN` bytes; oversized and control-character values are
rejected without echoing the rejected input). The origin is optional in the
persisted job model and omitted when absent, so existing `scheduler.json`
files without origin metadata load unchanged and harness-created jobs carry no
origin. Public compact and detailed job views never serialize origin metadata;
the origin stays in the durable store and is surfaced only in terminal
notification metadata. The `hue-lights-mcp` notifier reads `origin_session_id`
from terminal notification metadata to route `hue.scheduled_job.finished`
events to the matching session stream; jobs without an origin stay unchanged
and are acknowledged without an event.

Job status is `pending`, internal `dispatching`, or a terminal `fired`,
`failed`, `aborted_state_drift`, `cancelled`, or `missed`. A job that fires
with every target skipped (all lights off and `include_off: false`) ends
`fired` with zero bridge writes. A write failing after retries ends `failed`
after three total attempts within 30,000 ms (5,000 ms then 15,000 ms retry
delays). Pending `after_job` dependents are cancelled recursively in the same
store transaction when a predecessor fails, rejects, aborts on drift, or is
cancelled; there is no `run_anyway` override. Anchor creation is fail-closed
and never invents an expected end state for an unknown transition.

## Control plane

`SchedulerControl` takes the store plus `BridgeTimeSource`, `TargetResolver`,
and `TransitionTracker` adapters:

- `create` validates identifiers, trigger, write spec, and tolerance, queries
  bridge time, resolves targets, captures the creation-time baseline (plus
  tracked transition metadata for anchors), validates predecessor rules, adds
  the job, and returns a detailed job view with the bridge time and zone.
- `list` returns all jobs in stored order as compact summaries, or detailed
  views with `write_spec`, `pre_state`, anchor metadata, tolerance, and
  terminal result when requested.
- `cancel` cancels one pending job and cascading pending `after_job`
  dependents, returning the cancelled job IDs and statuses with bridge time;
  terminal jobs fail with `NotPending` and unknown jobs with `NotFound`.

`ControlError` classifies failures as `validation`, `not_found`,
`not_pending`, `host`, or `store` while preserving the underlying message. No
store lock is held while the bridge-time, target-resolution, or transition
adapters run.

## Engine and recovery

`EngineHost` combines the injected target resolver, bounded observed-state
reader, scheduled write executor, clock, and sleeper. `SchedulerEngine` is
synchronous and runtime-agnostic: callers drive `readiness()`, which reports
the next due instant and wait duration without blocking; `run_due_job` and
`run_due_jobs` atomically claim due time jobs or evaluate pending anchors
through the short store lock and finish each job through the executor.

At fire time the engine reads bounded observed state, diffs it against the
job's baseline (creation baseline for time jobs, expected baseline for
anchored and predecessor-driven jobs), skips off lights unless `include_off`
is true, aborts with zero writes on drift unless `on_drift` is `proceed` or
within tolerance, records per-target pre/post state, changed fields,
diagnostics, verification, timing, attempts, and finalizes the terminal
outcome. Retries use the injected clock and sleeper. Transition-anchored jobs
become ready only after the recorded expected end time and after tracked
transitions finish; predecessor-driven jobs become ready after a fired
predecessor's written transition ends; `ANCHOR_POLL_INTERVAL_MS` is 200 ms.
Terminal status is finalized in a single store transaction. The harness worker
blocks on the store's `wait_for_wake` with the readiness wait duration, so an
idle process uses no CPU and wakes on the next job deadline, on any store write
(job creation, cancellation, result persistence), or on shutdown.

`recover` runs at startup before the worker loop: pending time jobs whose fire
time passed, pending anchored jobs whose expected completion passed, and
interrupted `dispatching` jobs are marked `missed` with zero duplicate writes,
and cascading dependents are cancelled. Reapplying recovery is idempotent.

Every terminal outcome admits one durable notification in the same store
transaction as the terminal status, with stable ID `notification-<job_id>`
and bounded metadata covering the job and request IDs, status, trigger and
anchor, created, scheduled, and completed UTC instants, captured bridge time
zone, per-target result summaries, skipped and drift details, diagnostics,
an optional `origin_session_id` when the job carried origin metadata, and a
persisted `result_ref` for the scheduler store file, job ID, and notification
ID. MCP event replay uses the retained pending and delivered notifications in
this store, with notification IDs as event IDs and cursors and pruned cursors
reported as truncated. Admission is idempotent, so recovery and restarts do not
duplicate notifications. `deliver_notification` records `delivered_at_ms`
once, and notification retention prunes delivered history separately from the
bounded pending set. The harness drains pending notifications oldest-first in
one batch at `libharness` step boundaries, with each notice kept
as its own synthetic message for the next model step and acknowledged by the
host only after that step succeeds; failed steps retain the messages without
re-injection and acknowledge them on the next successful step. The store can
signal an optional nonblocking wake descriptor whenever a pending notification
exists so the host idle wait wakes without polling.

## Host contracts

`BridgeTimeSource` supplies UTC milliseconds and the bridge time-zone
identifier; the harness implements it from the bridge HTTP `Date` header and
bridge metadata. `TargetResolver` resolves selectors to member light IDs and
captures baseline light snapshots. `TransitionTracker` returns a light's
remaining tracked transition time and optional known expected state.
`ObservedStateReader` reads current light snapshots with a bounded max age
(default 5,000 ms, capped at 60,000 ms). `ScheduledWriteExecutor` applies one
resolved target write and returns pre/post state, changed fields, verification,
diagnostics, timing, and ring/HTTP error context; `WriteVerification` defaults
to 5,000 ms and caps at 86,400,000 ms. `SchedulerClock` and `SchedulerSleeper`
keep retries and anchor polling deterministic in tests. `NotificationIntake`
is the injected notification admission boundary.

## Verification

```sh
bazel build //core/scheduler:scheduler --jobs=1
bazel test //core/scheduler:scheduler_test //tools/lint/starlark:no_comments //tools/lint/c:no_comments --jobs=1 --nocache_test_results --test_output=errors
```
