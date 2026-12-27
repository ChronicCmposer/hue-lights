use libhue::state::{
    AlertState, ColorState, ColorTemperatureState, DimmingDelta, DimmingState, DynamicsState,
    EffectsState, GradientPoint, GradientState, SignalingState, XyColor,
};
use libhue::{GroupedLightState, LightState, ResourceId, ResourceType, SceneRecall};
use serde::Serialize;
use serde_json::{Value, json};

use crate::arguments::{
    as_array, as_bool, as_f64, as_u16, as_u32, as_variant, id_field, join_path, nested_object,
    object, reject_unknown_fields, required_field,
};
use crate::backend::{HueBackend, HueWriteResult};
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    ALERT_ACTION_VARIANTS, DELTA_ACTION_VARIANTS, EFFECT_VARIANTS, GRADIENT_MODE_VARIANTS,
    RECALL_ACTION_VARIANTS, RECALL_SCENE_TOOL, SET_GROUP_TOOL, SET_LIGHT_TOOL, SIGNAL_VARIANTS,
};

const STATE_ARGUMENT: &str = "state";
const RECALL_ARGUMENT: &str = "recall";

const LIGHT_STATE_FIELDS: &[&str] = &[
    "on",
    "dimming",
    "dimming_delta",
    "color",
    "color_temperature",
    "gradient",
    "effects",
    "alert",
    "dynamics",
    "signaling",
];

const GROUPED_LIGHT_STATE_FIELDS: &[&str] = &[
    "on",
    "dimming",
    "dimming_delta",
    "color",
    "color_temperature",
    "alert",
    "dynamics",
    "signaling",
];

#[derive(Serialize)]
struct StateMutationPayload<'a, S: Serialize> {
    resource_id: &'a ResourceId,
    resource_type: ResourceType,
    state: &'a S,
    verified: bool,
    observed: &'a Value,
}

#[derive(Serialize)]
struct SceneRecallPayload<'a> {
    resource_id: &'a ResourceId,
    resource_type: ResourceType,
    recall: &'a SceneRecall,
}

pub(crate) fn dispatch(
    backend: &dyn HueBackend,
    name: &str,
    arguments: &Value,
) -> Option<Result<Value, ToolFailure>> {
    match name {
        SET_LIGHT_TOOL => Some(set_light(backend, arguments)),
        SET_GROUP_TOOL => Some(set_group(backend, arguments)),
        RECALL_SCENE_TOOL => Some(recall_scene(backend, arguments)),
        _ => None,
    }
}

fn set_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT], "")?;
    let id = id_field(map)?;
    let state = parse_light_state(required_field(map, STATE_ARGUMENT, "")?)?;
    let result = backend.set_light(&id, &state).map_err(ToolFailure::hue)?;
    write_payload(&result)
}

fn set_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT], "")?;
    let id = id_field(map)?;
    let state = parse_grouped_light_state(required_field(map, STATE_ARGUMENT, "")?)?;
    let result = backend.set_group(&id, &state).map_err(ToolFailure::hue)?;
    write_payload(&result)
}

fn write_payload<S: Serialize>(result: &HueWriteResult<S>) -> Result<Value, ToolFailure> {
    if !result.verified() {
        let target = json!({
            "resource_id": result.resource_id(),
            "resource_type": result.resource_type(),
            "verified": false,
            "observed": result.observed(),
        });
        return Err(ToolFailure::unconfirmed(
            format!(
                "{} {} write was not confirmed",
                result.resource_type(),
                result.resource_id()
            ),
            vec![target],
            result.diagnostics().to_vec(),
        ));
    }
    serialize_payload(&StateMutationPayload {
        resource_id: result.resource_id(),
        resource_type: result.resource_type(),
        state: result.state(),
        verified: true,
        observed: result.observed(),
    })
}

fn recall_scene(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", RECALL_ARGUMENT], "")?;
    let id = id_field(map)?;
    let recall = parse_scene_recall(required_field(map, RECALL_ARGUMENT, "")?)?;
    let result = backend.recall_scene(&id, &recall).map_err(ToolFailure::hue)?;
    serialize_payload(&SceneRecallPayload {
        resource_id: result.resource_id(),
        resource_type: result.resource_type(),
        recall: result.state(),
    })
}

