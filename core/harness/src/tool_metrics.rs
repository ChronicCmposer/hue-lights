use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use hue_scheduler::ScheduledJobOrigin;
use hue_tools::{HueBackend, ToolOutcome};
use serde::Serialize;

use crate::origin_backend::OriginBackend;
use crate::state_log::Clock;

const KNOWN_TOOLS: [&str; 11] = [
    hue_tools::BRIDGE_INFO_TOOL,
    hue_tools::LIST_LIGHTS_TOOL,
    hue_tools::GET_LIGHT_TOOL,
    hue_tools::LIST_GROUPS_TOOL,
    hue_tools::GET_GROUP_TOOL,
    hue_tools::LIST_SCENES_TOOL,
    hue_tools::SET_LIGHT_TOOL,
    hue_tools::SET_GROUP_TOOL,
    hue_tools::RECALL_SCENE_TOOL,
    hue_tools::HUE_SET_TOOL,
    hue_tools::HUE_ADJUST_TOOL,
];

pub type ToolMetricsWarning = Arc<dyn Fn(&str) + Send + Sync>;

fn recorded_tool_name(tool: &str) -> String {
    if KNOWN_TOOLS.contains(&tool) {
        tool.to_owned()
    } else {
        "unknown".to_owned()
    }
}

fn elapsed_ms(start: SystemTime, end: SystemTime) -> u64 {
    let millis = end
        .duration_since(start)
        .unwrap_or(Duration::ZERO)
        .as_millis();
    u64::try_from(millis).unwrap_or(u64::MAX)
}

fn count_u64(count: usize) -> u64 {
    u64::try_from(count).unwrap_or(u64::MAX)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ToolMetricsRecord {
    tool: String,
    target_count: u64,
    put_count: u64,
    accept_ms: u64,
    event_ms: u64,
    total_ms: u64,
    outcome: String,
}

impl ToolMetricsRecord {
    pub(crate) fn new(
        tool: &str,
        target_count: u64,
        put_count: u64,
        accept_ms: u64,
        event_ms: u64,
        total_ms: u64,
        outcome: &str,
    ) -> Self {
        Self {
            tool: recorded_tool_name(tool),
            target_count,
            put_count,
            accept_ms,
            event_ms,
            total_ms,
            outcome: outcome.to_owned(),
        }
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }

    pub fn target_count(&self) -> u64 {
        self.target_count
    }

    pub fn put_count(&self) -> u64 {
        self.put_count
    }

    pub fn accept_ms(&self) -> u64 {
        self.accept_ms
    }

    pub fn event_ms(&self) -> u64 {
        self.event_ms
    }

    pub fn total_ms(&self) -> u64 {
        self.total_ms
    }

    pub fn outcome(&self) -> &str {
        &self.outcome
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolMetricsError {
    Open { path: String, message: String },
    Write { path: String, message: String },
    Encode { message: String },
}

impl fmt::Display for ToolMetricsError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path, message } => {
                write!(formatter, "failed to open tool metrics log {path}: {message}")
            }
            Self::Write { path, message } => {
                write!(formatter, "failed to write tool metrics log {path}: {message}")
            }
            Self::Encode { message } => {
                write!(formatter, "failed to encode tool metrics record: {message}")
            }
        }
    }
}

impl std::error::Error for ToolMetricsError {}

pub trait ToolMetricsLogger: Send + Sync {
    fn log(&self, record: &ToolMetricsRecord) -> Result<(), ToolMetricsError>;
}

pub struct FileToolMetricsLogger {
    path: PathBuf,
    file: Mutex<File>,
}

