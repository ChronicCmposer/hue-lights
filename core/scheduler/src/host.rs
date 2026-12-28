use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use libhue::LightState;
use serde_json::Value;

use crate::{Baseline, SchedulerNotification, TargetResult, TargetSpec};

pub const DEFAULT_OBSERVED_MAX_AGE_MS: u64 = 5_000;
pub const MAX_OBSERVED_MAX_AGE_MS: u64 = 60_000;
pub const DEFAULT_WRITE_VERIFY_MS: u64 = 5_000;
pub const MAX_WRITE_VERIFY_MS: u64 = 86_400_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostError {
    message: String,
}

impl HostError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl fmt::Display for HostError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl std::error::Error for HostError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeTime {
    now_ms: u64,
    time_zone: String,
}

impl BridgeTime {
    pub fn new(now_ms: u64, time_zone: impl Into<String>) -> Self {
        Self {
            now_ms,
            time_zone: time_zone.into(),
        }
    }

    pub fn now_ms(&self) -> u64 {
        self.now_ms
    }

    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }
}

pub trait BridgeTimeSource: Send + Sync {
    fn bridge_time(&self) -> Result<BridgeTime, HostError>;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedTarget {
    target: TargetSpec,
    light_ids: Vec<String>,
}

impl ResolvedTarget {
    pub fn new(target: TargetSpec, light_ids: Vec<String>) -> Self {
        Self { target, light_ids }
    }

    pub fn target(&self) -> &TargetSpec {
        &self.target
    }

    pub fn light_ids(&self) -> &[String] {
        &self.light_ids
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedTargets {
    targets: Vec<ResolvedTarget>,
}

impl ResolvedTargets {
    pub fn new(targets: Vec<ResolvedTarget>) -> Self {
        Self { targets }
    }

    pub fn targets(&self) -> &[ResolvedTarget] {
        &self.targets
    }

    pub fn is_empty(&self) -> bool {
        self.targets.is_empty()
    }
}

pub trait TargetResolver: Send + Sync {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError>;
    fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct TrackedTransition {
    remaining_ms: u64,
    expected_state: Option<Value>,
}

impl TrackedTransition {
    pub fn new(remaining_ms: u64, expected_state: Option<Value>) -> Self {
        Self {
            remaining_ms,
            expected_state,
        }
    }

    pub fn remaining_ms(&self) -> u64 {
        self.remaining_ms
    }

    pub fn expected_state(&self) -> Option<&Value> {
        self.expected_state.as_ref()
    }
}

pub trait TransitionTracker: Send + Sync {
    fn tracked_transition(&self, light_id: &str) -> Result<Option<TrackedTransition>, HostError>;
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct ObservedState {
    lights: BTreeMap<String, Value>,
}

impl ObservedState {
    pub fn new(lights: BTreeMap<String, Value>) -> Self {
        Self { lights }
    }

    pub fn lights(&self) -> &BTreeMap<String, Value> {
        &self.lights
    }

    pub fn get(&self, light_id: &str) -> Option<&Value> {
        self.lights.get(light_id)
    }

    pub fn is_empty(&self) -> bool {
        self.lights.is_empty()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObservedStateRequest {
    light_ids: Vec<String>,
    max_age_ms: u64,
}

impl ObservedStateRequest {
    pub fn new(light_ids: Vec<String>) -> Self {
        Self {
            light_ids,
            max_age_ms: DEFAULT_OBSERVED_MAX_AGE_MS,
        }
    }

    pub fn with_max_age_ms(mut self, max_age_ms: u64) -> Self {
        self.max_age_ms = max_age_ms.min(MAX_OBSERVED_MAX_AGE_MS);
        self
    }

    pub fn light_ids(&self) -> &[String] {
        &self.light_ids
    }

    pub fn max_age_ms(&self) -> u64 {
        self.max_age_ms
    }
}

pub trait ObservedStateReader: Send + Sync {
    fn read_observed_state(&self, light_ids: &[String]) -> Result<ObservedState, HostError>;

    fn read_observed_state_bounded(
        &self,
        request: &ObservedStateRequest,
    ) -> Result<ObservedState, HostError> {
        self.read_observed_state(request.light_ids())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct LightWrite {
    light_id: String,
    state: LightState,
}

impl LightWrite {
    pub fn new(light_id: impl Into<String>, state: LightState) -> Self {
        Self {
            light_id: light_id.into(),
            state,
        }
    }

    pub fn light_id(&self) -> &str {
        &self.light_id
    }

    pub fn state(&self) -> &LightState {
        &self.state
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WriteVerification {
    enabled: bool,
    max_ms: u64,
}

impl WriteVerification {
    pub fn default_enabled() -> Self {
        Self {
            enabled: true,
            max_ms: DEFAULT_WRITE_VERIFY_MS,
        }
    }

    pub fn disabled() -> Self {
        Self {
            enabled: false,
            max_ms: DEFAULT_WRITE_VERIFY_MS,
        }
    }

    pub fn enabled_with(max_ms: u64) -> Self {
        Self {
            enabled: true,
            max_ms: max_ms.min(MAX_WRITE_VERIFY_MS),
        }
    }

    pub fn is_enabled(self) -> bool {
        self.enabled
    }

    pub fn max_ms(self) -> u64 {
        self.max_ms
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledWriteRequest {
    job_id: String,
    writes: Vec<LightWrite>,
    verification: WriteVerification,
}

impl ScheduledWriteRequest {
    pub fn new(job_id: impl Into<String>, writes: Vec<LightWrite>) -> Self {
        Self {
            job_id: job_id.into(),
            writes,
            verification: WriteVerification::default_enabled(),
        }
    }

    pub fn with_verification(mut self, verification: WriteVerification) -> Self {
        self.verification = verification;
        self
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn writes(&self) -> &[LightWrite] {
        &self.writes
    }

    pub fn verification(&self) -> WriteVerification {
        self.verification
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledWriteOutcome {
    targets: Vec<TargetResult>,
}

impl ScheduledWriteOutcome {
    pub fn new(targets: Vec<TargetResult>) -> Self {
        Self { targets }
    }

    pub fn targets(&self) -> &[TargetResult] {
        &self.targets
    }
}

pub trait ScheduledWriteExecutor: Send + Sync {
    fn execute_scheduled_write(
        &self,
        request: &ScheduledWriteRequest,
    ) -> Result<ScheduledWriteOutcome, HostError>;
}

pub trait SchedulerClock: Send + Sync {
    fn now_ms(&self) -> u64;
}

pub trait SchedulerSleeper: Send + Sync {
    fn sleep(&self, duration: Duration);
}

pub trait NotificationIntake: Send + Sync {
    fn admit_notification(&self, notification: SchedulerNotification) -> Result<(), HostError>;
}
