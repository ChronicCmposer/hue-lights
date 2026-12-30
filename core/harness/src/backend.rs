use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hue_scheduler::{
    CancelScheduledRequest, CancelScheduledResult, ControlError, CreateScheduledRequest,
    CreateScheduledResult, HostError, ListScheduledRequest, ListScheduledResult,
    ScheduledWriteExecutor, ScheduledWriteOutcome, ScheduledWriteRequest, SchedulerControl,
    TargetResult, TargetResultStatus, VerificationCheck, parse_utc_timestamp,
};
use hue_tools::{
    BrightnessAdjustment, Freshness, GroupCreateRequest, GroupMemberKind, GroupMemberSelector,
    GroupMembershipResult, GroupMembershipTarget, GroupMembershipWriteState, GroupSelector,
    GroupWriteResult, GroupWriteState, HueBackend, HueReadResult, HueReadSource,
    HueResult, HueWriteResult, ResourceWriteResult, SceneLightResult, SceneRecallResult,
    TargetKind, TargetSelector, TargetState, TargetWrite, TargetWriteResult, TransitionTiming,
    Verification, VerificationAttempt, WritePath, WriteReason, WriteStatus,
    error_write_status_reason, group_delete_dependents_error,
};
use libhue::state::{BRIGHTNESS_MAX, BRIGHTNESS_MIN, DimmingState, DynamicsState};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceResource, BehaviorInstanceUpdate,
    BehaviorScriptResource, BridgeResource, ConfigurationValidation, DiagnosticResourceType,
    ErrorCategory, EventResource, GroupCreate, GroupKind, GroupUpdate, GroupView,
    GroupedLightState, HueError, LightResource, LightState, ResourceId, ResourceIdentifier,
    ResourceType, RoomResource, SceneActionState, SceneCreate, SceneRecall, SceneResource,
    SmartSceneCreate, SmartSceneResource, SmartSceneUpdate, ZoneResource,
    validate_behavior_configuration,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub(crate) const DEFAULT_WRITE_CONFIRMATION_TIMEOUT: Duration = Duration::from_millis(5000);
const MAX_VERIFICATION_ATTEMPTS: usize = 1024;
const CONFIRMATION_POLL_INTERVAL: Duration = Duration::from_millis(5);
const HUE_BRIGHTNESS_TOLERANCE: f64 = 0.5;
const HUE_MIREK_TOLERANCE: f64 = 1.0;
const HUE_XY_TOLERANCE: f64 = 0.005;
const NON_STATE_FIELDS: [&str; 5] = ["id", "type", "id_v1", "owner", "metadata"];
const CONFIRMATION_TRANSIENT_FIELDS: [&str; 3] = ["alert", "dynamics", "signaling"];

use crate::actions::StoreAction;
use crate::effects::StoreEffects;
use crate::service::HueService;
use crate::state::{FetchStatus, ListenerStatus, ResourceKey, ResourceSnapshot};
use crate::state_log::StateLogError;
use crate::store::Store;
use crate::tool_metrics::CallMetricsState;

pub(crate) fn map_state_log_error(error: StateLogError) -> HueError {
    HueError::config(format!("state update log failed: {error}"))
}

fn snapshot_from_serializable<T: Serialize>(value: &T) -> Result<ResourceSnapshot, HueError> {
    let value = serde_json::to_value(value)
        .map_err(|_| HueError::protocol("failed to encode fetched resource"))?;
    ResourceSnapshot::from_json_value(value)
}

fn parse_resource_type(value: &str) -> Option<ResourceType> {
    match value {
        "light" => Some(ResourceType::Light),
        "room" => Some(ResourceType::Room),
        "zone" => Some(ResourceType::Zone),
        "grouped_light" => Some(ResourceType::GroupedLight),
        "scene" => Some(ResourceType::Scene),
        "smart_scene" => Some(ResourceType::SmartScene),
        "behavior_instance" => Some(ResourceType::BehaviorInstance),
        "behavior_script" => Some(ResourceType::BehaviorScript),
        _ => None,
    }
}

fn resource_request_fields<T: Serialize>(
    request: &T,
    ignore: &[&str],
) -> HueResult<(Value, Map<String, Value>)> {
    let state = serde_json::to_value(request)
        .map_err(|_| HueError::protocol("failed to encode resource request"))?;
    let Value::Object(mut expected) = state.clone() else {
        return Err(HueError::protocol("resource request was not a JSON object"));
    };
    for name in ignore {
        expected.remove(*name);
    }
    Ok((state, expected))
}

fn removed_fields(pre: &Value, post: &Value) -> Vec<String> {
    let Some(pre_map) = pre.as_object() else {
        return Vec::new();
    };
    let post_map = post.as_object();
    let mut names: Vec<&String> = pre_map.keys().collect();
    names.sort();
    names
        .into_iter()
        .filter(|name| match post_map.and_then(|map| map.get(*name)) {
            Some(after) => !values_match(after, &pre_map[*name]),
            None => true,
        })
        .cloned()
        .collect()
}

struct ResourceCommand {
    resource_id: Option<ResourceId>,
    diagnostics: Vec<String>,
}

impl ResourceCommand {
    fn id(resource_id: ResourceId) -> Self {
        Self {
            resource_id: Some(resource_id),
            diagnostics: Vec::new(),
        }
    }

    fn updated() -> Self {
        Self {
            resource_id: None,
            diagnostics: Vec::new(),
        }
    }
}

struct ResourceWriteRequest {
    resource_type: ResourceType,
    existing_id: Option<ResourceId>,
    state: Value,
    expected: Map<String, Value>,
    absent: bool,
}

#[derive(Clone)]
enum ResourceConfirmationRule {
    Fields,
    Membership {
        expected_children: Vec<ResourceIdentifier>,
        grouped_light_present: bool,
    },
}

fn fetch_snapshot(service: &HueService, key: &ResourceKey) -> Result<ResourceSnapshot, HueError> {
    if key.resource_type() == ResourceType::Bridge.as_str() {
        let bridge = service.bridge_info()?;
        if bridge.id() != key.id() {
            return Err(HueError::protocol(
                "live bridge fetch did not match the requested resource",
            ));
        }
        return snapshot_from_serializable(&bridge);
    }
    let resource_type = parse_resource_type(key.resource_type()).ok_or_else(|| {
        HueError::protocol("unsupported resource type for live fetch")
    })?;
    let resource = service.fetch_resource(resource_type, key.id().clone())?;
    Ok(ResourceSnapshot::from_event_resource(resource))
}

pub struct HueEffects {
    service: Arc<HueService>,
}

impl HueEffects {
    pub fn new(service: Arc<HueService>) -> Self {
        Self { service }
    }
}

impl StoreEffects for HueEffects {
    fn load_seed(&self, store: &Store, generation: u64) {
        match self.service.seed_resources() {
            Ok(resources) => {
                let snapshots = resources
                    .into_iter()
                    .map(ResourceSnapshot::from_event_resource)
                    .collect();
                let _ = store.dispatch(StoreAction::SeedSucceeded {
                    generation,
                    resources: snapshots,
                });
            }
            Err(error) => {
                let _ = store.dispatch(StoreAction::SeedFailed { generation, error });
            }
        }
    }

    fn fetch_resource(&self, store: &Store, key: ResourceKey) {
        match fetch_snapshot(&self.service, &key) {
            Ok(snapshot) => {
                let _ = store.dispatch(StoreAction::LiveFetchSucceeded { snapshot });
            }
            Err(error) => {
                let _ = store.dispatch(StoreAction::LiveFetchFailed { key, error });
            }
        }
    }
}

fn state_fields<T: Serialize>(state: &T) -> Result<Map<String, Value>, HueError> {
    match serde_json::to_value(state)
        .map_err(|_| HueError::validation("failed to encode state patch"))?
    {
        Value::Object(map) => Ok(map),
        _ => Err(HueError::validation("state patch was not a JSON object")),
    }
}

fn observed_state(snapshot: &ResourceSnapshot) -> Map<String, Value> {
    let mut fields = snapshot.fields().clone();
    for name in NON_STATE_FIELDS {
        fields.remove(name);
    }
    fields
}

fn values_match(actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected
            .iter()
            .all(|(name, value)| actual.get(name).is_some_and(|inner| values_match(inner, value))),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected.iter())
                    .all(|(left, right)| values_match(left, right))
        }
        (Value::Number(actual), Value::Number(expected)) => match (actual.as_f64(), expected.as_f64()) {
            (Some(left), Some(right)) => (left - right).abs() <= 1e-6,
            _ => actual == expected,
        },
        _ => actual == expected,
    }
}

fn requested_values_match(path: &str, actual: &Value, expected: &Value) -> bool {
    match (actual, expected) {
        (Value::Object(actual), Value::Object(expected)) => expected.iter().all(|(name, value)| {
            actual.get(name).is_some_and(|inner| {
                let child_path = if path.is_empty() {
                    name.clone()
                } else {
                    format!("{path}.{name}")
                };
                requested_values_match(&child_path, inner, value)
            })
        }),
        (Value::Array(actual), Value::Array(expected)) => {
            actual.len() == expected.len()
                && actual
                    .iter()
                    .zip(expected.iter())
                    .all(|(left, right)| requested_values_match(path, left, right))
        }
        (Value::Number(actual), Value::Number(expected)) => {
            match (actual.as_f64(), expected.as_f64()) {
                (Some(left), Some(right)) => {
                    let allowed = match path {
                        "dimming.brightness" => HUE_BRIGHTNESS_TOLERANCE,
                        "color_temperature.mirek" => HUE_MIREK_TOLERANCE,
                        "color.xy.x" | "color.xy.y" => HUE_XY_TOLERANCE,
                        _ => 0.0,
                    };
                    (left - right).abs() <= allowed + 1e-6
                }
                _ => actual == expected,
            }
        }
        _ => actual == expected,
    }
}

fn matches_requested(observed: &Map<String, Value>, requested: &Map<String, Value>) -> bool {
    requested.iter().all(|(name, expected)| {
        observed
            .get(name)
            .is_some_and(|actual| requested_values_match(name, actual, expected))
    })
}

fn value_from_map(map: Option<&Map<String, Value>>) -> Value {
    map.map(|fields| Value::Object(fields.clone()))
        .unwrap_or(Value::Null)
}

fn field_value<'a>(value: &'a Value, name: &str) -> Option<&'a Value> {
    value.as_object().and_then(|map| map.get(name))
}

fn changed_fields(pre: &Value, post: &Value, expected: &Value) -> Vec<String> {
    let Some(expected_map) = expected.as_object() else {
        return Vec::new();
    };
    let mut names: Vec<&String> = expected_map.keys().collect();
    names.sort();
    names
        .into_iter()
        .filter(|name| {
            let before = field_value(pre, name);
            let after = field_value(post, name);
            match (before, after) {
                (Some(left), Some(right)) => !values_match(left, right),
                (None, Some(_)) => true,
                _ => false,
            }
        })
        .cloned()
        .collect()
}

fn verified_status_reason(verified: bool) -> (WriteStatus, WriteReason) {
    if verified {
        (WriteStatus::AppliedVerified, WriteReason::Confirmed)
    } else {
        (WriteStatus::AppliedUnverified, WriteReason::NoStateEcho)
    }
}

fn expected_dimming_brightness(
    delta: &Value,
    observed: Option<&Map<String, Value>>,
) -> Option<f64> {
    let delta = delta.as_object()?;
    let action = delta.get("action")?.as_str()?;
    let amount = delta.get("brightness_delta")?.as_f64()?;
    let brightness = observed?
        .get("dimming")?
        .as_object()?
        .get("brightness")?
        .as_f64()?;
    let expected = match action {
        "up" => brightness + amount,
        "down" => brightness - amount,
        _ => return None,
    };
    Some(expected.clamp(BRIGHTNESS_MIN, BRIGHTNESS_MAX))
}

fn confirmation_fields<T: Serialize>(
    state: &T,
    observed: Option<&Map<String, Value>>,
) -> Result<Map<String, Value>, HueError> {
    let mut fields = state_fields(state)?;
    for name in CONFIRMATION_TRANSIENT_FIELDS {
        fields.remove(name);
    }
    if let Some(delta) = fields.remove("dimming_delta") {
        if let Some(brightness) = expected_dimming_brightness(&delta, observed) {
            fields.insert("dimming".to_owned(), json!({"brightness": brightness}));
        }
    }
    Ok(fields)
}

fn grouped_state_from_light(state: &LightState) -> Result<GroupedLightState, HueError> {
    state.validate()?;
    if state.gradient().is_some() {
        return Err(HueError::validation(
            "grouped light state does not support gradient",
        ));
    }
    if state.effects().is_some() {
        return Err(HueError::validation(
            "grouped light state does not support effects",
        ));
    }
    let mut grouped = GroupedLightState::new();
    if let Some(on) = state.on() {
        grouped = grouped.with_on(on.on());
    }
    if let Some(dimming) = state.dimming() {
        grouped = grouped.with_dimming(*dimming);
    }
    if let Some(dimming_delta) = state.dimming_delta() {
        grouped = grouped.with_dimming_delta(*dimming_delta);
    }
    if let Some(color) = state.color() {
        grouped = grouped.with_color(*color);
    }
    if let Some(color_temperature) = state.color_temperature() {
        grouped = grouped.with_color_temperature(*color_temperature);
    }
    if let Some(alert) = state.alert() {
        grouped = grouped.with_alert(*alert);
    }
    if let Some(dynamics) = state.dynamics() {
        grouped = grouped.with_dynamics(*dynamics);
    }
    if let Some(signaling) = state.signaling() {
        grouped = grouped.with_signaling(signaling.clone());
    }
    grouped.validate()?;
    Ok(grouped)
}

fn target_kind_for_group(kind: GroupKind) -> TargetKind {
    match kind {
        GroupKind::Room => TargetKind::Room,
        GroupKind::Zone => TargetKind::Zone,
    }
}

#[derive(Clone)]
enum ResolvedTarget {
    Light(LightResource),
    Group(GroupView),
}

#[derive(Clone)]
struct TargetCandidate {
    kind: TargetKind,
    id: ResourceId,
    name: String,
    target: ResolvedTarget,
}

fn build_candidates(lights: &[LightResource], groups: &[GroupView]) -> Vec<TargetCandidate> {
    let mut candidates = Vec::with_capacity(lights.len() + groups.len());
    for light in lights {
        candidates.push(TargetCandidate {
            kind: TargetKind::Light,
            id: light.id().clone(),
            name: light.metadata().name().to_owned(),
            target: ResolvedTarget::Light(light.clone()),
        });
    }
    for group in groups {
        candidates.push(TargetCandidate {
            kind: target_kind_for_group(group.kind()),
            id: group.id().clone(),
            name: group.name().to_owned(),
            target: ResolvedTarget::Group(group.clone()),
        });
    }
    candidates.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.id.cmp(&right.id))
    });
    candidates
}

