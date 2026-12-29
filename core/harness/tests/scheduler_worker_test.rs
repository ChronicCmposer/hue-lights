use super::*;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hue_scheduler::{
    Baseline, EngineHost, HostError, JobStatus, NewJob, ObservedState, ObservedStateReader,
    ObservedStateRequest, ResolvedTarget, ResolvedTargets, ScheduledWriteExecutor,
    ScheduledWriteOutcome, ScheduledWriteRequest, SchedulerClock, SchedulerEngine,
    SchedulerStore, TargetKind, TargetResolver, TargetResult,
    TargetResultStatus, TargetSpec, TargetWriteSpec, TerminalStatus, Trigger, WriteSpec,
};
use libhue::state::DimmingState;
use libhue::LightState;
use serde_json::{Value, json};

fn store_path(name: &str) -> PathBuf {
    let base = std::env::var_os("TEST_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("hue_scheduler_worker_{name}"));
    let _ = fs::remove_dir_all(&dir);
    dir.join("scheduler.json")
}

fn start_ms() -> u64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

fn light_state(brightness: f64) -> LightState {
    LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(brightness).expect("dimming state"))
}

fn write_spec() -> WriteSpec {
    let target = TargetSpec::from_id("light-1", Some(TargetKind::Light)).expect("target spec");
    let write = TargetWriteSpec::new(target, light_state(80.0)).expect("target write");
    WriteSpec::new(vec![write]).expect("write spec")
}

fn baseline() -> Baseline {
    Baseline::new(BTreeMap::from([(
        "light-1".to_owned(),
        json!({"on": {"on": true}, "dimming": {"brightness": 40.0}}),
    )]))
    .expect("baseline")
}

fn new_job(request_id: &str, trigger: Trigger) -> NewJob {
    NewJob::new(request_id, trigger, write_spec(), baseline())
}

fn created_job(outcome: hue_scheduler::AddJobOutcome) -> hue_scheduler::ScheduledJob {
    match outcome {
        hue_scheduler::AddJobOutcome::Created(job) => job,
        hue_scheduler::AddJobOutcome::Existing(_) => panic!("expected newly created job"),
    }
}

struct WorkerFakeHost {
    started: Instant,
    start_ms: u64,
    observed: BTreeMap<String, Value>,
}

impl WorkerFakeHost {
    fn new(start_ms: u64) -> Self {
        Self {
            started: Instant::now(),
            start_ms,
            observed: BTreeMap::from([(
                "light-1".to_owned(),
                json!({"on": {"on": true}, "dimming": {"brightness": 40.0}}),
            )]),
        }
    }
}

