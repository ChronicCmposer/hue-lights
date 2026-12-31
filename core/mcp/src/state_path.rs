use std::path::{Path, PathBuf};

pub const APP_DIR: &str = "hue-lights";
pub const STATE_LOG_ENV: &str = "HUE_STATE_LOG";
pub const STATE_LOG_FILE: &str = "state-updates.jsonl";
pub const METRICS_LOG_FILE: &str = "tool-metrics.jsonl";
pub const SCHEDULER_FILE: &str = "scheduler.json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatePaths {
    state_log: PathBuf,
    metrics_log: PathBuf,
    scheduler: PathBuf,
}

impl StatePaths {
    pub fn state_log(&self) -> &Path {
        &self.state_log
    }

    pub fn metrics_log(&self) -> &Path {
        &self.metrics_log
    }

    pub fn scheduler(&self) -> &Path {
        &self.scheduler
    }
}

pub fn resolve_paths<F>(state_dir: Option<&Path>, env: &F) -> Result<StatePaths, String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(directory) = state_dir {
        return Ok(StatePaths {
            state_log: directory.join(STATE_LOG_FILE),
            metrics_log: directory.join(METRICS_LOG_FILE),
            scheduler: directory.join(SCHEDULER_FILE),
        });
    }
    let state_log = resolve_state_log_path(env)?;
    let metrics_log = match state_log.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(METRICS_LOG_FILE),
        _ => PathBuf::from(METRICS_LOG_FILE),
    };
    let scheduler = resolve_scheduler_store_path(env)?;
    Ok(StatePaths {
        state_log,
        metrics_log,
        scheduler,
    })
}

fn resolve_state_log_path<F>(env: &F) -> Result<PathBuf, String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(value) = env(STATE_LOG_ENV) {
        if !value.is_empty() {
            return Ok(PathBuf::from(value));
        }
    }
    if let Some(value) = env("XDG_STATE_HOME") {
        if !value.is_empty() {
            return Ok(PathBuf::from(value).join(APP_DIR).join(STATE_LOG_FILE));
        }
    }
    if let Some(value) = env("HOME") {
        if !value.is_empty() {
            return Ok(PathBuf::from(value)
                .join(".local")
                .join("state")
                .join(APP_DIR)
                .join(STATE_LOG_FILE));
        }
    }
    Err("cannot resolve state update log path: set --state-dir, HUE_STATE_LOG, XDG_STATE_HOME, or HOME".to_owned())
}

fn resolve_scheduler_store_path<F>(env: &F) -> Result<PathBuf, String>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(value) = env("XDG_DATA_HOME") {
        if !value.is_empty() {
            return Ok(PathBuf::from(value).join(APP_DIR).join(SCHEDULER_FILE));
        }
    }
    if let Some(value) = env("HOME") {
        if !value.is_empty() {
            return Ok(PathBuf::from(value)
                .join(".local")
                .join("share")
                .join(APP_DIR)
                .join(SCHEDULER_FILE));
        }
    }
    Err("cannot resolve scheduler store path: set --state-dir, XDG_DATA_HOME, or HOME".to_owned())
}
