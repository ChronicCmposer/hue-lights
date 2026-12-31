use std::sync::Arc;

use hue_scheduler::{
    CancelScheduledRequest, CancelScheduledResult, ControlError, CreateScheduledRequest,
    CreateScheduledResult, ListScheduledRequest, ListScheduledResult, ScheduledJobOrigin,
};
use hue_tools::{
    BrightnessAdjustment, GroupCreateRequest, GroupMembershipResult, GroupMembershipTarget,
    GroupSelector, GroupWriteResult, HueBackend, HueReadResult, HueResult, HueWriteResult,
    ResourceWriteResult, SceneRecallResult, TargetSelector, TargetWrite, TargetWriteResult,
    Verification,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceResource, BehaviorInstanceUpdate,
    BehaviorScriptResource, BridgeResource, DiagnosticResourceType, EventResource, GroupUpdate,
    GroupView, GroupedLightState, LightResource, LightState, ResourceId, SceneCreate, SceneRecall,
    SceneResource, SmartSceneCreate, SmartSceneResource, SmartSceneUpdate,
};

pub struct OriginBackend {
    inner: Arc<dyn HueBackend>,
    origin: Option<ScheduledJobOrigin>,
}

impl OriginBackend {
    pub fn new(inner: Arc<dyn HueBackend>, origin: Option<ScheduledJobOrigin>) -> Self {
        Self { inner, origin }
    }
}

impl HueBackend for OriginBackend {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>> {
        self.inner.bridge_info()
    }

    fn bridge_info_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BridgeResource>> {
        self.inner.bridge_info_fresh(fresh, max_age_ms)
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.inner.list_lights()
    }

    fn list_lights_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.inner.list_lights_fresh(fresh, max_age_ms)
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>> {
        self.inner.get_light(id)
    }

    fn get_light_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<LightResource>> {
        self.inner.get_light_fresh(id, fresh, max_age_ms)
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.inner.list_groups()
    }

    fn list_groups_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.inner.list_groups_fresh(fresh, max_age_ms)
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>> {
        self.inner.get_group(id)
    }

    fn get_group_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<GroupView>> {
        self.inner.get_group_fresh(id, fresh, max_age_ms)
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.inner.list_scenes()
    }

