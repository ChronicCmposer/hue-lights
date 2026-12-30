use std::collections::BTreeSet;

use libhue::state::{
    AlertState, ColorState, ColorTemperatureState, DimmingDelta, DimmingState, DynamicsState,
    EffectsState, GradientPoint, GradientState, SignalingState, XyColor,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, ErrorCategory, GroupCreate, GroupKind,
    GroupMetadataInput, GroupUpdate, GroupedLightState, LightState, ResourceId,
    ResourceIdentifier, RoomArchetype, SceneCreate, SceneRecall, SmartSceneCreate, SmartSceneUpdate,
};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};

use crate::arguments::{
    as_array, as_bool, as_f64, as_string, as_u16, as_u32, as_variant, id_field, join_path,
    nested_object, object, optional_request_id, reject_unknown_fields, required_field,
};
use crate::backend::{
    BrightnessAdjustment, DEFAULT_VERIFY_POLL_MS, GroupCreateRequest, GroupMemberKind,
    GroupMemberSelector, GroupMembershipResult, GroupMembershipTarget, GroupSelector, HueBackend,
    HueWriteResult, MAX_VERIFY_MAX_MS, MAX_VERIFY_POLL_MS, SceneRecallResult, TargetKind,
    TargetSelector, TargetWrite, TargetWriteResult, Verification, WriteStatus,
};
use crate::outcome::ToolFailure;
use crate::schema::{
    ALERT_ACTION_VARIANTS, CREATE_BEHAVIOR_INSTANCE_TOOL, CREATE_GROUP_TOOL, CREATE_SCENE_TOOL,
    CREATE_SMART_SCENE_TOOL, DELTA_ACTION_VARIANTS, DELETE_BEHAVIOR_INSTANCE_TOOL,
    DELETE_GROUP_TOOL, DELETE_SCENE_TOOL, DELETE_SMART_SCENE_TOOL, EFFECT_VARIANTS,
    GRADIENT_MODE_VARIANTS, GROUP_KIND_VARIANTS, GROUP_MEMBER_KIND_VARIANTS, HUE_ADJUST_TOOL,
    HUE_SET_TOOL, MAX_GROUP_MEMBERS, MAX_SET_TARGETS, RECALL_ACTION_VARIANTS, RECALL_SCENE_TOOL,
    SET_GROUP_MEMBERS_TOOL, SET_GROUP_TOOL, SET_LIGHT_TOOL, SIGNAL_VARIANTS,
    TARGET_KIND_VARIANTS, UPDATE_BEHAVIOR_INSTANCE_TOOL, UPDATE_GROUP_TOOL,
    UPDATE_SMART_SCENE_TOOL,
};

const STATE_ARGUMENT: &str = "state";
const RECALL_ARGUMENT: &str = "recall";
const TARGETS_ARGUMENT: &str = "targets";
const TARGET_ARGUMENT: &str = "target";
const DURATION_ARGUMENT: &str = "duration";
const FACTOR_ARGUMENT: &str = "factor";
const BRIGHTNESS_DELTA_ARGUMENT: &str = "brightness_delta";
const INCLUDE_OFF_ARGUMENT: &str = "include_off";
const GROUP_ARGUMENT: &str = "group";
const METADATA_ARGUMENT: &str = "metadata";
const ADD_ARGUMENT: &str = "add";
const REMOVE_ARGUMENT: &str = "remove";
const KIND_ARGUMENT: &str = "kind";
const ALLOW_EMPTY_ARGUMENT: &str = "allow_empty";
const ALLOW_ROOM_REASSIGN_ARGUMENT: &str = "allow_room_reassign";
const FORCE_ARGUMENT: &str = "force";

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

const SMART_SCENE_CREATE_FIELDS: &[&str] = &[
    "metadata",
    "group",
    "week_timeslots",
    "transition_duration",
    "recall",
];
const SMART_SCENE_UPDATE_FIELDS: &[&str] = &[
    "metadata",
    "week_timeslots",
    "transition_duration",
    "recall",
];
const BEHAVIOR_INSTANCE_CREATE_FIELDS: &[&str] = &[
    "script_id",
    "enabled",
    "configuration",
    "metadata",
];
const BEHAVIOR_INSTANCE_UPDATE_FIELDS: &[&str] = &["enabled", "configuration", "metadata"];
const SCENE_CREATE_FIELDS: &[&str] = &[
    "metadata",
    "group",
    "actions",
    "speed",
    "auto_dynamic",
];

fn insert_string_list(map: &mut Map<String, Value>, key: &str, values: &[String]) {
    map.insert(
        key.to_owned(),
        Value::Array(values.iter().cloned().map(Value::String).collect()),
    );
}

fn extend_diagnostics(into: &mut Vec<String>, items: &[String]) {
    for item in items {
        if !into.contains(item) {
            into.push(item.clone());
        }
    }
}

fn target_result_failed(result: &TargetWriteResult) -> bool {
    !result.skipped() && (result.error().is_some() || result.status().is_failure())
}

fn scene_light_failed(light: &crate::backend::SceneLightResult) -> bool {
    light.error().is_some() || light.status().is_failure()
}

fn failure_category(
    error_categories: impl Iterator<Item = &'static str>,
    statuses: impl Iterator<Item = WriteStatus>,
) -> &'static str {
    let mut error_category = None;
    for category in error_categories {
        if category == ErrorCategory::Rejected.as_str() {
            return "rejected";
        }
        if error_category.is_none() {
            error_category = Some(category);
        }
    }
    if let Some(category) = error_category {
        return category;
    }
    let mut status_category = None;
    for status in statuses {
        let Some(category) = status.failure_category() else {
            continue;
        };
        if category == ErrorCategory::Rejected.as_str() {
            return "rejected";
        }
        if status_category.is_none() {
            status_category = Some(category);
        }
    }
    status_category.unwrap_or("unconfirmed")
}