fn parse_light_state(value: &Value) -> Result<LightState, ToolFailure> {
    let map = nested_object(value, STATE_ARGUMENT)?;
    reject_unknown_fields(map, LIGHT_STATE_FIELDS, STATE_ARGUMENT)?;
    let mut state = LightState::new();
    if let Some(item) = map.get("on") {
        state = state.with_on(parse_on(item, &join_path(STATE_ARGUMENT, "on"))?);
    }
    if let Some(item) = map.get("dimming") {
        state = state.with_dimming(parse_dimming(item, &join_path(STATE_ARGUMENT, "dimming"))?);
    }
    if let Some(item) = map.get("dimming_delta") {
        state = state.with_dimming_delta(parse_dimming_delta(
            item,
            &join_path(STATE_ARGUMENT, "dimming_delta"),
        )?);
    }
    if let Some(item) = map.get("color") {
        state = state.with_color(parse_color(item, &join_path(STATE_ARGUMENT, "color"))?);
    }
    if let Some(item) = map.get("color_temperature") {
        state = state.with_color_temperature(parse_color_temperature(
            item,
            &join_path(STATE_ARGUMENT, "color_temperature"),
        )?);
    }
    if let Some(item) = map.get("gradient") {
        state = state.with_gradient(parse_gradient(item, &join_path(STATE_ARGUMENT, "gradient"))?);
    }
    if let Some(item) = map.get("effects") {
        state = state.with_effects(parse_effects(item, &join_path(STATE_ARGUMENT, "effects"))?);
    }
    if let Some(item) = map.get("alert") {
        state = state.with_alert(parse_alert(item, &join_path(STATE_ARGUMENT, "alert"))?);
    }
    if let Some(item) = map.get("dynamics") {
        state = state.with_dynamics(parse_dynamics(item, &join_path(STATE_ARGUMENT, "dynamics"))?);
    }
    if let Some(item) = map.get("signaling") {
        state =
            state.with_signaling(parse_signaling(item, &join_path(STATE_ARGUMENT, "signaling"))?);
    }
    state.validate().map_err(ToolFailure::hue)?;
    Ok(state)
}

fn parse_grouped_light_state(value: &Value) -> Result<GroupedLightState, ToolFailure> {
    let map = nested_object(value, STATE_ARGUMENT)?;
    reject_unknown_fields(map, GROUPED_LIGHT_STATE_FIELDS, STATE_ARGUMENT)?;
    let mut state = GroupedLightState::new();
    if let Some(item) = map.get("on") {
        state = state.with_on(parse_on(item, &join_path(STATE_ARGUMENT, "on"))?);
    }
    if let Some(item) = map.get("dimming") {
        state = state.with_dimming(parse_dimming(item, &join_path(STATE_ARGUMENT, "dimming"))?);
    }
    if let Some(item) = map.get("dimming_delta") {
        state = state.with_dimming_delta(parse_dimming_delta(
            item,
            &join_path(STATE_ARGUMENT, "dimming_delta"),
        )?);
    }
    if let Some(item) = map.get("color") {
        state = state.with_color(parse_color(item, &join_path(STATE_ARGUMENT, "color"))?);
    }
    if let Some(item) = map.get("color_temperature") {
        state = state.with_color_temperature(parse_color_temperature(
            item,
            &join_path(STATE_ARGUMENT, "color_temperature"),
        )?);
    }
    if let Some(item) = map.get("alert") {
        state = state.with_alert(parse_alert(item, &join_path(STATE_ARGUMENT, "alert"))?);
    }
    if let Some(item) = map.get("dynamics") {
        state = state.with_dynamics(parse_dynamics(item, &join_path(STATE_ARGUMENT, "dynamics"))?);
    }
    if let Some(item) = map.get("signaling") {
        state =
            state.with_signaling(parse_signaling(item, &join_path(STATE_ARGUMENT, "signaling"))?);
    }
    state.validate().map_err(ToolFailure::hue)?;
    Ok(state)
}

fn parse_scene_recall(value: &Value) -> Result<SceneRecall, ToolFailure> {
    let map = nested_object(value, RECALL_ARGUMENT)?;
    reject_unknown_fields(map, &["action", "duration", "dimming"], RECALL_ARGUMENT)?;
    let action = as_variant(
        required_field(map, "action", RECALL_ARGUMENT)?,
        &join_path(RECALL_ARGUMENT, "action"),
        RECALL_ACTION_VARIANTS,
    )?;
    let mut recall = SceneRecall::new(action);
    if let Some(duration) = map.get("duration") {
        recall = recall.with_duration(as_u32(
            duration,
            &join_path(RECALL_ARGUMENT, "duration"),
        )?);
    }
    if let Some(dimming) = map.get("dimming") {
        recall = recall.with_dimming(parse_dimming(
            dimming,
            &join_path(RECALL_ARGUMENT, "dimming"),
        )?);
    }
    recall.validate().map_err(ToolFailure::hue)?;
    Ok(recall)
}

fn parse_on(value: &Value, path: &str) -> Result<bool, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["on"], path)?;
    as_bool(required_field(map, "on", path)?, &join_path(path, "on"))
}

fn parse_dimming(value: &Value, path: &str) -> Result<DimmingState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["brightness"], path)?;
    let brightness = as_f64(
        required_field(map, "brightness", path)?,
        &join_path(path, "brightness"),
    )?;
    DimmingState::new(brightness).map_err(ToolFailure::hue)
}

