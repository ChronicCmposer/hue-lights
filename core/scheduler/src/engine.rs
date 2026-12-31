use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Map, Value, json};

use crate::host::{
    HostError, LightWrite, ObservedState, ObservedStateRequest, ObservedStateReader,
    ScheduledWriteExecutor, ScheduledWriteOutcome, ScheduledWriteRequest,
    SchedulerClock, SchedulerSleeper, TargetResolver, WriteVerification,
};
use crate::model::{
    Baseline, DEFAULT_DRIFT_BRIGHTNESS, DEFAULT_DRIFT_MIREK, DEFAULT_DRIFT_XY, DriftChange,
    DriftTolerance, JobStatus, MAX_DIAGNOSTIC_BYTES, MAX_DIAGNOSTICS,
    MAX_NOTIFICATION_METADATA_BYTES, MAX_NOTIFICATION_TEXT_BYTES, MAX_SUMMARY_BYTES,
    SCHEDULER_STORE_FILE, OnDrift, ScheduledJob, SchedulerData, SchedulerError, TargetResult,
    TargetResultStatus, TargetSpec, TerminalResult, TerminalStatus, Trigger, WriteSpec,
    fired_transition_end_at_ms, notification_id_for_job,
};
use crate::store::SchedulerStore;
use crate::time::format_utc_ms;
use libhue::LightState;

pub const MAX_WRITE_ATTEMPTS: usize = 3;
pub const RETRY_WINDOW_MS: u64 = 30_000;
pub const RETRY_DELAYS_MS: [u64; MAX_WRITE_ATTEMPTS - 1] = [5_000, 15_000];
pub const ANCHOR_POLL_INTERVAL_MS: u64 = 200;
const NOTIFICATION_MAX_TARGETS: usize = 16;
const NOTIFICATION_MAX_DIAGNOSTICS: usize = 8;
const NOTIFICATION_DIAGNOSTIC_BYTES: usize = 320;
const NOTIFICATION_TARGET_DIAGNOSTICS: usize = 2;
const NOTIFICATION_TARGET_DIAGNOSTIC_BYTES: usize = 192;
const NOTIFICATION_MAX_SKIPPED_DETAILS: usize = 16;
const NOTIFICATION_MAX_DRIFT_DETAILS: usize = 16;
const NOTIFICATION_MAX_DRIFT_VALUE_BYTES: usize = 160;
const NOTIFICATION_FALLBACK_SUMMARY_BYTES: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum EngineError {
    Store(SchedulerError),
}