fn aggregate_status(results: &[TargetWriteResult]) -> WriteStatus {
    let active: Vec<&TargetWriteResult> = results.iter().filter(|item| !item.skipped()).collect();
    let verified = active.iter().filter(|item| item.verified()).count();
    if verified == active.len() {
        WriteStatus::AppliedVerified
    } else if verified == 0 {
        WriteStatus::AppliedUnverified
    } else {
        WriteStatus::Partial
    }
}

fn target_result_json(result: &TargetWriteResult, include_state: bool) -> Value {
    let mut map = Map::new();
    map.insert(
        "resource_id".to_owned(),
        json!(result.resource_id().as_str()),
    );
    map.insert(
        "resource_type".to_owned(),
        json!(result.resource_type().as_str()),
    );
    map.insert("path".to_owned(), json!(result.path().as_str()));
    map.insert("skipped".to_owned(), json!(result.skipped()));
    if !result.skipped() {
        map.insert("status".to_owned(), json!(result.status().as_str()));
        map.insert("reason".to_owned(), json!(result.reason().as_str()));
        if include_state {
            if let Ok(state) = serde_json::to_value(result.state()) {
                map.insert("state".to_owned(), state);
            }
        }
        map.insert("verified".to_owned(), json!(result.verified()));
    }
    map.insert("observed".to_owned(), result.observed().clone());
    map.insert("pre_state".to_owned(), result.pre_state().clone());
    map.insert("expected".to_owned(), result.expected().clone());
    map.insert("post_state".to_owned(), result.post_state().clone());
    insert_string_list(&mut map, "changed_fields", result.changed_fields());
    insert_string_list(
        &mut map,
        "affected_light_ids",
        result.affected_light_ids(),
    );
    insert_string_list(&mut map, "skipped_light_ids", result.skipped_light_ids());
    if let Some(written_at) = result.written_at() {
        map.insert("written_at".to_owned(), json!(written_at));
    }
    if !result.skipped() {
        map.insert(
            "verification_attempts".to_owned(),
            json!(result.verification_attempts()),
        );
        if let Some(confirmed_at) = result.confirmed_at() {
            map.insert("confirmed_at".to_owned(), json!(confirmed_at));
        }
    }
    if let Some(error) = result.error() {
        let mut error_map = Map::new();
        error_map.insert(
            "category".to_owned(),
            Value::String(error.category().as_str().to_owned()),
        );
        error_map.insert(
            "message".to_owned(),
            Value::String(error.context().to_owned()),
        );
        if !error.diagnostics().is_empty() {
            error_map.insert(
                "diagnostics".to_owned(),
                json!(error.diagnostics()),
            );
        }
        map.insert("error".to_owned(), Value::Object(error_map));
    }
    Value::Object(map)
}

fn scene_light_json(light: &crate::backend::SceneLightResult) -> Value {
    let mut map = Map::new();
    map.insert(
        "resource_id".to_owned(),
        json!(light.resource_id().as_str()),
    );
    map.insert("verified".to_owned(), json!(light.verified()));
    map.insert("status".to_owned(), json!(light.status().as_str()));
    map.insert("reason".to_owned(), json!(light.reason().as_str()));
    map.insert("observed".to_owned(), light.observed().clone());
    if let Some(error) = light.error() {
        let mut error_map = Map::new();
        error_map.insert(
            "category".to_owned(),
            Value::String(error.category().as_str().to_owned()),
        );
        error_map.insert(
            "message".to_owned(),
            Value::String(error.context().to_owned()),
        );
        if !error.diagnostics().is_empty() {
            error_map.insert(
                "diagnostics".to_owned(),
                json!(error.diagnostics()),
            );
        }
        map.insert("error".to_owned(), Value::Object(error_map));
    }
    Value::Object(map)
}

fn aggregate_scene_status(lights: &[crate::backend::SceneLightResult]) -> WriteStatus {
    let verified = lights.iter().filter(|light| light.verified()).count();
    if verified == lights.len() {
        WriteStatus::AppliedVerified
    } else if verified == 0 {
        WriteStatus::AppliedUnverified
    } else {
        WriteStatus::Partial
    }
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
        CREATE_SMART_SCENE_TOOL => Some(create_smart_scene(backend, arguments)),
        UPDATE_SMART_SCENE_TOOL => Some(update_smart_scene(backend, arguments)),
        DELETE_SMART_SCENE_TOOL => Some(delete_smart_scene(backend, arguments)),
        CREATE_BEHAVIOR_INSTANCE_TOOL => Some(create_behavior_instance(backend, arguments)),
        UPDATE_BEHAVIOR_INSTANCE_TOOL => Some(update_behavior_instance(backend, arguments)),
        DELETE_BEHAVIOR_INSTANCE_TOOL => Some(delete_behavior_instance(backend, arguments)),
        CREATE_SCENE_TOOL => Some(create_scene(backend, arguments)),
        DELETE_SCENE_TOOL => Some(delete_scene(backend, arguments)),
        CREATE_GROUP_TOOL => Some(create_group(backend, arguments)),
        UPDATE_GROUP_TOOL => Some(update_group(backend, arguments)),
        DELETE_GROUP_TOOL => Some(delete_group(backend, arguments)),
        SET_GROUP_MEMBERS_TOOL => Some(set_group_members(backend, arguments)),
        HUE_SET_TOOL => Some(set_targets(backend, arguments)),
        HUE_ADJUST_TOOL => Some(adjust_brightness(backend, arguments)),
        _ => None,
    }
}