impl SchedulerClock for WorkerFakeHost {
    fn now_ms(&self) -> u64 {
        let elapsed = u64::try_from(self.started.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.start_ms.saturating_add(elapsed)
    }
}

impl TargetResolver for WorkerFakeHost {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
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
        let lights = light_ids
            .iter()
            .map(|light_id| {
                (
                    light_id.clone(),
                    self.observed.get(light_id).cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
    }
}

impl ObservedStateReader for WorkerFakeHost {
    fn read_observed_state(&self, light_ids: &[String]) -> Result<ObservedState, HostError> {
        self.read_observed_state_bounded(&ObservedStateRequest::new(light_ids.to_vec()))
    }

    fn read_observed_state_bounded(
        &self,
        request: &ObservedStateRequest,
    ) -> Result<ObservedState, HostError> {
        let mut lights = BTreeMap::new();
        for light_id in request.light_ids() {
            if let Some(value) = self.observed.get(light_id) {
                lights.insert(light_id.clone(), value.clone());
            }
        }
        Ok(ObservedState::new(lights))
    }
}

impl ScheduledWriteExecutor for WorkerFakeHost {
    fn execute_scheduled_write(
        &self,
        request: &ScheduledWriteRequest,
    ) -> Result<ScheduledWriteOutcome, HostError> {
        let now_ms = self.now_ms();
        let targets = request
            .writes()
            .iter()
            .map(|write| {
                let pre = self
                    .observed
                    .get(write.light_id())
                    .cloned()
                    .unwrap_or(Value::Null);
                let post = json!({"on": {"on": true}, "dimming": {"brightness": 80.0}});
                let duration = write
                    .state()
                    .dynamics()
                    .and_then(|dynamics| dynamics.duration_ms());
                let confirmed_at = duration
                    .map(|value| now_ms + u64::from(value))
                    .unwrap_or(now_ms);
                TargetResult::new(write.light_id(), TargetResultStatus::AppliedVerified)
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

fn start_worker(
    store: &SchedulerStore,
    host: &Arc<WorkerFakeHost>,
) -> SchedulerWorker {
    let resolver: Arc<dyn TargetResolver> = host.clone();
    let observed: Arc<dyn ObservedStateReader> = host.clone();
    let executor: Arc<dyn ScheduledWriteExecutor> = host.clone();
    let clock: Arc<dyn SchedulerClock> = host.clone();
    let sleeper: Arc<dyn SchedulerSleeper> = Arc::new(ThreadSchedulerSleeper::new(store.clone()));
    let engine_host = EngineHost::new(resolver, observed, executor, clock, sleeper.clone());
    let engine = SchedulerEngine::new(store.clone(), engine_host);
    SchedulerWorker::start(engine, sleeper).expect("start worker")
}

fn wait_for_terminal(store: &SchedulerStore, job_id: &str, timeout: Duration) -> JobStatus {
    let deadline = Instant::now() + timeout;
    loop {
        let data = store.load().expect("load scheduler store");
        let status = data.job(job_id).expect("job exists").status();
        if status.is_terminal() {
            return status;
        }
        assert!(
            Instant::now() < deadline,
            "job {job_id} did not reach a terminal status in time"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn system_clock_and_sleeper_are_usable_without_waiting() {
    let path = store_path("system_sleeper");
    let store = SchedulerStore::new(&path);
    assert!(SystemSchedulerClock.now_ms() > 0);
    ThreadSchedulerSleeper::new(store).sleep(Duration::ZERO);
}

#[test]
fn worker_fires_pending_job_when_its_delay_elapses() {
    let path = store_path("fires");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(WorkerFakeHost::new(start_ms()));
    let now = host.now_ms();
    let job = created_job(
        store
            .add_job(now, new_job("req-worker-fire", Trigger::Delay { delay_ms: 60 }))
            .expect("add job"),
    );
    let mut worker = start_worker(&store, &host);
    let status = wait_for_terminal(&store, job.job_id(), Duration::from_secs(3));
    assert_eq!(status, JobStatus::Terminal(TerminalStatus::Fired));
    worker.shutdown().expect("shutdown worker");
}

#[test]
fn worker_wakes_from_idle_wait_when_a_job_is_added() {
    let path = store_path("wake_add");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(WorkerFakeHost::new(start_ms()));
    let mut worker = start_worker(&store, &host);
    thread::sleep(Duration::from_millis(50));
    let now = host.now_ms();
    let job = created_job(
        store
            .add_job(now, new_job("req-worker-wake", Trigger::Delay { delay_ms: 60 }))
            .expect("add job"),
    );
    let status = wait_for_terminal(&store, job.job_id(), Duration::from_secs(3));
    assert_eq!(status, JobStatus::Terminal(TerminalStatus::Fired));
    worker.shutdown().expect("shutdown worker");
}

#[test]
fn worker_shutdown_returns_promptly_while_waiting_for_a_far_future_job() {
    let path = store_path("shutdown");
    let store = SchedulerStore::new(&path);
    let host = Arc::new(WorkerFakeHost::new(start_ms()));
    let now = host.now_ms();
    store
        .add_job(
            now,
            new_job("req-worker-far", Trigger::Delay { delay_ms: 3_600_000 }),
        )
        .expect("add job");
    let mut worker = start_worker(&store, &host);
    thread::sleep(Duration::from_millis(50));
    let started = Instant::now();
    worker.shutdown().expect("shutdown worker");
    assert!(started.elapsed() < Duration::from_secs(2));
}
