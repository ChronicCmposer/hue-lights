use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use hue_scheduler::{
    ANCHOR_POLL_INTERVAL_MS, AddJobOutcome, Baseline, BridgeTime, BridgeTimeSource,
    CancelScheduledRequest, ControlError, CreateScheduledRequest, DriftTolerance, EngineHost,
    HostError, JobOptions, JobStatus, ListScheduledRequest, MAX_DRIFT_MIREK, MAX_JOB_DELAY_MS,
    MAX_NOTIFICATIONS, MAX_NOTIFICATION_METADATA_BYTES, MAX_OBSERVED_MAX_AGE_MS,
    MAX_PENDING_JOBS, MAX_PENDING_NOTIFICATIONS, MAX_SCHEDULER_FILE_BYTES, MAX_TERMINAL_JOBS,
    MAX_SESSION_ID_LEN, MAX_WRITE_ATTEMPTS, NewJob, ObservedState, ObservedStateReader,
    ObservedStateRequest, OnDrift,
    RETRY_WINDOW_MS, ResolvedTarget, ResolvedTargets, SCHEDULER_STORE_FILE, ScheduledJob,
    ScheduledJobOrigin, ScheduledJobView, ScheduledWriteExecutor, ScheduledWriteOutcome,
    ScheduledWriteRequest,
    SchedulerClock, SchedulerControl, SchedulerData, SchedulerEngine, SchedulerError,
    SchedulerNotification, SchedulerSleeper, SchedulerStore, TargetKind, TargetResolver,
    TargetResult, TargetResultStatus, TargetSpec, TargetWriteSpec, TerminalResult,
    TerminalStatus, TrackedTransition, TransitionTracker, Trigger, TriggerSelection, WriteSpec,
    WriteVerification, format_utc_ms, notification_id_for_job, parse_utc_timestamp,
    scheduler_owner_lock_path, scheduler_store_lock_path, validate_duration_ms,
    validate_identifier, validate_pending_capacity, validate_session_id,
};
use libhue::state::{DimmingState, DynamicsState};
use libhue::{LightState, MAX_TRANSITION_DURATION_MS};
use serde_json::{Map, Value, json};

fn store_path(name: &str) -> PathBuf {
    let base = std::env::var_os("TEST_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("hue_scheduler_{name}"));
    let _ = fs::remove_dir_all(&dir);
    dir.join("scheduler.json")
}

fn light_state(brightness: f64, duration_ms: u32) -> LightState {
    LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(brightness).expect("dimming state"))
        .with_dynamics(DynamicsState::new().with_duration(duration_ms))
}

fn target_spec(light_id: &str) -> TargetSpec {
    TargetSpec::from_id(light_id, Some(TargetKind::Light)).expect("target spec")
}

fn write_spec(light_id: &str) -> WriteSpec {
    let target = TargetWriteSpec::new(target_spec(light_id), light_state(80.0, 5000))
        .expect("target write spec");
    WriteSpec::new(vec![target]).expect("write spec")
}

fn baseline(light_id: &str) -> Baseline {
    Baseline::new(BTreeMap::from([(
        light_id.to_owned(),
        json!({"on": {"on": true}, "dimming": {"brightness": 40.0}}),
    )]))
    .expect("baseline")
}

fn new_job(request_id: &str, trigger: Trigger) -> NewJob {
    NewJob::new(request_id, trigger, write_spec("light-1"), baseline("light-1"))
}

fn created_job(outcome: AddJobOutcome) -> ScheduledJob {
    match outcome {
        AddJobOutcome::Created(job) => job,
        AddJobOutcome::Existing(_) => panic!("expected newly created job"),
    }
}

fn expect_validation(result: Result<impl std::fmt::Debug, SchedulerError>, needle: &str) {
    match result {
        Err(SchedulerError::Validation(message)) => {
            assert!(
                message.contains(needle),
                "expected validation error containing {needle:?}, got {message:?}"
            );
        }
        other => panic!("expected validation error containing {needle:?}, got {other:?}"),
    }
}

#[test]
fn store_wait_for_wake_returns_after_a_write_from_another_clone() {
    let path = store_path("store_wake_write");
    let writer = SchedulerStore::new(&path);
    let waiter = writer.clone();
    let seen = waiter.wake_generation();
    let (sender, receiver) = mpsc::channel();
    let handle = thread::spawn(move || {
        let returned = waiter.wait_for_wake(seen, Some(Duration::from_secs(5)));
        let _ = sender.send(returned);
    });
    thread::sleep(Duration::from_millis(20));
    writer
        .add_job(
            1_000,
            new_job("req-wake", Trigger::RunAt { run_at_ms: 60_000 }),
        )
        .expect("add job");
    let returned = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("waiter returned after write");
    assert!(returned > seen);
    handle.join().expect("waiter thread");
}

#[test]
fn store_wait_for_wake_times_out_without_a_write() {
    let path = store_path("store_wake_timeout");
    let store = SchedulerStore::new(&path);
    let seen = store.wake_generation();
    let started = Instant::now();
    let returned = store.wait_for_wake(seen, Some(Duration::from_millis(50)));
    assert_eq!(returned, seen);
    assert!(started.elapsed() >= Duration::from_millis(40));
}

#[test]
fn store_load_shared_sees_writes_from_an_independent_handle() {
    let path = store_path("store_cache_invalidation");
    let first = SchedulerStore::new(&path);
    assert_eq!(first.load_shared().expect("initial load").jobs().len(), 0);
    let created = created_job(
        first
            .add_job(
                1_000,
                new_job("req-cache-a", Trigger::RunAt { run_at_ms: 60_000 }),
            )
            .expect("first add"),
    );
    assert_eq!(first.load_shared().expect("load after write").jobs().len(), 1);
    let second = SchedulerStore::new(&path);
    let second_job = created_job(
        second
            .add_job(
                2_000,
                new_job("req-cache-b", Trigger::RunAt { run_at_ms: 120_000 }),
            )
            .expect("second add"),
    );
    let reloaded = first.load_shared().expect("load after external write");
    let ids: Vec<&str> = reloaded.jobs().iter().map(|job| job.job_id()).collect();
    assert!(ids.contains(&created.job_id()));
    assert!(ids.contains(&second_job.job_id()));
}

#[test]
fn model_parsing_and_validation_rejects_invalid_shapes() {
    assert!(TargetSpec::from_id("light-1", Some(TargetKind::Light)).is_ok());
    expect_validation(
        TargetSpec::from_id("", Some(TargetKind::Light)),
        "target id must not be empty",
    );
    expect_validation(
        TargetSpec::from_id("bad id", Some(TargetKind::Light)),
        "invalid characters",
    );
    expect_validation(
        TargetSpec::from_name("   ", None),
        "target name must not be empty",
    );
    let unnamed_kind = serde_json::from_value::<TargetSpec>(json!({"kind": "light"}))
        .expect("parse unnamed target");
    expect_validation(unnamed_kind.validate(), "exactly one of id or name");
    let duplicate_selector = serde_json::from_value::<TargetSpec>(
        json!({"id": "light-1", "name": "Desk lamp"}),
    )
    .expect("parse duplicate selector");
    expect_validation(duplicate_selector.validate(), "exactly one of id or name");
    let both_fields = TargetSpec::from_id("light-1", None)
        .map(|spec| serde_json::to_value(spec).expect("target json"))
        .expect("target spec");
    assert_eq!(both_fields["id"], json!("light-1"));
    assert!(both_fields.get("name").is_none());

    expect_validation(WriteSpec::new(Vec::new()), "at least one target");
    let duplicate = TargetWriteSpec::new(target_spec("light-1"), light_state(50.0, 0))
        .expect("first target");
    let duplicate_too = TargetWriteSpec::new(target_spec("light-1"), light_state(60.0, 0))
        .expect("second target");
    expect_validation(
        WriteSpec::new(vec![duplicate, duplicate_too]),
        "duplicate target",
    );
    let too_many: Vec<TargetWriteSpec> = (0..33)
        .map(|index| {
            TargetWriteSpec::new(
                target_spec(&format!("light-{index}")),
                light_state(50.0, 0),
            )
            .expect("target")
        })
        .collect();
    expect_validation(WriteSpec::new(too_many), "at most 32 targets");
    let empty_state = LightState::new();
    expect_validation(
        TargetWriteSpec::new(target_spec("light-1"), empty_state),
        "at least one field",
    );
    let too_long = light_state(50.0, MAX_TRANSITION_DURATION_MS + 1);
    expect_validation(
        TargetWriteSpec::new(target_spec("light-1"), too_long),
        "at most",
    );
    assert!(validate_duration_ms(0).is_ok());
    assert!(validate_duration_ms(MAX_TRANSITION_DURATION_MS).is_ok());
    expect_validation(
        validate_duration_ms(MAX_TRANSITION_DURATION_MS + 1),
        "duration must be at most",
    );

    assert!(validate_identifier("request_id", "req-1_A").is_ok());
    expect_validation(
        validate_identifier("request_id", ""),
        "must not be empty",
    );
    expect_validation(
        validate_identifier("request_id", "bad id"),
        "invalid characters",
    );
    expect_validation(
        validate_identifier("request_id", &"a".repeat(129)),
        "at most 128 characters",
    );

    expect_validation(
        DriftTolerance::new(None, None, None),
        "at least one tolerance value",
    );
    expect_validation(
        DriftTolerance::new(Some(-1.0), None, None),
        "brightness must be within",
    );
    expect_validation(
        DriftTolerance::new(Some(f64::NAN), None, None),
        "brightness must be within",
    );
    expect_validation(
        DriftTolerance::new(None, Some(MAX_DRIFT_MIREK + 1), None),
        "mirek must be at most",
    );
    expect_validation(
        DriftTolerance::new(None, None, Some(1.5)),
        "xy must be within",
    );
    assert!(DriftTolerance::new(Some(100.0), Some(MAX_DRIFT_MIREK), Some(1.0)).is_ok());

    expect_validation(
        Baseline::new(BTreeMap::from([("bad id".to_owned(), json!({}))])),
        "invalid characters",
    );
    let serialized: Value = serde_json::to_value(target_spec("light-1")).expect("target json");
    assert_eq!(
        serialized,
        json!({"kind": "light", "id": "light-1"})
    );
}

#[test]
fn trigger_exclusivity_is_enforced() {
    expect_validation(TriggerSelection::new().into_trigger(), "exactly one trigger");
    expect_validation(
        TriggerSelection::new()
            .run_at(1000)
            .delay(500)
            .into_trigger(),
        "exactly one trigger",
    );
    assert_eq!(
        TriggerSelection::new().run_at(1000).into_trigger().expect("run_at"),
        Trigger::RunAt { run_at_ms: 1000 }
    );
    assert_eq!(
        TriggerSelection::new().delay(500).into_trigger().expect("delay"),
        Trigger::Delay { delay_ms: 500 }
    );
    assert_eq!(
        TriggerSelection::new()
            .after_transition_of(vec!["light-1".to_owned()])
            .into_trigger()
            .expect("transition anchor"),
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()]
        }
    );
    assert_eq!(
        TriggerSelection::new()
            .after_job("job-000000000001")
            .into_trigger()
            .expect("job anchor"),
        Trigger::AfterJob {
            job_id: "job-000000000001".to_owned()
        }
    );
    expect_validation(
        TriggerSelection::new()
            .after_transition_of(Vec::new())
            .into_trigger(),
        "at least one light",
    );
    expect_validation(
        TriggerSelection::new()
            .after_transition_of(vec!["light-1".to_owned(), "light-1".to_owned()])
            .into_trigger(),
        "duplicate light",
    );
    expect_validation(
        TriggerSelection::new()
            .after_transition_of(vec!["".to_owned()])
            .into_trigger(),
        "must not be empty",
    );
    expect_validation(
        TriggerSelection::new().after_job("").into_trigger(),
        "must not be empty",
    );
    expect_validation(
        TriggerSelection::new().after_job("bad id").into_trigger(),
        "invalid characters",
    );
    expect_validation(
        TriggerSelection::new()
            .delay(MAX_JOB_DELAY_MS + 1)
            .into_trigger(),
        "delay_ms must be at most",
    );
    assert!(TriggerSelection::new().delay(MAX_JOB_DELAY_MS).into_trigger().is_ok());

    let invalid_trigger = serde_json::from_value::<Trigger>(json!({
        "type": "delay",
        "delay_ms": 1000,
        "run_at_ms": 1000
    }))
    .expect_err("unknown trigger field must be rejected");
    assert!(invalid_trigger.to_string().contains("unknown field"));
    let run_anyway = serde_json::from_value::<Trigger>(json!({
        "type": "after_job",
        "job_id": "job-000000000001",
        "run_anyway": true
    }))
    .expect_err("run_anyway override must be rejected");
    assert!(run_anyway.to_string().contains("unknown field"));
}

#[test]
fn trigger_time_bounds_and_pending_cap_are_enforced() {
    let now = 1_000_000;
    let mut data = SchedulerData::new();
    expect_validation(
        data.add_job(
            now,
            new_job(
                "req-past",
                Trigger::RunAt { run_at_ms: now - 1 },
            ),
        ),
        "must not be in the past",
    );
    expect_validation(
        data.add_job(
            now,
            new_job(
                "req-too-far",
                Trigger::RunAt {
                    run_at_ms: now + MAX_JOB_DELAY_MS + 1,
                },
            ),
        ),
        "in the future",
    );
    assert!(data
        .add_job(now, new_job("req-now", Trigger::RunAt { run_at_ms: now }))
        .is_ok());
    assert!(data
        .add_job(
            now,
            new_job(
                "req-max",
                Trigger::RunAt {
                    run_at_ms: now + MAX_JOB_DELAY_MS,
                },
            ),
        )
        .is_ok());
    assert_eq!(data.pending_job_count(), 2);

    assert!(validate_pending_capacity(MAX_PENDING_JOBS - 1).is_ok());
    expect_validation(
        validate_pending_capacity(MAX_PENDING_JOBS),
        "pending job limit",
    );

    let mut capped = SchedulerData::new();
    for index in 0..MAX_PENDING_JOBS {
        let job = new_job(
            &format!("req-{index}"),
            Trigger::Delay { delay_ms: 1000 },
        );
        assert!(capped.add_job(now, job).is_ok());
    }
    assert_eq!(capped.pending_job_count(), MAX_PENDING_JOBS);
    expect_validation(
        capped.add_job(
            now,
            new_job("req-over", Trigger::Delay { delay_ms: 1000 }),
        ),
        "pending job limit",
    );
    let duplicate = capped
        .add_job(
            now,
            new_job("req-0", Trigger::Delay { delay_ms: 9000 }),
        )
        .expect("duplicate request id returns existing job before cap check");
    assert!(matches!(duplicate, AddJobOutcome::Existing(_)));
    assert_eq!(duplicate.job().request_id(), "req-0");
}

#[test]
fn anchor_creation_requires_expected_state_for_transition_anchor() {
    let now = 1000;
    let mut data = SchedulerData::new();
    let no_state = NewJob::new(
        "req-anchor",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        write_spec("light-1"),
        baseline("light-1"),
    );
    expect_validation(
        data.add_job(now, no_state),
        "anchor expected state is required",
    );
    let anchor_state = Baseline::new(BTreeMap::from([(
        "light-1".to_owned(),
        json!({"on": {"on": true}, "dimming": {"brightness": 80.0}}),
    )]))
    .expect("anchor state");
    let with_state = NewJob::new(
        "req-anchor",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        write_spec("light-1"),
        baseline("light-1"),
    )
    .with_options(
        JobOptions::new()
            .with_anchor_expected_state(anchor_state)
            .with_anchor_expected_end_at_ms(9000),
    );
    let created = created_job(data.add_job(now, with_state).expect("anchor job"));
    assert_eq!(created.anchor_expected_end_at_ms(), Some(9000));
    assert!(created.anchor_expected_state().is_some());

    let time_job_with_anchor = NewJob::new(
        "req-time-anchor",
        Trigger::Delay { delay_ms: 100 },
        write_spec("light-1"),
        baseline("light-1"),
    )
    .with_options(
        JobOptions::new()
            .with_anchor_expected_state(baseline("light-1"))
            .with_anchor_expected_end_at_ms(9000),
    );
    expect_validation(
        data.add_job(now, time_job_with_anchor),
        "anchor fields are only valid",
    );
}

#[test]
fn terminal_retention_keeps_latest_hundred_jobs() {
    let mut data = SchedulerData::new();
    let mut created_ids = Vec::new();
    for index in 0..105u64 {
        let job = created_job(
            data.add_job(
                index,
                new_job(
                    &format!("req-{index}"),
                    Trigger::Delay { delay_ms: 1000 },
                ),
            )
            .expect("job accepted"),
        );
        data.mark_terminal(
            job.job_id(),
            TerminalResult::new(TerminalStatus::Fired, index),
        )
        .expect("terminal state");
        created_ids.push(job.job_id().to_owned());
    }
    assert_eq!(data.jobs().len(), MAX_TERMINAL_JOBS);
    assert_eq!(data.terminal_job_count(), MAX_TERMINAL_JOBS);
    assert_eq!(data.jobs()[0].request_id(), "req-5");
    assert_eq!(
        data.jobs()[MAX_TERMINAL_JOBS - 1].job_id(),
        created_ids[104]
    );
    assert!(data.find_by_request_id("req-0").is_none());
    assert!(data.find_by_request_id("req-104").is_some());
}