fn set_light(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT, "request_id", "verify"], "")?;
    let id = id_field(map)?;
    let state = parse_light_state(required_field(map, STATE_ARGUMENT, "")?, STATE_ARGUMENT)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .set_light_with_verification(&id, &state, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn set_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", STATE_ARGUMENT, "request_id", "verify"], "")?;
    let id = id_field(map)?;
    let state = parse_grouped_light_state(
        required_field(map, STATE_ARGUMENT, "")?,
        STATE_ARGUMENT,
    )?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .set_group_with_verification(&id, &state, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

pub(crate) fn parse_target_writes_argument(
    map: &Map<String, Value>,
) -> Result<Vec<TargetWrite>, ToolFailure> {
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
            state.validate().map_err(ToolFailure::hue)?;
        }
        writes.push(TargetWrite::new(selector, state));
    }
    Ok(writes)
}

fn set_targets(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[TARGETS_ARGUMENT, DURATION_ARGUMENT, "request_id", "verify"],
        "",
    )?;
    let request_id = optional_request_id(map)?;
    let writes = parse_target_writes_argument(map)?;
    let verification = parse_verification(map)?;
    let results = backend
        .set_targets_with_verification(&writes, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    set_targets_payload(&results, request_id)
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
            "request_id",
            "verify",
        ],
        "",
    )?;
    let request_id = optional_request_id(map)?;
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
    DynamicsState::new()
        .with_duration(duration)
        .validate()
        .map_err(ToolFailure::hue)?;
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
    let verification = parse_verification(map)?;
    let results = backend
        .adjust_brightness_with_verification(
            &targets,
            adjustment,
            duration,
            include_off,
            verification,
        )
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    adjust_payload(&results, request_id)
}

fn adjust_payload(
    results: &[TargetWriteResult],
    request_id: Option<String>,
) -> Result<Value, ToolFailure> {
    let has_failure = results.iter().any(target_result_failed);
    if !has_failure {
        let entries: Vec<Value> = results
            .iter()
            .map(|result| target_result_json(result, true))
            .collect();
        let verified = results
            .iter()
            .filter(|result| !result.skipped())
            .all(TargetWriteResult::verified);
        let mut map = Map::new();
        map.insert("results".to_owned(), Value::Array(entries));
        map.insert("verified".to_owned(), json!(verified));
        map.insert("status".to_owned(), json!(aggregate_status(results).as_str()));
        if !verified {
            let diagnostics: Vec<String> = results
                .iter()
                .filter(|result| !result.skipped() && !result.verified())
                .flat_map(|result| result.diagnostics().iter().cloned())
                .collect();
            if !diagnostics.is_empty() {
                map.insert("diagnostics".to_owned(), json!(diagnostics));
            }
        }
        if let Some(request_id) = request_id {
            map.insert("request_id".to_owned(), json!(request_id));
        }
        return Ok(Value::Object(map));
    }
    let mut failure_results = Vec::with_capacity(results.len());
    let mut diagnostics = Vec::new();
    for result in results {
        failure_results.push(target_result_json(result, false));
        if !result.skipped() && !result.verified() {
            extend_diagnostics(&mut diagnostics, result.diagnostics());
        }
        if !result.skipped() {
            if let Some(error) = result.error() {
                extend_diagnostics(&mut diagnostics, error.diagnostics());
            }
        }
    }
    let first_error = results
        .iter()
        .filter(|result| !result.skipped())
        .find_map(|result| result.error());
    let category = failure_category(
        results
            .iter()
            .filter(|result| !result.skipped())
            .filter_map(|result| result.error().map(|error| error.category().as_str())),
        results
            .iter()
            .filter(|result| !result.skipped())
            .map(|result| result.status()),
    );
    let failed = results
        .iter()
        .filter(|result| target_result_failed(result))
        .count();
    let message = match first_error {
        Some(error) => format!(
            "hue_adjust write failed for {failed} of {} targets: {}",
            results.len(),
            error.context()
        ),
        None if category == ErrorCategory::Rejected.as_str() => format!(
            "hue_adjust write failed for {failed} of {} targets: write rejected",
            results.len()
        ),
        None => format!(
            "hue_adjust write was not confirmed for {failed} of {} targets",
            results.len()
        ),
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        diagnostics,
    )
    .with_request_id(request_id))
}

fn selector_key(selector: &TargetSelector) -> String {
    let kind = selector.kind().map(TargetKind::as_str).unwrap_or("*");
    match (selector.id(), selector.name()) {
        (Some(id), _) => format!("id:{kind}:{}", id.as_str()),
        (_, Some(name)) => format!("name:{kind}:{}", name.to_lowercase()),
        (None, None) => String::new(),
    }
}

enum ParsedSelectorValue {
    Id(ResourceId),
    Name(String),
}

fn parse_selector_value(
    map: &Map<String, Value>,
    path: &str,
) -> Result<ParsedSelectorValue, ToolFailure> {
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
        Ok(ParsedSelectorValue::Id(id))
    } else {
        let name_path = join_path(path, "name");
        let text = as_string(required_field(map, "name", path)?, &name_path)?;
        if text.is_empty() {
            return Err(ToolFailure::validation(format!(
                "argument {name_path} must not be empty"
            )));
        }
        Ok(ParsedSelectorValue::Name(text.to_owned()))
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
    Ok(match parse_selector_value(map, path)? {
        ParsedSelectorValue::Id(id) => TargetSelector::from_id(id, kind),
        ParsedSelectorValue::Name(name) => TargetSelector::from_name(name, kind),
    })
}

