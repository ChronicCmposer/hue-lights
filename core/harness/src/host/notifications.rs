use hue_scheduler::SchedulerNotification;
use serde_json::{Map, Value, json};

pub(crate) const FRAME_SOURCE: &str = "hue-scheduler";
pub(crate) const FRAME_KIND: &str = "scheduled_job_terminal";

const MAX_FRAME_BYTES: usize = 65_536;
const MAX_TEXT_BYTES: usize = 32_768;
const MAX_METADATA_BYTES: usize = 16_384;

pub(crate) fn build_frame(
    notification: &SchedulerNotification,
    secrets: &[&str],
) -> Result<String, String> {
    let ordered: Vec<&str> = ordered_secrets(secrets);
    let mut metadata = match redact_value(&ordered, Value::Object(notification.metadata().clone())) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    fit_metadata(&ordered, &mut metadata)?;
    let mut text = truncate_utf8(
        &redact_text(&ordered, notification.text()),
        MAX_TEXT_BYTES,
    );
    loop {
        let frame_value = json!({
            "id": notification.notification_id(),
            "source": FRAME_SOURCE,
            "kind": FRAME_KIND,
            "text": text,
            "metadata": Value::Object(metadata.clone()),
        });
        let frame = serde_json::to_string(&frame_value)
            .map_err(|error| format!("synthetic notification frame could not be encoded: {error}"))?;
        if frame.len() <= MAX_FRAME_BYTES {
            return Ok(frame);
        }
        if text.len() <= 1 {
            return Err("synthetic notification frame exceeds size limit".to_owned());
        }
        text = truncate_utf8(&text, (text.len() / 2).max(1));
    }
}

fn ordered_secrets<'a>(secrets: &'a [&'a str]) -> Vec<&'a str> {
    let mut ordered: Vec<&str> = secrets
        .iter()
        .copied()
        .filter(|secret| !secret.is_empty())
        .collect();
    ordered.sort_by(|left, right| right.len().cmp(&left.len()));
    ordered
}

fn redact_text(ordered: &[&str], text: &str) -> String {
    let mut redacted = text.to_owned();
    for secret in ordered {
        redacted = redacted.replace(secret, "[REDACTED]");
    }
    redacted
}

fn redact_value(ordered: &[&str], value: Value) -> Value {
    match value {
        Value::String(text) => Value::String(redact_text(ordered, &text)),
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| redact_value(ordered, item))
                .collect(),
        ),
        Value::Object(map) => {
            let mut redacted = Map::new();
            for (key, item) in map {
                let key = redact_text(ordered, &key);
                redacted.insert(key, redact_value(ordered, item));
            }
            Value::Object(redacted)
        }
        other => other,
    }
}

fn fit_metadata(ordered: &[&str], metadata: &mut Map<String, Value>) -> Result<(), String> {
    if metadata_fits(metadata) {
        return Ok(());
    }
    for key in [
        "targets",
        "drift_details",
        "skipped_details",
        "diagnostics",
        "skipped_light_ids",
        "drifted_light_ids",
    ] {
        while !metadata_fits(metadata) {
            let items = match metadata.get(key) {
                Some(Value::Array(items)) => items.clone(),
                _ => break,
            };
            if items.is_empty() {
                break;
            }
            let mut trimmed = items;
            trimmed.pop();
            metadata.insert(key.to_owned(), Value::Array(trimmed));
            metadata.insert(format!("{key}_truncated"), json!(true));
        }
        if metadata_fits(metadata) {
            return Ok(());
        }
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
    ] {
        if let Some(value) = metadata.get(key) {
            minimal.insert(key.to_owned(), compact_value(ordered, value, 256));
        }
    }
    minimal.insert("truncated".to_owned(), json!(true));
    *metadata = minimal;
    if metadata_fits(metadata) {
        return Ok(());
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
            bare.insert(key.to_owned(), compact_value(ordered, value, 96));
        }
    }
    bare.insert("truncated".to_owned(), json!(true));
    *metadata = bare;
    if metadata_fits(metadata) {
        return Ok(());
    }
    Err("synthetic notification metadata exceeds size limit".to_owned())
}

fn metadata_fits(metadata: &Map<String, Value>) -> bool {
    serde_json::to_string(metadata)
        .map(|text| text.len() <= MAX_METADATA_BYTES)
        .unwrap_or(false)
}

fn compact_value(ordered: &[&str], value: &Value, max_bytes: usize) -> Value {
    let serialized = match serde_json::to_string(value) {
        Ok(serialized) => serialized,
        Err(_) => return Value::Null,
    };
    if serialized.len() <= max_bytes {
        return redact_value(ordered, value.clone());
    }
    let redacted = redact_text(ordered, &serialized);
    Value::String(truncate_utf8(&redacted, max_bytes))
}

fn truncate_utf8(value: &str, max_bytes: usize) -> String {
    if value.len() <= max_bytes {
        return value.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    value[..end].to_owned()
}