#[test]
fn request_id_idempotency_survives_reload_and_ids_never_repeat() {
    let path = store_path("idempotency");
    let store = SchedulerStore::new(&path);
    let now = 10_000;
    let first = created_job(
        store
            .add_job(
                now,
                new_job(
                    "req-1",
                    Trigger::RunAt {
                        run_at_ms: now + 1000,
                    },
                ),
            )
            .expect("first add"),
    );
    assert_eq!(first.job_id(), "job-000000000001");
    assert_eq!(first.scheduled_at_ms(), Some(now + 1000));

    let reloaded = SchedulerStore::new(&path);
    let data = reloaded.load().expect("reload store");
    assert_eq!(data.jobs().len(), 1);
    assert_eq!(
        data.find_by_request_id("req-1")
            .expect("existing request id")
            .job_id(),
        first.job_id()
    );
    let duplicate = reloaded
        .add_job(
            now + 50,
            new_job("req-1", Trigger::Delay { delay_ms: 500 }),
        )
        .expect("duplicate add");
    match duplicate {
        AddJobOutcome::Existing(job) => assert_eq!(job.job_id(), first.job_id()),
        AddJobOutcome::Created(_) => panic!("duplicate request id created a new job"),
    }
    let second = created_job(
        reloaded
            .add_job(
                now + 100,
                new_job("req-2", Trigger::Delay { delay_ms: 1000 }),
            )
            .expect("second add"),
    );
    assert_eq!(second.job_id(), "job-000000000002");
    assert_eq!(reloaded.load().expect("reload").jobs().len(), 2);
}

#[test]
fn atomic_write_leaves_no_temp_file_and_corrupt_files_fail_loudly() {
    let path = store_path("atomic");
    let store = SchedulerStore::new(&path);
    let now = 1000;
    let job = created_job(
        store
            .add_job(now, new_job("req-1", Trigger::Delay { delay_ms: 100 }))
            .expect("add job"),
    );
    assert!(path.exists());
    let temp_path = path.with_file_name("scheduler.json.tmp");
    assert!(!temp_path.exists());
    let contents = fs::read_to_string(&path).expect("store content");
    let value: Value = serde_json::from_str(&contents).expect("store json");
    assert_eq!(value["schema_version"], json!(1));
    assert_eq!(value["jobs"][0]["job_id"], json!(job.job_id()));

    fs::write(&path, b"{not json").expect("write corrupt store");
    match store.load() {
        Err(SchedulerError::StoreDecode { path: error_path, .. }) => assert_eq!(error_path, path.display().to_string()),
        other => panic!("expected decode error, got {other:?}"),
    }
    assert!(matches!(
        store.add_job(now, new_job("req-2", Trigger::Delay { delay_ms: 100 })),
        Err(SchedulerError::StoreDecode { .. })
    ));
    assert_eq!(fs::read(&path).expect("corrupt content"), b"{not json");

    fs::write(
        &path,
        br#"{"schema_version": 2, "next_job_sequence": 1, "jobs": [], "notifications": []}"#,
    )
    .expect("write future schema");
    match store.load() {
        Err(SchedulerError::SchemaVersion {
            found, supported, ..
        }) => {
            assert_eq!(found, 2);
            assert_eq!(supported, 1);
        }
        other => panic!("expected schema version error, got {other:?}"),
    }

    fs::write(&path, br#"{"schema_version": 1, "next_job_sequence": 1, "jobs": []}"#)
        .expect("write malformed schema");
    assert!(matches!(store.load(), Err(SchedulerError::StoreDecode { .. })));

    fs::write(
        &path,
        br#"{"schema_version": 1, "next_job_sequence": 1, "jobs": [], "notifications": [], "extra": true}"#,
    )
    .expect("write unknown field");
    assert!(matches!(store.load(), Err(SchedulerError::StoreDecode { .. })));

    let file = fs::File::create(&path).expect("create oversized file");
    file.set_len(MAX_SCHEDULER_FILE_BYTES + 1)
        .expect("set oversized length");
    match store.load() {
        Err(SchedulerError::StoreTooLarge { limit, .. }) => {
            assert_eq!(limit, MAX_SCHEDULER_FILE_BYTES);
        }
        other => panic!("expected store too large error, got {other:?}"),
    }
}

#[test]
fn store_lock_contends_and_owner_lock_is_exclusive() {
    let path = store_path("locks");
    let store = SchedulerStore::with_lock_timeout(&path, Duration::from_millis(60));
    store
        .add_job(1000, new_job("seed", Trigger::Delay { delay_ms: 1000 }))
        .expect("seed job");
    assert_eq!(store.store_lock_path(), scheduler_store_lock_path(&path));
    assert_eq!(store.owner_lock_path(), scheduler_owner_lock_path(&path));
    assert!(store
        .store_lock_path()
        .to_string_lossy()
        .ends_with("scheduler.json.lock"));
    assert!(store
        .owner_lock_path()
        .to_string_lossy()
        .ends_with("scheduler.json.owner.lock"));

    let (locked_tx, locked_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let holder = store.clone();
    let handle = thread::spawn(move || {
        holder
            .update(|data| {
                locked_tx.send(()).expect("signal locked");
                release_rx.recv_timeout(Duration::from_secs(5)).expect("release");
                data.add_job(2000, new_job("held", Trigger::Delay { delay_ms: 1000 }))
                    .map(|_| ())
            })
            .expect("holder update");
    });
    locked_rx.recv_timeout(Duration::from_secs(5)).expect("locked");
    let started = Instant::now();
    let contended = store.load();
    assert!(matches!(contended, Err(SchedulerError::LockTimeout { .. })));
    assert!(started.elapsed() >= Duration::from_millis(20));
    release_tx.send(()).expect("release lock");
    handle.join().expect("holder thread");
    let loaded = store.load().expect("load after release");
    assert!(loaded.find_by_request_id("held").is_some());

    let owner = store.acquire_owner_lock().expect("owner lock");
    assert_eq!(owner.path(), store.owner_lock_path().as_path());
    match store.acquire_owner_lock() {
        Err(SchedulerError::OwnerLockBusy { .. }) => {}
        other => panic!("expected owner lock busy, got {other:?}"),
    }
    let owner_path = owner.path().to_path_buf();
    drop(owner);
    let second_owner = store.acquire_owner_lock().expect("owner lock after release");
    assert_eq!(second_owner.path(), owner_path.as_path());
    drop(second_owner);
}

#[test]
fn notification_history_is_bounded_and_admission_is_idempotent() {
    let mut delivered_data = SchedulerData::new();
    for index in 0..105u64 {
        let job = created_job(
            delivered_data
                .add_job(
                    index,
                    new_job(
                        &format!("req-{index}"),
                        Trigger::Delay { delay_ms: 1000 },
                    ),
                )
                .expect("job"),
        );
        let status = TerminalStatus::Fired;
        delivered_data
            .mark_terminal(
                job.job_id(),
                TerminalResult::new(status, index),
            )
            .expect("terminal");
        let mut metadata = Map::new();
        metadata.insert("job_id".to_owned(), json!(job.job_id()));
        let notification = delivered_data
            .admit_notification(
                job.job_id(),
                status,
                index,
                format!("job {} fired", job.job_id()),
                metadata,
            )
            .expect("admit");
        assert_eq!(notification.notification_id(), notification_id_for_job(job.job_id()));
        delivered_data
            .deliver_notification(notification.notification_id(), index)
            .expect("deliver");
    }
    let delivered: Vec<_> = delivered_data
        .notifications()
        .iter()
        .filter(|notification| notification.is_delivered())
        .collect();
    assert_eq!(delivered.len(), MAX_NOTIFICATIONS);
    assert_eq!(delivered_data.notifications().len(), MAX_NOTIFICATIONS);
    assert_eq!(
        delivered_data.notifications()[0].job_id(),
        "job-000000000006"
    );

    let mut pending_data = SchedulerData::new();
    for index in 0..105u64 {
        let job = created_job(
            pending_data
                .add_job(
                    index,
                    new_job(
                        &format!("preq-{index}"),
                        Trigger::Delay { delay_ms: 1000 },
                    ),
                )
                .expect("job"),
        );
        let status = TerminalStatus::Missed;
        pending_data
            .mark_terminal(job.job_id(), TerminalResult::new(status, index))
            .expect("terminal");
        if index < 10 {
            let notification = pending_data
                .admit_notification(
                    job.job_id(),
                    status,
                    index,
                    format!("job {} missed", job.job_id()),
                    Map::new(),
                )
                .expect("admit");
            let again = pending_data
                .admit_notification(
                    job.job_id(),
                    status,
                    index + 1,
                    "duplicate notification",
                    Map::new(),
                )
                .expect("idempotent admit");
            assert_eq!(notification.notification_id(), again.notification_id());
            assert_eq!(notification.text(), again.text());
        } else {
            let _ = pending_data.admit_notification(
                job.job_id(),
                status,
                index,
                format!("job {} missed", job.job_id()),
                Map::new(),
            );
        }
    }
    let pending: Vec<_> = pending_data
        .notifications()
        .iter()
        .filter(|notification| !notification.is_delivered())
        .collect();
    assert_eq!(pending.len(), MAX_PENDING_NOTIFICATIONS);
    assert_eq!(pending_data.notifications().len(), MAX_PENDING_NOTIFICATIONS);
    assert!(pending_data.find_by_request_id("preq-104").is_some());
}

#[test]
fn store_pending_notification_hint_tracks_load_and_writes() {
    let path = store_path("notification-hint");
    let store = SchedulerStore::new(&path);
    assert!(store.has_pending_notifications_hint());
    let empty = store.load().expect("load empty");
    assert!(empty.notifications().is_empty());
    assert!(!store.has_pending_notifications_hint());

    let clone = store.clone();
    let mut data = SchedulerData::new();
    let job = created_job(
        data.add_job(
            1000,
            new_job("hint-job", Trigger::Delay { delay_ms: 1000 }),
        )
        .expect("add job"),
    );
    data.mark_terminal(
        job.job_id(),
        TerminalResult::new(TerminalStatus::Fired, 2000),
    )
    .expect("terminal");
    let notification = data
        .admit_notification(
            job.job_id(),
            TerminalStatus::Fired,
            2000,
            "scheduled job fired",
            Map::new(),
        )
        .expect("admit");
    clone.save(&data).expect("save pending");
    assert!(store.has_pending_notifications_hint());

    let loaded = store.load().expect("load pending");
    assert_eq!(loaded.notifications().len(), 1);
    assert!(clone.has_pending_notifications_hint());

    clone
        .update(|data| {
            data.deliver_notification(notification.notification_id(), 3000)
                .map(|_| ())
        })
        .expect("deliver");
    assert!(!store.has_pending_notifications_hint());

    let fresh = SchedulerStore::new(&path);
    assert!(fresh.has_pending_notifications_hint());
    let reloaded = fresh.load().expect("load delivered");
    assert!(reloaded.notifications()[0].is_delivered());
    assert!(!fresh.has_pending_notifications_hint());
}

#[test]
fn store_notification_wake_fd_is_signaled_when_notifications_are_pending() {
    let path = store_path("notification-wake-fd");
    let store = SchedulerStore::new(&path);
    store.load().expect("load empty");
    let mut fds = [0 as libc::c_int; 2];
    assert_eq!(
        unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
        0
    );
    let mut drained = [0u8; 8];
    assert_eq!(
        unsafe { libc::read(fds[0], drained.as_mut_ptr().cast(), drained.len()) },
        -1
    );
    store.set_notification_wake_fd(fds[1]);
    assert_eq!(
        unsafe { libc::read(fds[0], drained.as_mut_ptr().cast(), drained.len()) },
        -1
    );
    let mut data = SchedulerData::new();
    let job = created_job(
        data.add_job(1000, new_job("wake-job", Trigger::Delay { delay_ms: 1000 }))
            .expect("add job"),
    );
    data.mark_terminal(
        job.job_id(),
        TerminalResult::new(TerminalStatus::Fired, 2000),
    )
    .expect("terminal");
    data.admit_notification(
        job.job_id(),
        TerminalStatus::Fired,
        2000,
        "scheduled job fired",
        Map::new(),
    )
    .expect("admit");
    store.save(&data).expect("save pending");
    assert_eq!(
        unsafe { libc::read(fds[0], drained.as_mut_ptr().cast(), drained.len()) },
        1
    );
    store
        .update(|data| {
            data.deliver_notification(&notification_id_for_job(job.job_id()), 3000)
                .map(|_| ())
        })
        .expect("deliver");
    assert!(!store.has_pending_notifications_hint());
    assert_eq!(
        unsafe { libc::read(fds[0], drained.as_mut_ptr().cast(), drained.len()) },
        -1
    );
    store.clear_notification_wake_fd();
    unsafe {
        libc::close(fds[0]);
        libc::close(fds[1]);
    }
}

#[test]
fn encoded_and_decoded_json_shapes_are_stable() {
    let mut data = SchedulerData::new();
    let tolerance = DriftTolerance::new(Some(2.5), Some(10), Some(0.05))
        .expect("drift tolerance");
    let anchor_state = Baseline::new(BTreeMap::from([(
        "light-1".to_owned(),
        json!({"on": {"on": true}, "dimming": {"brightness": 80.0}}),
    )]))
    .expect("anchor baseline");
    let options = JobOptions::new()
        .with_on_drift(OnDrift::Proceed)
        .with_include_off(true)
        .with_drift_tolerance(tolerance)
        .with_anchor_expected_state(anchor_state)
        .with_anchor_expected_end_at_ms(60_000);
    let job = created_job(
        data.add_job(
            1000,
            NewJob::new(
                "req-shape",
                Trigger::AfterTransitionOf {
                    lights: vec!["light-1".to_owned()],
                },
                write_spec("light-1"),
                baseline("light-1"),
            )
            .with_options(options),
        )
        .expect("job"),
    );
    assert_eq!(job.job_id(), "job-000000000001");
    assert_eq!(job.status(), JobStatus::Pending);
    assert_eq!(job.scheduled_at_ms(), None);

    let value = serde_json::to_value(&data).expect("encode data");
    let top = value.as_object().expect("top object");
    let top_keys: Vec<&str> = top.keys().map(String::as_str).collect();
    assert_eq!(
        top_keys,
        vec!["jobs", "next_job_sequence", "notifications", "schema_version"]
    );
    assert_eq!(value["schema_version"], json!(1));
    assert_eq!(value["next_job_sequence"], json!(2));
    let job_value = &value["jobs"][0];
    let job_object = job_value.as_object().expect("job object");
    let mut job_keys: Vec<&str> = job_object.keys().map(String::as_str).collect();
    job_keys.sort();
    assert_eq!(
        job_keys,
        vec![
            "anchor_expected_end_at_ms",
            "anchor_expected_state",
            "baseline",
            "created_at_ms",
            "drift_tolerance",
            "include_off",
            "job_id",
            "on_drift",
            "request_id",
            "status",
            "trigger",
            "write_spec",
        ]
    );
    assert_eq!(
        job_value["trigger"],
        json!({"type": "after_transition_of", "lights": ["light-1"]})
    );
    assert_eq!(job_value["status"], json!("pending"));
    assert_eq!(job_value["on_drift"], json!("proceed"));
    assert_eq!(job_value["include_off"], json!(true));
    assert_eq!(
        job_value["drift_tolerance"],
        json!({"brightness": 2.5, "mirek": 10, "xy": 0.05})
    );
    assert_eq!(
        job_value["baseline"],
        json!({"lights": {"light-1": {"on": {"on": true}, "dimming": {"brightness": 40.0}}}})
    );
    assert_eq!(job_value["anchor_expected_end_at_ms"], json!(60_000));
    assert_eq!(
        job_value["write_spec"],
        json!({
            "targets": [{
                "target": {"kind": "light", "id": "light-1"},
                "state": {
                    "on": {"on": true},
                    "dimming": {"brightness": 80.0},
                    "dynamics": {"duration": 5000}
                }
            }]
        })
    );

    let encoded = serde_json::to_string(&data).expect("serialize data");
    let decoded: SchedulerData = serde_json::from_str(&encoded).expect("decode data");
    assert_eq!(decoded, data);
    decoded.validate().expect("decoded data validates");

    let target_result = TargetResult::new("light-1", TargetResultStatus::AppliedVerified)
        .with_skipped(false)
        .with_states(
            json!({"on": {"on": true}}),
            json!({"on": {"on": true}, "dimming": {"brightness": 80.0}}),
        )
        .with_changed_fields(vec!["dimming".to_owned()])
        .with_diagnostics(vec!["ok".to_owned()])
        .with_verified(true, Vec::new())
        .with_timing(Some(1000), Some(1500), Some(5000), Some(6000));
    let terminal = TerminalResult::new(TerminalStatus::Fired, 2000)
        .with_summary("fired")
        .with_diagnostics(vec!["diag".to_owned()])
        .with_targets(vec![target_result]);
    data.mark_terminal(job.job_id(), terminal).expect("mark terminal");
    let mut metadata = Map::new();
    metadata.insert("job_id".to_owned(), json!(job.job_id()));
    metadata.insert("status".to_owned(), json!("fired"));
    let notification = data
        .admit_notification(
            job.job_id(),
            TerminalStatus::Fired,
            2000,
            "Hue scheduled job job-000000000001 fired.",
            metadata,
        )
        .expect("admit notification");
    assert_eq!(
        notification.notification_id(),
        "notification-job-000000000001"
    );
    let value = serde_json::to_value(&data).expect("encode terminal data");
    assert_eq!(value["jobs"][0]["status"], json!("fired"));
    let terminal_value = &value["jobs"][0]["terminal"];
    assert_eq!(terminal_value["status"], json!("fired"));
    assert_eq!(terminal_value["completed_at_ms"], json!(2000));
    assert_eq!(terminal_value["summary"], json!("fired"));
    assert_eq!(terminal_value["diagnostics"], json!(["diag"]));
    assert_eq!(terminal_value["targets"][0]["light_id"], json!("light-1"));
    assert_eq!(
        terminal_value["targets"][0]["status"],
        json!("applied_verified")
    );
    assert!(terminal_value["targets"][0]
        .get("verification_attempts")
        .is_none());
    assert_eq!(terminal_value["targets"][0]["verified"], json!(true));
    let notification_value = &value["notifications"][0];
    let notification_object = notification_value.as_object().expect("notification object");
    let mut notification_keys: Vec<&str> =
        notification_object.keys().map(String::as_str).collect();
    notification_keys.sort();
    assert_eq!(
        notification_keys,
        vec![
            "created_at_ms",
            "job_id",
            "metadata",
            "notification_id",
            "status",
            "text",
        ]
    );
    assert_eq!(notification_value["status"], json!("fired"));
    assert_eq!(notification_value["metadata"]["status"], json!("fired"));

    data.deliver_notification(notification.notification_id(), 2500)
        .expect("deliver notification");
    let value = serde_json::to_value(&data).expect("encode delivered");
    assert_eq!(value["notifications"][0]["delivered_at_ms"], json!(2500));

    for status in [
        JobStatus::Pending,
        JobStatus::Dispatching,
        JobStatus::Terminal(TerminalStatus::Fired),
        JobStatus::Terminal(TerminalStatus::Failed),
        JobStatus::Terminal(TerminalStatus::AbortedStateDrift),
        JobStatus::Terminal(TerminalStatus::Cancelled),
        JobStatus::Terminal(TerminalStatus::Missed),
    ] {
        let encoded_status = serde_json::to_value(status).expect("encode status");
        assert_eq!(encoded_status, json!(status.as_str()));
        assert_eq!(JobStatus::parse(status.as_str()), Some(status));
    }
    assert_eq!(JobStatus::parse("unknown"), None);
    assert_eq!(JobStatus::Terminal(TerminalStatus::AbortedStateDrift).as_str(), "aborted_state_drift");
    assert!(JobStatus::Terminal(TerminalStatus::Cancelled).is_terminal());
    assert!(!JobStatus::Dispatching.is_terminal());

    let unknown_field = serde_json::from_value::<SchedulerData>(json!({
        "schema_version": 1,
        "next_job_sequence": 1,
        "jobs": [],
        "notifications": [],
        "unknown": true
    }));
    assert!(unknown_field.is_err());
}

#[test]
fn origin_metadata_loads_old_stores_and_round_trips_new_jobs() {
    let old_store = json!({
        "schema_version": 1,
        "next_job_sequence": 2,
        "jobs": [{
            "job_id": "job-000000000001",
            "request_id": "req-old",
            "created_at_ms": 1000,
            "trigger": {"type": "delay", "delay_ms": 5000},
            "write_spec": serde_json::to_value(write_spec("light-1")).expect("write spec json"),
            "baseline": serde_json::to_value(baseline("light-1")).expect("baseline json"),
            "on_drift": "abort",
            "include_off": false,
            "status": "pending"
        }],
        "notifications": []
    });
    let old_data: SchedulerData =
        serde_json::from_value(old_store).expect("old store without origin loads");
    old_data.validate().expect("old store validates");
    assert!(old_data.jobs()[0].origin().is_none());
    assert!(old_data.jobs()[0].origin_session_id().is_none());
    let old_value = serde_json::to_value(&old_data).expect("old store json");
    assert!(old_value["jobs"][0].get("origin").is_none());

    let origin = ScheduledJobOrigin::new("ses_round_trip-1").expect("origin");
    assert_eq!(origin.session_id(), "ses_round_trip-1");
    let mut data = SchedulerData::new();
    let job = created_job(
        data.add_job(
            1000,
            new_job("req-origin", Trigger::Delay { delay_ms: 5000 })
                .with_options(JobOptions::new().with_origin(origin.clone())),
        )
        .expect("job with origin"),
    );
    assert_eq!(job.origin(), Some(&origin));
    assert_eq!(job.origin_session_id(), Some("ses_round_trip-1"));
    let value = serde_json::to_value(&data).expect("data json");
    assert_eq!(
        value["jobs"][0]["origin"],
        json!({"session_id": "ses_round_trip-1"})
    );
    let encoded = serde_json::to_string(&data).expect("encode data");
    let decoded: SchedulerData = serde_json::from_str(&encoded).expect("decode data");
    assert_eq!(decoded, data);
    decoded.validate().expect("decoded data validates");
    assert_eq!(decoded.jobs()[0].origin_session_id(), Some("ses_round_trip-1"));

    let harness_job = created_job(
        data.add_job(
            2000,
            new_job("req-harness", Trigger::Delay { delay_ms: 1000 }),
        )
        .expect("harness job"),
    );
    assert!(harness_job.origin().is_none());
    let value = serde_json::to_value(&data).expect("data with harness job json");
    assert!(value["jobs"][1].get("origin").is_none());
}

#[test]
fn origin_session_id_validation_rejects_bounds_without_echoing() {
    assert!(ScheduledJobOrigin::new("ses_abc-123").is_ok());
    expect_validation(
        ScheduledJobOrigin::new(""),
        "origin session_id must not be empty",
    );
    let oversized = format!("ses_{}", "a".repeat(MAX_SESSION_ID_LEN));
    let oversized_error = ScheduledJobOrigin::new(oversized.clone()).expect_err("oversized");
    assert!(matches!(oversized_error, SchedulerError::Validation(_)));
    let oversized_message = oversized_error.to_string();
    assert!(oversized_message.contains("at most 128 bytes"));
    assert!(!oversized_message.contains(&oversized));

    for rejected in ["ses_marker\nvalue", "ses_marker\u{0}value", "ses_marker\u{7f}value"] {
        let error = ScheduledJobOrigin::new(rejected).expect_err("control character");
        let message = error.to_string();
        assert!(
            matches!(error, SchedulerError::Validation(_)),
            "expected validation error"
        );
        assert!(message.contains("control characters"));
        assert!(!message.contains("ses_marker"));
        assert!(!message.contains("value"));
        expect_validation(validate_session_id(rejected), "control characters");
    }
    assert!(validate_session_id("ses_ok").is_ok());

    let invalid_origin: ScheduledJobOrigin =
        serde_json::from_value(json!({"session_id": "ses_marker\nvalue"}))
            .expect("decode invalid origin for request");
    let path = store_path("origin_validation");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(1_000));
    let control = control_for(&store, &host);
    let request = create_request(
        "req-invalid",
        TriggerSelection::new().delay(1000),
    )
    .with_origin(invalid_origin);
    expect_control_validation(control.create(request), "control characters");
    assert_eq!(host.resolve_calls(), 0);
    assert_eq!(host.baseline_calls(), 0);
    let direct = create_request("req-direct", TriggerSelection::new().delay(1000))
        .with_origin_session_id("ses_marker\u{7f}value")
        .expect_err("control character in session id");
    match direct {
        SchedulerError::Validation(message) => {
            assert!(message.contains("control characters"));
            assert!(!message.contains("ses_marker"));
        }
        other => panic!("expected validation error, got {other:?}"),
    }
}

#[test]
fn origin_metadata_is_hidden_from_control_views_and_persisted() {
    let path = store_path("origin_control_views");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(1_000));
    let control = control_for(&store, &host);
    let origin = ScheduledJobOrigin::new("ses_control_view").expect("origin");
    let created = control
        .create(
            create_request("req-view", TriggerSelection::new().delay(1000))
                .with_origin(origin),
        )
        .expect("create with origin");
    let created_value = serde_json::to_value(&created).expect("created json");
    assert!(!created_value.to_string().contains("ses_control_view"));
    assert!(!created_value.to_string().contains("origin"));

    let stored = store.load().expect("load store");
    assert_eq!(
        stored.jobs()[0].origin_session_id(),
        Some("ses_control_view")
    );
    let compact = control
        .list(ListScheduledRequest::new(false))
        .expect("compact list");
    let detail = control
        .list(ListScheduledRequest::new(true))
        .expect("detail list");
    for value in [
        serde_json::to_value(&compact).expect("compact json"),
        serde_json::to_value(&detail).expect("detail json"),
    ] {
        let text = value.to_string();
        assert!(!text.contains("ses_control_view"));
        assert!(!text.contains("origin"));
        assert!(!text.contains("session_id"));
    }
}

