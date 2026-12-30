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
    ZigbeeDeviceDiscovery,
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
            Self::ZigbeeDeviceDiscovery => "zigbee_device_discovery",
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


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlertFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_values: Option<Vec<String>>,
}

impl AlertFeature {
    pub fn action_values(&self) -> Option<&[String]> {
        self.action_values.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ColorTemperatureDeltaFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mirek_delta: Option<i32>,
}

impl ColorTemperatureDeltaFeature {
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    pub fn mirek_delta(&self) -> Option<i32> {
        self.mirek_delta
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DimmingDeltaFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    brightness_delta: Option<f64>,
}

impl DimmingDeltaFeature {
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    pub fn brightness_delta(&self) -> Option<f64> {
        self.brightness_delta
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentOrientationConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    orientation: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    configurable: Option<bool>,
}

impl ContentOrientationConfiguration {
    pub fn orientation(&self) -> Option<&str> {
        self.orientation.as_deref()
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn configurable(&self) -> Option<bool> {
        self.configurable
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentOrderConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    order: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    configurable: Option<bool>,
}

impl ContentOrderConfiguration {
    pub fn order(&self) -> Option<&str> {
        self.order.as_deref()
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn configurable(&self) -> Option<bool> {
        self.configurable
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentAssociationConfiguration {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    association: Option<String>,
}

impl ContentAssociationConfiguration {
    pub fn association(&self) -> Option<&str> {
        self.association.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContentConfiguration {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    orientation: Option<ContentOrientationConfiguration>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    order: Option<ContentOrderConfiguration>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    association: Option<ContentAssociationConfiguration>,
}

impl ContentConfiguration {
    pub fn orientation(&self) -> Option<&ContentOrientationConfiguration> {
        self.orientation.as_ref()
    }

    pub fn order(&self) -> Option<&ContentOrderConfiguration> {
        self.order.as_ref()
    }

    pub fn association(&self) -> Option<&ContentAssociationConfiguration> {
        self.association.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectsFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_values: Option<Vec<String>>,
}

impl EffectsFeature {
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn effect_values(&self) -> Option<&[String]> {
        self.effect_values.as_deref()
    }

    pub fn status_values(&self) -> Option<&[String]> {
        self.status_values.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectsV2Parameters {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color: Option<ColorState>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
}

impl EffectsV2Parameters {
    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectsV2Action {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect_values: Option<Vec<String>>,
}

impl EffectsV2Action {
    pub fn effect_values(&self) -> Option<&[String]> {
        self.effect_values.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectsV2Status {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect_values: Option<Vec<String>>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    parameters: Option<EffectsV2Parameters>,
}

impl EffectsV2Status {
    pub fn effect(&self) -> Option<&str> {
        self.effect.as_deref()
    }

    pub fn effect_values(&self) -> Option<&[String]> {
        self.effect_values.as_deref()
    }

    pub fn parameters(&self) -> Option<&EffectsV2Parameters> {
        self.parameters.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EffectsV2Feature {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    action: Option<EffectsV2Action>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    status: Option<EffectsV2Status>,
}

impl EffectsV2Feature {
    pub fn action(&self) -> Option<&EffectsV2Action> {
        self.action.as_ref()
    }

    pub fn status(&self) -> Option<&EffectsV2Status> {
        self.status.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientFeaturePoint {
    color: ColorState,
}

impl GradientFeaturePoint {
    pub fn color(&self) -> &ColorState {
        &self.color
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct GradientFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    points: Option<Vec<GradientFeaturePoint>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    points_capable: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pixel_count: Option<u32>,
}

impl GradientFeature {
    pub fn points(&self) -> Option<&[GradientFeaturePoint]> {
        self.points.as_deref()
    }

    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn mode_values(&self) -> Option<&[String]> {
        self.mode_values.as_deref()
    }

    pub fn points_capable(&self) -> Option<u32> {
        self.points_capable
    }

    pub fn pixel_count(&self) -> Option<u32> {
        self.pixel_count
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentifyFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action: Option<String>,
}

impl IdentifyFeature {
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerUpOnState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    on: Option<OnState>,
}

impl PowerUpOnState {
    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn on(&self) -> Option<&OnState> {
        self.on.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerUpDimmingState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    dimming: Option<DimmingState>,
}

impl PowerUpDimmingState {
    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerUpColorState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    mode: Option<String>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color: Option<ColorState>,
}

impl PowerUpColorState {
    pub fn mode(&self) -> Option<&str> {
        self.mode.as_deref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PowerUpFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    preset: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    configured: Option<bool>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    on: Option<PowerUpOnState>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    dimming: Option<PowerUpDimmingState>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color: Option<PowerUpColorState>,
}

impl PowerUpFeature {
    pub fn preset(&self) -> Option<&str> {
        self.preset.as_deref()
    }

    pub fn configured(&self) -> Option<bool> {
        self.configured
    }

    pub fn on(&self) -> Option<&PowerUpOnState> {
        self.on.as_ref()
    }

    pub fn dimming(&self) -> Option<&PowerUpDimmingState> {
        self.dimming.as_ref()
    }

    pub fn color(&self) -> Option<&PowerUpColorState> {
        self.color.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProductData {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    model_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    manufacturer_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    product_archetype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    certified: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    software_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    archetype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    function: Option<String>,
}

impl ProductData {
    pub fn model_id(&self) -> Option<&str> {
        self.model_id.as_deref()
    }

    pub fn manufacturer_name(&self) -> Option<&str> {
        self.manufacturer_name.as_deref()
    }

    pub fn product_name(&self) -> Option<&str> {
        self.product_name.as_deref()
    }

    pub fn product_archetype(&self) -> Option<&str> {
        self.product_archetype.as_deref()
    }

    pub fn certified(&self) -> Option<bool> {
        self.certified
    }

    pub fn software_version(&self) -> Option<&str> {
        self.software_version.as_deref()
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn archetype(&self) -> Option<&str> {
        self.archetype.as_deref()
    }

    pub fn function(&self) -> Option<&str> {
        self.function.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalingFeatureStatus {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signal: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    estimated_end: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    colors: Option<Vec<ColorState>>,
}

impl SignalingFeatureStatus {
    pub fn signal(&self) -> Option<&str> {
        self.signal.as_deref()
    }

    pub fn estimated_end(&self) -> Option<&str> {
        self.estimated_end.as_deref()
    }

    pub fn colors(&self) -> Option<&[ColorState]> {
        self.colors.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SignalingFeature {
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    status: Option<SignalingFeatureStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    signal_values: Option<Vec<String>>,
}

impl SignalingFeature {
    pub fn status(&self) -> Option<&SignalingFeatureStatus> {
        self.status.as_ref()
    }

    pub fn signal_values(&self) -> Option<&[String]> {
        self.signal_values.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TimedEffectsFeature {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effect_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
}

impl TimedEffectsFeature {
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn effect(&self) -> Option<&str> {
        self.effect.as_deref()
    }

    pub fn status_values(&self) -> Option<&[String]> {
        self.status_values.as_deref()
    }

    pub fn effect_values(&self) -> Option<&[String]> {
        self.effect_values.as_deref()
    }

    pub fn duration(&self) -> Option<u32> {
        self.duration
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LightDynamics {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    status_values: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed_valid: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    duration: Option<u32>,
}

impl LightDynamics {
    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn status_values(&self) -> Option<&[String]> {
        self.status_values.as_deref()
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }

    pub fn speed_valid(&self) -> Option<bool> {
        self.speed_valid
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
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    alert: Option<AlertFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    color_temperature_delta: Option<ColorTemperatureDeltaFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    content_configuration: Option<ContentConfiguration>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    dimming_delta: Option<DimmingDeltaFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    effects: Option<EffectsFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    effects_v2: Option<EffectsV2Feature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    gradient: Option<GradientFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    identify: Option<IdentifyFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    powerup: Option<PowerUpFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    product_data: Option<ProductData>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    service_id: Option<u32>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    signaling: Option<SignalingFeature>,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    timed_effects: Option<TimedEffectsFeature>,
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

    pub fn alert(&self) -> Option<&AlertFeature> {
        self.alert.as_ref()
    }

    pub fn color_temperature_delta(&self) -> Option<&ColorTemperatureDeltaFeature> {
        self.color_temperature_delta.as_ref()
    }

    pub fn content_configuration(&self) -> Option<&ContentConfiguration> {
        self.content_configuration.as_ref()
    }

    pub fn dimming_delta(&self) -> Option<&DimmingDeltaFeature> {
        self.dimming_delta.as_ref()
    }

    pub fn effects(&self) -> Option<&EffectsFeature> {
        self.effects.as_ref()
    }

    pub fn effects_v2(&self) -> Option<&EffectsV2Feature> {
        self.effects_v2.as_ref()
    }

    pub fn gradient(&self) -> Option<&GradientFeature> {
        self.gradient.as_ref()
    }

    pub fn identify(&self) -> Option<&IdentifyFeature> {
        self.identify.as_ref()
    }

    pub fn powerup(&self) -> Option<&PowerUpFeature> {
        self.powerup.as_ref()
    }

    pub fn product_data(&self) -> Option<&ProductData> {
        self.product_data.as_ref()
    }

    pub fn service_id(&self) -> Option<u32> {
        self.service_id
    }

    pub fn signaling(&self) -> Option<&SignalingFeature> {
        self.signaling.as_ref()
    }

    pub fn timed_effects(&self) -> Option<&TimedEffectsFeature> {
        self.timed_effects.as_ref()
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


#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZigbeeDeviceDiscoveryAction {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    action_type_values: Option<Vec<String>>,
}

impl ZigbeeDeviceDiscoveryAction {
    pub fn action_type_values(&self) -> Option<&[String]> {
        self.action_type_values.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ZigbeeDeviceDiscoveryResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    owner: ResourceIdentifier,
    status: String,
    #[serde(
        default,
        deserialize_with = "deserialize_optional_state",
        skip_serializing_if = "Option::is_none"
    )]
    action: Option<ZigbeeDeviceDiscoveryAction>,
}

impl ZigbeeDeviceDiscoveryResource {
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

    pub fn status(&self) -> &str {
        &self.status
    }

    pub fn action(&self) -> Option<&ZigbeeDeviceDiscoveryAction> {
        self.action.as_ref()
    }
}

impl ResourceModel for ZigbeeDeviceDiscoveryResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::ZigbeeDeviceDiscovery;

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