impl fmt::Display for EngineError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Store(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for EngineError {}

impl From<SchedulerError> for EngineError {
    fn from(error: SchedulerError) -> Self {
        Self::Store(error)
    }
}

#[derive(Clone)]
pub struct EngineHost {
    target_resolver: Arc<dyn TargetResolver>,
    observed_reader: Arc<dyn ObservedStateReader>,
    write_executor: Arc<dyn ScheduledWriteExecutor>,
    clock: Arc<dyn SchedulerClock>,
    sleeper: Arc<dyn SchedulerSleeper>,
}

impl EngineHost {
    pub fn new(
        target_resolver: Arc<dyn TargetResolver>,
        observed_reader: Arc<dyn ObservedStateReader>,
        write_executor: Arc<dyn ScheduledWriteExecutor>,
        clock: Arc<dyn SchedulerClock>,
        sleeper: Arc<dyn SchedulerSleeper>,
    ) -> Self {
        Self {
            target_resolver,
            observed_reader,
            write_executor,
            clock,
            sleeper,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineReadiness {
    now_ms: u64,
    next_due_at_ms: Option<u64>,
    wait_ms: Option<u64>,
}

impl EngineReadiness {
    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn next_due_at_ms(&self) -> Option<u64> {
        self.next_due_at_ms
    }

    pub fn wait_ms(&self) -> Option<u64> {
        self.wait_ms
    }

    pub fn is_due(&self) -> bool {
        self.wait_ms == Some(0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RecoveryReport {
    missed_pending: Vec<String>,
    missed_dispatching: Vec<String>,
    missed_anchored: Vec<String>,
}

impl RecoveryReport {
    pub fn missed_pending(&self) -> &[String] {
        &self.missed_pending
    }

    pub fn missed_dispatching(&self) -> &[String] {
        &self.missed_dispatching
    }

    pub fn missed_anchored(&self) -> &[String] {
        &self.missed_anchored
    }

    pub fn is_empty(&self) -> bool {
        self.missed_pending.is_empty()
            && self.missed_dispatching.is_empty()
            && self.missed_anchored.is_empty()
    }

    pub fn missed_count(&self) -> usize {
        self.missed_pending.len() + self.missed_dispatching.len() + self.missed_anchored.len()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobRunReport {
    job_id: String,
    terminal: TerminalResult,
}

impl JobRunReport {
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn terminal(&self) -> &TerminalResult {
        &self.terminal
    }

    pub fn status(&self) -> TerminalStatus {
        self.terminal.status()
    }
}

#[derive(Clone)]
pub struct SchedulerEngine {
    store: SchedulerStore,
    host: EngineHost,
    anchor_poll: Arc<Mutex<Option<u64>>>,
}

impl SchedulerEngine {
    pub fn new(store: SchedulerStore, host: EngineHost) -> Self {
        Self {
            store,
            host,
            anchor_poll: Arc::new(Mutex::new(None)),
        }
    }

    pub fn store(&self) -> &SchedulerStore {
        &self.store
    }

    pub fn recover(&self) -> Result<RecoveryReport, EngineError> {
        let now_ms = self.host.clock.now_ms();
        let report = self
            .store
            .update_optional(|data| {
                let pending_ids = data.pending_time_due_job_ids(now_ms);
                let dispatching_ids = data.dispatching_job_ids();
                let anchored_ids: Vec<String> = data
                    .pending_anchor_job_ids()
                    .into_iter()
                    .filter(|job_id| {
                        data.anchor_expected_completion_at_ms(job_id)
                            .is_some_and(|end_at_ms| end_at_ms <= now_ms)
                    })
                    .collect();
                let cascade_roots: Vec<String> = data
                    .jobs()
                    .iter()
                    .filter(|job| job.is_terminal())
                    .filter(|job| {
                        job.terminal_result()
                            .is_some_and(|result| result.status() != TerminalStatus::Fired)
                    })
                    .filter(|job| !data.pending_dependent_job_ids(job.job_id()).is_empty())
                    .map(|job| job.job_id().to_owned())
                    .collect();
                if pending_ids.is_empty()
                    && dispatching_ids.is_empty()
                    && anchored_ids.is_empty()
                    && cascade_roots.is_empty()
                {
                    return Ok(None);
                }
                let mut report = RecoveryReport::default();
                for job_id in pending_ids {
                    let terminal = TerminalResult::new(TerminalStatus::Missed, now_ms)
                        .with_summary(
                            "missed because the scheduled fire time passed while the scheduler was not running",
                        )
                        .with_diagnostics(vec![
                            "scheduler recovered an overdue pending time job".to_owned(),
                        ]);
                    finalize_terminal(data, &job_id, &terminal)?;
                    report.missed_pending.push(job_id);
                }
                for job_id in dispatching_ids {
                    let terminal = TerminalResult::new(TerminalStatus::Missed, now_ms)
                        .with_summary(
                            "missed because dispatch was interrupted before completion",
                        )
                        .with_diagnostics(vec![
                            "interrupted dispatch was marked missed to avoid a duplicate write"
                                .to_owned(),
                        ]);
                    finalize_terminal(data, &job_id, &terminal)?;
                    report.missed_dispatching.push(job_id);
                }
                for job_id in anchored_ids {
                    if data
                        .job(&job_id)
                        .is_none_or(|job| job.status() != JobStatus::Pending)
                    {
                        continue;
                    }
                    let terminal = TerminalResult::new(TerminalStatus::Missed, now_ms)
                        .with_summary(
                            "missed because the anchor expected completion time passed while the scheduler was not running",
                        )
                        .with_diagnostics(vec![
                            "scheduler recovered an overdue anchored job".to_owned(),
                        ]);
                    finalize_terminal(data, &job_id, &terminal)?;
                    report.missed_anchored.push(job_id);
                }
                for root in cascade_roots {
                    cancel_pending_dependents(data, &root, now_ms)?;
                }
                Ok(Some(report))
            })
            .map_err(EngineError::Store)?
            .map_err(EngineError::Store)?;
        Ok(report.unwrap_or_default())
    }

    pub fn readiness(&self) -> Result<EngineReadiness, EngineError> {
        let now_ms = self.host.clock.now_ms();
        let data = self.store.load_shared().map_err(EngineError::Store)?;
        let next_due_at_ms = data.next_pending_time_due_at_ms();
        let mut waits = Vec::new();
        if let Some(due_at_ms) = next_due_at_ms {
            waits.push(due_at_ms.saturating_sub(now_ms));
        }
        if let Some(anchor_wait) = anchor_wait_ms(&data, self.last_anchor_poll(), now_ms) {
            waits.push(anchor_wait);
        }
        let wait_ms = waits.into_iter().min();
        Ok(EngineReadiness {
            now_ms,
            next_due_at_ms,
            wait_ms,
        })
    }

    pub fn run_due_job(&self) -> Result<Option<JobRunReport>, EngineError> {
        let now_ms = self.host.clock.now_ms();
        let claimed = self
            .store
            .update_optional(|data| data.claim_due_time_job(now_ms))
            .map_err(EngineError::Store)?
            .map_err(EngineError::Store)?;
        if let Some(job) = claimed {
            return Ok(Some(self.execute_claimed_job(job, None)?));
        }
        self.run_due_anchor_job()
    }

    pub fn run_due_jobs(&self) -> Result<Vec<JobRunReport>, EngineError> {
        let mut reports = Vec::new();
        while let Some(report) = self.run_due_job()? {
            reports.push(report);
        }
        Ok(reports)
    }

    fn execute_claimed_job(
        &self,
        job: ScheduledJob,
        expected_baseline: Option<&Baseline>,
    ) -> Result<JobRunReport, EngineError> {
        let job_id = job.job_id().to_owned();
        let terminal = self.execute_job(&job, expected_baseline);
        let stored_terminal = terminal.clone();
        self.store
            .update(|data| finalize_terminal(data, &job_id, &stored_terminal))
            .map_err(EngineError::Store)?;
        Ok(JobRunReport { job_id, terminal })
    }

    fn run_due_anchor_job(&self) -> Result<Option<JobRunReport>, EngineError> {
        let now_ms = self.host.clock.now_ms();
        let data = self.store.load_shared().map_err(EngineError::Store)?;
        let pending_ids = data.pending_anchor_job_ids();
        if pending_ids.is_empty() {
            return Ok(None);
        }
        self.record_anchor_poll(now_ms);
        for job_id in pending_ids {
            let Some(job) = data.job(&job_id).cloned() else {
                continue;
            };
            match self.evaluate_anchor(&data, &job, now_ms) {
                AnchorEvaluation::NotReady => continue,
                AnchorEvaluation::CancelSelf { summary } => {
                    let terminal = TerminalResult::new(TerminalStatus::Cancelled, now_ms)
                        .with_summary(summary)
                        .with_diagnostics(vec![
                            "anchored job cannot be awaited because its anchor is unavailable"
                                .to_owned(),
                        ]);
                    let cancelled = terminal.clone();
                    self.store
                        .update(|data| finalize_terminal(data, &job_id, &cancelled))
                        .map_err(EngineError::Store)?;
                    return Ok(Some(JobRunReport { job_id, terminal }));
                }
                AnchorEvaluation::CascadeFrom { predecessor_id } => {
                    self.store
                        .update(|data| {
                            cancel_pending_dependents(data, &predecessor_id, now_ms)?;
                            Ok(())
                        })
                        .map_err(EngineError::Store)?;
                    return Ok(None);
                }
                AnchorEvaluation::Ready { expected_baseline } => {
                    let claimed = self
                        .store
                        .update_optional(|data| {
                            Ok::<_, SchedulerError>(data.claim_pending_job(&job_id)?)
                        })
                        .map_err(EngineError::Store)?
                        .map_err(EngineError::Store)?;
                    let Some(claimed_job) = claimed else {
                        continue;
                    };
                    return Ok(Some(
                        self.execute_claimed_job(claimed_job, expected_baseline.as_ref())?,
                    ));
                }
            }
        }
        Ok(None)
    }

    fn evaluate_anchor(
        &self,
        data: &SchedulerData,
        job: &ScheduledJob,
        now_ms: u64,
    ) -> AnchorEvaluation {
        match job.trigger() {
            Trigger::AfterTransitionOf { lights } => {
                self.evaluate_transition_anchor(job, lights, now_ms)
            }
            Trigger::AfterJob { job_id } => {
                evaluate_job_anchor(data, job, job_id, now_ms)
            }
            _ => AnchorEvaluation::NotReady,
        }
    }

    fn evaluate_transition_anchor(
        &self,
        job: &ScheduledJob,
        lights: &[String],
        now_ms: u64,
    ) -> AnchorEvaluation {
        if job
            .anchor_expected_end_at_ms()
            .is_some_and(|end_at_ms| now_ms < end_at_ms)
        {
            return AnchorEvaluation::NotReady;
        }
        let request = ObservedStateRequest::new(lights.to_vec());
        let Ok(observed) = self
            .host
            .observed_reader
            .read_observed_state_bounded(&request)
        else {
            return AnchorEvaluation::NotReady;
        };
        for light_id in lights {
            let Some(value) = observed.get(light_id) else {
                return AnchorEvaluation::NotReady;
            };
            if light_is_transitioning(value) {
                return AnchorEvaluation::NotReady;
            }
        }
        AnchorEvaluation::Ready {
            expected_baseline: job.anchor_expected_state().cloned(),
        }
    }

    fn record_anchor_poll(&self, now_ms: u64) {
        let mut guard = self
            .anchor_poll
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *guard = Some(now_ms);
    }

    fn last_anchor_poll(&self) -> Option<u64> {
        *self
            .anchor_poll
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn execute_job(
        &self,
        job: &ScheduledJob,
        expected_baseline: Option<&Baseline>,
    ) -> TerminalResult {
        let specs: Vec<TargetSpec> = job
            .write_spec()
            .targets()
            .iter()
            .map(|entry| entry.target().clone())
            .collect();
        let resolved = match self.host.target_resolver.resolve_targets(&specs) {
            Ok(resolved) => resolved,
            Err(error) => {
                return self.failed_before_write(
                    format!("target resolution failed: {}", error.message()),
                );
            }
        };
        let light_states = match resolved_light_states(job.write_spec(), &resolved) {
            Ok(states) => states,
            Err(message) => return self.failed_before_write(message),
        };
        let mut all_ids: BTreeSet<String> = light_states.keys().cloned().collect();
        all_ids.extend(job.baseline().lights().keys().cloned());
        let light_ids: Vec<String> = all_ids.into_iter().collect();
        let observed_request = ObservedStateRequest::new(light_ids.clone());
        let observed = match self
            .host
            .observed_reader
            .read_observed_state_bounded(&observed_request)
        {
            Ok(observed) => observed,
            Err(error) => {
                return self.failed_before_write(format!(
                    "observed state read failed: {}",
                    error.message()
                ));
            }
        };
        let mut drift_by_light: BTreeMap<String, Vec<DriftChange>> = BTreeMap::new();
        for light_id in &light_ids {
            let baseline_value = expected_baseline
                .and_then(|baseline| baseline.get(light_id))
                .or_else(|| job.baseline().get(light_id));
            let changes = diff_light_state(
                baseline_value,
                observed.get(light_id),
                job.drift_tolerance(),
            );
            if !changes.is_empty() {
                drift_by_light.insert(light_id.clone(), changes);
            }
        }
        if !drift_by_light.is_empty() && job.on_drift() == OnDrift::Abort {
            return self.drift_aborted_terminal(
                job,
                &light_ids,
                &observed,
                &drift_by_light,
            );
        }
        let mut skipped_results = Vec::new();
        let mut active_writes = Vec::new();
        let mut active_states: BTreeMap<String, LightState> = BTreeMap::new();
        for (light_id, state) in &light_states {
            let observed_value = observed.get(light_id).cloned();
            let skip_off = !job.include_off()
                && observed_value.as_ref().is_some_and(is_off_state);
            if skip_off {
                let mut result = TargetResult::new(light_id.clone(), TargetResultStatus::SkippedOff)
                    .with_skipped(true);
                if let Some(value) = observed_value {
                    result = result.with_states(value.clone(), value);
                }
                if let Some(drift) = drift_by_light.get(light_id) {
                    result = result.with_drift(drift.clone());
                }
                result = result.with_diagnostics(vec![
                    "light is off and include_off is false".to_owned(),
                ]);
                skipped_results.push(result);
            } else {
                active_writes.push(LightWrite::new(light_id.clone(), state.clone()));
                active_states.insert(light_id.clone(), state.clone());
            }
        }
        if active_writes.is_empty() {
            let targets = combine_targets(skipped_results, Vec::new());
            return TerminalResult::new(TerminalStatus::Fired, self.host.clock.now_ms())
                .with_summary("all targets skipped because lights are off")
                .with_targets(targets)
                .with_attempts(0);
        }
        let (status, active_targets, attempts, retry_diagnostics) = self.execute_write_attempts(
            job,
            &active_writes,
            &active_states,
            &observed,
            &drift_by_light,
        );
        let completed_at_ms = self.host.clock.now_ms();
        let targets = combine_targets(skipped_results, active_targets);
        let summary = if status == TerminalStatus::Fired {
            format!(
                "scheduled write applied to {} target(s) after {} attempt(s)",
                active_states.len(),
                attempts
            )
        } else {
            format!("scheduled write failed after {} attempt(s)", attempts)
        };
        TerminalResult::new(status, completed_at_ms)
            .with_summary(summary)
            .with_diagnostics(bounded_diagnostics(retry_diagnostics))
            .with_targets(targets)
            .with_attempts(attempts)
    }

    fn execute_write_attempts(
        &self,
        job: &ScheduledJob,
        active_writes: &[LightWrite],
        active_states: &BTreeMap<String, LightState>,
        observed: &ObservedState,
        drift_by_light: &BTreeMap<String, Vec<DriftChange>>,
    ) -> (TerminalStatus, Vec<TargetResult>, u32, Vec<String>) {
        let start_ms = self.host.clock.now_ms();
        let mut attempt = 0usize;
        let mut diagnostics = Vec::new();
        let (status, last_targets, attempts) = loop {
            attempt += 1;
            let request = ScheduledWriteRequest::new(
                job.job_id().to_owned(),
                active_writes.to_vec(),
            )
            .with_verification(WriteVerification::default_enabled());
            let outcome = self
                .host
                .write_executor
                .execute_scheduled_write(&request);
            let (succeeded, targets, failure_summary) = match outcome {
                Ok(outcome) => evaluate_outcome(
                    outcome,
                    active_states,
                    observed,
                    drift_by_light,
                ),
                Err(error) => {
                    let targets = synthesized_failed_targets(
                        active_states,
                        observed,
                        drift_by_light,
                        &error,
                    );
                    (false, targets, format!("write failed: {}", error.message()))
                }
            };
            if succeeded {
                break (TerminalStatus::Fired, targets, attempt);
            }
            diagnostics.push(format!("attempt {attempt} failed: {failure_summary}"));
            if attempt >= MAX_WRITE_ATTEMPTS {
                break (TerminalStatus::Failed, targets, attempt);
            }
            let delay_ms = RETRY_DELAYS_MS[attempt - 1];
            let elapsed_ms = self.host.clock.now_ms().saturating_sub(start_ms);
            if elapsed_ms.saturating_add(delay_ms) > RETRY_WINDOW_MS {
                diagnostics.push(format!(
                    "retry window of {RETRY_WINDOW_MS} ms exhausted"
                ));
                break (TerminalStatus::Failed, targets, attempt);
            }
            self.host.sleeper.sleep(Duration::from_millis(delay_ms));
            if self.host.clock.now_ms().saturating_sub(start_ms) > RETRY_WINDOW_MS {
                diagnostics.push(format!(
                    "retry window of {RETRY_WINDOW_MS} ms exhausted"
                ));
                break (TerminalStatus::Failed, targets, attempt);
            }
        };
        (
            status,
            last_targets,
            u32::try_from(attempts).unwrap_or(u32::MAX),
            diagnostics,
        )
    }

    fn failed_before_write(&self, summary: String) -> TerminalResult {
        let message = truncate_text(&summary, MAX_DIAGNOSTIC_BYTES);
        TerminalResult::new(TerminalStatus::Failed, self.host.clock.now_ms())
            .with_summary(truncate_text(&summary, MAX_SUMMARY_BYTES))
            .with_diagnostics(vec![message])
            .with_attempts(0)
    }

    fn drift_aborted_terminal(
        &self,
        job: &ScheduledJob,
        light_ids: &[String],
        observed: &ObservedState,
        drift_by_light: &BTreeMap<String, Vec<DriftChange>>,
    ) -> TerminalResult {
        let mut targets = Vec::new();
        let mut diagnostics = Vec::new();
        for light_id in light_ids {
            let observed_value = observed.get(light_id).cloned();
            let drift = drift_by_light
                .get(light_id)
                .cloned()
                .unwrap_or_default();
            if !drift.is_empty() {
                diagnostics.push(drift_diagnostic(light_id, &drift));
            }
            let skip_off = !job.include_off()
                && observed_value.as_ref().is_some_and(is_off_state);
            if drift.is_empty() && skip_off {
                let mut result =
                    TargetResult::new(light_id.clone(), TargetResultStatus::SkippedOff)
                        .with_skipped(true)
                        .with_diagnostics(vec![
                            "light is off and include_off is false".to_owned(),
                        ]);
                if let Some(value) = observed_value {
                    result = result.with_states(value.clone(), value);
                }
                targets.push(result);
                continue;
            }
            let mut result = TargetResult::new(light_id.clone(), TargetResultStatus::DriftAborted);
            if let Some(value) = observed_value {
                result = result.with_states(value.clone(), value);
            }
            result = result.with_drift(drift.clone());
            if drift.is_empty() {
                result = result.with_diagnostics(vec![
                    "write aborted because another target drifted from the baseline"
                        .to_owned(),
                ]);
            } else {
                result = result.with_diagnostics(vec![truncate_text(
                    &drift_diagnostic(light_id, &drift),
                    MAX_DIAGNOSTIC_BYTES,
                )]);
            }
            targets.push(result);
        }
        TerminalResult::new(TerminalStatus::AbortedStateDrift, self.host.clock.now_ms())
            .with_summary("aborted due to state drift from the baseline")
            .with_diagnostics(bounded_diagnostics(diagnostics))
            .with_targets(targets)
            .with_attempts(0)
    }
}

enum AnchorEvaluation {
    NotReady,
    Ready { expected_baseline: Option<Baseline> },
    CancelSelf { summary: String },
    CascadeFrom { predecessor_id: String },
}

fn anchor_wait_ms(
    data: &SchedulerData,
    last_poll_ms: Option<u64>,
    now_ms: u64,
) -> Option<u64> {
    let pending_ids = data.pending_anchor_job_ids();
    if pending_ids.is_empty() {
        return None;
    }
    let mut waits = Vec::new();
    let mut needs_poll = false;
    for job_id in &pending_ids {
        let Some(job) = data.job(job_id) else {
            continue;
        };
        match job.trigger() {
            Trigger::AfterJob { job_id: predecessor_id } => {
                let Some(predecessor) = data.job(predecessor_id) else {
                    waits.push(0);
                    continue;
                };
                if let Some(end_at_ms) = fired_transition_end_at_ms(predecessor) {
                    waits.push(end_at_ms.saturating_sub(now_ms));
                } else if predecessor.is_terminal() {
                    waits.push(0);
                } else {
                    needs_poll = true;
                }
            }
            Trigger::AfterTransitionOf { .. } => {
                if let Some(end_at_ms) = job.anchor_expected_end_at_ms() {
                    if now_ms < end_at_ms {
                        waits.push(end_at_ms - now_ms);
                        continue;
                    }
                }
                needs_poll = true;
            }
            _ => {}
        }
    }
    if needs_poll {
        let poll_wait = match last_poll_ms {
            None => 0,
            Some(last) => last
                .saturating_add(ANCHOR_POLL_INTERVAL_MS)
                .saturating_sub(now_ms),
        };
        waits.push(poll_wait);
    }
    waits.into_iter().min()
}

fn evaluate_job_anchor(
    data: &SchedulerData,
    job: &ScheduledJob,
    predecessor_id: &str,
    now_ms: u64,
) -> AnchorEvaluation {
    let Some(predecessor) = data.job(predecessor_id) else {
        return AnchorEvaluation::CancelSelf {
            summary: format!(
                "cancelled scheduled job {} because its predecessor job {predecessor_id} was not found",
                job.job_id()
            ),
        };
    };
    match predecessor.status() {
        JobStatus::Pending | JobStatus::Dispatching => AnchorEvaluation::NotReady,
        JobStatus::Terminal(status) => {
            if status != TerminalStatus::Fired {
                return AnchorEvaluation::CascadeFrom {
                    predecessor_id: predecessor_id.to_owned(),
                };
            }
            let Some(end_at_ms) = fired_transition_end_at_ms(predecessor) else {
                return AnchorEvaluation::NotReady;
            };
            if now_ms < end_at_ms {
                return AnchorEvaluation::NotReady;
            }
            let mut lights = BTreeMap::new();
            if let Some(baseline) = job.anchor_expected_state() {
                for (light_id, value) in baseline.lights() {
                    lights.insert(light_id.clone(), value.clone());
                }
            }
            if let Some(terminal) = predecessor.terminal_result() {
                for target in terminal.targets() {
                    if let Some(post_state) = target.post_state() {
                        lights
                            .entry(target.light_id().to_owned())
                            .or_insert_with(|| post_state.clone());
                    }
                }
            }
            let expected_baseline = if lights.is_empty() {
                None
            } else {
                Baseline::new(lights).ok()
            };
            AnchorEvaluation::Ready { expected_baseline }
        }
    }
}

fn light_is_transitioning(value: &Value) -> bool {
    value
        .get("dynamics")
        .and_then(|dynamics| dynamics.get("status"))
        .and_then(Value::as_str)
        == Some("transitioning")
}

fn finalize_terminal(
    data: &mut SchedulerData,
    job_id: &str,
    terminal: &TerminalResult,
) -> Result<(), SchedulerError> {
    finalize_terminal_single(data, job_id, terminal)?;
    if terminal.status() != TerminalStatus::Fired {
        cancel_pending_dependents(data, job_id, terminal.completed_at_ms())?;
    }
    Ok(())
}

pub(crate) fn finalize_terminal_single(
    data: &mut SchedulerData,
    job_id: &str,
    terminal: &TerminalResult,
) -> Result<(), SchedulerError> {
    let job = data.job(job_id).cloned().ok_or_else(|| {
        SchedulerError::Validation(format!("job {job_id} was not found"))
    })?;
    let (text, metadata) = notification_payload(&job, terminal);
    data.mark_terminal(job_id, terminal.clone())?;
    data.admit_notification(
        job_id,
        terminal.status(),
        terminal.completed_at_ms(),
        text,
        metadata,
    )?;
    Ok(())
}

fn cancel_pending_dependents(
    data: &mut SchedulerData,
    root_job_id: &str,
    now_ms: u64,
) -> Result<Vec<String>, SchedulerError> {
    let mut cancelled = Vec::new();
    let mut queue = VecDeque::from([root_job_id.to_owned()]);
    while let Some(predecessor_id) = queue.pop_front() {
        for job_id in data.pending_dependent_job_ids(&predecessor_id) {
            let terminal = TerminalResult::new(TerminalStatus::Cancelled, now_ms)
                .with_summary(format!(
                    "cancelled scheduled job {job_id} because predecessor job {predecessor_id} did not fire"
                ))
                .with_diagnostics(vec![format!(
                    "predecessor job {predecessor_id} ended in a terminal state that cannot be awaited"
                )]);
            finalize_terminal_single(data, &job_id, &terminal)?;
            queue.push_back(job_id.clone());
            cancelled.push(job_id);
        }
    }
    Ok(cancelled)
}

fn notification_payload(job: &ScheduledJob, terminal: &TerminalResult) -> (String, Map<String, Value>) {
    let job_id = job.job_id();
    let notification_id = notification_id_for_job(job_id);
    let status = terminal.status();
    let label = match status {
        TerminalStatus::Fired => "fired",
        TerminalStatus::Failed => "failed",
        TerminalStatus::AbortedStateDrift => "was aborted due to state drift",
        TerminalStatus::Cancelled => "was cancelled",
        TerminalStatus::Missed => "was missed",
    };
    let summary = terminal
        .summary()
        .map(str::to_owned)
        .unwrap_or_else(|| status.as_str().to_owned());
    let text = truncate_text(
        &format!("Hue scheduled job {job_id} {label}: {summary}"),
        MAX_NOTIFICATION_TEXT_BYTES,
    );
    let skipped: Vec<&str> = terminal
        .targets()
        .iter()
        .filter(|target| target.skipped())
        .map(TargetResult::light_id)
        .collect();
    let drifted: Vec<&str> = terminal
        .targets()
        .iter()
        .filter(|target| !target.drift().is_empty())
        .map(TargetResult::light_id)
        .collect();
    let targets_truncated = terminal.targets().len() > NOTIFICATION_MAX_TARGETS;
    let targets: Vec<Value> = terminal
        .targets()
        .iter()
        .take(NOTIFICATION_MAX_TARGETS)
        .map(notification_target_summary)
        .collect();
    let skipped_details_truncated = terminal
        .targets()
        .iter()
        .filter(|target| target.skipped())
        .count()
        > NOTIFICATION_MAX_SKIPPED_DETAILS;
    let skipped_details: Vec<Value> = terminal
        .targets()
        .iter()
        .filter(|target| target.skipped())
        .take(NOTIFICATION_MAX_SKIPPED_DETAILS)
        .map(notification_target_detail)
        .collect();
    let mut drift_details = Vec::new();
    let mut drift_change_count = 0usize;
    let mut drift_details_truncated = false;
    for target in terminal.targets() {
        for change in target.drift() {
            drift_change_count += 1;
            if drift_details.len() >= NOTIFICATION_MAX_DRIFT_DETAILS {
                drift_details_truncated = true;
                continue;
            }
            drift_details.push(json!({
                "light_id": target.light_id(),
                "field": change.field(),
                "baseline": compact_value(change.baseline(), NOTIFICATION_MAX_DRIFT_VALUE_BYTES),
                "observed": compact_value(change.observed(), NOTIFICATION_MAX_DRIFT_VALUE_BYTES),
            }));
        }
    }
    let diagnostics_truncated = terminal.diagnostics().len() > NOTIFICATION_MAX_DIAGNOSTICS
        || terminal
            .diagnostics()
            .iter()
            .any(|diagnostic| diagnostic.len() > NOTIFICATION_DIAGNOSTIC_BYTES);
    let diagnostics: Vec<String> = terminal
        .diagnostics()
        .iter()
        .take(NOTIFICATION_MAX_DIAGNOSTICS)
        .map(|diagnostic| truncate_text(diagnostic, NOTIFICATION_DIAGNOSTIC_BYTES))
        .collect();
    let scheduled_at_ms = job.scheduled_at_ms();
    let result_ref = json!({
        "store_file": SCHEDULER_STORE_FILE,
        "job_id": job_id,
        "notification_id": notification_id,
    });
    let mut metadata = Map::new();
    metadata.insert("notification_id".to_owned(), json!(notification_id));
    metadata.insert("job_id".to_owned(), json!(job_id));
    metadata.insert("request_id".to_owned(), json!(job.request_id()));
    metadata.insert("status".to_owned(), json!(status.as_str()));
    metadata.insert("created_at_ms".to_owned(), json!(job.created_at_ms()));
    metadata.insert(
        "created_at".to_owned(),
        json!(format_utc_ms(job.created_at_ms())),
    );
    metadata.insert("scheduled_at_ms".to_owned(), json!(scheduled_at_ms));
    metadata.insert(
        "scheduled_at".to_owned(),
        json!(scheduled_at_ms.map(format_utc_ms)),
    );
    metadata.insert(
        "completed_at_ms".to_owned(),
        json!(terminal.completed_at_ms()),
    );
    metadata.insert(
        "completed_at".to_owned(),
        json!(format_utc_ms(terminal.completed_at_ms())),
    );
    metadata.insert(
        "bridge_time_zone".to_owned(),
        json!(job.bridge_time_zone().unwrap_or("unknown")),
    );
    metadata.insert("trigger".to_owned(), json!(job.trigger()));
    metadata.insert("anchor".to_owned(), notification_anchor_metadata(job));
    metadata.insert("summary".to_owned(), json!(summary));
    metadata.insert("attempts".to_owned(), json!(terminal.attempts()));
    metadata.insert("target_count".to_owned(), json!(terminal.targets().len()));
    metadata.insert("targets".to_owned(), Value::Array(targets));
    metadata.insert("targets_truncated".to_owned(), json!(targets_truncated));
    metadata.insert("skipped_light_ids".to_owned(), json!(skipped));
    metadata.insert("skipped_light_ids_truncated".to_owned(), json!(false));
    metadata.insert("drifted_light_ids".to_owned(), json!(drifted));
    metadata.insert("drifted_light_ids_truncated".to_owned(), json!(false));
    metadata.insert("skipped_details".to_owned(), Value::Array(skipped_details));
    metadata.insert(
        "skipped_details_truncated".to_owned(),
        json!(skipped_details_truncated),
    );
    metadata.insert("drift_change_count".to_owned(), json!(drift_change_count));
    metadata.insert("drift_details".to_owned(), Value::Array(drift_details));
    metadata.insert(
        "drift_details_truncated".to_owned(),
        json!(drift_details_truncated),
    );
    metadata.insert("diagnostics".to_owned(), json!(diagnostics));
    metadata.insert(
        "diagnostics_truncated".to_owned(),
        json!(diagnostics_truncated),
    );
    metadata.insert("result_ref".to_owned(), result_ref);
    if let Some(session_id) = job.origin_session_id() {
        metadata.insert("origin_session_id".to_owned(), json!(session_id));
    }
    fit_notification_metadata(&mut metadata);
    (text, metadata)
}

fn notification_target_summary(target: &TargetResult) -> Value {
    json!({
        "light_id": target.light_id(),
        "status": target.status().as_str(),
        "skipped": target.skipped(),
        "verified": target.verified(),
        "changed_fields": target.changed_fields(),
        "diagnostics": target
            .diagnostics()
            .iter()
            .take(NOTIFICATION_TARGET_DIAGNOSTICS)
            .map(|diagnostic| truncate_text(diagnostic, NOTIFICATION_TARGET_DIAGNOSTIC_BYTES))
            .collect::<Vec<String>>(),
        "drift_fields": target
            .drift()
            .iter()
            .map(DriftChange::field)
            .collect::<Vec<&str>>(),
        "written_at_ms": target.written_at_ms(),
        "confirmed_at_ms": target.confirmed_at_ms(),
        "transition_duration_ms": target.transition_duration_ms(),
        "transition_ends_at_ms": target.transition_ends_at_ms(),
    })
}

fn notification_target_detail(target: &TargetResult) -> Value {
    json!({
        "light_id": target.light_id(),
        "status": target.status().as_str(),
        "diagnostics": target
            .diagnostics()
            .iter()
            .take(NOTIFICATION_TARGET_DIAGNOSTICS)
            .map(|diagnostic| truncate_text(diagnostic, NOTIFICATION_TARGET_DIAGNOSTIC_BYTES))
            .collect::<Vec<String>>(),
    })
}

fn notification_anchor_metadata(job: &ScheduledJob) -> Value {
    if !job.trigger().is_anchor() {
        return Value::Null;
    }
    let predecessor_job_id = match job.trigger() {
        Trigger::AfterJob { job_id } => Some(job_id.clone()),
        _ => None,
    };
    let expected_light_ids = job
        .anchor_expected_state()
        .map(|baseline| baseline.lights().keys().cloned().collect::<Vec<String>>());
    json!({
        "predecessor_job_id": predecessor_job_id,
        "expected_end_at_ms": job.anchor_expected_end_at_ms(),
        "expected_end_at": job.anchor_expected_end_at_ms().map(format_utc_ms),
        "expected_light_ids": expected_light_ids,
    })
}

fn fit_notification_metadata(metadata: &mut Map<String, Value>) {
    if metadata_fits(metadata) {
        return;
    }
    for (key, flag) in [
        ("targets", "targets_truncated"),
        ("drift_details", "drift_details_truncated"),
        ("skipped_details", "skipped_details_truncated"),
        ("diagnostics", "diagnostics_truncated"),
        ("skipped_light_ids", "skipped_light_ids_truncated"),
        ("drifted_light_ids", "drifted_light_ids_truncated"),
    ] {
        trim_metadata_array(metadata, key, flag);
        if metadata_fits(metadata) {
            return;
        }
    }
    if let Some(Value::String(summary)) = metadata.get("summary").cloned() {
        metadata.insert(
            "summary".to_owned(),
            json!(truncate_text(&summary, NOTIFICATION_FALLBACK_SUMMARY_BYTES)),
        );
    }
    if metadata_fits(metadata) {
        return;
    }
    let mut minimal = Map::new();
    for key in [
        "notification_id",
        "job_id",
        "request_id",
        "status",
        "created_at_ms",
        "created_at",
        "scheduled_at_ms",
        "scheduled_at",
        "completed_at_ms",
        "completed_at",
        "bridge_time_zone",
        "summary",
        "target_count",
        "result_ref",
        "trigger",
        "anchor",
        "origin_session_id",
    ] {
        if let Some(value) = metadata.get(key) {
            minimal.insert(key.to_owned(), compact_value(value, 256));
        }
    }
    minimal.insert("truncated".to_owned(), json!(true));
    *metadata = minimal;
    if metadata_fits(metadata) {
        return;
    }
    let mut bare = Map::new();
    for key in [
        "notification_id",
        "job_id",
        "request_id",
        "status",
        "completed_at_ms",
        "completed_at",
        "result_ref",
    ] {
        if let Some(value) = metadata.get(key) {
            bare.insert(key.to_owned(), compact_value(value, 96));
        }
    }
    bare.insert("truncated".to_owned(), json!(true));
    *metadata = bare;
}

fn trim_metadata_array(metadata: &mut Map<String, Value>, key: &str, flag: &str) {
    loop {
        if metadata_fits(metadata) {
            return;
        }
        let items = match metadata.get(key) {
            Some(Value::Array(items)) => items.clone(),
            _ => return,
        };
        if items.is_empty() {
            return;
        }
        let mut trimmed = items;
        trimmed.pop();
        metadata.insert(key.to_owned(), Value::Array(trimmed));
        metadata.insert(flag.to_owned(), json!(true));
    }
}

fn metadata_fits(metadata: &Map<String, Value>) -> bool {
    serde_json::to_string(metadata)
        .map(|text| text.len() <= MAX_NOTIFICATION_METADATA_BYTES)
        .unwrap_or(false)
}

fn compact_value(value: &Value, max_bytes: usize) -> Value {
    let serialized = match serde_json::to_string(value) {
        Ok(serialized) => serialized,
        Err(_) => return Value::Null,
    };
    if serialized.len() <= max_bytes {
        return value.clone();
    }
    Value::String(truncate_text(&serialized, max_bytes))
}

fn resolved_light_states(
    write_spec: &WriteSpec,
    resolved: &crate::host::ResolvedTargets,
) -> Result<BTreeMap<String, LightState>, String> {
    if resolved.targets().len() != write_spec.targets().len() {
        return Err(format!(
            "target resolution returned {} targets for {} requested targets",
            resolved.targets().len(),
            write_spec.targets().len()
        ));
    }
    let states_by_key: BTreeMap<String, &LightState> = write_spec
        .targets()
        .iter()
        .map(|entry| (entry.target().key(), entry.state()))
        .collect();
    let mut states = BTreeMap::new();
    for resolved_target in resolved.targets() {
        let key = resolved_target.target().key();
        let state = states_by_key.get(&key).ok_or_else(|| {
            format!("resolved target {key} is not present in the write spec")
        })?;
        if resolved_target.light_ids().is_empty() {
            return Err(format!("resolved target {key} produced no lights"));
        }
        for light_id in resolved_target.light_ids() {
            if states.insert(light_id.clone(), (*state).clone()).is_some() {
                return Err(format!(
                    "target resolution produced duplicate light {light_id}"
                ));
            }
        }
    }
    if states.is_empty() {
        return Err("target resolution produced no lights".to_owned());
    }
    Ok(states)
}

fn evaluate_outcome(
    outcome: ScheduledWriteOutcome,
    active_states: &BTreeMap<String, LightState>,
    observed: &ObservedState,
    drift_by_light: &BTreeMap<String, Vec<DriftChange>>,
) -> (bool, Vec<TargetResult>, String) {
    let mut by_id: BTreeMap<String, TargetResult> = BTreeMap::new();
    let mut duplicate_ids = Vec::new();
    for result in outcome.targets().iter().cloned() {
        let light_id = result.light_id().to_owned();
        if by_id.insert(light_id.clone(), result).is_some() {
            duplicate_ids.push(light_id);
        }
    }
    let mut succeeded = true;
    let mut failure_reasons = Vec::new();
    if !duplicate_ids.is_empty() {
        succeeded = false;
        failure_reasons.push(format!(
            "write executor returned duplicate target results for {}",
            duplicate_ids.join(", ")
        ));
    }
    let mut targets = Vec::new();
    for light_id in active_states.keys() {
        let mut result = match by_id.remove(light_id) {
            Some(result) => result,
            None => {
                succeeded = false;
                failure_reasons.push(format!("missing write result for light {light_id}"));
                TargetResult::new(light_id.clone(), TargetResultStatus::Rejected)
                    .with_diagnostics(vec![
                        "write executor omitted this target result".to_owned(),
                    ])
            }
        };
        if result.pre_state().is_none() {
            if let Some(value) = observed.get(light_id) {
                result = result.with_pre_state(value.clone());
            }
        }
        if result.drift().is_empty() {
            if let Some(drift) = drift_by_light.get(light_id) {
                result = result.with_drift(drift.clone());
            }
        }
        result = sanitize_target_result(result);
        if let Err(error) = result.validate() {
            succeeded = false;
            failure_reasons.push(format!(
                "invalid target result for light {light_id}: {error}"
            ));
            result = TargetResult::new(light_id.clone(), TargetResultStatus::Rejected)
                .with_diagnostics(vec![truncate_text(
                    &format!("invalid target result: {error}"),
                    MAX_DIAGNOSTIC_BYTES,
                )]);
        } else if matches!(
            result.status(),
            TargetResultStatus::Partial
                | TargetResultStatus::Rejected
                | TargetResultStatus::DriftAborted
        ) {
            succeeded = false;
            failure_reasons.push(format!(
                "light {light_id} finished with status {}",
                result.status().as_str()
            ));
        }
        targets.push(result);
    }
    if !by_id.is_empty() {
        succeeded = false;
        let extras: Vec<String> = by_id.keys().cloned().collect();
        failure_reasons.push(format!(
            "write executor returned unexpected target results for {}",
            extras.join(", ")
        ));
    }
    let summary = failure_reasons.join("; ");
    (succeeded, targets, summary)
}

fn sanitize_target_result(result: TargetResult) -> TargetResult {
    let mut cleaned = TargetResult::new(result.light_id(), result.status())
        .with_skipped(result.skipped())
        .with_changed_fields(result.changed_fields().to_vec())
        .with_diagnostics(bounded_diagnostics(result.diagnostics().to_vec()))
        .with_verified(result.verified(), result.verification_attempts().to_vec())
        .with_timing(
            result.written_at_ms(),
            result.confirmed_at_ms(),
            result.transition_duration_ms(),
            result.transition_ends_at_ms(),
        )
        .with_drift(result.drift().to_vec());
    if let Some(pre_state) = result.pre_state() {
        cleaned = cleaned.with_pre_state(pre_state.clone());
    }
    if let Some(post_state) = result.post_state() {
        cleaned = cleaned.with_post_state(post_state.clone());
    }
    cleaned
}

fn synthesized_failed_targets(
    active_states: &BTreeMap<String, LightState>,
    observed: &ObservedState,
    drift_by_light: &BTreeMap<String, Vec<DriftChange>>,
    error: &HostError,
) -> Vec<TargetResult> {
    active_states
        .keys()
        .map(|light_id| {
            let mut result = TargetResult::new(light_id.clone(), TargetResultStatus::Rejected)
                .with_verified(false, Vec::new())
                .with_diagnostics(bounded_diagnostics(vec![truncate_text(
                    &format!("scheduled write host error: {}", error.message()),
                    MAX_DIAGNOSTIC_BYTES,
                )]));
            if let Some(value) = observed.get(light_id) {
                result = result.with_pre_state(value.clone());
            }
            if let Some(drift) = drift_by_light.get(light_id) {
                result = result.with_drift(drift.clone());
            }
            result
        })
        .collect()
}

fn combine_targets(
    mut skipped: Vec<TargetResult>,
    active: Vec<TargetResult>,
) -> Vec<TargetResult> {
    skipped.extend(active);
    skipped.sort_by(|left, right| left.light_id().cmp(right.light_id()));
    skipped
}

fn diff_light_state(
    baseline: Option<&Value>,
    observed: Option<&Value>,
    tolerance: Option<&DriftTolerance>,
) -> Vec<DriftChange> {
    match (baseline, observed) {
        (None, None) => Vec::new(),
        (None, Some(observed)) => vec![DriftChange::new("state", Value::Null, observed.clone())],
        (Some(baseline), None) => vec![DriftChange::new("state", baseline.clone(), Value::Null)],
        (Some(baseline), Some(observed)) => {
            let mut changes = Vec::new();
            diff_value("", baseline, observed, tolerance, &mut changes);
            changes
        }
    }
}

fn is_transient_field(field: &str) -> bool {
    matches!(field, "dynamics" | "alert" | "signaling")
}

fn diff_value(
    path: &str,
    baseline: &Value,
    observed: &Value,
    tolerance: Option<&DriftTolerance>,
    changes: &mut Vec<DriftChange>,
) {
    if let (Some(baseline_map), Some(observed_map)) =
        (baseline.as_object(), observed.as_object())
    {
        let mut keys: Vec<&String> = baseline_map.keys().collect();
        keys.sort();
        for key in keys {
            if path.is_empty() && is_transient_field(key) {
                continue;
            }
            let child_path = if path.is_empty() {
                key.clone()
            } else {
                format!("{path}.{key}")
            };
            match observed_map.get(key) {
                Some(observed_value) => {
                    diff_value(
                        &child_path,
                        &baseline_map[key],
                        observed_value,
                        tolerance,
                        changes,
                    );
                }
                None => changes.push(DriftChange::new(
                    child_path,
                    baseline_map[key].clone(),
                    Value::Null,
                )),
            }
        }
        return;
    }
    if values_match_with_tolerance(path, baseline, observed, tolerance) {
        return;
    }
    let field = if path.is_empty() { "state" } else { path };
    changes.push(DriftChange::new(field, baseline.clone(), observed.clone()));
}

fn values_match_with_tolerance(
    path: &str,
    baseline: &Value,
    observed: &Value,
    tolerance: Option<&DriftTolerance>,
) -> bool {
    match (baseline, observed) {
        (Value::Number(baseline), Value::Number(observed)) => {
            match (baseline.as_f64(), observed.as_f64()) {
                (Some(baseline), Some(observed)) => {
                    let allowed = numeric_tolerance(path, tolerance);
                    (baseline - observed).abs() <= allowed + 1e-6
                }
                _ => baseline == observed,
            }
        }
        _ => baseline == observed,
    }
}

fn numeric_tolerance(path: &str, tolerance: Option<&DriftTolerance>) -> f64 {
    if path == "dimming.brightness" {
        return tolerance
            .and_then(DriftTolerance::brightness)
            .unwrap_or(DEFAULT_DRIFT_BRIGHTNESS);
    }
    if path == "color_temperature.mirek" {
        return tolerance
            .and_then(DriftTolerance::mirek)
            .map(f64::from)
            .unwrap_or_else(|| f64::from(DEFAULT_DRIFT_MIREK));
    }
    if path == "color.xy.x" || path == "color.xy.y" {
        return tolerance
            .and_then(DriftTolerance::xy)
            .unwrap_or(DEFAULT_DRIFT_XY);
    }
    0.0
}

fn is_off_state(value: &Value) -> bool {
    match value.get("on") {
        Some(Value::Object(map)) => matches!(map.get("on"), Some(Value::Bool(false))),
        Some(Value::Bool(false)) => true,
        _ => false,
    }
}

fn drift_diagnostic(light_id: &str, changes: &[DriftChange]) -> String {
    let fields: Vec<&str> = changes
        .iter()
        .map(DriftChange::field)
        .collect();
    truncate_text(
        &format!(
            "light {light_id} drifted from baseline in: {}",
            fields.join(", ")
        ),
        MAX_DIAGNOSTIC_BYTES,
    )
}

fn bounded_diagnostics(mut diagnostics: Vec<String>) -> Vec<String> {
    for diagnostic in &mut diagnostics {
        if diagnostic.len() > MAX_DIAGNOSTIC_BYTES {
            *diagnostic = truncate_text(diagnostic, MAX_DIAGNOSTIC_BYTES);
        }
    }
    diagnostics.truncate(MAX_DIAGNOSTICS);
    diagnostics
}

fn truncate_text(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
