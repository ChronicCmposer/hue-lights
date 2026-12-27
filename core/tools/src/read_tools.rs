pub use crate::execute::{execute_tool, execute_tool_json};
pub use crate::outcome::ToolOutcome;

use libhue::{BridgeResource, GroupView, LightResource, SceneResource};
use serde::Serialize;
use serde_json::Value;

use crate::arguments::{object, reject_unknown_fields, required_id};
use crate::backend::HueBackend;
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL,
};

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

pub(crate) fn dispatch(
    backend: &dyn HueBackend,
    name: &str,
    arguments: &Value,
) -> Option<Result<Value, ToolFailure>> {
    match name {
        BRIDGE_INFO_TOOL => Some(bridge_info(backend, arguments)),
        LIST_LIGHTS_TOOL => Some(list_lights(backend, arguments)),
        GET_LIGHT_TOOL => Some(get_light(backend, arguments)),
        LIST_GROUPS_TOOL => Some(list_groups(backend, arguments)),
        GET_GROUP_TOOL => Some(get_group(backend, arguments)),
        LIST_SCENES_TOOL => Some(list_scenes(backend, arguments)),
        _ => None,
    }
}

fn no_arguments(arguments: &Value) -> Result<(), ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[], "")
}

fn bridge_info(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    no_arguments(arguments)?;
    let bridge = backend.bridge_info().map_err(ToolFailure::hue)?;
    serialize_payload(&BridgePayload { bridge: &bridge })
}

fn list_lights(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    no_arguments(arguments)?;
    let lights = backend.list_lights().map_err(ToolFailure::hue)?;
    serialize_payload(&LightsPayload { lights: &lights })
}

fn get_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let id = required_id(arguments)?;
    let light = backend.get_light(&id).map_err(ToolFailure::hue)?;
    serialize_payload(&LightPayload { light: &light })
}

fn list_groups(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    no_arguments(arguments)?;
    let groups = backend.list_groups().map_err(ToolFailure::hue)?;
    serialize_payload(&GroupsPayload { groups: &groups })
}

fn get_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let id = required_id(arguments)?;
    let group = backend.get_group(&id).map_err(ToolFailure::hue)?;
    serialize_payload(&GroupPayload { group: &group })
}

fn list_scenes(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    no_arguments(arguments)?;
    let scenes = backend.list_scenes().map_err(ToolFailure::hue)?;
    serialize_payload(&ScenesPayload { scenes: &scenes })
}
