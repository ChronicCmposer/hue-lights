use serde_json::{Map, Value};

use crate::backend::HueBackend;
use crate::outcome::{ToolFailure, ToolOutcome, failure_outcome, success_outcome};
use crate::{mutation_tools, read_tools, schedule_tools};

pub fn execute_tool(backend: &dyn HueBackend, name: &str, arguments: &Value) -> ToolOutcome {
    match dispatch(backend, name, arguments) {
        Ok(result) => success_outcome(result),
        Err(failure) => failure_outcome(failure),
    }
}

pub fn execute_tool_json(
    backend: &dyn HueBackend,
    name: &str,
    arguments_json: &str,
) -> ToolOutcome {
    let trimmed = arguments_json.trim();
    let arguments = if trimmed.is_empty() {
        Value::Object(Map::new())
    } else {
        match serde_json::from_str::<Value>(trimmed) {
            Ok(arguments) => arguments,
            Err(_) => {
                return failure_outcome(ToolFailure::validation("arguments must be valid JSON"));
            }
        }
    };
    execute_tool(backend, name, &arguments)
}

fn dispatch(backend: &dyn HueBackend, name: &str, arguments: &Value) -> Result<Value, ToolFailure> {
    if let Some(result) = read_tools::dispatch(backend, name, arguments) {
        return result;
    }
    if let Some(result) = mutation_tools::dispatch(backend, name, arguments) {
        return result;
    }
    if let Some(result) = schedule_tools::dispatch(backend, name, arguments) {
        return result;
    }
    Err(ToolFailure::unknown_tool(name))
}
