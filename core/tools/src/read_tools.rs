use libhue::{
    BridgeResource, GroupView, HueError, LightResource, ResourceId, SceneResource,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

use crate::backend::HueBackend;
use crate::schema::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL,
};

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

struct ToolFailure {
    category: &'static str,
    message: String,
}

impl ToolFailure {
    fn validation(message: impl Into<String>) -> Self {
        Self {
            category: "validation",
            message: message.into(),
        }
    }

    fn unknown_tool(name: &str) -> Self {
        Self {
            category: "unknown_tool",
            message: format!("unknown tool: {name}"),
        }
    }

    fn backend(error: HueError) -> Self {
        Self {
            category: error.category().as_str(),
            message: error.context().to_owned(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            category: "internal",
            message: message.into(),
        }
    }
}

#[derive(Serialize)]
struct BridgePayload<'a> {
    bridge: &'a BridgeResource,
}

#[derive(Serialize)]
struct LightsPayload<'a> {
    lights: &'a [LightResource],
}

#[derive(Serialize)]
struct LightPayload<'a> {
    light: &'a LightResource,
}

#[derive(Serialize)]
struct GroupsPayload<'a> {
    groups: &'a [GroupView],
}

#[derive(Serialize)]
struct GroupPayload<'a> {
    group: &'a GroupView,
}

#[derive(Serialize)]
struct ScenesPayload<'a> {
    scenes: &'a [SceneResource],
}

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

fn dispatch(
    backend: &dyn HueBackend,
    name: &str,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    match name {
        BRIDGE_INFO_TOOL => {
            no_arguments(arguments)?;
            let bridge = backend.bridge_info().map_err(ToolFailure::backend)?;
            serialize_payload(&BridgePayload { bridge: &bridge })
        }
        LIST_LIGHTS_TOOL => {
            no_arguments(arguments)?;
            let lights = backend.list_lights().map_err(ToolFailure::backend)?;
            serialize_payload(&LightsPayload { lights: &lights })
        }
        GET_LIGHT_TOOL => {
            let id = required_id(arguments)?;
            let light = backend.get_light(&id).map_err(ToolFailure::backend)?;
            serialize_payload(&LightPayload { light: &light })
        }
        LIST_GROUPS_TOOL => {
            no_arguments(arguments)?;
            let groups = backend.list_groups().map_err(ToolFailure::backend)?;
            serialize_payload(&GroupsPayload { groups: &groups })
        }
        GET_GROUP_TOOL => {
            let id = required_id(arguments)?;
            let group = backend.get_group(&id).map_err(ToolFailure::backend)?;
            serialize_payload(&GroupPayload { group: &group })
        }
        LIST_SCENES_TOOL => {
            no_arguments(arguments)?;
            let scenes = backend.list_scenes().map_err(ToolFailure::backend)?;
            serialize_payload(&ScenesPayload { scenes: &scenes })
        }
        _ => Err(ToolFailure::unknown_tool(name)),
    }
}

fn serialize_payload<T: Serialize>(payload: &T) -> Result<Value, ToolFailure> {
    serde_json::to_value(payload)
        .map_err(|_| ToolFailure::internal("failed to encode tool result"))
}

fn object(arguments: &Value) -> Result<&Map<String, Value>, ToolFailure> {
    arguments
        .as_object()
        .ok_or_else(|| ToolFailure::validation("arguments must be a JSON object"))
}

fn reject_unknown_fields(
    arguments: &Map<String, Value>,
    allowed: &[&str],
) -> Result<(), ToolFailure> {
    for key in arguments.keys() {
        if !allowed.contains(&key.as_str()) {
            return Err(ToolFailure::validation(format!(
                "unknown argument: {key}"
            )));
        }
    }
    Ok(())
}

fn no_arguments(arguments: &Value) -> Result<(), ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[])
}

fn required_id(arguments: &Value) -> Result<ResourceId, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id"])?;
    let value = map
        .get("id")
        .ok_or_else(|| ToolFailure::validation("missing required argument: id"))?;
    let text = value
        .as_str()
        .ok_or_else(|| ToolFailure::validation("argument id must be a string"))?;
    ResourceId::parse(text).map_err(|error| {
        ToolFailure::validation(format!("invalid argument id: {}", error.context()))
    })
}

fn success_outcome(result: Value) -> ToolOutcome {
    let envelope = json!({
        "ok": true,
        "result": result,
    });
    ToolOutcome {
        content: encode_envelope(&envelope),
        is_error: false,
    }
}

fn failure_outcome(failure: ToolFailure) -> ToolOutcome {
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