fn format_candidates(candidates: &[&TargetCandidate]) -> String {
    if candidates.is_empty() {
        return "none".to_owned();
    }
    candidates
        .iter()
        .map(|candidate| {
            format!(
                "{}/{} \"{}\"",
                candidate.kind.as_str(),
                candidate.id.as_str(),
                candidate.name
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn with_target_index(index: usize, error: HueError) -> HueError {
    HueError::new(
        error.category(),
        format!("target {}: {}", index + 1, error.context()),
    )
}

fn resolve_target(
    candidates: &[TargetCandidate],
    selector: &TargetSelector,
) -> Result<ResolvedTarget, HueError> {
    let filtered: Vec<&TargetCandidate> = candidates
        .iter()
        .filter(|candidate| selector.kind().is_none_or(|kind| candidate.kind == kind))
        .collect();
    if let Some(id) = selector.id() {
        let matches: Vec<&TargetCandidate> = filtered
            .into_iter()
            .filter(|candidate| candidate.id == *id)
            .collect();
        return match matches.as_slice() {
            [single] => Ok(single.target.clone()),
            [] => Err(HueError::validation("target id was not found")),
            _ => Err(HueError::validation(format!(
                "target id matched multiple resources: {}",
                format_candidates(&matches)
            ))),
        };
    }
    let Some(requested_name) = selector.name() else {
        return Err(HueError::validation(
            "target selector must set id or name",
        ));
    };
    let requested_name = requested_name.to_lowercase();
    let matches: Vec<&TargetCandidate> = filtered
        .iter()
        .copied()
        .filter(|candidate| candidate.name.to_lowercase() == requested_name)
        .collect();
    match matches.as_slice() {
        [single] => Ok(single.target.clone()),
        [] => Err(HueError::validation(format!(
            "target name was not found; candidates: {}",
            format_candidates(&filtered)
        ))),
        _ => Err(HueError::validation(format!(
            "target name matched multiple resources: {}",
            format_candidates(&matches)
        ))),
    }
}

fn format_group_candidates(groups: &[&GroupView]) -> String {
    if groups.is_empty() {
        return "none".to_owned();
    }
    groups
        .iter()
        .map(|group| {
            format!(
                "{}/{} \"{}\"",
                group.kind().as_str(),
                group.id().as_str(),
                group.name()
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn resolve_group_selector(
    groups: &[GroupView],
    selector: &GroupSelector,
) -> Result<GroupView, HueError> {
    let filtered: Vec<&GroupView> = groups
        .iter()
        .filter(|group| selector.kind().is_none_or(|kind| group.kind() == kind))
        .collect();
    if let Some(id) = selector.id() {
        let matches: Vec<&GroupView> = filtered
            .into_iter()
            .filter(|group| group.id() == id)
            .collect();
        return match matches.as_slice() {
            [single] => Ok((**single).clone()),
            [] => Err(HueError::validation("group id was not found")),
            _ => Err(HueError::validation(format!(
                "group id matched multiple resources: {}",
                format_group_candidates(&matches)
            ))),
        };
    }
    let Some(requested_name) = selector.name() else {
        return Err(HueError::validation(
            "group selector must set id or name",
        ));
    };
    let requested_name = requested_name.to_lowercase();
    let matches: Vec<&GroupView> = filtered
        .iter()
        .copied()
        .filter(|group| group.name().to_lowercase() == requested_name)
        .collect();
    match matches.as_slice() {
        [single] => Ok((**single).clone()),
        [] => Err(HueError::validation(format!(
            "group name was not found; candidates: {}",
            format_group_candidates(&filtered)
        ))),
        _ => Err(HueError::validation(format!(
            "group name matched multiple resources: {}",
            format_group_candidates(&matches)
        ))),
    }
}

#[derive(Clone)]
struct MemberCandidate {
    kind: GroupMemberKind,
    id: ResourceId,
    name: String,
}

fn format_member_candidates(candidates: &[&MemberCandidate]) -> String {
    if candidates.is_empty() {
        return "none".to_owned();
    }
    candidates
        .iter()
        .map(|candidate| {
            format!(
                "{}/{} \"{}\"",
                candidate.kind.as_str(),
                candidate.id.as_str(),
                candidate.name
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn resolve_member_selector(
    candidates: &[MemberCandidate],
    selector: &GroupMemberSelector,
) -> Result<MemberCandidate, HueError> {
    let filtered: Vec<&MemberCandidate> = candidates
        .iter()
        .filter(|candidate| candidate.kind == selector.kind())
        .collect();
    if let Some(id) = selector.id() {
        let matches: Vec<&MemberCandidate> = filtered
            .into_iter()
            .filter(|candidate| candidate.id == *id)
            .collect();
        return match matches.as_slice() {
            [single] => Ok((**single).clone()),
            [] => Err(HueError::validation("member id was not found")),
            _ => Err(HueError::validation(format!(
                "member id matched multiple resources: {}",
                format_member_candidates(&matches)
            ))),
        };
    }
    let Some(requested_name) = selector.name() else {
        return Err(HueError::validation(
            "member selector must set id or name",
        ));
    };
    let requested_name = requested_name.to_lowercase();
    let matches: Vec<&MemberCandidate> = filtered
        .iter()
        .copied()
        .filter(|candidate| candidate.name.to_lowercase() == requested_name)
        .collect();
    match matches.as_slice() {
        [single] => Ok((**single).clone()),
        [] => Err(HueError::validation(format!(
            "member name was not found; candidates: {}",
            format_member_candidates(&filtered)
        ))),
        _ => Err(HueError::validation(format!(
            "member name matched multiple resources: {}",
            format_member_candidates(&matches)
        ))),
    }
}

fn resource_identifier(id: &ResourceId, rtype: &str) -> HueResult<ResourceIdentifier> {
    serde_json::from_value(json!({"rid": id.as_str(), "rtype": rtype}))
        .map_err(|_| HueError::protocol("failed to encode resource identifier"))
}

fn child_identifier_key(child: &ResourceIdentifier) -> (String, String) {
    (child.rtype().to_owned(), child.rid().as_str().to_owned())
}

fn child_identifier_set(children: &[ResourceIdentifier]) -> BTreeSet<(String, String)> {
    children.iter().map(child_identifier_key).collect()
}

fn children_from_fields(fields: &Map<String, Value>) -> Option<Vec<ResourceIdentifier>> {
    serde_json::from_value(fields.get("children")?.clone()).ok()
}

fn grouped_light_service_id(value: &Value) -> Option<ResourceId> {
    let services = value.as_object()?.get("services")?.as_array()?;
    for service in services {
        if service.get("rtype").and_then(Value::as_str) != Some("grouped_light") {
            continue;
        }
        let rid = service.get("rid").and_then(Value::as_str)?;
        if let Ok(id) = ResourceId::parse(rid) {
            return Some(id);
        }
    }
    None
}

fn group_kind_from_resource_type(resource_type: &str) -> Option<GroupKind> {
    match resource_type {
        "room" => Some(GroupKind::Room),
        "zone" => Some(GroupKind::Zone),
        _ => None,
    }
}

fn membership_light_ids(
    kind: GroupKind,
    children: &[ResourceIdentifier],
    lights: &[LightResource],
) -> BTreeSet<ResourceId> {
    match kind {
        GroupKind::Zone => children
            .iter()
            .filter(|child| child.rtype() == "light")
            .map(|child| child.rid().clone())
            .collect(),
        GroupKind::Room => {
            let devices: BTreeSet<&ResourceId> = children
                .iter()
                .filter(|child| child.rtype() == "device")
                .map(ResourceIdentifier::rid)
                .collect();
            lights
                .iter()
                .filter(|light| {
                    light.owner().rtype() == "device"
                        && devices.contains(light.owner().rid())
                })
                .map(|light| light.id().clone())
                .collect()
        }
    }
}

fn membership_child_for_selector(
    kind: GroupKind,
    selector: &GroupMemberSelector,
    candidate: &MemberCandidate,
    light_by_id: &BTreeMap<ResourceId, LightResource>,
) -> HueResult<ResourceIdentifier> {
    if kind == GroupKind::Zone && selector.kind() != GroupMemberKind::Light {
        return Err(HueError::validation("zone members must be lights"));
    }
    match (kind, selector.kind()) {
        (GroupKind::Zone, GroupMemberKind::Light) => {
            resource_identifier(&candidate.id, "light")
        }
        (GroupKind::Room, GroupMemberKind::Device) => {
            resource_identifier(&candidate.id, "device")
        }
        (GroupKind::Room, GroupMemberKind::Light) => {
            let light = light_by_id
                .get(&candidate.id)
                .ok_or_else(|| HueError::protocol("resolved light was not found"))?;
            if light.owner().rtype() != "device" {
                return Err(HueError::validation("light has no owning device"));
            }
            Ok(light.owner().clone())
        }
        (GroupKind::Zone, GroupMemberKind::Device) => {
            Err(HueError::validation("zone members must be lights"))
        }
    }
}

struct LiveMembershipState {
    groups: Vec<GroupView>,
    rooms: Vec<RoomResource>,
    zones: Vec<ZoneResource>,
    lights: Vec<LightResource>,
    devices: Vec<EventResource>,
    scenes: Vec<SceneResource>,
    smart_scenes: Vec<SmartSceneResource>,
    behavior_instances: Vec<BehaviorInstanceResource>,
}

struct MembershipPlan {
    kind: GroupKind,
    group_id: ResourceId,
    update: GroupUpdate,
    desired_children: Vec<ResourceIdentifier>,
    expected_grouped_light_present: bool,
    changed: bool,
    pre_state: Value,
    expected: Value,
    pre_grouped_light_id: Option<ResourceId>,
    pre_grouped_light_present: bool,
    added_light_ids: Vec<ResourceId>,
    removed_light_ids: Vec<ResourceId>,
    affected_light_ids: Vec<ResourceId>,
    device_ids: Vec<ResourceId>,
    prior_room_ids: Vec<ResourceId>,
    affected_scene_ids: Vec<ResourceId>,
    affected_smart_scene_ids: Vec<ResourceId>,
    affected_behavior_instance_ids: Vec<ResourceId>,
}

fn group_resource_type(kind: GroupKind) -> ResourceType {
    match kind {
        GroupKind::Room => ResourceType::Room,
        GroupKind::Zone => ResourceType::Zone,
    }
}

fn reference_matches_group(
    reference: &ResourceIdentifier,
    kind: GroupKind,
    id: &ResourceId,
) -> bool {
    reference.rtype() == kind.as_str() && reference.rid() == id
}

fn behavior_instance_references_group(
    instance: &BehaviorInstanceResource,
    kind: GroupKind,
    id: &ResourceId,
) -> bool {
    instance.dependees().is_some_and(|dependees| {
        dependees
            .iter()
            .any(|dependee| reference_matches_group(dependee.target(), kind, id))
    })
}

fn detached_children_from_pre_state(pre_state: &Value) -> HueResult<Vec<ResourceIdentifier>> {
    let Some(children) = pre_state
        .as_object()
        .and_then(|fields| fields.get("children"))
    else {
        return Ok(Vec::new());
    };
    serde_json::from_value(children.clone())
        .map_err(|_| HueError::protocol("failed to decode previous group children"))
}

fn membership_result_from_write(
    result: ResourceWriteResult,
    state: GroupMembershipWriteState,
    diagnostics: Vec<String>,
) -> GroupMembershipResult {
    let mut converted = HueWriteResult::new(
        result.resource_id().clone(),
        result.resource_type(),
        state,
        result.verified(),
        result.observed().clone(),
        diagnostics,
    )
    .with_status_reason(result.status(), result.reason())
    .with_states(
        result.pre_state().clone(),
        result.expected().clone(),
        result.post_state().clone(),
        result.changed_fields().to_vec(),
    )
    .with_light_ids(
        result.affected_light_ids().to_vec(),
        result.skipped_light_ids().to_vec(),
    )
    .with_verification(
        result.verification_attempts().to_vec(),
        result.confirmed_at().map(str::to_owned),
    );
    if let Some(written_at) = result.written_at() {
        converted = converted.with_written_at(written_at);
    }
    converted
}

fn group_write_result(result: ResourceWriteResult, state: GroupWriteState) -> GroupWriteResult {
    let mut converted = HueWriteResult::new(
        result.resource_id().clone(),
        result.resource_type(),
        state,
        result.verified(),
        result.observed().clone(),
        result.diagnostics().to_vec(),
    )
    .with_status_reason(result.status(), result.reason())
    .with_states(
        result.pre_state().clone(),
        result.expected().clone(),
        result.post_state().clone(),
        result.changed_fields().to_vec(),
    )
    .with_light_ids(
        result.affected_light_ids().to_vec(),
        result.skipped_light_ids().to_vec(),
    )
    .with_verification(
        result.verification_attempts().to_vec(),
        result.confirmed_at().map(str::to_owned),
    );
    if let Some(written_at) = result.written_at() {
        converted = converted.with_written_at(written_at);
    }
    converted
}

fn group_members<'a>(
    group: &GroupView,
    light_by_id: &'a BTreeMap<ResourceId, LightResource>,
) -> Result<Vec<&'a LightResource>, HueError> {
    let mut members = Vec::with_capacity(group.child_light_ids().len());
    for id in group.child_light_ids() {
        let light = light_by_id
            .get(id)
            .ok_or_else(|| HueError::validation("group member light was not found"))?;
        members.push(light);
    }
    Ok(members)
}

fn store_is_connected(store: &Store) -> bool {
    store.select(|state| state.listener_status() == ListenerStatus::Connected)
}

fn refresh_store_resources(store: &Store, service: &HueService) -> HueResult<()> {
    let resources = service.seed_resources()?;
    let snapshots = resources
        .into_iter()
        .map(ResourceSnapshot::from_event_resource)
        .collect();
    store
        .dispatch(StoreAction::ResourcesStored {
            replace: true,
            snapshots,
        })
        .map_err(map_state_log_error)
}

fn scheduler_selector(spec: &hue_scheduler::TargetSpec) -> HueResult<TargetSelector> {
    let kind = spec.kind().map(|kind| match kind {
        hue_scheduler::TargetKind::Light => TargetKind::Light,
        hue_scheduler::TargetKind::Room => TargetKind::Room,
        hue_scheduler::TargetKind::Zone => TargetKind::Zone,
    });
    if let Some(id) = spec.id() {
        let id = ResourceId::parse(id)
            .map_err(|error| HueError::validation(error.context().to_owned()))?;
        Ok(TargetSelector::from_id(id, kind))
    } else if let Some(name) = spec.name() {
        Ok(TargetSelector::from_name(name, kind))
    } else {
        Err(HueError::validation(
            "target selector must set exactly one of id or name",
        ))
    }
}

pub(crate) fn resolve_scheduler_targets(
    store: &Store,
    service: &HueService,
    targets: &[hue_scheduler::TargetSpec],
) -> HueResult<Vec<(hue_scheduler::TargetSpec, Vec<String>)>> {
    if targets.is_empty() {
        return Err(HueError::validation(
            "targets must contain at least one target",
        ));
    }
    if !store_is_connected(store) {
        refresh_store_resources(store, service)?;
    }
    let (lights, groups) = store.select(
        |state| -> HueResult<(Vec<LightResource>, Vec<GroupView>)> {
            let lights = state.lights()?;
            let groups = state.groups()?;
            Ok((lights, groups))
        },
    )?;
    let candidates = build_candidates(&lights, &groups);
    let light_by_id: BTreeMap<ResourceId, LightResource> = lights
        .into_iter()
        .map(|light| (light.id().clone(), light))
        .collect();
    let mut resolved = Vec::with_capacity(targets.len());
    let mut seen_lights = BTreeSet::new();
    for (index, spec) in targets.iter().enumerate() {
        let selector = scheduler_selector(spec)?;
        let target = resolve_target(&candidates, &selector)
            .map_err(|error| with_target_index(index, error))?;
        let light_ids: Vec<String> = match target {
            ResolvedTarget::Light(light) => vec![light.id().as_str().to_owned()],
            ResolvedTarget::Group(group) => {
                let members = group_members(&group, &light_by_id)
                    .map_err(|error| with_target_index(index, error))?;
                if members.is_empty() {
                    return Err(with_target_index(
                        index,
                        HueError::validation("group has no member lights"),
                    ));
                }
                members
                    .into_iter()
                    .map(|light| light.id().as_str().to_owned())
                    .collect()
            }
        };
        for light_id in &light_ids {
            if !seen_lights.insert(light_id.clone()) {
                return Err(with_target_index(
                    index,
                    HueError::validation("duplicate target: light"),
                ));
            }
        }
        resolved.push((spec.clone(), light_ids));
    }
    Ok(resolved)
}

pub(crate) fn capture_scheduler_baseline(
    store: &Store,
    service: &HueService,
    light_ids: &[String],
) -> HueResult<BTreeMap<String, Value>> {
    let mut lights = BTreeMap::new();
    for light_id in light_ids {
        let id = ResourceId::parse(light_id)
            .map_err(|error| HueError::validation(error.context().to_owned()))?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id);
        let observed = match store.select(|state| {
            state
                .resource(&key)
                .map(|snapshot| observed_state(snapshot))
        }) {
            Some(fields) => Value::Object(fields),
            None => {
                let snapshot = fetch_snapshot(service, &key)?;
                let fields = observed_state(&snapshot);
                store
                    .dispatch(StoreAction::ResourcesStored {
                        replace: false,
                        snapshots: vec![snapshot],
                    })
                    .map_err(map_state_log_error)?;
                Value::Object(fields)
            }
        };
        lights.insert(light_id.clone(), observed);
    }
    Ok(lights)
}

pub(crate) fn read_scheduler_observed_state(
    store: &Store,
    service: &HueService,
    light_ids: &[String],
    max_age_ms: u64,
) -> HueResult<BTreeMap<String, Value>> {
    let cutoff = store
        .now()
        .checked_sub(Duration::from_millis(max_age_ms))
        .unwrap_or(UNIX_EPOCH);
    let threshold = crate::state_log::format_timestamp(cutoff);
    let mut lights = BTreeMap::new();
    for light_id in light_ids {
        let id = ResourceId::parse(light_id)
            .map_err(|error| HueError::validation(error.context().to_owned()))?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id);
        let fields = match store.select(|state| {
            state.resource(&key).and_then(|snapshot| {
                let updated_at = snapshot.updated_at();
                if updated_at.is_empty() || updated_at < threshold.as_str() {
                    None
                } else {
                    Some(observed_state(snapshot))
                }
            })
        }) {
            Some(fields) => fields,
            None => {
                let snapshot = fetch_snapshot(service, &key)?;
                let fields = observed_state(&snapshot);
                store
                    .dispatch(StoreAction::ResourcesStored {
                        replace: false,
                        snapshots: vec![snapshot],
                    })
                    .map_err(map_state_log_error)?;
                fields
            }
        };
        lights.insert(light_id.clone(), Value::Object(fields));
    }
    Ok(lights)
}

fn parse_optional_timestamp(value: Option<&str>) -> Option<u64> {
    value.and_then(|text| parse_utc_timestamp(text).ok())
}

fn scheduler_target_status(status: WriteStatus, skipped: bool) -> TargetResultStatus {
    if skipped {
        return TargetResultStatus::SkippedOff;
    }
    match status {
        WriteStatus::AppliedVerified | WriteStatus::Unchanged => TargetResultStatus::AppliedVerified,
        WriteStatus::AppliedUnverified => TargetResultStatus::AppliedUnverified,
        WriteStatus::Partial => TargetResultStatus::Partial,
        WriteStatus::Rejected | WriteStatus::TransportError => TargetResultStatus::Rejected,
    }
}

fn scheduled_target_result(
    result: TargetWriteResult,
    transition_duration_ms: Option<u32>,
) -> TargetResult {
    let light_id = result.resource_id().as_str().to_owned();
    let written_at_ms = parse_optional_timestamp(result.written_at());
    let confirmed_at_ms = parse_optional_timestamp(result.confirmed_at());
    let status = scheduler_target_status(result.status(), result.skipped());
    let mut diagnostics = result.diagnostics().to_vec();
    if diagnostics.is_empty() {
        if let Some(error) = result.error() {
            diagnostics.push(error.context().to_owned());
        }
    }
    let base_ms = written_at_ms.unwrap_or(0);
    let attempts = result
        .verification_attempts()
        .iter()
        .map(|attempt| {
            VerificationCheck::new(
                base_ms.saturating_add(attempt.at_ms()),
                attempt.observed().clone(),
            )
        })
        .collect();
    let transition_duration_ms = match status {
        TargetResultStatus::AppliedVerified | TargetResultStatus::AppliedUnverified => {
            transition_duration_ms.filter(|duration| *duration > 0)
        }
        _ => None,
    };
    let transition_ends_at_ms = written_at_ms.and_then(|written| {
        transition_duration_ms
            .map(|duration| written.saturating_add(u64::from(duration)))
    });
    let mut mapped = TargetResult::new(light_id, status)
        .with_skipped(result.skipped())
        .with_changed_fields(result.changed_fields().to_vec())
        .with_diagnostics(diagnostics)
        .with_verified(result.verified(), attempts)
        .with_timing(
            written_at_ms,
            confirmed_at_ms,
            transition_duration_ms,
            transition_ends_at_ms,
        );
    if !result.pre_state().is_null() {
        mapped = mapped.with_pre_state(result.pre_state().clone());
    }
    if !result.post_state().is_null() {
        mapped = mapped.with_post_state(result.post_state().clone());
    }
    mapped
}

impl ScheduledWriteExecutor for HueStoreBackend {
    fn execute_scheduled_write(
        &self,
        request: &ScheduledWriteRequest,
    ) -> Result<ScheduledWriteOutcome, HostError> {
        let mut targets = Vec::with_capacity(request.writes().len());
        let mut durations = BTreeMap::new();
        for write in request.writes() {
            let id = ResourceId::parse(write.light_id())
                .map_err(|error| HostError::new(error.context().to_owned()))?;
            let duration_ms = write
                .state()
                .dynamics()
                .and_then(DynamicsState::duration_ms);
            durations.insert(write.light_id().to_owned(), duration_ms);
            targets.push(TargetWrite::new(
                TargetSelector::from_id(id, Some(TargetKind::Light)),
                write.state().clone(),
            ));
        }
        let settings = request.verification();
        let verification = if settings.is_enabled() {
            Verification::enabled_with(
                hue_tools::DEFAULT_VERIFY_POLL_MS,
                Some(settings.max_ms()),
            )
        } else {
            Verification::disabled()
        };
        let results = self
            .set_targets_with_verification(&targets, verification)
            .map_err(|error| HostError::new(error.context().to_owned()))?;
        let mapped = results
            .into_iter()
            .map(|result| {
                let duration_ms = durations
                    .get(result.resource_id().as_str())
                    .copied()
                    .flatten();
                scheduled_target_result(result, duration_ms)
            })
            .collect();
        Ok(ScheduledWriteOutcome::new(mapped))
    }
}

enum WritePlan {
    Light {
        id: ResourceId,
        state: LightState,
    },
    Grouped {
        grouped_light_id: ResourceId,
        state: GroupedLightState,
        affected_light_ids: Vec<String>,
        skipped_light_ids: Vec<String>,
    },
    Skipped {
        id: ResourceId,
        state: LightState,
    },
}

struct PendingWrite {
    index: usize,
    key: ResourceKey,
    requested: Map<String, Value>,
}

struct WorkingResult {
    resource_id: ResourceId,
    resource_type: ResourceType,
    path: WritePath,
    state: TargetState,
    verified: bool,
    observed: Value,
    error: Option<HueError>,
    diagnostics: Vec<String>,
    skipped: bool,
    status: WriteStatus,
    reason: WriteReason,
    pre_state: Value,
    expected: Value,
    post_state: Value,
    changed_fields: Vec<String>,
    affected_light_ids: Vec<String>,
    skipped_light_ids: Vec<String>,
    written_at: Option<String>,
    verification_attempts: Vec<VerificationAttempt>,
    confirmed_at: Option<String>,
    verification_disabled: bool,
}

fn push_attempt(
    attempts: &mut Vec<VerificationAttempt>,
    started: &Instant,
    observed: Value,
) {
    if attempts.len() < MAX_VERIFICATION_ATTEMPTS {
        let elapsed = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
        attempts.push(VerificationAttempt::new(elapsed, observed));
    }
}

fn adjusted_brightness(current: f64, adjustment: BrightnessAdjustment) -> f64 {
    let raw = match adjustment {
        BrightnessAdjustment::Factor(factor) => current * factor,
        BrightnessAdjustment::Delta(delta) => current + delta,
    };
    raw.round().clamp(BRIGHTNESS_MIN, BRIGHTNESS_MAX)
}

fn scene_action_fields(action: &SceneActionState) -> Map<String, Value> {
    let mut fields = Map::new();
    if let Some(on) = action.on() {
        fields.insert("on".to_owned(), json!({"on": on.on()}));
    }
    if let Some(dimming) = action.dimming() {
        fields.insert(
            "dimming".to_owned(),
            json!({"brightness": dimming.brightness()}),
        );
    }
    if let Some(color_temperature) = action.color_temperature() {
        if let Some(mirek) = color_temperature.mirek() {
            fields.insert("color_temperature".to_owned(), json!({"mirek": mirek}));
        }
    }
    if let Some(color) = action.color() {
        fields.insert(
            "color".to_owned(),
            json!({"xy": {"x": color.xy().x(), "y": color.xy().y()}}),
        );
    }
    fields
}

fn expected_scene_lights(
    scene: &SceneResource,
    recall: &SceneRecall,
) -> BTreeMap<ResourceId, Map<String, Value>> {
    let mut expected: BTreeMap<ResourceId, Map<String, Value>> = BTreeMap::new();
    for action in scene.actions() {
        if action.target().rtype() != ResourceType::Light.as_str() {
            continue;
        }
        let fields = expected
            .entry(action.target().rid().clone())
            .or_default();
        for (name, value) in scene_action_fields(action.action()) {
            fields.insert(name, value);
        }
    }
    if let Some(dimming) = recall.dimming() {
        let dimming = json!({"brightness": dimming.brightness()});
        for fields in expected.values_mut() {
            fields.insert("dimming".to_owned(), dimming.clone());
        }
    }
    expected
}

struct PendingRecallLight {
    index: usize,
    key: ResourceKey,
    expected: Map<String, Value>,
}

struct WorkingRecallLight {
    id: ResourceId,
    verified: bool,
    observed: Value,
    error: Option<HueError>,
}

pub type ConfirmationSleeper = Arc<dyn Fn(Duration) + Send + Sync>;

#[derive(Debug, Clone)]
struct ObservedTransition {
    started_at: SystemTime,
    ends_at: SystemTime,
    duration_ms: u32,
    expected_state: Option<Map<String, Value>>,
}

pub(crate) struct TransitionLookup {
    pub(crate) remaining_ms: u64,
    pub(crate) expected_state: Option<Map<String, Value>>,
}

pub(crate) struct TransitionLedger {
    transitions: Mutex<BTreeMap<ResourceKey, ObservedTransition>>,
}

impl TransitionLedger {
    pub(crate) fn new() -> Self {
        Self {
            transitions: Mutex::new(BTreeMap::new()),
        }
    }

    fn record(
        &self,
        targets: &[(ResourceKey, Option<Map<String, Value>>)],
        started_at: SystemTime,
        duration_ms: u32,
    ) {
        let mut guard = self
            .transitions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        guard.retain(|_, transition| transition.ends_at > started_at);
        if duration_ms == 0 {
            for (key, _) in targets {
                guard.remove(key);
            }
            return;
        }
        let ends_at = started_at + Duration::from_millis(u64::from(duration_ms));
        for (key, expected_state) in targets {
            guard.insert(
                key.clone(),
                ObservedTransition {
                    started_at,
                    ends_at,
                    duration_ms,
                    expected_state: expected_state.clone(),
                },
            );
        }
    }

    fn collect(
        &self,
        keys: &[ResourceKey],
        now: impl FnOnce() -> SystemTime,
    ) -> BTreeMap<String, TransitionTiming> {
        let mut guard = self
            .transitions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if guard.is_empty() {
            return BTreeMap::new();
        }
        let now = now();
        guard.retain(|_, transition| transition.ends_at > now);
        keys.iter()
            .filter_map(|key| {
                let transition = guard.get(key)?;
                let remaining = transition
                    .ends_at
                    .duration_since(now)
                    .unwrap_or_default();
                let remaining_ms =
                    u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX);
                Some((
                    key.id().as_str().to_owned(),
                    TransitionTiming::new(
                        transition.duration_ms,
                        crate::state_log::format_timestamp(transition.started_at),
                        crate::state_log::format_timestamp(transition.ends_at),
                        remaining_ms,
                    ),
                ))
            })
            .collect()
    }

    pub(crate) fn tracked(
        &self,
        key: &ResourceKey,
        now: SystemTime,
    ) -> Option<TransitionLookup> {
        let guard = self
            .transitions
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let transition = guard.get(key)?;
        if transition.ends_at <= now {
            return None;
        }
        let remaining = transition
            .ends_at
            .duration_since(now)
            .unwrap_or_default();
        Some(TransitionLookup {
            remaining_ms: u64::try_from(remaining.as_millis()).unwrap_or(u64::MAX),
            expected_state: transition.expected_state.clone(),
        })
    }
}

pub struct HueStoreBackend {
    store: Store,
    service: Arc<HueService>,
    confirmation_timeout: Duration,
    confirmation_sleeper: ConfirmationSleeper,
    call_metrics: Arc<CallMetricsState>,
    transitions: Arc<TransitionLedger>,
    scheduler: Option<Arc<SchedulerControl>>,
}

impl HueStoreBackend {
    pub fn new(
        store: Store,
        service: Arc<HueService>,
        confirmation_timeout: Duration,
        confirmation_sleeper: ConfirmationSleeper,
        call_metrics: Arc<CallMetricsState>,
        scheduler: Option<Arc<SchedulerControl>>,
        transitions: Arc<TransitionLedger>,
    ) -> Self {
        Self {
            store,
            service,
            confirmation_timeout,
            confirmation_sleeper,
            call_metrics,
            transitions,
            scheduler,
        }
    }

    fn scheduler_control(&self) -> Result<&SchedulerControl, ControlError> {
        self.scheduler.as_deref().ok_or_else(|| {
            ControlError::Host(HostError::new("scheduler store is not configured"))
        })
    }

    fn record_transitions(
        &self,
        targets: &[(ResourceKey, Option<Map<String, Value>>)],
        started_at: SystemTime,
        duration_ms: u32,
    ) {
        self.transitions.record(targets, started_at, duration_ms);
    }

    fn collect_transitions(
        &self,
        keys: &[ResourceKey],
    ) -> BTreeMap<String, TransitionTiming> {
        self.transitions.collect(keys, || self.store.now())
    }

    fn with_group_transition_aliases(
        mut transitions: BTreeMap<String, TransitionTiming>,
        groups: &[GroupView],
    ) -> BTreeMap<String, TransitionTiming> {
        for group in groups {
            if transitions.contains_key(group.id().as_str()) {
                continue;
            }
            let alias = group
                .grouped_light()
                .and_then(|grouped| transitions.get(grouped.id().as_str()).cloned());
            if let Some(alias) = alias {
                transitions.insert(group.id().as_str().to_owned(), alias);
            }
        }
        transitions
    }

    fn group_transition_keys(group: &GroupView) -> Vec<ResourceKey> {
        let mut keys = vec![ResourceKey::new(
            group.kind().as_str(),
            group.id().clone(),
        )];
        if let Some(grouped) = group.grouped_light() {
            keys.push(ResourceKey::new(
                ResourceType::GroupedLight.as_str(),
                grouped.id().clone(),
            ));
        }
        keys
    }

    fn mark_event(&self) {
        self.mark_event_at(self.store.now());
    }

    fn mark_event_at(&self, at: std::time::SystemTime) {
        self.call_metrics.mark_event(at);
    }

    fn sleep(&self, duration: Duration) {
        (self.confirmation_sleeper)(duration);
    }

    fn connected(&self) -> bool {
        self.store
            .select(|state| state.listener_status() == ListenerStatus::Connected)
    }

    fn dispatch(&self, action: StoreAction) -> HueResult<()> {
        self.store.dispatch(action).map_err(map_state_log_error)
    }

    fn store_resources(
        &self,
        replace: bool,
        snapshots: Vec<ResourceSnapshot>,
    ) -> HueResult<()> {
        self.dispatch(StoreAction::ResourcesStored {
            replace,
            snapshots,
        })
    }

    fn refresh_all(&self) -> HueResult<()> {
        let resources = self.service.seed_resources()?;
        let snapshots = resources
            .into_iter()
            .map(ResourceSnapshot::from_event_resource)
            .collect();
        self.store_resources(true, snapshots)
    }

    fn read_timestamp(&self, resource_types: &[&str]) -> String {
        self.store
            .select(|state| {
                state
                    .newest_updated_at(resource_types)
                    .map(str::to_owned)
            })
            .unwrap_or_else(|| self.store.now_timestamp())
    }

    fn snapshot_timestamp(&self, key: &ResourceKey) -> String {
        self.store
            .select(|state| {
                state
                    .resource(key)
                    .map(|snapshot| snapshot.updated_at().to_owned())
            })
            .filter(|updated_at| !updated_at.is_empty())
            .unwrap_or_else(|| self.store.now_timestamp())
    }

    fn resource_types_fresh(&self, resource_types: &[&str], max_age_ms: u64) -> bool {
        let threshold = self.max_age_threshold(max_age_ms);
        let newest = self.store.select(|state| {
            state
                .newest_updated_at(resource_types)
                .map(str::to_owned)
        });
        newest
            .map(|timestamp| timestamp >= threshold)
            .unwrap_or(false)
    }

    fn read_list_with_freshness<T>(
        &self,
        resource_types: &[&str],
        fresh: bool,
        max_age_ms: Option<u64>,
        selector: impl FnOnce(
            &crate::state::StoreState,
        ) -> Result<(T, Vec<ResourceKey>), HueError>,
    ) -> HueResult<HueReadResult<T>> {
        let connected = self.connected();
        let cache_allowed = connected
            && !fresh
            && max_age_ms
                .map(|max_age| self.resource_types_fresh(resource_types, max_age))
                .unwrap_or(true);
        if !cache_allowed {
            self.refresh_all()?;
        }
        let (value, keys) = self.store.select(selector)?;
        let as_of = self.read_timestamp(resource_types);
        let source = if cache_allowed {
            HueReadSource::Cache
        } else {
            HueReadSource::Live
        };
        let cutoff = max_age_ms.map(|max_age| self.max_age_threshold(max_age));
        let freshness = self.build_freshness(
            &keys,
            source,
            &as_of,
            cutoff.as_deref(),
            connected,
        );
        Ok(HueReadResult::new(value, source, as_of).with_freshness(freshness))
    }

    fn read_single_with_freshness<T>(
        &self,
        key: &ResourceKey,
        fresh: bool,
        max_age_ms: Option<u64>,
        selector: impl Fn(&crate::state::StoreState) -> Result<T, HueError>,
    ) -> HueResult<HueReadResult<T>> {
        let listener_connected = self.connected();
        let cache_allowed = !fresh
            && max_age_ms
                .map(|max_age| self.resource_cache_is_fresh(key, max_age))
                .unwrap_or(true);
        let cutoff = max_age_ms.map(|max_age| self.max_age_threshold(max_age));
        if listener_connected && cache_allowed {
            let cached = self.store.select(|state| {
                selector(state).map(|value| {
                    (
                        value,
                        state
                            .resource(key)
                            .map(|snapshot| snapshot.updated_at().to_owned()),
                    )
                })
            });
            if let Ok((value, updated_at)) = cached {
                let as_of = updated_at
                    .filter(|updated_at| !updated_at.is_empty())
                    .unwrap_or_else(|| self.store.now_timestamp());
                let freshness = self.build_freshness(
                    std::slice::from_ref(key),
                    HueReadSource::Cache,
                    &as_of,
                    cutoff.as_deref(),
                    listener_connected,
                );
                return Ok(HueReadResult::new(value, HueReadSource::Cache, as_of)
                    .with_freshness(freshness));
            }
        }
        self.refresh_all()?;
        let value = self.store.select(&selector)?;
        let as_of = self.snapshot_timestamp(key);
        let freshness = self.build_freshness(
            std::slice::from_ref(key),
            HueReadSource::Live,
            &as_of,
            cutoff.as_deref(),
            listener_connected,
        );
        Ok(HueReadResult::new(value, HueReadSource::Live, as_of).with_freshness(freshness))
    }

    fn build_freshness(
        &self,
        keys: &[ResourceKey],
        source: HueReadSource,
        fallback_as_of: &str,
        stale_before: Option<&str>,
        listener_connected: bool,
    ) -> BTreeMap<String, Freshness> {
        let entries: Vec<(String, String)> = self
            .store
            .select(|state| {
                keys.iter()
                    .map(|key| {
                        let timestamp = state
                            .resource(key)
                            .map(|snapshot| snapshot.updated_at().to_owned())
                            .filter(|value| !value.is_empty())
                            .unwrap_or_else(|| fallback_as_of.to_owned());
                        (key.id().as_str().to_owned(), timestamp)
                    })
                    .collect::<Vec<(String, String)>>()
            });
        let newest = entries
            .iter()
            .map(|(_, timestamp)| timestamp.as_str())
            .max()
            .unwrap_or(fallback_as_of)
            .to_owned();
        entries
            .into_iter()
            .map(|(id, timestamp)| {
                let stale = timestamp < newest
                    || (source == HueReadSource::Cache && !listener_connected)
                    || stale_before.is_some_and(|cutoff| timestamp.as_str() < cutoff);
                (id, Freshness::new(source, timestamp, stale))
            })
            .collect()
    }

    fn current_observed_map(&self, key: &ResourceKey) -> Option<Map<String, Value>> {
        self.store
            .select(|state| state.resource(key).map(|snapshot| observed_state(snapshot)))
    }

    fn matching_observed(
        &self,
        key: &ResourceKey,
        requested: &Map<String, Value>,
    ) -> Option<Value> {
        let observed = self.current_observed_map(key)?;
        if matches_requested(&observed, requested) {
            Some(Value::Object(observed))
        } else {
            None
        }
    }

    fn current_observed(&self, key: &ResourceKey) -> Value {
        self.current_observed_map(key)
            .map(Value::Object)
            .unwrap_or(Value::Null)
    }

    fn live_confirm(
        &self,
        key: &ResourceKey,
        requested: &Map<String, Value>,
    ) -> HueResult<(bool, Value)> {
        let snapshot = fetch_snapshot(&self.service, key)?;
        let observed = observed_state(&snapshot);
        let verified = matches_requested(&observed, requested);
        self.store_resources(false, vec![snapshot])?;
        Ok((verified, Value::Object(observed)))
    }

    fn observe_after_write(&self, key: &ResourceKey) -> Map<String, Value> {
        match fetch_snapshot(&self.service, key) {
            Ok(snapshot) => {
                let observed = observed_state(&snapshot);
                let _ = self.store_resources(false, vec![snapshot]);
                observed
            }
            Err(_) => self.current_observed_map(key).unwrap_or_default(),
        }
    }

    fn refresh_result_observed(&self, result: &mut WorkingResult) {
        let key = ResourceKey::new(result.resource_type.as_str(), result.resource_id.clone());
        result.observed = Value::Object(self.observe_after_write(&key));
    }

    fn confirm_write(
        &self,
        key: &ResourceKey,
        requested: &Map<String, Value>,
        verification: Verification,
    ) -> HueResult<(bool, Value, Vec<VerificationAttempt>)> {
        if !verification.is_enabled() {
            let observed = Value::Object(self.observe_after_write(key));
            return Ok((false, observed, Vec::new()));
        }
        let base_ms = u64::try_from(self.confirmation_timeout.as_millis()).unwrap_or(u64::MAX);
        let max = Duration::from_millis(verification.max_ms(base_ms));
        let poll = Duration::from_millis(verification.poll_ms());
        let started = Instant::now();
        let mut attempts = Vec::new();
        loop {
            let current = self.current_observed_map(key);
            let observed = value_from_map(current.as_ref());
            let matched = current
                .as_ref()
                .is_some_and(|map| matches_requested(map, requested));
            push_attempt(&mut attempts, &started, observed.clone());
            if matched {
                return Ok((true, observed, attempts));
            }
            if !self.connected() {
                let (verified, live_observed) = self.live_confirm(key, requested)?;
                push_attempt(&mut attempts, &started, live_observed.clone());
                return Ok((verified, live_observed, attempts));
            }
            let elapsed = started.elapsed();
            if elapsed >= max {
                return Ok((false, self.current_observed(key), attempts));
            }
            let remaining = max.saturating_sub(elapsed);
            self.sleep(remaining.min(poll));
        }
    }

    fn build_plans(&self, writes: &[TargetWrite]) -> HueResult<Vec<WritePlan>> {
        if writes.is_empty() {
            return Err(HueError::validation(
                "targets must contain at least one target",
            ));
        }
        for (index, write) in writes.iter().enumerate() {
            write
                .state()
                .validate()
                .map_err(|error| with_target_index(index, error))?;
        }
        if !self.connected() {
            self.refresh_all()?;
        }
        let (lights, groups) = self.store.select(
            |state| -> HueResult<(Vec<LightResource>, Vec<GroupView>)> {
                let lights = state.lights()?;
                let groups = state.groups()?;
                Ok((lights, groups))
            },
        )?;
        let candidates = build_candidates(&lights, &groups);
        let light_by_id: BTreeMap<ResourceId, LightResource> = lights
            .into_iter()
            .map(|light| (light.id().clone(), light))
            .collect();
        let mut plans = Vec::new();
        let mut written_keys = BTreeSet::new();
        for (index, write) in writes.iter().enumerate() {
            let target = resolve_target(&candidates, write.selector())
                .map_err(|error| with_target_index(index, error))?;
            let state = write.state();
            match target {
                ResolvedTarget::Light(light) => {
                    let id = light.id().clone();
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    if !written_keys.insert(key) {
                        return Err(with_target_index(
                            index,
                            HueError::validation("duplicate target: light"),
                        ));
                    }
                    plans.push(WritePlan::Light {
                        id,
                        state: state.clone(),
                    });
                }
                ResolvedTarget::Group(group) => {
                    let grouped_state = grouped_state_from_light(state)
                        .map_err(|error| with_target_index(index, error))?;
                    let members = group_members(&group, &light_by_id)
                        .map_err(|error| with_target_index(index, error))?;
                    let has_off_member = members.iter().any(|light| !light.on().on());
                    let requests_on = state.on().is_some_and(|on| on.on());
                    let grouped_target = if has_off_member && requests_on {
                        None
                    } else {
                        group.grouped_light()
                    };
                    if let Some(grouped_light) = grouped_target {
                        let id = grouped_light.id().clone();
                        let key =
                            ResourceKey::new(ResourceType::GroupedLight.as_str(), id.clone());
                        if !written_keys.insert(key) {
                            return Err(with_target_index(
                                index,
                                HueError::validation("duplicate target: grouped_light"),
                            ));
                        }
                        let mut affected_light_ids = Vec::new();
                        let mut skipped_light_ids = Vec::new();
                        for member in &members {
                            let member_id = member.id().as_str().to_owned();
                            if member.on().on() {
                                affected_light_ids.push(member_id);
                            } else {
                                skipped_light_ids.push(member_id);
                            }
                        }
                        plans.push(WritePlan::Grouped {
                            grouped_light_id: id,
                            state: grouped_state,
                            affected_light_ids,
                            skipped_light_ids,
                        });
                    } else {
                        if members.is_empty() {
                            return Err(with_target_index(
                                index,
                                HueError::validation(
                                    "group has no grouped light or member lights",
                                ),
                            ));
                        }
                        for member in members {
                            let id = member.id().clone();
                            let key =
                                ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                            if !written_keys.insert(key) {
                                return Err(with_target_index(
                                    index,
                                    HueError::validation("duplicate target: light"),
                                ));
                            }
                            plans.push(WritePlan::Light {
                                id,
                                state: state.clone(),
                            });
                        }
                    }
                }
            }
        }
        Ok(plans)
    }

    fn build_adjust_plans(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<WritePlan>> {
        if targets.is_empty() {
            return Err(HueError::validation(
                "targets must contain at least one target",
            ));
        }
        DynamicsState::new().with_duration(duration).validate()?;
        if !self.connected() {
            self.refresh_all()?;
        }
        let (lights, groups) = self.store.select(
            |state| -> HueResult<(Vec<LightResource>, Vec<GroupView>)> {
                let lights = state.lights()?;
                let groups = state.groups()?;
                Ok((lights, groups))
            },
        )?;
        let candidates = build_candidates(&lights, &groups);
        let light_by_id: BTreeMap<ResourceId, LightResource> = lights
            .into_iter()
            .map(|light| (light.id().clone(), light))
            .collect();
        let mut plans = Vec::new();
        let mut written_keys = BTreeSet::new();
        for (index, selector) in targets.iter().enumerate() {
            let target = resolve_target(&candidates, selector)
                .map_err(|error| with_target_index(index, error))?;
            let target_lights: Vec<LightResource> = match target {
                ResolvedTarget::Light(light) => vec![light],
                ResolvedTarget::Group(group) => {
                    let members = group_members(&group, &light_by_id)
                        .map_err(|error| with_target_index(index, error))?;
                    if members.is_empty() {
                        return Err(with_target_index(
                            index,
                            HueError::validation("group has no member lights"),
                        ));
                    }
                    members.into_iter().cloned().collect()
                }
            };
            for light in target_lights {
                let id = light.id().clone();
                let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                if !written_keys.insert(key) {
                    return Err(with_target_index(
                        index,
                        HueError::validation("duplicate target: light"),
                    ));
                }
                let brightness = light
                    .dimming()
                    .ok_or_else(|| {
                        with_target_index(index, HueError::validation("light has no brightness"))
                    })?
                    .brightness();
                let adjusted = adjusted_brightness(brightness, adjustment);
                let dimming = DimmingState::new(adjusted)
                    .map_err(|error| with_target_index(index, error))?;
                let state = LightState::new()
                    .with_dimming(dimming)
                    .with_dynamics(DynamicsState::new().with_duration(duration));
                if !include_off && !light.on().on() {
                    plans.push(WritePlan::Skipped { id, state });
                } else {
                    plans.push(WritePlan::Light { id, state });
                }
            }
        }
        Ok(plans)
    }

    fn confirm_scene_lights(
        &self,
        expected: BTreeMap<ResourceId, Map<String, Value>>,
    ) -> Vec<SceneLightResult> {
        let mut results: Vec<WorkingRecallLight> = expected
            .keys()
            .cloned()
            .map(|id| WorkingRecallLight {
                id,
                verified: false,
                observed: Value::Null,
                error: None,
            })
            .collect();
        let mut pending: Vec<PendingRecallLight> = expected
            .into_iter()
            .enumerate()
            .map(|(index, (id, expected))| PendingRecallLight {
                index,
                key: ResourceKey::new(ResourceType::Light.as_str(), id),
                expected,
            })
            .collect();
        if !pending.is_empty() {
            let started = Instant::now();
            loop {
                let mut remaining = Vec::new();
                for item in pending.drain(..) {
                    if let Some(observed) = self.matching_observed(&item.key, &item.expected) {
                        let result = &mut results[item.index];
                        result.verified = true;
                        result.observed = observed;
                    } else {
                        remaining.push(item);
                    }
                }
                pending = remaining;
                if pending.is_empty() {
                    break;
                }
                if !self.connected() {
                    for item in pending.drain(..) {
                        let result = &mut results[item.index];
                        match self.live_confirm(&item.key, &item.expected) {
                            Ok((verified, observed)) => {
                                result.verified = verified;
                                result.observed = observed;
                            }
                            Err(error) => {
                                result.verified = false;
                                result.observed = self.current_observed(&item.key);
                                result.error = Some(error);
                            }
                        }
                    }
                    break;
                }
                let elapsed = started.elapsed();
                if elapsed >= self.confirmation_timeout {
                    for item in pending.drain(..) {
                        let result = &mut results[item.index];
                        result.verified = false;
                        result.observed = self.current_observed(&item.key);
                    }
                    break;
                }
                let remaining_time = self.confirmation_timeout.saturating_sub(elapsed);
                self.sleep(remaining_time.min(CONFIRMATION_POLL_INTERVAL));
            }
        }
        for result in &mut results {
            if !result.verified && result.error.is_none() {
                let key = ResourceKey::new(ResourceType::Light.as_str(), result.id.clone());
                result.observed = Value::Object(self.observe_after_write(&key));
            }
        }
        results
            .into_iter()
            .map(|result| {
                SceneLightResult::new(
                    result.id,
                    result.verified,
                    result.observed,
                    result.error,
                )
            })
            .collect()
    }

    fn grouped_light_members(&self, grouped_light_id: &ResourceId) -> (Vec<String>, Vec<String>) {
        let collected = self.store.select(|state| -> HueResult<(Vec<String>, Vec<String>)> {
            let groups = state.groups()?;
            let lights = state.lights()?;
            let by_id: BTreeMap<ResourceId, LightResource> = lights
                .into_iter()
                .map(|light| (light.id().clone(), light))
                .collect();
            let mut affected = Vec::new();
            let mut skipped = Vec::new();
            for group in groups {
                let Some(grouped) = group.grouped_light() else {
                    continue;
                };
                if grouped.id() != grouped_light_id {
                    continue;
                }
                for member_id in group.child_light_ids() {
                    let Some(light) = by_id.get(member_id) else {
                        continue;
                    };
                    if light.on().on() {
                        affected.push(member_id.as_str().to_owned());
                    } else {
                        skipped.push(member_id.as_str().to_owned());
                    }
                }
                break;
            }
            Ok((affected, skipped))
        });
        collected.unwrap_or_default()
    }

    fn execute_plans(
        &self,
        plans: Vec<WritePlan>,
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let target_count = plans.len();
        let put_count = plans
            .iter()
            .filter(|plan| !matches!(plan, WritePlan::Skipped { .. }))
            .count();
        self.call_metrics.set_counts(target_count, put_count);
        let mut results = Vec::with_capacity(plans.len());
        let mut pending = Vec::new();
        let mut pending_transitions: Vec<(Vec<ResourceKey>, u32, Option<Map<String, Value>>)> =
            Vec::new();
        for plan in plans {
            match plan {
                WritePlan::Skipped { id, state } => {
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    let observed = self.current_observed(&key);
                    results.push(WorkingResult {
                        resource_id: id.clone(),
                        resource_type: ResourceType::Light,
                        path: WritePath::Lights,
                        state: TargetState::Light(state),
                        verified: false,
                        observed: observed.clone(),
                        error: None,
                        diagnostics: Vec::new(),
                        skipped: true,
                        status: WriteStatus::AppliedUnverified,
                        reason: WriteReason::NoStateEcho,
                        pre_state: observed.clone(),
                        expected: Value::Null,
                        post_state: observed,
                        changed_fields: Vec::new(),
                        affected_light_ids: Vec::new(),
                        skipped_light_ids: vec![id.as_str().to_owned()],
                        written_at: None,
                        verification_attempts: Vec::new(),
                        confirmed_at: None,
                        verification_disabled: false,
                    });
                }
                WritePlan::Light { id, state } => {
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    let pre_write = self.current_observed_map(&key);
                    let pre_state = value_from_map(pre_write.as_ref());
                    let requested = confirmation_fields(&state, pre_write.as_ref())?;
                    let expected = Value::Object(requested.clone());
                    let affected = vec![id.as_str().to_owned()];
                    let transition_duration = state
                        .dynamics()
                        .and_then(DynamicsState::duration_ms)
                        .unwrap_or(0);
                    match self.service.set_light(id.clone(), state.clone()) {
                        Ok(result) => {
                            let diagnostics = result.diagnostics().to_vec();
                            let resource_id = result.resource_id().clone();
                            let resource_type = result.resource_type();
                            let applied = result.into_state();
                            let index = results.len();
                            results.push(WorkingResult {
                                resource_id,
                                resource_type,
                                path: WritePath::Lights,
                                state: TargetState::Light(applied),
                                verified: false,
                                observed: Value::Null,
                                error: None,
                                diagnostics,
                                skipped: false,
                                status: WriteStatus::AppliedUnverified,
                                reason: WriteReason::NoStateEcho,
                                pre_state,
                                expected,
                                post_state: Value::Null,
                                changed_fields: Vec::new(),
                                affected_light_ids: affected,
                                skipped_light_ids: Vec::new(),
                                written_at: None,
                        verification_attempts: Vec::new(),
                        confirmed_at: None,
                        verification_disabled: false,
                            });
                            pending_transitions.push((
                                vec![key.clone()],
                                transition_duration,
                                Some(requested.clone()),
                            ));
                            pending.push(PendingWrite {
                                index,
                                key,
                                requested,
                            });
                        }
                        Err(error) => {
                            let observed = self.current_observed(&key);
                            let diagnostics = error.diagnostics().to_vec();
                            let (status, reason) = error_write_status_reason(&error);
                            let diff = changed_fields(&pre_state, &observed, &expected);
                            results.push(WorkingResult {
                                resource_id: id,
                                resource_type: ResourceType::Light,
                                path: WritePath::Lights,
                                state: TargetState::Light(state),
                                verified: false,
                                observed: observed.clone(),
                                error: Some(error),
                                diagnostics,
                                skipped: false,
                                status,
                                reason,
                                pre_state,
                                expected,
                                post_state: observed,
                                changed_fields: diff,
                                affected_light_ids: Vec::new(),
                                skipped_light_ids: Vec::new(),
                                written_at: None,
                        verification_attempts: Vec::new(),
                        confirmed_at: None,
                        verification_disabled: false,
                            });
                        }
                    }
                }
                WritePlan::Grouped {
                    grouped_light_id,
                    state,
                    affected_light_ids,
                    skipped_light_ids,
                } => {
                    let key = ResourceKey::new(
                        ResourceType::GroupedLight.as_str(),
                        grouped_light_id.clone(),
                    );
                    let pre_write = self.current_observed_map(&key);
                    let pre_state = value_from_map(pre_write.as_ref());
                    let requested = confirmation_fields(&state, pre_write.as_ref())?;
                    let expected = Value::Object(requested.clone());
                    let transition_duration = state
                        .dynamics()
                        .and_then(DynamicsState::duration_ms)
                        .unwrap_or(0);
                    let member_keys: Vec<ResourceKey> = affected_light_ids
                        .iter()
                        .map(|member| {
                            ResourceKey::new(
                                ResourceType::Light.as_str(),
                                ResourceId::parse(member).expect("member id is a resource id"),
                            )
                        })
                        .collect();
                    match self
                        .service
                        .set_group(grouped_light_id.clone(), state.clone())
                    {
                        Ok(result) => {
                            let diagnostics = result.diagnostics().to_vec();
                            let resource_id = result.resource_id().clone();
                            let resource_type = result.resource_type();
                            let applied = result.into_state();
                            let index = results.len();
                            results.push(WorkingResult {
                                resource_id,
                                resource_type,
                                path: WritePath::GroupedLight,
                                state: TargetState::Grouped(applied),
                                verified: false,
                                observed: Value::Null,
                                error: None,
                                diagnostics,
                                skipped: false,
                                status: WriteStatus::AppliedUnverified,
                                reason: WriteReason::NoStateEcho,
                                pre_state,
                                expected,
                                post_state: Value::Null,
                                changed_fields: Vec::new(),
                                affected_light_ids,
                                skipped_light_ids,
                                written_at: None,
                        verification_attempts: Vec::new(),
                        confirmed_at: None,
                        verification_disabled: false,
                            });
                            pending_transitions.push((
                                vec![key.clone()],
                                transition_duration,
                                Some(requested.clone()),
                            ));
                            if !member_keys.is_empty() {
                                let member_expected = if state.dimming_delta().is_some() {
                                    None
                                } else {
                                    Some(requested.clone())
                                };
                                pending_transitions.push((
                                    member_keys,
                                    transition_duration,
                                    member_expected,
                                ));
                            }
                            pending.push(PendingWrite {
                                index,
                                key,
                                requested,
                            });
                        }
                        Err(error) => {
                            let observed = self.current_observed(&key);
                            let diagnostics = error.diagnostics().to_vec();
                            let (status, reason) = error_write_status_reason(&error);
                            let diff = changed_fields(&pre_state, &observed, &expected);
                            results.push(WorkingResult {
                                resource_id: grouped_light_id,
                                resource_type: ResourceType::GroupedLight,
                                path: WritePath::GroupedLight,
                                state: TargetState::Grouped(state),
                                verified: false,
                                observed: observed.clone(),
                                error: Some(error),
                                diagnostics,
                                skipped: false,
                                status,
                                reason,
                                pre_state,
                                expected,
                                post_state: observed,
                                changed_fields: diff,
                                affected_light_ids,
                                skipped_light_ids,
                                written_at: None,
                        verification_attempts: Vec::new(),
                        confirmed_at: None,
                        verification_disabled: false,
                            });
                        }
                    }
                }
            }
        }
        if put_count > 0 {
            let accepted_at = self.store.now();
            let written_at = crate::state_log::format_timestamp(accepted_at);
            self.call_metrics.mark_accept(accepted_at);
            for (keys, duration_ms, expected_state) in &pending_transitions {
                let targets: Vec<(ResourceKey, Option<Map<String, Value>>)> = keys
                    .iter()
                    .map(|key| (key.clone(), expected_state.clone()))
                    .collect();
                self.record_transitions(&targets, accepted_at, *duration_ms);
            }
            for result in &mut results {
                if !result.skipped {
                    result.written_at = Some(written_at.clone());
                }
            }
        }
        if !pending.is_empty() {
            if !verification.is_enabled() {
                for item in pending.drain(..) {
                    let result = &mut results[item.index];
                    result.verified = false;
                    result.observed = self.current_observed(&item.key);
                    result.verification_disabled = true;
                    result.reason = WriteReason::VerificationDisabled;
                }
            } else {
                let base_ms =
                    u64::try_from(self.confirmation_timeout.as_millis()).unwrap_or(u64::MAX);
                let max = Duration::from_millis(verification.max_ms(base_ms));
                let poll = Duration::from_millis(verification.poll_ms());
                let started = Instant::now();
                loop {
                    let mut remaining_items = Vec::new();
                    for item in pending.drain(..) {
                        let current = self.current_observed_map(&item.key);
                        let observed = value_from_map(current.as_ref());
                        let matched = current
                            .as_ref()
                            .is_some_and(|map| matches_requested(map, &item.requested));
                        push_attempt(
                            &mut results[item.index].verification_attempts,
                            &started,
                            observed.clone(),
                        );
                        if matched {
                            let result = &mut results[item.index];
                            result.verified = true;
                            result.observed = observed;
                        } else {
                            remaining_items.push(item);
                        }
                    }
                    pending = remaining_items;
                    if pending.is_empty() {
                        break;
                    }
                    if !self.connected() {
                        for item in pending.drain(..) {
                            let result = &mut results[item.index];
                            match self.live_confirm(&item.key, &item.requested) {
                                Ok((verified, observed)) => {
                                    push_attempt(
                                        &mut result.verification_attempts,
                                        &started,
                                        observed.clone(),
                                    );
                                    result.verified = verified;
                                    result.observed = observed;
                                }
                                Err(error) => {
                                    result.verified = false;
                                    result.observed = self.current_observed(&item.key);
                                    result.error = Some(error);
                                }
                            }
                        }
                        break;
                    }
                    let elapsed = started.elapsed();
                    if elapsed >= max {
                        for item in pending.drain(..) {
                            let result = &mut results[item.index];
                            result.verified = false;
                            result.observed = self.current_observed(&item.key);
                        }
                        break;
                    }
                    let remaining_time = max.saturating_sub(elapsed);
                    self.sleep(remaining_time.min(poll));
                }
                let confirmed_at = self.store.now();
                self.mark_event_at(confirmed_at);
                let confirmed_at = crate::state_log::format_timestamp(confirmed_at);
                for result in &mut results {
                    if !result.skipped && result.verified {
                        result.confirmed_at = Some(confirmed_at.clone());
                    }
                }
            }
        }
        Ok(results
            .into_iter()
            .map(|mut result| {
                let skipped = result.skipped;
                if !skipped {
                    if !result.verified {
                        self.refresh_result_observed(&mut result);
                    }
                    result.post_state = result.observed.clone();
                    result.changed_fields =
                        changed_fields(&result.pre_state, &result.post_state, &result.expected);
                    if let Some(error) = &result.error {
                        let (mut status, reason) = error_write_status_reason(error);
                        if status == WriteStatus::Rejected && !result.changed_fields.is_empty() {
                            status = WriteStatus::Partial;
                        }
                        result.status = status;
                        result.reason = reason;
                    } else if result.verification_disabled {
                        result.status = WriteStatus::AppliedUnverified;
                        result.reason = WriteReason::VerificationDisabled;
                    } else {
                        let (status, reason) = verified_status_reason(result.verified);
                        result.status = status;
                        result.reason = reason;
                    }
                }
                let written_at = result.written_at;
                let verification_attempts = result.verification_attempts;
                let confirmed_at = result.confirmed_at;
                let built = TargetWriteResult::new(
                    result.resource_id,
                    result.resource_type,
                    result.path,
                    result.state,
                    result.verified,
                    result.observed,
                    result.error,
                    result.diagnostics,
                )
                .with_status_reason(result.status, result.reason)
                .with_states(
                    result.pre_state,
                    result.expected,
                    result.post_state,
                    result.changed_fields,
                )
                .with_verification(verification_attempts, confirmed_at)
                .with_light_ids(result.affected_light_ids, result.skipped_light_ids);
                let built = if let Some(written_at) = written_at {
                    built.with_written_at(written_at)
                } else {
                    built
                };
                if skipped {
                    built.with_skipped()
                } else {
                    built
                }
            })
            .collect())
    }
    fn max_age_threshold(&self, max_age_ms: u64) -> String {
        let now = self.store.now();
        let cutoff = now
            .checked_sub(Duration::from_millis(max_age_ms))
            .unwrap_or(UNIX_EPOCH);
        crate::state_log::format_timestamp(cutoff)
    }

    fn resource_cache_is_fresh(&self, key: &ResourceKey, max_age_ms: u64) -> bool {
        let threshold = self.max_age_threshold(max_age_ms);
        self.store.select(|state| {
            state
                .resource(key)
                .map(|snapshot| {
                    !snapshot.updated_at().is_empty()
                        && snapshot.updated_at() >= threshold.as_str()
                })
                .unwrap_or(false)
        })
    }

    fn group_cache_is_fresh(&self, id: &ResourceId, max_age_ms: u64) -> bool {
        let threshold = self.max_age_threshold(max_age_ms);
        let group_types = [
            ResourceType::Room.as_str(),
            ResourceType::Zone.as_str(),
            ResourceType::GroupedLight.as_str(),
            ResourceType::Light.as_str(),
        ];
        self.store.select(|state| {
            state.group(id).is_ok()
                && state
                    .newest_updated_at(&group_types)
                    .map(|timestamp| timestamp >= threshold.as_str())
                    .unwrap_or(false)
        })
    }

    fn list_lights_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<LightResource>>> {
        let result = self.read_list_with_freshness(
            &[ResourceType::Light.as_str()],
            fresh,
            max_age_ms,
            |state| {
                let lights = state.lights()?;
                let keys = lights
                    .iter()
                    .map(|light| {
                        ResourceKey::new(ResourceType::Light.as_str(), light.id().clone())
                    })
                    .collect();
                Ok((lights, keys))
            },
        )?;
        let keys: Vec<ResourceKey> = result
            .value()
            .iter()
            .map(|light| ResourceKey::new(ResourceType::Light.as_str(), light.id().clone()))
            .collect();
        let transitions = self.collect_transitions(&keys);
        Ok(result.with_transitions(transitions))
    }

    fn list_groups_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<GroupView>>> {
        let result = self.read_list_with_freshness(
            &[
                ResourceType::Room.as_str(),
                ResourceType::Zone.as_str(),
                ResourceType::GroupedLight.as_str(),
                ResourceType::Light.as_str(),
            ],
            fresh,
            max_age_ms,
            |state| {
                let groups = state.groups()?;
                let keys = groups
                    .iter()
                    .map(|group| ResourceKey::new(group.kind().as_str(), group.id().clone()))
                    .collect();
                Ok((groups, keys))
            },
        )?;
        let keys: Vec<ResourceKey> = result
            .value()
            .iter()
            .flat_map(Self::group_transition_keys)
            .collect();
        let transitions = Self::with_group_transition_aliases(
            self.collect_transitions(&keys),
            result.value(),
        );
        Ok(result.with_transitions(transitions))
    }

    fn list_scenes_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.read_list_with_freshness(
            &[ResourceType::Scene.as_str()],
            fresh,
            max_age_ms,
            |state| {
                let scenes = state.scenes()?;
                let keys = scenes
                    .iter()
                    .map(|scene| {
                        ResourceKey::new(ResourceType::Scene.as_str(), scene.id().clone())
                    })
                    .collect();
                Ok((scenes, keys))
            },
        )
    }

    fn list_smart_scenes_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.read_list_with_freshness(
            &[ResourceType::SmartScene.as_str()],
            fresh,
            max_age_ms,
            |state| {
                let scenes = state.smart_scenes()?;
                let keys = scenes
                    .iter()
                    .map(|scene| {
                        ResourceKey::new(ResourceType::SmartScene.as_str(), scene.id().clone())
                    })
                    .collect();
                Ok((scenes, keys))
            },
        )
    }

    fn read_smart_scene(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        let key = ResourceKey::new(ResourceType::SmartScene.as_str(), id.clone());
        self.read_single_with_freshness(&key, fresh, max_age_ms, |state| state.smart_scene(id))
    }

    fn list_behavior_scripts_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.read_list_with_freshness(
            &[ResourceType::BehaviorScript.as_str()],
            fresh,
            max_age_ms,
            |state| {
                let scripts = state.behavior_scripts()?;
                let keys = scripts
                    .iter()
                    .map(|script| {
                        ResourceKey::new(
                            ResourceType::BehaviorScript.as_str(),
                            script.id().clone(),
                        )
                    })
                    .collect();
                Ok((scripts, keys))
            },
        )
    }

    fn read_behavior_script(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        let key = ResourceKey::new(ResourceType::BehaviorScript.as_str(), id.clone());
        self.read_single_with_freshness(&key, fresh, max_age_ms, |state| {
            state.behavior_script(id)
        })
    }

    fn list_behavior_instances_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.read_list_with_freshness(
            &[ResourceType::BehaviorInstance.as_str()],
            fresh,
            max_age_ms,
            |state| {
                let instances = state.behavior_instances()?;
                let keys = instances
                    .iter()
                    .map(|instance| {
                        ResourceKey::new(
                            ResourceType::BehaviorInstance.as_str(),
                            instance.id().clone(),
                        )
                    })
                    .collect();
                Ok((instances, keys))
            },
        )
    }

    fn read_behavior_instance(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        let key = ResourceKey::new(ResourceType::BehaviorInstance.as_str(), id.clone());
        self.read_single_with_freshness(&key, fresh, max_age_ms, |state| {
            state.behavior_instance(id)
        })
    }

    fn list_resources_with(
        &self,
        resource_type: DiagnosticResourceType,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        let type_name = resource_type.as_str();
        self.read_list_with_freshness(&[type_name], fresh, max_age_ms, |state| {
            let resources = state.event_resources(type_name)?;
            let keys = resources
                .iter()
                .map(|resource| ResourceKey::new(type_name, resource.id().clone()))
                .collect();
            Ok((resources, keys))
        })
    }

    fn read_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<EventResource>> {
        let key = ResourceKey::new(resource_type.as_str(), id.clone());
        self.read_single_with_freshness(&key, fresh, max_age_ms, |state| {
            state.event_resource(resource_type.as_str(), id)
        })
    }

    fn bridge_info_with(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BridgeResource>> {
        let listener_connected = self.connected();
        let cache_allowed = listener_connected
            && !fresh
            && max_age_ms
                .map(|max_age| {
                    let threshold = self.max_age_threshold(max_age);
                    self.store
                        .select(|state| {
                            state
                                .newest_updated_at(&[ResourceType::Bridge.as_str()])
                                .map(|timestamp| timestamp >= threshold.as_str())
                                .unwrap_or(false)
                        })
                })
                .unwrap_or(true);
        let cutoff = max_age_ms.map(|max_age| self.max_age_threshold(max_age));
        if cache_allowed {
            let cached = self.store.select(|state| {
                state.bridge_info().map(|bridge| {
                    let as_of = state
                        .newest_updated_at(&[ResourceType::Bridge.as_str()])
                        .map(str::to_owned);
                    (bridge, as_of)
                })
            });
            if let Ok((bridge, as_of)) = cached {
                let as_of = as_of.unwrap_or_else(|| self.store.now_timestamp());
                let key = ResourceKey::new(ResourceType::Bridge.as_str(), bridge.id().clone());
                let freshness = self.build_freshness(
                    &[key],
                    HueReadSource::Cache,
                    &as_of,
                    cutoff.as_deref(),
                    listener_connected,
                );
                return Ok(
                    HueReadResult::new(bridge, HueReadSource::Cache, as_of)
                        .with_freshness(freshness),
                );
            }
        }
        let bridge = self.service.bridge_info()?;
        let snapshot = snapshot_from_serializable(&bridge)?;
        self.store_resources(false, vec![snapshot])?;
        let as_of = self.read_timestamp(&[ResourceType::Bridge.as_str()]);
        let key = ResourceKey::new(ResourceType::Bridge.as_str(), bridge.id().clone());
        let freshness = self.build_freshness(
            &[key],
            HueReadSource::Live,
            &as_of,
            cutoff.as_deref(),
            listener_connected,
        );
        Ok(HueReadResult::new(bridge, HueReadSource::Live, as_of).with_freshness(freshness))
    }

    fn read_light(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<LightResource>> {
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        let listener_connected = self.connected();
        let cache_allowed = !fresh
            && max_age_ms
                .map(|max_age| self.resource_cache_is_fresh(&key, max_age))
                .unwrap_or(true);
        let cutoff = max_age_ms.map(|max_age| self.max_age_threshold(max_age));
        if listener_connected && cache_allowed {
            let cached = self.store.select(|state| {
                state.light(id).map(|light| {
                    let as_of = state
                        .resource(&key)
                        .map(|snapshot| snapshot.updated_at().to_owned());
                    (light, as_of)
                })
            });
            if let Ok((light, as_of)) = cached {
                let as_of = as_of
                    .filter(|updated_at| !updated_at.is_empty())
                    .unwrap_or_else(|| self.store.now_timestamp());
                let freshness = self.build_freshness(
                    &[key.clone()],
                    HueReadSource::Cache,
                    &as_of,
                    cutoff.as_deref(),
                    listener_connected,
                );
                let transitions = self.collect_transitions(&[key]);
                return Ok(
                    HueReadResult::new(light, HueReadSource::Cache, as_of)
                        .with_freshness(freshness)
                        .with_transitions(transitions),
                );
            }
        }
        self.dispatch(StoreAction::LiveFetchStarted { key: key.clone() })?;
        if let Some(FetchStatus::Failed(error)) = self
            .store
            .select(|state| state.fetch_status(&key).cloned())
        {
            return Err(error);
        }
        let light = self.store.select(|state| state.light(id))?;
        let as_of = self.snapshot_timestamp(&key);
        let freshness = self.build_freshness(
            &[key.clone()],
            HueReadSource::Live,
            &as_of,
            cutoff.as_deref(),
            listener_connected,
        );
        let transitions = self.collect_transitions(&[key]);
        Ok(HueReadResult::new(light, HueReadSource::Live, as_of)
            .with_freshness(freshness)
            .with_transitions(transitions))
    }

    fn read_group(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<GroupView>> {
        let group_types = [
            ResourceType::Room.as_str(),
            ResourceType::Zone.as_str(),
            ResourceType::GroupedLight.as_str(),
            ResourceType::Light.as_str(),
        ];
        let listener_connected = self.connected();
        let cache_allowed = !fresh
            && max_age_ms
                .map(|max_age| self.group_cache_is_fresh(id, max_age))
                .unwrap_or(true);
        let cutoff = max_age_ms.map(|max_age| self.max_age_threshold(max_age));
        if listener_connected && cache_allowed {
            let cached = self.store.select(|state| {
                state.group(id).map(|group| {
                    let as_of = state
                        .newest_updated_at(&group_types)
                        .map(str::to_owned);
                    (group, as_of)
                })
            });
            if let Ok((group, as_of)) = cached {
                let as_of = as_of.unwrap_or_else(|| self.store.now_timestamp());
                let keys = Self::group_transition_keys(&group);
                let freshness = self.build_freshness(
                    &keys,
                    HueReadSource::Cache,
                    &as_of,
                    cutoff.as_deref(),
                    listener_connected,
                );
                let transitions = Self::with_group_transition_aliases(
                    self.collect_transitions(&keys),
                    std::slice::from_ref(&group),
                );
                return Ok(
                    HueReadResult::new(group, HueReadSource::Cache, as_of)
                        .with_freshness(freshness)
                        .with_transitions(transitions),
                );
            }
        }
        self.refresh_all()?;
        let group = self.store.select(|state| state.group(id))?;
        let as_of = self.read_timestamp(&group_types);
        let keys = Self::group_transition_keys(&group);
        let freshness = self.build_freshness(
            &keys,
            HueReadSource::Live,
            &as_of,
            cutoff.as_deref(),
            listener_connected,
        );
        let transitions = Self::with_group_transition_aliases(
            self.collect_transitions(&keys),
            std::slice::from_ref(&group),
        );
        Ok(HueReadResult::new(group, HueReadSource::Live, as_of)
            .with_freshness(freshness)
            .with_transitions(transitions))
    }

    fn write_light(
        &self,
        id: &ResourceId,
        state: &LightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<LightState>> {
        state.validate()?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        let pre_write = self.current_observed_map(&key);
        let pre_state = value_from_map(pre_write.as_ref());
        let requested = confirmation_fields(state, pre_write.as_ref())?;
        let expected = Value::Object(requested.clone());
        self.call_metrics.set_counts(1, 1);
        let result = self.service.set_light(id.clone(), state.clone());
        let accepted_at = self.store.now();
        let written_at = crate::state_log::format_timestamp(accepted_at);
        self.call_metrics.mark_accept(accepted_at);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                if error.category() != ErrorCategory::Rejected {
                    return Err(error);
                }
                let (mut status, reason) = error_write_status_reason(&error);
                let diagnostics = error.diagnostics().to_vec();
                let observed = Value::Object(self.observe_after_write(&key));
                let changed = changed_fields(&pre_state, &observed, &expected);
                if !changed.is_empty() {
                    status = WriteStatus::Partial;
                }
                return Ok(HueWriteResult::new(
                    id.clone(),
                    ResourceType::Light,
                    state.clone(),
                    false,
                    observed.clone(),
                    diagnostics,
                )
                .with_status_reason(status, reason)
                .with_states(pre_state, expected, observed, changed)
                .with_light_ids(vec![id.as_str().to_owned()], Vec::new())
                .with_written_at(written_at)
                .with_verification(Vec::new(), None));
            }
        };
        self.record_transitions(
            &[(key.clone(), Some(requested.clone()))],
            accepted_at,
            state
                .dynamics()
                .and_then(DynamicsState::duration_ms)
                .unwrap_or(0),
        );
        let (verified, mut observed, attempts) =
            self.confirm_write(&key, &requested, verification)?;
        if !verified && verification.is_enabled() {
            observed = Value::Object(self.observe_after_write(&key));
        }
        let mut confirmed_at = None;
        if verification.is_enabled() {
            let event_at = self.store.now();
            self.mark_event_at(event_at);
            if verified {
                confirmed_at = Some(crate::state_log::format_timestamp(event_at));
            }
        }
        let (status, reason) = if verification.is_enabled() {
            verified_status_reason(verified)
        } else {
            (
                WriteStatus::AppliedUnverified,
                WriteReason::VerificationDisabled,
            )
        };
        let changed = changed_fields(&pre_state, &observed, &expected);
        let diagnostics = result.diagnostics().to_vec();
        let resource_id = result.resource_id().clone();
        let resource_type = result.resource_type();
        let applied = result.into_state();
        Ok(HueWriteResult::new(
            resource_id,
            resource_type,
            applied,
            verified,
            observed.clone(),
            diagnostics,
        )
        .with_status_reason(status, reason)
        .with_states(pre_state, expected, observed, changed)
        .with_light_ids(vec![id.as_str().to_owned()], Vec::new())
        .with_written_at(written_at)
        .with_verification(attempts, confirmed_at))
    }

    fn write_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        state.validate()?;
        let key = ResourceKey::new(
            ResourceType::GroupedLight.as_str(),
            grouped_light_id.clone(),
        );
        let pre_write = self.current_observed_map(&key);
        let pre_state = value_from_map(pre_write.as_ref());
        let requested = confirmation_fields(state, pre_write.as_ref())?;
        let expected = Value::Object(requested.clone());
        self.call_metrics.set_counts(1, 1);
        let result = self
            .service
            .set_group(grouped_light_id.clone(), state.clone());
        let accepted_at = self.store.now();
        let written_at = crate::state_log::format_timestamp(accepted_at);
        self.call_metrics.mark_accept(accepted_at);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                if error.category() != ErrorCategory::Rejected {
                    return Err(error);
                }
                let (mut status, reason) = error_write_status_reason(&error);
                let diagnostics = error.diagnostics().to_vec();
                let observed = Value::Object(self.observe_after_write(&key));
                let changed = changed_fields(&pre_state, &observed, &expected);
                if !changed.is_empty() {
                    status = WriteStatus::Partial;
                }
                let (affected, skipped) = self.grouped_light_members(grouped_light_id);
                return Ok(HueWriteResult::new(
                    grouped_light_id.clone(),
                    ResourceType::GroupedLight,
                    state.clone(),
                    false,
                    observed.clone(),
                    diagnostics,
                )
                .with_status_reason(status, reason)
                .with_states(pre_state, expected, observed, changed)
                .with_light_ids(affected, skipped)
                .with_written_at(written_at)
                .with_verification(Vec::new(), None));
            }
        };
        let (affected, skipped) = self.grouped_light_members(grouped_light_id);
        let expected_state = Some(requested.clone());
        let mut transition_targets = vec![(key.clone(), expected_state.clone())];
        transition_targets.extend(affected.iter().map(|member| {
            (
                ResourceKey::new(
                    ResourceType::Light.as_str(),
                    ResourceId::parse(member).expect("member id is a resource id"),
                ),
                expected_state.clone(),
            )
        }));
        self.record_transitions(
            &transition_targets,
            accepted_at,
            state
                .dynamics()
                .and_then(DynamicsState::duration_ms)
                .unwrap_or(0),
        );
        let (verified, mut observed, attempts) =
            self.confirm_write(&key, &requested, verification)?;
        if !verified && verification.is_enabled() {
            observed = Value::Object(self.observe_after_write(&key));
        }
        let mut confirmed_at = None;
        if verification.is_enabled() {
            let event_at = self.store.now();
            self.mark_event_at(event_at);
            if verified {
                confirmed_at = Some(crate::state_log::format_timestamp(event_at));
            }
        }
        let (status, reason) = if verification.is_enabled() {
            verified_status_reason(verified)
        } else {
            (
                WriteStatus::AppliedUnverified,
                WriteReason::VerificationDisabled,
            )
        };
        let changed = changed_fields(&pre_state, &observed, &expected);
        let diagnostics = result.diagnostics().to_vec();
        let resource_id = result.resource_id().clone();
        let resource_type = result.resource_type();
        let applied = result.into_state();
        Ok(HueWriteResult::new(
            resource_id,
            resource_type,
            applied,
            verified,
            observed.clone(),
            diagnostics,
        )
        .with_status_reason(status, reason)
        .with_states(pre_state, expected, observed, changed)
        .with_light_ids(affected, skipped)
        .with_written_at(written_at)
        .with_verification(attempts, confirmed_at))
    }

    fn current_resource_value_map(&self, key: &ResourceKey) -> Option<Map<String, Value>> {
        self.store
            .select(|state| state.resource(key).map(|snapshot| snapshot.fields().clone()))
    }

    fn current_resource_value(&self, key: &ResourceKey) -> Value {
        self.current_resource_value_map(key)
            .map(Value::Object)
            .unwrap_or(Value::Null)
    }

    fn remove_resource_from_store(&self, key: &ResourceKey) -> HueResult<()> {
        self.dispatch(StoreAction::ResourceRemoved { key: key.clone() })
    }

    fn live_resource_value(&self, key: &ResourceKey) -> HueResult<Option<Value>> {
        match fetch_snapshot(&self.service, key) {
            Ok(snapshot) => {
                let observed = Value::Object(snapshot.fields().clone());
                self.store_resources(false, vec![snapshot])?;
                Ok(Some(observed))
            }
            Err(error) if error.category() == ErrorCategory::NotFound => {
                self.remove_resource_from_store(key)?;
                Ok(None)
            }
            Err(error) => Err(error),
        }
    }

    fn observe_resource(&self, key: &ResourceKey) -> Value {
        match self.live_resource_value(key) {
            Ok(Some(value)) => value,
            Ok(None) => Value::Null,
            Err(_) => self.current_resource_value(key),
        }
    }

    fn grouped_light_status_for(
        &self,
        kind: GroupKind,
        id: &ResourceId,
        group_value: &Value,
    ) -> (bool, Option<ResourceId>) {
        let store_id = self.store.select(|state| {
            let groups = state.groups().unwrap_or_default();
            groups
                .into_iter()
                .find(|group| group.id() == id && group.kind() == kind)
                .and_then(|group| group.grouped_light().map(|light| light.id().clone()))
        });
        let service_id = grouped_light_service_id(group_value);
        let present = store_id.is_some() || service_id.is_some();
        (present, store_id.or(service_id))
    }

    fn grouped_light_status_for_key(
        &self,
        key: &ResourceKey,
        group_value: &Value,
    ) -> (bool, Option<ResourceId>) {
        match group_kind_from_resource_type(key.resource_type()) {
            Some(kind) => self.grouped_light_status_for(kind, key.id(), group_value),
            None => (false, None),
        }
    }

    fn membership_confirmation_matches(
        &self,
        key: &ResourceKey,
        observed: &Map<String, Value>,
        expected_children: &[ResourceIdentifier],
        expected_grouped_light_present: bool,
    ) -> bool {
        let Some(children) = children_from_fields(observed) else {
            return false;
        };
        if child_identifier_set(&children) != child_identifier_set(expected_children) {
            return false;
        }
        let (present, _) = self.grouped_light_status_for_key(key, &Value::Object(observed.clone()));
        present == expected_grouped_light_present
    }

    fn confirm_resource_write(
        &self,
        key: &ResourceKey,
        expected: &Map<String, Value>,
        absent: bool,
        rule: &ResourceConfirmationRule,
        verification: Verification,
    ) -> HueResult<(bool, Value, Vec<VerificationAttempt>)> {
        if !verification.is_enabled() {
            let observed = match rule {
                ResourceConfirmationRule::Fields => self.observe_resource(key),
                ResourceConfirmationRule::Membership { .. } => {
                    let _ = self.refresh_all();
                    self.current_resource_value(key)
                }
            };
            return Ok((false, observed, Vec::new()));
        }
        let base_ms = u64::try_from(self.confirmation_timeout.as_millis()).unwrap_or(u64::MAX);
        let max = Duration::from_millis(verification.max_ms(base_ms));
        let poll = Duration::from_millis(verification.poll_ms());
        let started = Instant::now();
        let mut attempts = Vec::new();
        loop {
            let current = self.current_resource_value_map(key);
            let observed = current
                .as_ref()
                .map(|map| Value::Object(map.clone()))
                .unwrap_or(Value::Null);
            let matched = match (&current, absent) {
                (Some(map), false) => match rule {
                    ResourceConfirmationRule::Fields => matches_requested(map, expected),
                    ResourceConfirmationRule::Membership {
                        expected_children,
                        grouped_light_present,
                    } => self.membership_confirmation_matches(
                        key,
                        map,
                        expected_children,
                        *grouped_light_present,
                    ),
                },
                (None, true) => matches!(rule, ResourceConfirmationRule::Fields),
                _ => false,
            };
            push_attempt(&mut attempts, &started, observed.clone());
            if matched {
                return Ok((true, observed, attempts));
            }
            if !self.connected() {
                match rule {
                    ResourceConfirmationRule::Fields => {
                        let live = self.live_resource_value(key)?;
                        let (live_matched, live_observed) = match live {
                            Some(value) => {
                                let matched = !absent
                                    && value
                                        .as_object()
                                        .is_some_and(|map| matches_requested(map, expected));
                                (matched, value)
                            }
                            None => (absent, Value::Null),
                        };
                        push_attempt(&mut attempts, &started, live_observed.clone());
                        return Ok((live_matched, live_observed, attempts));
                    }
                    ResourceConfirmationRule::Membership {
                        expected_children,
                        grouped_light_present,
                    } => {
                        self.refresh_all()?;
                        let current = self.current_resource_value_map(key);
                        let live_observed = current
                            .as_ref()
                            .map(|map| Value::Object(map.clone()))
                            .unwrap_or(Value::Null);
                        let live_matched = current.as_ref().is_some_and(|map| {
                            self.membership_confirmation_matches(
                                key,
                                map,
                                expected_children,
                                *grouped_light_present,
                            )
                        });
                        push_attempt(&mut attempts, &started, live_observed.clone());
                        return Ok((live_matched, live_observed, attempts));
                    }
                }
            }
            let elapsed = started.elapsed();
            if elapsed >= max {
                return Ok((false, self.current_resource_value(key), attempts));
            }
            let remaining = max.saturating_sub(elapsed);
            self.sleep(remaining.min(poll));
        }
    }

    fn execute_resource_write(
        &self,
        request: ResourceWriteRequest,
        verification: Verification,
        send: impl FnOnce() -> HueResult<ResourceCommand>,
    ) -> HueResult<ResourceWriteResult> {
        self.execute_resource_write_with_confirmation(
            request,
            verification,
            ResourceConfirmationRule::Fields,
            send,
        )
    }

    fn execute_resource_write_with_confirmation(
        &self,
        request: ResourceWriteRequest,
        verification: Verification,
        confirmation: ResourceConfirmationRule,
        send: impl FnOnce() -> HueResult<ResourceCommand>,
    ) -> HueResult<ResourceWriteResult> {
        let existing_key = request.existing_id.as_ref().map(|id| {
            ResourceKey::new(request.resource_type.as_str(), id.clone())
        });
        let pre_state = existing_key
            .as_ref()
            .map(|key| self.current_resource_value(key))
            .unwrap_or(Value::Null);
        self.call_metrics.set_counts(1, 1);
        let response = send();
        let accepted_at = self.store.now();
        let written_at = crate::state_log::format_timestamp(accepted_at);
        self.call_metrics.mark_accept(accepted_at);
        let response = match response {
            Ok(response) => response,
            Err(error) => {
                if error.category() != ErrorCategory::Rejected {
                    return Err(error);
                }
                let Some(existing_id) = request.existing_id.clone() else {
                    return Err(error);
                };
                let key = ResourceKey::new(request.resource_type.as_str(), existing_id.clone());
                let observed = self.observe_resource(&key);
                let expected = Value::Object(request.expected.clone());
                let changed = if request.absent {
                    removed_fields(&pre_state, &observed)
                } else {
                    changed_fields(&pre_state, &observed, &expected)
                };
                let (mut status, reason) = error_write_status_reason(&error);
                if status == WriteStatus::Rejected && !changed.is_empty() {
                    status = WriteStatus::Partial;
                }
                return Ok(HueWriteResult::new(
                    existing_id,
                    request.resource_type,
                    request.state,
                    false,
                    observed.clone(),
                    error.diagnostics().to_vec(),
                )
                .with_status_reason(status, reason)
                .with_states(pre_state, expected, observed, changed)
                .with_written_at(written_at)
                .with_verification(Vec::new(), None));
            }
        };
        let resource_id = match request
            .existing_id
            .clone()
            .or_else(|| response.resource_id.clone())
        {
            Some(id) => id,
            None => {
                return Err(HueError::protocol(
                    "create command did not return a resource id",
                ));
            }
        };
        let key = ResourceKey::new(request.resource_type.as_str(), resource_id.clone());
        let expected = Value::Object(request.expected.clone());
        let (verified, mut observed, attempts) = self.confirm_resource_write(
            &key,
            &request.expected,
            request.absent,
            &confirmation,
            verification,
        )?;
        if !verified
            && verification.is_enabled()
            && matches!(confirmation, ResourceConfirmationRule::Fields)
        {
            observed = self.observe_resource(&key);
        }
        let mut confirmed_at = None;
        if verification.is_enabled() {
            let event_at = self.store.now();
            self.mark_event_at(event_at);
            if verified {
                confirmed_at = Some(crate::state_log::format_timestamp(event_at));
            }
        }
        let (status, reason) = if verification.is_enabled() {
            verified_status_reason(verified)
        } else {
            (
                WriteStatus::AppliedUnverified,
                WriteReason::VerificationDisabled,
            )
        };
        let changed = if request.absent {
            removed_fields(&pre_state, &observed)
        } else {
            changed_fields(&pre_state, &observed, &expected)
        };
        Ok(HueWriteResult::new(
            resource_id,
            request.resource_type,
            request.state,
            verified,
            observed.clone(),
            response.diagnostics,
        )
        .with_status_reason(status, reason)
        .with_states(pre_state, expected, observed, changed)
        .with_written_at(written_at)
        .with_verification(attempts, confirmed_at))
    }

    fn validate_script_configuration(
        &self,
        script_id: &ResourceId,
        configuration: &Map<String, Value>,
    ) -> HueResult<()> {
        let script = self
            .store
            .select(|state| state.behavior_script(script_id).ok());
        let Some(script) = script else {
            return Ok(());
        };
        let Some(schema) = script.configuration_schema() else {
            return Ok(());
        };
        match validate_behavior_configuration(schema, configuration) {
            ConfigurationValidation::Valid | ConfigurationValidation::Unsupported(_) => Ok(()),
            ConfigurationValidation::Invalid(errors) => Err(HueError::validation(format!(
                "behavior configuration does not match script schema: {}",
                errors.join("; ")
            ))),
        }
    }

    fn validate_behavior_create_configuration(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> HueResult<()> {
        self.validate_script_configuration(request.script_id(), request.configuration())
    }

    fn validate_behavior_update_configuration(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> HueResult<()> {
        let Some(configuration) = request.configuration() else {
            return Ok(());
        };
        let script_id = self.store.select(|state| {
            state
                .behavior_instance(id)
                .ok()
                .and_then(|instance| instance.script_id().cloned())
        });
        match script_id {
            Some(script_id) => self.validate_script_configuration(&script_id, configuration),
            None => Ok(()),
        }
    }

    fn live_membership_state(&self) -> HueResult<LiveMembershipState> {
        self.refresh_all()?;
        self.store.select(|state| {
            let groups = state.groups()?;
            let rooms = state
                .event_resources(ResourceType::Room.as_str())?
                .into_iter()
                .map(|resource| resource.decode::<RoomResource>())
                .collect::<Result<Vec<_>, _>>()?;
            let zones = state
                .event_resources(ResourceType::Zone.as_str())?
                .into_iter()
                .map(|resource| resource.decode::<ZoneResource>())
                .collect::<Result<Vec<_>, _>>()?;
            let lights = state.lights()?;
            let devices =
                state.event_resources(DiagnosticResourceType::Device.as_str())?;
            let scenes = state.scenes()?;
            let smart_scenes = state.smart_scenes()?;
            let behavior_instances = state.behavior_instances()?;
            Ok(LiveMembershipState {
                groups,
                rooms,
                zones,
                lights,
                devices,
                scenes,
                smart_scenes,
                behavior_instances,
            })
        })
    }

    fn build_membership_plans(
        &self,
        targets: &[GroupMembershipTarget],
    ) -> HueResult<Vec<MembershipPlan>> {
        if targets.is_empty() {
            return Err(HueError::validation(
                "targets must contain at least one target",
            ));
        }
        let mut plans = Vec::with_capacity(targets.len());
        let mut seen = BTreeSet::new();
        for (index, target) in targets.iter().enumerate() {
            let live = self
                .live_membership_state()
                .map_err(|error| with_target_index(index, error))?;
            let plan = self
                .build_membership_plan(target, &live)
                .map_err(|error| with_target_index(index, error))?;
            if !seen.insert((plan.kind.as_str().to_owned(), plan.group_id.clone())) {
                return Err(with_target_index(
                    index,
                    HueError::validation(format!(
                        "duplicate target group {}/{}",
                        plan.kind.as_str(),
                        plan.group_id
                    )),
                ));
            }
            plans.push(plan);
        }
        Ok(plans)
    }

    fn build_membership_plan(
        &self,
        target: &GroupMembershipTarget,
        live: &LiveMembershipState,
    ) -> HueResult<MembershipPlan> {
        if target.add().is_empty() && target.remove().is_empty() {
            return Err(HueError::validation(
                "target must add or remove at least one member",
            ));
        }
        let group = resolve_group_selector(&live.groups, target.group())?;
        let kind = group.kind();
        let group_id = group.id().clone();
        let current_children = match kind {
            GroupKind::Room => live
                .rooms
                .iter()
                .find(|room| room.id() == &group_id)
                .map(|room| room.children().to_vec())
                .ok_or_else(|| {
                    HueError::protocol("resolved room resource was not found")
                })?,
            GroupKind::Zone => live
                .zones
                .iter()
                .find(|zone| zone.id() == &group_id)
                .map(|zone| zone.children().to_vec())
                .ok_or_else(|| {
                    HueError::protocol("resolved zone resource was not found")
                })?,
        };
        let current_set = child_identifier_set(&current_children);
        let mut candidates = Vec::with_capacity(live.lights.len() + live.devices.len());
        for light in &live.lights {
            candidates.push(MemberCandidate {
                kind: GroupMemberKind::Light,
                id: light.id().clone(),
                name: light.metadata().name().to_owned(),
            });
        }
        for device in &live.devices {
            let name = device
                .metadata()?
                .map(|metadata| metadata.name().to_owned())
                .unwrap_or_default();
            candidates.push(MemberCandidate {
                kind: GroupMemberKind::Device,
                id: device.id().clone(),
                name,
            });
        }
        let light_by_id: BTreeMap<ResourceId, LightResource> = live
            .lights
            .iter()
            .map(|light| (light.id().clone(), light.clone()))
            .collect();
        let resolve_delta = |selectors: &[GroupMemberSelector],
                             label: &str,
                             must_be_member: bool|
         -> HueResult<Vec<ResourceIdentifier>> {
            let mut resolved = Vec::new();
            let mut seen = BTreeSet::new();
            for (index, selector) in selectors.iter().enumerate() {
                if kind == GroupKind::Zone && selector.kind() != GroupMemberKind::Light {
                    return Err(HueError::validation(format!(
                        "{label} {}: zone members must be lights",
                        index + 1
                    )));
                }
                let candidate = resolve_member_selector(&candidates, selector).map_err(
                    |error| {
                        HueError::new(
                            error.category(),
                            format!("{label} {}: {}", index + 1, error.context()),
                        )
                    },
                )?;
                let child = membership_child_for_selector(
                    kind,
                    selector,
                    &candidate,
                    &light_by_id,
                )
                .map_err(|error| {
                    HueError::new(
                        error.category(),
                        format!("{label} {}: {}", index + 1, error.context()),
                    )
                })?;
                let key = child_identifier_key(&child);
                if must_be_member && !current_set.contains(&key) {
                    return Err(HueError::validation(format!(
                        "{label} {}: {} {} is not a member of the target group",
                        index + 1,
                        child.rtype(),
                        child.rid()
                    )));
                }
                if seen.insert(key) {
                    resolved.push(child);
                }
            }
            Ok(resolved)
        };
        let add_children = resolve_delta(target.add(), "add member", false)?;
        let remove_children = resolve_delta(target.remove(), "remove member", true)?;
        let add_keys = child_identifier_set(&add_children);
        let remove_keys = child_identifier_set(&remove_children);
        if let Some((rtype, rid)) = add_keys.intersection(&remove_keys).next() {
            return Err(HueError::validation(format!(
                "{rtype} {rid} cannot be both added and removed"
            )));
        }
        let mut desired_children: Vec<ResourceIdentifier> = current_children
            .iter()
            .filter(|child| !remove_keys.contains(&child_identifier_key(child)))
            .cloned()
            .collect();
        let mut desired_keys = child_identifier_set(&desired_children);
        for child in &add_children {
            let key = child_identifier_key(child);
            if !current_set.contains(&key) && desired_keys.insert(key) {
                desired_children.push(child.clone());
            }
        }
        if desired_children.is_empty() && !target.allow_empty() {
            return Err(HueError::validation(format!(
                "removing all members would leave {} {} with no children; set allow_empty true to allow",
                kind.as_str(),
                group_id
            )));
        }
        let added_children: Vec<&ResourceIdentifier> = add_children
            .iter()
            .filter(|child| !current_set.contains(&child_identifier_key(child)))
            .collect();
        let removed_children: Vec<&ResourceIdentifier> = current_children
            .iter()
            .filter(|child| remove_keys.contains(&child_identifier_key(child)))
            .collect();
        let mut prior_room_ids = BTreeSet::new();
        if kind == GroupKind::Room {
            for child in &added_children {
                if child.rtype() != "device" {
                    continue;
                }
                let prior_rooms: Vec<&RoomResource> = live
                    .rooms
                    .iter()
                    .filter(|room| {
                        room.id() != &group_id
                            && room.children().iter().any(|existing| {
                                existing.rtype() == "device"
                                    && existing.rid() == child.rid()
                            })
                    })
                    .collect();
                if prior_rooms.is_empty() {
                    continue;
                }
                if !target.allow_room_reassign() {
                    let room = prior_rooms[0];
                    return Err(HueError::validation(format!(
                        "moving device {} into room {} requires reassigning it from room {} \"{}\"; set allow_room_reassign true",
                        child.rid(),
                        group_id,
                        room.id(),
                        room.metadata().name()
                    )));
                }
                for room in prior_rooms {
                    prior_room_ids.insert(room.id().clone());
                }
            }
        }
        let desired_set = child_identifier_set(&desired_children);
        let changed = desired_set != current_set;
        let current_lights =
            membership_light_ids(kind, &current_children, &live.lights);
        let desired_lights =
            membership_light_ids(kind, &desired_children, &live.lights);
        let added_light_ids: Vec<ResourceId> =
            desired_lights.difference(&current_lights).cloned().collect();
        let removed_light_ids: Vec<ResourceId> =
            current_lights.difference(&desired_lights).cloned().collect();
        let affected_light_ids: BTreeSet<ResourceId> = added_light_ids
            .iter()
            .chain(removed_light_ids.iter())
            .cloned()
            .collect();
        let device_ids: Vec<ResourceId> = if kind == GroupKind::Room {
            let mut set = BTreeSet::new();
            for child in added_children.iter().chain(removed_children.iter()) {
                if child.rtype() == "device" {
                    set.insert(child.rid().clone());
                }
            }
            set.into_iter().collect()
        } else {
            Vec::new()
        };
        let (
            affected_scene_ids,
            affected_smart_scene_ids,
            affected_behavior_instance_ids,
        ) = if changed {
            let scene_ids: BTreeSet<ResourceId> = live
                .scenes
                .iter()
                .filter(|scene| {
                    reference_matches_group(scene.group(), kind, &group_id)
                })
                .map(|scene| scene.id().clone())
                .collect();
            let smart_scene_ids: BTreeSet<ResourceId> = live
                .smart_scenes
                .iter()
                .filter(|scene| {
                    reference_matches_group(scene.group(), kind, &group_id)
                })
                .map(|scene| scene.id().clone())
                .collect();
            let instance_ids: BTreeSet<ResourceId> = live
                .behavior_instances
                .iter()
                .filter(|instance| {
                    behavior_instance_references_group(instance, kind, &group_id)
                })
                .map(|instance| instance.id().clone())
                .collect();
            (
                scene_ids.into_iter().collect(),
                smart_scene_ids.into_iter().collect(),
                instance_ids.into_iter().collect(),
            )
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let resource_key = ResourceKey::new(kind.as_str(), group_id.clone());
        let pre_state = self.current_resource_value(&resource_key);
        let (pre_present, pre_grouped_light_id) =
            self.grouped_light_status_for(kind, &group_id, &pre_state);
        let update = GroupUpdate::new().with_children(desired_children.clone());
        if changed {
            update.validate(kind)?;
        }
        let expected = serde_json::to_value(&update)
            .map_err(|_| HueError::protocol("failed to encode group membership update"))?;
        Ok(MembershipPlan {
            kind,
            group_id,
            update,
            desired_children: desired_children.clone(),
            expected_grouped_light_present: !desired_children.is_empty(),
            changed,
            pre_state,
            expected,
            pre_grouped_light_id,
            pre_grouped_light_present: pre_present,
            added_light_ids,
            removed_light_ids,
            affected_light_ids: affected_light_ids.into_iter().collect(),
            device_ids,
            prior_room_ids: prior_room_ids.into_iter().collect(),
            affected_scene_ids,
            affected_smart_scene_ids,
            affected_behavior_instance_ids,
        })
    }

    fn unchanged_membership_result(&self, plan: &MembershipPlan) -> GroupMembershipResult {
        let observed = plan.pre_state.clone();
        let state = GroupMembershipWriteState::new(plan.kind)
            .with_changed(false)
            .with_grouped_light(
                plan.pre_grouped_light_id.clone(),
                plan.pre_grouped_light_present,
            );
        HueWriteResult::new(
            plan.group_id.clone(),
            group_resource_type(plan.kind),
            state,
            true,
            observed.clone(),
            Vec::new(),
        )
        .with_status_reason(WriteStatus::Unchanged, WriteReason::NoChange)
        .with_states(observed.clone(), plan.expected.clone(), observed, Vec::new())
        .with_verification(Vec::new(), None)
    }

    fn write_group_members(
        &self,
        targets: &[GroupMembershipTarget],
        verification: Verification,
    ) -> HueResult<Vec<GroupMembershipResult>> {
        let plans = self.build_membership_plans(targets)?;
        let verification_enabled = verification.is_enabled();
        let base_ms = u64::try_from(self.confirmation_timeout.as_millis()).unwrap_or(u64::MAX);
        let deadline = verification_enabled
            .then(|| Instant::now() + Duration::from_millis(verification.max_ms(base_ms)));
        let mut results = Vec::with_capacity(plans.len());
        for plan in plans {
            if !plan.changed {
                results.push(self.unchanged_membership_result(&plan));
                continue;
            }
            let per_verification = if verification_enabled {
                let remaining_ms = deadline
                    .map(|deadline| {
                        u64::try_from(
                            deadline
                                .saturating_duration_since(Instant::now())
                                .as_millis(),
                        )
                        .unwrap_or(u64::MAX)
                    })
                    .unwrap_or(0);
                Verification::enabled_with(verification.poll_ms(), Some(remaining_ms))
            } else {
                Verification::disabled()
            };
            let kind = plan.kind;
            let id = plan.group_id.clone();
            let update = plan.update.clone();
            let (state_value, expected_map) = resource_request_fields(&update, &[])?;
            let confirmation = ResourceConfirmationRule::Membership {
                expected_children: plan.desired_children.clone(),
                grouped_light_present: plan.expected_grouped_light_present,
            };
            let result = self.execute_resource_write_with_confirmation(
                ResourceWriteRequest {
                    resource_type: group_resource_type(kind),
                    existing_id: Some(id.clone()),
                    state: state_value,
                    expected: expected_map,
                    absent: false,
                },
                per_verification,
                confirmation,
                || {
                    match kind {
                        GroupKind::Room => {
                            self.service.update_room(id.clone(), update.clone())?
                        }
                        GroupKind::Zone => {
                            self.service.update_zone(id.clone(), update.clone())?
                        }
                    }
                    Ok(ResourceCommand::updated())
                },
            )?;
            let (post_present, post_grouped_light_id) = self
                .grouped_light_status_for(kind, &plan.group_id, result.post_state());
            let changed = match result.status() {
                WriteStatus::AppliedVerified
                | WriteStatus::AppliedUnverified
                | WriteStatus::Partial => true,
                WriteStatus::Unchanged => false,
                WriteStatus::Rejected | WriteStatus::TransportError => {
                    !result.changed_fields().is_empty()
                }
            };
            let state = GroupMembershipWriteState::new(kind)
                .with_changed(changed)
                .with_light_ids(
                    plan.added_light_ids.clone(),
                    plan.removed_light_ids.clone(),
                    plan.affected_light_ids.clone(),
                )
                .with_device_ids(plan.device_ids.clone())
                .with_affected_resources(
                    plan.affected_scene_ids.clone(),
                    plan.affected_smart_scene_ids.clone(),
                    plan.affected_behavior_instance_ids.clone(),
                )
                .with_prior_room_ids(plan.prior_room_ids.clone())
                .with_grouped_light(post_grouped_light_id, post_present);
            let mut diagnostics = result.diagnostics().to_vec();
            if verification_enabled
                && !result.verified()
                && result.status() == WriteStatus::AppliedUnverified
            {
                diagnostics.push(
                    "group membership did not confirm the expected children and grouped_light state"
                        .to_owned(),
                );
            }
            results.push(membership_result_from_write(result, state, diagnostics));
        }
        Ok(results)
    }

    fn resolve_group(&self, selector: &GroupSelector) -> HueResult<GroupView> {
        if !self.connected() {
            self.refresh_all()?;
        }
        self.store.select(|state| {
            let groups = state.groups()?;
            resolve_group_selector(&groups, selector)
        })
    }

    fn grouped_light_id_for_group(&self, id: &ResourceId) -> Option<ResourceId> {
        self.store
            .select(|state| {
                state
                    .group(id)
                    .ok()
                    .and_then(|group| group.grouped_light().map(|light| light.id().clone()))
            })
    }

    fn resolve_create_group_children(
        &self,
        request: &GroupCreateRequest,
    ) -> HueResult<Vec<ResourceIdentifier>> {
        if request.add().is_empty() {
            return Ok(Vec::new());
        }
        if !self.connected() {
            self.refresh_all()?;
        }
        let (lights, devices, rooms) = self.store.select(
            |state| -> HueResult<(Vec<LightResource>, Vec<EventResource>, Vec<RoomResource>)> {
                let lights = state.lights()?;
                let devices =
                    state.event_resources(DiagnosticResourceType::Device.as_str())?;
                let rooms = state
                    .event_resources(ResourceType::Room.as_str())?
                    .into_iter()
                    .map(|resource| resource.decode::<RoomResource>())
                    .collect::<Result<Vec<_>, _>>()?;
                Ok((lights, devices, rooms))
            },
        )?;
        let mut candidates = Vec::with_capacity(lights.len() + devices.len());
        for light in &lights {
            candidates.push(MemberCandidate {
                kind: GroupMemberKind::Light,
                id: light.id().clone(),
                name: light.metadata().name().to_owned(),
            });
        }
        for device in &devices {
            let name = device
                .metadata()?
                .map(|metadata| metadata.name().to_owned())
                .unwrap_or_default();
            candidates.push(MemberCandidate {
                kind: GroupMemberKind::Device,
                id: device.id().clone(),
                name,
            });
        }
        let light_by_id: BTreeMap<ResourceId, LightResource> = lights
            .into_iter()
            .map(|light| (light.id().clone(), light))
            .collect();
        let mut seen: BTreeSet<ResourceId> = BTreeSet::new();
        let mut children = Vec::with_capacity(request.add().len());
        for (index, selector) in request.add().iter().enumerate() {
            if request.kind() == GroupKind::Zone && selector.kind() != GroupMemberKind::Light {
                return Err(HueError::validation(format!(
                    "member {}: zone members must be lights",
                    index + 1
                )));
            }
            let candidate = resolve_member_selector(&candidates, selector).map_err(|error| {
                HueError::new(
                    error.category(),
                    format!("member {}: {}", index + 1, error.context()),
                )
            })?;
            let child = match (request.kind(), selector.kind()) {
                (GroupKind::Zone, GroupMemberKind::Light) => {
                    resource_identifier(&candidate.id, "light")?
                }
                (GroupKind::Room, GroupMemberKind::Device) => {
                    resource_identifier(&candidate.id, "device")?
                }
                (GroupKind::Room, GroupMemberKind::Light) => {
                    let light = light_by_id.get(&candidate.id).ok_or_else(|| {
                        HueError::protocol("resolved light was not found")
                    })?;
                    if light.owner().rtype() != "device" {
                        return Err(HueError::validation(format!(
                            "member {}: light has no owning device",
                            index + 1
                        )));
                    }
                    light.owner().clone()
                }
                (GroupKind::Zone, GroupMemberKind::Device) => {
                    return Err(HueError::validation(format!(
                        "member {}: zone members must be lights",
                        index + 1
                    )));
                }
            };
            if request.kind() == GroupKind::Room && !request.allow_room_reassign() {
                if let Some(room) = rooms.iter().find(|room| {
                    room.children()
                        .iter()
                        .any(|existing| existing.rtype() == "device" && existing.rid() == child.rid())
                }) {
                    return Err(HueError::validation(format!(
                        "member {}: device {} is assigned to room {} \"{}\"; set allow_room_reassign true to move it",
                        index + 1,
                        child.rid(),
                        room.id(),
                        room.metadata().name()
                    )));
                }
            }
            if seen.insert(child.rid().clone()) {
                children.push(child);
            }
        }
        Ok(children)
    }

    fn write_create_group(
        &self,
        request: &GroupCreateRequest,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        let kind = request.kind();
        let metadata = request.metadata().clone();
        let children = self.resolve_create_group_children(request)?;
        let create = GroupCreate::new(metadata.clone(), children.clone());
        create.validate(kind)?;
        let (state_value, expected) = resource_request_fields(&create, &[])?;
        let result = self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: group_resource_type(kind),
                existing_id: None,
                state: state_value,
                expected,
                absent: false,
            },
            verification,
            || {
                let id = match kind {
                    GroupKind::Room => self.service.create_room(create.clone())?,
                    GroupKind::Zone => self.service.create_zone(create.clone())?,
                };
                Ok(ResourceCommand::id(id))
            },
        )?;
        let mut state = GroupWriteState::new(kind)
            .with_metadata(metadata)
            .with_children(children);
        if let Some(grouped_light_id) = self.grouped_light_id_for_group(result.resource_id()) {
            state = state.with_grouped_light_id(grouped_light_id);
        }
        Ok(group_write_result(result, state))
    }

    fn write_update_group(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        let group = self.resolve_group(selector)?;
        let kind = group.kind();
        let id = group.id().clone();
        if request.children().is_some() {
            return Err(HueError::validation(
                "group update accepts metadata only",
            ));
        }
        let metadata = request.metadata().cloned().ok_or_else(|| {
            HueError::validation("group update metadata must set at least one field")
        })?;
        let update = GroupUpdate::new().with_metadata(metadata.clone());
        update.validate(kind)?;
        let (state_value, expected) = resource_request_fields(&update, &[])?;
        let result = self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: group_resource_type(kind),
                existing_id: Some(id.clone()),
                state: state_value,
                expected,
                absent: false,
            },
            verification,
            || {
                match kind {
                    GroupKind::Room => self.service.update_room(id.clone(), update.clone())?,
                    GroupKind::Zone => self.service.update_zone(id.clone(), update.clone())?,
                }
                Ok(ResourceCommand::updated())
            },
        )?;
        let mut state = GroupWriteState::new(kind).with_metadata(metadata);
        if let Some(grouped_light) = group.grouped_light() {
            state = state.with_grouped_light_id(grouped_light.id().clone());
        }
        Ok(group_write_result(result, state))
    }

    fn write_delete_group(
        &self,
        selector: &GroupSelector,
        force: bool,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.refresh_all()?;
        let (group, scenes, smart_scenes, behavior_instances) = self.store.select(
            |state| -> HueResult<(
                GroupView,
                Vec<SceneResource>,
                Vec<SmartSceneResource>,
                Vec<BehaviorInstanceResource>,
            )> {
                let groups = state.groups()?;
                let group = resolve_group_selector(&groups, selector)?;
                let scenes = state.scenes()?;
                let smart_scenes = state.smart_scenes()?;
                let behavior_instances = state.behavior_instances()?;
                Ok((group, scenes, smart_scenes, behavior_instances))
            },
        )?;
        let kind = group.kind();
        let id = group.id().clone();
        let scene_ids: Vec<ResourceId> = scenes
            .iter()
            .filter(|scene| reference_matches_group(scene.group(), kind, &id))
            .map(|scene| scene.id().clone())
            .collect();
        let smart_scene_ids: Vec<ResourceId> = smart_scenes
            .iter()
            .filter(|scene| reference_matches_group(scene.group(), kind, &id))
            .map(|scene| scene.id().clone())
            .collect();
        let behavior_instance_ids: Vec<ResourceId> = behavior_instances
            .iter()
            .filter(|instance| behavior_instance_references_group(instance, kind, &id))
            .map(|instance| instance.id().clone())
            .collect();
        if !force
            && !(scene_ids.is_empty()
                && smart_scene_ids.is_empty()
                && behavior_instance_ids.is_empty())
        {
            return Err(group_delete_dependents_error(
                kind,
                &id,
                &scene_ids,
                &smart_scene_ids,
                &behavior_instance_ids,
            ));
        }
        let grouped_light_id = group
            .grouped_light()
            .map(|grouped_light| grouped_light.id().clone());
        let result = self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: group_resource_type(kind),
                existing_id: Some(id.clone()),
                state: Value::Null,
                expected: Map::new(),
                absent: true,
            },
            verification,
            || {
                match kind {
                    GroupKind::Room => self.service.delete_room(id.clone())?,
                    GroupKind::Zone => self.service.delete_zone(id.clone())?,
                }
                Ok(ResourceCommand::updated())
            },
        )?;
        let detached_children = detached_children_from_pre_state(result.pre_state())?;
        let mut state =
            GroupWriteState::new(kind).with_detached_children(detached_children);
        if let Some(grouped_light_id) = grouped_light_id {
            state = state.with_grouped_light_id(grouped_light_id);
        }
        Ok(group_write_result(result, state))
    }

    fn write_create_smart_scene(
        &self,
        request: &SmartSceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        request.validate()?;
        let (state, expected) = resource_request_fields(request, &["recall"])?;
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::SmartScene,
                existing_id: None,
                state,
                expected,
                absent: false,
            },
            verification,
            || {
                let id = self.service.create_smart_scene(request.clone())?;
                Ok(ResourceCommand::id(id))
            },
        )
    }

    fn write_update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        request.validate()?;
        let (state, expected) = resource_request_fields(request, &["recall"])?;
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::SmartScene,
                existing_id: Some(id.clone()),
                state,
                expected,
                absent: false,
            },
            verification,
            || {
                self.service.update_smart_scene(id.clone(), request.clone())?;
                Ok(ResourceCommand::updated())
            },
        )
    }

    fn write_delete_smart_scene(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::SmartScene,
                existing_id: Some(id.clone()),
                state: Value::Null,
                expected: Map::new(),
                absent: true,
            },
            verification,
            || {
                self.service.delete_smart_scene(id.clone())?;
                Ok(ResourceCommand::updated())
            },
        )
    }

    fn write_create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        request.validate()?;
        self.validate_behavior_create_configuration(request)?;
        let (state, expected) = resource_request_fields(request, &[])?;
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::BehaviorInstance,
                existing_id: None,
                state,
                expected,
                absent: false,
            },
            verification,
            || {
                let id = self.service.create_behavior_instance(request.clone())?;
                Ok(ResourceCommand::id(id))
            },
        )
    }

    fn write_update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        request.validate()?;
        self.validate_behavior_update_configuration(id, request)?;
        let (state, expected) = resource_request_fields(request, &[])?;
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::BehaviorInstance,
                existing_id: Some(id.clone()),
                state,
                expected,
                absent: false,
            },
            verification,
            || {
                self.service.update_behavior_instance(id.clone(), request.clone())?;
                Ok(ResourceCommand::updated())
            },
        )
    }

    fn write_delete_behavior_instance(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::BehaviorInstance,
                existing_id: Some(id.clone()),
                state: Value::Null,
                expected: Map::new(),
                absent: true,
            },
            verification,
            || {
                self.service.delete_behavior_instance(id.clone())?;
                Ok(ResourceCommand::updated())
            },
        )
    }

    fn write_create_scene(
        &self,
        request: &SceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        request.validate()?;
        let (state, expected) = resource_request_fields(request, &[])?;
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::Scene,
                existing_id: None,
                state,
                expected,
                absent: false,
            },
            verification,
            || {
                let id = self.service.create_scene(request.clone())?;
                Ok(ResourceCommand::id(id))
            },
        )
    }

    fn write_delete_scene(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.execute_resource_write(
            ResourceWriteRequest {
                resource_type: ResourceType::Scene,
                existing_id: Some(id.clone()),
                state: Value::Null,
                expected: Map::new(),
                absent: true,
            },
            verification,
            || {
                self.service.delete_scene(id.clone())?;
                Ok(ResourceCommand::updated())
            },
        )
    }
}

