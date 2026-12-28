use std::collections::BTreeMap;

use libhue::{
    BehaviorInstanceResource, BehaviorScriptResource, BridgeResource, EventResource, GroupView,
    GroupedLightResource, HueError, LightResource, ResourceId, ResourceType, RoomResource,
    SceneResource, SmartSceneResource, ZoneResource, build_group_views,
};
use serde::de::DeserializeOwned;
use serde::ser::{Serialize, SerializeStruct, Serializer};
use serde_json::{Map, Value, json};

pub const MAX_FETCH_STATES: usize = 64;

pub(crate) fn resource_key_label(key: &ResourceKey) -> String {
    format!("{}/{}", key.resource_type(), key.id().as_str())
}

pub(crate) fn hue_error_json(error: &HueError) -> Value {
    json!({
        "category": error.category().as_str(),
        "context": error.context(),
        "status_code": error.status_code(),
    })
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ResourceKey {
    resource_type: String,
    id: ResourceId,
}

impl ResourceKey {
    pub fn new(resource_type: impl Into<String>, id: ResourceId) -> Self {
        Self {
            resource_type: resource_type.into(),
            id,
        }
    }

    pub fn resource_type(&self) -> &str {
        &self.resource_type
    }

    pub fn id(&self) -> &ResourceId {
        &self.id
    }
}

impl Serialize for ResourceKey {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&resource_key_label(self))
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceSnapshot {
    key: ResourceKey,
    fields: Map<String, Value>,
    updated_at: String,
}

impl ResourceSnapshot {
    pub fn from_event_resource(resource: EventResource) -> Self {
        let resource_type = resource.resource_type().to_owned();
        let id = resource.id().clone();
        Self {
            key: ResourceKey::new(resource_type, id),
            fields: resource.into_fields(),
            updated_at: String::new(),
        }
    }

    pub fn from_json_value(value: Value) -> Result<Self, HueError> {
        let resource: EventResource = serde_json::from_value(value)
            .map_err(|_| HueError::protocol("failed to decode resource snapshot"))?;
        Ok(Self::from_event_resource(resource))
    }

    pub fn key(&self) -> &ResourceKey {
        &self.key
    }

    pub fn updated_at(&self) -> &str {
        &self.updated_at
    }

    pub(crate) fn with_updated_at(mut self, updated_at: &str) -> Self {
        self.updated_at = updated_at.to_owned();
        self
    }

    pub fn field(&self, name: &str) -> Option<&Value> {
        self.fields.get(name)
    }

    pub fn fields(&self) -> &Map<String, Value> {
        &self.fields
    }

    pub fn to_json(&self) -> Value {
        let mut map = self.fields.clone();
        map.insert(
            "id".to_owned(),
            Value::String(self.key.id.as_str().to_owned()),
        );
        map.insert(
            "type".to_owned(),
            Value::String(self.key.resource_type.clone()),
        );
        Value::Object(map)
    }

    pub fn decode<T: DeserializeOwned>(&self) -> Result<T, HueError> {
        serde_json::from_value(self.to_json()).map_err(|_| {
            HueError::protocol(format!(
                "cached {} {} could not be decoded",
                self.key.resource_type, self.key.id
            ))
        })
    }

    pub(crate) fn merged(&self, fields: &Map<String, Value>) -> Self {
        let mut merged = self.fields.clone();
        for (name, value) in fields {
            if name == "id" || name == "type" {
                continue;
            }
            let next = merge_value(merged.get(name), value);
            if let Some(next) = next {
                merged.insert(name.clone(), next);
            }
        }
        Self {
            key: self.key.clone(),
            fields: merged,
            updated_at: self.updated_at.clone(),
        }
    }
}

fn merge_value(existing: Option<&Value>, incoming: &Value) -> Option<Value> {
    match incoming {
        Value::Null => None,
        Value::Object(incoming_map) if incoming_map.is_empty() => None,
        Value::Object(incoming_map) => {
            let existing_map = match existing {
                Some(Value::Object(map)) => Some(map),
                _ => None,
            };
            let mut merged = existing_map.cloned().unwrap_or_default();
            for (name, value) in incoming_map {
                let next = merge_value(merged.get(name), value);
                if let Some(next) = next {
                    merged.insert(name.clone(), next);
                }
            }
            if merged.is_empty() && existing_map.is_none() {
                None
            } else {
                Some(Value::Object(merged))
            }
        }
        other => Some(other.clone()),
    }
}

impl Serialize for ResourceSnapshot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut value = self.to_json();
        if let Value::Object(map) = &mut value {
            map.insert(
                "updated_at".to_owned(),
                Value::String(self.updated_at.clone()),
            );
        }
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListenerStatus {
    Disconnected,
    Connected,
}

impl Serialize for ListenerStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Disconnected => serializer.serialize_str("disconnected"),
            Self::Connected => serializer.serialize_str("connected"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SeedStatus {
    Idle,
    Loading,
    Ready,
    Failed(HueError),
}

impl Serialize for SeedStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            Self::Idle => json!({"state": "idle"}),
            Self::Loading => json!({"state": "loading"}),
            Self::Ready => json!({"state": "ready"}),
            Self::Failed(error) => json!({"state": "failed", "error": hue_error_json(error)}),
        };
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchStatus {
    Loading,
    Failed(HueError),
}

impl Serialize for FetchStatus {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            Self::Loading => json!({"state": "loading"}),
            Self::Failed(error) => json!({"state": "failed", "error": hue_error_json(error)}),
        };
        value.serialize(serializer)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StoreState {
    pub(crate) resources: BTreeMap<ResourceKey, ResourceSnapshot>,
    pub(crate) listener_status: ListenerStatus,
    pub(crate) seed_status: SeedStatus,
    pub(crate) seed_generation: u64,
    pub(crate) fetches: BTreeMap<ResourceKey, FetchStatus>,
}

impl Default for StoreState {
    fn default() -> Self {
        Self {
            resources: BTreeMap::new(),
            listener_status: ListenerStatus::Disconnected,
            seed_status: SeedStatus::Idle,
            seed_generation: 0,
            fetches: BTreeMap::new(),
        }
    }
}

impl Serialize for StoreState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut state = serializer.serialize_struct("StoreState", 5)?;
        let resources: BTreeMap<String, &ResourceSnapshot> = self
            .resources
            .iter()
            .map(|(key, snapshot)| (resource_key_label(key), snapshot))
            .collect();
        let fetches: BTreeMap<String, &FetchStatus> = self
            .fetches
            .iter()
            .map(|(key, status)| (resource_key_label(key), status))
            .collect();
        state.serialize_field("resources", &resources)?;
        state.serialize_field("listener_status", &self.listener_status)?;
        state.serialize_field("seed_status", &self.seed_status)?;
        state.serialize_field("seed_generation", &self.seed_generation)?;
        state.serialize_field("fetches", &fetches)?;
        state.end()
    }
}