fn parse_group_selector(value: &Value, path: &str) -> Result<GroupSelector, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["id", "name", "kind"], path)?;
    let kind = match map.get("kind") {
        Some(item) => Some(as_variant(
            item,
            &join_path(path, "kind"),
            GROUP_KIND_VARIANTS,
        )?),
        None => None,
    };
    Ok(match parse_selector_value(map, path)? {
        ParsedSelectorValue::Id(id) => GroupSelector::from_id(id, kind),
        ParsedSelectorValue::Name(name) => GroupSelector::from_name(name, kind),
    })
}

fn parse_group_member_selector(
    value: &Value,
    path: &str,
    allow_device: bool,
) -> Result<GroupMemberSelector, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["id", "name", "kind"], path)?;
    let kind_path = join_path(path, "kind");
    let kind = as_variant(
        required_field(map, "kind", path)?,
        &kind_path,
        GROUP_MEMBER_KIND_VARIANTS,
    )?;
    if !allow_device && kind == GroupMemberKind::Device {
        return Err(ToolFailure::validation(format!(
            "argument {kind_path} must be light for zone members"
        )));
    }
    Ok(match parse_selector_value(map, path)? {
        ParsedSelectorValue::Id(id) => GroupMemberSelector::from_id(id, kind),
        ParsedSelectorValue::Name(name) => GroupMemberSelector::from_name(name, kind),
    })
}

fn group_member_selector_key(selector: &GroupMemberSelector) -> String {
    let kind = selector.kind().as_str();
    match (selector.id(), selector.name()) {
        (Some(id), _) => format!("id:{kind}:{}", id.as_str()),
        (_, Some(name)) => format!("name:{kind}:{}", name.to_lowercase()),
        (None, None) => String::new(),
    }
}

fn group_selector_key(selector: &GroupSelector) -> String {
    let kind = selector.kind().map(GroupKind::as_str).unwrap_or("*");
    match (selector.id(), selector.name()) {
        (Some(id), _) => format!("id:{kind}:{}", id.as_str()),
        (_, Some(name)) => format!("name:{kind}:{}", name.to_lowercase()),
        (None, None) => String::new(),
    }
}

fn set_targets_payload(
    results: &[TargetWriteResult],
    request_id: Option<String>,
) -> Result<Value, ToolFailure> {
    let has_failure = results.iter().any(target_result_failed);
    if !has_failure {
        let entries: Vec<Value> = results
            .iter()
            .map(|result| target_result_json(result, true))
            .collect();
        let verified = results.iter().all(TargetWriteResult::verified);
        let mut map = Map::new();
        map.insert("results".to_owned(), Value::Array(entries));
        map.insert("verified".to_owned(), json!(verified));
        map.insert("status".to_owned(), json!(aggregate_status(results).as_str()));
        if !verified {
            let diagnostics: Vec<String> = results
                .iter()
                .filter(|result| !result.verified())
                .flat_map(|result| result.diagnostics().iter().cloned())
                .collect();
            if !diagnostics.is_empty() {
                map.insert("diagnostics".to_owned(), json!(diagnostics));
            }
        }
        if let Some(request_id) = request_id {
            map.insert("request_id".to_owned(), json!(request_id));
        }
        return Ok(Value::Object(map));
    }
    let mut failure_results = Vec::with_capacity(results.len());
    let mut diagnostics = Vec::new();
    for result in results {
        failure_results.push(target_result_json(result, false));
        if !result.verified() {
            extend_diagnostics(&mut diagnostics, result.diagnostics());
        }
        if let Some(error) = result.error() {
            extend_diagnostics(&mut diagnostics, error.diagnostics());
        }
    }
    let first_error = results.iter().find_map(|result| result.error());
    let category = failure_category(
        results
            .iter()
            .filter_map(|result| result.error().map(|error| error.category().as_str())),
        results.iter().map(|result| result.status()),
    );
    let failed = results.iter().filter(|result| target_result_failed(result)).count();
    let message = match first_error {
        Some(error) => format!(
            "hue_set write failed for {failed} of {} targets: {}",
            results.len(),
            error.context()
        ),
        None if category == ErrorCategory::Rejected.as_str() => format!(
            "hue_set write failed for {failed} of {} targets: write rejected",
            results.len()
        ),
        None => format!(
            "hue_set write was not confirmed for {failed} of {} targets",
            results.len()
        ),
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        diagnostics,
    )
    .with_request_id(request_id))
}

fn write_result_fields<S: Serialize>(
    result: &HueWriteResult<S>,
) -> Result<Map<String, Value>, ToolFailure> {
    let state = serde_json::to_value(result.state())
        .map_err(|_| ToolFailure::internal("failed to encode tool result"))?;
    let mut map = Map::new();
    map.insert("resource_id".to_owned(), json!(result.resource_id().as_str()));
    map.insert(
        "resource_type".to_owned(),
        json!(result.resource_type().as_str()),
    );
    map.insert("state".to_owned(), state);
    map.insert("verified".to_owned(), json!(result.verified()));
    map.insert("status".to_owned(), json!(result.status().as_str()));
    map.insert("reason".to_owned(), json!(result.reason().as_str()));
    map.insert("observed".to_owned(), result.observed().clone());
    map.insert("pre_state".to_owned(), result.pre_state().clone());
    map.insert("expected".to_owned(), result.expected().clone());
    map.insert("post_state".to_owned(), result.post_state().clone());
    insert_string_list(&mut map, "changed_fields", result.changed_fields());
    insert_string_list(
        &mut map,
        "affected_light_ids",
        result.affected_light_ids(),
    );
    insert_string_list(&mut map, "skipped_light_ids", result.skipped_light_ids());
    if let Some(written_at) = result.written_at() {
        map.insert("written_at".to_owned(), json!(written_at));
    }
    map.insert(
        "verification_attempts".to_owned(),
        serde_json::to_value(result.verification_attempts())
            .map_err(|_| ToolFailure::internal("failed to encode tool result"))?,
    );
    if let Some(confirmed_at) = result.confirmed_at() {
        map.insert("confirmed_at".to_owned(), json!(confirmed_at));
    }
    Ok(map)
}

