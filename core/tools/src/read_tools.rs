pub use crate::execute::{execute_tool, execute_tool_json};
pub use crate::outcome::ToolOutcome;

use libhue::{BridgeResource, GroupView, LightResource, SceneResource};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

use crate::arguments::{
    as_u32, id_field, object, optional_bool_field, reject_unknown_fields,
};
use crate::backend::{Freshness, HueBackend, HueReadSource};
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
    min_dim_level: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color: Option<CompactColor>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_temperature: Option<CompactColorTemperature>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_mode: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dynamics: Option<CompactDynamics>,
}

#[derive(Serialize)]
struct CompactDynamics {
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    min_dim_level: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_mode: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dynamics: Option<CompactDynamics>,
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
    let (bridge, source, as_of, freshness) = backend
        .bridge_info()
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&BridgePayload {
        bridge: &bridge,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "bridge", &freshness))
}

fn list_lights(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["on", "detail"], "")?;
    let on = optional_bool_field(map, "on")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (lights, source, as_of, freshness) = backend
        .list_lights()
        .map_err(ToolFailure::hue)?
        .into_parts();
    let filtered: Vec<LightResource> = lights
        .into_iter()
        .filter(|light| on.map_or(true, |wanted| light.on().on() == wanted))
        .collect();
    if detail {
        let body = serialize_payload(&LightsPayload {
            lights: &filtered,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "lights", &freshness));
    }
    let rows = filtered.iter().map(compact_light).collect();
    let body = serialize_payload(&CompactLightsPayload {
        lights: rows,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_row_freshness(body, "lights", &freshness))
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
    let min_dim_level = light
        .dimming()
        .and_then(|dimming| dimming.min_dim_level());
    CompactLight {
        id: light.id().as_str().to_owned(),
        name: light.metadata().name().to_owned(),
        on: light.on().on(),
        brightness,
        min_dim_level,
        color,
        color_temperature,
        color_mode: light.color_mode(),
        dynamics: light.dynamics().map(compact_dynamics),
    }
}

fn compact_dynamics(dynamics: &libhue::LightDynamics) -> CompactDynamics {
    CompactDynamics {
        status: dynamics.status().map(str::to_owned),
        speed: dynamics.speed(),
        duration: dynamics.duration(),
    }
}

fn get_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (light, source, as_of, freshness) = backend
        .get_light_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&LightPayload {
        light: &light,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "light", &freshness))
}

fn list_groups(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (groups, source, as_of, freshness) = backend
        .list_groups()
        .map_err(ToolFailure::hue)?
        .into_parts();
    if detail {
        let body = serialize_payload(&GroupsPayload {
            groups: &groups,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "groups", &freshness));
    }
    let rows = groups.iter().map(compact_group).collect();
    let body = serialize_payload(&CompactGroupsPayload {
        groups: rows,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_row_freshness(body, "groups", &freshness))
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
        min_dim_level: grouped_light
            .and_then(|light| light.dimming())
            .and_then(|dimming| dimming.min_dim_level()),
        color_mode: grouped_light.and_then(|light| light.color_mode()),
        dynamics: grouped_light
            .and_then(|light| light.dynamics())
            .map(compact_dynamics),
    }
}

fn get_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (group, source, as_of, freshness) = backend
        .get_group_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&GroupPayload {
        group: &group,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "group", &freshness))
}

fn list_scenes(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let (scenes, source, as_of, freshness) = backend
        .list_scenes()
        .map_err(ToolFailure::hue)?
        .into_parts();
    if detail {
        let body = serialize_payload(&ScenesPayload {
            scenes: &scenes,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "scenes", &freshness));
    }
    let rows = scenes.iter().map(compact_scene).collect();
    let body = serialize_payload(&CompactScenesPayload {
        scenes: rows,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_row_freshness(body, "scenes", &freshness))
}

fn compact_scene(scene: &SceneResource) -> CompactScene {
    CompactScene {
        id: scene.id().as_str().to_owned(),
        name: scene.metadata().name().to_owned(),
        group_id: scene.group().rid().as_str().to_owned(),
    }
}

fn insert_freshness_fields(object: &mut Map<String, Value>, freshness: &Freshness) {
    object.insert("source".to_owned(), serde_json::to_value(freshness.source()).unwrap_or(Value::Null));
    object.insert("as_of".to_owned(), Value::String(freshness.as_of().to_owned()));
    object.insert("stale".to_owned(), Value::Bool(freshness.stale()));
}

fn attach_row_freshness(
    mut body: Value,
    key: &str,
    freshness: &BTreeMap<String, Freshness>,
) -> Value {
    if let Some(rows) = body.get_mut(key).and_then(Value::as_array_mut) {
        for row in rows {
            let Some(object) = row.as_object_mut() else {
                continue;
            };
            let id = object
                .get("id")
                .and_then(Value::as_str)
                .map(str::to_owned);
            if let Some(freshness) = id.and_then(|id| freshness.get(&id)) {
                insert_freshness_fields(object, freshness);
            }
        }
    }
    body
}

fn attach_single_freshness(
    mut body: Value,
    key: &str,
    freshness: &BTreeMap<String, Freshness>,
) -> Value {
    let entry = freshness.values().next();
    if let (Some(object), Some(freshness)) = (
        body.get_mut(key).and_then(Value::as_object_mut),
        entry,
    ) {
        insert_freshness_fields(object, freshness);
    }
    body
}

fn optional_max_age_ms(map: &serde_json::Map<String, Value>) -> Result<Option<u64>, ToolFailure> {
    match map.get("max_age_ms") {
        None => Ok(None),
        Some(value) => Ok(Some(as_u32(value, "max_age_ms")? as u64)),
    }
}
