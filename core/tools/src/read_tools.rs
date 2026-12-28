pub use crate::execute::{execute_tool, execute_tool_json};
pub use crate::outcome::ToolOutcome;

use libhue::{
    BehaviorInstanceResource, BehaviorScriptResource, BridgeResource, DiagnosticResourceType,
    EventResource, GroupView, LightResource, MAX_TRANSITION_DURATION_MS, ResourceId,
    SceneResource, SmartSceneResource, SmartSceneState, Weekday,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};

use crate::arguments::{
    as_array, as_string, as_u32, id_field, object, optional_bool_field, reject_unknown_fields,
    required_field,
};
use crate::backend::{Freshness, HueBackend, HueReadSource, TransitionTiming};
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    BRIDGE_INFO_TOOL, GET_BEHAVIOR_INSTANCE_TOOL, GET_BEHAVIOR_SCRIPT_TOOL, GET_GROUP_TOOL,
    GET_LIGHT_TOOL, GET_RESOURCE_TOOL, GET_SMART_SCENE_TOOL, LIST_BEHAVIOR_INSTANCES_TOOL,
    LIST_BEHAVIOR_SCRIPTS_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL, LIST_RESOURCES_TOOL,
    LIST_SCENES_TOOL, LIST_SMART_SCENES_TOOL,
};

#[derive(Serialize)]
struct BridgeCapabilities {
    max_transition_ms: u32,
}

#[derive(Serialize)]
struct BridgePayload<'a> {
    bridge: &'a BridgeResource,
    capabilities: BridgeCapabilities,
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
struct SmartScenesPayload<'a> {
    smart_scenes: &'a [SmartSceneResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactSmartScenesPayload {
    smart_scenes: Vec<CompactSmartScene>,
    source: HueReadSource,
    as_of: String,
}

#[derive(Serialize)]
struct SmartScenePayload<'a> {
    smart_scene: &'a SmartSceneResource,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct BehaviorScriptsPayload<'a> {
    behavior_scripts: &'a [BehaviorScriptResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactBehaviorScriptsPayload {
    behavior_scripts: Vec<CompactBehaviorScript>,
    source: HueReadSource,
    as_of: String,
}

#[derive(Serialize)]
struct BehaviorScriptPayload<'a> {
    behavior_script: &'a BehaviorScriptResource,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct BehaviorInstancesPayload<'a> {
    behavior_instances: &'a [BehaviorInstanceResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactBehaviorInstancesPayload {
    behavior_instances: Vec<CompactBehaviorInstance>,
    source: HueReadSource,
    as_of: String,
}

#[derive(Serialize)]
struct BehaviorInstancePayload<'a> {
    behavior_instance: &'a BehaviorInstanceResource,
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct ResourcesPayload<'a> {
    resources: &'a [EventResource],
    source: HueReadSource,
    as_of: &'a str,
}

#[derive(Serialize)]
struct CompactResourcesPayload {
    resources: Vec<CompactResource>,
    source: HueReadSource,
    as_of: String,
}

#[derive(Serialize)]
struct ResourcePayload<'a> {
    resource: &'a EventResource,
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
    #[serde(skip_serializing_if = "Option::is_none")]
    duration_ms: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    started_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ends_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    remaining_ms: Option<u64>,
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

#[derive(Serialize)]
struct CompactActiveTimeslot {
    timeslot_id: u32,
    weekday: Weekday,
}

#[derive(Serialize)]
struct CompactSmartScene {
    id: String,
    name: String,
    group_id: String,
    state: SmartSceneState,
    #[serde(skip_serializing_if = "Option::is_none")]
    transition_duration: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_timeslot: Option<CompactActiveTimeslot>,
}

#[derive(Serialize)]
struct CompactBehaviorScript {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    category: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    description: Option<String>,
}

#[derive(Serialize)]
struct CompactBehaviorInstance {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    script_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
}

