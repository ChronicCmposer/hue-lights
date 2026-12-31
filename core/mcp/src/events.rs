use hue_scheduler::{format_utc_ms, parse_utc_timestamp, validate_session_id};
use serde_json::{Map, Value, json};

pub const SCHEDULED_JOB_FINISHED_EVENT: &str = "hue.scheduled_job.finished";
pub const MAX_EVENT_ID_LEN: usize = 160;
pub const MAX_EVENT_LABEL_LEN: usize = 64;
pub const MAX_EVENT_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_METADATA_BYTES: usize = 16 * 1024;
pub const MAX_EVENT_DATA_BYTES: usize = 32 * 1024;
pub const MAX_EVENT_DESCRIPTION_BYTES: usize = 1024;
pub const MAX_EVENT_MAX_AGE_MS: u64 = 86_400_000;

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

pub fn parse_event_stream_request(value: &Value) -> Result<StreamRequest, String> {
    let params = value
        .as_object()
        .ok_or_else(|| "events/stream params must be an object".to_owned())?;
    for key in params.keys() {
        if !matches!(key.as_str(), "name" | "arguments" | "cursor" | "maxAgeMs") {
            return Err("events/stream params contains an unknown field".to_owned());
        }
    }
    let name = params
        .get("name")
        .and_then(Value::as_str)
        .ok_or_else(|| "events/stream name must be a string".to_owned())?;
    if name != SCHEDULED_JOB_FINISHED_EVENT {
        return Err("unknown event type".to_owned());
    }
    let arguments = params
        .get("arguments")
        .and_then(Value::as_object)
        .ok_or_else(|| "events/stream arguments must be an object".to_owned())?;
    if arguments.len() != 1 || !arguments.contains_key("session_id") {
        return Err(
            "arguments for hue.scheduled_job.finished must contain only session_id".to_owned(),
        );
    }
    let session_id = arguments
        .get("session_id")
        .and_then(Value::as_str)
        .ok_or_else(|| "session_id must be a string".to_owned())?;
    validate_session_id(session_id).map_err(|_| "session_id is invalid".to_owned())?;
    let cursor = match params.get("cursor") {
        None | Some(Value::Null) => None,
        Some(Value::String(cursor)) => {
            validate_cursor(cursor).map_err(|error| error.message().to_owned())?;
            Some(cursor.clone())
        }
        Some(_) => return Err("cursor must be a string or null".to_owned()),
    };
    let max_age_ms = match params.get("maxAgeMs") {
        None | Some(Value::Null) => None,
        Some(value) => {
            let number = value
                .as_u64()
                .ok_or_else(|| "maxAgeMs must be a non-negative integer".to_owned())?;
            if number > MAX_EVENT_MAX_AGE_MS {
                return Err("maxAgeMs exceeds the maximum".to_owned());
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
