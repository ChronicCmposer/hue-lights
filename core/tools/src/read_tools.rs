pub use crate::execute::{execute_tool, execute_tool_json};
pub use crate::outcome::ToolOutcome;

use libhue::{BridgeResource, GroupView, LightResource, SceneResource};
use serde::Serialize;
use serde_json::Value;

use crate::arguments::{
    object, optional_bool_field, reject_unknown_fields, required_id,
};
use crate::backend::{HueBackend, HueReadSource};
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL,
};

#[derive(Serialize)]
struct BridgePayload<'a> {
    bridge: &'a BridgeResource,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct LightsPayload<'a> {
    lights: &'a [LightResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactLightsPayload<'a> {
    lights: Vec<CompactLight>,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct LightPayload<'a> {
    light: &'a LightResource,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct GroupsPayload<'a> {
    groups: &'a [GroupView],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactGroupsPayload<'a> {
    groups: Vec<CompactGroup>,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct GroupPayload<'a> {
    group: &'a GroupView,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct ScenesPayload<'a> {
    scenes: &'a [SceneResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactScenesPayload<'a> {
    scenes: Vec<CompactScene>,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactLight {
    id: String,
    name: String,
    on: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    brightness: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<CompactColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_temperature: Option<CompactColorTemperature>,
}

#[derive(Serialize)]
struct CompactColor {
    xy: CompactXy,
}

#[derive(Serialize)]
struct CompactXy {
    x: f64,
    y: f64,
}

#[derive(Serialize)]
struct CompactColorTemperature {
    mirek: u16,
}

#[derive(Serialize)]
struct CompactGroup {
    id: String,
    name: String,
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    grouped_light_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    on: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    brightness: Option<f64>,
}

#[derive(Serialize)]
struct CompactScene {
    id: String,
    name: String,
    group_id: String,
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
    let (bridge, source, as_of) = backend
        .bridge_info()
        .map_err(ToolFailure::hue)?
        .into_parts();
    serialize_payload(&BridgePayload {
        bridge: &bridge,
        source,
        as_of: &as_of,
    })
}

fn list_lights(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["on", "detail"], "")?;
    let on = optional_bool_field(map, "on")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (lights, source, as_of) = backend
        .list_lights()
        .map_err(ToolFailure::hue)?
        .into_parts();
    let filtered: Vec<LightResource> = lights
        .into_iter()
        .filter(|light| on.map_or(true, |wanted| light.on().on() == wanted))
        .collect();
    if detail {
        return serialize_payload(&LightsPayload {
            lights: &filtered,
            source,
            as_of: &as_of,
        });
    }
    let rows = filtered.iter().map(compact_light).collect();
    serialize_payload(&CompactLightsPayload {
        lights: rows,
        source,
        as_of: &as_of,
    })
}

fn compact_light(light: &LightResource) -> CompactLight {
    let brightness = light.dimming().map(|dimming| dimming.brightness());
    let color = light.color().map(|color| {
        let xy = color.xy();
        CompactColor {
            xy: CompactXy {
                x: xy.x(),
                y: xy.y(),
            },
        }
    });
    let color_temperature = light
        .color_temperature()
        .and_then(|temperature| temperature.mirek())
        .map(|mirek| CompactColorTemperature { mirek });
    CompactLight {
        id: light.id().as_str().to_owned(),
        name: light.metadata().name().to_owned(),
        on: light.on().on(),
        brightness,
        color,
        color_temperature,
    }
}

fn get_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let id = required_id(arguments)?;
    let (light, source, as_of) = backend
        .get_light(&id)
        .map_err(ToolFailure::hue)?
        .into_parts();
    serialize_payload(&LightPayload {
        light: &light,
        source,
        as_of: &as_of,
    })
}

fn list_groups(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (groups, source, as_of) = backend
        .list_groups()
        .map_err(ToolFailure::hue)?
        .into_parts();
    if detail {
        return serialize_payload(&GroupsPayload {
            groups: &groups,
            source,
            as_of: &as_of,
        });
    }
    let rows = groups.iter().map(compact_group).collect();
    serialize_payload(&CompactGroupsPayload {
        groups: rows,
        source,
        as_of: &as_of,
    })
}

fn compact_group(group: &GroupView) -> CompactGroup {
    let grouped_light = group.grouped_light();
    CompactGroup {
        id: group.id().as_str().to_owned(),
        name: group.name().to_owned(),
        kind: group.kind().as_str().to_owned(),
        grouped_light_id: grouped_light.map(|light| light.id().as_str().to_owned()),
        on: grouped_light.map(|light| light.on().on()),
        brightness: grouped_light
            .and_then(|light| light.dimming())
            .map(|dimming| dimming.brightness()),
    }
}

fn get_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let id = required_id(arguments)?;
    let (group, source, as_of) = backend
        .get_group(&id)
        .map_err(ToolFailure::hue)?
        .into_parts();
    serialize_payload(&GroupPayload {
        group: &group,
        source,
        as_of: &as_of,
    })
}

fn list_scenes(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (scenes, source, as_of) = backend
        .list_scenes()
        .map_err(ToolFailure::hue)?
        .into_parts();
    if detail {
        return serialize_payload(&ScenesPayload {
            scenes: &scenes,
            source,
            as_of: &as_of,
        });
    }
    let rows = scenes.iter().map(compact_scene).collect();
    serialize_payload(&CompactScenesPayload {
        scenes: rows,
        source,
        as_of: &as_of,
    })
}

fn compact_scene(scene: &SceneResource) -> CompactScene {
    CompactScene {
        id: scene.id().as_str().to_owned(),
        name: scene.metadata().name().to_owned(),
        group_id: scene.group().rid().as_str().to_owned(),
    }
}
