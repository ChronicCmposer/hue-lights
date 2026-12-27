use std::collections::VecDeque;
use std::fmt;

use reqwest::Response;
use serde::de::{DeserializeOwned, Error as DeError};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::client::{HueClient, map_reqwest_error, redact_secret};
use crate::error::HueError;
use crate::models::{
    ColorState, ColorTemperatureState, DimmingState, OnState, ResourceId, ResourceIdentifier,
    ResourceMetadata,
};

pub const EVENTSTREAM_PATH: &str = "/eventstream/clip/v2";
pub const MAX_SSE_LINE_BYTES: usize = 64 * 1024;
pub const MAX_SSE_DATA_BYTES: usize = 256 * 1024;
const MAX_SSE_PENDING_FRAMES: usize = 64;
const MAX_RESOURCE_TYPE_LEN: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventOperation {
    Add,
    Update,
    Delete,
}

impl EventOperation {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Add => "add",
            Self::Update => "update",
            Self::Delete => "delete",
        }
    }
}

impl fmt::Display for EventOperation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventResource {
    id: ResourceId,
    resource_type: String,
    fields: Map<String, Value>,
}

fn validate_resource_type(resource_type: &str) -> Result<(), String> {
    if resource_type.is_empty() || resource_type.len() > MAX_RESOURCE_TYPE_LEN {
        return Err("event resource type is empty or too long".to_owned());
    }
    if !resource_type
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-')
    {
        return Err("event resource type contains invalid characters".to_owned());
    }
    Ok(())
}

impl<'de> Deserialize<'de> for EventResource {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let mut map = Map::<String, Value>::deserialize(deserializer)?;
        let id_value = map
            .remove("id")
            .ok_or_else(|| D::Error::missing_field("id"))?;
        let id = serde_json::from_value::<ResourceId>(id_value).map_err(D::Error::custom)?;
        let type_value = map
            .remove("type")
            .ok_or_else(|| D::Error::missing_field("type"))?;
        let resource_type =
            serde_json::from_value::<String>(type_value).map_err(D::Error::custom)?;
        validate_resource_type(&resource_type).map_err(D::Error::custom)?;
        Ok(Self {
            id,
            resource_type,
            fields: map,
        })
    }
}

impl Serialize for EventResource {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut map = self.fields.clone();
        map.insert(
            "id".to_owned(),
            Value::String(self.id.as_str().to_owned()),
        );
        map.insert(
            "type".to_owned(),
            Value::String(self.resource_type.clone()),
        );
        map.serialize(serializer)
    }
}