fn parse_dimming_delta(value: &Value, path: &str) -> Result<DimmingDelta, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["action", "brightness_delta"], path)?;
    let action = as_variant(
        required_field(map, "action", path)?,
        &join_path(path, "action"),
        DELTA_ACTION_VARIANTS,
    )?;
    let mut delta = DimmingDelta::new(action);
    if let Some(item) = map.get("brightness_delta") {
        let amount = as_f64(item, &join_path(path, "brightness_delta"))?;
        delta = delta
            .with_brightness_delta(amount)
            .map_err(ToolFailure::hue)?;
    }
    Ok(delta)
}

fn parse_xy(value: &Value, path: &str) -> Result<XyColor, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["x", "y"], path)?;
    let x = as_f64(required_field(map, "x", path)?, &join_path(path, "x"))?;
    let y = as_f64(required_field(map, "y", path)?, &join_path(path, "y"))?;
    XyColor::new(x, y).map_err(ToolFailure::hue)
}

fn parse_color(value: &Value, path: &str) -> Result<ColorState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["xy"], path)?;
    let xy = parse_xy(required_field(map, "xy", path)?, &join_path(path, "xy"))?;
    Ok(ColorState::new(xy))
}

fn parse_color_temperature(value: &Value, path: &str) -> Result<ColorTemperatureState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["mirek"], path)?;
    let mirek = as_u16(required_field(map, "mirek", path)?, &join_path(path, "mirek"))?;
    ColorTemperatureState::new(mirek).map_err(ToolFailure::hue)
}

fn parse_gradient_point(value: &Value, path: &str) -> Result<GradientPoint, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["color"], path)?;
    let color = parse_color(
        required_field(map, "color", path)?,
        &join_path(path, "color"),
    )?;
    Ok(GradientPoint::new(color))
}

fn parse_gradient(value: &Value, path: &str) -> Result<GradientState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["points", "mode"], path)?;
    let points_path = join_path(path, "points");
    let items = as_array(required_field(map, "points", path)?, &points_path)?;
    let mut points = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        points.push(parse_gradient_point(
            item,
            &join_path(&points_path, &index.to_string()),
        )?);
    }
    let mut gradient = GradientState::new(points).map_err(ToolFailure::hue)?;
    if let Some(mode) = map.get("mode") {
        let mode = as_variant(
            mode,
            &join_path(path, "mode"),
            GRADIENT_MODE_VARIANTS,
        )?;
        gradient = gradient.with_mode(mode);
    }
    Ok(gradient)
}

fn parse_effects(value: &Value, path: &str) -> Result<EffectsState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["effect"], path)?;
    let effect = as_variant(
        required_field(map, "effect", path)?,
        &join_path(path, "effect"),
        EFFECT_VARIANTS,
    )?;
    Ok(EffectsState::new(effect))
}

fn parse_alert(value: &Value, path: &str) -> Result<AlertState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["action"], path)?;
    let action = as_variant(
        required_field(map, "action", path)?,
        &join_path(path, "action"),
        ALERT_ACTION_VARIANTS,
    )?;
    Ok(AlertState::new(action))
}

fn parse_dynamics(value: &Value, path: &str) -> Result<DynamicsState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["duration", "speed"], path)?;
    let mut dynamics = DynamicsState::new();
    if let Some(item) = map.get("duration") {
        dynamics = dynamics.with_duration(as_u32(item, &join_path(path, "duration"))?);
    }
    if let Some(item) = map.get("speed") {
        let speed = as_f64(item, &join_path(path, "speed"))?;
        dynamics = dynamics.with_speed(speed).map_err(ToolFailure::hue)?;
    }
    dynamics.validate().map_err(ToolFailure::hue)?;
    Ok(dynamics)
}

fn parse_signaling(value: &Value, path: &str) -> Result<SignalingState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["signal", "duration", "color"], path)?;
    let signal = as_variant(
        required_field(map, "signal", path)?,
        &join_path(path, "signal"),
        SIGNAL_VARIANTS,
    )?;
    let mut signaling = SignalingState::new(signal);
    if let Some(item) = map.get("duration") {
        let duration = as_u32(item, &join_path(path, "duration"))?;
        signaling = signaling
            .with_duration(duration)
            .map_err(ToolFailure::hue)?;
    }
    if let Some(item) = map.get("color") {
        let color_path = join_path(path, "color");
        let items = as_array(item, &color_path)?;
        let mut colors = Vec::with_capacity(items.len());
        for (index, entry) in items.iter().enumerate() {
            colors.push(parse_color(entry, &format!("{color_path}.{index}"))?);
        }
        signaling = signaling.with_colors(colors).map_err(ToolFailure::hue)?;
    }
    Ok(signaling)
}
