use std::collections::BTreeSet;

use libhue::state::{
    AlertState, ColorState, ColorTemperatureState, DimmingDelta, DimmingState, DynamicsState,
    EffectsState, GradientPoint, GradientState, SignalingState, XyColor,
};
use libhue::{GroupedLightState, LightState, ResourceId, ResourceType, SceneRecall};
use serde::Serialize;
use serde_json::{Value, json};

use crate::arguments::{
    as_array, as_bool, as_f64, as_string, as_u16, as_u32, as_variant, id_field, join_path,
    nested_object, object, reject_unknown_fields, required_field,
};
use crate::backend::{
    BrightnessAdjustment, HueBackend, HueWriteResult, SceneRecallResult, TargetKind,
    TargetSelector, TargetState, TargetWrite, TargetWriteResult, WritePath,
};
use crate::outcome::{ToolFailure, serialize_payload};
use crate::schema::{
    ALERT_ACTION_VARIANTS, DELTA_ACTION_VARIANTS, EFFECT_VARIANTS, GRADIENT_MODE_VARIANTS,
    HUE_ADJUST_TOOL, HUE_SET_TOOL, MAX_SET_TARGETS, RECALL_ACTION_VARIANTS, RECALL_SCENE_TOOL,
    SET_GROUP_TOOL, SET_LIGHT_TOOL, SIGNAL_VARIANTS, TARGET_KIND_VARIANTS,
};

const STATE_ARGUMENT: &str = "state";
const RECALL_ARGUMENT: &str = "recall";
const TARGETS_ARGUMENT: &str = "targets";
const TARGET_ARGUMENT: &str = "target";
const DURATION_ARGUMENT: &str = "duration";
const FACTOR_ARGUMENT: &str = "factor";
const BRIGHTNESS_DELTA_ARGUMENT: &str = "brightness_delta";
const INCLUDE_OFF_ARGUMENT: &str = "include_off";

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
    verified: bool,
    results: Vec<Value>,
}

#[derive(Serialize)]
struct SetTargetResultPayload<'a> {
    resource_id: &'a ResourceId,
    resource_type: ResourceType,
    path: WritePath,
    state: &'a TargetState,
    verified: bool,
    observed: &'a Value,
}

#[derive(Serialize)]
struct SetTargetsPayload<'a> {
    results: Vec<SetTargetResultPayload<'a>>,
}

#[derive(Serialize)]
struct AdjustTargetsPayload {
    results: Vec<Value>,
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
        HUE_SET_TOOL => Some(set_targets(backend, arguments)),
        HUE_ADJUST_TOOL => Some(adjust_brightness(backend, arguments)),
        _ => None,
    }
}

fn set_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT], "")?;
    let id = id_field(map)?;
    let state = parse_light_state(required_field(map, STATE_ARGUMENT, "")?, STATE_ARGUMENT)?;
    let result = backend.set_light(&id, &state).map_err(ToolFailure::hue)?;
    write_payload(&result)
}

fn set_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT], "")?;
    let id = id_field(map)?;
    let state = parse_grouped_light_state(
        required_field(map, STATE_ARGUMENT, "")?,
        STATE_ARGUMENT,
    )?;
    let result = backend.set_group(&id, &state).map_err(ToolFailure::hue)?;
    write_payload(&result)
}

fn set_targets(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[TARGETS_ARGUMENT, DURATION_ARGUMENT], "")?;
    let target_values = as_array(
        required_field(map, TARGETS_ARGUMENT, "")?,
        TARGETS_ARGUMENT,
    )?;
    if target_values.is_empty() {
        return Err(ToolFailure::validation(
            "targets must contain at least one target",
        ));
    }
    if target_values.len() > MAX_SET_TARGETS {
        return Err(ToolFailure::validation(format!(
            "targets must contain at most {MAX_SET_TARGETS} targets"
        )));
    }
    let duration_provided = map.contains_key(DURATION_ARGUMENT);
    let duration = match map.get(DURATION_ARGUMENT) {
        Some(item) => as_u32(item, DURATION_ARGUMENT)?,
        None => 0,
    };
    let mut seen = BTreeSet::new();
    let mut writes = Vec::with_capacity(target_values.len());
    for (index, value) in target_values.iter().enumerate() {
        let entry_path = format!("{TARGETS_ARGUMENT}.{index}");
        let entry = nested_object(value, &entry_path)?;
        reject_unknown_fields(entry, &[TARGET_ARGUMENT, STATE_ARGUMENT], &entry_path)?;
        let target_path = join_path(&entry_path, TARGET_ARGUMENT);
        let selector = parse_target_selector(
            required_field(entry, TARGET_ARGUMENT, &entry_path)?,
            &target_path,
        )?;
        if !seen.insert(selector_key(&selector)) {
            return Err(ToolFailure::validation(format!(
                "duplicate target: {target_path}"
            )));
        }
        let state_path = join_path(&entry_path, STATE_ARGUMENT);
        let mut state = parse_light_state(
            required_field(entry, STATE_ARGUMENT, &entry_path)?,
            &state_path,
        )?;
        if state.dynamics().is_some() {
            if duration_provided {
                return Err(ToolFailure::validation(format!(
                    "duration and {state_path}.dynamics are mutually exclusive"
                )));
            }
        } else {
            state = state.with_dynamics(DynamicsState::new().with_duration(duration));
        }
        writes.push(TargetWrite::new(selector, state));
    }
    let results = backend.set_targets(&writes).map_err(ToolFailure::hue)?;
    set_targets_payload(&results)
}