fn write_payload<S: Serialize>(
    result: &HueWriteResult<S>,
    request_id: Option<String>,
) -> Result<Value, ToolFailure> {
    let mut map = write_result_fields(result)?;
    if (result.status().is_failure() || !result.verified())
        && !result.diagnostics().is_empty()
    {
        map.insert("diagnostics".to_owned(), json!(result.diagnostics()));
    }
    if result.status().is_failure() {
        let category = result.status().failure_category().unwrap_or("rejected");
        let message = format!(
            "write {} for {} {}",
            result.status().as_str(),
            result.resource_type().as_str(),
            result.resource_id().as_str()
        );
        return Err(ToolFailure::with_results(
            category,
            message,
            vec![Value::Object(map)],
            result.diagnostics().to_vec(),
        )
        .with_request_id(request_id));
    }
    if let Some(request_id) = request_id {
        map.insert("request_id".to_owned(), json!(request_id));
    }
    Ok(Value::Object(map))
}

fn recall_scene(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", RECALL_ARGUMENT, "request_id"], "")?;
    let id = id_field(map)?;
    let recall = parse_scene_recall(required_field(map, RECALL_ARGUMENT, "")?)?;
    let request_id = optional_request_id(map)?;
    let result = backend
        .recall_scene(&id, &recall)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    recall_payload(&result, request_id)
}

fn recall_payload(
    result: &SceneRecallResult,
    request_id: Option<String>,
) -> Result<Value, ToolFailure> {
    let has_failure = result.lights().iter().any(scene_light_failed);
    if !has_failure {
        let results: Vec<Value> = result.lights().iter().map(scene_light_json).collect();
        let mut map = Map::new();
        map.insert(
            "resource_id".to_owned(),
            json!(result.resource_id().as_str()),
        );
        map.insert(
            "resource_type".to_owned(),
            json!(result.resource_type().as_str()),
        );
        map.insert(
            "recall".to_owned(),
            serde_json::to_value(result.recall())
                .map_err(|_| ToolFailure::internal("failed to encode tool result"))?,
        );
        map.insert("verified".to_owned(), json!(result.verified()));
        map.insert(
            "status".to_owned(),
            json!(aggregate_scene_status(result.lights()).as_str()),
        );
        map.insert("results".to_owned(), Value::Array(results));
        if !result.verified() && !result.diagnostics().is_empty() {
            map.insert("diagnostics".to_owned(), json!(result.diagnostics()));
        }
        if let Some(request_id) = request_id {
            map.insert("request_id".to_owned(), json!(request_id));
        }
        return Ok(Value::Object(map));
    }
    let failed = result
        .lights()
        .iter()
        .filter(|light| !light.verified())
        .count();
    let mut failure_results = Vec::with_capacity(result.lights().len());
    let mut diagnostics = Vec::new();
    extend_diagnostics(&mut diagnostics, result.diagnostics());
    for light in result.lights() {
        failure_results.push(scene_light_json(light));
        if let Some(error) = light.error() {
            extend_diagnostics(&mut diagnostics, error.diagnostics());
        }
    }
    let first_error = result.lights().iter().find_map(|light| light.error());
    let category = failure_category(
        result
            .lights()
            .iter()
            .filter_map(|light| light.error().map(|error| error.category().as_str())),
        result.lights().iter().map(|light| light.status()),
    );
    let message = match first_error {
        Some(error) => format!(
            "scene {} recall failed for {failed} of {} lights: {}",
            result.resource_id(),
            result.lights().len(),
            error.context()
        ),
        None if category == ErrorCategory::Rejected.as_str() => format!(
            "scene {} recall failed for {failed} of {} lights: write rejected",
            result.resource_id(),
            result.lights().len()
        ),
        None => format!(
            "scene {} recall was not confirmed for {failed} of {} lights",
            result.resource_id(),
            result.lights().len()
        ),
    };
    Err(
        ToolFailure::with_results(
            category,
            message,
            failure_results,
            diagnostics,
        )
        .with_request_id(request_id),
    )
}

fn filter_request(map: &Map<String, Value>, fields: &[&str]) -> Value {
    let mut request = Map::new();
    for field in fields {
        if let Some(value) = map.get(*field) {
            request.insert((*field).to_owned(), value.clone());
        }
    }
    Value::Object(request)
}

fn parse_request<T: DeserializeOwned>(value: Value, label: &str) -> Result<T, ToolFailure> {
    serde_json::from_value(value)
        .map_err(|error| ToolFailure::validation(format!("invalid {label}: {error}")))
}

fn require_fields(map: &Map<String, Value>, fields: &[&str]) -> Result<(), ToolFailure> {
    for field in fields {
        required_field(map, field, "")?;
    }
    Ok(())
}

