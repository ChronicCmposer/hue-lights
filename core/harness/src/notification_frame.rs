use hue_scheduler::SchedulerNotification;
use serde_json::{Map, Value, json};

pub const NOTIFICATION_FRAME_SOURCE: &str = "hue-scheduler";
pub const NOTIFICATION_FRAME_KIND: &str = "scheduled_job_terminal";
pub const HARNESS_MAX_FRAME_BYTES: usize = 65_536;
pub const HARNESS_MAX_TEXT_BYTES: usize = 32_768;
pub const HARNESS_MAX_METADATA_BYTES: usize = 16_384;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NotificationFrameLimits {
    max_frame_bytes: usize,
    max_text_bytes: usize,
    max_metadata_bytes: usize,
}

impl NotificationFrameLimits {
    pub const fn new(
        max_frame_bytes: usize,
        max_text_bytes: usize,
        max_metadata_bytes: usize,
    ) -> Self {
        Self {
            max_frame_bytes,
            max_text_bytes,
            max_metadata_bytes,
        }
    }

    pub const fn max_frame_bytes(self) -> usize {
        self.max_frame_bytes
    }

    pub const fn max_text_bytes(self) -> usize {
        self.max_text_bytes
    }

    pub const fn max_metadata_bytes(self) -> usize {
        self.max_metadata_bytes
    }
}

pub const DEFAULT_NOTIFICATION_FRAME_LIMITS: NotificationFrameLimits =
    NotificationFrameLimits::new(
        HARNESS_MAX_FRAME_BYTES,
        HARNESS_MAX_TEXT_BYTES,
        HARNESS_MAX_METADATA_BYTES,
    );

pub fn build_notification_frame(
    notification: &SchedulerNotification,
    secrets: &[&str],
) -> Result<String, String> {
    build_notification_frame_with_limits(notification, secrets, DEFAULT_NOTIFICATION_FRAME_LIMITS)
}

pub fn build_notification_frame_with_limits(
    notification: &SchedulerNotification,
    secrets: &[&str],
    limits: NotificationFrameLimits,
) -> Result<String, String> {
    let ordered: Vec<&str> = ordered_secrets(secrets);
    let mut metadata = match redact_value(&ordered, Value::Object(notification.metadata().clone())) {
        Value::Object(map) => map,
        _ => Map::new(),
    };
    fit_metadata(&ordered, &mut metadata, limits.max_metadata_bytes())?;
    let mut text = truncate_utf8(
        &redact_text(&ordered, notification.text()),
        limits.max_text_bytes(),
    );
    loop {
        let frame_value = json!({
            "id": notification.notification_id(),
            "source": NOTIFICATION_FRAME_SOURCE,
            "kind": NOTIFICATION_FRAME_KIND,
            "text": text,
            "metadata": Value::Object(metadata.clone()),
        });
        let frame = serde_json::to_string(&frame_value)
            .map_err(|error| format!("synthetic notification frame could not be encoded: {error}"))?;
        if frame.len() <= limits.max_frame_bytes() {
            return Ok(frame);
        }
        if text.len() <= 1 {
            return Err("synthetic notification frame exceeds size limit".to_owned());
        }
        text = truncate_utf8(&text, (text.len() / 2).max(1));
    }
}

fn ordered_secrets<'a>(secrets: &'a [&'a str]) -> Vec<&'a str> {
    let mut ordered: Vec<&'a str> = secrets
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

fn fit_metadata(
    ordered: &[&str],
    metadata: &mut Map<String, Value>,
    max_metadata_bytes: usize,
) -> Result<(), String> {
    if metadata_fits(metadata, max_metadata_bytes) {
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
        while !metadata_fits(metadata, max_metadata_bytes) {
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
        if metadata_fits(metadata, max_metadata_bytes) {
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
    if metadata_fits(metadata, max_metadata_bytes) {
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
    if metadata_fits(metadata, max_metadata_bytes) {
        return Ok(());
    }
    Err("synthetic notification metadata exceeds size limit".to_owned())
}

fn metadata_fits(metadata: &Map<String, Value>, max_metadata_bytes: usize) -> bool {
    serde_json::to_string(metadata)
        .map(|text| text.len() <= max_metadata_bytes)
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

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn notification(text: &str, metadata: Value) -> SchedulerNotification {
        serde_json::from_value(json!({
            "notification_id": "notification-job-1",
            "job_id": "job-1",
            "status": "fired",
            "created_at_ms": 1000,
            "text": text,
            "metadata": metadata,
        }))
        .expect("notification")
    }

    fn parse_frame(frame: &str) -> Value {
        serde_json::from_str(frame).expect("frame JSON")
    }

    #[test]
    fn frame_preserves_redacted_text_and_completed_at_for_banner() {
        let item = notification(
            "Completed with token secret-token and key app-key",
            json!({
                "completed_at": "2026-12-29T06:58:54.000Z",
                "detail": "secret-token",
                "nested": {"key": "app-key"},
            }),
        );
        let frame = build_notification_frame(&item, &["secret-token", "app-key"]).expect("frame");
        let value = parse_frame(&frame);
        let text = value["text"].as_str().expect("text");
        assert!(text.contains("[REDACTED]"), "{text}");
        assert!(!text.contains("secret-token"), "{text}");
        assert!(!text.contains("app-key"), "{text}");
        assert_eq!(value["source"], json!(NOTIFICATION_FRAME_SOURCE));
        assert_eq!(value["kind"], json!(NOTIFICATION_FRAME_KIND));
        assert_eq!(value["id"], json!("notification-job-1"));
        assert_eq!(
            value["metadata"]["completed_at"],
            json!("2026-12-29T06:58:54.000Z")
        );
        assert_eq!(value["metadata"]["detail"], json!("[REDACTED]"));
        assert_eq!(value["metadata"]["nested"]["key"], json!("[REDACTED]"));
        assert!(!frame.contains("secret-token"), "{frame}");
        assert!(!frame.contains("app-key"), "{frame}");
    }

    #[test]
    fn oversized_metadata_compacts_but_keeps_completed_at_and_valid_json() {
        let padding = "s".repeat(2000);
        let item = notification(
            "Completed",
            json!({
                "completed_at": "2026-12-29T06:58:54.000Z",
                "summary": "scheduled job terminal",
                "padding": padding,
            }),
        );
        let frame = build_notification_frame(&item, &["s"]).expect("frame");
        assert!(frame.len() <= HARNESS_MAX_FRAME_BYTES, "{}", frame.len());
        let value = parse_frame(&frame);
        assert_eq!(
            value["metadata"]["completed_at"],
            json!("2026-12-29T06:58:54.000Z")
        );
        assert_eq!(value["metadata"]["truncated"], json!(true));
        assert_eq!(value["text"], json!("Completed"));
    }

    #[test]
    fn oversized_or_special_text_stays_within_frame_limit_and_parses() {
        let text = format!("{}\n\"quoted\" \u{00e9} tail", "x".repeat(80_000));
        let item = notification(
            &text,
            json!({"completed_at": "2026-12-29T06:58:54.000Z"}),
        );
        let frame = build_notification_frame(&item, &[]).expect("frame");
        assert!(frame.len() <= HARNESS_MAX_FRAME_BYTES, "{}", frame.len());
        let value = parse_frame(&frame);
        assert!(
            value["text"]
                .as_str()
                .is_some_and(|text| !text.is_empty())
        );
        assert_eq!(
            value["metadata"]["completed_at"],
            json!("2026-12-29T06:58:54.000Z")
        );
    }
}
