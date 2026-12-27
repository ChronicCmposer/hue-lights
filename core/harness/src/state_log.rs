use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::actions::StoreAction;
use crate::effects::Effect;
use crate::state::StoreState;

pub trait Clock: Send + Sync {
    fn now(&self) -> SystemTime;
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct FixedClock {
    now: SystemTime,
}

impl FixedClock {
    pub fn new(now: SystemTime) -> Self {
        Self { now }
    }
}

impl Clock for FixedClock {
    fn now(&self) -> SystemTime {
        self.now
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StateLogError {
    Open { path: String, message: String },
    Write { path: String, message: String },
    Encode { message: String },
}

impl fmt::Display for StateLogError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Open { path, message } => {
                write!(formatter, "failed to open state update log {path}: {message}")
            }
            Self::Write { path, message } => {
                write!(formatter, "failed to write state update log {path}: {message}")
            }
            Self::Encode { message } => {
                write!(formatter, "failed to encode state update record: {message}")
            }
        }
    }
}

impl std::error::Error for StateLogError {}

#[derive(Debug, Clone, Serialize)]
pub struct StateUpdateRecord {
    sequence: u64,
    timestamp: String,
    action: StoreAction,
    changed: bool,
    effects: Vec<Effect>,
    before: StoreState,
    after: StoreState,
}

impl StateUpdateRecord {
    pub(crate) fn new(
        sequence: u64,
        timestamp: String,
        action: StoreAction,
        changed: bool,
        effects: Vec<Effect>,
        before: StoreState,
        after: StoreState,
    ) -> Self {
        Self {
            sequence,
            timestamp,
            action,
            changed,
            effects,
            before,
            after,
        }
    }

    pub fn sequence(&self) -> u64 {
        self.sequence
    }

    pub fn timestamp(&self) -> &str {
        &self.timestamp
    }

    pub fn action(&self) -> &StoreAction {
        &self.action
    }

    pub fn changed(&self) -> bool {
        self.changed
    }

    pub fn effects(&self) -> &[Effect] {
        &self.effects
    }

    pub fn before(&self) -> &StoreState {
        &self.before
    }

    pub fn after(&self) -> &StoreState {
        &self.after
    }
}

pub trait StateUpdateLogger: Send + Sync {
    fn log(&self, record: &StateUpdateRecord) -> Result<(), StateLogError>;
}

pub struct FileStateLogger {
    path: PathBuf,
    file: Mutex<File>,
    redaction_patterns: Vec<String>,
}

impl FileStateLogger {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StateLogError> {
        Self::open_with_redaction(path, &[])
    }

    pub fn open_with_redaction(
        path: impl AsRef<Path>,
        secrets: &[&str],
    ) -> Result<Self, StateLogError> {
        let path = path.as_ref().to_path_buf();
        let path_label = path.display().to_string();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent).map_err(|error| StateLogError::Open {
                    path: path_label.clone(),
                    message: error.to_string(),
                })?;
            }
        }
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .map_err(|error| StateLogError::Open {
                path: path_label,
                message: error.to_string(),
            })?;
        let mut redaction_patterns = Vec::new();
        for secret in secrets.iter().copied().filter(|secret| !secret.is_empty()) {
            let quoted = serde_json::to_string(secret).map_err(|error| StateLogError::Encode {
                message: error.to_string(),
            })?;
            let escaped = quoted[1..quoted.len() - 1].to_owned();
            if !redaction_patterns.contains(&escaped) {
                redaction_patterns.push(escaped);
            }
        }
        redaction_patterns.sort_by(|left, right| right.len().cmp(&left.len()));
        Ok(Self {
            path,
            file: Mutex::new(file),
            redaction_patterns,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    fn redact(&self, line: String) -> String {
        let mut line = line;
        for pattern in &self.redaction_patterns {
            line = line.replace(pattern, "[REDACTED]");
        }
        line
    }
}

fn encode_record(record: &StateUpdateRecord) -> Result<String, StateLogError> {
    serde_json::to_string(record).map_err(|error| StateLogError::Encode {
        message: error.to_string(),
    })
}

impl StateUpdateLogger for FileStateLogger {
    fn log(&self, record: &StateUpdateRecord) -> Result<(), StateLogError> {
        let path_label = self.path.display().to_string();
        let mut line = encode_record(record)?;
        line = self.redact(line);
        line.push('\n');
        let mut file = self
            .file
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        file.write_all(line.as_bytes())
            .map_err(|error| StateLogError::Write {
                path: path_label.clone(),
                message: error.to_string(),
            })?;
        file.flush().map_err(|error| StateLogError::Write {
            path: path_label,
            message: error.to_string(),
        })?;
        Ok(())
    }
}

#[derive(Default)]
pub struct MemoryStateLogger {
    lines: Mutex<Vec<String>>,
}

impl MemoryStateLogger {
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

impl StateUpdateLogger for MemoryStateLogger {
    fn log(&self, record: &StateUpdateRecord) -> Result<(), StateLogError> {
        let line = encode_record(record)?;
        self.lines
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(line);
        Ok(())
    }
}

pub(crate) fn format_timestamp(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or(Duration::ZERO);
    let total_seconds = duration.as_secs() as i64;
    let millis = duration.subsec_millis();
    let days = total_seconds.div_euclid(86_400);
    let seconds_of_day = total_seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3600;
    let minute = (seconds_of_day % 3600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

fn civil_from_days(days_since_epoch: i64) -> (i64, u32, u32) {
    let z = days_since_epoch + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year_base = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { year_base + 1 } else { year_base };
    (year, month, day)
}
