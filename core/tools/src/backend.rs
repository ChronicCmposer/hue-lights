use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MutationResult, ResourceId, SceneRecall, SceneResource,
};

pub type HueResult<T> = Result<T, HueError>;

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
    ) -> HueResult<MutationResult<LightState>>;

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<MutationResult<GroupedLightState>>;

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<MutationResult<SceneRecall>>;
}