#[derive(Serialize)]
struct CompactResource {
    id: String,
    #[serde(rename = "type")]
    resource_type: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    owner_id: Option<String>,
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
        LIST_SMART_SCENES_TOOL => Some(list_smart_scenes(backend, arguments)),
        GET_SMART_SCENE_TOOL => Some(get_smart_scene(backend, arguments)),
        LIST_BEHAVIOR_SCRIPTS_TOOL => Some(list_behavior_scripts(backend, arguments)),
        GET_BEHAVIOR_SCRIPT_TOOL => Some(get_behavior_script(backend, arguments)),
        LIST_BEHAVIOR_INSTANCES_TOOL => Some(list_behavior_instances(backend, arguments)),
        GET_BEHAVIOR_INSTANCE_TOOL => Some(get_behavior_instance(backend, arguments)),
        LIST_RESOURCES_TOOL => Some(list_resources(backend, arguments)),
        GET_RESOURCE_TOOL => Some(get_resource(backend, arguments)),
        _ => None,
    }
}

fn bridge_info(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["fresh", "max_age_ms"], "")?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (bridge, source, as_of, freshness, _transitions) = backend
        .bridge_info_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&BridgePayload {
        bridge: &bridge,
        capabilities: BridgeCapabilities {
            max_transition_ms: MAX_TRANSITION_DURATION_MS,
        },
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "bridge", &freshness))
}

fn list_lights(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &["on", "detail", "ids", "fresh", "max_age_ms"],
        "",
    )?;
    let on = optional_bool_field(map, "on")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (lights, source, as_of, freshness, transitions) = backend
        .list_lights_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let lights = filter_by_ids(lights, ids.as_deref(), |light| light.id().as_str())?;
    let filtered: Vec<LightResource> = lights
        .into_iter()
        .filter(|light| on.map_or(true, |wanted| light.on().on() == wanted))
        .collect();
    if detail {
        let mut body = serialize_payload(&LightsPayload {
            lights: &filtered,
            source,
            as_of: &as_of,
        })?;
        if let Some(rows) = body.get_mut("lights").and_then(Value::as_array_mut) {
            for row in rows {
                let timing = row
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|id| transitions.get(id))
                    .cloned();
                attach_resource_color_mode(row);
                attach_resource_transition_timing(row, timing.as_ref());
            }
        }
        return Ok(attach_row_freshness(body, "lights", &freshness));
    }
    let rows = filtered
        .iter()
        .map(|light| compact_light(light, transitions.get(light.id().as_str())))
        .collect();
    let body = serialize_payload(&CompactLightsPayload {
        lights: rows,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_row_freshness(body, "lights", &freshness))
}

fn compact_light(light: &LightResource, timing: Option<&TransitionTiming>) -> CompactLight {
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
        dynamics: compact_dynamics(light.dynamics(), timing),
    }
}

fn compact_dynamics(
    dynamics: Option<&libhue::LightDynamics>,
    timing: Option<&TransitionTiming>,
) -> Option<CompactDynamics> {
    if dynamics.is_none() && timing.is_none() {
        return None;
    }
    let raw_status = dynamics.and_then(|dynamics| dynamics.status()).map(str::to_owned);
    let status = match raw_status {
        Some(status) if timing.is_none() || status != "none" => Some(status),
        Some(_) => Some("transitioning".to_owned()),
        None if timing.is_some() => Some("transitioning".to_owned()),
        None => None,
    };
    Some(CompactDynamics {
        status,
        speed: dynamics.and_then(|dynamics| dynamics.speed()),
        duration: dynamics.and_then(|dynamics| dynamics.duration()),
        duration_ms: timing
            .map(TransitionTiming::duration_ms)
            .or_else(|| dynamics.and_then(|dynamics| dynamics.duration())),
        started_at: timing.map(|timing| timing.started_at().to_owned()),
        ends_at: timing.map(|timing| timing.ends_at().to_owned()),
        remaining_ms: timing.map(TransitionTiming::remaining_ms),
    })
}

fn get_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (light, source, as_of, freshness, transitions) = backend
        .get_light_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let mut body = serialize_payload(&LightPayload {
        light: &light,
        source,
        as_of: &as_of,
    })?;
    if let Some(light) = body.get_mut("light") {
        attach_resource_color_mode(light);
        attach_resource_transition_timing(light, transitions.get(id.as_str()));
    }
    Ok(attach_single_freshness(body, "light", &freshness))
}

