use libhue::HueError;
use serde::Serialize;
use serde_json::{Map, Value, json};

const INTERNAL_ENVELOPE: &str =
    r#"{"ok":false,"error":{"category":"internal","message":"failed to encode tool result"}}"#;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolOutcome {
    content: String,
    is_error: bool,
    error_category: Option<&'static str>,
}

impl ToolOutcome {
    pub fn content(&self) -> &str {
        &self.content
    }

    pub fn is_error(&self) -> bool {
        self.is_error
    }

    pub fn error_category(&self) -> Option<&'static str> {
        self.error_category
    }
}

pub(crate) struct ToolFailure {
    category: &'static str,
    message: String,
    results: Option<Vec<Value>>,
    diagnostics: Option<Vec<String>>,
    request_id: Option<String>,
}

impl ToolFailure {
    fn plain(category: &'static str, message: String) -> Self {
        Self {
            category,
            message,
            results: None,
            diagnostics: None,
            request_id: None,
        }
    }

    pub(crate) fn validation(message: impl Into<String>) -> Self {
        Self::plain("validation", message.into())
    }

    pub(crate) fn categorized(category: &'static str, message: impl Into<String>) -> Self {
        Self::plain(category, message.into())
    }

    pub(crate) fn unknown_tool(name: &str) -> Self {
        Self::plain("unknown_tool", format!("unknown tool: {name}"))
    }

    pub(crate) fn hue(error: HueError) -> Self {
        let diagnostics = if error.diagnostics().is_empty() {
            None
        } else {
            Some(error.diagnostics().to_vec())
        };
        Self {
            category: error.category().as_str(),
            message: error.context().to_owned(),
            results: None,
            diagnostics,
            request_id: None,
        }
    }

    pub(crate) fn with_results(
        category: &'static str,
        message: impl Into<String>,
        results: Vec<Value>,
        diagnostics: Vec<String>,
    ) -> Self {
        Self {
            category,
            message: message.into(),
            results: Some(results),
            diagnostics: Some(diagnostics),
            request_id: None,
        }
    }

    pub(crate) fn with_request_id(mut self, request_id: Option<String>) -> Self {
        self.request_id = request_id;
        self
    }

    pub(crate) fn internal(message: impl Into<String>) -> Self {
        Self::plain("internal", message.into())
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
        error_category: None,
    }
}

pub(crate) fn failure_outcome(failure: ToolFailure) -> ToolOutcome {
    let category = failure.category;
    let mut error = Map::new();
    error.insert("category".to_owned(), Value::String(category.to_owned()));
    error.insert("message".to_owned(), Value::String(failure.message));
    if let Some(results) = failure.results {
        error.insert("results".to_owned(), Value::Array(results));
    }
    if let Some(diagnostics) = failure.diagnostics {
        error.insert("diagnostics".to_owned(), json!(diagnostics));
    }
    if let Some(request_id) = failure.request_id {
        error.insert("request_id".to_owned(), Value::String(request_id));
    }
    let envelope = json!({
        "ok": false,
        "error": Value::Object(error),
    });
    ToolOutcome {
        content: encode_envelope(&envelope),
        is_error: true,
        error_category: Some(category),
    }
}

fn encode_envelope(envelope: &Value) -> String {
    match serde_json::to_string(envelope) {
        Ok(text) => text,
        Err(_) => INTERNAL_ENVELOPE.to_owned(),
    }
}
