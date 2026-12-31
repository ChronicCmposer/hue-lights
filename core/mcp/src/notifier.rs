use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hue_harness_core::{
    NotificationFrameLimits, build_notification_frame_with_limits,
};
use hue_scheduler::{
    SchedulerError, SchedulerNotification, SchedulerStore, format_utc_ms, validate_session_id,
};
use serde_json::Value;

use crate::events::{
    EventRecord, MAX_EVENT_DATA_BYTES, MAX_EVENT_DESCRIPTION_BYTES, MAX_EVENT_METADATA_BYTES,
    MAX_EVENT_TEXT_BYTES,
};

const ORIGIN_SESSION_ID_KEY: &str = "origin_session_id";
const MAX_EVENT_FRAME_BYTES: usize = MAX_EVENT_DATA_BYTES - 4_096;
const EVENT_FRAME_LIMITS: NotificationFrameLimits = NotificationFrameLimits::new(
    MAX_EVENT_FRAME_BYTES,
    MAX_EVENT_TEXT_BYTES,
    MAX_EVENT_METADATA_BYTES,
);
const FALLBACK_DESCRIPTION: &str = "Scheduled job finished";

pub const NOTIFIER_POLL_INTERVAL: Duration = Duration::from_millis(500);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishOutcome {
    Accepted,
    NotReady,
}

pub trait EventSink: Send + Sync {
    fn publish(&self, record: EventRecord) -> Result<PublishOutcome, String>;
}

enum NotificationOrigin {
    None,
    Valid(String),
    Malformed,
}

fn notification_origin(notification: &SchedulerNotification) -> NotificationOrigin {
    match notification.metadata().get(ORIGIN_SESSION_ID_KEY) {
        None | Some(Value::Null) => NotificationOrigin::None,
        Some(Value::String(session_id)) => match validate_session_id(session_id) {
            Ok(()) => NotificationOrigin::Valid(session_id.clone()),
            Err(_) => NotificationOrigin::Malformed,
        },
        Some(_) => NotificationOrigin::Malformed,
    }
}

