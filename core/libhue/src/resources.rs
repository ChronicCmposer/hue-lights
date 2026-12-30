use std::collections::BTreeSet;
use std::fmt;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::client::HueClient;
use crate::error::{ErrorCategory, HueError};
use crate::events::EventResource;
use crate::models::{
    BridgeResource, GroupedLightResource, LightResource, ResourceEnvelope, ResourceError,
    ResourceId, ResourceIdentifier, ResourceModel, ResourceType, RoomResource, SceneResource,
    ZigbeeDeviceDiscoveryResource, ZoneResource,
};
use crate::scheduling::{
    BehaviorInstanceResource, BehaviorScriptResource, SmartSceneResource,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupKind {
    Room,
    Zone,
}

impl GroupKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Room => "room",
            Self::Zone => "zone",
        }
    }
}

impl fmt::Display for GroupKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiagnosticResourceType {
    Device,
    ZigbeeConnectivity,
    ZigbeeDeviceDiscovery,
    DevicePower,
    DeviceSoftwareUpdate,
}

impl DiagnosticResourceType {
    pub const ALL: [Self; 5] = [
        Self::Device,
        Self::ZigbeeConnectivity,
        Self::ZigbeeDeviceDiscovery,
        Self::DevicePower,
        Self::DeviceSoftwareUpdate,
    ];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Device => "device",
            Self::ZigbeeConnectivity => "zigbee_connectivity",
            Self::ZigbeeDeviceDiscovery => "zigbee_device_discovery",
            Self::DevicePower => "device_power",
            Self::DeviceSoftwareUpdate => "device_software_update",
        }
    }

    pub fn parse(value: &str) -> Result<Self, HueError> {
        match value {
            "device" => Ok(Self::Device),
            "zigbee_connectivity" => Ok(Self::ZigbeeConnectivity),
            "zigbee_device_discovery" => Ok(Self::ZigbeeDeviceDiscovery),
            "device_power" => Ok(Self::DevicePower),
            "device_software_update" => Ok(Self::DeviceSoftwareUpdate),
            _ => Err(HueError::validation(
                "diagnostic resource type must be one of device, zigbee_connectivity, zigbee_device_discovery, device_power, device_software_update",
            )),
        }
    }
}

impl fmt::Display for DiagnosticResourceType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupView {
    id: ResourceId,
    kind: GroupKind,
    name: String,
    archetype: Option<String>,
    child_light_ids: Vec<ResourceId>,
    grouped_light: Option<GroupedLightResource>,
}

impl GroupView {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn kind(&self) -> GroupKind {
        self.kind
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn archetype(&self) -> Option<&str> {
        self.archetype.as_deref()
    }

    pub fn child_light_ids(&self) -> &[ResourceId] {
        &self.child_light_ids
    }

