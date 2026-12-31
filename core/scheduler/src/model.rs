use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Duration;

use libhue::state::{MIREK_MAX, MIREK_MIN};
use libhue::{LightState, MAX_TRANSITION_DURATION_MS};
use serde::de::Error as DeError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};


pub const SCHEDULER_SCHEMA_VERSION: u32 = 1;
pub const MAX_WRITE_TARGETS: usize = 32;
pub const MAX_PENDING_JOBS: usize = 32;
pub const MAX_TERMINAL_JOBS: usize = 100;
pub const MAX_NOTIFICATIONS: usize = 100;
pub const MAX_PENDING_NOTIFICATIONS: usize = 100;
pub const MAX_JOB_DELAY_MS: u64 = 24 * 60 * 60 * 1000;
pub const MAX_SCHEDULER_FILE_BYTES: u64 = 4 * 1024 * 1024;
pub const MAX_IDENTIFIER_LEN: usize = 128;
pub const MAX_SESSION_ID_LEN: usize = 128;
pub const MAX_NOTIFICATION_ID_LEN: usize = 160;
pub const MAX_TARGET_NAME_LEN: usize = 128;
pub const MAX_NOTIFICATION_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_NOTIFICATION_METADATA_BYTES: usize = 16 * 1024;
pub const MAX_BRIDGE_TIME_ZONE_LEN: usize = 64;
pub const MAX_SUMMARY_BYTES: usize = 1024;
pub const MAX_DIAGNOSTICS: usize = 64;
pub const MAX_DIAGNOSTIC_BYTES: usize = 1024;
pub const MAX_DRIFT_BRIGHTNESS: f64 = 100.0;
pub const MAX_DRIFT_MIREK: u16 = MIREK_MAX - MIREK_MIN;
pub const MAX_DRIFT_XY: f64 = 1.0;
pub const DEFAULT_DRIFT_BRIGHTNESS: f64 = 0.5;
pub const DEFAULT_DRIFT_MIREK: u16 = 1;
pub const DEFAULT_DRIFT_XY: f64 = 0.005;
pub const DEFAULT_STORE_LOCK_TIMEOUT: Duration = Duration::from_millis(2000);
pub const SCHEDULER_STORE_FILE: &str = "scheduler.json";
pub const STORE_LOCK_SUFFIX: &str = ".lock";
pub const OWNER_LOCK_SUFFIX: &str = ".owner.lock";

#[derive(Debug, Clone, PartialEq)]
pub enum SchedulerError {
    Validation(String),
    Encode(String),
    StoreIo { path: String, message: String },
    StoreDecode { path: String, message: String },
    SchemaVersion { path: String, found: u32, supported: u32 },
    StoreTooLarge { path: String, limit: u64 },
    LockTimeout { path: String },
    OwnerLockBusy { path: String },
}

impl fmt::Display for SchedulerError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Validation(message) => write!(formatter, "{message}"),
            Self::Encode(message) => {
                write!(formatter, "failed to encode scheduler store: {message}")
            }
            Self::StoreIo { path, message } => {
                write!(formatter, "failed to access scheduler store {path}: {message}")
            }
            Self::StoreDecode { path, message } => {
                write!(formatter, "failed to decode scheduler store {path}: {message}")
            }
            Self::SchemaVersion {
                path,
                found,
                supported,
            } => write!(
                formatter,
                "unsupported scheduler store schema version {found} at {path}: expected {supported}"
            ),
            Self::StoreTooLarge { path, limit } => write!(
                formatter,
                "scheduler store {path} exceeds the {limit} byte limit"
            ),
            Self::LockTimeout { path } => {
                write!(formatter, "timed out waiting for scheduler store lock {path}")
            }
            Self::OwnerLockBusy { path } => {
                write!(formatter, "scheduler owner lock {path} is already held")
            }
        }
    }
}

impl std::error::Error for SchedulerError {}

fn validation(message: impl Into<String>) -> SchedulerError {
    SchedulerError::Validation(message.into())
}

pub fn validate_identifier(field: &str, value: &str) -> Result<(), SchedulerError> {
    if value.is_empty() {
        return Err(validation(format!("{field} must not be empty")));
    }
    if value.len() > MAX_IDENTIFIER_LEN {
        return Err(validation(format!(
            "{field} must be at most {MAX_IDENTIFIER_LEN} characters"
        )));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(validation(format!("{field} contains invalid characters")));
    }
    Ok(())
}