fn adjust_brightness(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            TARGETS_ARGUMENT,
            FACTOR_ARGUMENT,
            BRIGHTNESS_DELTA_ARGUMENT,
            DURATION_ARGUMENT,
            INCLUDE_OFF_ARGUMENT,
        ],
        "",
    )?;
    let target_values = as_array(
        required_field(map, TARGETS_ARGUMENT, "")?,
        TARGETS_ARGUMENT,
    )?;
    if target_values.is_empty() {
        return Err(ToolFailure::validation(
            "targets must contain at least one target",
        ));
    }
    if target_values.len() > MAX_SET_TARGETS {
        return Err(ToolFailure::validation(format!(
            "targets must contain at most {MAX_SET_TARGETS} targets"
        )));
    }
    let factor = match map.get(FACTOR_ARGUMENT) {
        Some(item) => Some(as_f64(item, FACTOR_ARGUMENT)?),
        None => None,
    };
    let brightness_delta = match map.get(BRIGHTNESS_DELTA_ARGUMENT) {
        Some(item) => Some(as_f64(item, BRIGHTNESS_DELTA_ARGUMENT)?),
        None => None,
    };
    let adjustment = match (factor, brightness_delta) {
        (Some(_), Some(_)) => {
            return Err(ToolFailure::validation(
                "factor and brightness_delta are mutually exclusive",
            ));
        }
        (None, None) => {
            return Err(ToolFailure::validation(
                "must set one of factor or brightness_delta",
            ));
        }
        (Some(factor), None) => {
            if factor < 0.0 {
                return Err(ToolFailure::validation(
                    "argument factor must not be negative",
                ));
            }
            BrightnessAdjustment::Factor(factor)
        }
        (None, Some(delta)) => BrightnessAdjustment::Delta(delta),
    };
    let duration = match map.get(DURATION_ARGUMENT) {
        Some(item) => as_u32(item, DURATION_ARGUMENT)?,
        None => 0,
    };
    let include_off = match map.get(INCLUDE_OFF_ARGUMENT) {
        Some(item) => as_bool(item, INCLUDE_OFF_ARGUMENT)?,
        None => false,
    };
    let mut seen = BTreeSet::new();
    let mut targets = Vec::with_capacity(target_values.len());
    for (index, value) in target_values.iter().enumerate() {
        let path = format!("{TARGETS_ARGUMENT}.{index}");
        let selector = parse_target_selector(value, &path)?;
        if !seen.insert(selector_key(&selector)) {
            return Err(ToolFailure::validation(format!(
                "duplicate target: {path}"
            )));
        }
        targets.push(selector);
    }
    let results = backend
        .adjust_brightness(&targets, adjustment, duration, include_off)
        .map_err(ToolFailure::hue)?;
    adjust_payload(&results)
}

