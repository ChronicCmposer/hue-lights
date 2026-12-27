use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use hue_tools::{
    HueBackend, HueReadResult, HueReadSource, HueResult, HueWriteResult,
};
use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MutationResult, ResourceId, ResourceType, SceneRecall, SceneResource,
};
use serde::Serialize;
use serde_json::{Map, Value};

pub(crate) const DEFAULT_WRITE_CONFIRMATION_TIMEOUT: Duration = Duration::from_secs(1);
const CONFIRMATION_POLL_INTERVAL: Duration = Duration::from_millis(5);
const NON_STATE_FIELDS: [&str; 5] = ["id", "type", "id_v1", "owner", "metadata"];

use crate::actions::StoreAction;
use crate::effects::StoreEffects;
use crate::service::HueService;
use crate::state::{FetchStatus, ListenerStatus, ResourceKey, ResourceSnapshot};
use crate::state_log::StateLogError;
use crate::store::Store;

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

pub struct HueStoreBackend {
    store: Store,
    service: Arc<HueService>,
    confirmation_timeout: Duration,
}

impl HueStoreBackend {
    pub fn new(store: Store, service: Arc<HueService>, confirmation_timeout: Duration) -> Self {
        Self {
            store,
            service,
            confirmation_timeout,
        }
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

    fn matching_observed(
        &self,
        key: &ResourceKey,
        requested: &Map<String, Value>,
    ) -> Option<Value> {
        let observed = self.store.select(|state| {
            state
                .resource(key)
                .map(|snapshot| observed_state(snapshot))
        })?;
        if matches_requested(&observed, requested) {
            Some(Value::Object(observed))
        } else {
            None
        }
    }

    fn current_observed(&self, key: &ResourceKey) -> Value {
        self.store
            .select(|state| {
                state
                    .resource(key)
                    .map(|snapshot| Value::Object(observed_state(snapshot)))
                    .unwrap_or(Value::Null)
            })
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
        let requested = state_fields(state)?;
        let result = self.service.set_light(id.clone(), state.clone())?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        let (verified, observed) = self.confirm_write(&key, &requested)?;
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
        let requested = state_fields(state)?;
        let result = self
            .service
            .set_group(grouped_light_id.clone(), state.clone())?;
        let key = ResourceKey::new(
            ResourceType::GroupedLight.as_str(),
            grouped_light_id.clone(),
        );
        let (verified, observed) = self.confirm_write(&key, &requested)?;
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

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<MutationResult<SceneRecall>> {
        self.service.recall_scene(scene_id.clone(), *recall)
    }
}
