use std::path::PathBuf;

pub const APP_DIR: &str = "hue-lights";
pub const STATE_LOG_ENV: &str = "HUE_STATE_LOG";
pub const STATE_LOG_FILE: &str = "state-updates.jsonl";

pub fn resolve_state_log_path<F>(env: &F) -> Result<PathBuf, String>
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
    Err("cannot resolve state update log path: set HUE_STATE_LOG, XDG_STATE_HOME, or HOME".to_owned())
}