fn adjust_payload(results: &[TargetWriteResult]) -> Result<Value, ToolFailure> {
    let failed = results
        .iter()
        .filter(|result| !result.skipped() && !result.verified())
        .count();
    if failed == 0 {
        let entries = results
            .iter()
            .map(|result| {
                if result.skipped() {
                    json!({
                        "resource_id": result.resource_id(),
                        "resource_type": result.resource_type(),
                        "path": result.path(),
                        "skipped": true,
                        "observed": result.observed(),
                    })
                } else {
                    json!({
                        "resource_id": result.resource_id(),
                        "resource_type": result.resource_type(),
                        "path": result.path(),
                        "skipped": false,
                        "state": result.state(),
                        "verified": result.verified(),
                        "observed": result.observed(),
                    })
                }
            })
            .collect();
        return serialize_payload(&AdjustTargetsPayload { results: entries });
    }
    let mut failure_results = Vec::with_capacity(results.len());
    let mut diagnostics = Vec::new();
    for result in results {
        let mut value = json!({
            "resource_id": result.resource_id(),
            "resource_type": result.resource_type(),
            "path": result.path().as_str(),
            "skipped": result.skipped(),
            "observed": result.observed(),
        });
        if !result.skipped() {
            if let Some(map) = value.as_object_mut() {
                map.insert("verified".to_owned(), json!(result.verified()));
            }
            if let Some(error) = result.error() {
                if let Some(map) = value.as_object_mut() {
                    map.insert(
                        "error".to_owned(),
                        json!({
                            "category": error.category().as_str(),
                            "message": error.context(),
                        }),
                    );
                }
            }
            if !result.verified() {
                diagnostics.extend(result.diagnostics().iter().cloned());
            }
        }
        failure_results.push(value);
    }
    let first_error = results
        .iter()
        .filter(|result| !result.skipped())
        .find_map(|result| result.error());
    let (category, message) = match first_error {
        Some(error) => (
            error.category().as_str(),
            format!(
                "hue_adjust write failed for {failed} of {} targets: {}",
                results.len(),
                error.context()
            ),
        ),
        None => (
            "unconfirmed",
            format!(
                "hue_adjust write was not confirmed for {failed} of {} targets",
                results.len()
            ),
        ),
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        diagnostics,
    ))
}

fn selector_key(selector: &TargetSelector) -> String {
    let kind = selector.kind().map(TargetKind::as_str).unwrap_or("*");
    match (selector.id(), selector.name()) {
        (Some(id), _) => format!("id:{kind}:{}", id.as_str()),
        (_, Some(name)) => format!("name:{kind}:{}", name.to_lowercase()),
        (None, None) => String::new(),
    }
}

fn parse_target_selector(value: &Value, path: &str) -> Result<TargetSelector, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["id", "name", "kind"], path)?;
    let kind = match map.get("kind") {
        Some(item) => Some(as_variant(
            item,
            &join_path(path, "kind"),
            TARGET_KIND_VARIANTS,
        )?),
        None => None,
    };
    let has_id = map.contains_key("id");
    let has_name = map.contains_key("name");
    if has_id == has_name {
        return Err(ToolFailure::validation(format!(
            "argument {path} must set exactly one of id or name"
        )));
    }
    if has_id {
        let id_path = join_path(path, "id");
        let text = as_string(required_field(map, "id", path)?, &id_path)?;
        let id = ResourceId::parse(text).map_err(|error| {
            ToolFailure::validation(format!(
                "invalid argument {id_path}: {}",
                error.context()
            ))
        })?;
        Ok(TargetSelector::from_id(id, kind))
    } else {
        let name_path = join_path(path, "name");
        let text = as_string(required_field(map, "name", path)?, &name_path)?;
        if text.is_empty() {
            return Err(ToolFailure::validation(format!(
                "argument {name_path} must not be empty"
            )));
        }
        Ok(TargetSelector::from_name(text, kind))
    }
}

fn set_targets_payload(results: &[TargetWriteResult]) -> Result<Value, ToolFailure> {
    if results.iter().all(TargetWriteResult::verified) {
        let payload = SetTargetsPayload {
            results: results
                .iter()
                .map(|result| SetTargetResultPayload {
                    resource_id: result.resource_id(),
                    resource_type: result.resource_type(),
                    path: result.path(),
                    state: result.state(),
                    verified: result.verified(),
                    observed: result.observed(),
                })
                .collect(),
        };
        return serialize_payload(&payload);
    }
    let failed = results.iter().filter(|result| !result.verified()).count();
    let mut failure_results = Vec::with_capacity(results.len());
    let mut diagnostics = Vec::new();
    for result in results {
        let mut value = json!({
            "resource_id": result.resource_id(),
            "resource_type": result.resource_type(),
            "path": result.path().as_str(),
            "verified": result.verified(),
            "observed": result.observed(),
        });
        if let Some(error) = result.error() {
            if let Some(map) = value.as_object_mut() {
                map.insert(
                    "error".to_owned(),
                    json!({
                        "category": error.category().as_str(),
                        "message": error.context(),
                    }),
                );
            }
        }
        if !result.verified() {
            diagnostics.extend(result.diagnostics().iter().cloned());
        }
        failure_results.push(value);
    }
    let first_error = results.iter().find_map(|result| result.error());
    let (category, message) = match first_error {
        Some(error) => (
            error.category().as_str(),
            format!(
                "hue_set write failed for {failed} of {} targets: {}",
                results.len(),
                error.context()
            ),
        ),
        None => (
            "unconfirmed",
            format!(
                "hue_set write was not confirmed for {failed} of {} targets",
                results.len()
            ),
        ),
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        diagnostics,
    ))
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
    recall_payload(&result)
}