fn create_smart_scene(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            "metadata",
            "group",
            "week_timeslots",
            "transition_duration",
            "recall",
            "request_id",
            "verify",
        ],
        "",
    )?;
    require_fields(map, &["metadata", "group", "week_timeslots"])?;
    let request: SmartSceneCreate = parse_request(
        filter_request(map, SMART_SCENE_CREATE_FIELDS),
        "smart scene create request",
    )?;
    request.validate().map_err(ToolFailure::hue)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .create_smart_scene_with_verification(&request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn update_smart_scene(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            "id",
            "metadata",
            "week_timeslots",
            "transition_duration",
            "recall",
            "request_id",
            "verify",
        ],
        "",
    )?;
    let id = id_field(map)?;
    let request: SmartSceneUpdate = parse_request(
        filter_request(map, SMART_SCENE_UPDATE_FIELDS),
        "smart scene update request",
    )?;
    request.validate().map_err(ToolFailure::hue)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .update_smart_scene_with_verification(&id, &request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn delete_smart_scene(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "request_id", "verify"], "")?;
    let id = id_field(map)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .delete_smart_scene_with_verification(&id, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn create_behavior_instance(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            "script_id",
            "enabled",
            "configuration",
            "metadata",
            "request_id",
            "verify",
        ],
        "",
    )?;
    require_fields(map, &["script_id", "enabled", "configuration"])?;
    let request: BehaviorInstanceCreate = parse_request(
        filter_request(map, BEHAVIOR_INSTANCE_CREATE_FIELDS),
        "behavior instance create request",
    )?;
    request.validate().map_err(ToolFailure::hue)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .create_behavior_instance_with_verification(&request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn update_behavior_instance(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            "id",
            "enabled",
            "configuration",
            "metadata",
            "request_id",
            "verify",
        ],
        "",
    )?;
    let id = id_field(map)?;
    let request: BehaviorInstanceUpdate = parse_request(
        filter_request(map, BEHAVIOR_INSTANCE_UPDATE_FIELDS),
        "behavior instance update request",
    )?;
    request.validate().map_err(ToolFailure::hue)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .update_behavior_instance_with_verification(&id, &request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn delete_behavior_instance(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "request_id", "verify"], "")?;
    let id = id_field(map)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .delete_behavior_instance_with_verification(&id, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn create_scene(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            "metadata",
            "group",
            "actions",
            "speed",
            "auto_dynamic",
            "request_id",
            "verify",
        ],
        "",
    )?;
    require_fields(map, &["metadata", "group", "actions"])?;
    let request: SceneCreate = parse_request(
        filter_request(map, SCENE_CREATE_FIELDS),
        "scene create request",
    )?;
    request.validate().map_err(ToolFailure::hue)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .create_scene_with_verification(&request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn delete_scene(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &["id", "request_id", "verify"], "")?;
    let id = id_field(map)?;
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .delete_scene_with_verification(&id, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn parse_group_metadata(value: &Value, path: &str) -> Result<GroupMetadataInput, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(map, &["name", "archetype", "appdata", "image"], path)?;
    let mut metadata = GroupMetadataInput::default();
    if let Some(item) = map.get("name") {
        let name_path = join_path(path, "name");
        metadata = GroupMetadataInput::new(as_string(item, &name_path)?);
    }
    if let Some(item) = map.get("archetype") {
        let archetype_path = join_path(path, "archetype");
        let text = as_string(item, &archetype_path)?;
        let archetype = RoomArchetype::parse(text).map_err(ToolFailure::hue)?;
        metadata = metadata.with_archetype(archetype);
    }
    if let Some(item) = map.get("appdata") {
        let appdata_path = join_path(path, "appdata");
        metadata = metadata.with_appdata(as_string(item, &appdata_path)?);
    }
    if let Some(item) = map.get("image") {
        let image_path = join_path(path, "image");
        let image_map = nested_object(item, &image_path)?;
        reject_unknown_fields(image_map, &["rid", "rtype"], &image_path)?;
        let rid_path = join_path(&image_path, "rid");
        let rid = as_string(
            required_field(image_map, "rid", &image_path)?,
            &rid_path,
        )?;
        ResourceId::parse(rid).map_err(|error| {
            ToolFailure::validation(format!(
                "invalid argument {rid_path}: {}",
                error.context()
            ))
        })?;
        let rtype_path = join_path(&image_path, "rtype");
        let rtype = as_string(
            required_field(image_map, "rtype", &image_path)?,
            &rtype_path,
        )?;
        if rtype.is_empty() || rtype.chars().count() > 64 {
            return Err(ToolFailure::validation(format!(
                "argument {rtype_path} must be between 1 and 64 characters"
            )));
        }
        let image: ResourceIdentifier =
            serde_json::from_value(json!({"rid": rid, "rtype": rtype})).map_err(|_| {
                ToolFailure::validation(format!("invalid argument {image_path}"))
            })?;
        metadata = metadata.with_image(image);
    }
    Ok(metadata)
}

fn parse_group_add_members(
    map: &Map<String, Value>,
    kind: GroupKind,
) -> Result<Vec<GroupMemberSelector>, ToolFailure> {
    let Some(value) = map.get(ADD_ARGUMENT) else {
        return Ok(Vec::new());
    };
    let items = as_array(value, ADD_ARGUMENT)?;
    if items.len() > MAX_GROUP_MEMBERS {
        return Err(ToolFailure::validation(format!(
            "argument {ADD_ARGUMENT} allows at most {MAX_GROUP_MEMBERS} members"
        )));
    }
    let allow_device = kind == GroupKind::Room;
    let mut seen = BTreeSet::new();
    let mut members = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let path = format!("{ADD_ARGUMENT}.{index}");
        let selector = parse_group_member_selector(item, &path, allow_device)?;
        if !seen.insert(group_member_selector_key(&selector)) {
            return Err(ToolFailure::validation(format!(
                "duplicate member: {path}"
            )));
        }
        members.push(selector);
    }
    Ok(members)
}

