use std::collections::BTreeSet;
use std::fmt;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::error::HueError;
use crate::models::{
    ResourceId, ResourceIdentifier, ResourceMetadata, ResourceModel, ResourceType,
};
use crate::state::{
    ColorState, ColorTemperatureState, DimmingState, DynamicsState, EffectsState, GradientState,
    OnState, MAX_TRANSITION_DURATION_MS, SPEED_MAX, SPEED_MIN,
};

pub const MAX_RESOURCE_NAME_LEN: usize = 32;
pub const MAX_CONFIGURATION_SCHEMA_DEPTH: usize = 16;
pub const MAX_CONFIGURATION_SCHEMA_NODES: usize = 1024;
pub const MAX_CONFIGURATION_VALIDATION_STEPS: usize = 4096;
pub const MAX_CONFIGURATION_ERRORS: usize = 16;

pub(crate) fn validate_resource_name(name: Option<&str>) -> Result<(), HueError> {
    match name {
        Some(value)
            if !value.trim().is_empty() && value.chars().count() <= MAX_RESOURCE_NAME_LEN =>
        {
            Ok(())
        }
        _ => Err(HueError::validation(format!(
            "metadata.name must be between 1 and {MAX_RESOURCE_NAME_LEN} characters"
        ))),
    }
}

fn validate_group_reference(reference: &ResourceIdentifier, what: &str) -> Result<(), HueError> {
    match reference.rtype() {
        "room" | "zone" => Ok(()),
        _ => Err(HueError::validation(format!(
            "{what} rtype must be room or zone"
        ))),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartSceneState {
    Active,
    Inactive,
}

impl SmartSceneState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Inactive => "inactive",
        }
    }

    pub fn parse(value: &str) -> Result<Self, HueError> {
        match value {
            "active" => Ok(Self::Active),
            "inactive" => Ok(Self::Inactive),
            _ => Err(HueError::validation(
                "smart scene state must be active or inactive",
            )),
        }
    }
}

impl fmt::Display for SmartSceneState {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Weekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl Weekday {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Monday => "monday",
            Self::Tuesday => "tuesday",
            Self::Wednesday => "wednesday",
            Self::Thursday => "thursday",
            Self::Friday => "friday",
            Self::Saturday => "saturday",
            Self::Sunday => "sunday",
        }
    }

    pub fn parse(value: &str) -> Result<Self, HueError> {
        match value {
            "monday" => Ok(Self::Monday),
            "tuesday" => Ok(Self::Tuesday),
            "wednesday" => Ok(Self::Wednesday),
            "thursday" => Ok(Self::Thursday),
            "friday" => Ok(Self::Friday),
            "saturday" => Ok(Self::Saturday),
            "sunday" => Ok(Self::Sunday),
            _ => Err(HueError::validation(
                "weekday must be one of monday, tuesday, wednesday, thursday, friday, saturday, sunday",
            )),
        }
    }
}

impl fmt::Display for Weekday {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartSceneStartTimeKind {
    Time,
    Sunrise,
    Sunset,
}

impl SmartSceneStartTimeKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Time => "time",
            Self::Sunrise => "sunrise",
            Self::Sunset => "sunset",
        }
    }
}

impl fmt::Display for SmartSceneStartTimeKind {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TimeOfDay {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    hour: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    minute: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    second: Option<u8>,
}

impl TimeOfDay {
    pub fn new(hour: u8, minute: u8) -> Self {
        Self {
            hour: Some(hour),
            minute: Some(minute),
            second: None,
        }
    }

    pub fn with_second(mut self, second: u8) -> Self {
        self.second = Some(second);
        self
    }

    pub fn validate(&self) -> Result<(), HueError> {
        let Some(hour) = self.hour else {
            return Err(HueError::validation(
                "time start_time requires hour and minute",
            ));
        };
        let Some(minute) = self.minute else {
            return Err(HueError::validation(
                "time start_time requires hour and minute",
            ));
        };
        if hour > 23 {
            return Err(HueError::validation("time hour must be at most 23"));
        }
        if minute > 59 {
            return Err(HueError::validation("time minute must be at most 59"));
        }
        if let Some(second) = self.second {
            if second > 59 {
                return Err(HueError::validation("time second must be at most 59"));
            }
        }
        Ok(())
    }

