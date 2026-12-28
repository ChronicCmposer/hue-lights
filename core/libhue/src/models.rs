use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

use crate::error::HueError;

fn deserialize_optional_state<'de, D, T>(deserializer: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: serde::de::DeserializeOwned,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    match value {
        None => Ok(None),
        Some(serde_json::Value::Object(map)) if map.is_empty() => Ok(None),
        Some(value) => serde_json::from_value(value)
            .map(Some)
            .map_err(<D::Error as serde::de::Error>::custom),
    }
}

pub const MAX_RESOURCE_ID_LEN: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ResourceId(String);

impl ResourceId {
    pub fn parse(value: &str) -> Result<Self, HueError> {
        if value.is_empty() {
            return Err(HueError::validation("resource ID must not be empty"));
        }
        if value.len() > MAX_RESOURCE_ID_LEN {
            return Err(HueError::validation(format!(
                "resource ID must be at most {MAX_RESOURCE_ID_LEN} characters"
            )));
        }
        if !value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
        {
            return Err(HueError::validation(
                "resource ID contains invalid characters",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for ResourceId {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl AsRef<str> for ResourceId {
    fn as_ref(&self) -> &str {
        &self.0
    }
}

impl Serialize for ResourceId {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for ResourceId {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::parse(&value).map_err(<D::Error as serde::de::Error>::custom)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceType {
    Bridge,
    Light,
    Room,
    Zone,
    GroupedLight,
    Scene,
    SmartScene,
    BehaviorInstance,
    BehaviorScript,
}

impl ResourceType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bridge => "bridge",
            Self::Light => "light",
            Self::Room => "room",
            Self::Zone => "zone",
            Self::GroupedLight => "grouped_light",
            Self::Scene => "scene",
            Self::SmartScene => "smart_scene",
            Self::BehaviorInstance => "behavior_instance",
            Self::BehaviorScript => "behavior_script",
        }
    }
}

impl fmt::Display for ResourceType {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ResourceIdentifier {
    rid: ResourceId,
    rtype: String,
}

impl ResourceIdentifier {
    pub fn rid(&self) -> &ResourceId {
        &self.rid
    }

    pub fn rtype(&self) -> &str {
        &self.rtype
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceMetadata {
    name: String,
    archetype: Option<String>,
}

impl ResourceMetadata {
    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn archetype(&self) -> Option<&str> {
        self.archetype.as_deref()
    }
}

fn deserialize_optional_error_type<'de, D>(deserializer: D) -> Result<Option<u16>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum RawErrorType {
        Number(u16),
        Other(serde::de::IgnoredAny),
    }

    let raw = Option::<RawErrorType>::deserialize(deserializer)?;
    Ok(match raw {
        Some(RawErrorType::Number(value)) => Some(value),
        _ => None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceError {
    #[serde(
        rename = "type",
        default,
        deserialize_with = "deserialize_optional_error_type",
        skip_serializing_if = "Option::is_none"
    )]
    error_type: Option<u16>,
    description: String,
}

impl ResourceError {
    pub fn error_type(&self) -> Option<u16> {
        self.error_type
    }

    pub fn description(&self) -> &str {
        &self.description
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceEnvelope<T> {
    errors: Vec<ResourceError>,
    data: Vec<T>,
}

impl<T> ResourceEnvelope<T> {
    pub fn errors(&self) -> &[ResourceError] {
        &self.errors
    }

    pub fn data(&self) -> &[T] {
        &self.data
    }

    pub fn into_data(self) -> Vec<T> {
        self.data
    }
}

pub(crate) trait ResourceModel {
    const RESOURCE_TYPE: ResourceType;

    fn resource_type(&self) -> ResourceType;
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BridgeTimeZone {
    time_zone: String,
}

impl BridgeTimeZone {
    pub fn time_zone(&self) -> &str {
        &self.time_zone
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BridgeResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    owner: ResourceIdentifier,
    bridge_id: String,
    time_zone: Option<BridgeTimeZone>,
}

impl BridgeResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn owner(&self) -> &ResourceIdentifier {
        &self.owner
    }

    pub fn bridge_id(&self) -> &str {
        &self.bridge_id
    }

    pub fn time_zone(&self) -> Option<&BridgeTimeZone> {
        self.time_zone.as_ref()
    }
}

impl ResourceModel for BridgeResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::Bridge;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnState {
    on: bool,
}

impl OnState {
    pub fn on(&self) -> bool {
        self.on
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimmingState {
    brightness: f64,
    min_dim_level: Option<f64>,
}

impl DimmingState {
    pub fn brightness(&self) -> f64 {
        self.brightness
    }

    pub fn min_dim_level(&self) -> Option<f64> {
        self.min_dim_level
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MirekSchema {
    mirek_minimum: u16,
    mirek_maximum: u16,
}

impl MirekSchema {
    pub fn mirek_minimum(&self) -> u16 {
        self.mirek_minimum
    }

    pub fn mirek_maximum(&self) -> u16 {
        self.mirek_maximum
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorTemperatureState {
    mirek: Option<u16>,
    mirek_valid: Option<bool>,
    mirek_schema: Option<MirekSchema>,
}

impl ColorTemperatureState {
    pub fn mirek(&self) -> Option<u16> {
        self.mirek
    }

    pub fn mirek_valid(&self) -> Option<bool> {
        self.mirek_valid
    }

    pub fn mirek_schema(&self) -> Option<&MirekSchema> {
        self.mirek_schema.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct XyColor {
    x: f64,
    y: f64,
}

impl XyColor {
    pub fn x(&self) -> f64 {
        self.x
    }

    pub fn y(&self) -> f64 {
        self.y
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorGamut {
    red: XyColor,
    green: XyColor,
    blue: XyColor,
}

impl ColorGamut {
    pub fn red(&self) -> &XyColor {
        &self.red
    }

    pub fn green(&self) -> &XyColor {
        &self.green
    }

    pub fn blue(&self) -> &XyColor {
        &self.blue
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ColorState {
    xy: XyColor,
    gamut: Option<ColorGamut>,
    gamut_type: Option<String>,
}

impl ColorState {
    pub fn xy(&self) -> &XyColor {
        &self.xy
    }

    pub fn gamut(&self) -> Option<&ColorGamut> {
        self.gamut.as_ref()
    }

    pub fn gamut_type(&self) -> Option<&str> {
        self.gamut_type.as_deref()
    }
}

fn derive_color_mode(
    has_color: bool,
    color_temperature_valid: Option<bool>,
) -> Option<&'static str> {
    if color_temperature_valid == Some(true) {
        return Some("color_temperature");
    }
    if has_color {
        return Some("xy");
    }
    if color_temperature_valid.is_some() {
        return Some("color_temperature");
    }
    None
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightDynamics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
}

impl LightDynamics {
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }

    pub fn duration(&self) -> Option<u32> {
        self.duration
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    owner: ResourceIdentifier,
    metadata: ResourceMetadata,
    on: OnState,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    dimming: Option<DimmingState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color: Option<ColorState>,
    mode: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    dynamics: Option<LightDynamics>,
}

impl LightResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn owner(&self) -> &ResourceIdentifier {
        &self.owner
    }

    pub fn metadata(&self) -> &ResourceMetadata {
        &self.metadata
    }

    pub fn on(&self) -> &OnState {
        &self.on
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn dynamics(&self) -> Option<&LightDynamics> {
        self.dynamics.as_ref()
    }

    pub fn color_mode(&self) -> Option<&'static str> {
        derive_color_mode(
            self.color.is_some(),
            self.color_temperature
                .as_ref()
                .map(|temperature| temperature.mirek_valid() == Some(true)),
        )
    }
}

impl ResourceModel for LightResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::Light;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RoomResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    children: Vec<ResourceIdentifier>,
    services: Vec<ResourceIdentifier>,
    metadata: ResourceMetadata,
}

impl RoomResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn children(&self) -> &[ResourceIdentifier] {
        &self.children
    }

    pub fn services(&self) -> &[ResourceIdentifier] {
        &self.services
    }

    pub fn metadata(&self) -> &ResourceMetadata {
        &self.metadata
    }
}

impl ResourceModel for RoomResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::Room;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoneResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    children: Vec<ResourceIdentifier>,
    services: Vec<ResourceIdentifier>,
    metadata: ResourceMetadata,
}

impl ZoneResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn children(&self) -> &[ResourceIdentifier] {
        &self.children
    }

    pub fn services(&self) -> &[ResourceIdentifier] {
        &self.services
    }

    pub fn metadata(&self) -> &ResourceMetadata {
        &self.metadata
    }
}

impl ResourceModel for ZoneResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::Zone;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GroupedLightResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    owner: ResourceIdentifier,
    on: OnState,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    dimming: Option<DimmingState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color: Option<ColorState>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    dynamics: Option<LightDynamics>,
}

impl GroupedLightResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn owner(&self) -> &ResourceIdentifier {
        &self.owner
    }

    pub fn on(&self) -> &OnState {
        &self.on
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn dynamics(&self) -> Option<&LightDynamics> {
        self.dynamics.as_ref()
    }

    pub fn color_mode(&self) -> Option<&'static str> {
        derive_color_mode(
            self.color.is_some(),
            self.color_temperature
                .as_ref()
                .map(|temperature| temperature.mirek_valid() == Some(true)),
        )
    }
}

impl ResourceModel for GroupedLightResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::GroupedLight;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SceneStatus {
    active: String,
}

impl SceneStatus {
    pub fn active(&self) -> &str {
        &self.active
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneActionState {
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    on: Option<OnState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    dimming: Option<DimmingState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(default, deserialize_with = "deserialize_optional_state")]
    color: Option<ColorState>,
}

impl SceneActionState {
    pub fn on(&self) -> Option<&OnState> {
        self.on.as_ref()
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneAction {
    target: ResourceIdentifier,
    action: SceneActionState,
}

impl SceneAction {
    pub fn target(&self) -> &ResourceIdentifier {
        &self.target
    }

    pub fn action(&self) -> &SceneActionState {
        &self.action
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SceneResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    actions: Vec<SceneAction>,
    group: ResourceIdentifier,
    metadata: ResourceMetadata,
    speed: Option<f64>,
    auto_dynamic: Option<bool>,
    status: Option<SceneStatus>,
}

impl SceneResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn actions(&self) -> &[SceneAction] {
        &self.actions
    }

    pub fn group(&self) -> &ResourceIdentifier {
        &self.group
    }

    pub fn metadata(&self) -> &ResourceMetadata {
        &self.metadata
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }

    pub fn auto_dynamic(&self) -> Option<bool> {
        self.auto_dynamic
    }

    pub fn status(&self) -> Option<&SceneStatus> {
        self.status.as_ref()
    }
}

impl ResourceModel for SceneResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::Scene;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}
