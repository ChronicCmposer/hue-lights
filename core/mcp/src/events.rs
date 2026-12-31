use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hue_scheduler::{format_utc_ms, parse_utc_timestamp, validate_session_id};
use rmcp::model::{CustomResult, ErrorCode, ErrorData};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const EVENTS_EXTENSION: &str = "io.modelcontextprotocol/events";
pub const EVENTS_LIST_METHOD: &str = "events/list";
pub const EVENTS_STREAM_METHOD: &str = "events/stream";
pub const EVENTS_EVENT_METHOD: &str = "notifications/events/event";
pub const EVENTS_ACTIVE_METHOD: &str = "notifications/events/active";
pub const EVENTS_HEARTBEAT_METHOD: &str = "notifications/events/heartbeat";
pub const EVENTS_TERMINATED_METHOD: &str = "notifications/events/terminated";
pub const SUBSCRIPTION_ID_META_KEY: &str = "io.modelcontextprotocol/subscriptionId";
pub const SCHEDULED_JOB_FINISHED_EVENT: &str = "hue.scheduled_job.finished";
pub const HEARTBEAT_INTERVAL_MS: u64 = 30_000;
pub const MAX_EVENT_ID_LEN: usize = 160;
pub const MAX_EVENT_LABEL_LEN: usize = 64;
pub const MAX_EVENT_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_METADATA_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_DATA_BYTES: usize = 32 * 1024;
pub const MAX_EVENT_DESCRIPTION_BYTES: usize = 1024;
pub const MAX_EVENTS_PER_SUBSCRIBER: usize = 256;
pub const MAX_STREAM_SUBSCRIBERS: usize = 64;
pub const MAX_EVENT_MAX_AGE_MS: u64 = 86_400_000;
pub const EVENT_NOT_FOUND_CODE: i32 = -32023;
pub const EVENT_CANCELLED_CODE: i32 = -32800;
pub const EVENT_TERMINATED_CODE: i32 = -32603;

struct EventStreamState {
    session_id: String,
    request_key: String,
    sender: Option<mpsc::Sender<EventRecord>>,
    truncated: bool,
    terminated: bool,
    cancelled: bool,
    cancel: CancellationToken,
}

#[derive(Clone)]
pub struct EventsHub {
    inner: Arc<EventsHubInner>,
}