    pub fn hour(&self) -> Option<u8> {
        self.hour
    }

    pub fn minute(&self) -> Option<u8> {
        self.minute
    }

    pub fn second(&self) -> Option<u8> {
        self.second
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneStartTime {
    kind: SmartSceneStartTimeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    time: Option<TimeOfDay>,
}

impl SmartSceneStartTime {
    pub fn validate(&self) -> Result<(), HueError> {
        match self.kind {
            SmartSceneStartTimeKind::Time => match &self.time {
                Some(time) => time.validate(),
                None => Err(HueError::validation(
                    "time start_time requires a time object",
                )),
            },
            SmartSceneStartTimeKind::Sunrise | SmartSceneStartTimeKind::Sunset => {
                if self.time.is_some() {
                    return Err(HueError::validation(
                        "start_time time must be omitted unless kind is time",
                    ));
                }
                Ok(())
            }
        }
    }

    pub fn kind(&self) -> SmartSceneStartTimeKind {
        self.kind
    }

    pub fn time(&self) -> Option<&TimeOfDay> {
        self.time.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneTimeslot {
    start_time: SmartSceneStartTime,
    target: ResourceIdentifier,
}

impl SmartSceneTimeslot {
    pub fn validate(&self) -> Result<(), HueError> {
        self.start_time.validate()?;
        if self.target.rtype() != "scene" {
            return Err(HueError::validation(
                "smart scene timeslot target rtype must be scene",
            ));
        }
        Ok(())
    }

    pub fn start_time(&self) -> &SmartSceneStartTime {
        &self.start_time
    }

    pub fn target(&self) -> &ResourceIdentifier {
        &self.target
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneDayTimeslots {
    recurrence: Vec<Weekday>,
    timeslots: Vec<SmartSceneTimeslot>,
}

impl SmartSceneDayTimeslots {
    pub fn validate(&self) -> Result<(), HueError> {
        if self.recurrence.is_empty() {
            return Err(HueError::validation(
                "smart scene timeslot recurrence must not be empty",
            ));
        }
        let mut seen = BTreeSet::new();
        for day in &self.recurrence {
            if !seen.insert(*day) {
                return Err(HueError::validation(
                    "smart scene timeslot recurrence must not repeat days",
                ));
            }
        }
        if self.timeslots.is_empty() {
            return Err(HueError::validation(
                "smart scene day timeslots must not be empty",
            ));
        }
        for timeslot in &self.timeslots {
            timeslot.validate()?;
        }
        Ok(())
    }

    pub fn recurrence(&self) -> &[Weekday] {
        &self.recurrence
    }

    pub fn timeslots(&self) -> &[SmartSceneTimeslot] {
        &self.timeslots
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SmartSceneRecallAction {
    Activate,
    Deactivate,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneRecall {
    action: SmartSceneRecallAction,
}

impl SmartSceneRecall {
    pub fn validate(&self) -> Result<(), HueError> {
        Ok(())
    }

    pub fn action(&self) -> SmartSceneRecallAction {
        self.action
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SmartSceneActiveTimeslot {
    timeslot_id: u32,
    weekday: Weekday,
}

impl SmartSceneActiveTimeslot {
    pub fn timeslot_id(&self) -> u32 {
        self.timeslot_id
    }

    pub fn weekday(&self) -> Weekday {
        self.weekday
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SmartSceneResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    metadata: ResourceMetadata,
    group: ResourceIdentifier,
    week_timeslots: Vec<SmartSceneDayTimeslots>,
    transition_duration: Option<u32>,
    state: SmartSceneState,
    active_timeslot: Option<SmartSceneActiveTimeslot>,
}

impl SmartSceneResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn metadata(&self) -> &ResourceMetadata {
        &self.metadata
    }

    pub fn group(&self) -> &ResourceIdentifier {
        &self.group
    }

    pub fn week_timeslots(&self) -> &[SmartSceneDayTimeslots] {
        &self.week_timeslots
    }

    pub fn transition_duration(&self) -> Option<u32> {
        self.transition_duration
    }

    pub fn state(&self) -> SmartSceneState {
        self.state
    }

    pub fn active_timeslot(&self) -> Option<&SmartSceneActiveTimeslot> {
        self.active_timeslot.as_ref()
    }
}

impl ResourceModel for SmartSceneResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::SmartScene;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResourceMetadataInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    appdata: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    image: Option<ResourceIdentifier>,
}

impl ResourceMetadataInput {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
            appdata: None,
            image: None,
        }
    }

    pub fn with_appdata(mut self, appdata: impl Into<String>) -> Self {
        self.appdata = Some(appdata.into());
        self
    }

    pub fn validate(&self) -> Result<(), HueError> {
        validate_resource_name(self.name.as_deref())
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn appdata(&self) -> Option<&str> {
        self.appdata.as_deref()
    }

    pub fn image(&self) -> Option<&ResourceIdentifier> {
        self.image.as_ref()
    }
}

fn validate_week_timeslots(timeslots: &[SmartSceneDayTimeslots]) -> Result<(), HueError> {
    if timeslots.is_empty() {
        return Err(HueError::validation(
            "smart scene week_timeslots must not be empty",
        ));
    }
    for day in timeslots {
        day.validate()?;
    }
    Ok(())
}

fn validate_transition_duration(duration: Option<u32>) -> Result<(), HueError> {
    if let Some(duration) = duration {
        if duration > MAX_TRANSITION_DURATION_MS {
            return Err(HueError::validation(format!(
                "smart scene transition_duration must be at most {MAX_TRANSITION_DURATION_MS} ms"
            )));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneCreate {
    metadata: ResourceMetadataInput,
    group: ResourceIdentifier,
    week_timeslots: Vec<SmartSceneDayTimeslots>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition_duration: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recall: Option<SmartSceneRecall>,
}

impl SmartSceneCreate {
    pub fn validate(&self) -> Result<(), HueError> {
        self.metadata.validate()?;
        validate_group_reference(&self.group, "smart scene group")?;
        validate_week_timeslots(&self.week_timeslots)?;
        validate_transition_duration(self.transition_duration)?;
        if let Some(recall) = &self.recall {
            recall.validate()?;
        }
        Ok(())
    }

    pub fn metadata(&self) -> &ResourceMetadataInput {
        &self.metadata
    }

    pub fn group(&self) -> &ResourceIdentifier {
        &self.group
    }

    pub fn week_timeslots(&self) -> &[SmartSceneDayTimeslots] {
        &self.week_timeslots
    }

    pub fn transition_duration(&self) -> Option<u32> {
        self.transition_duration
    }

    pub fn recall(&self) -> Option<&SmartSceneRecall> {
        self.recall.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SmartSceneUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<ResourceMetadataInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    week_timeslots: Option<Vec<SmartSceneDayTimeslots>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    transition_duration: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    recall: Option<SmartSceneRecall>,
}

impl SmartSceneUpdate {
    pub fn validate(&self) -> Result<(), HueError> {
        if self.metadata.is_none()
            && self.week_timeslots.is_none()
            && self.transition_duration.is_none()
            && self.recall.is_none()
        {
            return Err(HueError::validation(
                "smart scene update must set at least one field",
            ));
        }
        if let Some(metadata) = &self.metadata {
            metadata.validate()?;
        }
        if let Some(timeslots) = &self.week_timeslots {
            validate_week_timeslots(timeslots)?;
        }
        validate_transition_duration(self.transition_duration)?;
        if let Some(recall) = &self.recall {
            recall.validate()?;
        }
        Ok(())
    }

    pub fn metadata(&self) -> Option<&ResourceMetadataInput> {
        self.metadata.as_ref()
    }

    pub fn week_timeslots(&self) -> Option<&[SmartSceneDayTimeslots]> {
        self.week_timeslots.as_deref()
    }

    pub fn transition_duration(&self) -> Option<u32> {
        self.transition_duration
    }

    pub fn recall(&self) -> Option<&SmartSceneRecall> {
        self.recall.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SceneActionStateInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    on: Option<OnState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dimming: Option<DimmingState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color: Option<ColorState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    color_temperature: Option<ColorTemperatureState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    gradient: Option<GradientState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    effects: Option<EffectsState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dynamics: Option<DynamicsState>,
}

impl SceneActionStateInput {
    fn is_empty(&self) -> bool {
        self.on.is_none()
            && self.dimming.is_none()
            && self.color.is_none()
            && self.color_temperature.is_none()
            && self.gradient.is_none()
            && self.effects.is_none()
            && self.dynamics.is_none()
    }

    pub fn validate(&self) -> Result<(), HueError> {
        if self.is_empty() {
            return Err(HueError::validation(
                "scene action must set at least one field",
            ));
        }
        if self.color.is_some() && self.color_temperature.is_some() {
            return Err(HueError::validation(
                "scene action color and color_temperature are mutually exclusive",
            ));
        }
        if let Some(dimming) = &self.dimming {
            dimming.validate()?;
        }
        if let Some(color) = &self.color {
            color.validate()?;
        }
        if let Some(color_temperature) = &self.color_temperature {
            color_temperature.validate()?;
        }
        if let Some(gradient) = &self.gradient {
            gradient.validate()?;
        }
        if let Some(dynamics) = &self.dynamics {
            if dynamics.speed().is_some() {
                return Err(HueError::validation(
                    "scene action dynamics supports duration only",
                ));
            }
            dynamics.validate()?;
        }
        Ok(())
    }

    pub fn on(&self) -> Option<&OnState> {
        self.on.as_ref()
    }

    pub fn dimming(&self) -> Option<&DimmingState> {
        self.dimming.as_ref()
    }

    pub fn color(&self) -> Option<&ColorState> {
        self.color.as_ref()
    }

    pub fn color_temperature(&self) -> Option<&ColorTemperatureState> {
        self.color_temperature.as_ref()
    }

    pub fn gradient(&self) -> Option<&GradientState> {
        self.gradient.as_ref()
    }

    pub fn effects(&self) -> Option<&EffectsState> {
        self.effects.as_ref()
    }

    pub fn dynamics(&self) -> Option<&DynamicsState> {
        self.dynamics.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneActionInput {
    target: ResourceIdentifier,
    action: SceneActionStateInput,
}

impl SceneActionInput {
    pub fn validate(&self) -> Result<(), HueError> {
        if self.target.rtype() != "light" {
            return Err(HueError::validation(
                "scene action target rtype must be light",
            ));
        }
        self.action.validate()
    }

    pub fn target(&self) -> &ResourceIdentifier {
        &self.target
    }

    pub fn action(&self) -> &SceneActionStateInput {
        &self.action
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SceneCreate {
    metadata: ResourceMetadataInput,
    group: ResourceIdentifier,
    actions: Vec<SceneActionInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    speed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    auto_dynamic: Option<bool>,
}

impl SceneCreate {
    pub fn validate(&self) -> Result<(), HueError> {
        self.metadata.validate()?;
        validate_group_reference(&self.group, "scene group")?;
        for action in &self.actions {
            action.validate()?;
        }
        if let Some(speed) = self.speed {
            if !(SPEED_MIN..=SPEED_MAX).contains(&speed) {
                return Err(HueError::validation(
                    "scene speed must be within 0 and 1",
                ));
            }
        }
        Ok(())
    }

    pub fn metadata(&self) -> &ResourceMetadataInput {
        &self.metadata
    }

    pub fn group(&self) -> &ResourceIdentifier {
        &self.group
    }

    pub fn actions(&self) -> &[SceneActionInput] {
        &self.actions
    }

    pub fn speed(&self) -> Option<f64> {
        self.speed
    }

    pub fn auto_dynamic(&self) -> Option<bool> {
        self.auto_dynamic
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviorInstanceMetadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

impl BehaviorInstanceMetadata {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: Some(name.into()),
        }
    }

    pub fn validate(&self) -> Result<(), HueError> {
        validate_resource_name(self.name.as_deref())
    }

    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorInstanceCreate {
    script_id: ResourceId,
    enabled: bool,
    configuration: Map<String, Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<BehaviorInstanceMetadata>,
}

impl BehaviorInstanceCreate {
    pub fn validate(&self) -> Result<(), HueError> {
        if let Some(metadata) = &self.metadata {
            metadata.validate()?;
        }
        Ok(())
    }

    pub fn script_id(&self) -> &ResourceId {
        &self.script_id
    }

    pub fn enabled(&self) -> bool {
        self.enabled
    }

    pub fn configuration(&self) -> &Map<String, Value> {
        &self.configuration
    }

    pub fn metadata(&self) -> Option<&BehaviorInstanceMetadata> {
        self.metadata.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BehaviorInstanceUpdate {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    configuration: Option<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<BehaviorInstanceMetadata>,
}

impl BehaviorInstanceUpdate {
    pub fn validate(&self) -> Result<(), HueError> {
        if self.enabled.is_none() && self.configuration.is_none() && self.metadata.is_none() {
            return Err(HueError::validation(
                "behavior instance update must set at least one field",
            ));
        }
        if let Some(metadata) = &self.metadata {
            metadata.validate()?;
        }
        Ok(())
    }

    pub fn enabled(&self) -> Option<bool> {
        self.enabled
    }

    pub fn configuration(&self) -> Option<&Map<String, Value>> {
        self.configuration.as_ref()
    }

    pub fn metadata(&self) -> Option<&BehaviorInstanceMetadata> {
        self.metadata.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviorScriptMetadata {
    name: Option<String>,
    category: Option<String>,
}

impl BehaviorScriptMetadata {
    pub fn name(&self) -> Option<&str> {
        self.name.as_deref()
    }

    pub fn category(&self) -> Option<&str> {
        self.category.as_deref()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorScriptResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    metadata: Option<BehaviorScriptMetadata>,
    description: Option<String>,
    version: Option<String>,
    configuration_schema: Option<Map<String, Value>>,
    state_schema: Option<Map<String, Value>>,
    trigger_schema: Option<Map<String, Value>>,
}

impl BehaviorScriptResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn metadata(&self) -> Option<&BehaviorScriptMetadata> {
        self.metadata.as_ref()
    }

    pub fn description(&self) -> Option<&str> {
        self.description.as_deref()
    }

    pub fn version(&self) -> Option<&str> {
        self.version.as_deref()
    }

    pub fn configuration_schema(&self) -> Option<&Map<String, Value>> {
        self.configuration_schema.as_ref()
    }

    pub fn state_schema(&self) -> Option<&Map<String, Value>> {
        self.state_schema.as_ref()
    }

    pub fn trigger_schema(&self) -> Option<&Map<String, Value>> {
        self.trigger_schema.as_ref()
    }
}

impl ResourceModel for BehaviorScriptResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::BehaviorScript;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BehaviorInstanceDependee {
    target: ResourceIdentifier,
    level: String,
    #[serde(rename = "type")]
    dependee_type: String,
}

impl BehaviorInstanceDependee {
    pub fn target(&self) -> &ResourceIdentifier {
        &self.target
    }

    pub fn level(&self) -> &str {
        &self.level
    }

    pub fn dependee_type(&self) -> &str {
        &self.dependee_type
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BehaviorInstanceResource {
    id: ResourceId,
    #[serde(rename = "type")]
    resource_type: ResourceType,
    id_v1: Option<String>,
    script_id: Option<ResourceId>,
    enabled: Option<bool>,
    configuration: Option<Map<String, Value>>,
    metadata: Option<BehaviorInstanceMetadata>,
    state: Option<Map<String, Value>>,
    status: Option<String>,
    last_error: Option<String>,
    dependees: Option<Vec<BehaviorInstanceDependee>>,
}

impl BehaviorInstanceResource {
    pub fn id(&self) -> &ResourceId {
        &self.id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn id_v1(&self) -> Option<&str> {
        self.id_v1.as_deref()
    }

    pub fn script_id(&self) -> Option<&ResourceId> {
        self.script_id.as_ref()
    }

    pub fn enabled(&self) -> Option<bool> {
        self.enabled
    }

    pub fn configuration(&self) -> Option<&Map<String, Value>> {
        self.configuration.as_ref()
    }

    pub fn metadata(&self) -> Option<&BehaviorInstanceMetadata> {
        self.metadata.as_ref()
    }

    pub fn state(&self) -> Option<&Map<String, Value>> {
        self.state.as_ref()
    }

    pub fn status(&self) -> Option<&str> {
        self.status.as_deref()
    }

    pub fn last_error(&self) -> Option<&str> {
        self.last_error.as_deref()
    }

    pub fn dependees(&self) -> Option<&[BehaviorInstanceDependee]> {
        self.dependees.as_deref()
    }
}

impl ResourceModel for BehaviorInstanceResource {
    const RESOURCE_TYPE: ResourceType = ResourceType::BehaviorInstance;

    fn resource_type(&self) -> ResourceType {
        self.resource_type
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigurationValidation {
    Valid,
    Invalid(Vec<String>),
    Unsupported(String),
}

struct SchemaCheck {
    nodes: usize,
    unsupported: Option<String>,
}

fn supported_schema_type(value: &str) -> bool {
    matches!(
        value,
        "object" | "array" | "string" | "number" | "integer" | "boolean" | "null"
    )
}

fn check_schema_fields(
    state: &mut SchemaCheck,
    fields: &Map<String, Value>,
    depth: usize,
) -> bool {
    if depth > MAX_CONFIGURATION_SCHEMA_DEPTH {
        state.unsupported = Some("configuration schema nesting exceeds limit".to_owned());
        return false;
    }
    state.nodes += 1;
    if state.nodes > MAX_CONFIGURATION_SCHEMA_NODES {
        state.unsupported = Some("configuration schema is too large".to_owned());
        return false;
    }
    for (key, value) in fields {
        match key.as_str() {
            "type" => {
                let valid = value
                    .as_str()
                    .map(supported_schema_type)
                    .unwrap_or(false);
                if !valid {
                    state.unsupported = Some("configuration schema uses an unsupported type".to_owned());
                    return false;
                }
            }
            "properties" => {
                let Some(properties) = value.as_object() else {
                    state.unsupported =
                        Some("configuration schema properties must be an object".to_owned());
                    return false;
                };
                for property in properties.values() {
                    if !check_schema_value(state, property, depth + 1) {
                        return false;
                    }
                }
            }
            "items" => {
                if !check_schema_value(state, value, depth + 1) {
                    return false;
                }
            }
            "additionalProperties" => match value {
                Value::Bool(_) => {}
                Value::Object(_) => {
                    if !check_schema_fields(state, value.as_object().expect("checked object"), depth + 1) {
                        return false;
                    }
                }
                _ => {
                    state.unsupported = Some(
                        "configuration schema additionalProperties must be a boolean or object"
                            .to_owned(),
                    );
                    return false;
                }
            },
            "required" => {
                let valid = value
                    .as_array()
                    .map(|items| items.iter().all(Value::is_string))
                    .unwrap_or(false);
                if !valid {
                    state.unsupported =
                        Some("configuration schema required must be an array of strings".to_owned());
                    return false;
                }
            }
            "enum" => {
                if !value.is_array() {
                    state.unsupported =
                        Some("configuration schema enum must be an array".to_owned());
                    return false;
                }
            }
            "title" | "description" | "$schema" | "$id" | "default" | "examples"
            | "deprecated" | "readOnly" | "writeOnly" => {}
            _ => {
                state.unsupported =
                    Some(format!("configuration schema uses unsupported keyword {key}"));
                return false;
            }
        }
    }
    true
}

fn check_schema_value(state: &mut SchemaCheck, value: &Value, depth: usize) -> bool {
    let Some(fields) = value.as_object() else {
        state.unsupported = Some("configuration schema node must be an object".to_owned());
        return false;
    };
    check_schema_fields(state, fields, depth)
}

struct ValidationContext {
    steps: usize,
    errors: Vec<String>,
    unsupported: Option<String>,
}

impl ValidationContext {
    fn step(&mut self) -> bool {
        self.steps += 1;
        if self.steps > MAX_CONFIGURATION_VALIDATION_STEPS {
            self.unsupported = Some("configuration is too large to validate".to_owned());
            return false;
        }
        true
    }

    fn error(&mut self, message: String) {
        if self.errors.len() < MAX_CONFIGURATION_ERRORS {
            self.errors.push(message);
        }
    }
}

fn type_description(expected: &str) -> &'static str {
    match expected {
        "object" => "an object",
        "array" => "an array",
        "string" => "a string",
        "number" => "a number",
        "integer" => "an integer",
        "boolean" => "a boolean",
        "null" => "null",
        _ => "the expected type",
    }
}

fn value_matches_type(value: &Value, expected: &str) -> bool {
    match expected {
        "object" => value.is_object(),
        "array" => value.is_array(),
        "string" => value.is_string(),
        "number" => value.is_number(),
        "integer" => value.as_i64().is_some() || value.as_u64().is_some(),
        "boolean" => value.is_boolean(),
        "null" => value.is_null(),
        _ => false,
    }
}

fn validate_value_against_map(
    context: &mut ValidationContext,
    value: &Value,
    schema: &Map<String, Value>,
    path: &str,
) {
    if !context.step() {
        return;
    }
    if let Some(Value::Array(allowed)) = schema.get("enum") {
        if !allowed.iter().any(|candidate| candidate == value) {
            context.error(format!("{path} must be one of the allowed values"));
        }
    }
    if let Some(Value::String(expected)) = schema.get("type") {
        if !value_matches_type(value, expected) {
            context.error(format!(
                "{path} must be {}",
                type_description(expected)
            ));
            return;
        }
    }
    if let Some(object) = value.as_object() {
        validate_object_fields(context, object, schema, path);
    }
    if let Some(array) = value.as_array() {
        if let Some(items) = schema.get("items") {
            if let Some(items_schema) = items.as_object() {
                for (index, item) in array.iter().enumerate() {
                    validate_value_against_map(
                        context,
                        item,
                        items_schema,
                        &format!("{path}[{index}]"),
                    );
                }
            }
        }
    }
}

fn validate_value_against_schema(
    context: &mut ValidationContext,
    value: &Value,
    schema: &Value,
    path: &str,
) {
    let Some(schema_map) = schema.as_object() else {
        context.unsupported = Some("configuration schema node must be an object".to_owned());
        return;
    };
    validate_value_against_map(context, value, schema_map, path);
}

fn validate_object_fields(
    context: &mut ValidationContext,
    value: &Map<String, Value>,
    schema: &Map<String, Value>,
    path: &str,
) {
    let properties = schema.get("properties").and_then(Value::as_object);
    if let Some(Value::Array(required)) = schema.get("required") {
        for key in required.iter().filter_map(Value::as_str) {
            if !value.contains_key(key) {
                context.error(format!("{path}.{key} is required"));
            }
        }
    }
    if let Some(properties) = properties {
        for (key, property_schema) in properties {
            if let Some(child) = value.get(key) {
                validate_value_against_schema(
                    context,
                    child,
                    property_schema,
                    &format!("{path}.{key}"),
                );
            }
        }
    }
    match schema.get("additionalProperties") {
        Some(Value::Bool(false)) => {
            for key in value.keys() {
                let known = properties
                    .map(|properties| properties.contains_key(key))
                    .unwrap_or(false);
                if !known {
                    context.error(format!("{path}.{key} is not allowed"));
                }
            }
        }
        Some(Value::Object(additional_schema)) => {
            for (key, child) in value {
                let known = properties
                    .map(|properties| properties.contains_key(key))
                    .unwrap_or(false);
                if !known {
                    validate_value_against_map(
                        context,
                        child,
                        additional_schema,
                        &format!("{path}.{key}"),
                    );
                }
            }
        }
        _ => {}
    }
}

fn validate_root_object(
    context: &mut ValidationContext,
    configuration: &Map<String, Value>,
    schema: &Map<String, Value>,
) {
    if !context.step() {
        return;
    }
    if let Some(Value::Array(allowed)) = schema.get("enum") {
        let allowed_match = allowed
            .iter()
            .any(|candidate| candidate.as_object() == Some(configuration));
        if !allowed_match {
            context.error("configuration must be one of the allowed values".to_owned());
        }
    }
    if let Some(Value::String(expected)) = schema.get("type") {
        if expected != "object" {
            context.error(format!(
                "configuration must be {}",
                type_description(expected)
            ));
            return;
        }
    }
    validate_object_fields(context, configuration, schema, "configuration");
}

pub fn validate_behavior_configuration(
    schema: &Map<String, Value>,
    configuration: &Map<String, Value>,
) -> ConfigurationValidation {
    let mut check = SchemaCheck {
        nodes: 0,
        unsupported: None,
    };
    if !check_schema_fields(&mut check, schema, 0) {
        return ConfigurationValidation::Unsupported(
            check
                .unsupported
                .unwrap_or_else(|| "configuration schema is not supported".to_owned()),
        );
    }
    let mut context = ValidationContext {
        steps: 0,
        errors: Vec::new(),
        unsupported: None,
    };
    validate_root_object(&mut context, configuration, schema);
    if let Some(reason) = context.unsupported {
        return ConfigurationValidation::Unsupported(reason);
    }
    if context.errors.is_empty() {
        ConfigurationValidation::Valid
    } else {
        ConfigurationValidation::Invalid(context.errors)
    }
}
