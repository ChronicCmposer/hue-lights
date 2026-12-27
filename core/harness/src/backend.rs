use std::sync::Arc;

use hue_tools::{HueBackend, HueResult};
use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MutationResult, ResourceId, ResourceType, SceneRecall, SceneResource,
};
use serde::Serialize;
use serde_json::{Map, Value};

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

pub struct HueStoreBackend {
    store: Store,
    service: Arc<HueService>,
}

impl HueStoreBackend {
    pub fn new(store: Store, service: Arc<HueService>) -> Self {
        Self { store, service }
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

    fn read_list<T>(
        &self,
        selector: impl FnOnce(&crate::state::StoreState) -> Result<T, HueError>,
    ) -> HueResult<T> {
        if !self.connected() {
            self.refresh_all()?;
        }
        self.store.select(selector)
    }
}

impl HueBackend for HueStoreBackend {
    fn bridge_info(&self) -> HueResult<BridgeResource> {
        if self.connected() {
            if let Ok(bridge) = self.store.select(|state| state.bridge_info()) {
                return Ok(bridge);
            }
        }
        let bridge = self.service.bridge_info()?;
        let snapshot = snapshot_from_serializable(&bridge)?;
        self.store_resources(false, vec![snapshot])?;
        Ok(bridge)
    }

    fn list_lights(&self) -> HueResult<Vec<LightResource>> {
        self.read_list(|state| state.lights())
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<LightResource> {
        if self.connected() {
            if let Ok(light) = self.store.select(|state| state.light(id)) {
                return Ok(light);
            }
        }
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        self.dispatch(StoreAction::LiveFetchStarted { key: key.clone() })?;
        if let Some(FetchStatus::Failed(error)) = self
            .store
            .select(|state| state.fetch_status(&key).cloned())
        {
            return Err(error);
        }
        self.store.select(|state| state.light(id))
    }

    fn list_groups(&self) -> HueResult<Vec<GroupView>> {
        self.read_list(|state| state.groups())
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<GroupView> {
        if self.connected() {
            if let Ok(group) = self.store.select(|state| state.group(id)) {
                return Ok(group);
            }
        }
        self.refresh_all()?;
        self.store.select(|state| state.group(id))
    }

    fn list_scenes(&self) -> HueResult<Vec<SceneResource>> {
        self.read_list(|state| state.scenes())
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<MutationResult<LightState>> {
        let fields = state_fields(state)?;
        let result = self.service.set_light(id.clone(), state.clone())?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        self.dispatch(StoreAction::SetApplied { key, fields })?;
        Ok(result)
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<MutationResult<GroupedLightState>> {
        let fields = state_fields(state)?;
        let result = self
            .service
            .set_group(grouped_light_id.clone(), state.clone())?;
        let key = ResourceKey::new(
            ResourceType::GroupedLight.as_str(),
            grouped_light_id.clone(),
        );
        self.dispatch(StoreAction::SetApplied { key, fields })?;
        Ok(result)
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<MutationResult<SceneRecall>> {
        self.service.recall_scene(scene_id.clone(), *recall)
    }
}