impl HueBackend for HueStoreBackend {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>> {
        self.bridge_info_with(false, None)
    }

    fn bridge_info_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BridgeResource>> {
        self.bridge_info_with(fresh, max_age_ms)
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.list_lights_with(false, None)
    }

    fn list_lights_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.list_lights_with(fresh, max_age_ms)
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>> {
        self.read_light(id, false, None)
    }

    fn get_light_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<LightResource>> {
        self.read_light(id, fresh, max_age_ms)
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.list_groups_with(false, None)
    }

    fn list_groups_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.list_groups_with(fresh, max_age_ms)
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>> {
        self.read_group(id, false, None)
    }

    fn get_group_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<GroupView>> {
        self.read_group(id, fresh, max_age_ms)
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.list_scenes_with(false, None)
    }

    fn list_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.list_scenes_with(fresh, max_age_ms)
    }

    fn list_smart_scenes(&self) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.list_smart_scenes_with(false, None)
    }

    fn list_smart_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.list_smart_scenes_with(fresh, max_age_ms)
    }

    fn get_smart_scene(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        self.read_smart_scene(id, false, None)
    }

    fn get_smart_scene_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        self.read_smart_scene(id, fresh, max_age_ms)
    }

    fn list_behavior_scripts(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.list_behavior_scripts_with(false, None)
    }

    fn list_behavior_scripts_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.list_behavior_scripts_with(fresh, max_age_ms)
    }

    fn get_behavior_script(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        self.read_behavior_script(id, false, None)
    }

    fn get_behavior_script_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        self.read_behavior_script(id, fresh, max_age_ms)
    }

    fn list_behavior_instances(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.list_behavior_instances_with(false, None)
    }

    fn list_behavior_instances_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.list_behavior_instances_with(fresh, max_age_ms)
    }

    fn get_behavior_instance(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        self.read_behavior_instance(id, false, None)
    }

    fn get_behavior_instance_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        self.read_behavior_instance(id, fresh, max_age_ms)
    }

    fn list_resources(
        &self,
        resource_type: DiagnosticResourceType,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        self.list_resources_with(resource_type, false, None)
    }

    fn list_resources_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        self.list_resources_with(resource_type, fresh, max_age_ms)
    }

    fn get_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<EventResource>> {
        self.read_resource(resource_type, id, false, None)
    }

    fn get_resource_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<EventResource>> {
        self.read_resource(resource_type, id, fresh, max_age_ms)
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>> {
        self.write_light(id, state, Verification::default_enabled())
    }

    fn set_light_with_verification(
        &self,
        id: &ResourceId,
        state: &LightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<LightState>> {
        self.write_light(id, state, verification)
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        self.write_group(grouped_light_id, state, Verification::default_enabled())
    }

    fn set_group_with_verification(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        self.write_group(grouped_light_id, state, verification)
    }

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>> {
        self.set_targets_with_verification(targets, Verification::default_enabled())
    }

    fn set_targets_with_verification(
        &self,
        targets: &[TargetWrite],
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let plans = self.build_plans(targets)?;
        self.execute_plans(plans, verification)
    }

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.adjust_brightness_with_verification(
            targets,
            adjustment,
            duration,
            include_off,
            Verification::default_enabled(),
        )
    }

    fn adjust_brightness_with_verification(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let plans = self.build_adjust_plans(targets, adjustment, duration, include_off)?;
        self.execute_plans(plans, verification)
    }


    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult> {
        recall.validate()?;
        if !self.connected() {
            self.refresh_all()?;
        }
        let scene = self.store.select(|state| {
            let scenes = state.scenes()?;
            scenes
                .into_iter()
                .find(|scene| scene.id() == scene_id)
                .ok_or_else(|| HueError::not_found(format!("scene {scene_id} was not found")))
        })?;
        let expected = expected_scene_lights(&scene, recall);
        let pre_observed: BTreeMap<ResourceId, Map<String, Value>> = expected
            .keys()
            .map(|id| {
                let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                (id.clone(), self.current_observed_map(&key).unwrap_or_default())
            })
            .collect();
        let transition_targets: Vec<(ResourceKey, Option<Map<String, Value>>)> = expected
            .iter()
            .map(|(id, fields)| {
                (
                    ResourceKey::new(ResourceType::Light.as_str(), id.clone()),
                    Some(fields.clone()),
                )
            })
            .collect();
        let transition_duration = recall.duration().unwrap_or(0);
        self.call_metrics.set_counts(expected.len(), 1);
        let result = self.service.recall_scene(scene_id.clone(), *recall);
        let accepted_at = self.store.now();
        self.call_metrics.mark_accept(accepted_at);
        let result = match result {
            Ok(result) => result,
            Err(error) => {
                if error.category() != ErrorCategory::Rejected || expected.is_empty() {
                    return Err(error);
                }
                let (base_status, reason) = error_write_status_reason(&error);
                let diagnostics = error.diagnostics().to_vec();
                let mut lights = Vec::with_capacity(expected.len());
                for (id, expected_fields) in &expected {
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    let post = Value::Object(self.observe_after_write(&key));
                    let pre = pre_observed
                        .get(id)
                        .map(|fields| Value::Object(fields.clone()))
                        .unwrap_or(Value::Null);
                    let expected_value = Value::Object(expected_fields.clone());
                    let changed = changed_fields(&pre, &post, &expected_value);
                    let status = if changed.is_empty() {
                        base_status
                    } else {
                        WriteStatus::Partial
                    };
                    lights.push(
                        SceneLightResult::new(
                            id.clone(),
                            false,
                            post,
                            Some(error.clone()),
                        )
                        .with_status_reason(status, reason),
                    );
                }
                return Ok(SceneRecallResult::new(
                    scene_id.clone(),
                    ResourceType::Scene,
                    *recall,
                    false,
                    lights,
                    diagnostics,
                ));
            }
        };
        self.record_transitions(&transition_targets, accepted_at, transition_duration);
        let diagnostics = result.diagnostics().to_vec();
        let resource_id = result.resource_id().clone();
        let resource_type = result.resource_type();
        let lights = self.confirm_scene_lights(expected);
        self.mark_event();
        let verified = lights.iter().all(SceneLightResult::verified);
        Ok(SceneRecallResult::new(
            resource_id,
            resource_type,
            *recall,
            verified,
            lights,
            diagnostics,
        ))
    }

    fn create_smart_scene(&self, request: &SmartSceneCreate) -> HueResult<ResourceWriteResult> {
        self.write_create_smart_scene(request, Verification::default_enabled())
    }

    fn create_smart_scene_with_verification(
        &self,
        request: &SmartSceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_create_smart_scene(request, verification)
    }

    fn update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
    ) -> HueResult<ResourceWriteResult> {
        self.write_update_smart_scene(id, request, Verification::default_enabled())
    }

    fn update_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_update_smart_scene(id, request, verification)
    }

    fn delete_smart_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.write_delete_smart_scene(id, Verification::default_enabled())
    }

    fn delete_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_delete_smart_scene(id, verification)
    }

    fn create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> HueResult<ResourceWriteResult> {
        self.write_create_behavior_instance(request, Verification::default_enabled())
    }

    fn create_behavior_instance_with_verification(
        &self,
        request: &BehaviorInstanceCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_create_behavior_instance(request, verification)
    }

    fn update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> HueResult<ResourceWriteResult> {
        self.write_update_behavior_instance(id, request, Verification::default_enabled())
    }

    fn update_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_update_behavior_instance(id, request, verification)
    }

    fn delete_behavior_instance(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.write_delete_behavior_instance(id, Verification::default_enabled())
    }

    fn delete_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_delete_behavior_instance(id, verification)
    }

    fn create_group(&self, request: &GroupCreateRequest) -> HueResult<GroupWriteResult> {
        self.write_create_group(request, Verification::default_enabled())
    }

    fn create_group_with_verification(
        &self,
        request: &GroupCreateRequest,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.write_create_group(request, verification)
    }

    fn update_group(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
    ) -> HueResult<GroupWriteResult> {
        self.write_update_group(selector, request, Verification::default_enabled())
    }

    fn update_group_with_verification(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.write_update_group(selector, request, verification)
    }

    fn delete_group(
        &self,
        selector: &GroupSelector,
        force: bool,
    ) -> HueResult<GroupWriteResult> {
        self.write_delete_group(selector, force, Verification::default_enabled())
    }

    fn delete_group_with_verification(
        &self,
        selector: &GroupSelector,
        force: bool,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.write_delete_group(selector, force, verification)
    }

    fn set_group_members(
        &self,
        targets: &[GroupMembershipTarget],
    ) -> HueResult<Vec<GroupMembershipResult>> {
        self.write_group_members(targets, Verification::default_enabled())
    }

    fn set_group_members_with_verification(
        &self,
        targets: &[GroupMembershipTarget],
        verification: Verification,
    ) -> HueResult<Vec<GroupMembershipResult>> {
        self.write_group_members(targets, verification)
    }

    fn create_scene(&self, request: &SceneCreate) -> HueResult<ResourceWriteResult> {
        self.write_create_scene(request, Verification::default_enabled())
    }

    fn create_scene_with_verification(
        &self,
        request: &SceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_create_scene(request, verification)
    }

    fn delete_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.write_delete_scene(id, Verification::default_enabled())
    }

    fn delete_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.write_delete_scene(id, verification)
    }

    fn create_scheduled(
        &self,
        request: &CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError> {
        self.scheduler_control()?.create(request.clone())
    }

    fn list_scheduled(
        &self,
        request: &ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError> {
        self.scheduler_control()?.list(*request)
    }

    fn cancel_scheduled(
        &self,
        request: &CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError> {
        self.scheduler_control()?.cancel(request.clone())
    }
}