fn recall_payload(result: &SceneRecallResult) -> Result<Value, ToolFailure> {
    if result.verified() {
        let results = result
            .lights()
            .iter()
            .map(|light| {
                json!({
                    "resource_id": light.resource_id(),
                    "verified": light.verified(),
                    "observed": light.observed(),
                })
            })
            .collect();
        return serialize_payload(&SceneRecallPayload {
            resource_id: result.resource_id(),
            resource_type: result.resource_type(),
            recall: result.recall(),
            verified: true,
            results,
        });
    }
    let failed = result
        .lights()
        .iter()
        .filter(|light| !light.verified())
        .count();
    let mut failure_results = Vec::with_capacity(result.lights().len());
    for light in result.lights() {
        let mut value = json!({
            "resource_id": light.resource_id(),
            "verified": light.verified(),
            "observed": light.observed(),
        });
        if let Some(error) = light.error() {
            if let Some(map) = value.as_object_mut() {
                map.insert(
                    "error".to_owned(),
                    json!({
                        "category": error.category().as_str(),
                        "message": error.context(),
                    }),
                );
            }
        }
        failure_results.push(value);
    }
    let first_error = result.lights().iter().find_map(|light| light.error());
    let (category, message) = match first_error {
        Some(error) => (
            error.category().as_str(),
            format!(
                "scene {} recall failed for {failed} of {} lights: {}",
                result.resource_id(),
                result.lights().len(),
                error.context()
            ),
        ),
        None => (
            "unconfirmed",
            format!(
                "scene {} recall was not confirmed for {failed} of {} lights",
                result.resource_id(),
                result.lights().len()
            ),
        ),
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        result.diagnostics().to_vec(),
    ))
}

fn parse_light_state(value: &Value, path: &str) -> Result<LightState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, LIGHT_STATE_FIELDS, path)?;
    let mut state = LightState::new();
    if let Some(item) = map.get("on") {
        state = state.with_on(parse_on(item, &join_path(path, "on"))?);
    }
    if let Some(item) = map.get("dimming") {
        state = state.with_dimming(parse_dimming(item, &join_path(path, "dimming"))?);
    }
    if let Some(item) = map.get("dimming_delta") {
        state = state.with_dimming_delta(parse_dimming_delta(
            item,
            &join_path(path, "dimming_delta"),
        )?);
    }
    if let Some(item) = map.get("color") {
        state = state.with_color(parse_color(item, &join_path(path, "color"))?);
    }
    if let Some(item) = map.get("color_temperature") {
        state = state.with_color_temperature(parse_color_temperature(
            item,
            &join_path(path, "color_temperature"),
        )?);
    }
    if let Some(item) = map.get("gradient") {
        state = state.with_gradient(parse_gradient(item, &join_path(path, "gradient"))?);
    }
    if let Some(item) = map.get("effects") {
        state = state.with_effects(parse_effects(item, &join_path(path, "effects"))?);
    }
    if let Some(item) = map.get("alert") {
        state = state.with_alert(parse_alert(item, &join_path(path, "alert"))?);
    }
    if let Some(item) = map.get("dynamics") {
        state = state.with_dynamics(parse_dynamics(item, &join_path(path, "dynamics"))?);
    }
    if let Some(item) = map.get("signaling") {
        state =
            state.with_signaling(parse_signaling(item, &join_path(path, "signaling"))?);
    }
    state.validate().map_err(ToolFailure::hue)?;
    Ok(state)
}

fn parse_grouped_light_state(value: &Value, path: &str) -> Result<GroupedLightState, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, GROUPED_LIGHT_STATE_FIELDS, path)?;
    let mut state = GroupedLightState::new();
    if let Some(item) = map.get("on") {
        state = state.with_on(parse_on(item, &join_path(path, "on"))?);
    }
    if let Some(item) = map.get("dimming") {
        state = state.with_dimming(parse_dimming(item, &join_path(path, "dimming"))?);
    }
    if let Some(item) = map.get("dimming_delta") {
        state = state.with_dimming_delta(parse_dimming_delta(
            item,
            &join_path(path, "dimming_delta"),
        )?);
    }
    if let Some(item) = map.get("color") {
        state = state.with_color(parse_color(item, &join_path(path, "color"))?);
    }
    if let Some(item) = map.get("color_temperature") {
        state = state.with_color_temperature(parse_color_temperature(
            item,
            &join_path(path, "color_temperature"),
        )?);
    }
    if let Some(item) = map.get("alert") {
        state = state.with_alert(parse_alert(item, &join_path(path, "alert"))?);
    }
    if let Some(item) = map.get("dynamics") {
        state = state.with_dynamics(parse_dynamics(item, &join_path(path, "dynamics"))?);
    }
    if let Some(item) = map.get("signaling") {
        state =
            state.with_signaling(parse_signaling(item, &join_path(path, "signaling"))?);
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