    pub fn grouped_light(&self) -> Option<&GroupedLightResource> {
        self.grouped_light.as_ref()
    }
}

async fn fetch_list<T>(client: &HueClient, path: &str, what: &str) -> Result<Vec<T>, HueError>
where
    T: DeserializeOwned + ResourceModel,
{
    let what = client.redact(what);
    let response = client
        .get(path)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    let envelope: ResourceEnvelope<T> = decode_envelope(client, response.body(), &what)?;
    map_envelope_errors(client, envelope.errors(), &what)?;
    validate_items(envelope.data(), &what)?;
    Ok(envelope.into_data())
}

async fn fetch_single<T>(client: &HueClient, path: &str, what: &str) -> Result<T, HueError>
where
    T: DeserializeOwned + ResourceModel,
{
    let what = client.redact(what);
    let response = client
        .get(path)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    let envelope: ResourceEnvelope<T> = decode_envelope(client, response.body(), &what)?;
    map_envelope_errors(client, envelope.errors(), &what)?;
    let data = envelope.into_data();
    if data.is_empty() {
        return Err(HueError::not_found(format!("{what} was not found")));
    }
    if data.len() > 1 {
        return Err(HueError::protocol(format!(
            "{what} response contained {} resources",
            data.len()
        )));
    }
    if let Some(item) = data.first() {
        if item.resource_type() != T::RESOURCE_TYPE {
            return Err(HueError::protocol(format!(
                "{what} response contained unexpected resource type {}",
                item.resource_type()
            )));
        }
    }
    data.into_iter()
        .next()
        .ok_or_else(|| HueError::not_found(format!("{what} was not found")))
}

async fn fetch_event_list(
    client: &HueClient,
    path: &str,
    what: &str,
    expected_type: &str,
) -> Result<Vec<EventResource>, HueError> {
    let what = client.redact(what);
    let response = client
        .get(path)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    let envelope: ResourceEnvelope<EventResource> =
        decode_envelope(client, response.body(), &what)?;
    map_envelope_errors(client, envelope.errors(), &what)?;
    let data = envelope.into_data();
    for item in &data {
        if item.resource_type() != expected_type {
            return Err(HueError::protocol(format!(
                "{what} response contained unexpected resource type {}",
                item.resource_type()
            )));
        }
    }
    Ok(data)
}

async fn fetch_event_resource(
    client: &HueClient,
    path: &str,
    what: &str,
    expected_type: &str,
    expected_id: &ResourceId,
) -> Result<EventResource, HueError> {
    let what = client.redact(what);
    let response = client
        .get(path)
        .await
        .map_err(|error| map_not_found(error, &what))?;
    let envelope: ResourceEnvelope<EventResource> =
        decode_envelope(client, response.body(), &what)?;
    map_envelope_errors(client, envelope.errors(), &what)?;
    let data = envelope.into_data();
    if data.len() != 1 {
        return Err(HueError::protocol(format!(
            "{what} response contained {} resources",
            data.len()
        )));
    }
    let resource = data
        .into_iter()
        .next()
        .ok_or_else(|| HueError::not_found(format!("{what} was not found")))?;
    if resource.resource_type() != expected_type || resource.id() != expected_id {
        return Err(HueError::protocol(format!(
            "{what} response did not match the requested resource"
        )));
    }
    Ok(resource)
}

pub(crate) fn decode_envelope<T: DeserializeOwned>(
    client: &HueClient,
    body: &str,
    what: &str,
) -> Result<ResourceEnvelope<T>, HueError> {
    serde_json::from_str(body).map_err(|error| {
        HueError::protocol(client.redact(&format!("failed to decode {what} response: {error}")))
    })
}

pub(crate) fn map_not_found(error: HueError, what: &str) -> HueError {
    if error.category() == ErrorCategory::Http && error.status_code() == Some(404) {
        let diagnostics = error.diagnostics().to_vec();
        return HueError::not_found(format!("{what} was not found"))
            .with_diagnostics(diagnostics);
    }
    error
}

pub(crate) fn map_envelope_errors(
    client: &HueClient,
    errors: &[ResourceError],
    what: &str,
) -> Result<(), HueError> {
    let Some(error) = errors.first() else {
        return Ok(());
    };
    let diagnostics: Vec<String> = errors
        .iter()
        .map(|error| client.redact(error.description()))
        .collect();
    let description = client.redact(error.description());
    match error.error_type() {
        Some(404) => Err(HueError::not_found(format!("{what} was not found"))
            .with_diagnostics(diagnostics)),
        Some(code) => Err(HueError::http_status(
            code,
            client.redact(&format!(
                "bridge reported error {code} for {what}: {description}"
            )),
        )
        .with_diagnostics(diagnostics)),
        None => Err(HueError::http(client.redact(&format!(
            "bridge reported an error for {what}: {description}"
        )))
        .with_diagnostics(diagnostics)),
    }
}

fn validate_items<T: ResourceModel>(items: &[T], what: &str) -> Result<(), HueError> {
    for item in items {
        if item.resource_type() != T::RESOURCE_TYPE {
            return Err(HueError::protocol(format!(
                "{what} response contained unexpected resource type {}",
                item.resource_type()
            )));
        }
    }
    Ok(())
}

impl HueClient {
    pub async fn all_resources(&self) -> Result<Vec<EventResource>, HueError> {
        let what = "resource list";
        let response = self
            .get("/clip/v2/resource")
            .await
            .map_err(|error| map_not_found(error, what))?;
        let envelope: ResourceEnvelope<EventResource> =
            decode_envelope(self, response.body(), what)?;
        map_envelope_errors(self, envelope.errors(), what)?;
        Ok(envelope.into_data())
    }