pub fn validate_session_id(value: &str) -> Result<(), SchedulerError> {
    if value.is_empty() {
        return Err(validation("origin session_id must not be empty"));
    }
    if value.len() > MAX_SESSION_ID_LEN {
        return Err(validation(format!(
            "origin session_id must be at most {MAX_SESSION_ID_LEN} bytes"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(validation("origin session_id contains control characters"));
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledJobOrigin {
    session_id: String,
}

impl ScheduledJobOrigin {
    pub fn new(session_id: impl Into<String>) -> Result<Self, SchedulerError> {
        let origin = Self {
            session_id: session_id.into(),
        };
        origin.validate()?;
        Ok(origin)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        validate_session_id(&self.session_id)
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }
}

pub fn validate_bridge_time_zone(field: &str, value: &str) -> Result<(), SchedulerError> {
    if value.is_empty() || value.len() > MAX_BRIDGE_TIME_ZONE_LEN {
        return Err(validation(format!(
            "{field} must be 1 to {MAX_BRIDGE_TIME_ZONE_LEN} bytes"
        )));
    }
    if value.chars().any(char::is_control) {
        return Err(validation(format!("{field} contains control characters")));
    }
    Ok(())
}

pub fn validate_duration_ms(duration_ms: u32) -> Result<(), SchedulerError> {
    if duration_ms > MAX_TRANSITION_DURATION_MS {
        return Err(validation(format!(
            "duration must be at most {MAX_TRANSITION_DURATION_MS} ms"
        )));
    }
    Ok(())
}

pub fn validate_pending_capacity(pending_jobs: usize) -> Result<(), SchedulerError> {
    if pending_jobs >= MAX_PENDING_JOBS {
        return Err(validation(format!(
            "pending job limit of {MAX_PENDING_JOBS} reached"
        )));
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetKind {
    Light,
    Room,
    Zone,
}

impl TargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Room => "room",
            Self::Zone => "zone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    kind: Option<TargetKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl TargetSpec {
    pub fn from_id(
        id: impl Into<String>,
        kind: Option<TargetKind>,
    ) -> Result<Self, SchedulerError> {
        let spec = Self {
            kind,
            id: Some(id.into()),
            name: None,
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn from_name(
        name: impl Into<String>,
        kind: Option<TargetKind>,
    ) -> Result<Self, SchedulerError> {
        let spec = Self {
            kind,
            id: None,
            name: Some(name.into()),
        };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        match (&self.id, &self.name) {
            (Some(id), None) => validate_identifier("target id", id),
            (None, Some(name)) => {
                if name.trim().is_empty() {
                    return Err(validation("target name must not be empty"));
                }
                if name.chars().count() > MAX_TARGET_NAME_LEN {
                    return Err(validation(format!(
                        "target name must be at most {MAX_TARGET_NAME_LEN} characters"
                    )));
                }
                Ok(())
            }
            _ => Err(validation("target must set exactly one of id or name")),
        }
    }

    pub fn kind(&self) -> Option<TargetKind> {
        self.kind
    }

    pub fn id(&self) -> Option<&str> {
        self.id.as_deref()
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn key(&self) -> String {
        let kind = self.kind.map(TargetKind::as_str).unwrap_or("*");
        match (&self.id, &self.name) {
            (Some(id), _) => format!("id:{kind}:{id}"),
            (_, Some(name)) => format!("name:{kind}:{}", name.to_lowercase()),
            (None, None) => String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetWriteSpec {
    target: TargetSpec,
    state: LightState,
}

impl TargetWriteSpec {
    pub fn new(target: TargetSpec, state: LightState) -> Result<Self, SchedulerError> {
        let spec = Self { target, state };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        self.target.validate()?;
        self.state
            .validate()
            .map_err(|error| validation(error.context().to_owned()))
    }

    pub fn target(&self) -> &TargetSpec {
        &self.target
    }

    pub fn state(&self) -> &LightState {
        &self.state
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WriteSpec {
    targets: Vec<TargetWriteSpec>,
}

impl WriteSpec {
    pub fn new(targets: Vec<TargetWriteSpec>) -> Result<Self, SchedulerError> {
        let spec = Self { targets };
        spec.validate()?;
        Ok(spec)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if self.targets.is_empty() {
            return Err(validation("write spec must contain at least one target"));
        }
        if self.targets.len() > MAX_WRITE_TARGETS {
            return Err(validation(format!(
                "write spec must contain at most {MAX_WRITE_TARGETS} targets"
            )));
        }
        let mut keys = BTreeSet::new();
        for entry in &self.targets {
            entry.validate()?;
            if !keys.insert(entry.target.key()) {
                return Err(validation(format!(
                    "duplicate target: {}",
                    entry.target.key()
                )));
            }
        }
        Ok(())
    }

    pub fn targets(&self) -> &[TargetWriteSpec] {
        &self.targets
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Baseline {
    lights: BTreeMap<String, Value>,
}

impl Baseline {
    pub fn new(lights: BTreeMap<String, Value>) -> Result<Self, SchedulerError> {
        let baseline = Self { lights };
        baseline.validate()?;
        Ok(baseline)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        for light_id in self.lights.keys() {
            validate_identifier("baseline light id", light_id)?;
        }
        Ok(())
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

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct DriftTolerance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brightness: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mirek: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    xy: Option<f64>,
}

impl DriftTolerance {
    pub fn new(
        brightness: Option<f64>,
        mirek: Option<u16>,
        xy: Option<f64>,
    ) -> Result<Self, SchedulerError> {
        let tolerance = Self {
            brightness,
            mirek,
            xy,
        };
        tolerance.validate()?;
        Ok(tolerance)
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if self.brightness.is_none() && self.mirek.is_none() && self.xy.is_none() {
            return Err(validation(
                "drift_tolerance must set at least one tolerance value",
            ));
        }
        if let Some(brightness) = self.brightness {
            if !(0.0..=MAX_DRIFT_BRIGHTNESS).contains(&brightness) {
                return Err(validation(format!(
                    "drift_tolerance.brightness must be within 0 and {MAX_DRIFT_BRIGHTNESS}"
                )));
            }
        }
        if let Some(mirek) = self.mirek {
            if mirek > MAX_DRIFT_MIREK {
                return Err(validation(format!(
                    "drift_tolerance.mirek must be at most {MAX_DRIFT_MIREK}"
                )));
            }
        }
        if let Some(xy) = self.xy {
            if !(0.0..=MAX_DRIFT_XY).contains(&xy) {
                return Err(validation(format!(
                    "drift_tolerance.xy must be within 0 and {MAX_DRIFT_XY}"
                )));
            }
        }
        Ok(())
    }

    pub fn brightness(&self) -> Option<f64> {
        self.brightness
    }

    pub fn mirek(&self) -> Option<u16> {
        self.mirek
    }

    pub fn xy(&self) -> Option<f64> {
        self.xy
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnDrift {
    #[default]
    Abort,
    Proceed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Trigger {
    RunAt { run_at_ms: u64 },
    Delay { delay_ms: u64 },
    AfterTransitionOf { lights: Vec<String> },
    AfterJob { job_id: String },
}

impl Trigger {
    pub fn is_anchor(&self) -> bool {
        matches!(self, Self::AfterTransitionOf { .. } | Self::AfterJob { .. })
    }

    pub fn validate_structure(&self) -> Result<(), SchedulerError> {
        match self {
            Self::RunAt { .. } => Ok(()),
            Self::Delay { delay_ms } => {
                if *delay_ms > MAX_JOB_DELAY_MS {
                    return Err(validation(format!(
                        "delay_ms must be at most {MAX_JOB_DELAY_MS}"
                    )));
                }
                Ok(())
            }
            Self::AfterTransitionOf { lights } => validate_light_list(lights),
            Self::AfterJob { job_id } => validate_identifier("after_job job_id", job_id),
        }
    }

    pub fn validate_at(&self, now_ms: u64) -> Result<(), SchedulerError> {
        self.validate_structure()?;
        match self {
            Self::RunAt { run_at_ms } => {
                if *run_at_ms < now_ms {
                    return Err(validation("run_at must not be in the past"));
                }
                if *run_at_ms - now_ms > MAX_JOB_DELAY_MS {
                    return Err(validation(format!(
                        "run_at must be at most {MAX_JOB_DELAY_MS} ms in the future"
                    )));
                }
                Ok(())
            }
            Self::Delay { .. } | Self::AfterTransitionOf { .. } | Self::AfterJob { .. } => Ok(()),
        }
    }

    pub fn scheduled_fire_at_ms(&self, created_at_ms: u64) -> Option<u64> {
        match self {
            Self::RunAt { run_at_ms } => Some(*run_at_ms),
            Self::Delay { delay_ms } => created_at_ms.checked_add(*delay_ms),
            Self::AfterTransitionOf { .. } | Self::AfterJob { .. } => None,
        }
    }
}

fn validate_anchor_options(
    trigger: &Trigger,
    anchor_expected_state: Option<&Baseline>,
    anchor_expected_end_at_ms: Option<u64>,
) -> Result<(), SchedulerError> {
    let is_anchor = matches!(
        trigger,
        Trigger::AfterTransitionOf { .. } | Trigger::AfterJob { .. }
    );
    if !is_anchor && (anchor_expected_state.is_some() || anchor_expected_end_at_ms.is_some()) {
        return Err(validation(
            "anchor fields are only valid for anchor triggers",
        ));
    }
    if matches!(trigger, Trigger::AfterTransitionOf { .. }) && anchor_expected_state.is_none() {
        return Err(validation(
            "after_transition_of anchor expected state is required",
        ));
    }
    if let Some(state) = anchor_expected_state {
        if state.is_empty() {
            return Err(validation("anchor expected state must not be empty"));
        }
        state.validate()?;
    }
    Ok(())
}

fn validate_light_list(lights: &[String]) -> Result<(), SchedulerError> {
    if lights.is_empty() {
        return Err(validation(
            "after_transition_of lights must contain at least one light",
        ));
    }
    let mut seen = BTreeSet::new();
    for light_id in lights {
        validate_identifier("after_transition_of light id", light_id)?;
        if !seen.insert(light_id.clone()) {
            return Err(validation(format!("duplicate light: {light_id}")));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct TriggerSelection {
    pub run_at_ms: Option<u64>,
    pub delay_ms: Option<u64>,
    pub after_transition_of: Option<Vec<String>>,
    pub after_job: Option<String>,
}

impl TriggerSelection {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn run_at(mut self, run_at_ms: u64) -> Self {
        self.run_at_ms = Some(run_at_ms);
        self
    }

    pub fn delay(mut self, delay_ms: u64) -> Self {
        self.delay_ms = Some(delay_ms);
        self
    }

    pub fn after_transition_of(mut self, lights: Vec<String>) -> Self {
        self.after_transition_of = Some(lights);
        self
    }

    pub fn after_job(mut self, job_id: impl Into<String>) -> Self {
        self.after_job = Some(job_id.into());
        self
    }

    pub fn count(&self) -> usize {
        usize::from(self.run_at_ms.is_some())
            + usize::from(self.delay_ms.is_some())
            + usize::from(self.after_transition_of.is_some())
            + usize::from(self.after_job.is_some())
    }

    pub fn into_trigger(self) -> Result<Trigger, SchedulerError> {
        if self.count() != 1 {
            return Err(validation("must set exactly one trigger"));
        }
        let trigger = if let Some(run_at_ms) = self.run_at_ms {
            Trigger::RunAt { run_at_ms }
        } else if let Some(delay_ms) = self.delay_ms {
            Trigger::Delay { delay_ms }
        } else if let Some(lights) = self.after_transition_of {
            Trigger::AfterTransitionOf { lights }
        } else if let Some(job_id) = self.after_job {
            Trigger::AfterJob { job_id }
        } else {
            return Err(validation("must set exactly one trigger"));
        };
        trigger.validate_structure()?;
        Ok(trigger)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalStatus {
    Fired,
    Failed,
    AbortedStateDrift,
    Cancelled,
    Missed,
}

impl TerminalStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Fired => "fired",
            Self::Failed => "failed",
            Self::AbortedStateDrift => "aborted_state_drift",
            Self::Cancelled => "cancelled",
            Self::Missed => "missed",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "fired" => Some(Self::Fired),
            "failed" => Some(Self::Failed),
            "aborted_state_drift" => Some(Self::AbortedStateDrift),
            "cancelled" => Some(Self::Cancelled),
            "missed" => Some(Self::Missed),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobStatus {
    Pending,
    Dispatching,
    Terminal(TerminalStatus),
}

impl JobStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Dispatching => "dispatching",
            Self::Terminal(status) => status.as_str(),
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "pending" => Some(Self::Pending),
            "dispatching" => Some(Self::Dispatching),
            other => TerminalStatus::parse(other).map(Self::Terminal),
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Terminal(_))
    }

    pub fn terminal_status(self) -> Option<TerminalStatus> {
        match self {
            Self::Terminal(status) => Some(status),
            Self::Pending | Self::Dispatching => None,
        }
    }
}

impl Serialize for JobStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

impl<'de> Deserialize<'de> for JobStatus {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        JobStatus::parse(&value)
            .ok_or_else(|| D::Error::custom(format!("invalid job status: {value}")))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetResultStatus {
    AppliedVerified,
    AppliedUnverified,
    Partial,
    Rejected,
    SkippedOff,
    DriftAborted,
}

impl TargetResultStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::AppliedVerified => "applied_verified",
            Self::AppliedUnverified => "applied_unverified",
            Self::Partial => "partial",
            Self::Rejected => "rejected",
            Self::SkippedOff => "skipped_off",
            Self::DriftAborted => "drift_aborted",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriftChange {
    field: String,
    baseline: Value,
    observed: Value,
}

impl DriftChange {
    pub fn new(field: impl Into<String>, baseline: Value, observed: Value) -> Self {
        Self {
            field: field.into(),
            baseline,
            observed,
        }
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if self.field.is_empty() {
            return Err(validation("drift change field must not be empty"));
        }
        Ok(())
    }

    pub fn field(&self) -> &str {
        &self.field
    }

    pub fn baseline(&self) -> &Value {
        &self.baseline
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VerificationCheck {
    at_ms: u64,
    observed: Value,
}

impl VerificationCheck {
    pub fn new(at_ms: u64, observed: Value) -> Self {
        Self { at_ms, observed }
    }

    pub fn at_ms(&self) -> u64 {
        self.at_ms
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetResult {
    light_id: String,
    status: TargetResultStatus,
    #[serde(default)]
    skipped: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pre_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    post_state: Option<Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    changed_fields: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<String>,
    #[serde(default)]
    verified: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    verification_attempts: Vec<VerificationCheck>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    confirmed_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition_duration_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition_ends_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    drift: Vec<DriftChange>,
}

impl TargetResult {
    pub fn new(light_id: impl Into<String>, status: TargetResultStatus) -> Self {
        Self {
            light_id: light_id.into(),
            status,
            skipped: false,
            pre_state: None,
            post_state: None,
            changed_fields: Vec::new(),
            diagnostics: Vec::new(),
            verified: false,
            verification_attempts: Vec::new(),
            written_at_ms: None,
            confirmed_at_ms: None,
            transition_duration_ms: None,
            transition_ends_at_ms: None,
            drift: Vec::new(),
        }
    }

    pub fn with_skipped(mut self, skipped: bool) -> Self {
        self.skipped = skipped;
        self
    }

    pub fn with_states(mut self, pre_state: Value, post_state: Value) -> Self {
        self.pre_state = Some(pre_state);
        self.post_state = Some(post_state);
        self
    }

    pub fn with_pre_state(mut self, pre_state: Value) -> Self {
        self.pre_state = Some(pre_state);
        self
    }

    pub fn with_post_state(mut self, post_state: Value) -> Self {
        self.post_state = Some(post_state);
        self
    }

    pub fn with_changed_fields(mut self, changed_fields: Vec<String>) -> Self {
        self.changed_fields = changed_fields;
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: Vec<String>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn with_verified(
        mut self,
        verified: bool,
        attempts: Vec<VerificationCheck>,
    ) -> Self {
        self.verified = verified;
        self.verification_attempts = attempts;
        self
    }

    pub fn with_timing(
        mut self,
        written_at_ms: Option<u64>,
        confirmed_at_ms: Option<u64>,
        transition_duration_ms: Option<u32>,
        transition_ends_at_ms: Option<u64>,
    ) -> Self {
        self.written_at_ms = written_at_ms;
        self.confirmed_at_ms = confirmed_at_ms;
        self.transition_duration_ms = transition_duration_ms;
        self.transition_ends_at_ms = transition_ends_at_ms;
        self
    }

    pub fn with_drift(mut self, drift: Vec<DriftChange>) -> Self {
        self.drift = drift;
        self
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        validate_identifier("target result light_id", &self.light_id)?;
        validate_diagnostics("target result", &self.diagnostics)?;
        if let Some(duration) = self.transition_duration_ms {
            validate_duration_ms(duration)?;
        }
        for change in &self.drift {
            change.validate()?;
        }
        Ok(())
    }

    pub fn light_id(&self) -> &str {
        &self.light_id
    }

    pub fn status(&self) -> TargetResultStatus {
        self.status
    }

    pub fn skipped(&self) -> bool {
        self.skipped
    }

    pub fn pre_state(&self) -> Option<&Value> {
        self.pre_state.as_ref()
    }

    pub fn post_state(&self) -> Option<&Value> {
        self.post_state.as_ref()
    }

    pub fn changed_fields(&self) -> &[String] {
        &self.changed_fields
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn verification_attempts(&self) -> &[VerificationCheck] {
        &self.verification_attempts
    }

    pub fn written_at_ms(&self) -> Option<u64> {
        self.written_at_ms
    }

    pub fn confirmed_at_ms(&self) -> Option<u64> {
        self.confirmed_at_ms
    }

    pub fn transition_duration_ms(&self) -> Option<u32> {
        self.transition_duration_ms
    }

    pub fn transition_ends_at_ms(&self) -> Option<u64> {
        self.transition_ends_at_ms
    }

    pub fn drift(&self) -> &[DriftChange] {
        &self.drift
    }
}

fn is_zero_u32(value: &u32) -> bool {
    *value == 0
}

fn validate_diagnostics(scope: &str, diagnostics: &[String]) -> Result<(), SchedulerError> {
    if diagnostics.len() > MAX_DIAGNOSTICS {
        return Err(validation(format!(
            "{scope} diagnostics must contain at most {MAX_DIAGNOSTICS} entries"
        )));
    }
    for diagnostic in diagnostics {
        if diagnostic.len() > MAX_DIAGNOSTIC_BYTES {
            return Err(validation(format!(
                "{scope} diagnostic must be at most {MAX_DIAGNOSTIC_BYTES} bytes"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TerminalResult {
    status: TerminalStatus,
    completed_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    diagnostics: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    targets: Vec<TargetResult>,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    attempts: u32,
}

impl TerminalResult {
    pub fn new(status: TerminalStatus, completed_at_ms: u64) -> Self {
        Self {
            status,
            completed_at_ms,
            summary: None,
            diagnostics: Vec::new(),
            targets: Vec::new(),
            attempts: 0,
        }
    }

    pub fn with_summary(mut self, summary: impl Into<String>) -> Self {
        self.summary = Some(summary.into());
        self
    }

    pub fn with_diagnostics(mut self, diagnostics: Vec<String>) -> Self {
        self.diagnostics = diagnostics;
        self
    }

    pub fn with_targets(mut self, targets: Vec<TargetResult>) -> Self {
        self.targets = targets;
        self
    }

    pub fn with_attempts(mut self, attempts: u32) -> Self {
        self.attempts = attempts;
        self
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if let Some(summary) = &self.summary {
            if summary.len() > MAX_SUMMARY_BYTES {
                return Err(validation(format!(
                    "terminal summary must be at most {MAX_SUMMARY_BYTES} bytes"
                )));
            }
        }
        validate_diagnostics("terminal", &self.diagnostics)?;
        let mut seen = BTreeSet::new();
        for target in &self.targets {
            target.validate()?;
            if !seen.insert(target.light_id()) {
                return Err(validation(format!(
                    "duplicate target result light id: {}",
                    target.light_id()
                )));
            }
        }
        Ok(())
    }

    pub fn status(&self) -> TerminalStatus {
        self.status
    }

    pub fn completed_at_ms(&self) -> u64 {
        self.completed_at_ms
    }

    pub fn summary(&self) -> Option<&str> {
        self.summary.as_deref()
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn targets(&self) -> &[TargetResult] {
        &self.targets
    }

    pub fn attempts(&self) -> u32 {
        self.attempts
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct JobOptions {
    on_drift: OnDrift,
    include_off: bool,
    drift_tolerance: Option<DriftTolerance>,
    anchor_expected_state: Option<Baseline>,
    anchor_expected_end_at_ms: Option<u64>,
    bridge_time_zone: Option<String>,
    origin: Option<ScheduledJobOrigin>,
}

impl Default for JobOptions {
    fn default() -> Self {
        Self {
            on_drift: OnDrift::Abort,
            include_off: false,
            drift_tolerance: None,
            anchor_expected_state: None,
            anchor_expected_end_at_ms: None,
            bridge_time_zone: None,
            origin: None,
        }
    }
}

impl JobOptions {
    pub fn new() -> Self {
        Self::default()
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

    pub fn with_anchor_expected_state(mut self, baseline: Baseline) -> Self {
        self.anchor_expected_state = Some(baseline);
        self
    }

    pub fn with_anchor_expected_end_at_ms(mut self, end_at_ms: u64) -> Self {
        self.anchor_expected_end_at_ms = Some(end_at_ms);
        self
    }

    pub fn with_bridge_time_zone(mut self, bridge_time_zone: impl Into<String>) -> Self {
        self.bridge_time_zone = Some(bridge_time_zone.into());
        self
    }

    pub fn with_origin(mut self, origin: ScheduledJobOrigin) -> Self {
        self.origin = Some(origin);
        self
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if let Some(tolerance) = &self.drift_tolerance {
            tolerance.validate()?;
        }
        if let Some(baseline) = &self.anchor_expected_state {
            baseline.validate()?;
        }
        if let Some(bridge_time_zone) = &self.bridge_time_zone {
            validate_bridge_time_zone("bridge_time_zone", bridge_time_zone)?;
        }
        if let Some(origin) = &self.origin {
            origin.validate()?;
        }
        Ok(())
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

    pub fn anchor_expected_state(&self) -> Option<&Baseline> {
        self.anchor_expected_state.as_ref()
    }

    pub fn anchor_expected_end_at_ms(&self) -> Option<u64> {
        self.anchor_expected_end_at_ms
    }

    pub fn origin(&self) -> Option<&ScheduledJobOrigin> {
        self.origin.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct NewJob {
    request_id: String,
    trigger: Trigger,
    write_spec: WriteSpec,
    baseline: Baseline,
    options: JobOptions,
}

impl NewJob {
    pub fn new(
        request_id: impl Into<String>,
        trigger: Trigger,
        write_spec: WriteSpec,
        baseline: Baseline,
    ) -> Self {
        Self {
            request_id: request_id.into(),
            trigger,
            write_spec,
            baseline,
            options: JobOptions::default(),
        }
    }

    pub fn with_options(mut self, options: JobOptions) -> Self {
        self.options = options;
        self
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn trigger(&self) -> &Trigger {
        &self.trigger
    }

    pub fn write_spec(&self) -> &WriteSpec {
        &self.write_spec
    }

    pub fn baseline(&self) -> &Baseline {
        &self.baseline
    }

    pub fn options(&self) -> &JobOptions {
        &self.options
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScheduledJob {
    job_id: String,
    request_id: String,
    created_at_ms: u64,
    trigger: Trigger,
    write_spec: WriteSpec,
    baseline: Baseline,
    on_drift: OnDrift,
    include_off: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    drift_tolerance: Option<DriftTolerance>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_expected_state: Option<Baseline>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    anchor_expected_end_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bridge_time_zone: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    origin: Option<ScheduledJobOrigin>,
    status: JobStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    terminal: Option<TerminalResult>,
}

impl ScheduledJob {
    pub fn validate_structure(&self) -> Result<(), SchedulerError> {
        validate_identifier("job_id", &self.job_id)?;
        validate_identifier("request_id", &self.request_id)?;
        self.trigger.validate_structure()?;
        self.write_spec.validate()?;
        self.baseline.validate()?;
        if let Some(tolerance) = &self.drift_tolerance {
            tolerance.validate()?;
        }
        validate_anchor_options(
            &self.trigger,
            self.anchor_expected_state.as_ref(),
            self.anchor_expected_end_at_ms,
        )?;
        if let Some(bridge_time_zone) = &self.bridge_time_zone {
            validate_bridge_time_zone("bridge_time_zone", bridge_time_zone)?;
        }
        if let Some(origin) = &self.origin {
            origin.validate()?;
        }
        match (&self.status, &self.terminal) {
            (JobStatus::Terminal(status), Some(result)) => {
                if result.status() != *status {
                    return Err(validation(
                        "terminal result status does not match job status",
                    ));
                }
                result.validate()
            }
            (JobStatus::Terminal(_), None) => {
                Err(validation("terminal job is missing its terminal result"))
            }
            (JobStatus::Pending | JobStatus::Dispatching, Some(_)) => {
                Err(validation("non-terminal job must not have a terminal result"))
            }
            (JobStatus::Pending | JobStatus::Dispatching, None) => Ok(()),
        }
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn request_id(&self) -> &str {
        &self.request_id
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn trigger(&self) -> &Trigger {
        &self.trigger
    }

    pub fn write_spec(&self) -> &WriteSpec {
        &self.write_spec
    }

    pub fn baseline(&self) -> &Baseline {
        &self.baseline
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

    pub fn anchor_expected_state(&self) -> Option<&Baseline> {
        self.anchor_expected_state.as_ref()
    }

    pub fn anchor_expected_end_at_ms(&self) -> Option<u64> {
        self.anchor_expected_end_at_ms
    }

    pub fn bridge_time_zone(&self) -> Option<&str> {
        self.bridge_time_zone.as_deref()
    }

    pub fn origin(&self) -> Option<&ScheduledJobOrigin> {
        self.origin.as_ref()
    }

    pub fn origin_session_id(&self) -> Option<&str> {
        self.origin.as_ref().map(ScheduledJobOrigin::session_id)
    }

    pub fn status(&self) -> JobStatus {
        self.status
    }

    pub fn terminal_result(&self) -> Option<&TerminalResult> {
        self.terminal.as_ref()
    }

    pub fn is_terminal(&self) -> bool {
        self.status.is_terminal()
    }

    pub fn is_active(&self) -> bool {
        !self.is_terminal()
    }

    pub fn scheduled_at_ms(&self) -> Option<u64> {
        self.trigger.scheduled_fire_at_ms(self.created_at_ms)
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulerNotification {
    notification_id: String,
    job_id: String,
    status: TerminalStatus,
    created_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    delivered_at_ms: Option<u64>,
    text: String,
    #[serde(default)]
    metadata: Map<String, Value>,
}

impl SchedulerNotification {
    pub fn validate(&self) -> Result<(), SchedulerError> {
        validate_notification_id(&self.notification_id)?;
        validate_identifier("notification job_id", &self.job_id)?;
        if self.text.is_empty() {
            return Err(validation("notification text must not be empty"));
        }
        if self.text.len() > MAX_NOTIFICATION_TEXT_BYTES {
            return Err(validation(format!(
                "notification text must be at most {MAX_NOTIFICATION_TEXT_BYTES} bytes"
            )));
        }
        if let Some(delivered_at_ms) = self.delivered_at_ms {
            if delivered_at_ms < self.created_at_ms {
                return Err(validation(
                    "notification delivered_at_ms must not precede created_at_ms",
                ));
            }
        }
        for key in self.metadata.keys() {
            if key.is_empty() {
                return Err(validation("notification metadata key must not be empty"));
            }
        }
        let metadata_bytes = serde_json::to_vec(&self.metadata)
            .map_err(|error| validation(format!("notification metadata could not be encoded: {error}")))?
            .len();
        if metadata_bytes > MAX_NOTIFICATION_METADATA_BYTES {
            return Err(validation(format!(
                "notification metadata must be at most {MAX_NOTIFICATION_METADATA_BYTES} bytes"
            )));
        }
        Ok(())
    }

    pub fn notification_id(&self) -> &str {
        &self.notification_id
    }

    pub fn job_id(&self) -> &str {
        &self.job_id
    }

    pub fn status(&self) -> TerminalStatus {
        self.status
    }

    pub fn created_at_ms(&self) -> u64 {
        self.created_at_ms
    }

    pub fn delivered_at_ms(&self) -> Option<u64> {
        self.delivered_at_ms
    }

    pub fn is_delivered(&self) -> bool {
        self.delivered_at_ms.is_some()
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn metadata(&self) -> &Map<String, Value> {
        &self.metadata
    }
}

fn validate_notification_id(value: &str) -> Result<(), SchedulerError> {
    if value.is_empty() {
        return Err(validation("notification_id must not be empty"));
    }
    if value.len() > MAX_NOTIFICATION_ID_LEN {
        return Err(validation(format!(
            "notification_id must be at most {MAX_NOTIFICATION_ID_LEN} characters"
        )));
    }
    if !value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(validation("notification_id contains invalid characters"));
    }
    Ok(())
}

pub fn notification_id_for_job(job_id: &str) -> String {
    format!("notification-{job_id}")
}

#[derive(Debug, Clone, PartialEq)]
pub enum AddJobOutcome {
    Created(ScheduledJob),
    Existing(ScheduledJob),
}

impl AddJobOutcome {
    pub fn job(&self) -> &ScheduledJob {
        match self {
            Self::Created(job) | Self::Existing(job) => job,
        }
    }

    pub fn is_created(&self) -> bool {
        matches!(self, Self::Created(_))
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SchedulerData {
    schema_version: u32,
    next_job_sequence: u64,
    jobs: Vec<ScheduledJob>,
    notifications: Vec<SchedulerNotification>,
}

impl Default for SchedulerData {
    fn default() -> Self {
        Self {
            schema_version: SCHEDULER_SCHEMA_VERSION,
            next_job_sequence: 1,
            jobs: Vec::new(),
            notifications: Vec::new(),
        }
    }
}

impl SchedulerData {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn schema_version(&self) -> u32 {
        self.schema_version
    }

    pub fn next_job_sequence(&self) -> u64 {
        self.next_job_sequence
    }

    fn next_job_id_candidate(&self) -> Result<String, SchedulerError> {
        let mut sequence = self.next_job_sequence;
        loop {
            let job_id = format!("job-{sequence:012}");
            if !self.jobs.iter().any(|job| job.job_id == job_id) {
                return Ok(job_id);
            }
            sequence = sequence
                .checked_add(1)
                .ok_or_else(|| validation("job ID sequence exhausted"))?;
        }
    }

    pub fn validate_after_job_predecessor(
        &self,
        predecessor_id: &str,
        created_at_ms: u64,
    ) -> Result<(), SchedulerError> {
        validate_identifier("after_job job_id", predecessor_id)?;
        let new_job_id = self.next_job_id_candidate()?;
        let predecessor = self.job(predecessor_id).ok_or_else(|| {
            validation(format!(
                "after_job predecessor {predecessor_id} was not found"
            ))
        })?;
        if predecessor_id == new_job_id || predecessor.created_at_ms > created_at_ms {
            return Err(validation(format!(
                "after_job predecessor {predecessor_id} must reference an older job"
            )));
        }
        if let (Some(sequence), Some(new_sequence)) = (
            job_id_sequence(predecessor_id),
            job_id_sequence(&new_job_id),
        ) {
            if sequence >= new_sequence {
                return Err(validation(format!(
                    "after_job predecessor {predecessor_id} must reference an older job"
                )));
            }
        }
        if let JobStatus::Terminal(status) = predecessor.status() {
            if status != TerminalStatus::Fired {
                return Err(validation(format!(
                    "after_job predecessor {predecessor_id} is terminal {} and cannot be awaited",
                    status.as_str()
                )));
            }
        }
        let mut visited = BTreeSet::new();
        visited.insert(predecessor_id.to_owned());
        let mut current = predecessor;
        while let Trigger::AfterJob { job_id } = current.trigger() {
            if job_id == &new_job_id {
                return Err(validation(format!(
                    "after_job predecessor {predecessor_id} would create a dependency cycle"
                )));
            }
            if !visited.insert(job_id.clone()) {
                return Err(validation(format!(
                    "after_job predecessor {predecessor_id} has a dependency cycle"
                )));
            }
            let Some(next) = self.job(job_id) else {
                return Err(validation(format!(
                    "after_job predecessor {predecessor_id} references unknown job {job_id}"
                )));
            };
            current = next;
        }
        Ok(())
    }

    pub fn jobs(&self) -> &[ScheduledJob] {
        &self.jobs
    }

    pub fn notifications(&self) -> &[SchedulerNotification] {
        &self.notifications
    }

    pub fn job(&self, job_id: &str) -> Option<&ScheduledJob> {
        self.jobs.iter().find(|job| job.job_id == job_id)
    }

    pub fn find_by_request_id(&self, request_id: &str) -> Option<&ScheduledJob> {
        self.jobs
            .iter()
            .find(|job| job.request_id == request_id)
    }

    pub fn pending_job_count(&self) -> usize {
        self.jobs.iter().filter(|job| job.is_active()).count()
    }

    pub fn terminal_job_count(&self) -> usize {
        self.jobs.iter().filter(|job| job.is_terminal()).count()
    }

    pub fn next_pending_time_due_at_ms(&self) -> Option<u64> {
        self.jobs
            .iter()
            .filter(|job| job.status == JobStatus::Pending)
            .filter_map(|job| job.scheduled_at_ms())
            .min()
    }

    pub fn pending_time_due_job_ids(&self, now_ms: u64) -> Vec<String> {
        let mut due: Vec<(u64, String)> = self
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Pending)
            .filter_map(|job| {
                let fire_at_ms = job.scheduled_at_ms()?;
                (fire_at_ms <= now_ms).then(|| (fire_at_ms, job.job_id.clone()))
            })
            .collect();
        due.sort();
        due.into_iter().map(|(_, job_id)| job_id).collect()
    }

    pub fn dispatching_job_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Dispatching)
            .map(|job| job.job_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn claim_due_time_job(
        &mut self,
        now_ms: u64,
    ) -> Result<Option<ScheduledJob>, SchedulerError> {
        let mut due: Vec<(u64, String)> = self
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Pending)
            .filter_map(|job| {
                let fire_at_ms = job.scheduled_at_ms()?;
                (fire_at_ms <= now_ms).then(|| (fire_at_ms, job.job_id.clone()))
            })
            .collect();
        due.sort();
        let Some((_, job_id)) = due.into_iter().next() else {
            return Ok(None);
        };
        self.claim_pending_job(&job_id)
    }

    pub fn claim_pending_job(
        &mut self,
        job_id: &str,
    ) -> Result<Option<ScheduledJob>, SchedulerError> {
        let job = self
            .jobs
            .iter_mut()
            .find(|job| job.job_id == job_id)
            .ok_or_else(|| validation(format!("job {job_id} was not found")))?;
        if job.status != JobStatus::Pending {
            return Ok(None);
        }
        job.status = JobStatus::Dispatching;
        Ok(Some(job.clone()))
    }

    pub fn pending_anchor_job_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Pending)
            .filter(|job| job.trigger.is_anchor())
            .map(|job| job.job_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn pending_dependent_job_ids(&self, predecessor_id: &str) -> Vec<String> {
        let mut ids: Vec<String> = self
            .jobs
            .iter()
            .filter(|job| job.status == JobStatus::Pending)
            .filter(|job| match job.trigger() {
                Trigger::AfterJob { job_id } => job_id == predecessor_id,
                _ => false,
            })
            .map(|job| job.job_id.clone())
            .collect();
        ids.sort();
        ids
    }

    pub fn anchor_expected_completion_at_ms(&self, job_id: &str) -> Option<u64> {
        let job = self.job(job_id)?;
        match job.trigger() {
            Trigger::AfterTransitionOf { .. } => job.anchor_expected_end_at_ms(),
            Trigger::AfterJob { job_id: predecessor_id } => {
                job.anchor_expected_end_at_ms().or_else(|| {
                    let predecessor = self.job(predecessor_id)?;
                    fired_transition_end_at_ms(predecessor)
                })
            }
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), SchedulerError> {
        if self.schema_version != SCHEDULER_SCHEMA_VERSION {
            return Err(validation(format!(
                "unsupported scheduler schema version {}",
                self.schema_version
            )));
        }
        if self.next_job_sequence == 0 {
            return Err(validation("next_job_sequence must be at least 1"));
        }
        let mut job_ids = BTreeSet::new();
        let mut request_ids = BTreeSet::new();
        for job in &self.jobs {
            job.validate_structure()?;
            if !job_ids.insert(job.job_id.as_str()) {
                return Err(validation(format!("duplicate job_id: {}", job.job_id)));
            }
            if !request_ids.insert(job.request_id.as_str()) {
                return Err(validation(format!(
                    "duplicate request_id: {}",
                    job.request_id
                )));
            }
        }
        if self.pending_job_count() > MAX_PENDING_JOBS {
            return Err(validation(format!(
                "pending job count exceeds {MAX_PENDING_JOBS}"
            )));
        }
        let mut notification_ids = BTreeSet::new();
        for notification in &self.notifications {
            notification.validate()?;
            if !notification_ids.insert(notification.notification_id.as_str()) {
                return Err(validation(format!(
                    "duplicate notification_id: {}",
                    notification.notification_id
                )));
            }
        }
        Ok(())
    }

    fn allocate_job_id(&mut self) -> Result<String, SchedulerError> {
        loop {
            let sequence = self.next_job_sequence;
            let next = sequence
                .checked_add(1)
                .ok_or_else(|| validation("job ID sequence exhausted"))?;
            self.next_job_sequence = next;
            let job_id = format!("job-{sequence:012}");
            if !self.jobs.iter().any(|job| job.job_id == job_id) {
                return Ok(job_id);
            }
        }
    }

    pub fn add_job(
        &mut self,
        now_ms: u64,
        new_job: NewJob,
    ) -> Result<AddJobOutcome, SchedulerError> {
        validate_identifier("request_id", &new_job.request_id)?;
        if let Some(existing) = self.find_by_request_id(&new_job.request_id) {
            return Ok(AddJobOutcome::Existing(existing.clone()));
        }
        new_job.trigger.validate_at(now_ms)?;
        new_job.write_spec.validate()?;
        new_job.baseline.validate()?;
        new_job.options.validate()?;
        validate_anchor_options(
            &new_job.trigger,
            new_job.options.anchor_expected_state.as_ref(),
            new_job.options.anchor_expected_end_at_ms,
        )?;
        if let Trigger::AfterJob { job_id } = &new_job.trigger {
            self.validate_after_job_predecessor(job_id, now_ms)?;
        }
        validate_pending_capacity(self.pending_job_count())?;
        let job_id = self.allocate_job_id()?;
        let job = ScheduledJob {
            job_id,
            request_id: new_job.request_id,
            created_at_ms: now_ms,
            trigger: new_job.trigger,
            write_spec: new_job.write_spec,
            baseline: new_job.baseline,
            on_drift: new_job.options.on_drift,
            include_off: new_job.options.include_off,
            drift_tolerance: new_job.options.drift_tolerance,
            anchor_expected_state: new_job.options.anchor_expected_state,
            anchor_expected_end_at_ms: new_job.options.anchor_expected_end_at_ms,
            bridge_time_zone: new_job.options.bridge_time_zone,
            origin: new_job.options.origin,
            status: JobStatus::Pending,
            terminal: None,
        };
        job.validate_structure()?;
        self.jobs.push(job.clone());
        Ok(AddJobOutcome::Created(job))
    }

    pub fn mark_terminal(
        &mut self,
        job_id: &str,
        result: TerminalResult,
    ) -> Result<(), SchedulerError> {
        result.validate()?;
        let job = self
            .jobs
            .iter_mut()
            .find(|job| job.job_id == job_id)
            .ok_or_else(|| validation(format!("job {job_id} was not found")))?;
        if job.is_terminal() {
            return Err(validation(format!("job {job_id} is already terminal")));
        }
        job.status = JobStatus::Terminal(result.status());
        job.terminal = Some(result);
        self.enforce_retention();
        Ok(())
    }

    pub fn admit_notification(
        &mut self,
        job_id: &str,
        status: TerminalStatus,
        created_at_ms: u64,
        text: impl Into<String>,
        metadata: Map<String, Value>,
    ) -> Result<SchedulerNotification, SchedulerError> {
        validate_identifier("job_id", job_id)?;
        let notification_id = notification_id_for_job(job_id);
        validate_notification_id(&notification_id)?;
        if let Some(existing) = self
            .notifications
            .iter()
            .find(|notification| notification.notification_id == notification_id)
        {
            return Ok(existing.clone());
        }
        let job = self
            .job(job_id)
            .ok_or_else(|| validation(format!("job {job_id} was not found")))?;
        if job.status() != JobStatus::Terminal(status) {
            return Err(validation(format!(
                "notification requires terminal job {job_id}"
            )));
        }
        let notification = SchedulerNotification {
            notification_id: notification_id.clone(),
            job_id: job_id.to_owned(),
            status,
            created_at_ms,
            delivered_at_ms: None,
            text: text.into(),
            metadata,
        };
        notification.validate()?;
        self.notifications.push(notification);
        self.enforce_retention();
        self.notifications
            .iter()
            .find(|item| item.notification_id == notification_id)
            .cloned()
            .ok_or_else(|| validation("notification was not retained"))
    }

    pub fn deliver_notification(
        &mut self,
        notification_id: &str,
        delivered_at_ms: u64,
    ) -> Result<SchedulerNotification, SchedulerError> {
        let notification = self
            .notifications
            .iter_mut()
            .find(|notification| notification.notification_id == notification_id)
            .ok_or_else(|| validation(format!("notification {notification_id} was not found")))?;
        if notification.delivered_at_ms.is_none() {
            if delivered_at_ms < notification.created_at_ms {
                return Err(validation(
                    "delivered_at_ms must not precede notification created_at_ms",
                ));
            }
            notification.delivered_at_ms = Some(delivered_at_ms);
        }
        let delivered = notification.clone();
        self.enforce_retention();
        Ok(delivered)
    }

    pub fn enforce_retention(&mut self) {
        self.prune_terminal_jobs();
        self.prune_notifications();
    }

    fn prune_terminal_jobs(&mut self) {
        let mut terminal: Vec<(u64, String)> = self
            .jobs
            .iter()
            .filter(|job| job.is_terminal())
            .map(|job| {
                let completed_at_ms = job
                    .terminal_result()
                    .map(TerminalResult::completed_at_ms)
                    .unwrap_or(job.created_at_ms);
                (completed_at_ms, job.job_id.clone())
            })
            .collect();
        if terminal.len() <= MAX_TERMINAL_JOBS {
            return;
        }
        terminal.sort();
        let excess = terminal.len() - MAX_TERMINAL_JOBS;
        let remove: BTreeSet<String> = terminal
            .into_iter()
            .take(excess)
            .map(|(_, job_id)| job_id)
            .collect();
        self.jobs.retain(|job| !remove.contains(&job.job_id));
    }

    fn prune_notifications(&mut self) {
        self.prune_delivered_notifications();
        self.prune_pending_notifications();
    }

    fn prune_delivered_notifications(&mut self) {
        let mut delivered: Vec<(u64, String)> = self
            .notifications
            .iter()
            .filter(|notification| notification.is_delivered())
            .map(|notification| {
                (
                    notification.delivered_at_ms.unwrap_or(notification.created_at_ms),
                    notification.notification_id.clone(),
                )
            })
            .collect();
        if delivered.len() <= MAX_NOTIFICATIONS {
            return;
        }
        delivered.sort();
        let excess = delivered.len() - MAX_NOTIFICATIONS;
        let remove: BTreeSet<String> = delivered
            .into_iter()
            .take(excess)
            .map(|(_, notification_id)| notification_id)
            .collect();
        self.notifications
            .retain(|notification| !remove.contains(&notification.notification_id));
    }

    fn prune_pending_notifications(&mut self) {
        let mut pending: Vec<(u64, String)> = self
            .notifications
            .iter()
            .filter(|notification| !notification.is_delivered())
            .map(|notification| (notification.created_at_ms, notification.notification_id.clone()))
            .collect();
        if pending.len() <= MAX_PENDING_NOTIFICATIONS {
            return;
        }
        pending.sort();
        let excess = pending.len() - MAX_PENDING_NOTIFICATIONS;
        let remove: BTreeSet<String> = pending
            .into_iter()
            .take(excess)
            .map(|(_, notification_id)| notification_id)
            .collect();
        self.notifications
            .retain(|notification| !remove.contains(&notification.notification_id));
    }
}

pub fn fired_transition_end_at_ms(job: &ScheduledJob) -> Option<u64> {
    if job.status() != JobStatus::Terminal(TerminalStatus::Fired) {
        return None;
    }
    let terminal = job.terminal_result()?;
    let mut end_at_ms = terminal.completed_at_ms();
    for target in terminal.targets() {
        if let Some(transition_end) = target.transition_ends_at_ms() {
            end_at_ms = end_at_ms.max(transition_end);
        }
    }
    Some(end_at_ms)
}

fn job_id_sequence(job_id: &str) -> Option<u64> {
    let digits = job_id.strip_prefix("job-")?;
    if digits.is_empty() || !digits.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    digits.parse().ok()
}
