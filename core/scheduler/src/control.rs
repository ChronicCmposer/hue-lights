use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use serde::Serialize;
use serde_json::Value;

use crate::engine::finalize_terminal_single;
use crate::host::{
    BridgeTime, BridgeTimeSource, HostError, ResolvedTargets, TargetResolver, TrackedTransition,
    TransitionTracker,
};
use crate::model::{
    Baseline, DriftTolerance, JobOptions, JobStatus, NewJob, OnDrift, ScheduledJob,
    ScheduledJobOrigin, SchedulerData, SchedulerError, TargetSpec, TerminalResult,
    TerminalStatus, Trigger, TriggerSelection, WriteSpec, validate_identifier,
};
use crate::store::SchedulerStore;
use crate::time::format_utc_ms;

#[derive(Debug, Clone, PartialEq)]
pub enum ControlError {
    Validation(String),
    NotFound { job_id: String },
    NotPending { job_id: String, status: JobStatus },
    Host(HostError),
    Store(SchedulerError),
}

impl ControlError {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Validation(_) => "validation",
            Self::NotFound { .. } => "not_found",
            Self::NotPending { .. } => "not_pending",
            Self::Host(_) => "host",
            Self::Store(_) => "store",
        }
    }
}

impl fmt::Display for ControlError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(message) => formatter.write_str(message),
            Self::NotFound { job_id } => {
                write!(formatter, "scheduled job {job_id} was not found")
            }
            Self::NotPending { job_id, status } => write!(
                formatter,
                "scheduled job {job_id} is {} and cannot be cancelled",
                status.as_str()
            ),
            Self::Host(error) => write!(formatter, "{error}"),
            Self::Store(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for ControlError {}

fn map_scheduler_error(error: SchedulerError) -> ControlError {
    match error {
        SchedulerError::Validation(message) => ControlError::Validation(message),
        other => ControlError::Store(other),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct CreateScheduledRequest {
    request_id: String,
    trigger: TriggerSelection,
    write_spec: WriteSpec,
    on_drift: OnDrift,
    include_off: bool,
    drift_tolerance: Option<DriftTolerance>,
    origin: Option<ScheduledJobOrigin>,
}

impl CreateScheduledRequest {
    pub fn new(
        request_id: impl Into<String>,
        trigger: TriggerSelection,
        write_spec: WriteSpec,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            trigger,
            write_spec,
            on_drift: OnDrift::Abort,
            include_off: false,
            drift_tolerance: None,
            origin: None,
        }
    }

    pub fn with_on_drift(mut self, on_drift: OnDrift) -> Self {
        self.on_drift = on_drift;
        self
    }

    pub fn with_include_off(mut self, include_off: bool) -> Self {
        self.include_off = include_off;
        self
    }

    pub fn with_drift_tolerance(mut self, drift_tolerance: DriftTolerance) -> Self {
        self.drift_tolerance = Some(drift_tolerance);
        self
    }

    pub fn with_origin(mut self, origin: ScheduledJobOrigin) -> Self {
        self.origin = Some(origin);
        self
    }

    pub fn with_origin_session_id(
        mut self,
        session_id: impl Into<String>,
    ) -> Result<Self, SchedulerError> {
        self.origin = Some(ScheduledJobOrigin::new(session_id)?);
        Ok(self)
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn trigger(&self) -> &TriggerSelection {
        &self.trigger
    }

    pub fn write_spec(&self) -> &WriteSpec {
        &self.write_spec
    }

    pub fn on_drift(&self) -> OnDrift {
        self.on_drift
    }

    pub fn include_off(&self) -> bool {
        self.include_off
    }

    pub fn drift_tolerance(&self) -> Option<&DriftTolerance> {
        self.drift_tolerance.as_ref()
    }

    pub fn origin(&self) -> Option<&ScheduledJobOrigin> {
        self.origin.as_ref()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ListScheduledRequest {
    detail: bool,
}

impl ListScheduledRequest {
    pub fn new(detail: bool) -> Self {
        Self { detail }
    }

    pub fn detail(&self) -> bool {
        self.detail
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CancelScheduledRequest {
    job_id: String,
}

impl CancelScheduledRequest {
    pub fn new(job_id: impl Into<String>) -> Self {
        Self {
            job_id: job_id.into(),
        }
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScheduledJobSummary {
    job_id: String,
    request_id: String,
    status: JobStatus,
    trigger: Trigger,
    created_at_ms: u64,
    created_at: String,
    scheduled_at_ms: Option<u64>,
    scheduled_at: Option<String>,
    expected_completion_at_ms: Option<u64>,
    expected_completion_at: Option<String>,
    completed_at_ms: Option<u64>,
    completed_at: Option<String>,
    on_drift: OnDrift,
    include_off: bool,
    target_count: usize,
}

impl ScheduledJobSummary {
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn status(&self) -> JobStatus {
        self.status
    }

    pub fn trigger(&self) -> &Trigger {
        &self.trigger
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn created_at(&self) -> &str {
        &self.created_at
    }

    pub fn scheduled_at_ms(&self) -> Option<u64> {
        self.scheduled_at_ms
    }

    pub fn scheduled_at(&self) -> Option<&str> {
        self.scheduled_at.as_deref()
    }

    pub fn expected_completion_at_ms(&self) -> Option<u64> {
        self.expected_completion_at_ms
    }

    pub fn expected_completion_at(&self) -> Option<&str> {
        self.expected_completion_at.as_deref()
    }

    pub fn completed_at_ms(&self) -> Option<u64> {
        self.completed_at_ms
    }

    pub fn completed_at(&self) -> Option<&str> {
        self.completed_at.as_deref()
    }

    pub fn on_drift(&self) -> OnDrift {
        self.on_drift
    }

    pub fn include_off(&self) -> bool {
        self.include_off
    }

    pub fn target_count(&self) -> usize {
        self.target_count
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ScheduledJobDetail {
    #[serde(flatten)]
    summary: ScheduledJobSummary,
    write_spec: WriteSpec,
    baseline: crate::Baseline,
    drift_tolerance: Option<DriftTolerance>,
    anchor_expected_state: Option<crate::Baseline>,
    anchor_expected_end_at_ms: Option<u64>,
    anchor_expected_end_at: Option<String>,
    terminal_result: Option<TerminalResult>,
}

impl ScheduledJobDetail {
    pub fn summary(&self) -> &ScheduledJobSummary {
        &self.summary
    }

    pub fn write_spec(&self) -> &WriteSpec {
        &self.write_spec
    }

    pub fn baseline(&self) -> &crate::Baseline {
        &self.baseline
    }

    pub fn drift_tolerance(&self) -> Option<&DriftTolerance> {
        self.drift_tolerance.as_ref()
    }

    pub fn anchor_expected_state(&self) -> Option<&crate::Baseline> {
        self.anchor_expected_state.as_ref()
    }

    pub fn anchor_expected_end_at_ms(&self) -> Option<u64> {
        self.anchor_expected_end_at_ms
    }

    pub fn anchor_expected_end_at(&self) -> Option<&str> {
        self.anchor_expected_end_at.as_deref()
    }

    pub fn terminal_result(&self) -> Option<&TerminalResult> {
        self.terminal_result.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum ScheduledJobView {
    Compact(ScheduledJobSummary),
    Detail(ScheduledJobDetail),
}

impl ScheduledJobView {
    pub fn job_id(&self) -> &str {
        match self {
            Self::Compact(summary) => summary.job_id(),
            Self::Detail(detail) => detail.summary().job_id(),
        }
    }

    pub fn status(&self) -> JobStatus {
        match self {
            Self::Compact(summary) => summary.status(),
            Self::Detail(detail) => detail.summary().status(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CreateScheduledResult {
    created: bool,
    job: ScheduledJobDetail,
    bridge_time_ms: u64,
    bridge_time: String,
    bridge_time_zone: String,
}

impl CreateScheduledResult {
    pub fn created(&self) -> bool {
        self.created
    }

    pub fn job(&self) -> &ScheduledJobDetail {
        &self.job
    }

    pub fn bridge_time_ms(&self) -> u64 {
        self.bridge_time_ms
    }

    pub fn bridge_time(&self) -> &str {
        &self.bridge_time
    }

    pub fn bridge_time_zone(&self) -> &str {
        &self.bridge_time_zone
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ListScheduledResult {
    detail: bool,
    bridge_time_ms: u64,
    bridge_time: String,
    bridge_time_zone: String,
    jobs: Vec<ScheduledJobView>,
}

impl ListScheduledResult {
    pub fn detail(&self) -> bool {
        self.detail
    }

    pub fn bridge_time_ms(&self) -> u64 {
        self.bridge_time_ms
    }

    pub fn bridge_time(&self) -> &str {
        &self.bridge_time
    }

    pub fn bridge_time_zone(&self) -> &str {
        &self.bridge_time_zone
    }

    pub fn jobs(&self) -> &[ScheduledJobView] {
        &self.jobs
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CancelledJob {
    job_id: String,
    status: TerminalStatus,
    completed_at_ms: u64,
    completed_at: String,
}

impl CancelledJob {
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn status(&self) -> TerminalStatus {
        self.status
    }

    pub fn completed_at_ms(&self) -> u64 {
        self.completed_at_ms
    }

    pub fn completed_at(&self) -> &str {
        &self.completed_at
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CancelScheduledResult {
    job_id: String,
    cancelled_job_ids: Vec<String>,
    cascade_cancelled_ids: Vec<String>,
    cancelled_jobs: Vec<CancelledJob>,
    bridge_time_ms: u64,
    bridge_time: String,
    bridge_time_zone: String,
}

impl CancelScheduledResult {
    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn cancelled_job_ids(&self) -> &[String] {
        &self.cancelled_job_ids
    }

    pub fn cascade_cancelled_ids(&self) -> &[String] {
        &self.cascade_cancelled_ids
    }

    pub fn cancelled_jobs(&self) -> &[CancelledJob] {
        &self.cancelled_jobs
    }

    pub fn bridge_time_ms(&self) -> u64 {
        self.bridge_time_ms
    }

    pub fn bridge_time(&self) -> &str {
        &self.bridge_time
    }

    pub fn bridge_time_zone(&self) -> &str {
        &self.bridge_time_zone
    }
}

#[derive(Clone)]
pub struct SchedulerControl {
    store: SchedulerStore,
    bridge_time: Arc<dyn BridgeTimeSource>,
    target_resolver: Arc<dyn TargetResolver>,
    transition_tracker: Arc<dyn TransitionTracker>,
}

impl SchedulerControl {
    pub fn new(
        store: SchedulerStore,
        bridge_time: Arc<dyn BridgeTimeSource>,
        target_resolver: Arc<dyn TargetResolver>,
        transition_tracker: Arc<dyn TransitionTracker>,
    ) -> Self {
        Self {
            store,
            bridge_time,
            target_resolver,
            transition_tracker,
        }
    }

    pub fn create(
        &self,
        request: CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError> {
        validate_identifier("request_id", &request.request_id)
            .map_err(map_scheduler_error)?;
        if let Some(existing) = self.find_by_request_id(&request.request_id)? {
            let bridge = self.bridge_time.bridge_time().map_err(ControlError::Host)?;
            return Ok(create_result(false, &existing, &bridge));
        }
        let CreateScheduledRequest {
            request_id,
            trigger,
            write_spec,
            on_drift,
            include_off,
            drift_tolerance,
            origin,
        } = request;
        let trigger = trigger.into_trigger().map_err(map_scheduler_error)?;
        write_spec.validate().map_err(map_scheduler_error)?;
        if let Some(tolerance) = &drift_tolerance {
            tolerance.validate().map_err(map_scheduler_error)?;
        }
        if let Some(origin) = &origin {
            origin.validate().map_err(map_scheduler_error)?;
        }
        let bridge = self.bridge_time.bridge_time().map_err(ControlError::Host)?;
        let now_ms = bridge.now_ms();
        trigger.validate_at(now_ms).map_err(map_scheduler_error)?;
        if let Trigger::AfterJob { job_id } = &trigger {
            let data = self.store.load().map_err(map_scheduler_error)?;
            data.validate_after_job_predecessor(job_id, now_ms)
                .map_err(map_scheduler_error)?;
        }
        let tracked_transitions = match &trigger {
            Trigger::AfterTransitionOf { lights } => {
                self.track_anchor_lights(lights)?
            }
            _ => BTreeMap::new(),
        };
        let requested_targets: Vec<TargetSpec> = write_spec
            .targets()
            .iter()
            .map(|entry| entry.target().clone())
            .collect();
        let resolved = self
            .target_resolver
            .resolve_targets(&requested_targets)
            .map_err(ControlError::Host)?;
        let light_ids = resolved_light_ids(&resolved)?;
        let mut baseline_light_ids: BTreeSet<String> = light_ids.iter().cloned().collect();
        if let Trigger::AfterTransitionOf { lights } = &trigger {
            baseline_light_ids.extend(lights.iter().cloned());
        }
        let baseline_ids: Vec<String> = baseline_light_ids.into_iter().collect();
        let captured = self
            .target_resolver
            .capture_baseline(&baseline_ids)
            .map_err(ControlError::Host)?;
        for light_id in &light_ids {
            if captured.get(light_id).is_none() {
                return Err(ControlError::Host(HostError::new(format!(
                    "baseline is missing light {light_id}"
                ))));
            }
        }
        let baseline_lights: BTreeMap<String, Value> = light_ids
            .iter()
            .filter_map(|light_id| {
                captured
                    .get(light_id)
                    .map(|state| (light_id.clone(), state.clone()))
            })
            .collect();
        let baseline = Baseline::new(baseline_lights).map_err(map_scheduler_error)?;
        let mut options = JobOptions::new()
            .with_on_drift(on_drift)
            .with_include_off(include_off)
            .with_bridge_time_zone(bridge.time_zone());
        if let Some(tolerance) = drift_tolerance {
            options = options.with_drift_tolerance(tolerance);
        }
        if let Some(origin) = origin {
            options = options.with_origin(origin);
        }
        if let Trigger::AfterTransitionOf { lights } = &trigger {
            let mut expected_lights = BTreeMap::new();
            let mut max_remaining_ms = 0u64;
            for light_id in lights {
                let fallback = captured.get(light_id).cloned().ok_or_else(|| {
                    ControlError::Host(HostError::new(format!(
                        "baseline is missing light {light_id}"
                    )))
                })?;
                match tracked_transitions
                    .get(light_id)
                    .and_then(|entry| entry.as_ref())
                {
                    Some(tracked) => {
                        max_remaining_ms = max_remaining_ms.max(tracked.remaining_ms());
                        if let Some(expected) = tracked.expected_state() {
                            expected_lights.insert(light_id.clone(), expected.clone());
                        }
                    }
                    None => {
                        expected_lights.insert(light_id.clone(), fallback);
                    }
                }
            }
            let anchor_state = Baseline::new(expected_lights).map_err(map_scheduler_error)?;
            let expected_end_at_ms = now_ms.checked_add(max_remaining_ms).ok_or_else(|| {
                ControlError::Validation("anchor expected end time overflowed".to_owned())
            })?;
            options = options
                .with_anchor_expected_state(anchor_state)
                .with_anchor_expected_end_at_ms(expected_end_at_ms);
        }
        let new_job = NewJob::new(request_id, trigger, write_spec, baseline).with_options(options);
        let outcome = self
            .store
            .add_job(now_ms, new_job)
            .map_err(map_scheduler_error)?;
        Ok(create_result(outcome.is_created(), outcome.job(), &bridge))
    }

    fn track_anchor_lights(
        &self,
        lights: &[String],
    ) -> Result<BTreeMap<String, Option<TrackedTransition>>, ControlError> {
        let mut tracked = BTreeMap::new();
        let mut known = 0usize;
        for light_id in lights {
            let entry = self
                .transition_tracker
                .tracked_transition(light_id)
                .map_err(ControlError::Host)?;
            if entry
                .as_ref()
                .and_then(|transition| transition.expected_state())
                .is_some()
            {
                known += 1;
            }
            tracked.insert(light_id.clone(), entry);
        }
        if known == 0 {
            return Err(ControlError::Validation(
                "after_transition_of requires at least one listed light with an active tracked transition and known expected state"
                    .to_owned(),
            ));
        }
        Ok(tracked)
    }

    pub fn list(
        &self,
        request: ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError> {
        let bridge = self.bridge_time.bridge_time().map_err(ControlError::Host)?;
        let data = self.store.load().map_err(map_scheduler_error)?;
        let jobs = data
            .jobs()
            .iter()
            .map(|job| {
                if request.detail {
                    ScheduledJobView::Detail(job_detail(job))
                } else {
                    ScheduledJobView::Compact(job_summary(job))
                }
            })
            .collect();
        Ok(ListScheduledResult {
            detail: request.detail,
            bridge_time_ms: bridge.now_ms(),
            bridge_time: format_utc_ms(bridge.now_ms()),
            bridge_time_zone: bridge.time_zone().to_owned(),
            jobs,
        })
    }

    pub fn cancel(
        &self,
        request: CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError> {
        validate_identifier("job_id", &request.job_id)
            .map_err(map_scheduler_error)?;
        let bridge = self.bridge_time.bridge_time().map_err(ControlError::Host)?;
        let now_ms = bridge.now_ms();
        let cancelled_jobs = self
            .store
            .update_checked(|data| cancel_jobs(data, &request.job_id, now_ms))
            .map_err(map_scheduler_error)??;
        let cancelled_job_ids: Vec<String> = cancelled_jobs
            .iter()
            .map(|job| job.job_id.clone())
            .collect();
        let cascade_cancelled_ids = cancelled_job_ids.iter().skip(1).cloned().collect();
        Ok(CancelScheduledResult {
            job_id: request.job_id,
            cancelled_job_ids,
            cascade_cancelled_ids,
            cancelled_jobs,
            bridge_time_ms: bridge.now_ms(),
            bridge_time: format_utc_ms(bridge.now_ms()),
            bridge_time_zone: bridge.time_zone().to_owned(),
        })
    }

    fn find_by_request_id(&self, request_id: &str) -> Result<Option<ScheduledJob>, ControlError> {
        let data = self.store.load().map_err(map_scheduler_error)?;
        Ok(data.find_by_request_id(request_id).cloned())
    }
}

fn resolved_light_ids(resolved: &ResolvedTargets) -> Result<Vec<String>, ControlError> {
    let light_ids: BTreeSet<String> = resolved
        .targets()
        .iter()
        .flat_map(|target| target.light_ids().iter().cloned())
        .collect();
    if light_ids.is_empty() {
        return Err(ControlError::Host(HostError::new(
            "target resolution produced no lights",
        )));
    }
    Ok(light_ids.into_iter().collect())
}

fn create_result(created: bool, job: &ScheduledJob, bridge: &BridgeTime) -> CreateScheduledResult {
    CreateScheduledResult {
        created,
        job: job_detail(job),
        bridge_time_ms: bridge.now_ms(),
        bridge_time: format_utc_ms(bridge.now_ms()),
        bridge_time_zone: bridge.time_zone().to_owned(),
    }
}

fn job_summary(job: &ScheduledJob) -> ScheduledJobSummary {
    let scheduled_at_ms = job.scheduled_at_ms();
    let expected_completion_at_ms = compute_expected_completion_at_ms(job);
    let completed_at_ms = job
        .terminal_result()
        .map(TerminalResult::completed_at_ms);
    ScheduledJobSummary {
        job_id: job.job_id().to_owned(),
        request_id: job.request_id().to_owned(),
        status: job.status(),
        trigger: job.trigger().clone(),
        created_at_ms: job.created_at_ms(),
        created_at: format_utc_ms(job.created_at_ms()),
        scheduled_at_ms,
        scheduled_at: scheduled_at_ms.map(format_utc_ms),
        expected_completion_at_ms,
        expected_completion_at: expected_completion_at_ms.map(format_utc_ms),
        completed_at_ms,
        completed_at: completed_at_ms.map(format_utc_ms),
        on_drift: job.on_drift(),
        include_off: job.include_off(),
        target_count: job.write_spec().targets().len(),
    }
}

fn job_detail(job: &ScheduledJob) -> ScheduledJobDetail {
    ScheduledJobDetail {
        summary: job_summary(job),
        write_spec: job.write_spec().clone(),
        baseline: job.baseline().clone(),
        drift_tolerance: job.drift_tolerance().cloned(),
        anchor_expected_state: job.anchor_expected_state().cloned(),
        anchor_expected_end_at_ms: job.anchor_expected_end_at_ms(),
        anchor_expected_end_at: job.anchor_expected_end_at_ms().map(format_utc_ms),
        terminal_result: job.terminal_result().cloned(),
    }
}

fn compute_expected_completion_at_ms(job: &ScheduledJob) -> Option<u64> {
    if let Some(end_at_ms) = job.anchor_expected_end_at_ms() {
        return Some(end_at_ms);
    }
    let scheduled_at_ms = job.scheduled_at_ms()?;
    let transition_ms = job
        .write_spec()
        .targets()
        .iter()
        .filter_map(|target| {
            target
                .state()
                .dynamics()
                .and_then(|dynamics| dynamics.duration_ms())
        })
        .max()
        .map(u64::from)
        .unwrap_or(0);
    scheduled_at_ms.checked_add(transition_ms)
}

fn cancel_jobs(
    data: &mut SchedulerData,
    requested_job_id: &str,
    now_ms: u64,
) -> Result<Vec<CancelledJob>, ControlError> {
    let target = data
        .job(requested_job_id)
        .ok_or_else(|| ControlError::NotFound {
            job_id: requested_job_id.to_owned(),
        })?;
    if target.status() != JobStatus::Pending {
        return Err(ControlError::NotPending {
            job_id: requested_job_id.to_owned(),
            status: target.status(),
        });
    }
    let mut cancelled_ids = vec![requested_job_id.to_owned()];
    let mut cancelled_set = BTreeSet::from([requested_job_id.to_owned()]);
    let mut index = 0;
    while index < cancelled_ids.len() {
        let predecessor = cancelled_ids[index].clone();
        index += 1;
        let dependents: Vec<String> = data
            .jobs()
            .iter()
            .filter(|job| job.status() == JobStatus::Pending)
            .filter(|job| match job.trigger() {
                Trigger::AfterJob { job_id } => job_id == &predecessor,
                _ => false,
            })
            .map(|job| job.job_id().to_owned())
            .collect();
        for dependent in dependents {
            if cancelled_set.insert(dependent.clone()) {
                cancelled_ids.push(dependent);
            }
        }
    }
    let mut entries = Vec::with_capacity(cancelled_ids.len());
    for job_id in &cancelled_ids {
        let summary = if job_id == requested_job_id {
            format!("cancelled scheduled job {job_id}")
        } else {
            format!("cancelled scheduled job {job_id} because its predecessor was cancelled")
        };
        let terminal = TerminalResult::new(TerminalStatus::Cancelled, now_ms).with_summary(summary);
        finalize_terminal_single(data, job_id, &terminal)
            .map_err(map_scheduler_error)?;
        entries.push(CancelledJob {
            job_id: job_id.clone(),
            status: TerminalStatus::Cancelled,
            completed_at_ms: now_ms,
            completed_at: format_utc_ms(now_ms),
        });
    }
    Ok(entries)
}