#[test]
fn package_boundary_stays_free_of_tools_and_harness() {
    let build = include_str!("../BUILD.bazel");
    assert!(!build.contains("//core/tools"));
    assert!(!build.contains("//core/harness"));
    let sources = [
        ("lib.rs", include_str!("../src/lib.rs")),
        ("model.rs", include_str!("../src/model.rs")),
        ("store.rs", include_str!("../src/store.rs")),
        ("host.rs", include_str!("../src/host.rs")),
        ("control.rs", include_str!("../src/control.rs")),
        ("engine.rs", include_str!("../src/engine.rs")),
        ("time.rs", include_str!("../src/time.rs")),
    ];
    for (name, source) in sources {
        assert!(!source.contains("hue_tools"), "{name} references hue_tools");
        assert!(!source.contains("hue_harness"), "{name} references hue_harness");
        assert!(!source.contains("MAX_SET_TARGETS"), "{name} references MAX_SET_TARGETS");
    }
}

#[test]
fn host_contracts_accept_send_sync_fakes() {
    use std::sync::Arc;
    use hue_scheduler::{
        BridgeTime, BridgeTimeSource, HostError, LightWrite, NotificationIntake, ObservedState,
        ObservedStateReader, ObservedStateRequest, ResolvedTarget, ResolvedTargets,
        ScheduledWriteExecutor, ScheduledWriteOutcome, ScheduledWriteRequest, SchedulerClock,
        SchedulerNotification, SchedulerSleeper, TargetResolver,
    };

    struct FakeHost;

    impl BridgeTimeSource for FakeHost {
        fn bridge_time(&self) -> Result<BridgeTime, HostError> {
            Ok(BridgeTime::new(1_000, "UTC"))
        }
    }

    impl TargetResolver for FakeHost {
        fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
            let resolved = targets
                .iter()
                .cloned()
                .map(|target| ResolvedTarget::new(target, vec!["light-1".to_owned()]))
                .collect();
            Ok(ResolvedTargets::new(resolved))
        }

        fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError> {
            let lights = light_ids
                .iter()
                .map(|light_id| (light_id.clone(), json!({"on": {"on": true}})))
                .collect();
            Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
        }
    }

    impl ObservedStateReader for FakeHost {
        fn read_observed_state(&self, light_ids: &[String]) -> Result<ObservedState, HostError> {
            let lights = light_ids
                .iter()
                .map(|light_id| (light_id.clone(), json!({"on": {"on": true}})))
                .collect();
            Ok(ObservedState::new(lights))
        }
    }

    impl ScheduledWriteExecutor for FakeHost {
        fn execute_scheduled_write(
            &self,
            request: &ScheduledWriteRequest,
        ) -> Result<ScheduledWriteOutcome, HostError> {
            let targets = request
                .writes()
                .iter()
                .map(|write| TargetResult::new(write.light_id(), TargetResultStatus::AppliedVerified))
                .collect();
            Ok(ScheduledWriteOutcome::new(targets))
        }
    }

    struct FakeClock;

    impl SchedulerClock for FakeClock {
        fn now_ms(&self) -> u64 {
            1_000
        }
    }

    impl SchedulerSleeper for FakeClock {
        fn sleep(&self, _duration: Duration) {}
    }

    struct FakeIntake;

    impl NotificationIntake for FakeIntake {
        fn admit_notification(
            &self,
            _notification: SchedulerNotification,
        ) -> Result<(), HostError> {
            Ok(())
        }
    }

    let host = Arc::new(FakeHost);
    let time: Arc<dyn BridgeTimeSource> = host.clone();
    assert_eq!(time.bridge_time().expect("bridge time").now_ms(), 1_000);
    let targets = vec![target_spec("light-1")];
    let resolved = host.resolve_targets(&targets).expect("resolved targets");
    assert_eq!(resolved.targets().len(), 1);
    assert_eq!(resolved.targets()[0].light_ids(), ["light-1".to_owned()]);
    let light_ids = vec!["light-1".to_owned()];
    let baseline = host.capture_baseline(&light_ids).expect("baseline");
    assert_eq!(baseline.lights().len(), 1);
    let observed = host.read_observed_state(&light_ids).expect("observed");
    let bounded = host
        .read_observed_state_bounded(&ObservedStateRequest::new(light_ids.clone()))
        .expect("bounded observed");
    assert_eq!(bounded.get("light-1"), Some(&json!({"on": {"on": true}})));
    assert_eq!(observed.get("light-1"), Some(&json!({"on": {"on": true}})));
    let write = LightWrite::new("light-1", light_state(80.0, 0));
    let request = ScheduledWriteRequest::new("job-000000000001", vec![write]);
    let outcome = host.execute_scheduled_write(&request).expect("write outcome");
    assert_eq!(outcome.targets().len(), 1);
    let clock: Arc<dyn SchedulerClock> = Arc::new(FakeClock);
    assert_eq!(clock.now_ms(), 1_000);
    let sleeper: Arc<dyn SchedulerSleeper> = Arc::new(FakeClock);
    sleeper.sleep(Duration::from_millis(1));
    let intake: Arc<dyn NotificationIntake> = Arc::new(FakeIntake);
    let notification: SchedulerNotification = serde_json::from_value(json!({
        "notification_id": "notification-job-000000000001",
        "job_id": "job-000000000001",
        "status": "fired",
        "created_at_ms": 1000,
        "text": "fired",
        "metadata": {}
    }))
    .expect("notification fixture");
    assert_eq!(notification.notification_id(), "notification-job-000000000001");
    intake.admit_notification(notification).expect("intake");
}

struct FakeHost {
    now_ms: AtomicU64,
    time_zone: String,
    resolve_calls: AtomicUsize,
    baseline_calls: AtomicUsize,
    tracked_calls: AtomicUsize,
    tracked: Mutex<BTreeMap<String, TrackedTransition>>,
}

impl FakeHost {
    fn new(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
            time_zone: "Europe/Amsterdam".to_owned(),
            resolve_calls: AtomicUsize::new(0),
            baseline_calls: AtomicUsize::new(0),
            tracked_calls: AtomicUsize::new(0),
            tracked: Mutex::new(BTreeMap::new()),
        }
    }

    fn set_now_ms(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::SeqCst)
    }

    fn baseline_calls(&self) -> usize {
        self.baseline_calls.load(Ordering::SeqCst)
    }

    fn tracked_calls(&self) -> usize {
        self.tracked_calls.load(Ordering::SeqCst)
    }

    fn set_tracked_transition(
        &self,
        light_id: &str,
        remaining_ms: u64,
        expected_state: Option<Value>,
    ) {
        self.tracked.lock().expect("tracked lock").insert(
            light_id.to_owned(),
            TrackedTransition::new(remaining_ms, expected_state),
        );
    }
}

impl BridgeTimeSource for FakeHost {
    fn bridge_time(&self) -> Result<BridgeTime, HostError> {
        Ok(BridgeTime::new(
            self.now_ms.load(Ordering::SeqCst),
            self.time_zone.clone(),
        ))
    }
}

impl TargetResolver for FakeHost {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        let resolved = targets
            .iter()
            .map(|target| {
                let light_id = match (target.id(), target.name()) {
                    (Some(id), _) => id.to_owned(),
                    (None, Some("Desk lamp")) => "light-1".to_owned(),
                    (None, Some("Lamp")) => "light-2".to_owned(),
                    _ => "light-1".to_owned(),
                };
                ResolvedTarget::new(target.clone(), vec![light_id])
            })
            .collect();
        Ok(ResolvedTargets::new(resolved))
    }

    fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError> {
        self.baseline_calls.fetch_add(1, Ordering::SeqCst);
        let lights = light_ids
            .iter()
            .map(|light_id| {
                (
                    light_id.clone(),
                    json!({"on": {"on": true}, "dimming": {"brightness": 50.0}}),
                )
            })
            .collect();
        Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
    }
}

impl TransitionTracker for FakeHost {
    fn tracked_transition(&self, light_id: &str) -> Result<Option<TrackedTransition>, HostError> {
        self.tracked_calls.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .tracked
            .lock()
            .expect("tracked lock")
            .get(light_id)
            .cloned())
    }
}

fn control_for(store: &SchedulerStore, host: &Arc<FakeHost>) -> SchedulerControl {
    let bridge: Arc<dyn BridgeTimeSource> = host.clone();
    let resolver: Arc<dyn TargetResolver> = host.clone();
    let tracker: Arc<dyn TransitionTracker> = host.clone();
    SchedulerControl::new(store.clone(), bridge, resolver, tracker)
}

fn create_request(request_id: &str, trigger: TriggerSelection) -> CreateScheduledRequest {
    CreateScheduledRequest::new(request_id, trigger, write_spec("light-1"))
}

fn expect_control_validation(
    result: Result<impl std::fmt::Debug, ControlError>,
    needle: &str,
) {
    match result {
        Err(ControlError::Validation(message)) => {
            assert!(
                message.contains(needle),
                "expected validation error containing {needle:?}, got {message:?}"
            );
        }
        other => panic!("expected control validation error containing {needle:?}, got {other:?}"),
    }
}

