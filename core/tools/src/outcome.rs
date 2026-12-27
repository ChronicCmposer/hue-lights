use libhue::HueError;
use serde::Serialize;
use serde_json::{Value, json};

const INTERNAL_ENVELOPE: &str =
    r#"{"ok":false,"error":{"category":"internal","message":"failed to encode tool result"}}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    content: String,
    is_error: bool,
}

impl ToolOutcome {
    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn is_error(&self) -> bool {
        self.is_error
    }
}

pub(crate) struct ToolFailure {
    category: &'static str,
    message: String,
}

impl ToolFailure {
    pub(crate) fn validation(message: impl Into<String>) -> Self {
        Self {
            category: "validation",
            message: message.into(),
        }
    }

    pub(crate) fn unknown_tool(name: &str) -> Self {
        Self {
            category: "unknown_tool",
            message: format!("unknown tool: {name}"),
        }
    }

    pub(crate) fn hue(error: HueError) -> Self {
        Self {
            category: error.category().as_str(),
            message: error.context().to_owned(),
        }
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self {
            category: "internal",
            message: message.into(),
        }
    }
}

pub(crate) fn serialize_payload<T: Serialize>(payload: &T) -> Result<Value, ToolFailure> {
    serde_json::to_value(payload)
        .map_err(|_| ToolFailure::internal("failed to encode tool result"))
}

pub(crate) fn success_outcome(result: Value) -> ToolOutcome {
    let envelope = json!({
        "ok": true,
        "result": result,
    });
    ToolOutcome {
        content: encode_envelope(&envelope),
        is_error: false,
    }
}

pub(crate) fn failure_outcome(failure: ToolFailure) -> ToolOutcome {
    let envelope = json!({
        "ok": false,
        "error": {
            "category": failure.category,
            "message": failure.message,
        },
    });
    ToolOutcome {
        content: encode_envelope(&envelope),
        is_error: true,
    }
}

fn encode_envelope(envelope: &Value) -> String {
    match serde_json::to_string(envelope) {
        Ok(text) => text,
        Err(_) => INTERNAL_ENVELOPE.to_owned(),
    }
}