    fn list_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.inner.list_scenes_fresh(fresh, max_age_ms)
    }

    fn list_smart_scenes(&self) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.inner.list_smart_scenes()
    }

    fn list_smart_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.inner.list_smart_scenes_fresh(fresh, max_age_ms)
    }

    fn get_smart_scene(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        self.inner.get_smart_scene(id)
    }

    fn get_smart_scene_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        self.inner.get_smart_scene_fresh(id, fresh, max_age_ms)
    }

    fn list_behavior_scripts(&self) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.inner.list_behavior_scripts()
    }

    fn list_behavior_scripts_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.inner.list_behavior_scripts_fresh(fresh, max_age_ms)
    }

    fn get_behavior_script(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        self.inner.get_behavior_script(id)
    }

    fn get_behavior_script_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        self.inner.get_behavior_script_fresh(id, fresh, max_age_ms)
    }

    fn list_behavior_instances(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.inner.list_behavior_instances()
    }

    fn list_behavior_instances_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.inner.list_behavior_instances_fresh(fresh, max_age_ms)
    }

    fn get_behavior_instance(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        self.inner.get_behavior_instance(id)
    }

    fn get_behavior_instance_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        self.inner
            .get_behavior_instance_fresh(id, fresh, max_age_ms)
    }

    fn list_resources(
        &self,
        resource_type: DiagnosticResourceType,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        self.inner.list_resources(resource_type)
    }

    fn list_resources_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        self.inner
            .list_resources_fresh(resource_type, fresh, max_age_ms)
    }

    fn get_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<EventResource>> {
        self.inner.get_resource(resource_type, id)
    }

    fn get_resource_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<EventResource>> {
        self.inner
            .get_resource_fresh(resource_type, id, fresh, max_age_ms)
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>> {
        self.inner.set_light(id, state)
    }

    fn set_light_with_verification(
        &self,
        id: &ResourceId,
        state: &LightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<LightState>> {
        self.inner.set_light_with_verification(id, state, verification)
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        self.inner.set_group(grouped_light_id, state)
    }

    fn set_group_with_verification(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        self.inner
            .set_group_with_verification(grouped_light_id, state, verification)
    }

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>> {
        self.inner.set_targets(targets)
    }

    fn set_targets_with_verification(
        &self,
        targets: &[TargetWrite],
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.inner
            .set_targets_with_verification(targets, verification)
    }

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.inner
            .adjust_brightness(targets, adjustment, duration, include_off)
    }

    fn adjust_brightness_with_verification(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.inner.adjust_brightness_with_verification(
            targets,
            adjustment,
            duration,
            include_off,
            verification,
        )
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult> {
        self.inner.recall_scene(scene_id, recall)
    }

    fn create_smart_scene(&self, request: &SmartSceneCreate) -> HueResult<ResourceWriteResult> {
        self.inner.create_smart_scene(request)
    }

    fn create_smart_scene_with_verification(
        &self,
        request: &SmartSceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .create_smart_scene_with_verification(request, verification)
    }

    fn update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
    ) -> HueResult<ResourceWriteResult> {
        self.inner.update_smart_scene(id, request)
    }

    fn update_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .update_smart_scene_with_verification(id, request, verification)
    }

    fn delete_smart_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.inner.delete_smart_scene(id)
    }

    fn delete_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .delete_smart_scene_with_verification(id, verification)
    }

    fn create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> HueResult<ResourceWriteResult> {
        self.inner.create_behavior_instance(request)
    }

    fn create_behavior_instance_with_verification(
        &self,
        request: &BehaviorInstanceCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .create_behavior_instance_with_verification(request, verification)
    }

    fn update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> HueResult<ResourceWriteResult> {
        self.inner.update_behavior_instance(id, request)
    }

    fn update_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .update_behavior_instance_with_verification(id, request, verification)
    }

    fn delete_behavior_instance(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.inner.delete_behavior_instance(id)
    }

    fn delete_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .delete_behavior_instance_with_verification(id, verification)
    }

    fn create_scene(&self, request: &SceneCreate) -> HueResult<ResourceWriteResult> {
        self.inner.create_scene(request)
    }

    fn create_scene_with_verification(
        &self,
        request: &SceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .create_scene_with_verification(request, verification)
    }

    fn delete_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.inner.delete_scene(id)
    }

    fn delete_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        self.inner
            .delete_scene_with_verification(id, verification)
    }

    fn create_group(&self, request: &GroupCreateRequest) -> HueResult<GroupWriteResult> {
        self.inner.create_group(request)
    }

    fn create_group_with_verification(
        &self,
        request: &GroupCreateRequest,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.inner
            .create_group_with_verification(request, verification)
    }

    fn update_group(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
    ) -> HueResult<GroupWriteResult> {
        self.inner.update_group(selector, request)
    }

    fn update_group_with_verification(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.inner
            .update_group_with_verification(selector, request, verification)
    }

    fn delete_group(
        &self,
        selector: &GroupSelector,
        force: bool,
    ) -> HueResult<GroupWriteResult> {
        self.inner.delete_group(selector, force)
    }

    fn delete_group_with_verification(
        &self,
        selector: &GroupSelector,
        force: bool,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        self.inner
            .delete_group_with_verification(selector, force, verification)
    }

    fn set_group_members(
        &self,
        targets: &[GroupMembershipTarget],
    ) -> HueResult<Vec<GroupMembershipResult>> {
        self.inner.set_group_members(targets)
    }

    fn set_group_members_with_verification(
        &self,
        targets: &[GroupMembershipTarget],
        verification: Verification,
    ) -> HueResult<Vec<GroupMembershipResult>> {
        self.inner
            .set_group_members_with_verification(targets, verification)
    }

    fn create_scheduled(
        &self,
        request: &CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError> {
        let mut stamped = request.clone();
        if stamped.origin().is_none() {
            if let Some(origin) = &self.origin {
                stamped = stamped.with_origin(origin.clone());
            }
        }
        self.inner.create_scheduled(&stamped)
    }

    fn list_scheduled(
        &self,
        request: &ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError> {
        self.inner.list_scheduled(request)
    }

    fn cancel_scheduled(
        &self,
        request: &CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError> {
        self.inner.cancel_scheduled(request)
    }
}