fn list_groups(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail", "ids", "fresh", "max_age_ms"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (groups, source, as_of, freshness, transitions) = backend
        .list_groups_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let groups = filter_by_ids(groups, ids.as_deref(), |group| group.id().as_str())?;
    if detail {
        let mut body = serialize_payload(&GroupsPayload {
            groups: &groups,
            source,
            as_of: &as_of,
        })?;
        if let Some(rows) = body.get_mut("groups").and_then(Value::as_array_mut) {
            for row in rows {
                let timing = row
                    .get("id")
                    .and_then(Value::as_str)
                    .and_then(|id| transitions.get(id))
                    .cloned();
                attach_group_color_mode(row);
                attach_group_transition_timing(row, timing.as_ref());
            }
        }
        return Ok(attach_row_freshness(body, "groups", &freshness));
    }
    let rows = groups
        .iter()
        .map(|group| compact_group(group, transitions.get(group.id().as_str())))
        .collect();
    let body = serialize_payload(&CompactGroupsPayload {
        groups: rows,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_row_freshness(body, "groups", &freshness))
}

fn compact_group(group: &GroupView, timing: Option<&TransitionTiming>) -> CompactGroup {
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
        dynamics: compact_dynamics(
            grouped_light.and_then(|light| light.dynamics()),
            timing,
        ),
    }
}

fn get_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (group, source, as_of, freshness, transitions) = backend
        .get_group_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let mut body = serialize_payload(&GroupPayload {
        group: &group,
        source,
        as_of: &as_of,
    })?;
    if let Some(group) = body.get_mut("group") {
        attach_group_color_mode(group);
        let timing = transitions
            .get(group.get("id").and_then(Value::as_str).unwrap_or(""))
            .or_else(|| {
                group
                    .get("grouped_light")
                    .and_then(|light| light.get("id"))
                    .and_then(Value::as_str)
                    .and_then(|id| transitions.get(id))
            });
        attach_group_transition_timing(group, timing);
    }
    Ok(attach_single_freshness(body, "group", &freshness))
}

fn list_scenes(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail", "ids", "fresh", "max_age_ms"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (scenes, source, as_of, freshness, _transitions) = backend
        .list_scenes_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let scenes = filter_by_ids(scenes, ids.as_deref(), |scene| scene.id().as_str())?;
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

fn list_smart_scenes(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail", "ids", "fresh", "max_age_ms"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (scenes, source, as_of, freshness, _transitions) = backend
        .list_smart_scenes_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let scenes = filter_by_ids(scenes, ids.as_deref(), |scene| scene.id().as_str())?;
    if detail {
        let body = serialize_payload(&SmartScenesPayload {
            smart_scenes: &scenes,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "smart_scenes", &freshness));
    }
    let rows = scenes.iter().map(compact_smart_scene).collect();
    let body = serialize_payload(&CompactSmartScenesPayload {
        smart_scenes: rows,
        source,
        as_of,
    })?;
    Ok(attach_row_freshness(body, "smart_scenes", &freshness))
}

fn compact_smart_scene(scene: &SmartSceneResource) -> CompactSmartScene {
    CompactSmartScene {
        id: scene.id().as_str().to_owned(),
        name: scene.metadata().name().to_owned(),
        group_id: scene.group().rid().as_str().to_owned(),
        state: scene.state(),
        transition_duration: scene.transition_duration(),
        active_timeslot: scene.active_timeslot().map(|active| CompactActiveTimeslot {
            timeslot_id: active.timeslot_id(),
            weekday: active.weekday(),
        }),
    }
}

fn get_smart_scene(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (scene, source, as_of, freshness, _transitions) = backend
        .get_smart_scene_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&SmartScenePayload {
        smart_scene: &scene,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "smart_scene", &freshness))
}

fn list_behavior_scripts(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail", "ids", "fresh", "max_age_ms"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (scripts, source, as_of, freshness, _transitions) = backend
        .list_behavior_scripts_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let scripts = filter_by_ids(scripts, ids.as_deref(), |script| script.id().as_str())?;
    if detail {
        let body = serialize_payload(&BehaviorScriptsPayload {
            behavior_scripts: &scripts,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "behavior_scripts", &freshness));
    }
    let rows = scripts.iter().map(compact_behavior_script).collect();
    let body = serialize_payload(&CompactBehaviorScriptsPayload {
        behavior_scripts: rows,
        source,
        as_of,
    })?;
    Ok(attach_row_freshness(body, "behavior_scripts", &freshness))
}

fn compact_behavior_script(script: &BehaviorScriptResource) -> CompactBehaviorScript {
    CompactBehaviorScript {
        id: script.id().as_str().to_owned(),
        name: script.metadata().and_then(|metadata| metadata.name()).map(str::to_owned),
        category: script
            .metadata()
            .and_then(|metadata| metadata.category())
            .map(str::to_owned),
        version: script.version().map(str::to_owned),
        description: script.description().map(str::to_owned),
    }
}