#[test]
fn utc_timestamp_helpers_parse_and_format_round_trip() {
    assert_eq!(format_utc_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(format_utc_ms(1_000_000), "1970-01-01T00:16:40.000Z");
    let parsed = parse_utc_timestamp("2026-12-28T05:30:00.123Z").expect("utc timestamp");
    assert_eq!(format_utc_ms(parsed), "2026-12-28T05:30:00.123Z");
    assert_eq!(
        parse_utc_timestamp("2026-12-28T06:30:00+01:00").expect("positive offset"),
        parse_utc_timestamp("2026-12-28T05:30:00Z").expect("zulu")
    );
    assert_eq!(
        parse_utc_timestamp("2026-12-28T04:30:00-01:00").expect("negative offset"),
        parse_utc_timestamp("2026-12-28T05:30:00Z").expect("zulu")
    );
    let base = parse_utc_timestamp("2026-12-28T05:30:00Z").expect("zulu");
    assert_eq!(
        parse_utc_timestamp("2026-12-28T05:30:00.5Z").expect("fraction"),
        base + 500
    );
    assert_eq!(
        parse_utc_timestamp("2026-12-28T05:30:00.05Z").expect("fraction"),
        base + 50
    );
    assert_eq!(
        parse_utc_timestamp("2026-12-28T05:30:00.005Z").expect("fraction"),
        base + 5
    );
    let leap = parse_utc_timestamp("2024-02-29T00:00:00Z").expect("leap day");
    assert_eq!(format_utc_ms(leap), "2024-02-29T00:00:00.000Z");

    for invalid in [
        "",
        "2026-12-28T05:30:00",
        "2026-12-28 05:30:00Z",
        "2026-12-28T05:30:00.Z",
        "2026-12-28T05:30:00.1234Z",
        "2026-12-28T05:30:00+24:00",
        "2026-12-28T05:30:00+01:60",
        "2026-12-28T05:30:00+0100",
        "2026-13-01T00:00:00Z",
        "2026-01-00T00:00:00Z",
        "2023-02-29T00:00:00Z",
        "2026-04-31T00:00:00Z",
        "2026-12-28T24:00:00Z",
        "2026-12-28T05:60:00Z",
        "2026-12-28T05:30:60Z",
        "1969-12-31T23:59:59Z",
        "20xx-12-28T05:30:00Z",
        "2026-12-28T05:30:00Z trailing",
    ] {
        match parse_utc_timestamp(invalid) {
            Err(SchedulerError::Validation(_)) => {}
            other => panic!("expected validation error for {invalid:?}, got {other:?}"),
        }
    }
}

#[test]
fn control_validation_rejects_bad_requests_without_host_work() {
    let path = store_path("control_validation");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(1_000_000));
    let control = control_for(&store, &host);

    expect_control_validation(
        control.create(create_request("", TriggerSelection::new().delay(1000))),
        "request_id must not be empty",
    );
    expect_control_validation(
        control.create(create_request("req-none", TriggerSelection::new())),
        "exactly one trigger",
    );
    expect_control_validation(
        control.create(create_request(
            "req-many",
            TriggerSelection::new().run_at(2_000_000).delay(1000),
        )),
        "exactly one trigger",
    );
    expect_control_validation(
        control.create(create_request(
            "req-anchor-transition",
            TriggerSelection::new().after_transition_of(vec!["light-1".to_owned()]),
        )),
        "tracked transition",
    );
    expect_control_validation(
        control.create(create_request(
            "req-anchor-job",
            TriggerSelection::new().after_job("job-000000000001"),
        )),
        "was not found",
    );
    let invalid_write: WriteSpec =
        serde_json::from_value(json!({"targets": []})).expect("decode empty write spec");
    expect_control_validation(
        control.create(CreateScheduledRequest::new(
            "req-empty-write",
            TriggerSelection::new().delay(1000),
            invalid_write,
        )),
        "at least one target",
    );
    let invalid_state_write: WriteSpec = serde_json::from_value(json!({
        "targets": [{
            "target": {"kind": "light", "id": "bad id"},
            "state": {"on": {"on": true}}
        }]
    }))
    .expect("decode invalid target");
    expect_control_validation(
        control.create(CreateScheduledRequest::new(
            "req-bad-target",
            TriggerSelection::new().delay(1000),
            invalid_state_write,
        )),
        "invalid characters",
    );
    let invalid_tolerance: DriftTolerance =
        serde_json::from_value(json!({"brightness": 150.0})).expect("decode tolerance");
    expect_control_validation(
        control.create(
            create_request("req-tolerance", TriggerSelection::new().delay(1000))
                .with_drift_tolerance(invalid_tolerance),
        ),
        "brightness must be within",
    );
    assert_eq!(host.resolve_calls(), 0);
    assert_eq!(host.baseline_calls(), 0);
    expect_control_validation(
        control.create(create_request(
            "req-past",
            TriggerSelection::new().run_at(999_999),
        )),
        "must not be in the past",
    );
    assert_eq!(host.resolve_calls(), 0);
    assert_eq!(host.baseline_calls(), 0);
    assert!(store.load().expect("load").jobs().is_empty());
}

#[test]
fn control_enforces_time_bounds_and_pending_cap() {
    let path = store_path("control_bounds");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(1_000_000));
    let control = control_for(&store, &host);
    let now = 1_000_000;

    expect_control_validation(
        control.create(create_request(
            "req-past",
            TriggerSelection::new().run_at(now - 1),
        )),
        "must not be in the past",
    );
    expect_control_validation(
        control.create(create_request(
            "req-too-far",
            TriggerSelection::new().run_at(now + MAX_JOB_DELAY_MS + 1),
        )),
        "at most",
    );
    expect_control_validation(
        control.create(create_request(
            "req-delay-too-far",
            TriggerSelection::new().delay(MAX_JOB_DELAY_MS + 1),
        )),
        "delay_ms must be at most",
    );
    let boundary_run = control
        .create(create_request(
            "req-boundary-run",
            TriggerSelection::new().run_at(now + MAX_JOB_DELAY_MS),
        ))
        .expect("boundary run_at");
    assert_eq!(
        boundary_run.job().summary().scheduled_at_ms(),
        Some(now + MAX_JOB_DELAY_MS)
    );
    let boundary_delay = control
        .create(create_request(
            "req-boundary-delay",
            TriggerSelection::new().delay(MAX_JOB_DELAY_MS),
        ))
        .expect("boundary delay");
    assert_eq!(
        boundary_delay.job().summary().scheduled_at_ms(),
        Some(now + MAX_JOB_DELAY_MS)
    );
    assert_eq!(store.load().expect("load").pending_job_count(), 2);

    for index in 2..MAX_PENDING_JOBS {
        let result = control
            .create(create_request(
                &format!("req-{index}"),
                TriggerSelection::new().delay(1000),
            ))
            .expect("job within cap");
        assert!(result.created());
    }
    assert_eq!(store.load().expect("load").pending_job_count(), MAX_PENDING_JOBS);
    expect_control_validation(
        control.create(create_request(
            "req-over-cap",
            TriggerSelection::new().delay(1000),
        )),
        "pending job limit",
    );
    assert_eq!(store.load().expect("load").pending_job_count(), MAX_PENDING_JOBS);
    let calls_before_duplicate = host.resolve_calls();
    let duplicate = control
        .create(create_request(
            "req-boundary-run",
            TriggerSelection::new().delay(9000),
        ))
        .expect("duplicate request id");
    assert!(!duplicate.created());
    assert_eq!(
        duplicate.job().summary().request_id(),
        "req-boundary-run"
    );
    assert_eq!(host.resolve_calls(), calls_before_duplicate);
}

#[test]
fn control_creates_lists_and_cancels_time_jobs() {
    let path = store_path("control_time_lifecycle");
    let store = SchedulerStore::new(&path);
    let now = 1_000_000;
    let host = Arc::new(FakeHost::new(now));
    let control = control_for(&store, &host);

    let tolerance = DriftTolerance::new(Some(2.5), Some(10), Some(0.05)).expect("tolerance");
    let first = control
        .create(
            create_request(
                "req-run",
                TriggerSelection::new().run_at(now + 60_000),
            )
            .with_on_drift(OnDrift::Proceed)
            .with_include_off(true)
            .with_drift_tolerance(tolerance),
        )
        .expect("create run_at job");
    assert!(first.created());
    assert_eq!(first.job().summary().job_id(), "job-000000000001");
    assert_eq!(first.job().summary().status(), JobStatus::Pending);
    assert_eq!(first.job().summary().trigger(), &Trigger::RunAt { run_at_ms: now + 60_000 });
    assert_eq!(first.job().summary().created_at_ms(), now);
    assert_eq!(first.job().summary().created_at(), format_utc_ms(now));
    assert_eq!(first.job().summary().scheduled_at_ms(), Some(now + 60_000));
    assert_eq!(
        first.job().summary().scheduled_at(),
        Some(format_utc_ms(now + 60_000).as_str())
    );
    assert_eq!(
        first.job().summary().expected_completion_at_ms(),
        Some(now + 65_000)
    );
    assert_eq!(first.job().summary().completed_at_ms(), None);
    assert_eq!(first.job().summary().on_drift(), OnDrift::Proceed);
    assert!(first.job().summary().include_off());
    assert_eq!(first.job().summary().target_count(), 1);
    assert_eq!(first.bridge_time_ms(), now);
    assert_eq!(first.bridge_time(), format_utc_ms(now));
    assert_eq!(first.bridge_time_zone(), "Europe/Amsterdam");
    assert!(first.job().baseline().get("light-1").is_some());
    assert_eq!(first.job().write_spec().targets().len(), 1);
    assert!(first.job().drift_tolerance().is_some());
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);
    let first_value = serde_json::to_value(&first).expect("create result json");
    assert_eq!(first_value["created"], json!(true));
    assert_eq!(first_value["job"]["job_id"], json!("job-000000000001"));
    assert_eq!(
        first_value["job"]["trigger"],
        json!({"type": "run_at", "run_at_ms": now + 60_000})
    );
    assert_eq!(
        first_value["job"]["scheduled_at"],
        json!(format_utc_ms(now + 60_000))
    );
    assert_eq!(
        first_value["job"]["expected_completion_at"],
        json!(format_utc_ms(now + 65_000))
    );
    assert_eq!(
        first_value["job"]["baseline"]["lights"]["light-1"]["on"]["on"],
        json!(true)
    );
    assert_eq!(first_value["job"]["drift_tolerance"]["brightness"], json!(2.5));
    assert_eq!(first_value["bridge_time_ms"], json!(now));
    assert_eq!(first_value["bridge_time"], json!(format_utc_ms(now)));
    assert_eq!(first_value["bridge_time_zone"], json!("Europe/Amsterdam"));

    let second = control
        .create(create_request(
            "req-delay",
            TriggerSelection::new().delay(10_000),
        ))
        .expect("create delay job");
    assert!(second.created());
    assert_eq!(second.job().summary().job_id(), "job-000000000002");
    assert_eq!(second.job().summary().scheduled_at_ms(), Some(now + 10_000));
    assert_eq!(
        second.job().summary().expected_completion_at_ms(),
        Some(now + 15_000)
    );
    assert_eq!(second.job().summary().on_drift(), OnDrift::Abort);
    assert!(!second.job().summary().include_off());

    let compact = control
        .list(ListScheduledRequest::new(false))
        .expect("compact list");
    assert!(!compact.detail());
    assert_eq!(compact.jobs().len(), 2);
    assert!(matches!(compact.jobs()[0], ScheduledJobView::Compact(_)));
    assert_eq!(compact.jobs()[0].job_id(), "job-000000000001");
    assert_eq!(compact.jobs()[1].job_id(), "job-000000000002");
    assert_eq!(compact.bridge_time_zone(), "Europe/Amsterdam");
    let compact_value = serde_json::to_value(&compact).expect("compact list json");
    assert!(compact_value["jobs"][0].get("write_spec").is_none());
    assert!(compact_value["jobs"][0].get("baseline").is_none());
    assert_eq!(
        compact_value["jobs"][0]["status"],
        json!("pending")
    );

    let detail = control
        .list(ListScheduledRequest::new(true))
        .expect("detail list");
    assert!(detail.detail());
    assert_eq!(detail.jobs().len(), 2);
    assert!(matches!(detail.jobs()[0], ScheduledJobView::Detail(_)));
    let detail_value = serde_json::to_value(&detail).expect("detail list json");
    assert_eq!(
        detail_value["jobs"][0]["write_spec"]["targets"][0]["target"]["id"],
        json!("light-1")
    );
    assert_eq!(
        detail_value["jobs"][0]["baseline"]["lights"]["light-1"]["on"]["on"],
        json!(true)
    );

    let cancel = control
        .cancel(CancelScheduledRequest::new("job-000000000001"))
        .expect("cancel pending job");
    assert_eq!(cancel.job_id(), "job-000000000001");
    assert_eq!(cancel.cancelled_job_ids(), ["job-000000000001".to_owned()]);
    assert!(cancel.cascade_cancelled_ids().is_empty());
    assert_eq!(cancel.cancelled_jobs().len(), 1);
    assert_eq!(cancel.cancelled_jobs()[0].status(), TerminalStatus::Cancelled);
    assert_eq!(cancel.cancelled_jobs()[0].completed_at_ms(), now);
    assert_eq!(cancel.cancelled_jobs()[0].completed_at(), format_utc_ms(now));
    let cancel_value = serde_json::to_value(&cancel).expect("cancel result json");
    assert_eq!(
        cancel_value["cancelled_job_ids"],
        json!(["job-000000000001"])
    );
    assert_eq!(cancel_value["cascade_cancelled_ids"], json!([]));
    assert_eq!(cancel_value["cancelled_jobs"][0]["status"], json!("cancelled"));
    assert_eq!(
        cancel_value["cancelled_jobs"][0]["completed_at"],
        json!(format_utc_ms(now))
    );

    let after_cancel = control
        .list(ListScheduledRequest::new(false))
        .expect("list after cancel");
    assert_eq!(
        after_cancel.jobs()[0].status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    match &after_cancel.jobs()[0] {
        ScheduledJobView::Compact(summary) => {
            assert_eq!(summary.completed_at_ms(), Some(now));
            assert_eq!(summary.completed_at(), Some(format_utc_ms(now).as_str()));
        }
        other => panic!("expected compact view, got {other:?}"),
    }
    assert_eq!(after_cancel.jobs()[1].status(), JobStatus::Pending);

    match control.cancel(CancelScheduledRequest::new("job-000000000001")) {
        Err(ControlError::NotPending { job_id, status }) => {
            assert_eq!(job_id, "job-000000000001");
            assert_eq!(
                status,
                JobStatus::Terminal(TerminalStatus::Cancelled)
            );
        }
        other => panic!("expected not pending error, got {other:?}"),
    }
    match control.cancel(CancelScheduledRequest::new("job-999999999999")) {
        Err(ControlError::NotFound { job_id }) => {
            assert_eq!(job_id, "job-999999999999");
        }
        other => panic!("expected not found error, got {other:?}"),
    }
    let invalid = control
        .cancel(CancelScheduledRequest::new("bad id"))
        .expect_err("invalid job id");
    assert_eq!(invalid.kind(), "validation");
}

#[test]
fn control_duplicate_request_returns_existing_job_after_time_advance_and_reload() {
    let path = store_path("control_idempotent");
    let store = SchedulerStore::new(&path);
    let now = 5_000_000;
    let host = Arc::new(FakeHost::new(now));
    let control = control_for(&store, &host);

    let first = control
        .create(create_request(
            "req-dup",
            TriggerSelection::new().run_at(now + 1000),
        ))
        .expect("first create");
    assert!(first.created());
    assert_eq!(first.job().summary().job_id(), "job-000000000001");
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);

    host.set_now_ms(now + 2000);
    let duplicate = control
        .create(create_request(
            "req-dup",
            TriggerSelection::new().run_at(now + 1000),
        ))
        .expect("duplicate create after run_at passed");
    assert!(!duplicate.created());
    assert_eq!(duplicate.job().summary().job_id(), "job-000000000001");
    assert_eq!(duplicate.bridge_time_ms(), now + 2000);
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);

    let reloaded_store = SchedulerStore::new(&path);
    let reloaded_control = control_for(&reloaded_store, &host);
    let after_reload = reloaded_control
        .create(create_request(
            "req-dup",
            TriggerSelection::new().delay(500),
        ))
        .expect("duplicate create after reload");
    assert!(!after_reload.created());
    assert_eq!(after_reload.job().summary().job_id(), "job-000000000001");
    assert_eq!(
        after_reload.job().summary().trigger(),
        &Trigger::RunAt { run_at_ms: now + 1000 }
    );
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);
    assert_eq!(reloaded_store.load().expect("load").jobs().len(), 1);

    let next = reloaded_control
        .create(create_request(
            "req-next",
            TriggerSelection::new().delay(1000),
        ))
        .expect("new request after reload");
    assert!(next.created());
    assert_eq!(next.job().summary().job_id(), "job-000000000002");
    assert_eq!(host.resolve_calls(), 2);
    assert_eq!(host.baseline_calls(), 2);
}