struct EventsHubInner {
    next_subscription: AtomicU64,
    subscribers: Mutex<HashMap<u64, EventStreamState>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubscriptionTermination {
    Live,
    Cancelled,
    Terminated,
}

pub struct EventSubscription {
    id: u64,
    hub: EventsHub,
    session_id: String,
    requested_cursor: Option<String>,
    requested_max_age_ms: Option<u64>,
    receiver: Option<mpsc::Receiver<EventRecord>>,
    cancel: CancellationToken,
}

impl EventsHub {
    pub fn new() -> Self {
        Self {
            inner: Arc::new(EventsHubInner {
                next_subscription: AtomicU64::new(1),
                subscribers: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn evaluate_events_list(&self, params: Option<&Value>) -> Result<CustomResult, ErrorData> {
        parse_events_list_params(params)?;
        Ok(CustomResult(json!({
            "resultType": "complete",
            "events": [event_type_definition()],
        })))
    }

    pub fn subscribe(
        &self,
        request: StreamRequest,
        request_key: String,
    ) -> Result<EventSubscription, SubscribeError> {
        let mut subscribers = self.lock_subscribers();
        if subscribers.len() >= MAX_STREAM_SUBSCRIBERS {
            return Err(SubscribeError::TooManySubscribers);
        }
        let id = self.inner.next_subscription.fetch_add(1, Ordering::SeqCst);
        let (sender, receiver) = mpsc::channel(MAX_EVENTS_PER_SUBSCRIBER);
        let cancel = CancellationToken::new();
        let state = EventStreamState {
            session_id: request.session_id.clone(),
            request_key,
            sender: Some(sender),
            truncated: false,
            terminated: false,
            cancelled: false,
            cancel: cancel.clone(),
        };
        subscribers.insert(id, state);
        drop(subscribers);
        Ok(EventSubscription {
            id,
            hub: self.clone(),
            session_id: request.session_id,
            requested_cursor: request.cursor,
            requested_max_age_ms: request.max_age_ms,
            receiver: Some(receiver),
            cancel,
        })
    }

    pub fn publish(&self, record: EventRecord) -> usize {
        let mut subscribers = self.lock_subscribers();
        let mut delivered = 0;
        for state in subscribers.values_mut() {
            if state.session_id != record.session_id
                || state.terminated
                || state.cancelled
            {
                continue;
            }
            let sent = state
                .sender
                .as_ref()
                .map(|sender| sender.try_send(record.clone()).is_ok())
                .unwrap_or(false);
            if sent {
                delivered += 1;
            } else {
                overflow_stream(state);
            }
        }
        delivered
    }

    pub fn replay(&self, id: u64, truncated: bool, records: &[EventRecord]) {
        let mut subscribers = self.lock_subscribers();
        let Some(state) = subscribers.get_mut(&id) else {
            return;
        };
        if state.terminated || state.cancelled {
            return;
        }
        state.truncated = state.truncated || truncated;
        for record in records {
            if record.session_id != state.session_id {
                continue;
            }
            let sent = state
                .sender
                .as_ref()
                .map(|sender| sender.try_send(record.clone()).is_ok())
                .unwrap_or(false);
            if !sent {
                overflow_stream(state);
                return;
            }
        }
    }

    pub fn active_for_session(&self, session_id: &str) -> bool {
        self.lock_subscribers().values().any(|state| {
            state.session_id == session_id && !state.terminated && !state.cancelled
        })
    }

    pub fn cancel_request(&self, request_key: &str) {
        let mut subscribers = self.lock_subscribers();
        for state in subscribers.values_mut() {
            if state.request_key != request_key || state.terminated || state.cancelled {
                continue;
            }
            state.cancelled = true;
            state.sender = None;
            state.cancel.cancel();
        }
    }

    pub fn shutdown(&self) {
        let mut subscribers = self.lock_subscribers();
        for state in subscribers.values_mut() {
            if state.terminated || state.cancelled {
                continue;
            }
            state.terminated = true;
            state.sender = None;
            state.cancel.cancel();
        }
    }

    pub fn subscriber_count(&self) -> usize {
        self.lock_subscribers().len()
    }

    pub fn active_subscribers(&self) -> Vec<u64> {
        let subscribers = self.lock_subscribers();
        let mut ids = subscribers.keys().copied().collect::<Vec<_>>();
        ids.sort_unstable();
        ids
    }

    fn lock_subscribers(&self) -> std::sync::MutexGuard<'_, HashMap<u64, EventStreamState>> {
        self.inner
            .subscribers
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

fn overflow_stream(state: &mut EventStreamState) {
    state.truncated = true;
    state.terminated = true;
    state.sender = None;
    state.cancel.cancel();
}

impl Default for EventsHub {
    fn default() -> Self {
        Self::new()
    }
}

impl EventSubscription {
    pub fn id(&self) -> u64 {
        self.id
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn requested_cursor(&self) -> Option<&str> {
        self.requested_cursor.as_deref()
    }

    pub fn requested_max_age_ms(&self) -> Option<u64> {
        self.requested_max_age_ms
    }

    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn take_receiver(&mut self) -> Option<mpsc::Receiver<EventRecord>> {
        self.receiver.take()
    }

    pub fn termination(&self) -> SubscriptionTermination {
        let subscribers = self.hub.lock_subscribers();
        match subscribers.get(&self.id) {
            Some(state) if state.cancelled => SubscriptionTermination::Cancelled,
            Some(state) if state.terminated => SubscriptionTermination::Terminated,
            _ => SubscriptionTermination::Live,
        }
    }
}

impl Drop for EventSubscription {
    fn drop(&mut self) {
        let mut subscribers = self.hub.lock_subscribers();
        subscribers.remove(&self.id);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeError {
    TooManySubscribers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRequest {
    session_id: String,
    cursor: Option<String>,
    max_age_ms: Option<u64>,
}

impl StreamRequest {
    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn cursor(&self) -> Option<&str> {
        self.cursor.as_deref()
    }

    pub fn max_age_ms(&self) -> Option<u64> {
        self.max_age_ms
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecord {
    event_id: String,
    timestamp: String,
    cursor: String,
    session_id: String,
    description: String,
    data: Map<String, Value>,
}

impl EventRecord {
    pub fn scheduled_job_finished(
        event_id: impl Into<String>,
        timestamp: impl Into<String>,
        cursor: impl Into<String>,
        session_id: impl Into<String>,
        description: impl Into<String>,
        frame_json: &str,
    ) -> Result<Self, EventRecordError> {
        let event_id = event_id.into();
        let timestamp = timestamp.into();
        let cursor = cursor.into();
        let session_id = session_id.into();
        let description = description.into();
        validate_event_id(&event_id)?;
        validate_cursor(&cursor)?;
        validate_timestamp(&timestamp)?;
        validate_session_id(&session_id)
            .map_err(|_| EventRecordError::new("session_id is invalid"))?;
        validate_description(&description)?;
        let frame_value: Value = serde_json::from_str(frame_json)
            .map_err(|_| EventRecordError::new("frame is not valid JSON"))?;
        let frame = frame_value
            .as_object()
            .ok_or_else(|| EventRecordError::new("frame must be a JSON object"))?;
        let expected = ["id", "kind", "metadata", "source", "text"];
        if frame.len() != expected.len() {
            return Err(EventRecordError::new(
                "frame must contain exactly id, source, kind, text, and metadata",
            ));
        }
        for key in expected {
            if !frame.contains_key(key) {
                return Err(EventRecordError::new(format!("frame is missing {key}")));
            }
        }
        let frame_id = frame
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| EventRecordError::new("frame id must be a string"))?;
        validate_event_id(frame_id).map_err(|_| EventRecordError::new("frame id is invalid"))?;
        let source = frame
            .get("source")
            .and_then(Value::as_str)
            .ok_or_else(|| EventRecordError::new("frame source must be a string"))?;
        validate_label(source).map_err(|_| EventRecordError::new("frame source is invalid"))?;
        let kind = frame
            .get("kind")
            .and_then(Value::as_str)
            .ok_or_else(|| EventRecordError::new("frame kind must be a string"))?;
        validate_label(kind).map_err(|_| EventRecordError::new("frame kind is invalid"))?;
        let text = frame
            .get("text")
            .and_then(Value::as_str)
            .ok_or_else(|| EventRecordError::new("frame text must be a string"))?;
        if text.is_empty()
            || text.len() > MAX_EVENT_TEXT_BYTES
            || text.chars().any(char::is_control)
        {
            return Err(EventRecordError::new("frame text is invalid"));
        }
        let metadata = frame
            .get("metadata")
            .and_then(Value::as_object)
            .ok_or_else(|| EventRecordError::new("frame metadata must be an object"))?;
        let metadata_bytes = serde_json::to_vec(metadata)
            .map_err(|_| EventRecordError::new("frame metadata cannot be encoded"))?;
        if metadata_bytes.len() > MAX_EVENT_METADATA_BYTES {
            return Err(EventRecordError::new("frame metadata is too large"));
        }
        let mut data = Map::new();
        data.insert("description".to_owned(), json!(description));
        for key in expected {
            if let Some(value) = frame.get(key) {
                data.insert(key.to_owned(), value.clone());
            }
        }
        data.insert("session_id".to_owned(), json!(session_id));
        let data_bytes = serde_json::to_vec(&data)
            .map_err(|_| EventRecordError::new("event data cannot be encoded"))?;
        if data_bytes.len() > MAX_EVENT_DATA_BYTES {
            return Err(EventRecordError::new("event data is too large"));
        }
        Ok(Self {
            event_id,
            timestamp,
            cursor,
            session_id,
            description,
            data,
        })
    }

    pub fn event_id(&self) -> &str {
        &self.event_id
    }

    pub fn timestamp(&self) -> &str {
        &self.timestamp
    }

    pub fn cursor(&self) -> &str {
        &self.cursor
    }

    pub fn session_id(&self) -> &str {
        &self.session_id
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn data(&self) -> Value {
        Value::Object(self.data.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRecordError {
    message: String,
}

impl EventRecordError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }

    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for EventRecordError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

pub fn cancellation_request_id(body: &[u8]) -> Option<String> {
    let value: Value = serde_json::from_slice(body).ok()?;
    let object = value.as_object()?;
    if object.get("jsonrpc").and_then(Value::as_str)? != "2.0" {
        return None;
    }
    if object.get("method").and_then(Value::as_str)? != "notifications/cancelled" {
        return None;
    }
    if object.contains_key("id") {
        return None;
    }
    let params = object.get("params")?.as_object()?;
    let request_id = params.get("requestId")?;
    if !matches!(request_id, Value::Number(_) | Value::String(_)) {
        return None;
    }
    Some(request_key_from_request_id(request_id))
}

pub fn parse_events_list_params(params: Option<&Value>) -> Result<(), ErrorData> {
    let Some(params) = params else {
        return Ok(());
    };
    let Some(params) = params.as_object() else {
        return Err(invalid_params("events/list params must be an object"));
    };
    for key in params.keys() {
        if key != "cursor" {
            return Err(invalid_params(
                "events/list params contains an unknown field",
            ));
        }
    }
    if let Some(cursor) = params.get("cursor") {
        if !cursor.is_string() {
            return Err(invalid_params("events/list cursor must be a string"));
        }
        return Err(invalid_params("events/list cursor is unknown"));
    }
    Ok(())
}

pub fn parse_events_stream_params(params: Option<&Value>) -> Result<StreamRequest, ErrorData> {
    let params = params
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_params("events/stream params must be an object"))?;
    for key in params.keys() {
        if !matches!(key.as_str(), "name" | "arguments" | "cursor" | "maxAgeMs") {
            return Err(invalid_params(
                "events/stream params contains an unknown field",
            ));
        }
    }
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("events/stream name must be a string"))?;
    if name != SCHEDULED_JOB_FINISHED_EVENT {
        return Err(ErrorData::new(
            ErrorCode(EVENT_NOT_FOUND_CODE),
            "unknown event type",
            None,
        ));
    }
    let arguments = params
        .get("arguments")
        .and_then(Value::as_object)
        .ok_or_else(|| invalid_params("events/stream arguments must be an object"))?;
    if arguments.len() != 1 || !arguments.contains_key("session_id") {
        return Err(invalid_params(
            "arguments for hue.scheduled_job.finished must contain only session_id",
        ));
    }
    let session_id = arguments
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("session_id must be a string"))?;
    validate_session_id(session_id).map_err(|_| invalid_params("session_id is invalid"))?;
    let cursor = match params.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(cursor)) => {
            validate_cursor(cursor).map_err(|error| invalid_params(error.message().to_owned()))?;
            Some(cursor.clone())
        }
        Some(_) => return Err(invalid_params("cursor must be a string or null")),
    };
    let max_age_ms = match params.get("maxAgeMs") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| invalid_params("maxAgeMs must be a non-negative integer"))?;
            if number > MAX_EVENT_MAX_AGE_MS {
                return Err(invalid_params("maxAgeMs exceeds the maximum"));
            }
            Some(number)
        }
    };
    Ok(StreamRequest {
        session_id: session_id.to_owned(),
        cursor,
        max_age_ms,
    })
}

fn invalid_params(message: impl Into<String>) -> ErrorData {
    ErrorData::new(ErrorCode::INVALID_PARAMS, message.into(), None)
}

fn validate_event_id(value: &str) -> Result<(), EventRecordError> {
    if value.is_empty()
        || value.len() > MAX_EVENT_ID_LEN
        || value.chars().any(char::is_control)
    {
        return Err(EventRecordError::new("event id is invalid"));
    }
    Ok(())
}

fn validate_cursor(value: &str) -> Result<(), EventRecordError> {
    if value.is_empty()
        || value.len() > MAX_EVENT_ID_LEN
        || !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        return Err(EventRecordError::new("cursor is invalid"));
    }
    Ok(())
}

fn validate_label(value: &str) -> Result<(), EventRecordError> {
    if value.is_empty()
        || value.len() > MAX_EVENT_LABEL_LEN
        || value.chars().any(char::is_control)
    {
        return Err(EventRecordError::new("label is invalid"));
    }
    Ok(())
}

fn validate_description(value: &str) -> Result<(), EventRecordError> {
    if value.is_empty()
        || value.len() > MAX_EVENT_DESCRIPTION_BYTES
        || value.chars().any(char::is_control)
    {
        return Err(EventRecordError::new("description is invalid"));
    }
    Ok(())
}

fn validate_timestamp(value: &str) -> Result<(), EventRecordError> {
    let millis = parse_utc_timestamp(value)
        .map_err(|_| EventRecordError::new("timestamp is invalid"))?;
    if format_utc_ms(millis) != value {
        return Err(EventRecordError::new(
            "timestamp must use UTC milliseconds with a trailing Z",
        ));
    }
    Ok(())
}

pub fn event_type_definition() -> Value {
    json!({
        "name": SCHEDULED_JOB_FINISHED_EVENT,
        "description": "A scheduled Hue job finished in a terminal state.",
        "delivery": ["push"],
        "inputSchema": {
            "type": "object",
            "properties": {
                "session_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                },
            },
            "required": ["session_id"],
            "additionalProperties": false,
        },
        "payloadSchema": {
            "type": "object",
            "properties": {
                "session_id": {
                    "type": "string",
                    "minLength": 1,
                    "maxLength": 128,
                },
                "description": {"type": "string", "minLength": 1, "maxLength": 1024},
                "id": {"type": "string", "minLength": 1},
                "source": {"type": "string", "minLength": 1},
                "kind": {"type": "string", "minLength": 1},
                "text": {"type": "string", "minLength": 1},
                "metadata": {"type": "object", "additionalProperties": true},
            },
            "required": [
                "session_id",
                "description",
                "id",
                "source",
                "kind",
                "text",
                "metadata",
            ],
            "additionalProperties": false,
        },
    })
}

pub fn events_extension_value() -> Value {
    json!({
        "events": {
            "types": [SCHEDULED_JOB_FINISHED_EVENT],
        },
    })
}

pub fn active_params(
    cursor: Option<&str>,
    truncated: bool,
    heartbeat_ms: u64,
    subscription_id: &Value,
) -> Value {
    json!({
        "cursor": cursor,
        "truncated": truncated,
        "heartbeatMs": heartbeat_ms,
        "_meta": {
            SUBSCRIPTION_ID_META_KEY: subscription_id,
        },
    })
}

pub fn event_params(record: &EventRecord, subscription_id: &Value) -> Value {
    json!({
        "eventId": record.event_id,
        "name": SCHEDULED_JOB_FINISHED_EVENT,
        "timestamp": record.timestamp,
        "data": Value::Object(record.data.clone()),
        "cursor": record.cursor,
        "_meta": {
            SUBSCRIPTION_ID_META_KEY: subscription_id,
        },
    })
}

pub fn heartbeat_params(cursor: Option<&str>, subscription_id: &Value) -> Value {
    json!({
        "cursor": cursor,
        "_meta": {
            SUBSCRIPTION_ID_META_KEY: subscription_id,
        },
    })
}

pub fn terminated_params(subscription_id: &Value) -> Value {
    json!({
        "error": {
            "code": EVENT_TERMINATED_CODE,
            "message": "event stream terminated",
        },
        "_meta": {
            SUBSCRIPTION_ID_META_KEY: subscription_id,
        },
    })
}

pub fn subscription_id_from_request_id(request_id: &Value) -> Value {
    request_id.clone()
}

pub fn request_key_from_request_id(request_id: &Value) -> String {
    match request_id {
        Value::String(value) => format!("s:{value}"),
        Value::Number(value) => format!("n:{value}"),
        other => format!("j:{other}"),
    }
}

pub fn heartbeat_interval(interval: Duration) -> Duration {
    if interval.as_millis() == 0 {
        Duration::from_millis(1)
    } else {
        interval
    }
}