fn sanitize_text(value: &str) -> String {
    value
        .chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect()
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

fn sanitized_frame(frame: &str) -> Result<Value, String> {
    let value: Value = serde_json::from_str(frame)
        .map_err(|_| "notification frame is not valid JSON".to_owned())?;
    let Value::Object(mut object) = value else {
        return Err("notification frame must be an object".to_owned());
    };
    let text = object
        .get("text")
        .and_then(Value::as_str)
        .ok_or_else(|| "notification frame text is missing".to_owned())?;
    let sanitized = sanitize_text(text);
    if sanitized.is_empty() {
        return Err("notification frame text is empty".to_owned());
    }
    object.insert("text".to_owned(), Value::String(sanitized));
    Ok(Value::Object(object))
}

fn now_ms() -> u64 {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

#[derive(Clone)]
pub struct NotificationSource {
    store: SchedulerStore,
    secrets: Arc<Vec<String>>,
}

impl NotificationSource {
    pub fn new(store: SchedulerStore, secrets: Vec<String>) -> Self {
        Self {
            store,
            secrets: Arc::new(secrets),
        }
    }

    pub fn store(&self) -> &SchedulerStore {
        &self.store
    }

    pub fn redact(&self, text: &str) -> String {
        let mut redacted = text.to_owned();
        let mut ordered: Vec<&str> = self
            .secrets
            .iter()
            .map(String::as_str)
            .filter(|secret| !secret.is_empty())
            .collect();
        ordered.sort_by(|left, right| right.len().cmp(&left.len()));
        for secret in ordered {
            redacted = redacted.replace(secret, "[REDACTED]");
        }
        redacted
    }

    pub fn build_record(
        &self,
        notification: &SchedulerNotification,
        session_id: &str,
    ) -> Result<EventRecord, String> {
        let secret_refs: Vec<&str> = self
            .secrets
            .iter()
            .map(String::as_str)
            .filter(|secret| !secret.is_empty())
            .collect();
        let frame = build_notification_frame_with_limits(
            notification,
            &secret_refs,
            EVENT_FRAME_LIMITS,
        )?;
        let frame_value = sanitized_frame(&frame)?;
        let text = frame_value
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| "notification frame text is missing".to_owned())?;
        let truncated = truncate_utf8(text, MAX_EVENT_DESCRIPTION_BYTES);
        let description = if truncated.is_empty() {
            FALLBACK_DESCRIPTION.to_owned()
        } else {
            truncated
        };
        let frame_json = serde_json::to_string(&frame_value)
            .map_err(|error| format!("notification frame could not be encoded: {error}"))?;
        EventRecord::scheduled_job_finished(
            notification.notification_id(),
            format_utc_ms(notification.created_at_ms()),
            notification.notification_id(),
            session_id,
            description,
            &frame_json,
        )
        .map_err(|error| error.message().to_owned())
    }

    pub fn replay_plan(
        &self,
        session_id: &str,
        requested_cursor: Option<&str>,
    ) -> Result<ReplayPlan, SchedulerError> {
        let data = self.store.load()?;
        let mut notifications: Vec<&SchedulerNotification> =
            data.notifications().iter().collect();
        notifications.sort_by(|left, right| {
            left.created_at_ms()
                .cmp(&right.created_at_ms())
                .then_with(|| left.notification_id().cmp(right.notification_id()))
        });
        let (truncated, start_index) = match requested_cursor {
            Some(cursor) => match notifications
                .iter()
                .position(|notification| notification.notification_id() == cursor)
            {
                Some(index) => (false, index + 1),
                None => (true, 0),
            },
            None => (false, 0),
        };
        let mut records = Vec::new();
        let mut pending_ids = Vec::new();
        let mut cursor = None;
        for notification in notifications.iter().skip(start_index) {
            let NotificationOrigin::Valid(origin) = notification_origin(notification) else {
                continue;
            };
            if origin != session_id {
                continue;
            }
            let Ok(record) = self.build_record(notification, &origin) else {
                continue;
            };
            cursor = Some(record.cursor().to_owned());
            if !notification.is_delivered() {
                pending_ids.push(notification.notification_id().to_owned());
            }
            records.push(record);
        }
        if cursor.is_none() {
            if let Some(requested) = requested_cursor {
                if !truncated {
                    cursor = Some(requested.to_owned());
                }
            }
        }
        Ok(ReplayPlan {
            records,
            cursor,
            truncated,
            pending_ids,
        })
    }

    pub fn acknowledge(&self, ids: &[String]) -> Result<(), SchedulerError> {
        if ids.is_empty() {
            return Ok(());
        }
        let now = now_ms();
        self.store.update(|data| {
            for id in ids {
                let created = data
                    .notifications()
                    .iter()
                    .find(|notification| notification.notification_id() == id)
                    .map(|notification| notification.created_at_ms());
                if let Some(created) = created {
                    data.deliver_notification(id, now.max(created))?;
                }
            }
            Ok(())
        })
    }
}

pub struct ReplayPlan {
    records: Vec<EventRecord>,
    cursor: Option<String>,
    truncated: bool,
    pending_ids: Vec<String>,
}

impl ReplayPlan {
    pub fn records(&self) -> &[EventRecord] {
        &self.records
    }

    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn truncated(&self) -> bool {
        self.truncated
    }

    pub fn pending_ids(&self) -> &[String] {
        &self.pending_ids
    }
}

pub struct Notifier {
    stop: Arc<AtomicBool>,
    source: NotificationSource,
    join: Option<JoinHandle<()>>,
}

impl Notifier {
    pub fn start<S>(source: NotificationSource, sink: S) -> Result<Self, String>
    where
        S: EventSink + 'static,
    {
        Self::start_with_poll(source, sink, NOTIFIER_POLL_INTERVAL)
    }

    pub fn start_with_poll<S>(
        source: NotificationSource,
        sink: S,
        poll: Duration,
    ) -> Result<Self, String>
    where
        S: EventSink + 'static,
    {
        let sink: Arc<dyn EventSink> = Arc::new(sink);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let source_thread = source.clone();
        let join = thread::Builder::new()
            .name("hue-mcp-notifier".to_owned())
            .spawn(move || run_notifier(source_thread, sink, stop_thread, poll))
            .map_err(|error| format!("failed to spawn scheduler notifier: {error}"))?;
        Ok(Self {
            stop,
            source,
            join: Some(join),
        })
    }

    pub fn shutdown(&mut self) -> Result<(), String> {
        self.stop.store(true, Ordering::SeqCst);
        self.source.store().notify_wake();
        let Some(join) = self.join.take() else {
            return Ok(());
        };
        join.join()
            .map_err(|_| "scheduler notifier thread panicked".to_owned())
    }
}

impl Drop for Notifier {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn run_notifier(
    source: NotificationSource,
    sink: Arc<dyn EventSink>,
    stop: Arc<AtomicBool>,
    poll: Duration,
) {
    while !stop.load(Ordering::SeqCst) {
        let seen = source.store().wake_generation();
        if let Err(error) = process_pending(&source, sink.as_ref(), &stop) {
            let message = source.redact(&error.to_string());
            eprintln!("hue-lights-mcp: scheduler notifier failed: {message}");
        }
        if stop.load(Ordering::SeqCst) {
            break;
        }
        source.store().wait_for_wake(seen, Some(poll));
    }
}

fn process_pending(
    source: &NotificationSource,
    sink: &dyn EventSink,
    stop: &AtomicBool,
) -> Result<(), SchedulerError> {
    let data = source.store().load()?;
    let mut pending: Vec<&SchedulerNotification> = data
        .notifications()
        .iter()
        .filter(|notification| !notification.is_delivered())
        .collect();
    if pending.is_empty() {
        return Ok(());
    }
    pending.sort_by(|left, right| {
        left.created_at_ms()
            .cmp(&right.created_at_ms())
            .then_with(|| left.notification_id().cmp(right.notification_id()))
    });
    let mut acknowledged = Vec::new();
    for notification in pending {
        if stop.load(Ordering::SeqCst) {
            break;
        }
        match notification_origin(notification) {
            NotificationOrigin::None | NotificationOrigin::Malformed => {
                acknowledged.push(notification.notification_id().to_owned());
            }
            NotificationOrigin::Valid(session_id) => {
                let record = match source.build_record(notification, &session_id) {
                    Ok(record) => record,
                    Err(error) => {
                        let message = source.redact(&error);
                        eprintln!(
                            "hue-lights-mcp: scheduler notifier event build failed: {message}"
                        );
                        continue;
                    }
                };
                match sink.publish(record) {
                    Ok(PublishOutcome::Accepted) => {
                        acknowledged.push(notification.notification_id().to_owned());
                    }
                    Ok(PublishOutcome::NotReady) => {}
                    Err(error) => {
                        let message = source.redact(&error);
                        eprintln!(
                            "hue-lights-mcp: scheduler notifier publish failed: {message}"
                        );
                    }
                }
            }
        }
    }
    source.acknowledge(&acknowledged)
}