#[test]
fn control_cancel_cascades_pending_after_job_chain_and_rejects_non_pending() {
    let path = store_path("control_cascade");
    let store = SchedulerStore::new(&path);
    let now = 10_000;
    let host = Arc::new(FakeHost::new(now));
    let control = control_for(&store, &host);

    let root = created_job(
        store
            .add_job(now, new_job("root", Trigger::Delay { delay_ms: 1000 }))
            .expect("seed root"),
    );
    let dep_b = created_job(
        store
            .add_job(
                now,
                new_job(
                    "dep-b",
                    Trigger::AfterJob {
                        job_id: root.job_id().to_owned(),
                    },
                ),
            )
            .expect("seed dep b"),
    );
    let dep_c = created_job(
        store
            .add_job(
                now,
                new_job(
                    "dep-c",
                    Trigger::AfterJob {
                        job_id: dep_b.job_id().to_owned(),
                    },
                ),
            )
            .expect("seed dep c"),
    );
    let dep_f = created_job(
        store
            .add_job(
                now,
                new_job(
                    "dep-f",
                    Trigger::AfterJob {
                        job_id: root.job_id().to_owned(),
                    },
                ),
            )
            .expect("seed dep f"),
    );
    let other = created_job(
        store
            .add_job(now, new_job("other", Trigger::Delay { delay_ms: 1000 }))
            .expect("seed other"),
    );
    let other_dep = created_job(
        store
            .add_job(
                now,
                new_job(
                    "other-dep",
                    Trigger::AfterJob {
                        job_id: other.job_id().to_owned(),
                    },
                ),
            )
            .expect("seed other dep"),
    );
    let fired = created_job(
        store
            .add_job(now, new_job("fired", Trigger::Delay { delay_ms: 1000 }))
            .expect("seed fired"),
    );
    store
        .update(|data| {
            data.mark_terminal(
                fired.job_id(),
                TerminalResult::new(TerminalStatus::Fired, now),
            )
        })
        .expect("mark fired terminal");
    let dispatching = created_job(
        store
            .add_job(
                now,
                new_job("dispatching", Trigger::Delay { delay_ms: 1000 }),
            )
            .expect("seed dispatching"),
    );
    let data = store.load().expect("load seeded");
    let mut value = serde_json::to_value(&data).expect("encode seeded");
    let jobs = value["jobs"].as_array_mut().expect("jobs array");
    let target_index = jobs
        .iter()
        .position(|job| job["job_id"] == json!(dispatching.job_id()))
        .expect("dispatching job index");
    jobs[target_index]["status"] = json!("dispatching");
    fs::write(&path, serde_json::to_vec_pretty(&value).expect("encode updated"))
        .expect("write dispatching status");

    let cancel = control
        .cancel(CancelScheduledRequest::new(root.job_id()))
        .expect("cancel root with cascade");
    assert_eq!(cancel.cancelled_job_ids()[0], root.job_id());
    let cancelled_set: std::collections::BTreeSet<&str> =
        cancel.cancelled_job_ids().iter().map(String::as_str).collect();
    let expected_set: std::collections::BTreeSet<&str> = [
        root.job_id(),
        dep_b.job_id(),
        dep_c.job_id(),
        dep_f.job_id(),
    ]
    .into_iter()
    .collect();
    assert_eq!(cancelled_set, expected_set);
    let cascade_set: std::collections::BTreeSet<&str> = cancel
        .cascade_cancelled_ids()
        .iter()
        .map(String::as_str)
        .collect();
    let expected_cascade: std::collections::BTreeSet<&str> =
        [dep_b.job_id(), dep_c.job_id(), dep_f.job_id()]
            .into_iter()
            .collect();
    assert_eq!(cascade_set, expected_cascade);
    assert_eq!(cancel.cancelled_jobs().len(), 4);
    for entry in cancel.cancelled_jobs() {
        assert_eq!(entry.status(), TerminalStatus::Cancelled);
        assert_eq!(entry.completed_at_ms(), now);
        assert_eq!(entry.completed_at(), format_utc_ms(now));
    }
    let cancel_value = serde_json::to_value(&cancel).expect("cancel json");
    assert_eq!(
        cancel_value["cancelled_job_ids"].as_array().expect("ids").len(),
        4
    );
    assert_eq!(
        cancel_value["cascade_cancelled_ids"]
            .as_array()
            .expect("cascade ids")
            .len(),
        3
    );

    let after = store.load().expect("load after cancel");
    for job in after.jobs() {
        let status = job.status();
        if expected_set.contains(job.job_id()) {
            assert_eq!(status, JobStatus::Terminal(TerminalStatus::Cancelled));
        } else if job.job_id() == other.job_id() || job.job_id() == other_dep.job_id() {
            assert_eq!(status, JobStatus::Pending);
        } else if job.job_id() == fired.job_id() {
            assert_eq!(status, JobStatus::Terminal(TerminalStatus::Fired));
        } else {
            assert_eq!(status, JobStatus::Dispatching);
        }
    }

    match control.cancel(CancelScheduledRequest::new(fired.job_id())) {
        Err(ControlError::NotPending { job_id, status }) => {
            assert_eq!(job_id, fired.job_id());
            assert_eq!(status, JobStatus::Terminal(TerminalStatus::Fired));
        }
        other => panic!("expected not pending error, got {other:?}"),
    }
    match control.cancel(CancelScheduledRequest::new(dispatching.job_id())) {
        Err(ControlError::NotPending { job_id, status }) => {
            assert_eq!(job_id, dispatching.job_id());
            assert_eq!(status, JobStatus::Dispatching);
        }
        other => panic!("expected not pending error, got {other:?}"),
    }
    assert_eq!(
        store
            .load()
            .expect("load after rejected cancels")
            .job(dispatching.job_id())
            .expect("dispatching job")
            .status(),
        JobStatus::Dispatching
    );

    let other_cancel = control
        .cancel(CancelScheduledRequest::new(other.job_id()))
        .expect("cancel other");
    assert_eq!(
        other_cancel.cancelled_job_ids(),
        [other.job_id().to_owned(), other_dep.job_id().to_owned()]
    );
    assert_eq!(
        other_cancel.cascade_cancelled_ids(),
        [other_dep.job_id().to_owned()]
    );
}

#[test]
fn control_is_send_sync_for_background_workers() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<SchedulerControl>();
}

fn engine_observed_value(brightness: f64) -> Value {
    json!({"on": {"on": true}, "dimming": {"brightness": brightness}})
}

fn off_observed_value() -> Value {
    json!({"on": {"on": false}, "dimming": {"brightness": 0.0}})
}

fn observed_map(entries: &[(&str, Value)]) -> BTreeMap<String, Value> {
    entries
        .iter()
        .map(|(light_id, value)| ((*light_id).to_owned(), value.clone()))
        .collect()
}

fn baseline_from_observed(observed: &BTreeMap<String, Value>) -> Baseline {
    Baseline::new(observed.clone()).expect("baseline from observed")
}

fn write_spec_for_lights(light_ids: &[&str]) -> WriteSpec {
    write_spec_with_brightness(light_ids, 80.0, 5000)
}

fn write_spec_with_brightness(
    light_ids: &[&str],
    brightness: f64,
    duration_ms: u32,
) -> WriteSpec {
    let targets = light_ids
        .iter()
        .map(|light_id| {
            TargetWriteSpec::new(
                target_spec(light_id),
                light_state(brightness, duration_ms),
            )
            .expect("target write spec")
        })
        .collect();
    WriteSpec::new(targets).expect("multi-target write spec")
}

fn seed_engine_job(
    store: &SchedulerStore,
    now_ms: u64,
    request_id: &str,
    trigger: Trigger,
    light_ids: &[&str],
    baseline: &Baseline,
    options: JobOptions,
) -> ScheduledJob {
    seed_engine_job_with_write_spec(
        store,
        now_ms,
        request_id,
        trigger,
        write_spec_for_lights(light_ids),
        baseline,
        options,
    )
}

fn seed_engine_job_with_write_spec(
    store: &SchedulerStore,
    now_ms: u64,
    request_id: &str,
    trigger: Trigger,
    write_spec: WriteSpec,
    baseline: &Baseline,
    options: JobOptions,
) -> ScheduledJob {
    let job = NewJob::new(request_id, trigger, write_spec, baseline.clone())
        .with_options(options);
    created_job(store.add_job(now_ms, job).expect("seed engine job"))
}

#[derive(Debug, Clone)]
enum FakeWriteResponse {
    Success,
    HostError(String),
    Rejected,
}

struct EngineFakeHost {
    now_ms: AtomicU64,
    observed: Mutex<BTreeMap<String, Value>>,
    observed_requests: Mutex<Vec<(Vec<String>, u64)>>,
    write_requests: Mutex<Vec<ScheduledWriteRequest>>,
    write_plan: Mutex<VecDeque<FakeWriteResponse>>,
    sleep_calls: Mutex<Vec<Duration>>,
    resolve_calls: AtomicUsize,
    resolve_error: Mutex<Option<String>>,
}

impl EngineFakeHost {
    fn new(now_ms: u64, observed: BTreeMap<String, Value>) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
            observed: Mutex::new(observed),
            observed_requests: Mutex::new(Vec::new()),
            write_requests: Mutex::new(Vec::new()),
            write_plan: Mutex::new(VecDeque::new()),
            sleep_calls: Mutex::new(Vec::new()),
            resolve_calls: AtomicUsize::new(0),
            resolve_error: Mutex::new(None),
        }
    }

    fn set_now_ms(&self, now_ms: u64) {
        self.now_ms.store(now_ms, Ordering::SeqCst);
    }

    fn set_observed(&self, light_id: &str, value: Value) {
        self.observed
            .lock()
            .expect("observed lock")
            .insert(light_id.to_owned(), value);
    }

    fn queue_write(&self, response: FakeWriteResponse) {
        self.write_plan
            .lock()
            .expect("write plan lock")
            .push_back(response);
    }

    fn set_resolve_error(&self, message: &str) {
        *self.resolve_error.lock().expect("resolve error lock") =
            Some(message.to_owned());
    }

    fn write_requests(&self) -> Vec<ScheduledWriteRequest> {
        self.write_requests
            .lock()
            .expect("write requests lock")
            .clone()
    }

    fn write_call_count(&self) -> usize {
        self.write_requests
            .lock()
            .expect("write requests lock")
            .len()
    }

    fn observed_requests(&self) -> Vec<(Vec<String>, u64)> {
        self.observed_requests
            .lock()
            .expect("observed requests lock")
            .clone()
    }

    fn sleep_calls(&self) -> Vec<Duration> {
        self.sleep_calls.lock().expect("sleep calls lock").clone()
    }

    fn resolve_calls(&self) -> usize {
        self.resolve_calls.load(Ordering::SeqCst)
    }
}

impl TargetResolver for EngineFakeHost {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
        self.resolve_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(message) = self
            .resolve_error
            .lock()
            .expect("resolve error lock")
            .clone()
        {
            return Err(HostError::new(message));
        }
        let resolved = targets
            .iter()
            .map(|target| {
                let light_id = target
                    .id()
                    .or_else(|| target.name())
                    .ok_or_else(|| HostError::new("target is missing a selector"))?
                    .to_owned();
                Ok(ResolvedTarget::new(target.clone(), vec![light_id]))
            })
            .collect::<Result<Vec<_>, HostError>>()?;
        Ok(ResolvedTargets::new(resolved))
    }

    fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError> {
        let observed = self.observed.lock().expect("observed lock");
        let lights = light_ids
            .iter()
            .map(|light_id| {
                (
                    light_id.clone(),
                    observed
                        .get(light_id)
                        .cloned()
                        .unwrap_or(Value::Null),
                )
            })
            .collect();
        Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
    }
}

impl ObservedStateReader for EngineFakeHost {
    fn read_observed_state(&self, light_ids: &[String]) -> Result<ObservedState, HostError> {
        self.read_observed_state_bounded(&ObservedStateRequest::new(light_ids.to_vec()))
    }

    fn read_observed_state_bounded(
        &self,
        request: &ObservedStateRequest,
    ) -> Result<ObservedState, HostError> {
        self.observed_requests
            .lock()
            .expect("observed requests lock")
            .push((request.light_ids().to_vec(), request.max_age_ms()));
        let observed = self.observed.lock().expect("observed lock");
        let mut lights = BTreeMap::new();
        for light_id in request.light_ids() {
            if let Some(value) = observed.get(light_id) {
                lights.insert(light_id.clone(), value.clone());
            }
        }
        Ok(ObservedState::new(lights))
    }
}

impl ScheduledWriteExecutor for EngineFakeHost {
    fn execute_scheduled_write(
        &self,
        request: &ScheduledWriteRequest,
    ) -> Result<ScheduledWriteOutcome, HostError> {
        self.write_requests
            .lock()
            .expect("write requests lock")
            .push(request.clone());
        let response = self
            .write_plan
            .lock()
            .expect("write plan lock")
            .pop_front()
            .unwrap_or(FakeWriteResponse::Success);
        let observed = self.observed.lock().expect("observed lock").clone();
        let now_ms = self.now_ms.load(Ordering::SeqCst);
        match response {
            FakeWriteResponse::HostError(message) => Err(HostError::new(message)),
            FakeWriteResponse::Rejected => {
                let targets = request
                    .writes()
                    .iter()
                    .map(|write| {
                        let mut result =
                            TargetResult::new(write.light_id(), TargetResultStatus::Rejected)
                                .with_verified(false, Vec::new())
                                .with_diagnostics(vec![
                                    "bridge rejected the write".to_owned(),
                                ]);
                        if let Some(value) = observed.get(write.light_id()) {
                            result = result.with_pre_state(value.clone());
                        }
                        result
                    })
                    .collect();
                Ok(ScheduledWriteOutcome::new(targets))
            }
            FakeWriteResponse::Success => {
                let targets = request
                    .writes()
                    .iter()
                    .map(|write| {
                        let pre = observed
                            .get(write.light_id())
                            .cloned()
                            .unwrap_or(Value::Null);
                        let post = json!({
                            "on": {"on": true},
                            "dimming": {"brightness": 80.0}
                        });
                        let duration = write
                            .state()
                            .dynamics()
                            .and_then(|dynamics| dynamics.duration_ms());
                        let confirmed_at = duration
                            .map(|value| now_ms + u64::from(value))
                            .unwrap_or(now_ms);
                        TargetResult::new(
                            write.light_id(),
                            TargetResultStatus::AppliedVerified,
                        )
                        .with_states(pre, post)
                        .with_changed_fields(vec!["dimming".to_owned()])
                        .with_diagnostics(vec!["ok".to_owned()])
                        .with_verified(true, Vec::new())
                        .with_timing(
                            Some(now_ms),
                            Some(confirmed_at),
                            duration,
                            duration.map(|value| now_ms + u64::from(value)),
                        )
                    })
                    .collect();
                Ok(ScheduledWriteOutcome::new(targets))
            }
        }
    }
}

impl SchedulerClock for EngineFakeHost {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

impl SchedulerSleeper for EngineFakeHost {
    fn sleep(&self, duration: Duration) {
        self.sleep_calls
            .lock()
            .expect("sleep calls lock")
            .push(duration);
        let millis = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        self.now_ms.fetch_add(millis, Ordering::SeqCst);
    }
}

fn engine_for(store: &SchedulerStore, host: &Arc<EngineFakeHost>) -> SchedulerEngine {
    let resolver: Arc<dyn TargetResolver> = host.clone();
    let observed: Arc<dyn ObservedStateReader> = host.clone();
    let executor: Arc<dyn ScheduledWriteExecutor> = host.clone();
    let clock: Arc<dyn SchedulerClock> = host.clone();
    let sleeper: Arc<dyn SchedulerSleeper> = host.clone();
    SchedulerEngine::new(
        store.clone(),
        EngineHost::new(resolver, observed, executor, clock, sleeper),
    )
}

#[test]
fn engine_fires_due_time_job_once_and_persists_results() {
    let path = store_path("engine_fire_once");
    let store = SchedulerStore::new(&path);
    let now = 10_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-fire",
        Trigger::Delay { delay_ms: 5_000 },
        &["light-1"],
        &baseline,
        JobOptions::new().with_bridge_time_zone("Europe/Amsterdam"),
    );
    let engine = engine_for(&store, &host);

    let readiness = engine.readiness().expect("readiness before due");
    assert_eq!(readiness.now_ms(), now);
    assert_eq!(readiness.next_due_at_ms(), Some(now + 5_000));
    assert_eq!(readiness.wait_ms(), Some(5_000));
    assert!(!readiness.is_due());
    assert!(host.sleep_calls().is_empty());
    assert!(engine.run_due_job().expect("before due").is_none());
    assert_eq!(host.write_call_count(), 0);
    assert_eq!(
        store
            .load()
            .expect("pending store")
            .job(job.job_id())
            .expect("pending job")
            .status(),
        JobStatus::Pending
    );

    host.set_now_ms(now + 5_000);
    let readiness = engine.readiness().expect("readiness when due");
    assert_eq!(readiness.wait_ms(), Some(0));
    assert!(readiness.is_due());
    let report = engine
        .run_due_job()
        .expect("run due job")
        .expect("due job report");
    assert_eq!(report.job_id(), job.job_id());
    assert_eq!(report.status(), TerminalStatus::Fired);
    let terminal = report.terminal();
    assert_eq!(terminal.attempts(), 1);
    assert_eq!(terminal.targets().len(), 1);
    let target = &terminal.targets()[0];
    assert_eq!(target.light_id(), "light-1");
    assert_eq!(target.status(), TargetResultStatus::AppliedVerified);
    assert!(target.verified());
    assert!(!target.skipped());
    assert_eq!(target.changed_fields(), ["dimming".to_owned()]);
    assert_eq!(target.diagnostics(), ["ok".to_owned()]);
    assert_eq!(target.pre_state(), Some(&engine_observed_value(40.0)));
    assert_eq!(
        target.post_state(),
        Some(&json!({
            "on": {"on": true},
            "dimming": {"brightness": 80.0}
        }))
    );
    assert_eq!(target.written_at_ms(), Some(now + 5_000));
    assert_eq!(target.confirmed_at_ms(), Some(now + 10_000));
    assert_eq!(target.transition_duration_ms(), Some(5_000));
    assert_eq!(target.transition_ends_at_ms(), Some(now + 10_000));

    assert_eq!(host.write_call_count(), 1);
    let requests = host.write_requests();
    assert_eq!(
        requests[0].verification(),
        WriteVerification::default_enabled()
    );
    assert_eq!(requests[0].writes()[0].light_id(), "light-1");
    let observed_requests = host.observed_requests();
    assert_eq!(observed_requests.len(), 1);
    assert_eq!(observed_requests[0].0, ["light-1".to_owned()]);
    assert!(observed_requests[0].1 > 0);
    assert!(observed_requests[0].1 <= MAX_OBSERVED_MAX_AGE_MS);
    assert!(host.sleep_calls().is_empty());