impl FileToolMetricsLogger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, ToolMetricsError> {
        let path = path.as_ref().to_path_buf();
        let path_label = path.display().to_string();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| ToolMetricsError::Open {
                    path: path_label.clone(),
                    message: error.to_string(),
                })?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| ToolMetricsError::Open {
                path: path_label,
                message: error.to_string(),
            })?;
        Ok(Self {
            path,
            file: Mutex::new(file),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

fn encode_record(record: &ToolMetricsRecord) -> Result<String, ToolMetricsError> {
    serde_json::to_string(record).map_err(|error| ToolMetricsError::Encode {
        message: error.to_string(),
    })
}

impl ToolMetricsLogger for FileToolMetricsLogger {
    fn log(&self, record: &ToolMetricsRecord) -> Result<(), ToolMetricsError> {
        let path_label = self.path.display().to_string();
        let mut line = encode_record(record)?;
        line.push('\n');
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        file.write_all(line.as_bytes())
            .map_err(|error| ToolMetricsError::Write {
                path: path_label.clone(),
                message: error.to_string(),
            })?;
        file.flush().map_err(|error| ToolMetricsError::Write {
            path: path_label,
            message: error.to_string(),
        })?;
        Ok(())
    }
}

#[derive(Default)]
pub struct MemoryToolMetricsLogger {
    lines: Mutex<Vec<String>>,
}

impl MemoryToolMetricsLogger {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }
}

impl ToolMetricsLogger for MemoryToolMetricsLogger {
    fn log(&self, record: &ToolMetricsRecord) -> Result<(), ToolMetricsError> {
        let line = encode_record(record)?;
        self.lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(line);
        Ok(())
    }
}

struct CallState {
    active: bool,
    started_at: SystemTime,
    accepted_at: Option<SystemTime>,
    confirmed_at: Option<SystemTime>,
    target_count: usize,
    put_count: usize,
}

impl Default for CallState {
    fn default() -> Self {
        Self {
            active: false,
            started_at: SystemTime::UNIX_EPOCH,
            accepted_at: None,
            confirmed_at: None,
            target_count: 0,
            put_count: 0,
        }
    }
}

#[derive(Default)]
pub(crate) struct CallMetricsState {
    state: Mutex<CallState>,
}

impl CallMetricsState {
    pub(crate) fn begin(&self, started_at: SystemTime) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *state = CallState {
            active: true,
            started_at,
            accepted_at: None,
            confirmed_at: None,
            target_count: 0,
            put_count: 0,
        };
    }

    pub(crate) fn set_counts(&self, target_count: usize, put_count: usize) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active {
            state.target_count = target_count;
            state.put_count = put_count;
        }
    }

    pub(crate) fn mark_accept(&self, at: SystemTime) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active && state.accepted_at.is_none() {
            state.accepted_at = Some(at);
        }
    }

    pub(crate) fn mark_event(&self, at: SystemTime) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if state.active && state.accepted_at.is_some() {
            state.confirmed_at = Some(at);
        }
    }

    pub(crate) fn finish(
        &self,
        tool: &str,
        outcome: &str,
        ended_at: SystemTime,
    ) -> ToolMetricsRecord {
        let mut guard = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let state = std::mem::take(&mut *guard);
        let accept_ms = state
            .accepted_at
            .map(|accepted_at| elapsed_ms(state.started_at, accepted_at))
            .unwrap_or(0);
        let event_ms = match (state.accepted_at, state.confirmed_at) {
            (Some(accepted_at), Some(confirmed_at)) => elapsed_ms(accepted_at, confirmed_at),
            _ => 0,
        };
        let total_ms = elapsed_ms(state.started_at, ended_at);
        ToolMetricsRecord::new(
            tool,
            count_u64(state.target_count),
            count_u64(state.put_count),
            accept_ms,
            event_ms,
            total_ms,
            outcome,
        )
    }
}

fn outcome_label(outcome: &ToolOutcome) -> &'static str {
    if let Some(category) = outcome.error_category() {
        return category;
    }
    if outcome.is_error() {
        return "error";
    }
    "ok"
}

#[derive(Clone)]
pub struct ToolExecutor {
    backend: Arc<dyn HueBackend>,
    metrics: Arc<CallMetricsState>,
    clock: Arc<dyn Clock>,
    logger: Option<Arc<dyn ToolMetricsLogger>>,
    warning: ToolMetricsWarning,
}

impl ToolExecutor {
    pub(crate) fn new(
        backend: Arc<dyn HueBackend>,
        metrics: Arc<CallMetricsState>,
        clock: Arc<dyn Clock>,
        logger: Option<Arc<dyn ToolMetricsLogger>>,
        warning: ToolMetricsWarning,
    ) -> Self {
        Self {
            backend,
            metrics,
            clock,
            logger,
            warning,
        }
    }

    pub fn execute_json(&self, tool: &str, arguments_json: &str) -> ToolOutcome {
        self.execute_json_with_backend(self.backend.clone(), tool, arguments_json)
    }

    pub fn execute_json_with_job_origin(
        &self,
        tool: &str,
        arguments_json: &str,
        origin: Option<ScheduledJobOrigin>,
    ) -> ToolOutcome {
        let backend: Arc<dyn HueBackend> = match origin {
            Some(origin) => Arc::new(OriginBackend::new(self.backend.clone(), Some(origin))),
            None => self.backend.clone(),
        };
        self.execute_json_with_backend(backend, tool, arguments_json)
    }

    fn execute_json_with_backend(
        &self,
        backend: Arc<dyn HueBackend>,
        tool: &str,
        arguments_json: &str,
    ) -> ToolOutcome {
        let started_at = self.clock.now();
        self.metrics.begin(started_at);
        let outcome = hue_tools::execute_tool_json(backend.as_ref(), tool, arguments_json);
        let ended_at = self.clock.now();
        let record = self
            .metrics
            .finish(tool, outcome_label(&outcome), ended_at);
        if let Some(logger) = &self.logger {
            if let Err(error) = logger.log(&record) {
                (self.warning)(&format!("tool metrics log failed: {error}"));
            }
        }
        outcome
    }
}

pub(crate) fn default_tool_metrics_warning() -> ToolMetricsWarning {
    Arc::new(|message: &str| {
        eprintln!("hue-harness: {message}");
    })
}