fn get_behavior_script(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (script, source, as_of, freshness, _transitions) = backend
        .get_behavior_script_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&BehaviorScriptPayload {
        behavior_script: &script,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "behavior_script", &freshness))
}

fn list_behavior_instances(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["detail", "ids", "fresh", "max_age_ms"], "")?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (instances, source, as_of, freshness, _transitions) = backend
        .list_behavior_instances_fresh(fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let instances = filter_by_ids(instances, ids.as_deref(), |instance| instance.id().as_str())?;
    if detail {
        let body = serialize_payload(&BehaviorInstancesPayload {
            behavior_instances: &instances,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "behavior_instances", &freshness));
    }
    let rows = instances.iter().map(compact_behavior_instance).collect();
    let body = serialize_payload(&CompactBehaviorInstancesPayload {
        behavior_instances: rows,
        source,
        as_of,
    })?;
    Ok(attach_row_freshness(body, "behavior_instances", &freshness))
}

fn compact_behavior_instance(instance: &BehaviorInstanceResource) -> CompactBehaviorInstance {
    CompactBehaviorInstance {
        id: instance.id().as_str().to_owned(),
        name: instance
            .metadata()
            .and_then(|metadata| metadata.name())
            .map(str::to_owned),
        script_id: instance.script_id().map(|id| id.as_str().to_owned()),
        enabled: instance.enabled(),
        status: instance.status().map(str::to_owned),
    }
}

fn get_behavior_instance(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "fresh", "max_age_ms"], "")?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (instance, source, as_of, freshness, _transitions) = backend
        .get_behavior_instance_fresh(&id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&BehaviorInstancePayload {
        behavior_instance: &instance,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "behavior_instance", &freshness))
}

fn required_diagnostic_type(
    map: &Map<String, Value>,
) -> Result<DiagnosticResourceType, ToolFailure> {
    let value = required_field(map, "type", "")?;
    let text = as_string(value, "type")?;
    DiagnosticResourceType::parse(text).map_err(|error| {
        ToolFailure::validation(format!("invalid argument type: {}", error.context()))
    })
}