    assert!(engine.run_due_job().expect("second due check").is_none());
    assert_eq!(host.write_call_count(), 1);

    let data = store.load().expect("load after fire");
    let stored = data.job(job.job_id()).expect("stored fired job");
    assert_eq!(stored.status(), JobStatus::Terminal(TerminalStatus::Fired));
    assert_eq!(stored.terminal_result().expect("stored terminal").attempts(), 1);
    assert_eq!(data.notifications().len(), 1);
    let notification = &data.notifications()[0];
    assert_eq!(
        notification.notification_id(),
        notification_id_for_job(job.job_id())
    );
    assert_eq!(notification.job_id(), job.job_id());
    assert_eq!(notification.status(), TerminalStatus::Fired);
    assert!(notification.text().contains(job.job_id()));
    assert_eq!(notification.metadata()["job_id"], json!(job.job_id()));
    assert_eq!(notification.metadata()["status"], json!("fired"));
    assert_eq!(notification.metadata()["attempts"], json!(1));
    assert_eq!(
        notification.metadata()["skipped_light_ids"],
        json!([])
    );
    let metadata = notification.metadata();
    assert_eq!(
        metadata["notification_id"],
        json!(notification.notification_id())
    );
    assert_eq!(metadata["request_id"], json!("req-fire"));
    assert_eq!(metadata["created_at_ms"], json!(now));
    assert_eq!(metadata["created_at"], json!(format_utc_ms(now)));
    assert_eq!(metadata["scheduled_at_ms"], json!(now + 5_000));
    assert_eq!(
        metadata["scheduled_at"],
        json!(format_utc_ms(now + 5_000))
    );
    assert_eq!(metadata["completed_at_ms"], json!(terminal.completed_at_ms()));
    assert_eq!(
        metadata["completed_at"],
        json!(format_utc_ms(terminal.completed_at_ms()))
    );
    assert_eq!(metadata["bridge_time_zone"], json!("Europe/Amsterdam"));
    assert_eq!(
        metadata["trigger"],
        json!({"type": "delay", "delay_ms": 5_000})
    );
    assert_eq!(metadata["anchor"], Value::Null);
    assert_eq!(metadata["attempts"], json!(1));
    assert_eq!(metadata["target_count"], json!(1));
    assert_eq!(metadata["targets_truncated"], json!(false));
    assert!(metadata.get("origin_session_id").is_none());
    let targets = metadata["targets"].as_array().expect("metadata targets");
    assert_eq!(targets.len(), 1);
    assert_eq!(targets[0]["light_id"], json!("light-1"));
    assert_eq!(targets[0]["status"], json!("applied_verified"));
    assert_eq!(targets[0]["skipped"], json!(false));
    assert_eq!(targets[0]["verified"], json!(true));
    assert_eq!(targets[0]["changed_fields"], json!(["dimming"]));
    assert_eq!(targets[0]["diagnostics"], json!(["ok"]));
    assert_eq!(targets[0]["drift_fields"], json!([]));
    assert_eq!(targets[0]["written_at_ms"], json!(now + 5_000));
    assert_eq!(targets[0]["confirmed_at_ms"], json!(now + 10_000));
    assert_eq!(targets[0]["transition_duration_ms"], json!(5_000));
    assert_eq!(targets[0]["transition_ends_at_ms"], json!(now + 10_000));
    assert_eq!(metadata["skipped_light_ids"], json!([]));
    assert_eq!(metadata["skipped_details"], json!([]));
    assert_eq!(metadata["drifted_light_ids"], json!([]));
    assert_eq!(metadata["drift_change_count"], json!(0));
    assert_eq!(metadata["drift_details"], json!([]));
    assert_eq!(metadata["diagnostics"], json!(terminal.diagnostics()));
    assert_eq!(metadata["diagnostics_truncated"], json!(false));
    assert_eq!(
        metadata["result_ref"],
        json!({
            "store_file": SCHEDULER_STORE_FILE,
            "job_id": job.job_id(),
            "notification_id": notification.notification_id(),
        })
    );
    assert!(
        serde_json::to_string(metadata).expect("metadata JSON").len()
            <= MAX_NOTIFICATION_METADATA_BYTES
    );

