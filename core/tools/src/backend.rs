use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MutationResult, ResourceId, ResourceType, SceneRecall, SceneResource,
};
use serde_json::Value;

pub type HueResult<T> = Result<T, HueError>;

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

pub trait HueBackend: Send + Sync {
    fn bridge_info(&self) -> HueResult<BridgeResource>;

    fn list_lights(&self) -> HueResult<Vec<LightResource>>;

    fn get_light(&self, id: &ResourceId) -> HueResult<LightResource>;

    fn list_groups(&self) -> HueResult<Vec<GroupView>>;

    fn get_group(&self, id: &ResourceId) -> HueResult<GroupView>;

    fn list_scenes(&self) -> HueResult<Vec<SceneResource>>;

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

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<MutationResult<SceneRecall>>;
}