    pub async fn get_resource(
        &self,
        resource_type: ResourceType,
        id: &ResourceId,
    ) -> Result<EventResource, HueError> {
        if resource_type == ResourceType::Bridge {
            return Err(HueError::validation(
                "bridge resources are fetched with bridge_info",
            ));
        }
        let path = format!(
            "/clip/v2/resource/{}/{}",
            resource_type.as_str(),
            id.as_str()
        );
        let what = format!("{} {}", resource_type.as_str(), id.as_str());
        fetch_event_resource(self, &path, &what, resource_type.as_str(), id).await
    }

    pub async fn list_diagnostic_resources(
        &self,
        resource_type: DiagnosticResourceType,
    ) -> Result<Vec<EventResource>, HueError> {
        let path = format!("/clip/v2/resource/{}", resource_type.as_str());
        let what = format!("{} list", resource_type.as_str());
        fetch_event_list(self, &path, &what, resource_type.as_str()).await
    }

    pub async fn get_diagnostic_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
    ) -> Result<EventResource, HueError> {
        let path = format!(
            "/clip/v2/resource/{}/{}",
            resource_type.as_str(),
            id.as_str()
        );
        let what = format!("{} {}", resource_type.as_str(), id.as_str());
        fetch_event_resource(self, &path, &what, resource_type.as_str(), id).await
    }

    pub async fn bridge_info(&self) -> Result<BridgeResource, HueError> {
        fetch_single(self, "/clip/v2/resource/bridge", "bridge resource").await
    }

    pub async fn list_lights(&self) -> Result<Vec<LightResource>, HueError> {
        fetch_list(self, "/clip/v2/resource/light", "light list").await
    }

    pub async fn get_light(&self, id: &ResourceId) -> Result<LightResource, HueError> {
        let path = format!("/clip/v2/resource/light/{}", id.as_str());
        fetch_single(self, &path, &format!("light {id}")).await
    }

    pub async fn list_zigbee_device_discoveries(
        &self,
    ) -> Result<Vec<ZigbeeDeviceDiscoveryResource>, HueError> {
        fetch_list(
            self,
            "/clip/v2/resource/zigbee_device_discovery",
            "zigbee device discovery list",
        )
        .await
    }

    pub async fn get_zigbee_device_discovery(
        &self,
        id: &ResourceId,
    ) -> Result<ZigbeeDeviceDiscoveryResource, HueError> {
        let path = format!(
            "/clip/v2/resource/zigbee_device_discovery/{}",
            id.as_str()
        );
        fetch_single(self, &path, &format!("zigbee device discovery {id}")).await
    }

    pub async fn list_rooms(&self) -> Result<Vec<RoomResource>, HueError> {
        fetch_list(self, "/clip/v2/resource/room", "room list").await
    }

    pub async fn get_room(&self, id: &ResourceId) -> Result<RoomResource, HueError> {
        let path = format!("/clip/v2/resource/room/{}", id.as_str());
        fetch_single(self, &path, &format!("room {id}")).await
    }

    pub async fn list_zones(&self) -> Result<Vec<ZoneResource>, HueError> {
        fetch_list(self, "/clip/v2/resource/zone", "zone list").await
    }

    pub async fn get_zone(&self, id: &ResourceId) -> Result<ZoneResource, HueError> {
        let path = format!("/clip/v2/resource/zone/{}", id.as_str());
        fetch_single(self, &path, &format!("zone {id}")).await
    }

    pub async fn list_grouped_lights(&self) -> Result<Vec<GroupedLightResource>, HueError> {
        fetch_list(
            self,
            "/clip/v2/resource/grouped_light",
            "grouped light list",
        )
        .await
    }

    pub async fn get_grouped_light(
        &self,
        id: &ResourceId,
    ) -> Result<GroupedLightResource, HueError> {
        let path = format!("/clip/v2/resource/grouped_light/{}", id.as_str());
        fetch_single(self, &path, &format!("grouped light {id}")).await
    }

    pub async fn list_scenes(&self) -> Result<Vec<SceneResource>, HueError> {
        fetch_list(self, "/clip/v2/resource/scene", "scene list").await
    }

    pub async fn list_smart_scenes(&self) -> Result<Vec<SmartSceneResource>, HueError> {
        fetch_list(self, "/clip/v2/resource/smart_scene", "smart scene list").await
    }

