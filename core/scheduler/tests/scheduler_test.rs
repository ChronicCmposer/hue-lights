use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use hue_scheduler::{
    AddJobOutcome, Baseline, BridgeTime, BridgeTimeSource, CancelScheduledRequest,
    ControlError, CreateScheduledRequest, DriftTolerance, HostError, JobOptions, JobStatus,
    ListScheduledRequest, MAX_DRIFT_MIREK, MAX_JOB_DELAY_MS, MAX_NOTIFICATIONS,
    MAX_PENDING_JOBS, MAX_PENDING_NOTIFICATIONS, MAX_SCHEDULER_FILE_BYTES, MAX_TERMINAL_JOBS,
    NewJob, OnDrift, ResolvedTarget, ResolvedTargets, SchedulerControl, SchedulerData,
    SchedulerError, SchedulerStore, ScheduledJob, ScheduledJobView, TargetKind, TargetResolver,
    TargetResult, TargetResultStatus, TargetSpec, TargetWriteSpec, TerminalResult,
    TerminalStatus, Trigger, TriggerSelection, WriteSpec, format_utc_ms,
    notification_id_for_job, parse_utc_timestamp, scheduler_owner_lock_path,
    scheduler_store_lock_path, validate_duration_ms, validate_identifier,
    validate_pending_capacity,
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
        ObservedStateReader, ResolvedTarget, ResolvedTargets, ScheduledWriteExecutor,
        ScheduledWriteOutcome, ScheduledWriteRequest, SchedulerClock, SchedulerNotification,
        SchedulerSleeper, TargetResolver,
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
}

impl FakeHost {
    fn new(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
            time_zone: "Europe/Amsterdam".to_owned(),
            resolve_calls: AtomicUsize::new(0),
            baseline_calls: AtomicUsize::new(0),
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

fn control_for(store: &SchedulerStore, host: &Arc<FakeHost>) -> SchedulerControl {
    let bridge: Arc<dyn BridgeTimeSource> = host.clone();
    let resolver: Arc<dyn TargetResolver> = host.clone();
    SchedulerControl::new(store.clone(), bridge, resolver)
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
        "not supported",
    );
    expect_control_validation(
        control.create(create_request(
            "req-anchor-job",
            TriggerSelection::new().after_job("job-000000000001"),
        )),
        "not supported",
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