fn create_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            KIND_ARGUMENT,
            METADATA_ARGUMENT,
            ADD_ARGUMENT,
            ALLOW_ROOM_REASSIGN_ARGUMENT,
            "request_id",
            "verify",
        ],
        "",
    )?;
    let kind = as_variant(
        required_field(map, KIND_ARGUMENT, "")?,
        KIND_ARGUMENT,
        GROUP_KIND_VARIANTS,
    )?;
    let metadata = parse_group_metadata(
        required_field(map, METADATA_ARGUMENT, "")?,
        METADATA_ARGUMENT,
    )?;
    GroupCreate::new(metadata.clone(), Vec::new())
        .validate(kind)
        .map_err(ToolFailure::hue)?;
    let add = parse_group_add_members(map, kind)?;
    let allow_room_reassign = match map.get(ALLOW_ROOM_REASSIGN_ARGUMENT) {
        Some(item) => as_bool(item, ALLOW_ROOM_REASSIGN_ARGUMENT)?,
        None => false,
    };
    let request = GroupCreateRequest::new(kind, metadata, add, allow_room_reassign);
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .create_group_with_verification(&request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn update_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[
            GROUP_ARGUMENT,
            METADATA_ARGUMENT,
            "request_id",
            "verify",
        ],
        "",
    )?;
    let selector = parse_group_selector(
        required_field(map, GROUP_ARGUMENT, "")?,
        GROUP_ARGUMENT,
    )?;
    let metadata = parse_group_metadata(
        required_field(map, METADATA_ARGUMENT, "")?,
        METADATA_ARGUMENT,
    )?;
    if metadata.is_empty() {
        return Err(ToolFailure::validation(
            "group update metadata must set at least one field",
        ));
    }
    metadata.validate().map_err(ToolFailure::hue)?;
    let request = GroupUpdate::new().with_metadata(metadata);
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .update_group_with_verification(&selector, &request, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn delete_group(backend: &dyn HueBackend, arguments: &Value) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(
        map,
        &[GROUP_ARGUMENT, FORCE_ARGUMENT, "request_id", "verify"],
        "",
    )?;
    let selector = parse_group_selector(
        required_field(map, GROUP_ARGUMENT, "")?,
        GROUP_ARGUMENT,
    )?;
    let force = match map.get(FORCE_ARGUMENT) {
        Some(item) => as_bool(item, FORCE_ARGUMENT)?,
        None => false,
    };
    let request_id = optional_request_id(map)?;
    let verification = parse_verification(map)?;
    let result = backend
        .delete_group_with_verification(&selector, force, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    write_payload(&result, request_id)
}

fn parse_membership_member_delta(
    map: &Map<String, Value>,
    argument: &str,
    path: &str,
    allow_device: bool,
) -> Result<Vec<GroupMemberSelector>, ToolFailure> {
    let Some(value) = map.get(argument) else {
        return Ok(Vec::new());
    };
    let argument_path = join_path(path, argument);
    let items = as_array(value, &argument_path)?;
    if items.len() > MAX_GROUP_MEMBERS {
        return Err(ToolFailure::validation(format!(
            "argument {argument_path} allows at most {MAX_GROUP_MEMBERS} members"
        )));
    }
    let mut seen = BTreeSet::new();
    let mut members = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{argument_path}.{index}");
        let selector = parse_group_member_selector(item, &item_path, allow_device)?;
        if !seen.insert(group_member_selector_key(&selector)) {
            return Err(ToolFailure::validation(format!(
                "duplicate member: {item_path}"
            )));
        }
        members.push(selector);
    }
    Ok(members)
}

fn parse_membership_target(
    value: &Value,
    path: &str,
) -> Result<GroupMembershipTarget, ToolFailure> {
    let map = nested_object(value, path)?;
    reject_unknown_fields(
        map,
        &[
            GROUP_ARGUMENT,
            ADD_ARGUMENT,
            REMOVE_ARGUMENT,
            ALLOW_EMPTY_ARGUMENT,
            ALLOW_ROOM_REASSIGN_ARGUMENT,
        ],
        path,
    )?;
    let group = parse_group_selector(
        required_field(map, GROUP_ARGUMENT, path)?,
        &join_path(path, GROUP_ARGUMENT),
    )?;
    let allow_device = group.kind() != Some(GroupKind::Zone);
    let add = parse_membership_member_delta(map, ADD_ARGUMENT, path, allow_device)?;
    let remove = parse_membership_member_delta(map, REMOVE_ARGUMENT, path, allow_device)?;
    if add.is_empty() && remove.is_empty() {
        return Err(ToolFailure::validation(format!(
            "argument {path} must add or remove at least one member"
        )));
    }
    let add_keys: BTreeSet<String> = add.iter().map(group_member_selector_key).collect();
    for (index, selector) in remove.iter().enumerate() {
        if add_keys.contains(&group_member_selector_key(selector)) {
            return Err(ToolFailure::validation(format!(
                "member selector {path}.{REMOVE_ARGUMENT}.{index} cannot also be added"
            )));
        }
    }
    let allow_empty = match map.get(ALLOW_EMPTY_ARGUMENT) {
        Some(item) => as_bool(item, &join_path(path, ALLOW_EMPTY_ARGUMENT))?,
        None => false,
    };
    let allow_room_reassign = match map.get(ALLOW_ROOM_REASSIGN_ARGUMENT) {
        Some(item) => as_bool(item, &join_path(path, ALLOW_ROOM_REASSIGN_ARGUMENT))?,
        None => false,
    };
    Ok(GroupMembershipTarget::new(
        group,
        add,
        remove,
        allow_empty,
        allow_room_reassign,
    ))
}