    pub async fn get_smart_scene(&self, id: &ResourceId) -> Result<SmartSceneResource, HueError> {
        let path = format!("/clip/v2/resource/smart_scene/{}", id.as_str());
        fetch_single(self, &path, &format!("smart scene {id}")).await
    }

    pub async fn list_behavior_instances(
        &self,
    ) -> Result<Vec<BehaviorInstanceResource>, HueError> {
        fetch_list(
            self,
            "/clip/v2/resource/behavior_instance",
            "behavior instance list",
        )
        .await
    }

    pub async fn get_behavior_instance(
        &self,
        id: &ResourceId,
    ) -> Result<BehaviorInstanceResource, HueError> {
        let path = format!("/clip/v2/resource/behavior_instance/{}", id.as_str());
        fetch_single(self, &path, &format!("behavior instance {id}")).await
    }

    pub async fn list_behavior_scripts(
        &self,
    ) -> Result<Vec<BehaviorScriptResource>, HueError> {
        fetch_list(
            self,
            "/clip/v2/resource/behavior_script",
            "behavior script list",
        )
        .await
    }

    pub async fn get_behavior_script(
        &self,
        id: &ResourceId,
    ) -> Result<BehaviorScriptResource, HueError> {
        let path = format!("/clip/v2/resource/behavior_script/{}", id.as_str());
        fetch_single(self, &path, &format!("behavior script {id}")).await
    }

    pub async fn list_groups(&self) -> Result<Vec<GroupView>, HueError> {
        let rooms = self.list_rooms().await?;
        let zones = self.list_zones().await?;
        let grouped_lights = self.list_grouped_lights().await?;
        let lights = self.list_lights().await?;
        Ok(build_group_views(&rooms, &zones, &grouped_lights, &lights))
    }

    pub async fn get_group(&self, id: &ResourceId) -> Result<GroupView, HueError> {
        let groups = self.list_groups().await?;
        groups
            .into_iter()
            .find(|group| group.id() == id)
            .ok_or_else(|| HueError::not_found(format!("group {id} was not found")))
    }
}

pub fn build_group_views(
    rooms: &[RoomResource],
    zones: &[ZoneResource],
    grouped_lights: &[GroupedLightResource],
    lights: &[LightResource],
) -> Vec<GroupView> {
    let mut groups = Vec::with_capacity(rooms.len() + zones.len());
    for room in rooms {
        groups.push(GroupView {
            id: room.id().clone(),
            kind: GroupKind::Room,
            name: room.metadata().name().to_owned(),
            archetype: room.metadata().archetype().map(str::to_owned),
            child_light_ids: child_light_ids(room.children(), lights),
            grouped_light: find_grouped_light(room.id(), GroupKind::Room, grouped_lights),
        });
    }
    for zone in zones {
        groups.push(GroupView {
            id: zone.id().clone(),
            kind: GroupKind::Zone,
            name: zone.metadata().name().to_owned(),
            archetype: zone.metadata().archetype().map(str::to_owned),
            child_light_ids: child_light_ids(zone.children(), lights),
            grouped_light: find_grouped_light(zone.id(), GroupKind::Zone, grouped_lights),
        });
    }
    groups.sort_by(|left, right| {
        left.kind
            .cmp(&right.kind)
            .then_with(|| left.name.cmp(&right.name))
            .then_with(|| left.id.cmp(&right.id))
    });
    groups
}

fn child_light_ids(
    children: &[ResourceIdentifier],
    lights: &[LightResource],
) -> Vec<ResourceId> {
    let mut ids = BTreeSet::new();
    for child in children {
        if child.rtype() == "light" {
            if lights.iter().any(|light| light.id() == child.rid()) {
                ids.insert(child.rid().clone());
            }
        } else if child.rtype() == "device" {
            for light in lights {
                if light.owner().rtype() == "device" && light.owner().rid() == child.rid() {
                    ids.insert(light.id().clone());
                }
            }
        }
    }
    ids.into_iter().collect()
}

fn find_grouped_light(
    group_id: &ResourceId,
    kind: GroupKind,
    grouped_lights: &[GroupedLightResource],
) -> Option<GroupedLightResource> {
    grouped_lights
        .iter()
        .filter(|light| light.owner().rid() == group_id && light.owner().rtype() == kind.as_str())
        .min_by(|left, right| left.id().cmp(right.id()))
        .cloned()
}