impl StoreState {
    pub fn listener_status(&self) -> ListenerStatus {
        self.listener_status
    }

    pub fn seed_status(&self) -> &SeedStatus {
        &self.seed_status
    }

    pub fn seed_generation(&self) -> u64 {
        self.seed_generation
    }

    pub fn resource(&self, key: &ResourceKey) -> Option<&ResourceSnapshot> {
        self.resources.get(key)
    }

    pub fn resources(&self) -> impl Iterator<Item = &ResourceSnapshot> {
        self.resources.values()
    }

    pub fn newest_updated_at(&self, resource_types: &[&str]) -> Option<&str> {
        self.resources
            .iter()
            .filter(|(key, _)| {
                let resource_type = key.resource_type();
                resource_types.contains(&resource_type)
            })
            .map(|(_, snapshot)| snapshot.updated_at())
            .filter(|updated_at| !updated_at.is_empty())
            .max()
    }

    pub fn oldest_updated_at(&self, resource_types: &[&str]) -> Option<&str> {
        self.resources
            .iter()
            .filter(|(key, _)| {
                let resource_type = key.resource_type();
                resource_types.contains(&resource_type)
            })
            .map(|(_, snapshot)| snapshot.updated_at())
            .filter(|updated_at| !updated_at.is_empty())
            .min()
    }

    pub fn resource_count(&self) -> usize {
        self.resources.len()
    }

    pub fn fetch_status(&self, key: &ResourceKey) -> Option<&FetchStatus> {
        self.fetches.get(key)
    }