fn list_resources(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &["type", "detail", "ids", "fresh", "max_age_ms"],
        "",
    )?;
    let resource_type = required_diagnostic_type(map)?;
    let detail = optional_bool_field(map, "detail")?.unwrap_or(false);
    let ids = optional_ids(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (resources, source, as_of, freshness, _transitions) = backend
        .list_resources_fresh(resource_type, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let resources =
        filter_by_ids(resources, ids.as_deref(), |resource| resource.id().as_str())?;
    if detail {
        let body = serialize_payload(&ResourcesPayload {
            resources: &resources,
            source,
            as_of: &as_of,
        })?;
        return Ok(attach_row_freshness(body, "resources", &freshness));
    }
    let rows = resources.iter().map(compact_resource).collect();
    let body = serialize_payload(&CompactResourcesPayload {
        resources: rows,
        source,
        as_of,
    })?;
    Ok(attach_row_freshness(body, "resources", &freshness))
}

fn compact_resource(resource: &EventResource) -> CompactResource {
    let name = resource
        .field("metadata")
        .and_then(Value::as_object)
        .and_then(|metadata| metadata.get("name"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    let owner_id = resource
        .field("owner")
        .and_then(Value::as_object)
        .and_then(|owner| owner.get("rid"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    CompactResource {
        id: resource.id().as_str().to_owned(),
        resource_type: resource.resource_type().to_owned(),
        name,
        owner_id,
    }
}

fn get_resource(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["type", "id", "fresh", "max_age_ms"], "")?;
    let resource_type = required_diagnostic_type(map)?;
    let id = id_field(map)?;
    let fresh = optional_bool_field(map, "fresh")?.unwrap_or(false);
    let max_age_ms = optional_max_age_ms(map)?;
    let (resource, source, as_of, freshness, _transitions) = backend
        .get_resource_fresh(resource_type, &id, fresh, max_age_ms)
        .map_err(ToolFailure::hue)?
        .into_parts();
    let body = serialize_payload(&ResourcePayload {
        resource: &resource,
        source,
        as_of: &as_of,
    })?;
    Ok(attach_single_freshness(body, "resource", &freshness))
}

fn derive_color_mode_from_value(value: &Value) -> Option<&'static str> {
    let object = value.as_object()?;
    let color_present = object
        .get("color")
        .and_then(Value::as_object)
        .map(|color| !color.is_empty())
        .unwrap_or(false);
    let temperature = object
        .get("color_temperature")
        .and_then(Value::as_object)
        .filter(|temperature| !temperature.is_empty());
    let temperature_valid = temperature
        .and_then(|temperature| temperature.get("mirek_valid"))
        .and_then(Value::as_bool);
    if temperature_valid == Some(true) {
        return Some("color_temperature");
    }
    if color_present {
        return Some("xy");
    }
    if temperature.is_some() {
        return Some("color_temperature");
    }
    None
}

fn attach_resource_color_mode(value: &mut Value) {
    if let Some(mode) = derive_color_mode_from_value(value) {
        if let Some(object) = value.as_object_mut() {
            object.insert("color_mode".to_owned(), Value::String(mode.to_owned()));
        }
    }
}

fn attach_group_color_mode(group: &mut Value) {
    if let Some(grouped) = group.get_mut("grouped_light") {
        attach_resource_color_mode(grouped);
    }
}

fn attach_resource_transition_timing(value: &mut Value, timing: Option<&TransitionTiming>) {
    let Some(timing) = timing else {
        return;
    };
    let Some(object) = value.as_object_mut() else {
        return;
    };
    let mut dynamics = object
        .get("dynamics")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    let status_none = dynamics
        .get("status")
        .and_then(Value::as_str)
        .map_or(true, |status| status == "none");
    if status_none {
        dynamics.insert(
            "status".to_owned(),
            Value::String("transitioning".to_owned()),
        );
    }
    dynamics.insert(
        "duration_ms".to_owned(),
        Value::from(timing.duration_ms()),
    );
    dynamics.insert(
        "started_at".to_owned(),
        Value::String(timing.started_at().to_owned()),
    );
    dynamics.insert(
        "ends_at".to_owned(),
        Value::String(timing.ends_at().to_owned()),
    );
    dynamics.insert(
        "remaining_ms".to_owned(),
        Value::from(timing.remaining_ms()),
    );
    object.insert("dynamics".to_owned(), Value::Object(dynamics));
}

fn attach_group_transition_timing(group: &mut Value, timing: Option<&TransitionTiming>) {
    if let Some(grouped) = group.get_mut("grouped_light") {
        attach_resource_transition_timing(grouped, timing);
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

const MAX_LIST_IDS: usize = 64;

fn optional_ids(
    map: &Map<String, Value>,
) -> Result<Option<Vec<ResourceId>>, ToolFailure> {
    let Some(value) = map.get("ids") else {
        return Ok(None);
    };
    let entries = as_array(value, "ids")?;
    if entries.is_empty() {
        return Err(ToolFailure::validation("argument ids must not be empty"));
    }
    if entries.len() > MAX_LIST_IDS {
        return Err(ToolFailure::validation(format!(
            "argument ids allows at most {MAX_LIST_IDS} entries"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut ids = Vec::with_capacity(entries.len());
    for (index, entry) in entries.iter().enumerate() {
        let text = as_string(entry, &format!("ids[{index}]"))?;
        let id = ResourceId::parse(text).map_err(|error| {
            ToolFailure::validation(format!(
                "invalid argument ids[{index}]: {}",
                error.context()
            ))
        })?;
        if !seen.insert(id.as_str().to_owned()) {
            return Err(ToolFailure::validation(format!(
                "duplicate argument ids[{index}]"
            )));
        }
        ids.push(id);
    }
    Ok(Some(ids))
}

fn filter_by_ids<T>(
    items: Vec<T>,
    ids: Option<&[ResourceId]>,
    id_of: impl Fn(&T) -> &str,
) -> Result<Vec<T>, ToolFailure> {
    let Some(ids) = ids else {
        return Ok(items);
    };
    let wanted: BTreeSet<&str> = ids.iter().map(ResourceId::as_str).collect();
    let mut found = BTreeSet::new();
    let mut kept = Vec::new();
    for item in items {
        let id = id_of(&item);
        if wanted.contains(id) {
            found.insert(id.to_owned());
            kept.push(item);
        }
    }
    if found.len() != wanted.len() {
        return Err(ToolFailure::validation(
            "unknown id in argument ids",
        ));
    }
    Ok(kept)
}
