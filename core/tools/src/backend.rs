use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    ResourceId, ResourceType, SceneRecall, SceneResource,
};
use serde::{Serialize, Serializer};
use serde_json::Value;

pub type HueResult<T> = Result<T, HueError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HueReadSource {
    Cache,
    Live,
}

impl HueReadSource {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cache => "cache",
            Self::Live => "live",
        }
    }
}

impl Serialize for HueReadSource {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HueReadResult<T> {
    value: T,
    source: HueReadSource,
    as_of: String,
}

impl<T> HueReadResult<T> {
    pub fn new(value: T, source: HueReadSource, as_of: impl Into<String>) -> Self {
        Self {
            value,
            source,
            as_of: as_of.into(),
        }
    }

    pub fn value(&self) -> &T {
        &self.value
    }

    pub fn into_value(self) -> T {
        self.value
    }

    pub fn source(&self) -> HueReadSource {
        self.source
    }

    pub fn as_of(&self) -> &str {
        &self.as_of
    }

    pub fn into_parts(self) -> (T, HueReadSource, String) {
        (self.value, self.source, self.as_of)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct HueWriteResult<S> {
    resource_id: ResourceId,
    resource_type: ResourceType,
    state: S,
    verified: bool,
    observed: Value,
    diagnostics: Vec<String>,
}

impl<S> HueWriteResult<S> {
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        state: S,
        verified: bool,
        observed: Value,
        diagnostics: Vec<String>,
    ) -> Self {
        Self {
            resource_id,
            resource_type,
            state,
            verified,
            observed,
            diagnostics,
        }
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn state(&self) -> &S {
        &self.state
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum TargetKind {
    Light,
    Room,
    Zone,
}

impl TargetKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Room => "room",
            Self::Zone => "zone",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum TargetSelectorValue {
    Id(ResourceId),
    Name(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetSelector {
    kind: Option<TargetKind>,
    value: TargetSelectorValue,
}

impl TargetSelector {
    pub fn from_id(id: ResourceId, kind: Option<TargetKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Id(id),
        }
    }

    pub fn from_name(name: impl Into<String>, kind: Option<TargetKind>) -> Self {
        Self {
            kind,
            value: TargetSelectorValue::Name(name.into()),
        }
    }

    pub fn kind(&self) -> Option<TargetKind> {
        self.kind
    }

    pub fn id(&self) -> Option<&ResourceId> {
        match &self.value {
            TargetSelectorValue::Id(id) => Some(id),
            TargetSelectorValue::Name(_) => None,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match &self.value {
            TargetSelectorValue::Id(_) => None,
            TargetSelectorValue::Name(name) => Some(name),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TargetWrite {
    selector: TargetSelector,
    state: LightState,
}

impl TargetWrite {
    pub fn new(selector: TargetSelector, state: LightState) -> Self {
        Self { selector, state }
    }

    pub fn selector(&self) -> &TargetSelector {
        &self.selector
    }

    pub fn state(&self) -> &LightState {
        &self.state
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum BrightnessAdjustment {
    Factor(f64),
    Delta(f64),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum WritePath {
    GroupedLight,
    Lights,
}

impl WritePath {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::GroupedLight => "grouped_light",
            Self::Lights => "lights",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum TargetState {
    Light(LightState),
    Grouped(GroupedLightState),
}

impl Serialize for TargetState {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Light(state) => state.serialize(serializer),
            Self::Grouped(state) => state.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct TargetWriteResult {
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

impl TargetWriteResult {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        path: WritePath,
        state: TargetState,
        verified: bool,
        observed: Value,
        error: Option<HueError>,
        diagnostics: Vec<String>,
    ) -> Self {
        Self {
            resource_id,
            resource_type,
            path,
            state,
            verified,
            observed,
            error,
            diagnostics,
            skipped: false,
        }
    }

    pub fn with_skipped(mut self) -> Self {
        self.skipped = true;
        self
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn path(&self) -> WritePath {
        self.path
    }

    pub fn state(&self) -> &TargetState {
        &self.state
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn error(&self) -> Option<&HueError> {
        self.error.as_ref()
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }

    pub fn skipped(&self) -> bool {
        self.skipped
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneLightResult {
    resource_id: ResourceId,
    verified: bool,
    observed: Value,
    error: Option<HueError>,
}

impl SceneLightResult {
    pub fn new(
        resource_id: ResourceId,
        verified: bool,
        observed: Value,
        error: Option<HueError>,
    ) -> Self {
        Self {
            resource_id,
            verified,
            observed,
            error,
        }
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn observed(&self) -> &Value {
        &self.observed
    }

    pub fn error(&self) -> Option<&HueError> {
        self.error.as_ref()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct SceneRecallResult {
    resource_id: ResourceId,
    resource_type: ResourceType,
    recall: SceneRecall,
    verified: bool,
    lights: Vec<SceneLightResult>,
    diagnostics: Vec<String>,
}

impl SceneRecallResult {
    pub fn new(
        resource_id: ResourceId,
        resource_type: ResourceType,
        recall: SceneRecall,
        verified: bool,
        lights: Vec<SceneLightResult>,
        diagnostics: Vec<String>,
    ) -> Self {
        Self {
            resource_id,
            resource_type,
            recall,
            verified,
            lights,
            diagnostics,
        }
    }

    pub fn resource_id(&self) -> &ResourceId {
        &self.resource_id
    }

    pub fn resource_type(&self) -> ResourceType {
        self.resource_type
    }

    pub fn recall(&self) -> &SceneRecall {
        &self.recall
    }

    pub fn verified(&self) -> bool {
        self.verified
    }

    pub fn lights(&self) -> &[SceneLightResult] {
        &self.lights
    }

    pub fn diagnostics(&self) -> &[String] {
        &self.diagnostics
    }
}

pub trait HueBackend: Send + Sync {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>>;

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>>;

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>>;

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>>;

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>>;

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>>;

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>>;

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>>;

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>>;

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>>;

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult>;
}