    pub fn fetch_count(&self) -> usize {
        self.fetches.len()
    }

    fn resources_of_type<T: DeserializeOwned>(
        &self,
        resource_type: &str,
    ) -> Result<Vec<T>, HueError> {
        self.resources
            .values()
            .filter(|snapshot| snapshot.key().resource_type() == resource_type)
            .map(ResourceSnapshot::decode)
            .collect()
    }

    pub fn bridge_info(&self) -> Result<BridgeResource, HueError> {
        self.resources_of_type::<BridgeResource>(ResourceType::Bridge.as_str())?
            .into_iter()
            .next()
            .ok_or_else(|| HueError::not_found("bridge resource was not found"))
    }

    pub fn lights(&self) -> Result<Vec<LightResource>, HueError> {
        self.resources_of_type(ResourceType::Light.as_str())
    }

    pub fn light(&self, id: &ResourceId) -> Result<LightResource, HueError> {
        let key = ResourceKey::new(ResourceType::Light.as_str(), id.clone());
        self.resources
            .get(&key)
            .ok_or_else(|| HueError::not_found(format!("light {id} was not found")))?
            .decode()
    }

    pub fn groups(&self) -> Result<Vec<GroupView>, HueError> {
        let rooms = self.resources_of_type::<RoomResource>(ResourceType::Room.as_str())?;
        let zones = self.resources_of_type::<ZoneResource>(ResourceType::Zone.as_str())?;
        let grouped_lights =
            self.resources_of_type::<GroupedLightResource>(ResourceType::GroupedLight.as_str())?;
        let lights = self.resources_of_type::<LightResource>(ResourceType::Light.as_str())?;
        Ok(build_group_views(&rooms, &zones, &grouped_lights, &lights))
    }

    pub fn group(&self, id: &ResourceId) -> Result<GroupView, HueError> {
        self.groups()?
            .into_iter()
            .find(|group| group.id() == id)
            .ok_or_else(|| HueError::not_found(format!("group {id} was not found")))
    }

    pub fn scenes(&self) -> Result<Vec<SceneResource>, HueError> {
        self.resources_of_type(ResourceType::Scene.as_str())
    }

    fn resource_of_type<T: DeserializeOwned>(
        &self,
        resource_type: &str,
        id: &ResourceId,
        label: &str,
    ) -> Result<T, HueError> {
        let key = ResourceKey::new(resource_type, id.clone());
        self.resources
            .get(&key)
            .ok_or_else(|| HueError::not_found(format!("{label} {id} was not found")))?
            .decode()
    }

    pub fn smart_scenes(&self) -> Result<Vec<SmartSceneResource>, HueError> {
        self.resources_of_type(ResourceType::SmartScene.as_str())
    }

    pub fn smart_scene(&self, id: &ResourceId) -> Result<SmartSceneResource, HueError> {
        self.resource_of_type(ResourceType::SmartScene.as_str(), id, "smart scene")
    }

    pub fn behavior_scripts(&self) -> Result<Vec<BehaviorScriptResource>, HueError> {
        self.resources_of_type(ResourceType::BehaviorScript.as_str())
    }

    pub fn behavior_script(&self, id: &ResourceId) -> Result<BehaviorScriptResource, HueError> {
        self.resource_of_type(ResourceType::BehaviorScript.as_str(), id, "behavior script")
    }

    pub fn behavior_instances(&self) -> Result<Vec<BehaviorInstanceResource>, HueError> {
        self.resources_of_type(ResourceType::BehaviorInstance.as_str())
    }

    pub fn behavior_instance(
        &self,
        id: &ResourceId,
    ) -> Result<BehaviorInstanceResource, HueError> {
        self.resource_of_type(ResourceType::BehaviorInstance.as_str(), id, "behavior instance")
    }

    pub fn event_resources(&self, resource_type: &str) -> Result<Vec<EventResource>, HueError> {
        self.resources
            .values()
            .filter(|snapshot| snapshot.key().resource_type() == resource_type)
            .map(ResourceSnapshot::decode)
            .collect()
    }

    pub fn event_resource(
        &self,
        resource_type: &str,
        id: &ResourceId,
    ) -> Result<EventResource, HueError> {
        self.resource_of_type(resource_type, id, resource_type)
    }
}
