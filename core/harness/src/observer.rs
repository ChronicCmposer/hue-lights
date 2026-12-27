use std::sync::Arc;

use libhue::{BridgeTrustConfig, HueError};
use serde_json::{Map, Value};

pub const OBSERVER_EVENT_TEXT: i32 = 0;
pub const OBSERVER_EVENT_REASONING: i32 = 1;
pub const OBSERVER_EVENT_TOOL_CALL_STARTED: i32 = 2;
pub const OBSERVER_EVENT_TOOL_CALL_FINISHED: i32 = 3;
pub const OBSERVER_EVENT_TURN_FINISHED: i32 = 4;
pub const OBSERVER_EVENT_CONTEXT_PRUNED: i32 = 5;
pub const MAX_TOOL_LOG_CHARS: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ToolLogEvent {
    Started {
        index: usize,
        id: String,
        name: String,
        arguments: String,
    },
    Finished {
        index: usize,
        id: String,
        name: String,
        arguments: String,
        content: String,
        is_error: bool,
    },
}

pub trait TextStreamSink: Send + Sync {
    fn text_delta(&self, delta: &str);

    fn reasoning_delta(&self, delta: &str);
}

pub trait ToolLogSink: Send + Sync {
    fn tool_event(&self, event: &ToolLogEvent);
}

pub struct HostObserver {
    trust: BridgeTrustConfig,
    extra_secret: Option<String>,
    text_sink: Arc<dyn TextStreamSink>,
    tool_log: Arc<dyn ToolLogSink>,
}

struct ParsedCall<'a> {
    index: usize,
    id: &'a str,
    name: &'a str,
    arguments: &'a str,
}

impl HostObserver {
    pub fn new(
        trust: BridgeTrustConfig,
        extra_secret: Option<String>,
        text_sink: Arc<dyn TextStreamSink>,
        tool_log: Arc<dyn ToolLogSink>,
    ) -> Self {
        Self {
            trust,
            extra_secret,
            text_sink,
            tool_log,
        }
    }

    fn redact(&self, text: &str) -> String {
        let redacted = self.trust.redact(text);
        match &self.extra_secret {
            Some(secret) if !secret.is_empty() => redacted.replace(secret, "[REDACTED]"),
            _ => redacted,
        }
    }

    fn sanitize(&self, text: &str) -> String {
        self.redact(text).chars().take(MAX_TOOL_LOG_CHARS).collect()
    }

    pub fn handle_event(&self, event_type: i32, payload_json: &str) -> Result<(), HueError> {
        let payload: Value = serde_json::from_str(payload_json)
            .map_err(|_| HueError::protocol("malformed observer event payload"))?;
        let object = payload.as_object().ok_or_else(|| {
            HueError::protocol("observer event payload must be a JSON object")
        })?;
        match event_type {
            OBSERVER_EVENT_TEXT => {
                let delta = required_str(object, "delta")?;
                self.text_sink.text_delta(&self.redact(delta));
                Ok(())
            }
            OBSERVER_EVENT_REASONING => {
                let delta = required_str(object, "delta")?;
                self.text_sink.reasoning_delta(&self.redact(delta));
                Ok(())
            }
            OBSERVER_EVENT_TOOL_CALL_STARTED => {
                let call = parse_call(object)?;
                self.tool_log.tool_event(&ToolLogEvent::Started {
                    index: call.index,
                    id: self.sanitize(call.id),
                    name: self.sanitize(call.name),
                    arguments: self.sanitize(call.arguments),
                });
                Ok(())
            }
            OBSERVER_EVENT_TOOL_CALL_FINISHED => {
                let call = parse_call(object)?;
                let content = required_str(object, "content")?;
                let is_error = required_bool(object, "is_error")?;
                self.tool_log.tool_event(&ToolLogEvent::Finished {
                    index: call.index,
                    id: self.sanitize(call.id),
                    name: self.sanitize(call.name),
                    arguments: self.sanitize(call.arguments),
                    content: self.sanitize(content),
                    is_error,
                });
                Ok(())
            }
            OBSERVER_EVENT_TURN_FINISHED | OBSERVER_EVENT_CONTEXT_PRUNED => Ok(()),
            _ => Err(HueError::protocol(format!(
                "unknown observer event type {event_type}"
            ))),
        }
    }
}

fn parse_call(object: &Map<String, Value>) -> Result<ParsedCall<'_>, HueError> {
    Ok(ParsedCall {
        index: required_usize(object, "index")?,
        id: required_str(object, "id")?,
        name: required_str(object, "name")?,
        arguments: required_str(object, "arguments")?,
    })
}

fn required_str<'a>(object: &'a Map<String, Value>, name: &str) -> Result<&'a str, HueError> {
    object.get(name).and_then(Value::as_str).ok_or_else(|| {
        HueError::protocol(format!("observer event is missing string field {name}"))
    })
}

fn required_usize(object: &Map<String, Value>, name: &str) -> Result<usize, HueError> {
    let value = object.get(name).and_then(Value::as_u64).ok_or_else(|| {
        HueError::protocol(format!("observer event is missing integer field {name}"))
    })?;
    usize::try_from(value)
        .map_err(|_| HueError::protocol(format!("observer event field {name} is out of range")))
}

fn required_bool(object: &Map<String, Value>, name: &str) -> Result<bool, HueError> {
    object.get(name).and_then(Value::as_bool).ok_or_else(|| {
        HueError::protocol(format!("observer event is missing boolean field {name}"))
    })
}
