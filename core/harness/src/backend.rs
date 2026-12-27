use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use hue_tools::{
    BrightnessAdjustment, HueBackend, HueReadResult, HueReadSource, HueResult, HueWriteResult,
    SceneLightResult, SceneRecallResult, TargetKind, TargetSelector, TargetState, TargetWrite,
    TargetWriteResult, WritePath,
};
use libhue::state::{BRIGHTNESS_MAX, BRIGHTNESS_MIN, DimmingState, DynamicsState};
use libhue::{
    BridgeResource, GroupKind, GroupView, GroupedLightState, HueError, LightResource, LightState,
    ResourceId, ResourceType, SceneActionState, SceneRecall, SceneResource,
};
use serde::Serialize;
use serde_json::{Map, Value, json};

pub(crate) const DEFAULT_WRITE_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(1);
const CONFIRMATION_POLL_INTERVAL: Duration = Duration::from_millis(5);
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
        _ => None,
    }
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

fn matches_requested(observed: &Map<String, Value>, requested: &Map<String, Value>) -> bool {
    requested.iter().all(|(name, expected)| {
        observed
            .get(name)
            .is_some_and(|actual| values_match(actual, expected))
    })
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

enum WritePlan {
    Light {
        id: ResourceId,
        state: LightState,
    },
    Grouped {
        grouped_light_id: ResourceId,
        state: GroupedLightState,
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

pub struct HueStoreBackend {
    store: Store,
    service: Arc<HueService>,
    confirmation_timeout: Duration,
    call_metrics: Arc<CallMetricsState>,
}

impl HueStoreBackend {
    pub fn new(
        store: Store,
        service: Arc<HueService>,
        confirmation_timeout: Duration,
        call_metrics: Arc<CallMetricsState>,
    ) -> Self {
        Self {
            store,
            service,
            confirmation_timeout,
            call_metrics,
        }
    }

    fn mark_accept(&self) {
        self.call_metrics.mark_accept(self.store.now());
    }

    fn mark_event(&self) {
        self.call_metrics.mark_event(self.store.now());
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
                    .oldest_updated_at(resource_types)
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

    fn read_list<T>(
        &self,
        resource_types: &[&str],
        selector: impl FnOnce(&crate::state::StoreState) -> Result<T, HueError>,
    ) -> HueResult<HueReadResult<T>> {
        let connected = self.connected();
        if !connected {
            self.refresh_all()?;
        }
        let value = self.store.select(selector)?;
        let as_of = self.read_timestamp(resource_types);
        let source = if connected {
            HueReadSource::Cache
        } else {
            HueReadSource::Live
        };
        Ok(HueReadResult::new(value, source, as_of))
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

    fn confirm_write(
        &self,
        key: &ResourceKey,
        requested: &Map<String, Value>,
    ) -> HueResult<(bool, Value)> {
        if let Some(observed) = self.matching_observed(key, requested) {
            return Ok((true, observed));
        }
        if !self.connected() {
            return self.live_confirm(key, requested);
        }
        let started = Instant::now();
        loop {
            if let Some(observed) = self.matching_observed(key, requested) {
                return Ok((true, observed));
            }
            if !self.connected() {
                return self.live_confirm(key, requested);
            }
            let elapsed = started.elapsed();
            if elapsed >= self.confirmation_timeout {
                return Ok((false, self.current_observed(key)));
            }
            let remaining = self.confirmation_timeout.saturating_sub(elapsed);
            thread::sleep(remaining.min(CONFIRMATION_POLL_INTERVAL));
        }
    }

    fn build_plans(&self, writes: &[TargetWrite]) -> HueResult<Vec<WritePlan>> {
        if writes.is_empty() {
            return Err(HueError::validation(
                "targets must contain at least one target",
            ));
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
                    state
                        .validate()
                        .map_err(|error| with_target_index(index, error))?;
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
                        plans.push(WritePlan::Grouped {
                            grouped_light_id: id,
                            state: grouped_state,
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
                thread::sleep(remaining_time.min(CONFIRMATION_POLL_INTERVAL));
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

    fn execute_plans(&self, plans: Vec<WritePlan>) -> HueResult<Vec<TargetWriteResult>> {
        let target_count = plans.len();
        let put_count = plans
            .iter()
            .filter(|plan| !matches!(plan, WritePlan::Skipped { .. }))
            .count();
        self.call_metrics.set_counts(target_count, put_count);
        let mut results = Vec::with_capacity(plans.len());
        let mut pending = Vec::new();
        for plan in plans {
            match plan {
                WritePlan::Skipped { id, state } => {
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    let observed = self.current_observed(&key);
                    results.push(WorkingResult {
                        resource_id: id,
                        resource_type: ResourceType::Light,
                        path: WritePath::Lights,
                        state: TargetState::Light(state),
                        verified: false,
                        observed,
                        error: None,
                        diagnostics: Vec::new(),
                        skipped: true,
                    });
                }
                WritePlan::Light { id, state } => {
                    let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
                    let pre_write = self.current_observed_map(&key);
                    let requested = confirmation_fields(&state, pre_write.as_ref())?;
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
                            });
                            pending.push(PendingWrite {
                                index,
                                key,
                                requested,
                            });
                        }
                        Err(error) => {
                            let observed = self.current_observed(&key);
                            results.push(WorkingResult {
                                resource_id: id,
                                resource_type: ResourceType::Light,
                                path: WritePath::Lights,
                                state: TargetState::Light(state),
                                verified: false,
                                observed,
                                error: Some(error),
                                diagnostics: Vec::new(),
                                skipped: false,
                            });
                        }
                    }
                }
                WritePlan::Grouped {
                    grouped_light_id,
                    state,
                } => {
                    let key = ResourceKey::new(
                        ResourceType::GroupedLight.as_str(),
                        grouped_light_id.clone(),
                    );
                    let pre_write = self.current_observed_map(&key);
                    let requested = confirmation_fields(&state, pre_write.as_ref())?;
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
                            });
                            pending.push(PendingWrite {
                                index,
                                key,
                                requested,
                            });
                        }
                        Err(error) => {
                            let observed = self.current_observed(&key);
                            results.push(WorkingResult {
                                resource_id: grouped_light_id,
                                resource_type: ResourceType::GroupedLight,
                                path: WritePath::GroupedLight,
                                state: TargetState::Grouped(state),
                                verified: false,
                                observed,
                                error: Some(error),
                                diagnostics: Vec::new(),
                                skipped: false,
                            });
                        }
                    }
                }
            }
        }
        if put_count > 0 {
            self.mark_accept();
        }
        if !pending.is_empty() {
            let started = Instant::now();
            loop {
                let mut remaining = Vec::new();
                for item in pending.drain(..) {
                    if let Some(observed) = self.matching_observed(&item.key, &item.requested) {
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
                        match self.live_confirm(&item.key, &item.requested) {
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
                thread::sleep(remaining_time.min(CONFIRMATION_POLL_INTERVAL));
            }
            self.mark_event();
        }
        Ok(results
            .into_iter()
            .map(|result| {
                let skipped = result.skipped;
                let built = TargetWriteResult::new(
                    result.resource_id,
                    result.resource_type,
                    result.path,
                    result.state,
                    result.verified,
                    result.observed,
                    result.error,
                    result.diagnostics,
                );
                if skipped {
                    built.with_skipped()
                } else {
                    built
                }
            })
            .collect())
    }
}

impl HueBackend for HueStoreBackend {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>> {
        if self.connected() {
            let cached = self.store.select(|state| {
                state.bridge_info().map(|bridge| {
                    let as_of = state
                        .oldest_updated_at(&[ResourceType::Bridge.as_str()])
                        .map(str::to_owned);
                    (bridge, as_of)
                })
            });
            if let Ok((bridge, as_of)) = cached {
                let as_of = as_of.unwrap_or_else(|| self.store.now_timestamp());
                return Ok(HueReadResult::new(bridge, HueReadSource::Cache, as_of));
            }
        }
        let bridge = self.service.bridge_info()?;
        let snapshot = snapshot_from_serializable(&bridge)?;
        self.store_resources(false, vec![snapshot])?;
        let as_of = self.read_timestamp(&[ResourceType::Bridge.as_str()]);
        Ok(HueReadResult::new(bridge, HueReadSource::Live, as_of))
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.read_list(&[ResourceType::Light.as_str()], |state| state.lights())
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>> {
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        if self.connected() {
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
                return Ok(HueReadResult::new(light, HueReadSource::Cache, as_of));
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
        Ok(HueReadResult::new(light, HueReadSource::Live, as_of))
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.read_list(
            &[
                ResourceType::Room.as_str(),
                ResourceType::Zone.as_str(),
                ResourceType::GroupedLight.as_str(),
                ResourceType::Light.as_str(),
            ],
            |state| state.groups(),
        )
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>> {
        let group_types = [
            ResourceType::Room.as_str(),
            ResourceType::Zone.as_str(),
            ResourceType::GroupedLight.as_str(),
            ResourceType::Light.as_str(),
        ];
        if self.connected() {
            let cached = self.store.select(|state| {
                state.group(id).map(|group| {
                    let as_of = state
                        .oldest_updated_at(&group_types)
                        .map(str::to_owned);
                    (group, as_of)
                })
            });
            if let Ok((group, as_of)) = cached {
                let as_of = as_of.unwrap_or_else(|| self.store.now_timestamp());
                return Ok(HueReadResult::new(group, HueReadSource::Cache, as_of));
            }
        }
        self.refresh_all()?;
        let group = self.store.select(|state| state.group(id))?;
        let as_of = self.read_timestamp(&group_types);
        Ok(HueReadResult::new(group, HueReadSource::Live, as_of))
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.read_list(&[ResourceType::Scene.as_str()], |state| state.scenes())
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>> {
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        let pre_write = self.current_observed_map(&key);
        let requested = confirmation_fields(state, pre_write.as_ref())?;
        self.call_metrics.set_counts(1, 1);
        let result = self.service.set_light(id.clone(), state.clone());
        self.mark_accept();
        let result = result?;
        let confirmation = self.confirm_write(&key, &requested);
        self.mark_event();
        let (verified, observed) = confirmation?;
        let diagnostics = result.diagnostics().to_vec();
        let resource_id = result.resource_id().clone();
        let resource_type = result.resource_type();
        let applied = result.into_state();
        Ok(HueWriteResult::new(
            resource_id,
            resource_type,
            applied,
            verified,
            observed,
            diagnostics,
        ))
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        let key = ResourceKey::new(
            ResourceType::GroupedLight.as_str(),
            grouped_light_id.clone(),
        );
        let pre_write = self.current_observed_map(&key);
        let requested = confirmation_fields(state, pre_write.as_ref())?;
        self.call_metrics.set_counts(1, 1);
        let result = self
            .service
            .set_group(grouped_light_id.clone(), state.clone());
        self.mark_accept();
        let result = result?;
        let confirmation = self.confirm_write(&key, &requested);
        self.mark_event();
        let (verified, observed) = confirmation?;
        let diagnostics = result.diagnostics().to_vec();
        let resource_id = result.resource_id().clone();
        let resource_type = result.resource_type();
        let applied = result.into_state();
        Ok(HueWriteResult::new(
            resource_id,
            resource_type,
            applied,
            verified,
            observed,
            diagnostics,
        ))
    }

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>> {
        let plans = self.build_plans(targets)?;
        self.execute_plans(plans)
    }

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>> {
        let plans = self.build_adjust_plans(targets, adjustment, duration, include_off)?;
        self.execute_plans(plans)
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult> {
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
        self.call_metrics.set_counts(expected.len(), 1);
        let result = self.service.recall_scene(scene_id.clone(), *recall);
        self.mark_accept();
        let result = result?;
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
}