fn parse_membership_targets(
    map: &Map<String, Value>,
) -> Result<Vec<GroupMembershipTarget>, ToolFailure> {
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
    let mut seen = BTreeSet::new();
    let mut targets = Vec::with_capacity(target_values.len());
    for (index, value) in target_values.iter().enumerate() {
        let path = format!("{TARGETS_ARGUMENT}.{index}");
        let target = parse_membership_target(value, &path)?;
        if !seen.insert(group_selector_key(target.group())) {
            return Err(ToolFailure::validation(format!(
                "duplicate target: {path}"
            )));
        }
        targets.push(target);
    }
    Ok(targets)
}

fn aggregate_membership_status(results: &[GroupMembershipResult]) -> WriteStatus {
    if results
        .iter()
        .all(|result| result.status() == WriteStatus::Unchanged)
    {
        return WriteStatus::Unchanged;
    }
    let verified = results.iter().filter(|result| result.verified()).count();
    if verified == results.len() {
        WriteStatus::AppliedVerified
    } else if verified == 0 {
        WriteStatus::AppliedUnverified
    } else {
        WriteStatus::Partial
    }
}

fn group_membership_payload(
    results: &[GroupMembershipResult],
    request_id: Option<String>,
) -> Result<Value, ToolFailure> {
    let has_failure = results
        .iter()
        .any(|result| result.status().is_failure());
    if !has_failure {
        let entries: Vec<Value> = results
            .iter()
            .map(write_result_fields)
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .map(Value::Object)
            .collect();
        let verified = results.iter().all(GroupMembershipResult::verified);
        let mut map = Map::new();
        map.insert("results".to_owned(), Value::Array(entries));
        map.insert("verified".to_owned(), json!(verified));
        map.insert(
            "status".to_owned(),
            json!(aggregate_membership_status(results).as_str()),
        );
        if !verified {
            let diagnostics: Vec<String> = results
                .iter()
                .filter(|result| !result.verified())
                .flat_map(|result| result.diagnostics().iter().cloned())
                .collect();
            if !diagnostics.is_empty() {
                map.insert("diagnostics".to_owned(), json!(diagnostics));
            }
        }
        if let Some(request_id) = request_id {
            map.insert("request_id".to_owned(), json!(request_id));
        }
        return Ok(Value::Object(map));
    }
    let mut failure_results = Vec::with_capacity(results.len());
    let mut diagnostics = Vec::new();
    for result in results {
        failure_results.push(Value::Object(write_result_fields(result)?));
        if !result.verified() {
            extend_diagnostics(&mut diagnostics, result.diagnostics());
        }
    }
    let category = failure_category(
        std::iter::empty::<&'static str>(),
        results.iter().map(|result| result.status()),
    );
    let failed = results
        .iter()
        .filter(|result| result.status().is_failure())
        .count();
    let message = if category == ErrorCategory::Rejected.as_str() {
        format!(
            "hue_set_group_members write failed for {failed} of {} targets: write rejected",
            results.len()
        )
    } else {
        format!(
            "hue_set_group_members write failed for {failed} of {} targets",
            results.len()
        )
    };
    Err(ToolFailure::with_results(
        category,
        message,
        failure_results,
        diagnostics,
    )
    .with_request_id(request_id))
}

fn set_group_members(
    backend: &dyn HueBackend,
    arguments: &Value,
) -> Result<Value, ToolFailure> {
    let map = object(arguments)?;
    reject_unknown_fields(map, &[TARGETS_ARGUMENT, "request_id", "verify"], "")?;
    let request_id = optional_request_id(map)?;
    let targets = parse_membership_targets(map)?;
    let verification = parse_verification(map)?;
    let results = backend
        .set_group_members_with_verification(&targets, verification)
        .map_err(|error| ToolFailure::hue(error).with_request_id(request_id.clone()))?;
    group_membership_payload(&results, request_id)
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

fn parse_verification(map: &Map<String, Value>) -> Result<Verification, ToolFailure> {
    let verification = match map.get("verify") {
        None => Verification::default_enabled(),
        Some(Value::Bool(true)) => Verification::default_enabled(),
        Some(Value::Bool(false)) => Verification::disabled(),
        Some(Value::Object(object)) => {
            reject_unknown_fields(object, &["poll_ms", "max_ms"], "verify")?;
            let poll_ms = match object.get("poll_ms") {
                None => DEFAULT_VERIFY_POLL_MS,
                Some(value) => as_u32(value, "verify.poll_ms")? as u64,
            };
            if poll_ms == 0 || poll_ms > MAX_VERIFY_POLL_MS {
                return Err(ToolFailure::validation(
                    "argument verify.poll_ms is out of range",
                ));
            }
            let max_ms = match object.get("max_ms") {
                None => None,
                Some(value) => {
                    let parsed = as_u32(value, "verify.max_ms")? as u64;
                    if parsed == 0 || parsed > MAX_VERIFY_MAX_MS {
                        return Err(ToolFailure::validation(
                            "argument verify.max_ms is out of range",
                        ));
                    }
                    Some(parsed)
                }
            };
            Verification::enabled_with(poll_ms, max_ms)
        }
        Some(_) => {
            return Err(ToolFailure::validation(
                "argument verify must be a boolean or a JSON object",
            ));
        }
    };
    Ok(verification)
}