    let reloaded = SchedulerStore::new(&path).load().expect("reload store");
    assert_eq!(
        reloaded.job(job.job_id()).expect("reloaded job").status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert_eq!(
        reloaded
            .job(job.job_id())
            .expect("reloaded job")
            .bridge_time_zone(),
        Some("Europe/Amsterdam")
    );
    assert_eq!(reloaded.notifications().len(), 1);
}

#[test]
fn notification_metadata_rejects_oversized_metadata() {
    let notification: SchedulerNotification = serde_json::from_value(json!({
        "notification_id": "notification-job-000000000001",
        "job_id": "job-000000000001",
        "status": "fired",
        "created_at_ms": 1_000,
        "text": "Hue scheduled job job-000000000001 fired",
        "metadata": {
            "blob": "x".repeat(MAX_NOTIFICATION_METADATA_BYTES),
        }
    }))
    .expect("notification JSON");
    let error = notification
        .validate()
        .expect_err("oversized metadata must be rejected");
    assert!(
        error
            .to_string()
            .contains("notification metadata must be at most"),
        "{error}"
    );
}

#[test]
fn engine_claims_earliest_due_time_job_first() {
    let path = store_path("engine_due_order");
    let store = SchedulerStore::new(&path);
    let now = 20_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let later = seed_engine_job(
        &store,
        now,
        "req-later",
        Trigger::Delay { delay_ms: 3_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let earlier = seed_engine_job(
        &store,
        now,
        "req-earlier",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 5_000);
    let reports = engine.run_due_jobs().expect("run all due jobs");
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].job_id(), earlier.job_id());
    assert_eq!(reports[1].job_id(), later.job_id());
    assert_eq!(reports[0].status(), TerminalStatus::Fired);
    assert_eq!(reports[1].status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 2);
    assert!(engine.run_due_jobs().expect("no more due").is_empty());
}

#[test]
fn engine_drift_aborts_by_default_and_skips_writes() {
    let path = store_path("engine_drift_abort");
    let store = SchedulerStore::new(&path);
    let now = 30_000;
    let baseline_observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&baseline_observed);
    let host = Arc::new(EngineFakeHost::new(now, baseline_observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-drift-abort",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_observed("light-1", engine_observed_value(90.0));
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run drift job")
        .expect("drift report");
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(report.terminal().attempts(), 0);
    assert_eq!(host.write_call_count(), 0);
    assert!(host.sleep_calls().is_empty());
    let target = &report.terminal().targets()[0];
    assert_eq!(target.light_id(), "light-1");
    assert_eq!(target.status(), TargetResultStatus::DriftAborted);
    assert_eq!(target.pre_state(), Some(&engine_observed_value(90.0)));
    assert_eq!(target.drift().len(), 1);
    assert_eq!(target.drift()[0].field(), "dimming.brightness");
    assert_eq!(target.drift()[0].baseline(), &json!(40.0));
    assert_eq!(target.drift()[0].observed(), &json!(90.0));

    let data = store.load().expect("load aborted store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::AbortedStateDrift)
    );
    assert_eq!(data.notifications().len(), 1);
    assert_eq!(
        data.notifications()[0].status(),
        TerminalStatus::AbortedStateDrift
    );
    assert_eq!(
        data.notifications()[0].notification_id(),
        notification_id_for_job(job.job_id())
    );
    assert_eq!(
        data.notifications()[0].metadata()["drifted_light_ids"],
        json!(["light-1"])
    );
    let metadata = data.notifications()[0].metadata();
    assert_eq!(metadata["drift_change_count"], json!(1));
    assert_eq!(metadata["drift_details_truncated"], json!(false));
    let drift_details = metadata["drift_details"]
        .as_array()
        .expect("drift details");
    assert_eq!(drift_details.len(), 1);
    assert_eq!(drift_details[0]["light_id"], json!("light-1"));
    assert_eq!(drift_details[0]["field"], json!("dimming.brightness"));
    assert_eq!(drift_details[0]["baseline"], json!(40.0));
    assert_eq!(drift_details[0]["observed"], json!(90.0));
    assert_eq!(
        metadata["targets"][0]["drift_fields"],
        json!(["dimming.brightness"])
    );
    assert_eq!(metadata["bridge_time_zone"], json!("unknown"));
    assert_eq!(metadata["anchor"], Value::Null);
}

#[test]
fn engine_notification_metadata_carries_origin_session_id() {
    let path = store_path("engine_origin_notification");
    let store = SchedulerStore::new(&path);
    let now = 20_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let origin = ScheduledJobOrigin::new("ses_engine_origin").expect("origin");
    let job = seed_engine_job(
        &store,
        now,
        "req-origin-fire",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new()
            .with_bridge_time_zone("Europe/Amsterdam")
            .with_origin(origin),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run origin job")
        .expect("origin report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    let data = store.load().expect("load notifications");
    assert_eq!(data.notifications().len(), 1);
    let notification = &data.notifications()[0];
    assert_eq!(
        notification.metadata()["origin_session_id"],
        json!("ses_engine_origin")
    );
    assert_eq!(
        notification.metadata()["job_id"],
        json!(job.job_id())
    );
    assert!(
        serde_json::to_string(notification.metadata())
            .expect("metadata JSON")
            .len()
            <= MAX_NOTIFICATION_METADATA_BYTES
    );
}

#[test]
fn engine_drift_proceed_writes_and_records_drift() {
    let path = store_path("engine_drift_proceed");
    let store = SchedulerStore::new(&path);
    let now = 40_000;
    let baseline_observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&baseline_observed);
    let host = Arc::new(EngineFakeHost::new(now, baseline_observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-drift-proceed",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new().with_on_drift(OnDrift::Proceed),
    );
    host.set_observed("light-1", engine_observed_value(90.0));
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run proceed job")
        .expect("proceed report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 1);
    let target = &report.terminal().targets()[0];
    assert_eq!(target.status(), TargetResultStatus::AppliedVerified);
    assert_eq!(target.drift().len(), 1);
    assert_eq!(target.drift()[0].field(), "dimming.brightness");
    assert_eq!(
        store
            .load()
            .expect("load store")
            .job(job.job_id())
            .expect("job")
            .status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert_eq!(
        store.load().expect("load notifications").notifications()[0].status(),
        TerminalStatus::Fired
    );
}

#[test]
fn engine_drift_tolerance_accepts_bounded_differences_and_rejects_larger() {
    let path = store_path("engine_drift_tolerance");
    let store = SchedulerStore::new(&path);
    let now = 50_000;
    let baseline_value = json!({
        "on": {"on": true},
        "dimming": {"brightness": 40.0},
        "color_temperature": {"mirek": 300},
        "color": {"xy": {"x": 0.3, "y": 0.4}}
    });
    let baseline_observed = observed_map(&[("light-1", baseline_value.clone())]);
    let baseline = Baseline::new(baseline_observed.clone()).expect("baseline");
    let tolerance =
        DriftTolerance::new(Some(2.5), Some(10), Some(0.05)).expect("drift tolerance");
    let within = json!({
        "on": {"on": true},
        "dimming": {"brightness": 42.0},
        "color_temperature": {"mirek": 308},
        "color": {"xy": {"x": 0.33, "y": 0.42}}
    });
    let host = Arc::new(EngineFakeHost::new(now, observed_map(&[("light-1", within)])));
    let job = seed_engine_job(
        &store,
        now,
        "req-tolerance-ok",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new().with_drift_tolerance(tolerance.clone()),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run within tolerance")
        .expect("within tolerance report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 1);
    assert!(report.terminal().targets()[0].drift().is_empty());
    assert_eq!(
        store
            .load()
            .expect("load store")
            .job(job.job_id())
            .expect("job")
            .status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );

    let beyond = json!({
        "on": {"on": true},
        "dimming": {"brightness": 42.0},
        "color_temperature": {"mirek": 320},
        "color": {"xy": {"x": 0.33, "y": 0.42}}
    });
    host.set_observed("light-1", beyond);
    let second = seed_engine_job(
        &store,
        now + 1_000,
        "req-tolerance-fail",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new().with_drift_tolerance(tolerance),
    );
    host.set_now_ms(now + 2_000);
    let report = engine
        .run_due_job()
        .expect("run beyond tolerance")
        .expect("beyond tolerance report");
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(host.write_call_count(), 1);
    let target = &report.terminal().targets()[0];
    assert_eq!(target.status(), TargetResultStatus::DriftAborted);
    assert_eq!(target.drift().len(), 1);
    assert_eq!(target.drift()[0].field(), "color_temperature.mirek");
    assert_eq!(
        store
            .load()
            .expect("load store")
            .job(second.job_id())
            .expect("second job")
            .status(),
        JobStatus::Terminal(TerminalStatus::AbortedStateDrift)
    );
}

#[test]
fn engine_default_drift_tolerance_accepts_hue_quantized_values() {
    let path = store_path("engine_drift_default_tolerance");
    let store = SchedulerStore::new(&path);
    let now = 55_000;
    let baseline_value = json!({
        "on": {"on": true},
        "dimming": {"brightness": 40.0},
        "color_temperature": {"mirek": 300},
        "color": {"xy": {"x": 0.3, "y": 0.4}}
    });
    let baseline_observed = observed_map(&[("light-1", baseline_value.clone())]);
    let baseline = Baseline::new(baseline_observed.clone()).expect("baseline");
    let within = json!({
        "on": {"on": true},
        "dimming": {"brightness": 40.49},
        "color_temperature": {"mirek": 301},
        "color": {"xy": {"x": 0.304, "y": 0.396}}
    });
    let host = Arc::new(EngineFakeHost::new(now, observed_map(&[("light-1", within)])));
    let job = seed_engine_job(
        &store,
        now,
        "req-default-tolerance-ok",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run within default tolerance")
        .expect("within default tolerance report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert!(report.terminal().targets()[0].drift().is_empty());
    assert_eq!(host.write_call_count(), 1);
    assert_eq!(
        store
            .load()
            .expect("load store")
            .job(job.job_id())
            .expect("job")
            .status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );

    let beyond_brightness = json!({
        "on": {"on": true},
        "dimming": {"brightness": 40.51},
        "color_temperature": {"mirek": 300},
        "color": {"xy": {"x": 0.3, "y": 0.4}}
    });
    host.set_observed("light-1", beyond_brightness);
    let second = seed_engine_job(
        &store,
        now + 1_000,
        "req-default-tolerance-brightness",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 2_000);
    let report = engine
        .run_due_job()
        .expect("run beyond brightness tolerance")
        .expect("brightness drift report");
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(report.terminal().targets()[0].drift()[0].field(), "dimming.brightness");
    assert_eq!(
        store
            .load()
            .expect("load store")
            .job(second.job_id())
            .expect("second job")
            .status(),
        JobStatus::Terminal(TerminalStatus::AbortedStateDrift)
    );
}

#[test]
fn engine_skips_off_lights_unless_include_off() {
    let path = store_path("engine_off_skip");
    let store = SchedulerStore::new(&path);
    let now = 60_000;
    let observed = observed_map(&[
        ("light-1", engine_observed_value(40.0)),
        ("light-2", off_observed_value()),
    ]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-off-skip",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1", "light-2"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run off skip job")
        .expect("off skip report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(report.terminal().attempts(), 1);
    assert_eq!(host.write_call_count(), 1);
    let requests = host.write_requests();
    assert_eq!(requests[0].writes().len(), 1);
    assert_eq!(requests[0].writes()[0].light_id(), "light-1");
    let targets = report.terminal().targets();
    assert_eq!(targets.len(), 2);
    let light_one = targets
        .iter()
        .find(|target| target.light_id() == "light-1")
        .expect("light-1 result");
    let light_two = targets
        .iter()
        .find(|target| target.light_id() == "light-2")
        .expect("light-2 result");
    assert_eq!(light_one.status(), TargetResultStatus::AppliedVerified);
    assert_eq!(light_two.status(), TargetResultStatus::SkippedOff);
    assert!(light_two.skipped());
    assert_eq!(light_two.pre_state(), Some(&off_observed_value()));
    let data = store.load().expect("load off skip store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert_eq!(
        data.notifications()[0].metadata()["skipped_light_ids"],
        json!(["light-2"])
    );

    let target_off = json!({
        "on": {"on": false},
        "dimming": {"brightness": 0.0}
    });
    let include_observed = observed_map(&[("light-2", target_off.clone())]);
    let include_baseline = Baseline::new(include_observed.clone()).expect("baseline");
    let include_host = Arc::new(EngineFakeHost::new(now + 2_000, include_observed));
    let include_path = store_path("engine_include_off");
    let include_store = SchedulerStore::new(&include_path);
    let include_job = seed_engine_job(
        &include_store,
        now + 2_000,
        "req-include-off",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-2"],
        &include_baseline,
        JobOptions::new().with_include_off(true),
    );
    include_host.set_now_ms(now + 3_000);
    let include_engine = engine_for(&include_store, &include_host);
    let include_report = include_engine
        .run_due_job()
        .expect("run include off job")
        .expect("include off report");
    assert_eq!(include_report.status(), TerminalStatus::Fired);
    assert_eq!(include_host.write_call_count(), 1);
    assert_eq!(
        include_host.write_requests()[0].writes()[0].light_id(),
        "light-2"
    );
    assert_eq!(
        include_report.terminal().targets()[0].status(),
        TargetResultStatus::AppliedVerified
    );
    assert_eq!(
        include_store
            .load()
            .expect("load include store")
            .job(include_job.job_id())
            .expect("include job")
            .status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
}

#[test]
fn engine_all_skipped_job_fires_without_write() {
    let path = store_path("engine_all_skipped");
    let store = SchedulerStore::new(&path);
    let now = 70_000;
    let observed = observed_map(&[("light-2", off_observed_value())]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-all-skipped",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-2"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run all skipped")
        .expect("all skipped report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(report.terminal().attempts(), 0);
    assert_eq!(host.write_call_count(), 0);
    assert!(host.sleep_calls().is_empty());
    assert_eq!(report.terminal().targets().len(), 1);
    let target = &report.terminal().targets()[0];
    assert_eq!(target.light_id(), "light-2");
    assert_eq!(target.status(), TargetResultStatus::SkippedOff);
    assert!(target.skipped());
    let data = store.load().expect("load all skipped store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert_eq!(data.notifications().len(), 1);
    assert_eq!(
        data.notifications()[0].status(),
        TerminalStatus::Fired
    );
    assert_eq!(
        data.notifications()[0].metadata()["skipped_light_ids"],
        json!(["light-2"])
    );
    let metadata = data.notifications()[0].metadata();
    assert_eq!(metadata["skipped_details_truncated"], json!(false));
    let skipped_details = metadata["skipped_details"]
        .as_array()
        .expect("skipped details");
    assert_eq!(skipped_details.len(), 1);
    assert_eq!(skipped_details[0]["light_id"], json!("light-2"));
    assert_eq!(skipped_details[0]["status"], json!("skipped_off"));
}

#[test]
fn engine_retries_failed_writes_then_succeeds_within_window() {
    let path = store_path("engine_retry_success");
    let store = SchedulerStore::new(&path);
    let now = 80_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    host.queue_write(FakeWriteResponse::Rejected);
    host.queue_write(FakeWriteResponse::HostError("bridge timeout".to_owned()));
    host.queue_write(FakeWriteResponse::Success);
    let job = seed_engine_job(
        &store,
        now,
        "req-retry-success",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run retry job")
        .expect("retry report");
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(report.terminal().attempts(), 3);
    assert_eq!(host.write_call_count(), 3);
    assert_eq!(
        host.sleep_calls(),
        vec![Duration::from_millis(5_000), Duration::from_millis(15_000)]
    );
    assert_eq!(
        report.terminal().completed_at_ms(),
        now + 1_000 + 20_000
    );
    let diagnostics = report.terminal().diagnostics();
    assert!(diagnostics.iter().any(|line| line.contains("attempt 1 failed")));
    assert!(diagnostics.iter().any(|line| line.contains("attempt 2 failed")));
    assert_eq!(
        report.terminal().targets()[0].status(),
        TargetResultStatus::AppliedVerified
    );
    let data = store.load().expect("load retry store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert_eq!(
        data.job(job.job_id())
            .expect("job")
            .terminal_result()
            .expect("terminal")
            .attempts(),
        3
    );
    assert_eq!(
        data.notifications()[0].metadata()["attempts"],
        json!(3)
    );
}

#[test]
fn engine_retry_exhaustion_marks_failed_within_thirty_seconds() {
    let path = store_path("engine_retry_exhaustion");
    let store = SchedulerStore::new(&path);
    let now = 90_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    for index in 0..MAX_WRITE_ATTEMPTS {
        host.queue_write(FakeWriteResponse::HostError(format!(
            "bridge failure {index}"
        )));
    }
    let job = seed_engine_job(
        &store,
        now,
        "req-retry-exhaustion",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run retry exhaustion")
        .expect("exhaustion report");
    assert_eq!(report.status(), TerminalStatus::Failed);
    assert_eq!(report.terminal().attempts(), 3);
    assert_eq!(host.write_call_count(), 3);
    let sleeps = host.sleep_calls();
    assert_eq!(
        sleeps,
        vec![Duration::from_millis(5_000), Duration::from_millis(15_000)]
    );
    let elapsed_ms: u64 = sleeps
        .iter()
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .sum();
    assert!(elapsed_ms <= RETRY_WINDOW_MS);
    assert_eq!(
        report.terminal().completed_at_ms(),
        now + 1_000 + elapsed_ms
    );
    let target = &report.terminal().targets()[0];
    assert_eq!(target.status(), TargetResultStatus::Rejected);
    assert!(target.diagnostics()[0].contains("scheduled write host error"));
    let diagnostics = report.terminal().diagnostics();
    assert!(diagnostics.iter().any(|line| line.contains("attempt 3 failed")));
    let data = store.load().expect("load failed store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Failed)
    );
    assert_eq!(data.notifications().len(), 1);
    assert_eq!(
        data.notifications()[0].status(),
        TerminalStatus::Failed
    );
    assert_eq!(
        data.notifications()[0].metadata()["status"],
        json!("failed")
    );
}

#[test]
fn engine_recovery_marks_overdue_pending_and_interrupted_dispatch_missed() {
    let path = store_path("engine_recovery");
    let store = SchedulerStore::new(&path);
    let created_at = 100_000;
    let restart_at = 200_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let overdue = seed_engine_job(
        &store,
        created_at,
        "req-overdue",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let future = seed_engine_job(
        &store,
        created_at,
        "req-future",
        Trigger::Delay { delay_ms: 150_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let anchor = created_job(
        store
            .add_job(
                created_at,
                NewJob::new(
                    "req-anchor",
                    Trigger::AfterJob {
                        job_id: overdue.job_id().to_owned(),
                    },
                    write_spec_for_lights(&["light-1"]),
                    baseline.clone(),
                ),
            )
            .expect("seed anchor job"),
    );
    let interrupted = seed_engine_job(
        &store,
        created_at,
        "req-interrupted",
        Trigger::Delay { delay_ms: 150_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let data = store.load().expect("load seeded");
    let mut value = serde_json::to_value(&data).expect("encode seeded");
    let jobs = value["jobs"].as_array_mut().expect("jobs array");
    let index = jobs
        .iter()
        .position(|job| job["job_id"] == json!(interrupted.job_id()))
        .expect("interrupted job index");
    jobs[index]["status"] = json!("dispatching");
    fs::write(
        &path,
        serde_json::to_vec_pretty(&value).expect("encode edited store"),
    )
    .expect("write edited store");

    let host = Arc::new(EngineFakeHost::new(restart_at, observed));
    let engine = engine_for(&store, &host);
    let report = engine.recover().expect("recover store");
    assert_eq!(report.missed_pending(), [overdue.job_id().to_owned()]);
    assert_eq!(report.missed_dispatching(), [interrupted.job_id().to_owned()]);
    assert_eq!(report.missed_count(), 2);
    assert_eq!(host.write_call_count(), 0);
    assert_eq!(host.resolve_calls(), 0);
    assert!(host.observed_requests().is_empty());
    assert!(host.sleep_calls().is_empty());

    let recovered = store.load().expect("load recovered store");
    assert_eq!(
        recovered.job(overdue.job_id()).expect("overdue").status(),
        JobStatus::Terminal(TerminalStatus::Missed)
    );
    assert_eq!(
        recovered
            .job(interrupted.job_id())
            .expect("interrupted")
            .status(),
        JobStatus::Terminal(TerminalStatus::Missed)
    );
    assert_eq!(
        recovered.job(future.job_id()).expect("future").status(),
        JobStatus::Pending
    );
    assert_eq!(
        recovered.job(anchor.job_id()).expect("anchor").status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    assert_eq!(recovered.notifications().len(), 3);
    let overdue_notification = recovered
        .notifications()
        .iter()
        .find(|notification| notification.job_id() == overdue.job_id())
        .expect("overdue notification");
    assert_eq!(overdue_notification.status(), TerminalStatus::Missed);
    assert_eq!(
        overdue_notification.notification_id(),
        notification_id_for_job(overdue.job_id())
    );
    assert_eq!(overdue_notification.created_at_ms(), restart_at);
    assert_eq!(
        overdue_notification.metadata()["status"],
        json!("missed")
    );
    let interrupted_notification = recovered
        .notifications()
        .iter()
        .find(|notification| notification.job_id() == interrupted.job_id())
        .expect("interrupted notification");
    assert_eq!(interrupted_notification.status(), TerminalStatus::Missed);
    assert_eq!(
        interrupted_notification.notification_id(),
        notification_id_for_job(interrupted.job_id())
    );

    let cancelled_notification = recovered
        .notifications()
        .iter()
        .find(|notification| notification.job_id() == anchor.job_id())
        .expect("cancelled dependent notification");
    assert_eq!(cancelled_notification.status(), TerminalStatus::Cancelled);
    assert!(report.missed_anchored().is_empty());

    let second = engine.recover().expect("second recovery");
    assert!(second.is_empty());
    assert_eq!(store.load().expect("load after second recovery").notifications().len(), 3);
}

#[test]
fn engine_resolution_failure_marks_job_failed_with_notification() {
    let path = store_path("engine_resolution_failure");
    let store = SchedulerStore::new(&path);
    let now = 110_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    host.set_resolve_error("bridge name lookup failed");
    let job = seed_engine_job(
        &store,
        now,
        "req-resolve-fail",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_now_ms(now + 1_000);
    let engine = engine_for(&store, &host);
    let report = engine
        .run_due_job()
        .expect("run resolution failure")
        .expect("failure report");
    assert_eq!(report.status(), TerminalStatus::Failed);
    assert_eq!(host.write_call_count(), 0);
    assert!(report.terminal().diagnostics()[0].contains("target resolution failed"));
    let data = store.load().expect("load failure store");
    assert_eq!(
        data.job(job.job_id()).expect("job").status(),
        JobStatus::Terminal(TerminalStatus::Failed)
    );
    assert_eq!(data.notifications().len(), 1);
}

fn transitioning_observed_value(brightness: f64) -> Value {
    let mut value = engine_observed_value(brightness);
    value["dynamics"] = json!({"status": "transitioning"});
    value
}

fn expected_baseline(light_id: &str, brightness: f64) -> Baseline {
    Baseline::new(BTreeMap::from([(
        light_id.to_owned(),
        engine_observed_value(brightness),
    )]))
    .expect("expected baseline")
}

#[test]
fn engine_after_transition_of_waits_for_expected_end_and_all_anchored_lights() {
    let path = store_path("engine_anchor_transition");
    let store = SchedulerStore::new(&path);
    let now = 120_000;
    let expected_end_at_ms = now + 2 * ANCHOR_POLL_INTERVAL_MS;
    let observed = observed_map(&[
        ("light-1", transitioning_observed_value(80.0)),
        ("light-2", transitioning_observed_value(60.0)),
    ]);
    let creation_baseline = baseline_from_observed(&observed_map(&[(
        "light-1",
        engine_observed_value(40.0),
    )]));
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let job = seed_engine_job(
        &store,
        now,
        "req-anchor-transition",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned(), "light-2".to_owned()],
        },
        &["light-1"],
        &creation_baseline,
        JobOptions::new()
            .with_anchor_expected_state(expected_baseline("light-1", 80.0))
            .with_anchor_expected_end_at_ms(expected_end_at_ms),
    );
    let engine = engine_for(&store, &host);
    let readiness = engine.readiness().expect("anchor readiness");
    assert_eq!(
        readiness.wait_ms(),
        Some(expected_end_at_ms - now)
    );
    assert!(!readiness.is_due());
    assert!(engine.run_due_job().expect("before end").is_none());
    assert_eq!(host.write_call_count(), 0);
    assert!(host.observed_requests().is_empty());

    host.set_observed("light-1", engine_observed_value(80.0));
    host.set_now_ms(expected_end_at_ms);
    assert!(engine.run_due_job().expect("at end").is_none());
    assert_eq!(host.write_call_count(), 0);
    let observed_requests = host.observed_requests();
    assert_eq!(observed_requests.len(), 1);
    assert_eq!(
        observed_requests[0].0,
        ["light-1".to_owned(), "light-2".to_owned()]
    );
    assert!(observed_requests[0].1 > 0);
    let readiness = engine.readiness().expect("throttled readiness");
    assert_eq!(readiness.wait_ms(), Some(ANCHOR_POLL_INTERVAL_MS));
    assert!(!readiness.is_due());

    host.set_observed("light-2", engine_observed_value(60.0));
    host.set_now_ms(expected_end_at_ms + ANCHOR_POLL_INTERVAL_MS);
    let report = engine
        .run_due_job()
        .expect("after end")
        .expect("anchor report");
    assert_eq!(report.job_id(), job.job_id());
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 1);
    assert!(report.terminal().targets()[0].drift().is_empty());
    assert_eq!(
        store
            .load()
            .expect("load anchor store")
            .job(job.job_id())
            .expect("anchor job")
            .status(),
        JobStatus::Terminal(TerminalStatus::Fired)
    );
    assert!(engine.run_due_jobs().expect("no re-fire").is_empty());
    assert_eq!(host.write_call_count(), 1);
}

#[test]
fn engine_after_transition_of_drift_aborts_against_expected_baseline_without_second_write() {
    let path = store_path("engine_anchor_transition_drift");
    let store = SchedulerStore::new(&path);
    let now = 130_000;
    let host = Arc::new(EngineFakeHost::new(
        now,
        observed_map(&[("light-1", engine_observed_value(70.0))]),
    ));
    let creation_baseline = baseline_from_observed(&observed_map(&[(
        "light-1",
        engine_observed_value(40.0),
    )]));
    let job = seed_engine_job(
        &store,
        now,
        "req-anchor-transition-drift",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        &["light-1"],
        &creation_baseline,
        JobOptions::new()
            .with_anchor_expected_state(expected_baseline("light-1", 80.0))
            .with_anchor_expected_end_at_ms(now + 1_000),
    );
    let engine = engine_for(&store, &host);
    assert!(engine.run_due_job().expect("before anchor end").is_none());
    assert_eq!(host.write_call_count(), 0);
    assert!(host.observed_requests().is_empty());
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("drift poll")
        .expect("drift report");
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(host.write_call_count(), 0);
    let target = &report.terminal().targets()[0];
    assert_eq!(target.status(), TargetResultStatus::DriftAborted);
    assert_eq!(target.drift().len(), 1);
    assert_eq!(target.drift()[0].field(), "dimming.brightness");
    assert_eq!(target.drift()[0].baseline(), &json!(80.0));
    assert_eq!(target.drift()[0].observed(), &json!(70.0));
    host.set_now_ms(now + 10_000);
    assert!(engine.run_due_jobs().expect("no re-fire").is_empty());
    assert_eq!(host.write_call_count(), 0);
    assert_eq!(
        store
            .load()
            .expect("load drift store")
            .job(job.job_id())
            .expect("drift job")
            .status(),
        JobStatus::Terminal(TerminalStatus::AbortedStateDrift)
    );
}

#[test]
fn engine_after_job_waits_for_predecessor_fired_and_transition_end() {
    let path = store_path("engine_anchor_job_success");
    let store = SchedulerStore::new(&path);
    let now = 200_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let predecessor = seed_engine_job_with_write_spec(
        &store,
        now,
        "req-predecessor-ramp",
        Trigger::Delay { delay_ms: 1_000 },
        write_spec_with_brightness(&["light-1"], 70.0, 5000),
        &baseline,
        JobOptions::new(),
    );
    let child = seed_engine_job_with_write_spec(
        &store,
        now,
        "req-child-ramp",
        Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        },
        write_spec_with_brightness(&["light-1"], 90.0, 5000),
        &baseline,
        JobOptions::new(),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run predecessor")
        .expect("predecessor report");
    assert_eq!(report.job_id(), predecessor.job_id());
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 1);
    assert!(engine.run_due_job().expect("child waits").is_none());
    assert_eq!(host.write_call_count(), 1);
    let readiness = engine.readiness().expect("child readiness");
    assert_eq!(readiness.wait_ms(), Some(5_000));

    host.set_observed("light-1", engine_observed_value(80.0));
    host.set_now_ms(now + 5_999);
    assert!(engine.run_due_job().expect("still transitioning").is_none());
    assert_eq!(host.write_call_count(), 1);
    host.set_now_ms(now + 6_000);
    let report = engine
        .run_due_job()
        .expect("run child")
        .expect("child report");
    assert_eq!(report.job_id(), child.job_id());
    assert_eq!(report.status(), TerminalStatus::Fired);
    assert_eq!(host.write_call_count(), 2);
    let requests = host.write_requests();
    assert_eq!(requests[0].writes()[0].state().dimming().expect("dimming").brightness(), 70.0);
    assert_eq!(requests[1].writes()[0].state().dimming().expect("dimming").brightness(), 90.0);
    assert_eq!(
        report.terminal().completed_at_ms(),
        now + 6_000
    );
    assert!(engine.run_due_jobs().expect("no re-run").is_empty());
    assert_eq!(host.write_call_count(), 2);
}

#[test]
fn engine_after_job_drift_aborts_against_predecessor_expected_baseline() {
    let path = store_path("engine_anchor_job_drift");
    let store = SchedulerStore::new(&path);
    let now = 210_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    let predecessor = seed_engine_job(
        &store,
        now,
        "req-predecessor-drift",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let child = seed_engine_job(
        &store,
        now,
        "req-child-drift",
        Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    assert_eq!(
        engine.run_due_job().expect("predecessor").expect("report").status(),
        TerminalStatus::Fired
    );
    host.set_observed("light-1", engine_observed_value(60.0));
    host.set_now_ms(now + 6_000);
    let report = engine
        .run_due_job()
        .expect("run child")
        .expect("child report");
    assert_eq!(report.job_id(), child.job_id());
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(host.write_call_count(), 1);
    let target = &report.terminal().targets()[0];
    assert_eq!(target.drift()[0].baseline(), &json!(80.0));
    assert_eq!(target.drift()[0].observed(), &json!(60.0));
}

#[test]
fn engine_after_job_failure_cascades_cancel_recursively_without_dependent_writes() {
    let path = store_path("engine_anchor_job_failure_cascade");
    let store = SchedulerStore::new(&path);
    let now = 220_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let host = Arc::new(EngineFakeHost::new(now, observed));
    for index in 0..MAX_WRITE_ATTEMPTS {
        host.queue_write(FakeWriteResponse::HostError(format!("bridge failure {index}")));
    }
    let predecessor = seed_engine_job(
        &store,
        now,
        "req-failing-predecessor",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let child = seed_engine_job(
        &store,
        now,
        "req-failing-child",
        Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let grandchild = seed_engine_job(
        &store,
        now,
        "req-failing-grandchild",
        Trigger::AfterJob {
            job_id: child.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run failing predecessor")
        .expect("failure report");
    assert_eq!(report.status(), TerminalStatus::Failed);
    assert_eq!(host.write_call_count(), MAX_WRITE_ATTEMPTS);
    let data = store.load().expect("load cascade store");
    assert_eq!(
        data.job(child.job_id()).expect("child").status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    assert_eq!(
        data.job(grandchild.job_id()).expect("grandchild").status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    assert_eq!(data.notifications().len(), 3);
    let cancelled: Vec<&str> = data
        .notifications()
        .iter()
        .filter(|notification| notification.status() == TerminalStatus::Cancelled)
        .map(|notification| notification.job_id())
        .collect();
    assert_eq!(cancelled.len(), 2);
    assert!(cancelled.contains(&child.job_id()));
    assert!(cancelled.contains(&grandchild.job_id()));
    host.set_now_ms(now + 60_000);
    assert!(engine.run_due_jobs().expect("no dependent writes").is_empty());
    assert_eq!(host.write_call_count(), MAX_WRITE_ATTEMPTS);
}

#[test]
fn engine_after_job_drift_abort_cascades_cancel_without_second_write() {
    let path = store_path("engine_anchor_job_drift_cascade");
    let store = SchedulerStore::new(&path);
    let now = 230_000;
    let baseline_observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&baseline_observed);
    let host = Arc::new(EngineFakeHost::new(now, baseline_observed));
    let predecessor = seed_engine_job(
        &store,
        now,
        "req-drift-predecessor",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let child = seed_engine_job(
        &store,
        now,
        "req-drift-child",
        Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    host.set_observed("light-1", engine_observed_value(90.0));
    let engine = engine_for(&store, &host);
    host.set_now_ms(now + 1_000);
    let report = engine
        .run_due_job()
        .expect("run drift predecessor")
        .expect("drift report");
    assert_eq!(report.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(host.write_call_count(), 0);
    let data = store.load().expect("load drift cascade store");
    assert_eq!(
        data.job(child.job_id()).expect("child").status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    assert_eq!(data.notifications().len(), 2);
    host.set_now_ms(now + 60_000);
    assert!(engine.run_due_jobs().expect("no second write").is_empty());
    assert_eq!(host.write_call_count(), 0);
}

#[test]
fn control_cancel_cascades_terminal_cancellation_and_blocks_later_writes() {
    let path = store_path("engine_anchor_job_cancel_cascade");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(240_000));
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let predecessor = seed_engine_job(
        &store,
        240_000,
        "req-cancel-predecessor",
        Trigger::Delay { delay_ms: 60_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let child = seed_engine_job(
        &store,
        240_000,
        "req-cancel-child",
        Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let grandchild = seed_engine_job(
        &store,
        240_000,
        "req-cancel-grandchild",
        Trigger::AfterJob {
            job_id: child.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let control = control_for(&store, &host);
    let result = control
        .cancel(CancelScheduledRequest::new(predecessor.job_id()))
        .expect("cancel cascade");
    assert_eq!(
        result.cancelled_job_ids(),
        &[
            predecessor.job_id().to_owned(),
            child.job_id().to_owned(),
            grandchild.job_id().to_owned(),
        ]
    );
    let data = store.load().expect("load cancelled store");
    for job_id in [predecessor.job_id(), child.job_id(), grandchild.job_id()] {
        assert_eq!(
            data.job(job_id).expect("cancelled job").status(),
            JobStatus::Terminal(TerminalStatus::Cancelled)
        );
    }
    assert_eq!(data.notifications().len(), 3);
    let engine_host = Arc::new(EngineFakeHost::new(300_000, observed));
    let engine = engine_for(&store, &engine_host);
    engine_host.set_now_ms(300_000);
    assert!(engine.run_due_jobs().expect("no cancelled writes").is_empty());
    assert_eq!(engine_host.write_call_count(), 0);
}

#[test]
fn engine_recovery_marks_overdue_anchored_jobs_missed_and_cascades() {
    let path = store_path("engine_recovery_anchored");
    let store = SchedulerStore::new(&path);
    let created_at = 100_000;
    let restart_at = 200_000;
    let observed = observed_map(&[("light-1", engine_observed_value(40.0))]);
    let baseline = baseline_from_observed(&observed);
    let overdue_anchor = seed_engine_job(
        &store,
        created_at,
        "req-overdue-anchor",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        &["light-1"],
        &baseline,
        JobOptions::new()
            .with_anchor_expected_state(expected_baseline("light-1", 80.0))
            .with_anchor_expected_end_at_ms(restart_at - 50_000),
    );
    let anchor_child = seed_engine_job(
        &store,
        created_at,
        "req-overdue-anchor-child",
        Trigger::AfterJob {
            job_id: overdue_anchor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let future_anchor = seed_engine_job(
        &store,
        created_at,
        "req-future-anchor",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        &["light-1"],
        &baseline,
        JobOptions::new()
            .with_anchor_expected_state(expected_baseline("light-1", 80.0))
            .with_anchor_expected_end_at_ms(restart_at + 50_000),
    );
    let dispatching_anchor = seed_engine_job(
        &store,
        created_at,
        "req-dispatching-anchor",
        Trigger::AfterTransitionOf {
            lights: vec!["light-1".to_owned()],
        },
        &["light-1"],
        &baseline,
        JobOptions::new()
            .with_anchor_expected_state(expected_baseline("light-1", 80.0))
            .with_anchor_expected_end_at_ms(restart_at + 50_000),
    );
    let fired_predecessor = seed_engine_job(
        &store,
        created_at,
        "req-fired-predecessor",
        Trigger::Delay { delay_ms: 1_000 },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    store
        .update(|data| {
            data.mark_terminal(
                fired_predecessor.job_id(),
                TerminalResult::new(TerminalStatus::Fired, created_at + 2_000)
                    .with_summary("predecessor fired")
                    .with_targets(vec![TargetResult::new(
                        "light-1",
                        TargetResultStatus::AppliedVerified,
                    )
                    .with_timing(
                        Some(created_at + 2_000),
                        Some(created_at + 4_000),
                        Some(2_000),
                        Some(created_at + 4_000),
                    )]),
            )?;
            Ok(())
        })
        .expect("mark predecessor fired");
    let job_child = seed_engine_job(
        &store,
        created_at + 5_000,
        "req-fired-predecessor-child",
        Trigger::AfterJob {
            job_id: fired_predecessor.job_id().to_owned(),
        },
        &["light-1"],
        &baseline,
        JobOptions::new(),
    );
    let data = store.load().expect("load seeded anchors");
    let mut value = serde_json::to_value(&data).expect("encode seeded anchors");
    let jobs = value["jobs"].as_array_mut().expect("jobs array");
    let index = jobs
        .iter()
        .position(|job| job["job_id"] == json!(dispatching_anchor.job_id()))
        .expect("dispatching anchor index");
    jobs[index]["status"] = json!("dispatching");
    fs::write(
        &path,
        serde_json::to_vec_pretty(&value).expect("encode anchors"),
    )
    .expect("write anchors");

    let host = Arc::new(EngineFakeHost::new(restart_at, observed));
    let engine = engine_for(&store, &host);
    let report = engine.recover().expect("recover anchors");
    assert!(report.missed_pending().is_empty());
    assert_eq!(
        report.missed_dispatching(),
        [dispatching_anchor.job_id().to_owned()]
    );
    let missed_anchored = report.missed_anchored();
    assert_eq!(missed_anchored.len(), 2);
    assert!(missed_anchored.contains(&overdue_anchor.job_id().to_owned()));
    assert!(missed_anchored.contains(&job_child.job_id().to_owned()));
    assert_eq!(report.missed_count(), 3);
    assert_eq!(host.write_call_count(), 0);
    assert_eq!(host.resolve_calls(), 0);
    assert!(host.observed_requests().is_empty());
    assert!(host.sleep_calls().is_empty());
    let recovered = store.load().expect("load recovered anchors");
    assert_eq!(
        recovered.job(overdue_anchor.job_id()).expect("overdue anchor").status(),
        JobStatus::Terminal(TerminalStatus::Missed)
    );
    assert_eq!(
        recovered.job(anchor_child.job_id()).expect("anchor child").status(),
        JobStatus::Terminal(TerminalStatus::Cancelled)
    );
    assert_eq!(
        recovered.job(job_child.job_id()).expect("job child").status(),
        JobStatus::Terminal(TerminalStatus::Missed)
    );
    assert_eq!(
        recovered.job(future_anchor.job_id()).expect("future anchor").status(),
        JobStatus::Pending
    );
    assert_eq!(recovered.job(dispatching_anchor.job_id()).expect("dispatching").status(), JobStatus::Terminal(TerminalStatus::Missed));
    let second = engine.recover().expect("second recovery");
    assert!(second.is_empty());
}

#[test]
fn engine_is_send_sync_for_background_workers() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<EngineHost>();
    assert_send_sync::<SchedulerEngine>();
}

#[test]
fn control_transition_anchor_records_expected_state_and_known_targets() {
    let store = SchedulerStore::new(store_path("control_anchor_success"));
    let host = Arc::new(FakeHost::new(1_000_000));
    host.set_tracked_transition(
        "light-1",
        4_500,
        Some(json!({"on": {"on": true}, "dimming": {"brightness": 80.0}})),
    );
    host.set_tracked_transition("light-2", 6_000, None);
    let control = control_for(&store, &host);
    let request = CreateScheduledRequest::new(
        "req-anchor-ok",
        TriggerSelection::new().after_transition_of(vec![
            "light-1".to_owned(),
            "light-2".to_owned(),
            "light-3".to_owned(),
        ]),
        write_spec("light-1"),
    );
    let result = control.create(request.clone()).expect("anchor created");
    assert!(result.created());
    let job = result.job().clone();
    assert_eq!(
        job.summary().trigger(),
        &Trigger::AfterTransitionOf {
            lights: vec![
                "light-1".to_owned(),
                "light-2".to_owned(),
                "light-3".to_owned(),
            ],
        }
    );
    assert_eq!(job.anchor_expected_end_at_ms(), Some(1_006_000));
    let expected = job
        .anchor_expected_state()
        .expect("anchor expected state")
        .lights();
    assert_eq!(
        expected.get("light-1"),
        Some(&json!({"on": {"on": true}, "dimming": {"brightness": 80.0}}))
    );
    assert!(
        expected.get("light-2").is_none(),
        "an active transition with an unknown target stays unknown"
    );
    assert_eq!(
        expected.get("light-3"),
        Some(&json!({"on": {"on": true}, "dimming": {"brightness": 50.0}}))
    );
    assert_eq!(host.tracked_calls(), 3);
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);

    let persisted = store.load().expect("load anchor store");
    let stored = persisted.job(job.summary().job_id()).expect("persisted anchor");
    assert_eq!(stored.anchor_expected_end_at_ms(), Some(1_006_000));
    assert_eq!(stored.anchor_expected_state(), job.anchor_expected_state());

    let duplicate = control.create(request).expect("duplicate anchor");
    assert!(!duplicate.created());
    assert_eq!(duplicate.job().summary().job_id(), job.summary().job_id());
    assert_eq!(host.tracked_calls(), 3);
    assert_eq!(host.resolve_calls(), 1);
    assert_eq!(host.baseline_calls(), 1);
}

#[test]
fn control_transition_anchor_rejects_without_known_target_without_creating_job() {
    let store = SchedulerStore::new(store_path("control_anchor_reject"));
    let host = Arc::new(FakeHost::new(1_000_000));
    host.set_tracked_transition("light-1", 1_000, None);
    let control = control_for(&store, &host);
    expect_control_validation(
        control.create(CreateScheduledRequest::new(
            "req-anchor-unknown-target",
            TriggerSelection::new().after_transition_of(vec![
                "light-1".to_owned(),
                "light-2".to_owned(),
            ]),
            write_spec("light-1"),
        )),
        "tracked transition",
    );
    assert_eq!(host.tracked_calls(), 2);
    assert_eq!(host.resolve_calls(), 0);
    assert_eq!(host.baseline_calls(), 0);
    assert!(store.load().expect("load rejected store").jobs().is_empty());
}

#[test]
fn control_after_job_accepts_older_predecessor_and_rejects_unknown() {
    let store = SchedulerStore::new(store_path("control_after_job"));
    let host = Arc::new(FakeHost::new(1_000_000));
    let control = control_for(&store, &host);
    let first = control
        .create(create_request(
            "req-predecessor",
            TriggerSelection::new().delay(60_000),
        ))
        .expect("first job")
        .job()
        .clone();
    expect_control_validation(
        control.create(create_request(
            "req-unknown-predecessor",
            TriggerSelection::new().after_job("job-000000000999"),
        )),
        "was not found",
    );
    expect_control_validation(
        control.create(create_request(
            "req-self-candidate",
            TriggerSelection::new().after_job("job-000000000002"),
        )),
        "was not found",
    );
    let child = control
        .create(create_request(
            "req-child",
            TriggerSelection::new().after_job(first.summary().job_id()),
        ))
        .expect("dependent job")
        .job()
        .clone();
    assert_eq!(
        child.summary().trigger(),
        &Trigger::AfterJob {
            job_id: first.summary().job_id().to_owned(),
        }
    );
    assert!(child.anchor_expected_state().is_none());
    assert_eq!(store.load().expect("load jobs").jobs().len(), 2);
}

#[test]
fn control_after_job_rejects_terminal_failed_cancelled_and_missed_predecessors() {
    for status in [
        TerminalStatus::Failed,
        TerminalStatus::Cancelled,
        TerminalStatus::Missed,
    ] {
        let name = format!("control_after_job_{}", status.as_str());
        let store = SchedulerStore::new(store_path(&name));
        let host = Arc::new(FakeHost::new(1_000_000));
        let mut data = SchedulerData::new();
        let predecessor = created_job(
            data.add_job(
                1_000,
                new_job(
                    "req-terminal",
                    Trigger::Delay { delay_ms: 60_000 },
                ),
            )
            .expect("terminal seed job"),
        );
        data.mark_terminal(predecessor.job_id(), TerminalResult::new(status, 2_000))
            .expect("mark terminal");
        store.save(&data).expect("save terminal store");
        let control = control_for(&store, &host);
        expect_control_validation(
            control.create(create_request(
                "req-after-terminal",
                TriggerSelection::new().after_job(predecessor.job_id()),
            )),
            "terminal",
        );
        assert_eq!(store.load().expect("load terminal store").jobs().len(), 1);
    }
}

#[test]
fn control_after_job_accepts_fired_predecessor() {
    let store = SchedulerStore::new(store_path("control_after_job_fired"));
    let host = Arc::new(FakeHost::new(1_000_000));
    let mut data = SchedulerData::new();
    let predecessor = created_job(
        data.add_job(
            1_000,
            new_job("req-fired", Trigger::Delay { delay_ms: 60_000 }),
        )
        .expect("fired seed job"),
    );
    data.mark_terminal(
        predecessor.job_id(),
        TerminalResult::new(TerminalStatus::Fired, 2_000),
    )
    .expect("mark fired");
    store.save(&data).expect("save fired store");
    let control = control_for(&store, &host);
    let child = control
        .create(create_request(
            "req-after-fired",
            TriggerSelection::new().after_job(predecessor.job_id()),
        ))
        .expect("after fired job")
        .job()
        .clone();
    assert_eq!(
        child.summary().trigger(),
        &Trigger::AfterJob {
            job_id: predecessor.job_id().to_owned(),
        }
    );
}

#[test]
fn control_after_job_rejects_dependency_cycles_in_persisted_store() {
    let path = store_path("control_after_job_cycle");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(FakeHost::new(1_000_000));
    let mut data = SchedulerData::new();
    let first = created_job(
        data.add_job(
            1_000,
            new_job("req-cycle-a", Trigger::Delay { delay_ms: 60_000 }),
        )
        .expect("cycle job a"),
    );
    let second = created_job(
        data.add_job(
            1_000,
            new_job("req-cycle-b", Trigger::Delay { delay_ms: 60_000 }),
        )
        .expect("cycle job b"),
    );
    store.save(&data).expect("save cycle base");
    let mut raw: Value =
        serde_json::from_str(&fs::read_to_string(&path).expect("read raw store"))
            .expect("decode raw store");
    let jobs = raw["jobs"].as_array_mut().expect("jobs array");
    for job in jobs {
        let job_id = job["job_id"].as_str().expect("job id").to_owned();
        let trigger = if job_id == first.job_id() {
            json!({"type": "after_job", "job_id": second.job_id()})
        } else {
            json!({"type": "after_job", "job_id": first.job_id()})
        };
        job["trigger"] = trigger;
    }
    fs::write(&path, serde_json::to_vec(&raw).expect("encode cycle store"))
        .expect("write cycle store");
    let control = control_for(&store, &host);
    expect_control_validation(
        control.create(create_request(
            "req-cycle-child",
            TriggerSelection::new().after_job(first.job_id()),
        )),
        "cycle",
    );
    assert_eq!(store.load().expect("load cycle store").jobs().len(), 2);
}