impl EventResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> &str {
        &self.resource_type
    }

    pub fn field(&self, name: &str) -> Option<&Value> {
        self.fields.get(name)
    }

    pub fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }

    pub fn into_fields(self) -> Map<String, Value> {
        self.fields
    }

    pub fn to_json(&self) -> Value {
        let mut map = self.fields.clone();
        map.insert(
            "id".to_owned(),
            Value::String(self.id.as_str().to_owned()),
        );
        map.insert(
            "type".to_owned(),
            Value::String(self.resource_type.clone()),
        );
        Value::Object(map)
    }

    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, HueError> {
        serde_json::from_value(self.to_json())
            .map_err(|_| HueError::protocol("failed to decode event resource"))
    }

    pub fn decode_field<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>, HueError> {
        match self.fields.get(name) {
            Some(value) => serde_json::from_value(value.clone()).map(Some).map_err(|_| {
                HueError::protocol(format!("failed to decode event resource field {name}"))
            }),
            None => Ok(None),
        }
    }

    pub fn owner(&self) -> Result<Option<ResourceIdentifier>, HueError> {
        self.decode_field("owner")
    }

    pub fn metadata(&self) -> Result<Option<ResourceMetadata>, HueError> {
        self.decode_field("metadata")
    }

    pub fn on(&self) -> Result<Option<OnState>, HueError> {
        self.decode_field("on")
    }

    pub fn dimming(&self) -> Result<Option<DimmingState>, HueError> {
        self.decode_field("dimming")
    }

    pub fn color_temperature(&self) -> Result<Option<ColorTemperatureState>, HueError> {
        self.decode_field("color_temperature")
    }

    pub fn color(&self) -> Result<Option<ColorState>, HueError> {
        self.decode_field("color")
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EventMessage {
    id: String,
    creationtime: String,
    #[serde(rename = "type")]
    operation: EventOperation,
    data: Vec<EventResource>,
}

impl EventMessage {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn creationtime(&self) -> &str {
        &self.creationtime
    }

    pub fn operation(&self) -> EventOperation {
        self.operation
    }

    pub fn resources(&self) -> &[EventResource] {
        &self.data
    }

    pub fn into_resources(self) -> Vec<EventResource> {
        self.data
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct EventBatch {
    stream_id: Option<String>,
    event_name: Option<String>,
    messages: Vec<EventMessage>,
}

impl EventBatch {
    pub fn stream_id(&self) -> Option<&str> {
        self.stream_id.as_deref()
    }

    pub fn event_name(&self) -> Option<&str> {
        self.event_name.as_deref()
    }

    pub fn messages(&self) -> &[EventMessage] {
        &self.messages
    }

    pub fn into_messages(self) -> Vec<EventMessage> {
        self.messages
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RawSseFrame {
    id: Option<String>,
    event: Option<String>,
    data: String,
}

struct SseParser {
    line: Vec<u8>,
    data: String,
    has_data: bool,
    event: Option<String>,
    stream_id: Option<String>,
    skip_lf: bool,
    first_line: bool,
    frames: VecDeque<RawSseFrame>,
}

impl SseParser {
    fn new() -> Self {
        Self {
            line: Vec::new(),
            data: String::new(),
            has_data: false,
            event: None,
            stream_id: None,
            skip_lf: false,
            first_line: true,
            frames: VecDeque::new(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) -> Result<(), HueError> {
        for &byte in bytes {
            if self.skip_lf {
                self.skip_lf = false;
                if byte == b'\n' {
                    continue;
                }
            }
            if byte == b'\n' {
                self.process_line()?;
            } else if byte == b'\r' {
                self.process_line()?;
                self.skip_lf = true;
            } else {
                if self.line.len() >= MAX_SSE_LINE_BYTES {
                    return Err(HueError::protocol(format!(
                        "SSE line exceeds {MAX_SSE_LINE_BYTES} bytes"
                    )));
                }
                self.line.push(byte);
            }
        }
        Ok(())
    }

    fn take_frame(&mut self) -> Option<RawSseFrame> {
        self.frames.pop_front()
    }

    fn process_line(&mut self) -> Result<(), HueError> {
        let mut line = std::mem::take(&mut self.line);
        if self.first_line {
            self.first_line = false;
            if line.starts_with(&[0xef, 0xbb, 0xbf]) {
                line.drain(..3);
            }
        }
        if line.is_empty() {
            return self.dispatch();
        }
        let text = std::str::from_utf8(&line)
            .map_err(|_| HueError::protocol("SSE line is not valid UTF-8"))?;
        if text.starts_with(':') {
            return Ok(());
        }
        let (field, value) = match text.split_once(':') {
            Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
            None => (text, ""),
        };
        match field {
            "data" => {
                let additional = value.len() + usize::from(self.has_data);
                if self.data.len() + additional > MAX_SSE_DATA_BYTES {
                    return Err(HueError::protocol(format!(
                        "SSE event data exceeds {MAX_SSE_DATA_BYTES} bytes"
                    )));
                }
                if self.has_data {
                    self.data.push('\n');
                }
                self.data.push_str(value);
                self.has_data = true;
            }
            "event" => {
                self.event = Some(value.to_owned());
            }
            "id" => {
                if !value.contains('\0') {
                    self.stream_id = Some(value.to_owned());
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn dispatch(&mut self) -> Result<(), HueError> {
        let event = self.event.take();
        if !self.has_data {
            return Ok(());
        }
        self.has_data = false;
        let data = std::mem::take(&mut self.data);
        if self.frames.len() >= MAX_SSE_PENDING_FRAMES {
            return Err(HueError::protocol("too many pending SSE frames"));
        }
        self.frames.push_back(RawSseFrame {
            id: self.stream_id.clone(),
            event,
            data,
        });
        Ok(())
    }
}

fn parse_payload(data: &str) -> Result<Vec<EventMessage>, String> {
    let value: Value = serde_json::from_str(data)
        .map_err(|error| format!("failed to decode SSE event payload: {error}"))?;
    let messages = match value {
        Value::Array(items) => items
            .into_iter()
            .map(decode_message)
            .collect::<Result<Vec<_>, _>>()?,
        Value::Object(_) => vec![decode_message(value)?],
        _ => return Err("SSE event payload must be a JSON array or object".to_owned()),
    };
    Ok(messages)
}

fn decode_message(value: Value) -> Result<EventMessage, String> {
    let message: EventMessage = serde_json::from_value(value)
        .map_err(|error| format!("failed to decode SSE event message: {error}"))?;
    if message.id.is_empty() {
        return Err("SSE event message id is empty".to_owned());
    }
    if message.creationtime.is_empty() {
        return Err("SSE event message creationtime is empty".to_owned());
    }
    Ok(message)
}

pub struct EventStream {
    response: Response,
    parser: SseParser,
    application_key: String,
    done: bool,
}

impl fmt::Debug for EventStream {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("EventStream")
            .field("done", &self.done)
            .finish_non_exhaustive()
    }
}

impl EventStream {
    pub(crate) fn new(response: Response, application_key: &str) -> Self {
        Self {
            response,
            parser: SseParser::new(),
            application_key: application_key.to_owned(),
            done: false,
        }
    }

    pub async fn next_batch(&mut self) -> Result<Option<EventBatch>, HueError> {
        if self.done {
            return Ok(None);
        }
        loop {
            if let Some(frame) = self.parser.take_frame() {
                let messages = parse_payload(&frame.data)
                    .map_err(|context| self.protocol_error(&context))?;
                return Ok(Some(EventBatch {
                    stream_id: frame.id,
                    event_name: frame.event,
                    messages,
                }));
            }
            match self.response.chunk().await {
                Ok(Some(chunk)) => {
                    if let Err(error) = self.parser.feed(&chunk) {
                        self.done = true;
                        return Err(HueError::protocol(redact_secret(
                            error.context(),
                            &self.application_key,
                        )));
                    }
                }
                Ok(None) => {
                    self.done = true;
                    return Ok(None);
                }
                Err(error) => {
                    self.done = true;
                    return Err(map_reqwest_error(
                        &self.application_key,
                        "GET",
                        EVENTSTREAM_PATH,
                        &error,
                    ));
                }
            }
        }
    }

    fn protocol_error(&self, context: &str) -> HueError {
        HueError::protocol(redact_secret(context, &self.application_key))
    }
}

impl HueClient {
    pub async fn event_stream(&self) -> Result<EventStream, HueError> {
        let response = self.open_event_stream().await?;
        Ok(EventStream::new(response, self.application_key_secret()))
    }
}
