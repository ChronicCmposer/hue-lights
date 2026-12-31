use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hue_scheduler::{
    Baseline, BridgeTime, BridgeTimeSource, CancelScheduledRequest, CancelScheduledResult,
    ControlError, CreateScheduledRequest, CreateScheduledResult, DriftTolerance, HostError,
    ListScheduledRequest, ListScheduledResult, OnDrift, ResolvedTarget, ResolvedTargets,
    ScheduledJobOrigin, SchedulerControl, SchedulerStore, TargetResolver, TargetSpec,
    TargetWriteSpec, TrackedTransition, TransitionTracker, Trigger, TriggerSelection, WriteSpec,
    format_utc_ms,
};
use hue_tools::{
    BRIDGE_INFO_TOOL, BrightnessAdjustment, CREATE_BEHAVIOR_INSTANCE_TOOL, CREATE_GROUP_TOOL,
    CREATE_SCENE_TOOL, CREATE_SMART_SCENE_TOOL, DELETE_BEHAVIOR_INSTANCE_TOOL, DELETE_GROUP_TOOL,
    DELETE_SCENE_TOOL, DELETE_SMART_SCENE_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, HUE_ADJUST_TOOL,
    HUE_CANCEL_SCHEDULED_TOOL, HUE_LIST_SCHEDULED_TOOL, HUE_SET_AT_TOOL, HUE_SET_TOOL,
    GroupCreateRequest, GroupMemberKind, GroupMemberSelector, GroupMembershipResult,
    GroupMembershipTarget, GroupMembershipWriteState, GroupSelector, GroupWriteResult,
    GroupWriteState, HueBackend, HueReadResult, HueResult, HueWriteResult, LIST_GROUPS_TOOL,
    LIST_LIGHTS_TOOL, LIST_SCENES_TOOL, MAX_SET_TARGETS, MAX_VERIFY_MAX_MS, RECALL_SCENE_TOOL,
    ResourceWriteResult, SET_GROUP_MEMBERS_TOOL, SET_GROUP_TOOL, SET_LIGHT_TOOL, SceneLightResult,
    SceneRecallResult,
    TargetSelector, TargetState, TargetWrite, TargetWriteResult, ToolDefinition, ToolOutcome,
    UPDATE_BEHAVIOR_INSTANCE_TOOL, UPDATE_GROUP_TOOL, UPDATE_SMART_SCENE_TOOL, Verification,
    VerificationAttempt, WritePath, WriteReason, WriteStatus, execute_tool, execute_tool_json,
    group_delete_dependents_error, tool_definitions,
};
use libhue::state::{
    BRIGHTNESS_MAX, BRIGHTNESS_MIN, DimmingState, DynamicsState, GRADIENT_POINTS_MAX,
    GRADIENT_POINTS_MIN, MIREK_MAX, MIREK_MIN, SIGNALING_COLORS_MAX, SIGNALING_COLORS_MIN,
    SIGNALING_DURATION_MAX_MS, SPEED_MAX, SPEED_MIN, XY_MAX, XY_MIN,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceResource, BehaviorInstanceUpdate,
    BehaviorScriptResource, BridgeResource, DiagnosticResourceType, EventResource, GroupKind,
    GroupUpdate, GroupView, GroupedLightState, HueError, LightResource,
    LightState, MAX_RESOURCE_ID_LEN, MAX_TRANSITION_DURATION_MS, ResourceId, ResourceIdentifier,
    ResourceType, RoomArchetype, SceneCreate, SceneRecall, SceneResource, SmartSceneCreate,
    SmartSceneResource, SmartSceneUpdate,
};
use serde_json::{Map, Value, json};

#[derive(Debug, Clone, PartialEq)]
struct RecordedTarget {
    selector: String,
    state: Value,
}

#[derive(Debug, Clone, PartialEq)]
struct RecordedMembershipTarget {
    group: String,
    add: Vec<String>,
    remove: Vec<String>,
    allow_empty: bool,
    allow_room_reassign: bool,
}

fn group_selector_label(selector: &GroupSelector) -> String {
    let kind = selector.kind().map(|kind| kind.as_str()).unwrap_or("");
    if let Some(id) = selector.id() {
        if kind.is_empty() {
            format!("id:{}", id.as_str())
        } else {
            format!("id:{}:{}", kind, id.as_str())
        }
    } else {
        format!("name:{}:{}", kind, selector.name().unwrap_or(""))
    }
}

fn member_selector_label(selector: &GroupMemberSelector) -> String {
    let kind = selector.kind().as_str();
    if let Some(id) = selector.id() {
        format!("id:{kind}:{}", id.as_str())
    } else {
        format!("name:{kind}:{}", selector.name().unwrap_or(""))
    }
}

fn group_resource_type(kind: GroupKind) -> ResourceType {
    match kind {
        GroupKind::Room => ResourceType::Room,
        GroupKind::Zone => ResourceType::Zone,
    }
}

fn target_selector_label(selector: &TargetSelector) -> String {
    let kind = selector.kind().map(|kind| kind.as_str()).unwrap_or("");
    if let Some(id) = selector.id() {
        if kind.is_empty() {
            format!("id:{}", id.as_str())
        } else {
            format!("id:{}:{}", kind, id.as_str())
        }
    } else {
        format!("name:{}:{}", kind, selector.name().unwrap_or(""))
    }
}

#[derive(Debug, Clone, PartialEq)]
enum RecordedCall {
    SetLight { id: String, state: Value },
    SetGroup { id: String, state: Value },
    SetTargets { targets: Vec<RecordedTarget> },
    AdjustBrightness {
        targets: Vec<String>,
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    },
    RecallScene { id: String, recall: Value },
    CreateSmartScene { request: Value },
    UpdateSmartScene { id: String, request: Value },
    DeleteSmartScene { id: String },
    CreateBehaviorInstance { request: Value },
    UpdateBehaviorInstance { id: String, request: Value },
    DeleteBehaviorInstance { id: String },
    CreateScene { request: Value },
    DeleteScene { id: String },
    CreateGroup {
        kind: &'static str,
        metadata: Value,
        add: Vec<String>,
        allow_room_reassign: bool,
    },
    UpdateGroup {
        selector: String,
        metadata: Value,
    },
    DeleteGroup {
        selector: String,
        force: bool,
    },
    SetGroupMembers {
        targets: Vec<RecordedMembershipTarget>,
    },
    CreateScheduled {
        request_id: String,
        trigger: Option<Trigger>,
        on_drift: OnDrift,
        include_off: bool,
        drift_tolerance: Option<DriftTolerance>,
        target_count: usize,
    },
    ListScheduled { detail: bool },
    CancelScheduled { job_id: String },
}

struct FakeBackend {
    set_light_error: Option<HueError>,
    set_group_error: Option<HueError>,
    set_targets_error: Option<HueError>,
    adjust_error: Option<HueError>,
    recall_scene_error: Option<HueError>,
    set_light_verified: bool,
    set_light_observed: Option<Value>,
    set_light_diagnostics: Vec<String>,
    set_light_status: Option<(WriteStatus, WriteReason)>,
    set_group_verified: bool,
    set_group_observed: Option<Value>,
    set_group_diagnostics: Vec<String>,
    set_targets_results: Vec<TargetWriteResult>,
    adjust_results: Vec<TargetWriteResult>,
    recall_scene_verified: bool,
    recall_scene_lights: Vec<SceneLightResult>,
    recall_scene_diagnostics: Vec<String>,
    resource_write_error: Option<HueError>,
    resource_write_result: Option<ResourceWriteResult>,
    group_write_error: Option<HueError>,
    group_write_state: Option<GroupWriteState>,
    group_membership_results: Option<Vec<GroupMembershipResult>>,
    last_verification: Mutex<Option<Verification>>,
    set_light_attempts: Vec<VerificationAttempt>,
    set_light_confirmed_at: Option<String>,
    calls: Mutex<Vec<RecordedCall>>,
    scheduler: Option<SchedulerControl>,
}

impl FakeBackend {
    fn new() -> Self {
        Self {
            set_light_error: None,
            set_group_error: None,
            set_targets_error: None,
            adjust_error: None,
            recall_scene_error: None,
            set_light_verified: true,
            set_light_observed: None,
            set_light_diagnostics: Vec::new(),
            set_light_status: None,
            set_group_verified: true,
            set_group_observed: None,
            set_group_diagnostics: Vec::new(),
            set_targets_results: Vec::new(),
            adjust_results: Vec::new(),
            recall_scene_verified: true,
            recall_scene_lights: Vec::new(),
            recall_scene_diagnostics: Vec::new(),
            resource_write_error: None,
            resource_write_result: None,
            group_write_error: None,
            group_write_state: None,
            group_membership_results: None,
            last_verification: Mutex::new(None),
            set_light_attempts: Vec::new(),
            set_light_confirmed_at: None,
            calls: Mutex::new(Vec::new()),
            scheduler: None,
        }
    }

    fn record(&self, call: RecordedCall) {
        self.calls.lock().expect("calls lock").push(call);
    }

    fn calls(&self) -> Vec<RecordedCall> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn group_response(
        &self,
        resource_id: ResourceId,
        kind: GroupKind,
        default_state: GroupWriteState,
    ) -> HueResult<GroupWriteResult> {
        if let Some(error) = &self.group_write_error {
            return Err(error.clone());
        }
        let state = self.group_write_state.clone().unwrap_or(default_state);
        let observed = serde_json::to_value(&state).expect("group state json");
        Ok(HueWriteResult::new(
            resource_id,
            group_resource_type(kind),
            state,
            true,
            observed,
            Vec::new(),
        ))
    }

    fn resource_response(
        &self,
        call: RecordedCall,
        default_id: &str,
        resource_type: ResourceType,
        state: Value,
    ) -> HueResult<ResourceWriteResult> {
        self.record(call);
        if let Some(error) = &self.resource_write_error {
            return Err(error.clone());
        }
        if let Some(result) = &self.resource_write_result {
            return Ok(result.clone());
        }
        let id = ResourceId::parse(default_id).expect("resource id");
        Ok(HueWriteResult::new(
            id,
            resource_type,
            state.clone(),
            true,
            state,
            Vec::new(),
        ))
    }
}

impl HueBackend for FakeBackend {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_light(&self, _id: &ResourceId) -> HueResult<HueReadResult<LightResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_group(&self, _id: &ResourceId) -> HueResult<HueReadResult<GroupView>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_smart_scenes(&self) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_smart_scene(&self, _id: &ResourceId) -> HueResult<HueReadResult<SmartSceneResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_behavior_scripts(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_behavior_script(
        &self,
        _id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_behavior_instances(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_behavior_instance(
        &self,
        _id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn list_resources(
        &self,
        _resource_type: DiagnosticResourceType,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn get_resource(
        &self,
        _resource_type: DiagnosticResourceType,
        _id: &ResourceId,
    ) -> HueResult<HueReadResult<EventResource>> {
        Err(HueError::validation("read tools are not used in mutation tests"))
    }

    fn set_light(
        &self,
        id: &ResourceId,
        state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>> {
        let payload = serde_json::to_value(state).expect("light state json");
        self.record(RecordedCall::SetLight {
            id: id.as_str().to_owned(),
            state: payload.clone(),
        });
        if let Some(error) = &self.set_light_error {
            return Err(error.clone());
        }
        let observed = self
            .set_light_observed
            .clone()
            .unwrap_or_else(|| payload.clone());
        let result = HueWriteResult::new(
            id.clone(),
            ResourceType::Light,
            state.clone(),
            self.set_light_verified,
            observed,
            self.set_light_diagnostics.clone(),
        );
        Ok(match self.set_light_status {
            Some((status, reason)) => result.with_status_reason(status, reason),
            None => result,
        })
    }

    fn set_light_with_verification(
        &self,
        id: &ResourceId,
        state: &LightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<LightState>> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        let result = self.set_light(id, state)?;
        Ok(result
            .with_verification(self.set_light_attempts.clone(), self.set_light_confirmed_at.clone()))
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        let payload = serde_json::to_value(state).expect("grouped light state json");
        self.record(RecordedCall::SetGroup {
            id: grouped_light_id.as_str().to_owned(),
            state: payload.clone(),
        });
        if let Some(error) = &self.set_group_error {
            return Err(error.clone());
        }
        let observed = self
            .set_group_observed
            .clone()
            .unwrap_or_else(|| payload.clone());
        Ok(HueWriteResult::new(
            grouped_light_id.clone(),
            ResourceType::GroupedLight,
            state.clone(),
            self.set_group_verified,
            observed,
            self.set_group_diagnostics.clone(),
        ))
    }

    fn set_group_with_verification(
        &self,
        grouped_light_id: &ResourceId,
        state: &GroupedLightState,
        verification: Verification,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.set_group(grouped_light_id, state)
    }

    fn set_targets(&self, targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>> {
        self.record(RecordedCall::SetTargets {
            targets: targets
                .iter()
                .map(|target| RecordedTarget {
                    selector: target_selector_label(target.selector()),
                    state: serde_json::to_value(target.state()).expect("target state json"),
                })
                .collect(),
        });
        if let Some(error) = &self.set_targets_error {
            return Err(error.clone());
        }
        Ok(self.set_targets_results.clone())
    }

    fn set_targets_with_verification(
        &self,
        targets: &[TargetWrite],
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.set_targets(targets)
    }

    fn adjust_brightness(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.record(RecordedCall::AdjustBrightness {
            targets: targets.iter().map(target_selector_label).collect(),
            adjustment,
            duration,
            include_off,
        });
        if let Some(error) = &self.adjust_error {
            return Err(error.clone());
        }
        Ok(self.adjust_results.clone())
    }

    fn adjust_brightness_with_verification(
        &self,
        targets: &[TargetSelector],
        adjustment: BrightnessAdjustment,
        duration: u32,
        include_off: bool,
        verification: Verification,
    ) -> HueResult<Vec<TargetWriteResult>> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.adjust_brightness(targets, adjustment, duration, include_off)
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult> {
        let payload = serde_json::to_value(recall).expect("scene recall json");
        self.record(RecordedCall::RecallScene {
            id: scene_id.as_str().to_owned(),
            recall: payload,
        });
        if let Some(error) = &self.recall_scene_error {
            return Err(error.clone());
        }
        Ok(SceneRecallResult::new(
            scene_id.clone(),
            ResourceType::Scene,
            *recall,
            self.recall_scene_verified,
            self.recall_scene_lights.clone(),
            self.recall_scene_diagnostics.clone(),
        ))
    }

    fn create_smart_scene(
        &self,
        request: &SmartSceneCreate,
    ) -> HueResult<ResourceWriteResult> {
        let payload = serde_json::to_value(request).expect("smart scene request json");
        self.resource_response(
            RecordedCall::CreateSmartScene {
                request: payload.clone(),
            },
            "smart-new",
            ResourceType::SmartScene,
            payload,
        )
    }

    fn create_smart_scene_with_verification(
        &self,
        request: &SmartSceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.create_smart_scene(request)
    }

    fn update_smart_scene(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
    ) -> HueResult<ResourceWriteResult> {
        let payload = serde_json::to_value(request).expect("smart scene update json");
        self.resource_response(
            RecordedCall::UpdateSmartScene {
                id: id.as_str().to_owned(),
                request: payload.clone(),
            },
            id.as_str(),
            ResourceType::SmartScene,
            payload,
        )
    }

    fn update_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        request: &SmartSceneUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.update_smart_scene(id, request)
    }

    fn delete_smart_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.resource_response(
            RecordedCall::DeleteSmartScene {
                id: id.as_str().to_owned(),
            },
            id.as_str(),
            ResourceType::SmartScene,
            Value::Null,
        )
    }

    fn delete_smart_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.delete_smart_scene(id)
    }

    fn create_behavior_instance(
        &self,
        request: &BehaviorInstanceCreate,
    ) -> HueResult<ResourceWriteResult> {
        let payload = serde_json::to_value(request).expect("behavior create json");
        self.resource_response(
            RecordedCall::CreateBehaviorInstance {
                request: payload.clone(),
            },
            "behavior-new",
            ResourceType::BehaviorInstance,
            payload,
        )
    }

    fn create_behavior_instance_with_verification(
        &self,
        request: &BehaviorInstanceCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.create_behavior_instance(request)
    }

    fn update_behavior_instance(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
    ) -> HueResult<ResourceWriteResult> {
        let payload = serde_json::to_value(request).expect("behavior update json");
        self.resource_response(
            RecordedCall::UpdateBehaviorInstance {
                id: id.as_str().to_owned(),
                request: payload.clone(),
            },
            id.as_str(),
            ResourceType::BehaviorInstance,
            payload,
        )
    }

    fn update_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        request: &BehaviorInstanceUpdate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.update_behavior_instance(id, request)
    }

    fn delete_behavior_instance(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.resource_response(
            RecordedCall::DeleteBehaviorInstance {
                id: id.as_str().to_owned(),
            },
            id.as_str(),
            ResourceType::BehaviorInstance,
            Value::Null,
        )
    }

    fn delete_behavior_instance_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.delete_behavior_instance(id)
    }

    fn create_scene(&self, request: &SceneCreate) -> HueResult<ResourceWriteResult> {
        let payload = serde_json::to_value(request).expect("scene create json");
        self.resource_response(
            RecordedCall::CreateScene {
                request: payload.clone(),
            },
            "scene-new",
            ResourceType::Scene,
            payload,
        )
    }

    fn create_scene_with_verification(
        &self,
        request: &SceneCreate,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.create_scene(request)
    }

    fn delete_scene(&self, id: &ResourceId) -> HueResult<ResourceWriteResult> {
        self.resource_response(
            RecordedCall::DeleteScene {
                id: id.as_str().to_owned(),
            },
            id.as_str(),
            ResourceType::Scene,
            Value::Null,
        )
    }

    fn delete_scene_with_verification(
        &self,
        id: &ResourceId,
        verification: Verification,
    ) -> HueResult<ResourceWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.delete_scene(id)
    }

    fn create_group(
        &self,
        request: &GroupCreateRequest,
    ) -> HueResult<GroupWriteResult> {
        self.record(RecordedCall::CreateGroup {
            kind: request.kind().as_str(),
            metadata: serde_json::to_value(request.metadata()).expect("group metadata json"),
            add: request.add().iter().map(member_selector_label).collect(),
            allow_room_reassign: request.allow_room_reassign(),
        });
        let resource_id = ResourceId::parse("group-new").expect("resource id");
        let state = GroupWriteState::new(request.kind())
            .with_metadata(request.metadata().clone());
        self.group_response(resource_id, request.kind(), state)
    }

    fn create_group_with_verification(
        &self,
        request: &GroupCreateRequest,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.create_group(request)
    }

    fn update_group(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
    ) -> HueResult<GroupWriteResult> {
        self.record(RecordedCall::UpdateGroup {
            selector: group_selector_label(selector),
            metadata: serde_json::to_value(request).expect("group update json"),
        });
        let kind = selector.kind().unwrap_or(GroupKind::Room);
        let resource_id = selector
            .id()
            .cloned()
            .unwrap_or_else(|| ResourceId::parse("resolved-group").expect("resource id"));
        let mut state = GroupWriteState::new(kind);
        if let Some(metadata) = request.metadata() {
            state = state.with_metadata(metadata.clone());
        }
        self.group_response(resource_id, kind, state)
    }

    fn update_group_with_verification(
        &self,
        selector: &GroupSelector,
        request: &GroupUpdate,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.update_group(selector, request)
    }

    fn delete_group(
        &self,
        selector: &GroupSelector,
        force: bool,
    ) -> HueResult<GroupWriteResult> {
        self.record(RecordedCall::DeleteGroup {
            selector: group_selector_label(selector),
            force,
        });
        let kind = selector.kind().unwrap_or(GroupKind::Room);
        let resource_id = selector
            .id()
            .cloned()
            .unwrap_or_else(|| ResourceId::parse("resolved-group").expect("resource id"));
        let state = GroupWriteState::new(kind).with_detached_children(Vec::new());
        self.group_response(resource_id, kind, state)
    }

    fn delete_group_with_verification(
        &self,
        selector: &GroupSelector,
        force: bool,
        verification: Verification,
    ) -> HueResult<GroupWriteResult> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.delete_group(selector, force)
    }

    fn set_group_members(
        &self,
        targets: &[GroupMembershipTarget],
    ) -> HueResult<Vec<GroupMembershipResult>> {
        self.record(RecordedCall::SetGroupMembers {
            targets: targets
                .iter()
                .map(|target| RecordedMembershipTarget {
                    group: group_selector_label(target.group()),
                    add: target.add().iter().map(member_selector_label).collect(),
                    remove: target.remove().iter().map(member_selector_label).collect(),
                    allow_empty: target.allow_empty(),
                    allow_room_reassign: target.allow_room_reassign(),
                })
                .collect(),
        });
        if let Some(error) = &self.group_write_error {
            return Err(error.clone());
        }
        if let Some(results) = &self.group_membership_results {
            return Ok(results.clone());
        }
        let mut results = Vec::with_capacity(targets.len());
        for target in targets {
            let kind = target.group().kind().unwrap_or(GroupKind::Room);
            let resource_id = target
                .group()
                .id()
                .cloned()
                .unwrap_or_else(|| ResourceId::parse("resolved-group").expect("resource id"));
            let state = GroupMembershipWriteState::new(kind).with_changed(true);
            let observed = serde_json::to_value(&state).expect("membership state json");
            results.push(HueWriteResult::new(
                resource_id,
                group_resource_type(kind),
                state,
                true,
                observed,
                Vec::new(),
            ));
        }
        Ok(results)
    }

    fn set_group_members_with_verification(
        &self,
        targets: &[GroupMembershipTarget],
        verification: Verification,
    ) -> HueResult<Vec<GroupMembershipResult>> {
        *self.last_verification.lock().expect("verification lock") = Some(verification);
        self.set_group_members(targets)
    }

    fn create_scheduled(
        &self,
        request: &CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError> {
        self.record(RecordedCall::CreateScheduled {
            request_id: request.request_id().to_owned(),
            trigger: request.trigger().clone().into_trigger().ok(),
            on_drift: request.on_drift(),
            include_off: request.include_off(),
            drift_tolerance: request.drift_tolerance().cloned(),
            target_count: request.write_spec().targets().len(),
        });
        let control = self.scheduler.as_ref().ok_or_else(|| {
            ControlError::Host(HostError::new("scheduler is not configured"))
        })?;
        control.create(request.clone())
    }

    fn list_scheduled(
        &self,
        request: &ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError> {
        self.record(RecordedCall::ListScheduled {
            detail: request.detail(),
        });
        let control = self.scheduler.as_ref().ok_or_else(|| {
            ControlError::Host(HostError::new("scheduler is not configured"))
        })?;
        control.list(*request)
    }

    fn cancel_scheduled(
        &self,
        request: &CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError> {
        self.record(RecordedCall::CancelScheduled {
            job_id: request.job_id().to_owned(),
        });
        let control = self.scheduler.as_ref().ok_or_else(|| {
            ControlError::Host(HostError::new("scheduler is not configured"))
        })?;
        control.cancel(request.clone())
    }
}

fn definition(name: &str) -> ToolDefinition {
    tool_definitions()
        .into_iter()
        .find(|definition| definition.name() == name)
        .expect("tool definition")
}

fn sorted_keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .expect("object value")
        .keys()
        .cloned()
        .collect();
    keys.sort();
    keys
}

fn sorted(keys: &[&str]) -> Vec<String> {
    let mut keys: Vec<String> = keys.iter().map(|key| (*key).to_owned()).collect();
    keys.sort();
    keys
}

fn outcome_json(outcome: &ToolOutcome) -> Value {
    serde_json::from_str(outcome.content()).expect("tool outcome json")
}

fn assert_success(outcome: &ToolOutcome) -> Value {
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let value = outcome_json(outcome);
    assert_eq!(value.get("ok"), Some(&Value::Bool(true)));
    value
}

fn assert_error(outcome: &ToolOutcome, category: &str, message: &str) {
    assert!(
        outcome.is_error(),
        "expected error outcome, got {}",
        outcome.content()
    );
    assert_eq!(
        outcome_json(outcome),
        json!({
            "ok": false,
            "error": {
                "category": category,
                "message": message,
            }
        })
    );
}

fn gradient_points(count: usize) -> Vec<Value> {
    (0..count)
        .map(|_| json!({"color": {"xy": {"x": 0.1, "y": 0.2}}}))
        .collect()
}

fn request(id: Value, field: &str, payload: Value) -> Value {
    let mut map = Map::new();
    map.insert("id".to_owned(), id);
    map.insert(field.to_owned(), payload);
    Value::Object(map)
}

fn valid_payload(tool: &str) -> (&'static str, Value) {
    match tool {
        SET_LIGHT_TOOL => ("state", json!({"on": {"on": true}})),
        SET_GROUP_TOOL => ("state", json!({"on": {"on": false}})),
        RECALL_SCENE_TOOL => ("recall", json!({"action": "active"})),
        _ => panic!("not a mutation tool: {tool}"),
    }
}

fn assert_color_schema(schema: &Value, context: &str) {
    assert_eq!(schema["type"], "object", "{context}");
    assert_eq!(schema["additionalProperties"], false, "{context}");
    assert_eq!(schema["required"], json!(["xy"]), "{context}");
    let xy = &schema["properties"]["xy"];
    assert_eq!(xy["type"], "object", "{context}");
    assert_eq!(xy["additionalProperties"], false, "{context}");
    assert_eq!(xy["required"], json!(["x", "y"]), "{context}");
    assert_eq!(xy["properties"]["x"]["type"], "number", "{context}");
    assert_eq!(xy["properties"]["x"]["minimum"], json!(XY_MIN), "{context}");
    assert_eq!(xy["properties"]["x"]["maximum"], json!(XY_MAX), "{context}");
    assert_eq!(xy["properties"]["y"]["type"], "number", "{context}");
    assert_eq!(xy["properties"]["y"]["minimum"], json!(XY_MIN), "{context}");
    assert_eq!(xy["properties"]["y"]["maximum"], json!(XY_MAX), "{context}");
}

fn assert_dimming_schema(schema: &Value, context: &str) {
    assert_eq!(schema["type"], "object", "{context}");
    assert_eq!(schema["additionalProperties"], false, "{context}");
    assert_eq!(schema["required"], json!(["brightness"]), "{context}");
    let brightness = &schema["properties"]["brightness"];
    assert_eq!(brightness["type"], "number", "{context}");
    assert_eq!(brightness["minimum"], json!(BRIGHTNESS_MIN), "{context}");
    assert_eq!(brightness["maximum"], json!(BRIGHTNESS_MAX), "{context}");
}

#[test]
fn tool_definitions_expose_thirty_four_tools_in_resource_order() {
    let definitions = tool_definitions();
    let names: Vec<&str> = definitions.iter().map(ToolDefinition::name).collect();
    assert_eq!(
        names,
        vec![
            BRIDGE_INFO_TOOL,
            LIST_LIGHTS_TOOL,
            GET_LIGHT_TOOL,
            SET_LIGHT_TOOL,
            LIST_GROUPS_TOOL,
            GET_GROUP_TOOL,
            SET_GROUP_TOOL,
            CREATE_GROUP_TOOL,
            UPDATE_GROUP_TOOL,
            DELETE_GROUP_TOOL,
            SET_GROUP_MEMBERS_TOOL,
            LIST_SCENES_TOOL,
            RECALL_SCENE_TOOL,
            hue_tools::LIST_SMART_SCENES_TOOL,
            hue_tools::GET_SMART_SCENE_TOOL,
            hue_tools::LIST_BEHAVIOR_SCRIPTS_TOOL,
            hue_tools::GET_BEHAVIOR_SCRIPT_TOOL,
            hue_tools::LIST_BEHAVIOR_INSTANCES_TOOL,
            hue_tools::GET_BEHAVIOR_INSTANCE_TOOL,
            hue_tools::LIST_RESOURCES_TOOL,
            hue_tools::GET_RESOURCE_TOOL,
            CREATE_SMART_SCENE_TOOL,
            UPDATE_SMART_SCENE_TOOL,
            DELETE_SMART_SCENE_TOOL,
            CREATE_BEHAVIOR_INSTANCE_TOOL,
            UPDATE_BEHAVIOR_INSTANCE_TOOL,
            DELETE_BEHAVIOR_INSTANCE_TOOL,
            CREATE_SCENE_TOOL,
            DELETE_SCENE_TOOL,
            HUE_SET_TOOL,
            HUE_ADJUST_TOOL,
            HUE_SET_AT_TOOL,
            HUE_LIST_SCHEDULED_TOOL,
            HUE_CANCEL_SCHEDULED_TOOL,
        ]
    );
    for definition in &definitions {
        let wire = definition.to_json();
        assert_eq!(wire["type"], "function");
        let function = wire["function"].as_object().expect("function object");
        assert_eq!(function.len(), 3);
        assert_eq!(function["name"], definition.name());
        assert_eq!(function["description"], definition.description());
        assert_eq!(function["parameters"], *definition.parameters());
        assert!(!definition.description().is_empty());
        let parameters = definition.parameters();
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["additionalProperties"], false);
    }
}

#[test]
fn mutation_schemas_require_id_and_payload_object() {
    for (tool, field) in [
        (SET_LIGHT_TOOL, "state"),
        (SET_GROUP_TOOL, "state"),
        (RECALL_SCENE_TOOL, "recall"),
    ] {
        let parameters = definition(tool).parameters().clone();
        assert_eq!(parameters["type"], "object");
        assert_eq!(parameters["additionalProperties"], false);
        assert_eq!(parameters["required"], json!(["id", field]));
        let expected_keys: Vec<&str> = if tool == RECALL_SCENE_TOOL {
            vec!["id", field, "request_id"]
        } else {
            vec!["id", field, "request_id", "verify"]
        };
        assert_eq!(
            sorted_keys(&parameters["properties"]),
            sorted(&expected_keys)
        );
        let id = &parameters["properties"]["id"];
        assert_eq!(id["type"], "string");
        assert_eq!(id["minLength"], 1);
        assert_eq!(id["maxLength"], MAX_RESOURCE_ID_LEN);
        assert_eq!(id["pattern"], "^[A-Za-z0-9_-]+$");
        let payload = &parameters["properties"][field];
        assert_eq!(payload["type"], "object");
        assert_eq!(payload["additionalProperties"], false);
    }
}

#[test]
fn set_light_schema_covers_every_writable_state_field() {
    let parameters = definition(SET_LIGHT_TOOL).parameters().clone();
    let state = &parameters["properties"]["state"];
    assert_eq!(state["type"], "object");
    assert_eq!(state["additionalProperties"], false);
    assert_eq!(state["minProperties"], 1);
    let properties = &state["properties"];
    assert_eq!(
        sorted_keys(properties),
        sorted(&[
            "on",
            "dimming",
            "dimming_delta",
            "color",
            "color_temperature",
            "gradient",
            "effects",
            "alert",
            "dynamics",
            "signaling",
        ])
    );

    let on = &properties["on"];
    assert_eq!(on["type"], "object");
    assert_eq!(on["additionalProperties"], false);
    assert_eq!(on["required"], json!(["on"]));
    assert_eq!(on["properties"]["on"]["type"], "boolean");

    assert_dimming_schema(&properties["dimming"], "dimming");

    let delta = &properties["dimming_delta"];
    assert_eq!(delta["type"], "object");
    assert_eq!(delta["additionalProperties"], false);
    assert_eq!(delta["required"], json!(["action"]));
    assert_eq!(delta["properties"]["action"]["type"], "string");
    assert_eq!(delta["properties"]["action"]["enum"], json!(["up", "down", "stop"]));
    assert_eq!(delta["properties"]["brightness_delta"]["type"], "number");
    assert_eq!(delta["properties"]["brightness_delta"]["minimum"], json!(BRIGHTNESS_MIN));
    assert_eq!(delta["properties"]["brightness_delta"]["maximum"], json!(BRIGHTNESS_MAX));

    assert_color_schema(&properties["color"], "color");

    let color_temperature = &properties["color_temperature"];
    assert_eq!(color_temperature["type"], "object");
    assert_eq!(color_temperature["additionalProperties"], false);
    assert_eq!(color_temperature["required"], json!(["mirek"]));
    assert_eq!(color_temperature["properties"]["mirek"]["type"], "integer");
    assert_eq!(color_temperature["properties"]["mirek"]["minimum"], json!(MIREK_MIN));
    assert_eq!(color_temperature["properties"]["mirek"]["maximum"], json!(MIREK_MAX));

    let gradient = &properties["gradient"];
    assert_eq!(gradient["type"], "object");
    assert_eq!(gradient["additionalProperties"], false);
    assert_eq!(gradient["required"], json!(["points"]));
    let points = &gradient["properties"]["points"];
    assert_eq!(points["type"], "array");
    assert_eq!(points["minItems"], GRADIENT_POINTS_MIN);
    assert_eq!(points["maxItems"], GRADIENT_POINTS_MAX);
    assert_eq!(points["items"]["type"], "object");
    assert_eq!(points["items"]["additionalProperties"], false);
    assert_eq!(points["items"]["required"], json!(["color"]));
    assert_color_schema(&points["items"]["properties"]["color"], "gradient point color");
    assert_eq!(
        gradient["properties"]["mode"]["type"],
        "string"
    );
    assert_eq!(
        gradient["properties"]["mode"]["enum"],
        json!([
            "interpolated_palette",
            "interpolated_palette_mirrored",
            "random_pixelated",
            "segmented_palette",
        ])
    );

    let effects = &properties["effects"];
    assert_eq!(effects["type"], "object");
    assert_eq!(effects["additionalProperties"], false);
    assert_eq!(effects["required"], json!(["effect"]));
    assert_eq!(effects["properties"]["effect"]["type"], "string");
    assert_eq!(
        effects["properties"]["effect"]["enum"],
        json!([
            "prism",
            "opal",
            "glisten",
            "sparkle",
            "fire",
            "candle",
            "no_effect",
            "underwater",
            "cosmos",
            "sunbeam",
            "enchant",
        ])
    );

    let alert = &properties["alert"];
    assert_eq!(alert["type"], "object");
    assert_eq!(alert["additionalProperties"], false);
    assert_eq!(alert["required"], json!(["action"]));
    assert_eq!(alert["properties"]["action"]["enum"], json!(["breathe"]));

    let dynamics = &properties["dynamics"];
    assert_eq!(dynamics["type"], "object");
    assert_eq!(dynamics["additionalProperties"], false);
    assert_eq!(dynamics["minProperties"], 1);
    assert_eq!(dynamics["properties"]["duration"]["type"], "integer");
    assert_eq!(dynamics["properties"]["duration"]["minimum"], json!(0));
    assert_eq!(
        dynamics["properties"]["duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    assert_eq!(dynamics["properties"]["speed"]["type"], "number");
    assert_eq!(dynamics["properties"]["speed"]["minimum"], json!(SPEED_MIN));
    assert_eq!(dynamics["properties"]["speed"]["maximum"], json!(SPEED_MAX));

    let signaling = &properties["signaling"];
    assert_eq!(signaling["type"], "object");
    assert_eq!(signaling["additionalProperties"], false);
    assert_eq!(signaling["required"], json!(["signal"]));
    assert_eq!(signaling["properties"]["signal"]["type"], "string");
    assert_eq!(
        signaling["properties"]["signal"]["enum"],
        json!(["no_signal", "on_off", "on_off_color", "alternating"])
    );
    assert_eq!(signaling["properties"]["duration"]["type"], "integer");
    assert_eq!(signaling["properties"]["duration"]["minimum"], json!(0));
    assert_eq!(
        signaling["properties"]["duration"]["maximum"],
        json!(SIGNALING_DURATION_MAX_MS)
    );
    let signal_color = &signaling["properties"]["color"];
    assert_eq!(signal_color["type"], "array");
    assert_eq!(signal_color["minItems"], SIGNALING_COLORS_MIN);
    assert_eq!(signal_color["maxItems"], SIGNALING_COLORS_MAX);
    assert_color_schema(&signal_color["items"], "signaling color");
}

#[test]
fn set_group_schema_omits_light_only_fields_and_mirrors_bounds() {
    let parameters = definition(SET_GROUP_TOOL).parameters().clone();
    let state = &parameters["properties"]["state"];
    assert_eq!(state["type"], "object");
    assert_eq!(state["additionalProperties"], false);
    assert_eq!(state["minProperties"], 1);
    let properties = &state["properties"];
    assert_eq!(
        sorted_keys(properties),
        sorted(&[
            "on",
            "dimming",
            "dimming_delta",
            "color",
            "color_temperature",
            "alert",
            "dynamics",
            "signaling",
        ])
    );
    assert_dimming_schema(&properties["dimming"], "group dimming");
    assert_color_schema(&properties["color"], "group color");
    assert_eq!(
        properties["color_temperature"]["properties"]["mirek"]["minimum"],
        json!(MIREK_MIN)
    );
    assert_eq!(
        properties["color_temperature"]["properties"]["mirek"]["maximum"],
        json!(MIREK_MAX)
    );
    let dynamics = &properties["dynamics"];
    assert_eq!(dynamics["type"], "object");
    assert_eq!(dynamics["additionalProperties"], false);
    assert_eq!(dynamics["required"], json!(["duration"]));
    assert_eq!(sorted_keys(&dynamics["properties"]), vec!["duration".to_owned()]);
    assert_eq!(dynamics["properties"]["duration"]["type"], "integer");
    assert_eq!(dynamics["properties"]["duration"]["minimum"], json!(0));
    assert_eq!(
        dynamics["properties"]["duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    assert_eq!(
        properties["signaling"]["properties"]["signal"]["enum"],
        json!(["no_signal", "on_off", "on_off_color", "alternating"])
    );
    assert_eq!(
        properties["signaling"]["properties"]["duration"]["maximum"],
        json!(SIGNALING_DURATION_MAX_MS)
    );
}

#[test]
fn recall_scene_schema_mirrors_recall_surface() {
    let parameters = definition(RECALL_SCENE_TOOL).parameters().clone();
    let recall = &parameters["properties"]["recall"];
    assert_eq!(recall["type"], "object");
    assert_eq!(recall["additionalProperties"], false);
    assert_eq!(recall["required"], json!(["action"]));
    assert_eq!(
        sorted_keys(&recall["properties"]),
        sorted(&["action", "duration", "dimming"])
    );
    assert_eq!(recall["properties"]["action"]["type"], "string");
    assert_eq!(
        recall["properties"]["action"]["enum"],
        json!(["active", "dynamic_palette", "static"])
    );
    assert_eq!(recall["properties"]["duration"]["type"], "integer");
    assert_eq!(recall["properties"]["duration"]["minimum"], json!(0));
    assert_eq!(
        recall["properties"]["duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    assert_dimming_schema(&recall["properties"]["dimming"], "recall dimming");
}

#[test]
fn set_light_accepts_each_writable_field_and_serializes_only_requested_state() {
    let cases: Vec<(Value, Value)> = vec![
        (
            json!({"on": {"on": true}}),
            json!({"on": {"on": true}}),
        ),
        (
            json!({"dimming": {"brightness": 42.5}}),
            json!({"dimming": {"brightness": 42.5}}),
        ),
        (
            json!({"dimming_delta": {"action": "up", "brightness_delta": 10.0}}),
            json!({"dimming_delta": {"action": "up", "brightness_delta": 10.0}}),
        ),
        (
            json!({"color": {"xy": {"x": 0.3, "y": 0.4}}}),
            json!({"color": {"xy": {"x": 0.3, "y": 0.4}}}),
        ),
        (
            json!({"color_temperature": {"mirek": 300}}),
            json!({"color_temperature": {"mirek": 300}}),
        ),
        (
            json!({
                "gradient": {
                    "points": [
                        {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                        {"color": {"xy": {"x": 0.8, "y": 0.9}}},
                    ],
                    "mode": "segmented_palette",
                }
            }),
            json!({
                "gradient": {
                    "points": [
                        {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                        {"color": {"xy": {"x": 0.8, "y": 0.9}}},
                    ],
                    "mode": "segmented_palette",
                }
            }),
        ),
        (
            json!({"effects": {"effect": "prism"}}),
            json!({"effects": {"effect": "prism"}}),
        ),
        (
            json!({"alert": {"action": "breathe"}}),
            json!({"alert": {"action": "breathe"}}),
        ),
        (
            json!({"dynamics": {"duration": 1000, "speed": 0.5}}),
            json!({"dynamics": {"duration": 1000, "speed": 0.5}}),
        ),
        (
            json!({
                "signaling": {
                    "signal": "on_off",
                    "duration": 2000,
                    "color": [{"xy": {"x": 0.2, "y": 0.3}}],
                }
            }),
            json!({
                "signaling": {
                    "signal": "on_off",
                    "duration": 2000,
                    "color": [{"xy": {"x": 0.2, "y": 0.3}}],
                }
            }),
        ),
    ];
    for (state, expected) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-1", "state": state}),
        );
        assert_eq!(
            assert_success(&outcome),
            json!({
                "ok": true,
                "result": {
                    "resource_id": "light-1",
                    "resource_type": "light",
                    "state": expected,
                    "verified": true,
                    "verification_attempts": [],
                    "status": "applied_verified",
                    "reason": "confirmed",
                    "observed": expected,
                    "pre_state": null,
                    "expected": null,
                    "post_state": expected,
                    "changed_fields": [],
                    "affected_light_ids": [],
                    "skipped_light_ids": [],
                }
            })
        );
        assert_eq!(
            backend.calls(),
            vec![RecordedCall::SetLight {
                id: "light-1".to_owned(),
                state: expected,
            }]
        );
    }
}

#[test]
fn set_light_accepts_full_surface_across_valid_combinations() {
    let first_state = json!({
        "on": {"on": false},
        "dimming": {"brightness": 35.0},
        "color": {"xy": {"x": 0.2, "y": 0.3}},
        "gradient": {
            "points": [
                {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                {"color": {"xy": {"x": 0.8, "y": 0.9}}},
            ]
        },
        "effects": {"effect": "glisten"},
        "alert": {"action": "breathe"},
        "dynamics": {"duration": 400, "speed": 0.75},
        "signaling": {
            "signal": "on_off_color",
            "duration": 1000,
            "color": [{"xy": {"x": 0.4, "y": 0.5}}, {"xy": {"x": 0.6, "y": 0.7}}],
        },
    });
    let second_state = json!({
        "on": {"on": true},
        "dimming_delta": {"action": "down", "brightness_delta": 25.0},
        "color_temperature": {"mirek": 250},
    });
    for state in [first_state, second_state] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-2", "state": state}),
        );
        assert_success(&outcome);
        assert_eq!(
            backend.calls(),
            vec![RecordedCall::SetLight {
                id: "light-2".to_owned(),
                state: state.clone(),
            }]
        );
    }
}

#[test]
fn set_light_boundary_values_are_accepted() {
    let states = vec![
        json!({"dimming": {"brightness": 0.0}}),
        json!({"dimming": {"brightness": 100.0}}),
        json!({"dimming_delta": {"action": "stop"}}),
        json!({"dimming_delta": {"action": "up", "brightness_delta": 0.0}}),
        json!({"dimming_delta": {"action": "down", "brightness_delta": 100.0}}),
        json!({"color": {"xy": {"x": 0.0, "y": 0.0}}}),
        json!({"color": {"xy": {"x": 1.0, "y": 1.0}}}),
        json!({"color_temperature": {"mirek": 153}}),
        json!({"color_temperature": {"mirek": 500}}),
        json!({"gradient": {"points": gradient_points(2)}}),
        json!({"gradient": {"points": gradient_points(5)}}),
        json!({"effects": {"effect": "no_effect"}}),
        json!({"dynamics": {"duration": 0}}),
        json!({"dynamics": {"duration": MAX_TRANSITION_DURATION_MS}}),
        json!({"dynamics": {"speed": 0.0}}),
        json!({"dynamics": {"speed": 1.0}}),
        json!({"signaling": {"signal": "no_signal"}}),
        json!({"signaling": {"signal": "on_off_color", "duration": 65534000, "color": [{"xy": {"x": 0.0, "y": 0.0}}]}}),
        json!({"signaling": {"signal": "alternating", "color": [{"xy": {"x": 0.1, "y": 0.2}}, {"xy": {"x": 0.8, "y": 0.9}}]}}),
    ];
    for state in states {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-1", "state": state}),
        );
        assert!(
            !outcome.is_error(),
            "unexpected rejection for {state}: {}",
            outcome.content()
        );
        assert_eq!(backend.calls().len(), 1);
    }
}

#[test]
fn set_light_rejects_invalid_state_without_calling_backend() {
    let cases: Vec<(Value, &str)> = vec![
        (json!({}), "light state must set at least one field"),
        (json!(null), "argument state must be a JSON object"),
        (json!("on"), "argument state must be a JSON object"),
        (json!([]), "argument state must be a JSON object"),
        (
            json!({"feedback": {"status": "working"}}),
            "unknown argument: state.feedback",
        ),
        (
            json!({"on": {}}),
            "missing required argument: state.on.on",
        ),
        (
            json!({"on": {"on": "yes"}}),
            "argument state.on.on must be a boolean",
        ),
        (
            json!({"on": true}),
            "argument state.on must be a JSON object",
        ),
        (
            json!({"dimming": {}}),
            "missing required argument: state.dimming.brightness",
        ),
        (
            json!({"dimming": {"brightness": -0.5}}),
            "dimming brightness must be within 0 and 100",
        ),
        (
            json!({"dimming": {"brightness": 100.5}}),
            "dimming brightness must be within 0 and 100",
        ),
        (
            json!({"dimming": {"brightness": "50"}}),
            "argument state.dimming.brightness must be a number",
        ),
        (
            json!({"dimming": {"brightness": 50.0, "min_dim_level": 1.0}}),
            "unknown argument: state.dimming.min_dim_level",
        ),
        (
            json!({"dimming_delta": {"action": "sideways"}}),
            "argument state.dimming_delta.action must be one of: up, down, stop",
        ),
        (
            json!({"dimming_delta": {"brightness_delta": 5.0}}),
            "missing required argument: state.dimming_delta.action",
        ),
        (
            json!({"dimming_delta": {"action": "up", "brightness_delta": 100.5}}),
            "dimming_delta brightness_delta must be within 0 and 100",
        ),
        (
            json!({"color": {"xy": {"x": 1.5, "y": 0.2}}}),
            "color xy.x must be within 0 and 1",
        ),
        (
            json!({"color": {"xy": {"x": 0.2}}}),
            "missing required argument: state.color.xy.y",
        ),
        (
            json!({"color": {"xy": {"x": 0.2, "y": -0.1}}}),
            "color xy.y must be within 0 and 1",
        ),
        (
            json!({"color": {"xy": {"x": 0.2, "y": 0.3}, "gamut_type": "C"}}),
            "unknown argument: state.color.gamut_type",
        ),
        (
            json!({"color_temperature": {"mirek": 152}}),
            "color_temperature mirek must be within 153 and 500",
        ),
        (
            json!({"color_temperature": {"mirek": 501}}),
            "color_temperature mirek must be within 153 and 500",
        ),
        (
            json!({"color_temperature": {"mirek": 300.5}}),
            "argument state.color_temperature.mirek must be a non-negative integer",
        ),
        (
            json!({"color_temperature": {"mirek": 70000}}),
            "argument state.color_temperature.mirek is out of range",
        ),
        (
            json!({"gradient": {"points": gradient_points(1)}}),
            "gradient points must contain between 2 and 5 points",
        ),
        (
            json!({"gradient": {"points": gradient_points(6)}}),
            "gradient points must contain between 2 and 5 points",
        ),
        (
            json!({"gradient": {"points": [
                {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                {},
            ]}}),
            "missing required argument: state.gradient.points.1.color",
        ),
        (
            json!({"gradient": {"points": gradient_points(2), "mode": "rainbow"}}),
            "argument state.gradient.mode must be one of: interpolated_palette, interpolated_palette_mirrored, random_pixelated, segmented_palette",
        ),
        (
            json!({"effects": {"effect": "disco"}}),
            "argument state.effects.effect must be one of: prism, opal, glisten, sparkle, fire, candle, no_effect, underwater, cosmos, sunbeam, enchant",
        ),
        (
            json!({"effects": {}}),
            "missing required argument: state.effects.effect",
        ),
        (
            json!({"alert": {"action": "blink"}}),
            "argument state.alert.action must be one of: breathe",
        ),
        (json!({"dynamics": {}}), "dynamics must set duration or speed"),
        (
            json!({"dynamics": {"speed": 1.5}}),
            "dynamics speed must be within 0 and 1",
        ),
        (
            json!({"dynamics": {"duration": -1}}),
            "argument state.dynamics.duration must be a non-negative integer",
        ),
        (
            json!({"dynamics": {"duration": 4294967296u64}}),
            "argument state.dynamics.duration is out of range",
        ),
        (
            json!({"dynamics": {"duration": MAX_TRANSITION_DURATION_MS + 1}}),
            "dynamics duration must be at most 6000000 ms",
        ),
        (
            json!({"signaling": {"signal": "morris"}}),
            "argument state.signaling.signal must be one of: no_signal, on_off, on_off_color, alternating",
        ),
        (
            json!({"signaling": {}}),
            "missing required argument: state.signaling.signal",
        ),
        (
            json!({"signaling": {"signal": "on_off", "duration": 65534001}}),
            "signaling duration must be at most 65534000 ms",
        ),
        (
            json!({"signaling": {"signal": "on_off_color", "color": []}}),
            "signaling color must contain between 1 and 2 colors",
        ),
        (
            json!({"signaling": {"signal": "on_off_color", "color": [
                {"xy": {"x": 0.1, "y": 0.2}},
                {"xy": {"x": 0.3, "y": 0.4}},
                {"xy": {"x": 0.5, "y": 0.6}},
            ]}}),
            "signaling color must contain between 1 and 2 colors",
        ),
        (
            json!({"signaling": {"signal": "on_off_color", "color": [{"xy": {"x": 2.0, "y": 0.5}}]}}),
            "color xy.x must be within 0 and 1",
        ),
        (
            json!({"signaling": {"signal": "on_off", "colors": []}}),
            "unknown argument: state.signaling.colors",
        ),
        (
            json!({"dimming": {"brightness": 50.0}, "dimming_delta": {"action": "up"}}),
            "dimming and dimming_delta are mutually exclusive",
        ),
        (
            json!({"color": {"xy": {"x": 0.1, "y": 0.2}}, "color_temperature": {"mirek": 300}}),
            "color and color_temperature are mutually exclusive",
        ),
    ];
    for (state, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-1", "state": state}),
        );
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn set_group_accepts_grouped_light_state_and_serializes_requested_fields() {
    let cases: Vec<(Value, Value)> = vec![
        (json!({"on": {"on": true}}), json!({"on": {"on": true}})),
        (
            json!({"dimming": {"brightness": 60.0}}),
            json!({"dimming": {"brightness": 60.0}}),
        ),
        (
            json!({"dimming_delta": {"action": "down", "brightness_delta": 15.0}}),
            json!({"dimming_delta": {"action": "down", "brightness_delta": 15.0}}),
        ),
        (
            json!({"color": {"xy": {"x": 0.4, "y": 0.5}}}),
            json!({"color": {"xy": {"x": 0.4, "y": 0.5}}}),
        ),
        (
            json!({"color_temperature": {"mirek": 400}}),
            json!({"color_temperature": {"mirek": 400}}),
        ),
        (
            json!({"alert": {"action": "breathe"}}),
            json!({"alert": {"action": "breathe"}}),
        ),
        (
            json!({"dynamics": {"duration": 2500}}),
            json!({"dynamics": {"duration": 2500}}),
        ),
        (
            json!({"signaling": {"signal": "on_off", "duration": 500}}),
            json!({"signaling": {"signal": "on_off", "duration": 500}}),
        ),
        (
            json!({
                "on": {"on": false},
                "dimming": {"brightness": 10.0},
                "color": {"xy": {"x": 0.1, "y": 0.9}},
                "alert": {"action": "breathe"},
                "dynamics": {"duration": 0},
                "signaling": {"signal": "alternating", "color": [{"xy": {"x": 0.2, "y": 0.3}}]},
            }),
            json!({
                "on": {"on": false},
                "dimming": {"brightness": 10.0},
                "color": {"xy": {"x": 0.1, "y": 0.9}},
                "alert": {"action": "breathe"},
                "dynamics": {"duration": 0},
                "signaling": {"signal": "alternating", "color": [{"xy": {"x": 0.2, "y": 0.3}}]},
            }),
        ),
    ];
    for (state, expected) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_GROUP_TOOL,
            &json!({"id": "grouped-1", "state": state}),
        );
        assert_eq!(
            assert_success(&outcome),
            json!({
                "ok": true,
                "result": {
                    "resource_id": "grouped-1",
                    "resource_type": "grouped_light",
                    "state": expected,
                    "verified": true,
                    "verification_attempts": [],
                    "status": "applied_verified",
                    "reason": "confirmed",
                    "observed": expected,
                    "pre_state": null,
                    "expected": null,
                    "post_state": expected,
                    "changed_fields": [],
                    "affected_light_ids": [],
                    "skipped_light_ids": [],
                }
            })
        );
        assert_eq!(
            backend.calls(),
            vec![RecordedCall::SetGroup {
                id: "grouped-1".to_owned(),
                state: expected,
            }]
        );
    }
}

#[test]
fn set_group_rejects_light_only_fields_and_invalid_state_without_calling_backend() {
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({}),
            "grouped light state must set at least one field",
        ),
        (json!(null), "argument state must be a JSON object"),
        (
            json!({"gradient": {"points": gradient_points(2)}}),
            "unknown argument: state.gradient",
        ),
        (
            json!({"effects": {"effect": "prism"}}),
            "unknown argument: state.effects",
        ),
        (
            json!({"dynamics": {"speed": 0.5}}),
            "grouped light dynamics supports duration only",
        ),
        (
            json!({"dynamics": {"duration": 500, "speed": 0.5}}),
            "grouped light dynamics supports duration only",
        ),
        (json!({"dynamics": {}}), "dynamics must set duration or speed"),
        (
            json!({"color_temperature": {"mirek": 100}}),
            "color_temperature mirek must be within 153 and 500",
        ),
        (
            json!({"dynamics": {"duration": MAX_TRANSITION_DURATION_MS + 1}}),
            "dynamics duration must be at most 6000000 ms",
        ),
        (
            json!({"signaling": {"signal": "on_off", "duration": 65534001}}),
            "signaling duration must be at most 65534000 ms",
        ),
        (
            json!({"on": {"on": true}, "dimming": {"brightness": 40.0}, "dimming_delta": {"action": "down"}}),
            "dimming and dimming_delta are mutually exclusive",
        ),
    ];
    for (state, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_GROUP_TOOL,
            &json!({"id": "grouped-1", "state": state}),
        );
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn recall_scene_accepts_action_duration_and_dimming() {
    let cases: Vec<(Value, Value)> = vec![
        (json!({"action": "active"}), json!({"action": "active"})),
        (
            json!({"action": "dynamic_palette", "duration": 5000, "dimming": {"brightness": 25.5}}),
            json!({"action": "dynamic_palette", "duration": 5000, "dimming": {"brightness": 25.5}}),
        ),
        (
            json!({"action": "static", "duration": 0}),
            json!({"action": "static", "duration": 0}),
        ),
    ];
    for (recall, expected) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            RECALL_SCENE_TOOL,
            &json!({"id": "scene-1", "recall": recall}),
        );
        assert_eq!(
            assert_success(&outcome),
            json!({
                "ok": true,
                "result": {
                    "resource_id": "scene-1",
                    "resource_type": "scene",
                    "recall": expected,
                    "verified": true,
                    "status": "applied_verified",
                    "results": [],
                }
            })
        );
        assert_eq!(
            backend.calls(),
            vec![RecordedCall::RecallScene {
                id: "scene-1".to_owned(),
                recall: expected,
            }]
        );
    }
}

fn scene_light_result(id: &str, verified: bool, observed: Value) -> SceneLightResult {
    SceneLightResult::new(
        ResourceId::parse(id).expect("resource id"),
        verified,
        observed,
        None,
    )
}

#[test]
fn recall_scene_returns_verified_per_light_observations() {
    let mut backend = FakeBackend::new();
    backend.recall_scene_lights = vec![
        scene_light_result(
            "light-1",
            true,
            json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
        ),
        scene_light_result(
            "light-2",
            true,
            json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
        ),
    ];
    let outcome = execute_tool(
        &backend,
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert_eq!(
        assert_success(&outcome),
        json!({
            "ok": true,
            "result": {
                "resource_id": "scene-1",
                "resource_type": "scene",
                "recall": {"action": "active"},
                "verified": true,
                "status": "applied_verified",
                "results": [
                    {
                        "resource_id": "light-1",
                        "verified": true,
                        "status": "applied_verified",
                        "reason": "confirmed",
                        "observed": {"on": {"on": true}, "dimming": {"brightness": 42.0}},
                    },
                    {
                        "resource_id": "light-2",
                        "verified": true,
                        "status": "applied_verified",
                        "reason": "confirmed",
                        "observed": {"on": {"on": true}, "dimming": {"brightness": 42.0}},
                    },
                ],
            }
        })
    );
}

#[test]
fn recall_scene_unconfirmed_returns_accepted_partial_light_results_and_diagnostics() {
    let mut backend = FakeBackend::new();
    backend.recall_scene_verified = false;
    backend.recall_scene_lights = vec![
        scene_light_result("light-1", true, json!({"on": {"on": true}})),
        scene_light_result(
            "light-2",
            false,
            json!({"on": {"on": false}, "dimming": {"brightness": 20.0}}),
        ),
    ];
    backend.recall_scene_diagnostics = vec!["bridge reported communication issues".to_owned()];
    let outcome = execute_tool(
        &backend,
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert_eq!(
        assert_success(&outcome),
        json!({
            "ok": true,
            "result": {
                "resource_id": "scene-1",
                "resource_type": "scene",
                "recall": {"action": "active"},
                "verified": false,
                "status": "partial",
                "results": [
                    {
                        "resource_id": "light-1",
                        "verified": true,
                        "status": "applied_verified",
                        "reason": "confirmed",
                        "observed": {"on": {"on": true}},
                    },
                    {
                        "resource_id": "light-2",
                        "verified": false,
                        "status": "applied_unverified",
                        "reason": "no_state_echo",
                        "observed": {"on": {"on": false}, "dimming": {"brightness": 20.0}},
                    },
                ],
                "diagnostics": ["bridge reported communication issues"],
            }
        })
    );
}

#[test]
fn recall_scene_live_confirmation_error_reports_per_light_error_category() {
    let mut backend = FakeBackend::new();
    backend.recall_scene_verified = false;
    backend.recall_scene_lights = vec![SceneLightResult::new(
        ResourceId::parse("light-1").expect("resource id"),
        false,
        json!({"on": {"on": false}}),
        Some(HueError::http_status(503, "bridge unavailable")),
    )];
    let outcome = execute_tool(
        &backend,
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert!(outcome.is_error());
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "http",
                "message": "scene scene-1 recall failed for 1 of 1 lights: bridge unavailable",
                "results": [{
                    "resource_id": "light-1",
                    "verified": false,
                    "status": "rejected",
                    "reason": "http_error",
                    "observed": {"on": {"on": false}},
                    "error": {
                        "category": "http",
                        "message": "bridge unavailable",
                    },
                }],
                "diagnostics": [],
            }
        })
    );
}

#[test]
fn recall_scene_rejects_invalid_recall_without_calling_backend() {
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({}),
            "missing required argument: recall.action",
        ),
        (json!([]), "argument recall must be a JSON object"),
        (
            json!({"action": "brisk"}),
            "argument recall.action must be one of: active, dynamic_palette, static",
        ),
        (
            json!({"action": "active", "duration": -5}),
            "argument recall.duration must be a non-negative integer",
        ),
        (
            json!({"action": "active", "duration": 4294967296u64}),
            "argument recall.duration is out of range",
        ),
        (
            json!({"action": "active", "duration": MAX_TRANSITION_DURATION_MS + 1}),
            "scene recall duration must be at most 6000000 ms",
        ),
        (
            json!({"action": "active", "duration": "fast"}),
            "argument recall.duration must be a non-negative integer",
        ),
        (
            json!({"action": "active", "dimming": {"brightness": 150.0}}),
            "dimming brightness must be within 0 and 100",
        ),
        (
            json!({"action": "active", "dimming": {}}),
            "missing required argument: recall.dimming.brightness",
        ),
        (
            json!({"action": "active", "speed": 0.5}),
            "unknown argument: recall.speed",
        ),
        (
            json!({"action": "active", "dimming": {"brightness": 50.0, "min_dim_level": 1.0}}),
            "unknown argument: recall.dimming.min_dim_level",
        ),
    ];
    for (recall, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            RECALL_SCENE_TOOL,
            &json!({"id": "scene-1", "recall": recall}),
        );
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn mutation_tools_require_valid_id_and_object_arguments() {
    for tool in [SET_LIGHT_TOOL, SET_GROUP_TOOL, RECALL_SCENE_TOOL] {
        let (field, payload) = valid_payload(tool);
        for arguments in [
            Value::Null,
            json!(true),
            json!(1),
            json!("id"),
            json!(["id"]),
        ] {
            let backend = FakeBackend::new();
            let outcome = execute_tool(&backend, tool, &arguments);
            assert_error(&outcome, "validation", "arguments must be a JSON object");
            assert!(backend.calls().is_empty());
        }
        let backend = FakeBackend::new();
        let mut missing_map = Map::new();
        missing_map.insert(field.to_owned(), payload.clone());
        let missing = execute_tool(&backend, tool, &Value::Object(missing_map));
        assert_error(&missing, "validation", "missing required argument: id");
        let wrong_type = execute_tool(&backend, tool, &request(json!(7), field, payload.clone()));
        assert_error(&wrong_type, "validation", "argument id must be a string");
        let empty = execute_tool(&backend, tool, &request(json!(""), field, payload.clone()));
        assert_error(
            &empty,
            "validation",
            "invalid argument id: resource ID must not be empty",
        );
        let invalid = execute_tool(
            &backend,
            tool,
            &request(json!("bad id!"), field, payload.clone()),
        );
        assert_error(
            &invalid,
            "validation",
            "invalid argument id: resource ID contains invalid characters",
        );
        let too_long = execute_tool(
            &backend,
            tool,
            &request(json!("a".repeat(MAX_RESOURCE_ID_LEN + 1)), field, payload.clone()),
        );
        assert_error(
            &too_long,
            "validation",
            &format!(
                "invalid argument id: resource ID must be at most {MAX_RESOURCE_ID_LEN} characters"
            ),
        );
        let mut extra = Map::new();
        extra.insert("id".to_owned(), json!("light-1"));
        extra.insert(field.to_owned(), payload.clone());
        extra.insert("mode".to_owned(), json!("fast"));
        let unknown = execute_tool(&backend, tool, &Value::Object(extra));
        assert_error(&unknown, "validation", "unknown argument: mode");
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn mutation_tools_reject_missing_payload_object() {
    for (tool, message) in [
        (SET_LIGHT_TOOL, "missing required argument: state"),
        (SET_GROUP_TOOL, "missing required argument: state"),
        (RECALL_SCENE_TOOL, "missing required argument: recall"),
    ] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, tool, &json!({"id": "resource-1"}));
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn set_light_maps_every_bridge_error_category_to_stable_envelopes() {
    let errors = vec![
        HueError::config("bridge configuration is invalid"),
        HueError::tls("certificate fingerprint mismatch"),
        HueError::timeout("bridge request timed out"),
        HueError::http("bridge rejected the request"),
        HueError::http_status(503, "bridge unavailable"),
        HueError::discovery("bridge discovery failed"),
        HueError::protocol("unexpected response"),
        HueError::not_found("light was not found"),
        HueError::validation("light state must set at least one field"),
        HueError::unconfirmed("light write was unconfirmed"),
    ];
    for error in errors {
        let mut backend = FakeBackend::new();
        let category = error.category().as_str();
        let message = error.context().to_owned();
        backend.set_light_error = Some(error);
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-1", "state": {"on": {"on": true}}}),
        );
        assert_error(&outcome, category, &message);
        assert_eq!(
            backend.calls(),
            vec![RecordedCall::SetLight {
                id: "light-1".to_owned(),
                state: json!({"on": {"on": true}}),
            }]
        );
    }
}

#[test]
fn set_group_and_recall_scene_map_backend_errors_to_stable_envelopes() {
    let mut backend = FakeBackend::new();
    backend.set_group_error = Some(HueError::http_status(503, "bridge unavailable"));
    let grouped = execute_tool(
        &backend,
        SET_GROUP_TOOL,
        &json!({"id": "grouped-1", "state": {"on": {"on": true}}}),
    );
    assert_error(&grouped, "http", "bridge unavailable");
    backend.recall_scene_error = Some(HueError::not_found("scene was not found"));
    let scene = execute_tool(
        &backend,
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert_error(&scene, "not_found", "scene was not found");
    assert_eq!(
        backend.calls(),
        vec![
            RecordedCall::SetGroup {
                id: "grouped-1".to_owned(),
                state: json!({"on": {"on": true}}),
            },
            RecordedCall::RecallScene {
                id: "scene-1".to_owned(),
                recall: json!({"action": "active"}),
            },
        ]
    );
}

#[test]
fn execute_tool_json_parses_mutation_arguments_and_rejects_malformed_json() {
    let backend = FakeBackend::new();
    let outcome = execute_tool_json(
        &backend,
        SET_LIGHT_TOOL,
        r#"{"id":"light-1","state":{"dimming":{"brightness":12.5}}}"#,
    );
    assert_eq!(
        assert_success(&outcome),
        json!({
            "ok": true,
            "result": {
                "resource_id": "light-1",
                "resource_type": "light",
                "state": {"dimming": {"brightness": 12.5}},
                "verified": true,
                "verification_attempts": [],
                "status": "applied_verified",
                "reason": "confirmed",
                "observed": {"dimming": {"brightness": 12.5}},
                "pre_state": null,
                "expected": null,
                "post_state": {"dimming": {"brightness": 12.5}},
                "changed_fields": [],
                "affected_light_ids": [],
                "skipped_light_ids": [],
            }
        })
    );
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::SetLight {
            id: "light-1".to_owned(),
            state: json!({"dimming": {"brightness": 12.5}}),
        }]
    );
    for text in ["{not json", "{\"id\":", "[", "{\"id\":1e9999}"] {
        let backend = FakeBackend::new();
        assert_error(
            &execute_tool_json(&backend, SET_LIGHT_TOOL, text),
            "validation",
            "arguments must be valid JSON",
        );
        assert!(backend.calls().is_empty());
    }
    for text in ["[]", "null", "42", "true"] {
        let backend = FakeBackend::new();
        assert_error(
            &execute_tool_json(&backend, SET_LIGHT_TOOL, text),
            "validation",
            "arguments must be a JSON object",
        );
        assert!(backend.calls().is_empty());
    }
    let backend = FakeBackend::new();
    assert_error(
        &execute_tool_json(&backend, RECALL_SCENE_TOOL, ""),
        "validation",
        "missing required argument: id",
    );
    assert!(backend.calls().is_empty());
}

#[test]
fn mutation_tools_do_not_echo_rejected_values() {
    for (tool, field, payload, message) in [
        (
            SET_LIGHT_TOOL,
            "state",
            json!({"on": {"on": true}}),
            "invalid argument id: resource ID contains invalid characters",
        ),
        (
            SET_GROUP_TOOL,
            "state",
            json!({"on": {"on": true}}),
            "invalid argument id: resource ID contains invalid characters",
        ),
        (
            RECALL_SCENE_TOOL,
            "recall",
            json!({"action": "active"}),
            "invalid argument id: resource ID contains invalid characters",
        ),
    ] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            tool,
            &request(json!("SECRET-VALUE!"), field, payload),
        );
        assert_error(&outcome, "validation", message);
        assert!(!outcome.content().contains("SECRET"));
        assert!(backend.calls().is_empty());
    }
    let rejections = [
        (
            SET_LIGHT_TOOL,
            json!({"effects": {"effect": "SECRET-EFFECT"}}),
            "argument state.effects.effect must be one of: prism, opal, glisten, sparkle, fire, candle, no_effect, underwater, cosmos, sunbeam, enchant",
        ),
        (
            SET_LIGHT_TOOL,
            json!({"dimming": {"brightness": "SECRET-BRIGHTNESS"}}),
            "argument state.dimming.brightness must be a number",
        ),
        (
            SET_LIGHT_TOOL,
            json!({"color_temperature": {"mirek": "SECRET-MIREK"}}),
            "argument state.color_temperature.mirek must be a non-negative integer",
        ),
        (
            SET_GROUP_TOOL,
            json!({"signaling": {"signal": "SECRET-SIGNAL"}}),
            "argument state.signaling.signal must be one of: no_signal, on_off, on_off_color, alternating",
        ),
        (
            RECALL_SCENE_TOOL,
            json!({"action": "SECRET-ACTION"}),
            "argument recall.action must be one of: active, dynamic_palette, static",
        ),
    ];
    for (tool, payload, message) in rejections {
        let backend = FakeBackend::new();
        let field = if tool == RECALL_SCENE_TOOL {
            "recall"
        } else {
            "state"
        };
        let outcome = execute_tool(
            &backend,
            tool,
            &request(json!("resource-1"), field, payload),
        );
        assert_error(&outcome, "validation", message);
        assert!(!outcome.content().contains("SECRET"));
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn malformed_mutation_values_produce_error_envelopes_without_panicking() {
    let states = vec![
        json!(null),
        json!(true),
        json!(1),
        json!("state"),
        json!([1, 2, 3]),
        json!({"on": []}),
        json!({"on": null}),
        json!({"dimming": {"brightness": "x"}}),
        json!({"dimming": {"brightness": {"nested": 1}}}),
        json!({"color": {"xy": {"x": [1], "y": {}}}}),
        json!({"color": {"xy": null}}),
        json!({"gradient": {"points": [null, {"color": null}]}}),
        json!({"gradient": {"points": {"length": 2}}}),
        json!({"signaling": {"signal": "on_off", "color": [null]}}),
        json!({"signaling": {"signal": "on_off", "color": {"xy": {}}}}),
        json!({"dynamics": {"duration": {"nested": true}}}),
        json!({"dynamics": {"speed": [1.5]}}),
        json!({"alert": {"action": 5}}),
        json!({"effects": {"effect": ["prism"]}}),
        json!({"color_temperature": {"mirek": {"value": 300}}}),
    ];
    for state in states {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({"id": "light-1", "state": state}),
        );
        assert!(outcome.is_error());
        assert!(outcome_json(&outcome).is_object());
        assert!(backend.calls().is_empty());
    }
    let recalls = vec![
        json!(null),
        json!(true),
        json!([]),
        json!({"action": ["active"]}),
        json!({"action": "active", "dimming": {"brightness": null}}),
        json!({"action": "active", "dimming": "bright"}),
        json!({"action": "active", "duration": "fast"}),
        json!({"action": "active", "duration": {"ms": 1}}),
        json!({"action": "active", "wrapped": {"recall": {}}}),
    ];
    for recall in recalls {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            RECALL_SCENE_TOOL,
            &json!({"id": "scene-1", "recall": recall}),
        );
        assert!(outcome.is_error());
        assert!(outcome_json(&outcome).is_object());
        assert!(backend.calls().is_empty());
    }
    for arguments in [
        json!({"id": {"nested": true}, "state": {"on": {"on": true}}}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "extra": null}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "on": {"on": false}}),
    ] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, SET_LIGHT_TOOL, &arguments);
        assert!(outcome.is_error());
        assert!(outcome_json(&outcome).is_object());
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn accepted_unverified_writes_return_ok_with_status_reason_and_diagnostics() {
    let mut backend = FakeBackend::new();
    backend.set_light_verified = false;
    backend.set_light_observed = Some(json!({"on": {"on": false}}));
    backend.set_light_diagnostics = vec!["bridge reported communication issues".to_owned()];
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 55.0}}
        }),
    );
    assert_eq!(
        assert_success(&outcome),
        json!({
            "ok": true,
            "result": {
                "resource_id": "light-1",
                "resource_type": "light",
                "state": {"on": {"on": true}, "dimming": {"brightness": 55.0}},
                "verified": false,
                "verification_attempts": [],
                "status": "applied_unverified",
                "reason": "no_state_echo",
                "observed": {"on": {"on": false}},
                "pre_state": null,
                "expected": null,
                "post_state": {"on": {"on": false}},
                "changed_fields": [],
                "affected_light_ids": [],
                "skipped_light_ids": [],
                "diagnostics": ["bridge reported communication issues"],
            }
        })
    );

    let mut backend = FakeBackend::new();
    backend.set_group_verified = false;
    backend.set_group_observed = Some(json!({"on": {"on": false}}));
    let outcome = execute_tool(
        &backend,
        SET_GROUP_TOOL,
        &json!({
            "id": "grouped-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 70.0}}
        }),
    );
    assert_eq!(
        assert_success(&outcome),
        json!({
            "ok": true,
            "result": {
                "resource_id": "grouped-1",
                "resource_type": "grouped_light",
                "state": {"on": {"on": true}, "dimming": {"brightness": 70.0}},
                "verified": false,
                "verification_attempts": [],
                "status": "applied_unverified",
                "reason": "no_state_echo",
                "observed": {"on": {"on": false}},
                "pre_state": null,
                "expected": null,
                "post_state": {"on": {"on": false}},
                "changed_fields": [],
                "affected_light_ids": [],
                "skipped_light_ids": [],
            }
        })
    );
}

#[test]
fn verify_argument_parses_defaults_disable_and_custom_poll_window() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({"id": "light-1", "state": {"on": {"on": true}}}),
    );
    assert_success(&outcome);
    let default = backend.last_verification.lock().expect("verification lock").expect("set");
    assert!(default.is_enabled());
    assert_eq!(default.poll_ms(), 500);
    assert_eq!(default.max_ms(5000), 5000);

    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": false}),
    );
    assert_success(&outcome);
    let disabled = backend.last_verification.lock().expect("verification lock").expect("set");
    assert!(!disabled.is_enabled());

    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "verify": {"poll_ms": 100, "max_ms": 2500}
        }),
    );
    assert_success(&outcome);
    let custom = backend.last_verification.lock().expect("verification lock").expect("set");
    assert!(custom.is_enabled());
    assert_eq!(custom.poll_ms(), 100);
    assert_eq!(custom.max_ms(5000), 2500);

    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dynamics": {"duration": 2000}}
        }),
    );
    assert_success(&outcome);
    let flat = backend.last_verification.lock().expect("verification lock").expect("set");
    assert_eq!(flat.max_ms(5000), 5000);
    assert_eq!(flat.max_ms(1000), 1000);

    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dynamics": {"duration": MAX_TRANSITION_DURATION_MS}}
        }),
    );
    assert_success(&outcome);
    let long = backend.last_verification.lock().expect("verification lock").expect("set");
    assert_eq!(long.max_ms(5000), 5000);
    assert_eq!(long.max_ms(1000), 1000);

    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "verify": {"max_ms": 3600000}
        }),
    );
    assert_success(&outcome);
    let explicit_long = backend.last_verification.lock().expect("verification lock").expect("set");
    assert_eq!(explicit_long.max_ms(5000), 3600000);
    assert_eq!(explicit_long.max_ms(86_400_000), 3600000);

    let outcome = execute_tool(
        &backend,
        SET_GROUP_TOOL,
        &json!({"id": "grouped-1", "state": {"on": {"on": true}}, "verify": false}),
    );
    assert_success(&outcome);
    assert!(!backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());

    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [{
                "target": {"id": "light-1"},
                "state": {"on": {"on": true}, "dynamics": {"duration": 1500}}
            }],
            "verify": {"poll_ms": 25}
        }),
    );
    assert_success(&outcome);
    let set_targets_verify = backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set");
    assert_eq!(set_targets_verify.poll_ms(), 25);
    assert_eq!(set_targets_verify.max_ms(5000), 5000);
    assert_eq!(set_targets_verify.max_ms(0), 0);

    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({
            "targets": [{"id": "light-1"}],
            "brightness_delta": 5,
            "duration": 2000,
            "verify": {"max_ms": 100}
        }),
    );
    assert_success(&outcome);
    let adjust_verify = backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set");
    assert_eq!(adjust_verify.max_ms(5000), 100);

    for bad in [
        json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": 5}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": {"poll_ms": 0}}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": {"poll_ms": 60001}}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": {"max_ms": 86400001}}),
        json!({"id": "light-1", "state": {"on": {"on": true}}, "verify": {"unknown": 1}}),
    ] {
        let outcome = execute_tool(&backend, SET_LIGHT_TOOL, &bad);
        assert_eq!(outcome.error_category(), Some("validation"));
    }
}

#[test]
fn write_payload_includes_verification_attempts_and_confirmed_at() {
    let mut backend = FakeBackend::new();
    backend.set_light_attempts = vec![
        VerificationAttempt::new(0, json!({"on": {"on": false}})),
        VerificationAttempt::new(20, json!({"on": {"on": true}})),
    ];
    backend.set_light_confirmed_at = Some("2020-01-01T12:34:56.789Z".to_owned());
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "verify": {"poll_ms": 10}
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(
        value["result"]["verification_attempts"],
        json!([
            {"at_ms": 0, "observed": {"on": {"on": false}}},
            {"at_ms": 20, "observed": {"on": {"on": true}}}
        ])
    );
    assert_eq!(
        value["result"]["confirmed_at"],
        json!("2020-01-01T12:34:56.789Z")
    );
}

#[test]
fn write_tools_echo_valid_request_id_and_reject_invalid_ids_without_echo() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "request_id": "req_42-ok"
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(value["result"]["request_id"], json!("req_42-ok"));
    assert_eq!(value["result"]["status"], json!("applied_verified"));
    assert_eq!(value["result"]["reason"], json!("confirmed"));

    for bad in ["", "has space", "SECRET!"] {
        let outcome = execute_tool(
            &backend,
            SET_LIGHT_TOOL,
            &json!({
                "id": "light-1",
                "state": {"on": {"on": true}},
                "request_id": bad
            }),
        );
        assert_error(
            &outcome,
            "validation",
            "argument request_id must be 1 to 128 characters of letters, digits, underscore, or hyphen",
        );
        if !bad.is_empty() {
            assert!(!outcome.content().contains(bad));
        }
    }
}

#[test]
fn confirmed_writes_do_not_expose_advisory_diagnostics_in_success_result() {
    let mut backend = FakeBackend::new();
    backend.set_light_diagnostics = vec!["bridge reported communication issues".to_owned()];
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({"id": "light-1", "state": {"on": {"on": true}}}),
    );
    let value = assert_success(&outcome);
    assert_eq!(value["result"]["verified"], true);
    assert_eq!(value["result"]["observed"], json!({"on": {"on": true}}));
    assert!(value["result"].get("diagnostics").is_none());
}

fn light_write_result(id: &str, state: LightState) -> TargetWriteResult {
    let observed = serde_json::to_value(&state).expect("state json");
    TargetWriteResult::new(
        ResourceId::parse(id).expect("resource id"),
        ResourceType::Light,
        WritePath::Lights,
        TargetState::Light(state),
        true,
        observed,
        None,
        Vec::new(),
    )
}

#[test]
fn hue_set_schema_defines_targets_selector_duration_and_state() {
    let parameters = definition(HUE_SET_TOOL).parameters().clone();
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(parameters["required"], json!(["targets"]));
    assert_eq!(
        sorted_keys(&parameters["properties"]),
        sorted(&["targets", "duration", "request_id", "verify"])
    );
    let duration = &parameters["properties"]["duration"];
    assert_eq!(duration["type"], "integer");
    assert_eq!(duration["minimum"], json!(0));
    assert_eq!(duration["maximum"], json!(MAX_TRANSITION_DURATION_MS));
    let targets = &parameters["properties"]["targets"];
    assert_eq!(targets["type"], "array");
    assert_eq!(targets["minItems"], json!(1));
    assert_eq!(targets["maxItems"], json!(MAX_SET_TARGETS));
    let item = &targets["items"];
    assert_eq!(item["type"], "object");
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["target", "state"]));
    assert_eq!(sorted_keys(&item["properties"]), sorted(&["target", "state"]));
    let selector = &item["properties"]["target"];
    assert_eq!(selector["type"], "object");
    assert_eq!(selector["additionalProperties"], false);
    assert_eq!(
        sorted_keys(&selector["properties"]),
        sorted(&["id", "name", "kind"])
    );
    assert_eq!(selector["properties"]["id"]["pattern"], "^[A-Za-z0-9_-]+$");
    assert_eq!(selector["properties"]["name"]["type"], "string");
    assert_eq!(selector["properties"]["name"]["minLength"], json!(1));
    assert_eq!(selector["properties"]["kind"]["type"], "string");
    assert_eq!(
        selector["properties"]["kind"]["enum"],
        json!(["light", "room", "zone"])
    );
    let state = &item["properties"]["state"];
    assert_eq!(state["type"], "object");
    assert_eq!(state["additionalProperties"], false);
    assert_eq!(state["minProperties"], json!(1));
    assert_eq!(
        sorted_keys(&state["properties"]),
        sorted(&[
            "on",
            "dimming",
            "dimming_delta",
            "color",
            "color_temperature",
            "gradient",
            "effects",
            "alert",
            "dynamics",
            "signaling",
        ])
    );
}

#[test]
fn hue_set_forwards_selectors_and_injects_default_or_explicit_duration() {
    let mut backend = FakeBackend::new();
    let first_state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let second_state = LightState::new()
        .with_dimming(DimmingState::new(50.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(0));
    backend.set_targets_results = vec![
        light_write_result("light-1", first_state),
        light_write_result("light-2", second_state),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {
                    "target": {"name": "Living Room", "kind": "room"},
                    "state": {"dimming": {"brightness": 50.0}}
                }
            ]
        }),
    );
    let success = assert_success(&outcome);
    assert_eq!(
        success["result"]["results"][0]["path"],
        "lights"
    );
    assert_eq!(
        success["result"]["results"][0]["state"],
        json!({"on": {"on": true}, "dynamics": {"duration": 0}})
    );
    assert_eq!(
        success["result"]["results"][1]["state"],
        json!({"dimming": {"brightness": 50.0}, "dynamics": {"duration": 0}})
    );
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::SetTargets {
            targets: vec![
                RecordedTarget {
                    selector: "id:light-1".to_owned(),
                    state: json!({"on": {"on": true}, "dynamics": {"duration": 0}}),
                },
                RecordedTarget {
                    selector: "name:room:Living Room".to_owned(),
                    state: json!({"dimming": {"brightness": 50.0}, "dynamics": {"duration": 0}}),
                },
            ],
        }]
    );

    let mut backend = FakeBackend::new();
    let explicit_duration = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(250));
    backend.set_targets_results = vec![light_write_result("light-1", explicit_duration)];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "duration": 250,
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}}
            ]
        }),
    );
    assert_success(&outcome);
    let explicit_dynamics = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_speed(0.5).expect("speed"));
    backend.set_targets_results = vec![light_write_result("light-2", explicit_dynamics)];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {
                    "target": {"id": "light-2"},
                    "state": {"on": {"on": true}, "dynamics": {"speed": 0.5}}
                }
            ]
        }),
    );
    assert_success(&outcome);
    assert_eq!(
        backend.calls(),
        vec![
            RecordedCall::SetTargets {
                targets: vec![RecordedTarget {
                    selector: "id:light-1".to_owned(),
                    state: json!({"on": {"on": true}, "dynamics": {"duration": 250}}),
                }],
            },
            RecordedCall::SetTargets {
                targets: vec![RecordedTarget {
                    selector: "id:light-2".to_owned(),
                    state: json!({"on": {"on": true}, "dynamics": {"speed": 0.5}}),
                }],
            },
        ]
    );
}

#[test]
fn hue_set_returns_per_target_results_with_path_state_verified_and_observed() {
    let mut backend = FakeBackend::new();
    let light_state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let grouped_state = GroupedLightState::new()
        .with_dimming(DimmingState::new(50.0).expect("dimming"));
    backend.set_targets_results = vec![
        light_write_result("light-1", light_state),
        TargetWriteResult::new(
            ResourceId::parse("grouped-1").expect("resource id"),
            ResourceType::GroupedLight,
            WritePath::GroupedLight,
            TargetState::Grouped(grouped_state),
            true,
            json!({"dimming": {"brightness": 50.0}}),
            None,
            Vec::new(),
        ),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {
                    "target": {"name": "Living Room", "kind": "room"},
                    "state": {"dimming": {"brightness": 50.0}}
                }
            ]
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(
        value["result"],
        json!({
            "verified": true,
            "status": "applied_verified",
            "results": [
                {
                    "resource_id": "light-1",
                    "resource_type": "light",
                    "path": "lights",
                    "skipped": false,
                    "status": "applied_verified",
                    "reason": "confirmed",
                    "state": {"on": {"on": true}, "dynamics": {"duration": 0}},
                    "verified": true,
                    "verification_attempts": [],
                    "observed": {"on": {"on": true}, "dynamics": {"duration": 0}},
                    "pre_state": null,
                    "expected": null,
                    "post_state": {"on": {"on": true}, "dynamics": {"duration": 0}},
                    "changed_fields": [],
                    "affected_light_ids": [],
                    "skipped_light_ids": [],
                },
                {
                    "resource_id": "grouped-1",
                    "resource_type": "grouped_light",
                    "path": "grouped_light",
                    "skipped": false,
                    "status": "applied_verified",
                    "reason": "confirmed",
                    "state": {"dimming": {"brightness": 50.0}},
                    "verified": true,
                    "verification_attempts": [],
                    "observed": {"dimming": {"brightness": 50.0}},
                    "pre_state": null,
                    "expected": null,
                    "post_state": {"dimming": {"brightness": 50.0}},
                    "changed_fields": [],
                    "affected_light_ids": [],
                    "skipped_light_ids": [],
                }
            ]
        })
    );
}

#[test]
fn hue_set_rejects_invalid_arguments_without_calling_backend() {
    let mut cases: Vec<(Value, &str)> = vec![
        (json!({}), "missing required argument: targets"),
        (json!({"targets": null}), "argument targets must be an array"),
        (json!({"targets": []}), "targets must contain at least one target"),
        (json!({"targets": [null]}), "argument targets.0 must be a JSON object"),
        (
            json!({"targets": [{}]}),
            "missing required argument: targets.0.target",
        ),
        (
            json!({"targets": [{"target": {"id": "light-1"}}]}),
            "missing required argument: targets.0.state",
        ),
        (
            json!({"targets": [{"target": null, "state": {"on": {"on": true}}}]}),
            "argument targets.0.target must be a JSON object",
        ),
        (
            json!({"targets": [{"target": {}, "state": {"on": {"on": true}}}]}),
            "argument targets.0.target must set exactly one of id or name",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1", "name": "Desk"}, "state": {"on": {"on": true}}}
            ]}),
            "argument targets.0.target must set exactly one of id or name",
        ),
        (
            json!({"targets": [{"target": {"id": 7}, "state": {"on": {"on": true}}}]}),
            "argument targets.0.target.id must be a string",
        ),
        (
            json!({"targets": [{"target": {"id": "bad id!"}, "state": {"on": {"on": true}}}]}),
            "invalid argument targets.0.target.id: resource ID contains invalid characters",
        ),
        (
            json!({"targets": [{"target": {"name": ""}, "state": {"on": {"on": true}}}]}),
            "argument targets.0.target.name must not be empty",
        ),
        (
            json!({"targets": [{"target": {"name": 7}, "state": {"on": {"on": true}}}]}),
            "argument targets.0.target.name must be a string",
        ),
        (
            json!({"targets": [
                {"target": {"name": "Desk", "kind": "lamp"}, "state": {"on": {"on": true}}}
            ]}),
            "argument targets.0.target.kind must be one of: light, room, zone",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1", "model": "x"}, "state": {"on": {"on": true}}}
            ]}),
            "unknown argument: targets.0.target.model",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {}, "extra": true}
            ]}),
            "unknown argument: targets.0.extra",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {}}
            ]}),
            "light state must set at least one field",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {"feedback": {"status": "working"}}}
            ]}),
            "unknown argument: targets.0.state.feedback",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": "yes"}}}
            ]}),
            "argument targets.0.state.on.on must be a boolean",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {"dimming": {"brightness": 150.0}}}
            ]}),
            "dimming brightness must be within 0 and 100",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {
                    "dimming": {"brightness": 10.0},
                    "dimming_delta": {"action": "up"}
                }}
            ]}),
            "dimming and dimming_delta are mutually exclusive",
        ),
        (
            json!({"targets": [{"target": {"id": "light-1"}, "state": {"on": {"on": true}}}],
                "duration": {"ms": 10}}),
            "argument duration must be a non-negative integer",
        ),
        (
            json!({"targets": [{"target": {"id": "light-1"}, "state": {"on": {"on": true}}}],
                "duration": 4294967296u64}),
            "argument duration is out of range",
        ),
        (
            json!({"targets": [{"target": {"id": "light-1"}, "state": {"on": {"on": true}}}],
                "duration": MAX_TRANSITION_DURATION_MS + 1}),
            "dynamics duration must be at most 6000000 ms",
        ),
        (
            json!({"duration": 100, "targets": [
                {"target": {"id": "light-1"}, "state": {
                    "on": {"on": true},
                    "dynamics": {"speed": 0.5}
                }}
            ]}),
            "duration and targets.0.state.dynamics are mutually exclusive",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {"target": {"id": "light-1"}, "state": {"on": {"on": false}}}
            ]}),
            "duplicate target: targets.1.target",
        ),
        (
            json!({"targets": [
                {"target": {"name": "Desk", "kind": "light"}, "state": {"on": {"on": true}}},
                {"target": {"name": "desk", "kind": "light"}, "state": {"on": {"on": false}}}
            ]}),
            "duplicate target: targets.1.target",
        ),
        (
            json!({"targets": [], "mode": "fast"}),
            "unknown argument: mode",
        ),
    ];
    let mut too_many = Vec::new();
    for index in 0..=MAX_SET_TARGETS {
        too_many.push(json!({
            "target": {"id": format!("light-{index}")},
            "state": {"on": {"on": true}}
        }));
    }
    cases.push((
        json!({"targets": too_many}),
        "targets must contain at most 32 targets",
    ));
    for (arguments, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, HUE_SET_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn hue_set_does_not_echo_rejected_values() {
    let cases = [
        (
            json!({"targets": [{"target": {"id": "SECRET-ID!"}, "state": {"on": {"on": true}}}]}),
            "invalid argument targets.0.target.id: resource ID contains invalid characters",
        ),
        (
            json!({"targets": [
                {"target": {"name": "SECRET-NAME", "kind": "SECRET-KIND"},
                 "state": {"on": {"on": true}}}
            ]}),
            "argument targets.0.target.kind must be one of: light, room, zone",
        ),
        (
            json!({"targets": [
                {"target": {"id": "light-1"}, "state": {"effects": {"effect": "SECRET-EFFECT"}}}
            ]}),
            "argument targets.0.state.effects.effect must be one of: prism, opal, glisten, sparkle, fire, candle, no_effect, underwater, cosmos, sunbeam, enchant",
        ),
        (
            json!({"targets": [{"target": {"id": "light-1"}, "state": {"on": {"on": true}}}],
                "duration": "SECRET-DURATION"}),
            "argument duration must be a non-negative integer",
        ),
    ];
    for (arguments, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, HUE_SET_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
        assert!(!outcome.content().contains("SECRET"));
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn hue_set_unconfirmed_and_partial_failures_return_per_target_results() {
    let mut backend = FakeBackend::new();
    let first_state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let second_state = LightState::new()
        .with_dimming(DimmingState::new(55.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(0));
    backend.set_targets_results = vec![
        light_write_result("light-1", first_state),
        TargetWriteResult::new(
            ResourceId::parse("light-2").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(second_state),
            false,
            json!({"on": {"on": false}, "dimming": {"brightness": 20.0}}),
            None,
            vec!["bridge reported communication issues".to_owned()],
        ),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {"target": {"id": "light-2"}, "state": {"dimming": {"brightness": 55.0}}}
            ]
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(value["result"]["verified"], false);
    assert_eq!(value["result"]["status"], "partial");
    assert_eq!(
        value["result"]["diagnostics"],
        json!(["bridge reported communication issues"])
    );
    assert_eq!(value["result"]["results"][0]["status"], "applied_verified");
    assert_eq!(value["result"]["results"][1]["status"], "applied_unverified");
    assert_eq!(value["result"]["results"][1]["reason"], "no_state_echo");
    assert_eq!(value["result"]["results"][1]["observed"], json!({"on": {"on": false}, "dimming": {"brightness": 20.0}}));

    let mut backend = FakeBackend::new();
    backend.set_targets_results = vec![
        TargetWriteResult::new(
            ResourceId::parse("light-1").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(LightState::new().with_on(true)),
            false,
            json!({"on": {"on": false}}),
            Some(HueError::http_status(503, "bridge unavailable")),
            Vec::new(),
        ),
        light_write_result(
            "light-2",
            LightState::new()
                .with_on(true)
                .with_dynamics(DynamicsState::new().with_duration(0)),
        ),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {"target": {"id": "light-2"}, "state": {"on": {"on": true}}}
            ]
        }),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["ok"], false);
    assert_eq!(failure["error"]["category"], "http");
    assert_eq!(
        failure["error"]["message"],
        "hue_set write failed for 1 of 2 targets: bridge unavailable"
    );
    assert_eq!(failure["error"]["results"][0]["status"], "rejected");
    assert_eq!(failure["error"]["results"][0]["reason"], "http_error");
    assert_eq!(
        failure["error"]["results"][0]["error"],
        json!({"category": "http", "message": "bridge unavailable"})
    );
    assert_eq!(failure["error"]["results"][1]["status"], "applied_verified");
    assert!(failure["error"]["results"][0].get("state").is_none());
}

#[test]
fn hue_set_maps_backend_errors_to_stable_envelopes() {
    let mut backend = FakeBackend::new();
    backend.set_targets_error = Some(HueError::validation(
        "target 1: target name was not found; candidates: light/light-1 \"Desk\"",
    ));
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"name": "Missing", "kind": "light"}, "state": {"on": {"on": true}}}
            ]
        }),
    );
    assert_error(
        &outcome,
        "validation",
        "target 1: target name was not found; candidates: light/light-1 \"Desk\"",
    );
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::SetTargets {
            targets: vec![RecordedTarget {
                selector: "name:light:Missing".to_owned(),
                state: json!({"on": {"on": true}, "dynamics": {"duration": 0}}),
            }],
        }]
    );
}

fn skipped_write_result(id: &str, state: LightState, observed: Value) -> TargetWriteResult {
    TargetWriteResult::new(
        ResourceId::parse(id).expect("resource id"),
        ResourceType::Light,
        WritePath::Lights,
        TargetState::Light(state),
        false,
        observed,
        None,
        Vec::new(),
    )
    .with_skipped()
}

fn adjusted_state(brightness: f64, duration: u32) -> LightState {
    LightState::new()
        .with_dimming(DimmingState::new(brightness).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(duration))
}

#[test]
fn hue_adjust_schema_defines_targets_adjustment_duration_and_include_off() {
    let parameters = definition(HUE_ADJUST_TOOL).parameters().clone();
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(parameters["required"], json!(["targets"]));
    assert_eq!(
        sorted_keys(&parameters["properties"]),
        sorted(&[
            "targets",
            "factor",
            "brightness_delta",
            "duration",
            "include_off",
            "request_id",
            "verify"
        ])
    );
    let targets = &parameters["properties"]["targets"];
    assert_eq!(targets["type"], "array");
    assert_eq!(targets["minItems"], json!(1));
    assert_eq!(targets["maxItems"], json!(MAX_SET_TARGETS));
    let selector = &targets["items"];
    assert_eq!(selector["type"], "object");
    assert_eq!(selector["additionalProperties"], false);
    assert_eq!(
        sorted_keys(&selector["properties"]),
        sorted(&["id", "name", "kind"])
    );
    assert_eq!(selector["properties"]["id"]["pattern"], "^[A-Za-z0-9_-]+$");
    assert_eq!(selector["properties"]["name"]["minLength"], json!(1));
    assert_eq!(
        selector["properties"]["kind"]["enum"],
        json!(["light", "room", "zone"])
    );
    let factor = &parameters["properties"]["factor"];
    assert_eq!(factor["type"], "number");
    assert_eq!(factor["minimum"], json!(0));
    assert_eq!(
        parameters["properties"]["brightness_delta"]["type"],
        "number"
    );
    let duration = &parameters["properties"]["duration"];
    assert_eq!(duration["type"], "integer");
    assert_eq!(duration["minimum"], json!(0));
    assert_eq!(duration["maximum"], json!(MAX_TRANSITION_DURATION_MS));
    assert_eq!(
        parameters["properties"]["include_off"]["type"],
        "boolean"
    );
}

#[test]
fn hue_adjust_forwards_selectors_adjustment_and_defaults() {
    let mut backend = FakeBackend::new();
    backend.adjust_results = vec![light_write_result("light-1", adjusted_state(50.0, 0))];
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({
            "targets": [
                {"id": "light-1"},
                {"name": "Living Room", "kind": "room"}
            ],
            "factor": 0.5
        }),
    );
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["verified"], true);
    assert_eq!(success["result"]["status"], "applied_verified");
    assert_eq!(success["result"]["results"][0]["resource_id"], "light-1");
    assert_eq!(success["result"]["results"][0]["status"], "applied_verified");
    assert_eq!(
        success["result"]["results"][0]["state"],
        json!({"dimming": {"brightness": 50.0}, "dynamics": {"duration": 0}})
    );

    backend.adjust_results = vec![skipped_write_result(
        "light-2",
        adjusted_state(25.0, 250),
        json!({"on": {"on": false}, "dimming": {"brightness": 50.0}}),
    )];
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({
            "targets": [{"name": "Desk", "kind": "light"}],
            "brightness_delta": -25.0,
            "duration": 250,
            "include_off": true
        }),
    );
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["verified"], true);
    assert_eq!(success["result"]["results"][0]["skipped"], true);
    assert_eq!(success["result"]["results"][0]["resource_id"], "light-2");
    assert_eq!(
        success["result"]["results"][0]["observed"],
        json!({"on": {"on": false}, "dimming": {"brightness": 50.0}})
    );
    assert_eq!(
        backend.calls(),
        vec![
            RecordedCall::AdjustBrightness {
                targets: vec!["id:light-1".to_owned(), "name:room:Living Room".to_owned()],
                adjustment: BrightnessAdjustment::Factor(0.5),
                duration: 0,
                include_off: false,
            },
            RecordedCall::AdjustBrightness {
                targets: vec!["name:light:Desk".to_owned()],
                adjustment: BrightnessAdjustment::Delta(-25.0),
                duration: 250,
                include_off: true,
            },
        ]
    );
}

#[test]
fn hue_adjust_rejects_invalid_arguments_without_calling_backend() {
    let mut too_many = Vec::new();
    for index in 0..=MAX_SET_TARGETS {
        too_many.push(json!({"id": format!("light-{index}")}));
    }
    let cases: Vec<(Value, &str)> = vec![
        (json!({}), "missing required argument: targets"),
        (json!({"targets": null, "factor": 1.0}), "argument targets must be an array"),
        (
            json!({"targets": [], "factor": 1.0}),
            "targets must contain at least one target",
        ),
        (
            json!({"targets": [null], "factor": 1.0}),
            "argument targets.0 must be a JSON object",
        ),
        (
            json!({"targets": [{"id": "light-1"}]}),
            "must set one of factor or brightness_delta",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "brightness_delta": 1.0}),
            "factor and brightness_delta are mutually exclusive",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": -0.5}),
            "argument factor must not be negative",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": "0.5"}),
            "argument factor must be a number",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "brightness_delta": {"value": 1}}),
            "argument brightness_delta must be a number",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "duration": {"ms": 10}}),
            "argument duration must be a non-negative integer",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "duration": 4294967296u64}),
            "argument duration is out of range",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "duration": MAX_TRANSITION_DURATION_MS + 1}),
            "dynamics duration must be at most 6000000 ms",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "include_off": "yes"}),
            "argument include_off must be a boolean",
        ),
        (
            json!({"targets": [{}], "factor": 0.5}),
            "argument targets.0 must set exactly one of id or name",
        ),
        (
            json!({"targets": [{"id": "light-1", "name": "Desk"}], "factor": 0.5}),
            "argument targets.0 must set exactly one of id or name",
        ),
        (
            json!({"targets": [{"id": 7}], "factor": 0.5}),
            "argument targets.0.id must be a string",
        ),
        (
            json!({"targets": [{"id": "bad id!"}], "factor": 0.5}),
            "invalid argument targets.0.id: resource ID contains invalid characters",
        ),
        (
            json!({"targets": [{"name": ""}], "factor": 0.5}),
            "argument targets.0.name must not be empty",
        ),
        (
            json!({"targets": [{"name": 7}], "factor": 0.5}),
            "argument targets.0.name must be a string",
        ),
        (
            json!({"targets": [{"name": "Desk", "kind": "lamp"}], "factor": 0.5}),
            "argument targets.0.kind must be one of: light, room, zone",
        ),
        (
            json!({"targets": [{"id": "light-1", "model": "x"}], "factor": 0.5}),
            "unknown argument: targets.0.model",
        ),
        (
            json!({"targets": [
                {"id": "light-1"},
                {"id": "light-1"}
            ], "factor": 0.5}),
            "duplicate target: targets.1",
        ),
        (
            json!({"targets": [
                {"name": "Desk", "kind": "light"},
                {"name": "desk", "kind": "light"}
            ], "factor": 0.5}),
            "duplicate target: targets.1",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "mode": "fast"}),
            "unknown argument: mode",
        ),
        (
            json!({"targets": too_many, "factor": 0.5}),
            "targets must contain at most 32 targets",
        ),
    ];
    for (arguments, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, HUE_ADJUST_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn hue_adjust_does_not_echo_rejected_values() {
    let cases = [
        (
            json!({"targets": [{"id": "SECRET-ID!"}], "factor": 0.5}),
            "invalid argument targets.0.id: resource ID contains invalid characters",
        ),
        (
            json!({"targets": [{"name": "SECRET-NAME", "kind": "SECRET-KIND"}], "factor": 0.5}),
            "argument targets.0.kind must be one of: light, room, zone",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": "SECRET-FACTOR"}),
            "argument factor must be a number",
        ),
        (
            json!({"targets": [{"id": "light-1"}], "factor": 0.5, "include_off": "SECRET-OFF"}),
            "argument include_off must be a boolean",
        ),
    ];
    for (arguments, message) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, HUE_ADJUST_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
        assert!(!outcome.content().contains("SECRET"));
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn hue_adjust_unconfirmed_and_partial_failures_return_per_target_results() {
    let mut backend = FakeBackend::new();
    backend.adjust_results = vec![
        skipped_write_result(
            "light-skip",
            adjusted_state(25.0, 0),
            json!({"on": {"on": false}, "dimming": {"brightness": 50.0}}),
        ),
        light_write_result("light-ok", adjusted_state(20.0, 0)),
        TargetWriteResult::new(
            ResourceId::parse("light-bad").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(adjusted_state(60.0, 0)),
            false,
            json!({"on": {"on": true}, "dimming": {"brightness": 40.0}}),
            None,
            vec!["bridge reported communication issues".to_owned()],
        ),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({
            "targets": [
                {"id": "light-skip"},
                {"id": "light-ok"},
                {"id": "light-bad"}
            ],
            "factor": 0.5
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(value["result"]["verified"], false);
    assert_eq!(value["result"]["status"], "partial");
    assert_eq!(value["result"]["results"][0]["skipped"], true);
    assert_eq!(value["result"]["results"][1]["status"], "applied_verified");
    assert_eq!(value["result"]["results"][2]["status"], "applied_unverified");
    assert_eq!(value["result"]["results"][2]["reason"], "no_state_echo");
    assert_eq!(
        value["result"]["diagnostics"],
        json!(["bridge reported communication issues"])
    );

    let mut backend = FakeBackend::new();
    backend.adjust_results = vec![
        TargetWriteResult::new(
            ResourceId::parse("light-1").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(adjusted_state(10.0, 0)),
            false,
            json!({"on": {"on": true}, "dimming": {"brightness": 20.0}}),
            Some(HueError::http_status(503, "bridge unavailable")),
            Vec::new(),
        ),
        light_write_result("light-2", adjusted_state(30.0, 0)),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({"targets": [{"id": "light-1"}, {"id": "light-2"}], "factor": 0.5}),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["ok"], false);
    assert_eq!(failure["error"]["category"], "http");
    assert_eq!(failure["error"]["results"][0]["status"], "rejected");
    assert_eq!(failure["error"]["results"][0]["reason"], "http_error");
    assert_eq!(failure["error"]["results"][1]["status"], "applied_verified");
}

#[test]
fn hue_adjust_maps_backend_errors_to_stable_envelopes() {
    let mut backend = FakeBackend::new();
    backend.adjust_error = Some(HueError::validation(
        "target 1: light has no brightness",
    ));
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({"targets": [{"id": "light-1"}], "factor": 0.5}),
    );
    assert_error(&outcome, "validation", "target 1: light has no brightness");
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::AdjustBrightness {
            targets: vec!["id:light-1".to_owned()],
            adjustment: BrightnessAdjustment::Factor(0.5),
            duration: 0,
            include_off: false,
        }]
    );
}

#[test]
fn verify_schema_documents_flat_5000_ms_default_and_explicit_override() {
    let definition = definition(SET_LIGHT_TOOL);
    let verify = &definition.parameters()["properties"]["verify"];
    let description = verify["description"].as_str().expect("verify description");
    assert!(description.contains("max_ms 5000"));
    assert!(description.contains("independent of transition duration"));
    assert!(description.contains("explicit max_ms overrides"));
    assert_eq!(
        verify["oneOf"][1]["properties"]["max_ms"]["maximum"],
        json!(MAX_VERIFY_MAX_MS)
    );
}

#[test]
fn transition_duration_cap_is_accepted_by_every_mutation_tool() {
    let cases = vec![
        (
            SET_LIGHT_TOOL,
            json!({
                "id": "light-1",
                "state": {"dynamics": {"duration": MAX_TRANSITION_DURATION_MS}}
            }),
        ),
        (
            SET_GROUP_TOOL,
            json!({
                "id": "grouped-1",
                "state": {"dynamics": {"duration": MAX_TRANSITION_DURATION_MS}}
            }),
        ),
        (
            RECALL_SCENE_TOOL,
            json!({
                "id": "scene-1",
                "recall": {"action": "active", "duration": MAX_TRANSITION_DURATION_MS}
            }),
        ),
        (
            HUE_SET_TOOL,
            json!({
                "targets": [{"target": {"id": "light-1"}, "state": {"on": {"on": true}}}],
                "duration": MAX_TRANSITION_DURATION_MS
            }),
        ),
        (
            HUE_ADJUST_TOOL,
            json!({
                "targets": [{"id": "light-1"}],
                "factor": 0.5,
                "duration": MAX_TRANSITION_DURATION_MS
            }),
        ),
    ];
    for (tool, arguments) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, tool, &arguments);
        assert!(
            !outcome.is_error(),
            "unexpected rejection for {tool}: {}",
            outcome.content()
        );
        assert_eq!(backend.calls().len(), 1, "{tool}");
    }
}

#[test]
fn target_and_scene_results_map_rejected_error_category_to_rejected_status() {
    let state = LightState::new().with_on(true);
    let target = TargetWriteResult::new(
        ResourceId::parse("light-1").expect("resource id"),
        ResourceType::Light,
        WritePath::Lights,
        TargetState::Light(state),
        false,
        json!({"on": {"on": false}}),
        Some(HueError::rejected(
            "bridge rejected the write",
            vec!["device: unavailable".to_owned()],
        )),
        vec!["advisory".to_owned()],
    );
    assert_eq!(target.status(), WriteStatus::Rejected);
    assert_eq!(target.reason(), WriteReason::Rejected);
    assert_eq!(target.diagnostics(), ["advisory".to_owned()]);

    let scene_light = SceneLightResult::new(
        ResourceId::parse("light-1").expect("resource id"),
        false,
        json!({"on": {"on": false}}),
        Some(HueError::rejected(
            "bridge rejected the recall",
            vec!["device: busy".to_owned()],
        )),
    );
    assert_eq!(scene_light.status(), WriteStatus::Rejected);
    assert_eq!(scene_light.reason(), WriteReason::Rejected);
}

#[test]
fn set_light_rejected_error_surfaces_diagnostics_and_request_id() {
    let mut backend = FakeBackend::new();
    backend.set_light_error = Some(HueError::rejected(
        "bridge rejected the write",
        vec!["device: unreachable".to_owned()],
    ));
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "request_id": "req-rejected"
        }),
    );
    assert!(outcome.is_error());
    assert_eq!(outcome.error_category(), Some("rejected"));
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "rejected",
                "message": "bridge rejected the write",
                "diagnostics": ["device: unreachable"],
                "request_id": "req-rejected",
            }
        })
    );
}

#[test]
fn set_light_rejected_result_status_returns_failure_with_observed_state() {
    let mut backend = FakeBackend::new();
    backend.set_light_verified = false;
    backend.set_light_observed = Some(json!({"on": {"on": false}}));
    backend.set_light_diagnostics = vec!["bridge rejected the transition".to_owned()];
    backend.set_light_status = Some((WriteStatus::Rejected, WriteReason::Rejected));
    let outcome = execute_tool(
        &backend,
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}},
            "request_id": "req-rejected"
        }),
    );
    assert!(outcome.is_error());
    assert_eq!(outcome.error_category(), Some("rejected"));
    let failure = outcome_json(&outcome);
    assert_eq!(failure["ok"], false);
    assert_eq!(failure["error"]["category"], "rejected");
    assert_eq!(failure["error"]["message"], "write rejected for light light-1");
    assert_eq!(failure["error"]["request_id"], "req-rejected");
    assert_eq!(
        failure["error"]["diagnostics"],
        json!(["bridge rejected the transition"])
    );
    let results = failure["error"]["results"].as_array().expect("results");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0]["resource_id"], "light-1");
    assert_eq!(results[0]["status"], "rejected");
    assert_eq!(results[0]["reason"], "rejected");
    assert_eq!(results[0]["verified"], false);
    assert_eq!(results[0]["observed"], json!({"on": {"on": false}}));
    assert_eq!(results[0]["post_state"], json!({"on": {"on": false}}));
}

#[test]
fn hue_set_rejected_and_partial_targets_return_ok_false_with_diagnostics() {
    let first_state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let second_state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let mut backend = FakeBackend::new();
    backend.set_targets_results = vec![
        TargetWriteResult::new(
            ResourceId::parse("light-1").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(first_state),
            false,
            json!({"on": {"on": false}}),
            Some(HueError::rejected(
                "bridge rejected the write",
                vec!["device: overloaded".to_owned()],
            )),
            vec!["advisory: retry later".to_owned()],
        )
        .with_status_reason(WriteStatus::Rejected, WriteReason::Rejected),
        TargetWriteResult::new(
            ResourceId::parse("light-2").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(second_state),
            false,
            json!({"on": {"on": true}}),
            Some(HueError::rejected(
                "bridge rejected the write",
                vec!["device: overloaded".to_owned()],
            )),
            Vec::new(),
        )
        .with_status_reason(WriteStatus::Partial, WriteReason::Rejected),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}},
                {"target": {"id": "light-2"}, "state": {"on": {"on": true}}}
            ]
        }),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["ok"], false);
    assert_eq!(failure["error"]["category"], "rejected");
    assert_eq!(
        failure["error"]["message"],
        "hue_set write failed for 2 of 2 targets: bridge rejected the write"
    );
    assert_eq!(
        failure["error"]["diagnostics"],
        json!(["advisory: retry later", "device: overloaded"])
    );
    assert_eq!(failure["error"]["results"][0]["status"], "rejected");
    assert_eq!(failure["error"]["results"][0]["reason"], "rejected");
    assert_eq!(
        failure["error"]["results"][0]["error"],
        json!({
            "category": "rejected",
            "message": "bridge rejected the write",
            "diagnostics": ["device: overloaded"],
        })
    );
    assert_eq!(failure["error"]["results"][1]["status"], "partial");
    assert_eq!(failure["error"]["results"][1]["reason"], "rejected");
    assert_eq!(
        failure["error"]["results"][1]["error"]["diagnostics"],
        json!(["device: overloaded"])
    );
}

#[test]
fn hue_set_rejected_status_without_error_still_fails() {
    let state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(0));
    let mut backend = FakeBackend::new();
    backend.set_targets_results = vec![
        TargetWriteResult::new(
            ResourceId::parse("light-1").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(state),
            false,
            json!({"on": {"on": false}}),
            None,
            Vec::new(),
        )
        .with_status_reason(WriteStatus::Partial, WriteReason::Rejected),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": true}}}
            ]
        }),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["error"]["category"], "rejected");
    assert_eq!(
        failure["error"]["message"],
        "hue_set write failed for 1 of 1 targets: write rejected"
    );
    assert_eq!(failure["error"]["results"][0]["status"], "partial");
    assert_eq!(failure["error"]["results"][0]["reason"], "rejected");
}

#[test]
fn hue_adjust_rejected_target_surfaces_partial_status_and_diagnostics() {
    let mut backend = FakeBackend::new();
    backend.adjust_results = vec![
        TargetWriteResult::new(
            ResourceId::parse("light-1").expect("resource id"),
            ResourceType::Light,
            WritePath::Lights,
            TargetState::Light(adjusted_state(50.0, 0)),
            false,
            json!({"on": {"on": true}, "dimming": {"brightness": 30.0}}),
            Some(HueError::rejected(
                "bridge rejected the adjustment",
                vec!["device: busy".to_owned()],
            )),
            vec!["advisory: throttled".to_owned()],
        )
        .with_status_reason(WriteStatus::Partial, WriteReason::Rejected),
    ];
    let outcome = execute_tool(
        &backend,
        HUE_ADJUST_TOOL,
        &json!({"targets": [{"id": "light-1"}], "factor": 0.5}),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["error"]["category"], "rejected");
    assert_eq!(
        failure["error"]["message"],
        "hue_adjust write failed for 1 of 1 targets: bridge rejected the adjustment"
    );
    assert_eq!(
        failure["error"]["diagnostics"],
        json!(["advisory: throttled", "device: busy"])
    );
    assert_eq!(failure["error"]["results"][0]["status"], "partial");
    assert_eq!(failure["error"]["results"][0]["reason"], "rejected");
}

#[test]
fn recall_scene_rejected_light_surfaces_rejected_category_and_diagnostics() {
    let mut backend = FakeBackend::new();
    backend.recall_scene_verified = false;
    backend.recall_scene_lights = vec![SceneLightResult::new(
        ResourceId::parse("light-1").expect("resource id"),
        false,
        json!({"on": {"on": false}}),
        Some(HueError::rejected(
            "bridge rejected the recall",
            vec!["device: busy".to_owned()],
        )),
    )];
    let outcome = execute_tool(
        &backend,
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert!(outcome.is_error());
    let failure = outcome_json(&outcome);
    assert_eq!(failure["error"]["category"], "rejected");
    assert_eq!(
        failure["error"]["message"],
        "scene scene-1 recall failed for 1 of 1 lights: bridge rejected the recall"
    );
    assert_eq!(failure["error"]["diagnostics"], json!(["device: busy"]));
    assert_eq!(failure["error"]["results"][0]["status"], "rejected");
    assert_eq!(failure["error"]["results"][0]["reason"], "rejected");
    assert_eq!(
        failure["error"]["results"][0]["error"],
        json!({
            "category": "rejected",
            "message": "bridge rejected the recall",
            "diagnostics": ["device: busy"],
        })
    );
}

fn smart_scene_create_value() -> Value {
    json!({
        "metadata": {"name": "Ramp"},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 0, "second": 0}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 420000,
        "recall": {"action": "activate"}
    })
}

fn behavior_create_value() -> Value {
    json!({
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"duration": 60000},
        "metadata": {"name": "Ramp instance"}
    })
}

fn scene_create_value() -> Value {
    json!({
        "metadata": {"name": "Evening"},
        "group": {"rid": "room-1", "rtype": "room"},
        "actions": [{
            "target": {"rid": "light-1", "rtype": "light"},
            "action": {
                "on": {"on": true},
                "dimming": {"brightness": 40.0},
                "dynamics": {"duration": 600000}
            }
        }],
        "speed": 0.5,
        "auto_dynamic": false
    })
}

#[test]
fn scheduling_write_schemas_require_ids_payloads_and_caps() {
    for tool in [CREATE_SMART_SCENE_TOOL, CREATE_BEHAVIOR_INSTANCE_TOOL, CREATE_SCENE_TOOL] {
        let parameters = definition(tool).parameters().clone();
        assert_eq!(parameters["type"], "object", "{tool}");
        assert_eq!(parameters["additionalProperties"], false, "{tool}");
        let properties = parameters["properties"].as_object().expect("properties");
        assert!(properties.contains_key("verify"), "{tool}");
        assert!(properties.contains_key("request_id"), "{tool}");
        assert!(!parameters["required"]
            .as_array()
            .expect("required")
            .iter()
            .any(|item| item == "verify"));
    }
    let smart = definition(CREATE_SMART_SCENE_TOOL).parameters().clone();
    assert_eq!(smart["required"], json!(["metadata", "group", "week_timeslots"]));
    assert_eq!(
        smart["properties"]["transition_duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    assert_eq!(
        smart["properties"]["group"]["properties"]["rtype"]["enum"],
        json!(["room", "zone"])
    );
    let update = definition(UPDATE_SMART_SCENE_TOOL).parameters().clone();
    assert_eq!(update["required"], json!(["id"]));
    assert_eq!(
        update["properties"]["transition_duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    let behavior = definition(CREATE_BEHAVIOR_INSTANCE_TOOL).parameters().clone();
    assert_eq!(
        behavior["required"],
        json!(["script_id", "enabled", "configuration"])
    );
    let behavior_update = definition(UPDATE_BEHAVIOR_INSTANCE_TOOL).parameters().clone();
    assert_eq!(behavior_update["required"], json!(["id"]));
    let scene = definition(CREATE_SCENE_TOOL).parameters().clone();
    assert_eq!(scene["required"], json!(["metadata", "group", "actions"]));
    assert_eq!(scene["properties"]["speed"]["maximum"], json!(SPEED_MAX));
    for tool in [
        DELETE_SMART_SCENE_TOOL,
        DELETE_BEHAVIOR_INSTANCE_TOOL,
        DELETE_SCENE_TOOL,
    ] {
        let parameters = definition(tool).parameters().clone();
        assert_eq!(parameters["required"], json!(["id"]), "{tool}");
        assert_eq!(parameters["additionalProperties"], false, "{tool}");
        assert!(sorted_keys(&parameters["properties"])
            .contains(&"verify".to_owned()));
    }
}

#[test]
fn smart_scene_write_tools_validate_and_call_backend() {
    let backend = FakeBackend::new();
    let create = smart_scene_create_value();
    let outcome = execute_tool(&backend, CREATE_SMART_SCENE_TOOL, &create);
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("smart-new"));
    assert_eq!(success["result"]["resource_type"], json!("smart_scene"));
    assert_eq!(success["result"]["state"], create);
    assert_eq!(success["result"]["observed"], create);
    assert_eq!(success["result"]["verified"], json!(true));
    assert_eq!(success["result"]["status"], json!("applied_verified"));
    assert_eq!(success["result"]["reason"], json!("confirmed"));
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::CreateSmartScene {
            request: create.clone(),
        }]
    );
    let default = backend.last_verification.lock().expect("verification lock").expect("set");
    assert!(default.is_enabled());
    assert_eq!(default.max_ms(5000), 5000);

    let update = json!({"id": "smart-1", "transition_duration": 420000});
    let outcome = execute_tool(&backend, UPDATE_SMART_SCENE_TOOL, &update);
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("smart-1"));
    assert_eq!(success["result"]["state"], json!({"transition_duration": 420000}));
    assert_eq!(
        backend.calls().last().cloned(),
        Some(RecordedCall::UpdateSmartScene {
            id: "smart-1".to_owned(),
            request: json!({"transition_duration": 420000}),
        })
    );

    let outcome = execute_tool(
        &backend,
        DELETE_SMART_SCENE_TOOL,
        &json!({"id": "smart-1", "verify": false, "request_id": "req-smart"}),
    );
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("smart-1"));
    assert_eq!(success["result"]["state"], Value::Null);
    assert_eq!(success["result"]["request_id"], json!("req-smart"));
    assert!(!backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());

    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"group": {"rid": "room-1", "rtype": "room"}, "week_timeslots": []}),
            "missing required argument: metadata",
        ),
        (
            json!({"metadata": {"name": "Ramp"}, "group": {"rid": "room-1", "rtype": "light"}, "week_timeslots": smart_scene_create_value()["week_timeslots"]}),
            "smart scene group rtype must be room or zone",
        ),
        (
            json!({"metadata": {"name": "Ramp"}, "group": {"rid": "room-1", "rtype": "room"}, "week_timeslots": smart_scene_create_value()["week_timeslots"], "transition_duration": MAX_TRANSITION_DURATION_MS + 1}),
            "smart scene transition_duration must be at most 6000000 ms",
        ),
        (
            json!({"metadata": {"name": "Ramp"}, "group": {"rid": "room-1", "rtype": "room"}, "week_timeslots": smart_scene_create_value()["week_timeslots"], "recall": {"action": "brisk"}}),
            "invalid smart scene create request: unknown variant `brisk`, expected `activate` or `deactivate`",
        ),
    ];
    let before = backend.calls().len();
    for (arguments, message) in cases {
        let outcome = execute_tool(&backend, CREATE_SMART_SCENE_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
    }
    for arguments in [
        json!({"id": "smart-1"}),
        json!({"id": "smart-1", "transition_duration": MAX_TRANSITION_DURATION_MS + 1}),
        json!({"id": "bad id"}),
    ] {
        let outcome = execute_tool(&backend, UPDATE_SMART_SCENE_TOOL, &arguments);
        assert_eq!(outcome.error_category(), Some("validation"));
    }
    for arguments in [json!({}), json!({"id": "bad id"})] {
        let outcome = execute_tool(&backend, DELETE_SMART_SCENE_TOOL, &arguments);
        assert_eq!(outcome.error_category(), Some("validation"));
    }
    assert_eq!(backend.calls().len(), before + 0);
}

#[test]
fn behavior_instance_write_tools_validate_and_call_backend() {
    let backend = FakeBackend::new();
    let create = behavior_create_value();
    let outcome = execute_tool(&backend, CREATE_BEHAVIOR_INSTANCE_TOOL, &create);
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("behavior-new"));
    assert_eq!(success["result"]["resource_type"], json!("behavior_instance"));
    assert_eq!(success["result"]["state"], create);
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::CreateBehaviorInstance {
            request: create.clone(),
        }]
    );

    let update = json!({"id": "instance-1", "configuration": {"duration": 30000}});
    let outcome = execute_tool(&backend, UPDATE_BEHAVIOR_INSTANCE_TOOL, &update);
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("instance-1"));
    assert_eq!(
        success["result"]["state"],
        json!({"configuration": {"duration": 30000}})
    );

    let outcome = execute_tool(
        &backend,
        DELETE_BEHAVIOR_INSTANCE_TOOL,
        &json!({"id": "instance-1"}),
    );
    assert_success(&outcome);

    let cases = vec![
        (
            json!({"enabled": true, "configuration": {}}),
            "missing required argument: script_id",
        ),
        (
            json!({"script_id": "bad id", "enabled": true, "configuration": {}}),
            "invalid behavior instance create request: validation: resource ID contains invalid characters",
        ),
        (
            json!({"script_id": "script-1", "enabled": "yes", "configuration": {}}),
            "invalid behavior instance create request: invalid type: string \"yes\", expected a boolean",
        ),
        (
            json!({"script_id": "script-1", "enabled": true, "configuration": []}),
            "invalid behavior instance create request: invalid type: sequence, expected a map",
        ),
        (
            json!({"script_id": "script-1", "enabled": true, "configuration": {}, "metadata": {"name": ""}}),
            "metadata.name must be between 1 and 32 characters",
        ),
    ];
    let before = backend.calls().len();
    for (arguments, message) in cases {
        let outcome = execute_tool(&backend, CREATE_BEHAVIOR_INSTANCE_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
    }
    for arguments in [
        json!({"id": "instance-1"}),
        json!({"id": "instance-1", "configuration": "bad"}),
    ] {
        let outcome = execute_tool(&backend, UPDATE_BEHAVIOR_INSTANCE_TOOL, &arguments);
        assert_eq!(outcome.error_category(), Some("validation"));
    }
    assert_eq!(backend.calls().len(), before);
}

#[test]
fn scene_write_tools_validate_and_call_backend() {
    let backend = FakeBackend::new();
    let create = scene_create_value();
    let outcome = execute_tool(&backend, CREATE_SCENE_TOOL, &create);
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("scene-new"));
    assert_eq!(success["result"]["resource_type"], json!("scene"));
    assert_eq!(success["result"]["state"], create);
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::CreateScene {
            request: create.clone(),
        }]
    );
    let outcome = execute_tool(&backend, DELETE_SCENE_TOOL, &json!({"id": "scene-1"}));
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("scene-1"));
    assert_eq!(success["result"]["resource_type"], json!("scene"));

    let bad_cases: Vec<(Value, &str)> = vec![
        (
            json!({"group": {"rid": "room-1", "rtype": "room"}, "actions": []}),
            "missing required argument: metadata",
        ),
        (
            json!({"metadata": {"name": "Evening"}, "group": {"rid": "room-1", "rtype": "light"}, "actions": []}),
            "scene group rtype must be room or zone",
        ),
        (
            json!({"metadata": {"name": "Evening"}, "group": {"rid": "room-1", "rtype": "room"}, "actions": [{"target": {"rid": "light-1", "rtype": "light"}, "action": {}}]}),
            "scene action must set at least one field",
        ),
        (
            json!({"metadata": {"name": "Evening"}, "group": {"rid": "room-1", "rtype": "room"}, "actions": [], "speed": 2.0}),
            "scene speed must be within 0 and 1",
        ),
        (
            json!({"metadata": {"name": "Evening"}, "group": {"rid": "room-1", "rtype": "room"}, "actions": [{"target": {"rid": "light-1", "rtype": "light"}, "action": {"dynamics": {"duration": 6000001}}}]}),
            "dynamics duration must be at most 6000000 ms",
        ),
    ];
    let before = backend.calls().len();
    for (arguments, message) in bad_cases {
        let outcome = execute_tool(&backend, CREATE_SCENE_TOOL, &arguments);
        assert_error(&outcome, "validation", message);
    }
    let outcome = execute_tool(&backend, DELETE_SCENE_TOOL, &json!({}));
    assert_eq!(outcome.error_category(), Some("validation"));
    assert_eq!(backend.calls().len(), before);
}

#[test]
fn scheduling_write_rejection_returns_rejected_result_and_diagnostics() {
    let mut backend = FakeBackend::new();
    let id = ResourceId::parse("smart-1").expect("smart scene id");
    backend.resource_write_result = Some(
        HueWriteResult::new(
            id,
            ResourceType::SmartScene,
            json!({"transition_duration": 1000}),
            false,
            json!({"transition_duration": 300000}),
            vec!["bad schedule".to_owned()],
        )
        .with_status_reason(WriteStatus::Rejected, WriteReason::Rejected)
        .with_states(
            json!({"transition_duration": 300000}),
            json!({"transition_duration": 1000}),
            json!({"transition_duration": 300000}),
            Vec::new(),
        ),
    );
    let outcome = execute_tool(
        &backend,
        UPDATE_SMART_SCENE_TOOL,
        &json!({"id": "smart-1", "transition_duration": 1000}),
    );
    assert!(outcome.is_error());
    assert_eq!(outcome.error_category(), Some("rejected"));
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "rejected",
                "message": "write rejected for smart_scene smart-1",
                "results": [{
                    "resource_id": "smart-1",
                    "resource_type": "smart_scene",
                    "state": {"transition_duration": 1000},
                    "verified": false,
                    "status": "rejected",
                    "reason": "rejected",
                    "observed": {"transition_duration": 300000},
                    "pre_state": {"transition_duration": 300000},
                    "expected": {"transition_duration": 1000},
                    "post_state": {"transition_duration": 300000},
                    "changed_fields": [],
                    "affected_light_ids": [],
                    "skipped_light_ids": [],
                    "verification_attempts": [],
                    "diagnostics": ["bad schedule"]
                }],
                "diagnostics": ["bad schedule"]
            }
        })
    );

    let mut backend = FakeBackend::new();
    backend.resource_write_error = Some(HueError::rejected(
        "behavior instance create command was rejected by the bridge: bad config",
        vec!["bad config".to_owned()],
    ));
    let outcome = execute_tool(
        &backend,
        CREATE_BEHAVIOR_INSTANCE_TOOL,
        &behavior_create_value(),
    );
    assert!(outcome.is_error());
    assert_eq!(outcome.error_category(), Some("rejected"));
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "rejected",
                "message": "behavior instance create command was rejected by the bridge: bad config",
                "diagnostics": ["bad config"]
            }
        })
    );
}

struct ToolScheduleHost {
    now_ms: u64,
}

impl BridgeTimeSource for ToolScheduleHost {
    fn bridge_time(&self) -> Result<BridgeTime, HostError> {
        Ok(BridgeTime::new(self.now_ms, "Europe/Amsterdam"))
    }
}

impl TargetResolver for ToolScheduleHost {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
        let resolved = targets
            .iter()
            .map(|target| {
                let light_ids = match target.id() {
                    Some(id) => vec![id.to_owned()],
                    None => vec!["light-1".to_owned()],
                };
                ResolvedTarget::new(target.clone(), light_ids)
            })
            .collect();
        Ok(ResolvedTargets::new(resolved))
    }

    fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError> {
        let lights = light_ids
            .iter()
            .map(|id| {
                (
                    id.clone(),
                    json!({"on": {"on": true}, "dimming": {"brightness": 50.0}}),
                )
            })
            .collect();
        Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
    }
}

impl TransitionTracker for ToolScheduleHost {
    fn tracked_transition(&self, _light_id: &str) -> Result<Option<TrackedTransition>, HostError> {
        Ok(None)
    }
}

static NEXT_SCHEDULE_STORE: AtomicU64 = AtomicU64::new(0);

fn schedule_control(now_ms: u64) -> SchedulerControl {
    let path = std::env::temp_dir().join(format!(
        "hue-tools-schedule-{}-{}.json",
        std::process::id(),
        NEXT_SCHEDULE_STORE.fetch_add(1, Ordering::SeqCst)
    ));
    let store = SchedulerStore::new(path);
    let host = Arc::new(ToolScheduleHost { now_ms });
    let bridge_time: Arc<dyn BridgeTimeSource> = host.clone();
    let target_resolver: Arc<dyn TargetResolver> = host.clone();
    let transition_tracker: Arc<dyn TransitionTracker> = host;
    SchedulerControl::new(store, bridge_time, target_resolver, transition_tracker)
}

fn scheduler_backend(now_ms: u64) -> FakeBackend {
    let mut backend = FakeBackend::new();
    backend.scheduler = Some(schedule_control(now_ms));
    backend
}

fn visual_target(id: &str) -> Value {
    json!({"target": {"id": id}, "state": {"on": {"on": true}}})
}

#[test]
fn scheduled_write_tool_definitions_are_exposed() {
    let set_at = definition(HUE_SET_AT_TOOL);
    assert_eq!(
        set_at.description(),
        "Schedule a Hue state write for a future time, after a tracked transition, or after a predecessor job. Reuses hue_set target, state, and duration validation; set exactly one of run_at, delay_ms, after_transition_of, or after_job. Captures pre-state and returns job_id, trigger, and scheduled and expected times."
    );
    let parameters = set_at.parameters();
    let required: Vec<&str> = parameters["required"]
        .as_array()
        .expect("required array")
        .iter()
        .map(|item| item.as_str().expect("required string"))
        .collect();
    assert_eq!(required, vec!["targets", "request_id"]);
    let properties = parameters["properties"].as_object().expect("properties");
    let mut keys: Vec<&str> = properties.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "after_job",
            "after_transition_of",
            "delay_ms",
            "drift_tolerance",
            "duration",
            "include_off",
            "on_drift",
            "request_id",
            "run_at",
            "targets",
        ]
    );
    assert_eq!(
        parameters["oneOf"].as_array().expect("oneOf array").len(),
        4
    );
    assert_eq!(properties["targets"]["maxItems"], json!(MAX_SET_TARGETS));
    assert_eq!(
        properties["duration"]["maximum"],
        json!(MAX_TRANSITION_DURATION_MS)
    );
    assert_eq!(properties["delay_ms"]["maximum"], json!(86_400_000));
    assert_eq!(properties["on_drift"]["enum"], json!(["abort", "proceed"]));
    assert!(
        properties["include_off"]["description"]
            .as_str()
            .expect("description")
            .contains("defaults to false")
    );

    let list = definition(HUE_LIST_SCHEDULED_TOOL);
    assert_eq!(
        sorted_keys(list.parameters().get("properties").expect("list properties")),
        vec!["detail"]
    );
    assert_eq!(list.parameters().get("required"), None);

    let cancel = definition(HUE_CANCEL_SCHEDULED_TOOL);
    assert_eq!(
        cancel.parameters()["required"],
        json!(["job_id"])
    );
    assert_eq!(
        sorted_keys(
            cancel
                .parameters()
                .get("properties")
                .expect("cancel properties")
        ),
        vec!["job_id"]
    );
}

#[test]
fn hue_set_at_creates_scheduled_job_and_forwards_request_id() {
    let backend = scheduler_backend(1_000_000);
    let arguments = json!({
        "targets": [visual_target("light-1")],
        "duration": 4500,
        "delay_ms": 2000,
        "on_drift": "proceed",
        "include_off": true,
        "drift_tolerance": {"brightness": 5.0, "mirek": 10},
        "request_id": "req-create-1"
    });
    let value = assert_success(&execute_tool(&backend, HUE_SET_AT_TOOL, &arguments));
    let result = &value["result"];
    assert_eq!(result["created"], true);
    assert_eq!(result["job_id"], "job-000000000001");
    assert_eq!(result["request_id"], "req-create-1");
    assert_eq!(result["status"], "pending");
    assert_eq!(result["trigger"], json!({"type": "delay", "delay_ms": 2000}));
    assert_eq!(result["scheduled_at_ms"], 1_002_000);
    assert_eq!(result["expected_completion_at_ms"], 1_006_500);
    assert_eq!(
        result["expected_completion_at"],
        format_utc_ms(1_006_500)
    );
    assert_eq!(result["on_drift"], "proceed");
    assert_eq!(result["include_off"], true);
    assert_eq!(result["target_count"], 1);
    assert_eq!(
        result["pre_state"]["light-1"]["on"]["on"],
        true
    );
    assert_eq!(result["bridge_time_ms"], 1_000_000);
    assert_eq!(result["bridge_time_zone"], "Europe/Amsterdam");
    let calls = backend.calls();
    assert_eq!(calls.len(), 1);
    match &calls[0] {
        RecordedCall::CreateScheduled {
            request_id,
            trigger,
            on_drift,
            include_off,
            drift_tolerance,
            target_count,
        } => {
            assert_eq!(request_id, "req-create-1");
            assert_eq!(trigger, &Some(Trigger::Delay { delay_ms: 2000 }));
            assert_eq!(*on_drift, OnDrift::Proceed);
            assert!(*include_off);
            assert_eq!(*target_count, 1);
            let tolerance = drift_tolerance.as_ref().expect("drift tolerance");
            assert_eq!(tolerance.brightness(), Some(5.0));
            assert_eq!(tolerance.mirek(), Some(10));
            assert_eq!(tolerance.xy(), None);
        }
        other => panic!("unexpected call: {other:?}"),
    }
    let repeat = assert_success(&execute_tool(&backend, HUE_SET_AT_TOOL, &arguments));
    assert_eq!(repeat["result"]["created"], false);
    assert_eq!(repeat["result"]["job_id"], "job-000000000001");
}

#[test]
fn hue_set_at_accepts_run_at_trigger() {
    let backend = scheduler_backend(1_000_000);
    let run_at = format_utc_ms(1_001_000);
    let outcome = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "run_at": run_at,
            "request_id": "req-run-at"
        }),
    );
    let value = assert_success(&outcome);
    assert_eq!(
        value["result"]["trigger"],
        json!({"type": "run_at", "run_at_ms": 1_001_000})
    );
    assert_eq!(value["result"]["scheduled_at_ms"], 1_001_000);
    assert_eq!(value["result"]["expected_completion_at_ms"], 1_001_000);
    assert_eq!(value["result"]["on_drift"], "abort");
    assert_eq!(value["result"]["include_off"], false);
}

#[test]
fn hue_set_at_validates_trigger_targets_drift_and_request_id() {
    let backend = scheduler_backend(1_000_000);
    let missing_trigger = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({"targets": [visual_target("light-1")], "request_id": "req-missing"}),
    );
    assert_error(
        &missing_trigger,
        "validation",
        "must set exactly one of run_at, delay_ms, after_transition_of, or after_job",
    );

    let two_triggers = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "after_job": "job-000000000001",
            "request_id": "req-two"
        }),
    );
    assert_error(
        &two_triggers,
        "validation",
        "must set exactly one of run_at, delay_ms, after_transition_of, or after_job",
    );

    let missing_request_id = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({"targets": [visual_target("light-1")], "delay_ms": 1000}),
    );
    assert_error(
        &missing_request_id,
        "validation",
        "missing required argument: request_id",
    );

    let bad_run_at = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "run_at": "not-a-timestamp",
            "request_id": "req-bad-time"
        }),
    );
    let value = outcome_json(&bad_run_at);
    assert_eq!(value["error"]["category"], "validation");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("timestamp")
    );

    let bad_delay = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": "soon",
            "request_id": "req-bad-delay"
        }),
    );
    assert_error(
        &bad_delay,
        "validation",
        "argument delay_ms must be a non-negative integer",
    );

    let empty_targets = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [],
            "delay_ms": 1000,
            "request_id": "req-empty"
        }),
    );
    assert_error(
        &empty_targets,
        "validation",
        "targets must contain at least one target",
    );

    let many: Vec<Value> = (0..=MAX_SET_TARGETS)
        .map(|index| visual_target(&format!("light-{index}")))
        .collect();
    let too_many = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": many,
            "delay_ms": 1000,
            "request_id": "req-many"
        }),
    );
    assert_error(
        &too_many,
        "validation",
        "targets must contain at most 32 targets",
    );

    let duplicate = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1"), visual_target("light-1")],
            "delay_ms": 1000,
            "request_id": "req-dup"
        }),
    );
    assert_error(
        &duplicate,
        "validation",
        "duplicate target: targets.1.target",
    );

    let bad_drift = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "on_drift": "ignore",
            "request_id": "req-drift"
        }),
    );
    assert_error(
        &bad_drift,
        "validation",
        "argument on_drift must be one of: abort, proceed",
    );

    let empty_tolerance = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "drift_tolerance": {},
            "request_id": "req-tolerance"
        }),
    );
    let value = outcome_json(&empty_tolerance);
    assert_eq!(value["error"]["category"], "validation");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("at least one tolerance value")
    );

    let unknown_argument = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "request_id": "req-unknown",
            "until": "later"
        }),
    );
    assert_error(
        &unknown_argument,
        "validation",
        "unknown argument: until",
    );

    let unknown_predecessor = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "after_job": "job-000000000001",
            "request_id": "req-anchor-job"
        }),
    );
    let value = outcome_json(&unknown_predecessor);
    assert_eq!(value["error"]["category"], "validation");
    assert_eq!(value["error"]["request_id"], "req-anchor-job");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("was not found")
    );

    let untracked_transition = execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "after_transition_of": ["light-1"],
            "request_id": "req-anchor-transition"
        }),
    );
    let value = outcome_json(&untracked_transition);
    assert_eq!(value["error"]["category"], "validation");
    assert_eq!(value["error"]["request_id"], "req-anchor-transition");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("tracked transition")
    );
}

#[test]
fn hue_list_scheduled_returns_compact_and_detail_views() {
    let backend = scheduler_backend(1_000_000);
    let _ = assert_success(&execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "request_id": "req-list-1"
        }),
    ));
    let _ = assert_success(&execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-2")],
            "delay_ms": 2000,
            "request_id": "req-list-2"
        }),
    ));
    let compact = assert_success(&execute_tool(&backend, HUE_LIST_SCHEDULED_TOOL, &json!({})));
    let result = &compact["result"];
    assert_eq!(result["detail"], false);
    assert_eq!(result["bridge_time_ms"], 1_000_000);
    assert_eq!(result["bridge_time_zone"], "Europe/Amsterdam");
    let jobs = result["jobs"].as_array().expect("jobs array");
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[0]["job_id"], "job-000000000001");
    assert_eq!(jobs[1]["job_id"], "job-000000000002");
    assert!(jobs[0].get("write_spec").is_none());
    assert!(jobs[0].get("pre_state").is_none());

    let detailed = assert_success(&execute_tool(
        &backend,
        HUE_LIST_SCHEDULED_TOOL,
        &json!({"detail": true}),
    ));
    let detailed_result = &detailed["result"];
    assert_eq!(detailed_result["detail"], true);
    let detailed_job = &detailed_result["jobs"][0];
    assert_eq!(detailed_job["request_id"], "req-list-1");
    assert_eq!(
        detailed_job["pre_state"]["light-1"]["on"]["on"],
        true
    );
    assert_eq!(
        detailed_job["write_spec"]["targets"][0]["target"]["id"],
        "light-1"
    );
    assert_eq!(
        detailed_job["expected_completion_at_ms"],
        1_001_000
    );
    let calls = backend.calls();
    assert!(matches!(
        calls.last(),
        Some(RecordedCall::ListScheduled { detail: true })
    ));
}

#[test]
fn scheduled_tool_output_omits_job_origin_metadata() {
    let backend = scheduler_backend(1_000_000);
    let created_from_tool = assert_success(&execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "request_id": "req-tool-create"
        }),
    ));
    let tool_text = created_from_tool.to_string();
    assert!(!tool_text.contains("origin"));
    assert!(!tool_text.contains("session_id"));

    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(50.0).expect("dimming state"));
    let write_spec = WriteSpec::new(vec![
        TargetWriteSpec::new(TargetSpec::from_id("light-1", None).expect("target"), state)
            .expect("target write"),
    ])
    .expect("write spec");
    let request = CreateScheduledRequest::new(
        "req-direct-create",
        TriggerSelection::new().delay(2000),
        write_spec,
    )
    .with_origin(ScheduledJobOrigin::new("ses_hidden_origin").expect("origin"));
    let created = backend
        .scheduler
        .as_ref()
        .expect("scheduler configured")
        .create(request)
        .expect("create with origin");
    assert!(!serde_json::to_string(&created).expect("created json").contains("ses_hidden_origin"));

    let compact = assert_success(&execute_tool(&backend, HUE_LIST_SCHEDULED_TOOL, &json!({})));
    let detail = assert_success(&execute_tool(
        &backend,
        HUE_LIST_SCHEDULED_TOOL,
        &json!({"detail": true}),
    ));
    for outcome in [compact, detail] {
        let text = outcome.to_string();
        assert!(!text.contains("origin"));
        assert!(!text.contains("session_id"));
        assert!(!text.contains("ses_hidden_origin"));
    }
}

#[test]
fn hue_cancel_scheduled_cancels_job_and_reports_missing_and_terminal_jobs() {
    let backend = scheduler_backend(1_000_000);
    let _ = assert_success(&execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-1")],
            "delay_ms": 1000,
            "request_id": "req-cancel-1"
        }),
    ));
    let _ = assert_success(&execute_tool(
        &backend,
        HUE_SET_AT_TOOL,
        &json!({
            "targets": [visual_target("light-2")],
            "delay_ms": 2000,
            "request_id": "req-cancel-2"
        }),
    ));
    let cancel = assert_success(&execute_tool(
        &backend,
        HUE_CANCEL_SCHEDULED_TOOL,
        &json!({"job_id": "job-000000000002"}),
    ));
    let result = &cancel["result"];
    assert_eq!(result["job_id"], "job-000000000002");
    assert_eq!(
        result["cancelled_job_ids"],
        json!(["job-000000000002"])
    );
    assert_eq!(result["cascade_cancelled_ids"], json!([]));
    assert_eq!(result["cancelled_jobs"][0]["job_id"], "job-000000000002");
    assert_eq!(result["cancelled_jobs"][0]["status"], "cancelled");
    assert_eq!(result["bridge_time_ms"], 1_000_000);
    assert_eq!(result["bridge_time_zone"], "Europe/Amsterdam");

    let listed = assert_success(&execute_tool(&backend, HUE_LIST_SCHEDULED_TOOL, &json!({})));
    assert_eq!(listed["result"]["jobs"][1]["status"], "cancelled");

    let again = execute_tool(
        &backend,
        HUE_CANCEL_SCHEDULED_TOOL,
        &json!({"job_id": "job-000000000002"}),
    );
    let value = outcome_json(&again);
    assert_eq!(value["error"]["category"], "not_pending");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("cannot be cancelled")
    );

    let missing = execute_tool(
        &backend,
        HUE_CANCEL_SCHEDULED_TOOL,
        &json!({"job_id": "job-missing"}),
    );
    let value = outcome_json(&missing);
    assert_eq!(value["error"]["category"], "not_found");
    assert!(
        value["error"]["message"]
            .as_str()
            .expect("message")
            .contains("job-missing")
    );

    let missing_id = execute_tool(&backend, HUE_CANCEL_SCHEDULED_TOOL, &json!({}));
    assert_error(
        &missing_id,
        "validation",
        "missing required argument: job_id",
    );
}


fn assert_error_contains(outcome: &ToolOutcome, category: &str, needle: &str) {
    assert!(
        outcome.is_error(),
        "expected error outcome, got {}",
        outcome.content()
    );
    let value = outcome_json(outcome);
    assert_eq!(value["error"]["category"], json!(category));
    let message = value["error"]["message"].as_str().expect("message");
    assert!(
        message.contains(needle),
        "expected message containing {needle:?}, got {message:?}"
    );
}

fn group_member_child(rid: &str, rtype: &str) -> ResourceIdentifier {
    serde_json::from_value(json!({"rid": rid, "rtype": rtype})).expect("resource identifier")
}

#[test]
fn group_lifecycle_schemas_require_strict_arguments() {
    let create = definition(CREATE_GROUP_TOOL).parameters().clone();
    assert_eq!(create["type"], "object");
    assert_eq!(create["additionalProperties"], false);
    assert_eq!(create["required"], json!(["kind", "metadata"]));
    assert_eq!(
        sorted_keys(&create["properties"]),
        sorted(&[
            "kind",
            "metadata",
            "add",
            "allow_room_reassign",
            "request_id",
            "verify",
        ])
    );
    assert_eq!(
        create["properties"]["kind"]["enum"],
        json!(["room", "zone"])
    );
    let metadata = &create["properties"]["metadata"];
    assert_eq!(metadata["type"], "object");
    assert_eq!(metadata["additionalProperties"], false);
    assert_eq!(metadata["required"], json!(["name", "archetype"]));
    assert_eq!(
        sorted_keys(&metadata["properties"]),
        sorted(&["name", "archetype", "appdata", "image"])
    );
    let archetypes: Vec<&str> = RoomArchetype::ALL
        .iter()
        .map(|archetype| archetype.as_str())
        .collect();
    assert_eq!(
        metadata["properties"]["archetype"]["enum"],
        json!(archetypes)
    );
    assert_eq!(metadata["properties"]["name"]["maxLength"], json!(32));
    assert_eq!(
        metadata["properties"]["image"]["required"],
        json!(["rid", "rtype"])
    );
    let add = &create["properties"]["add"];
    assert_eq!(add["type"], "array");
    assert_eq!(add["maxItems"], json!(64));
    let member = &add["items"];
    assert_eq!(member["type"], "object");
    assert_eq!(member["additionalProperties"], false);
    assert_eq!(member["required"], json!(["kind"]));
    assert_eq!(member["properties"]["kind"]["enum"], json!(["light", "device"]));
    assert_eq!(member["oneOf"], json!([{"required": ["id"]}, {"required": ["name"]}]));
    assert_eq!(
        create["properties"]["allow_room_reassign"]["type"],
        "boolean"
    );
    assert!(create["properties"].get("verify").is_some());
    assert!(create["properties"].get("request_id").is_some());

    let update = definition(UPDATE_GROUP_TOOL).parameters().clone();
    assert_eq!(update["additionalProperties"], false);
    assert_eq!(update["required"], json!(["group", "metadata"]));
    assert_eq!(
        sorted_keys(&update["properties"]),
        sorted(&["group", "metadata", "request_id", "verify"])
    );
    let update_metadata = &update["properties"]["metadata"];
    assert_eq!(update_metadata["type"], "object");
    assert_eq!(update_metadata["additionalProperties"], false);
    assert_eq!(update_metadata["minProperties"], json!(1));
    assert!(update_metadata.get("required").is_none());
    assert_eq!(
        sorted_keys(&update_metadata["properties"]),
        sorted(&["name", "archetype", "appdata", "image"])
    );
    let group = &update["properties"]["group"];
    assert_eq!(group["type"], "object");
    assert_eq!(group["additionalProperties"], false);
    assert_eq!(
        sorted_keys(&group["properties"]),
        sorted(&["id", "name", "kind"])
    );
    assert_eq!(group["properties"]["kind"]["enum"], json!(["room", "zone"]));
    assert_eq!(group["oneOf"], json!([{"required": ["id"]}, {"required": ["name"]}]));

    let delete = definition(DELETE_GROUP_TOOL).parameters().clone();
    assert_eq!(delete["additionalProperties"], false);
    assert_eq!(delete["required"], json!(["group"]));
    assert_eq!(
        sorted_keys(&delete["properties"]),
        sorted(&["group", "force", "request_id", "verify"])
    );
    assert_eq!(delete["properties"]["force"]["type"], "boolean");
    assert_eq!(
        delete["properties"]["group"]["oneOf"],
        json!([{"required": ["id"]}, {"required": ["name"]}])
    );
}

#[test]
fn group_create_tool_calls_backend_with_metadata_and_members() {
    let backend = FakeBackend::new();
    let metadata = json!({
        "name": "Living room",
        "archetype": "living_room",
        "appdata": "living",
        "image": {"rid": "image-1", "rtype": "image"},
    });
    let arguments = json!({
        "kind": "room",
        "metadata": metadata,
        "add": [
            {"id": "light-1", "kind": "light"},
            {"name": "Desk plug", "kind": "device"},
        ],
        "allow_room_reassign": true,
        "request_id": "req-create-group",
        "verify": false,
    });
    let outcome = execute_tool(&backend, CREATE_GROUP_TOOL, &arguments);
    let success = assert_success(&outcome);
    let result = &success["result"];
    assert_eq!(result["resource_id"], json!("group-new"));
    assert_eq!(result["resource_type"], json!("room"));
    assert_eq!(result["state"]["kind"], json!("room"));
    assert_eq!(result["state"]["metadata"], metadata);
    assert_eq!(result["verified"], json!(true));
    assert_eq!(result["status"], json!("applied_verified"));
    assert_eq!(result["reason"], json!("confirmed"));
    assert_eq!(result["request_id"], json!("req-create-group"));
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::CreateGroup {
            kind: "room",
            metadata: metadata.clone(),
            add: vec![
                "id:light:light-1".to_owned(),
                "name:device:Desk plug".to_owned(),
            ],
            allow_room_reassign: true,
        }]
    );
    assert!(!backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());

    let zone_metadata = json!({"name": "Garden zone", "archetype": "garden"});
    let outcome = execute_tool(
        &backend,
        CREATE_GROUP_TOOL,
        &json!({"kind": "zone", "metadata": zone_metadata}),
    );
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_type"], json!("zone"));
    assert_eq!(success["result"]["state"]["kind"], json!("zone"));
    assert_eq!(success["result"]["state"]["metadata"], zone_metadata);
    assert_eq!(
        backend.calls().last().cloned(),
        Some(RecordedCall::CreateGroup {
            kind: "zone",
            metadata: zone_metadata.clone(),
            add: Vec::new(),
            allow_room_reassign: false,
        })
    );
    assert!(backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());
}

#[test]
fn group_update_tool_resolves_selector_and_updates_metadata_only() {
    let backend = FakeBackend::new();
    let metadata = json!({
        "name": "Den",
        "archetype": "office",
        "appdata": "work",
        "image": {"rid": "image-2", "rtype": "image"},
    });
    let outcome = execute_tool(
        &backend,
        UPDATE_GROUP_TOOL,
        &json!({
            "group": {"name": "Living room", "kind": "room"},
            "metadata": metadata,
            "request_id": "req-update-group",
        }),
    );
    let success = assert_success(&outcome);
    let result = &success["result"];
    assert_eq!(result["resource_id"], json!("resolved-group"));
    assert_eq!(result["resource_type"], json!("room"));
    assert_eq!(result["state"]["kind"], json!("room"));
    assert_eq!(result["state"]["metadata"], metadata);
    assert_eq!(result["request_id"], json!("req-update-group"));
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::UpdateGroup {
            selector: "name:room:Living room".to_owned(),
            metadata: json!({"metadata": metadata}),
        }]
    );

    let outcome = execute_tool(
        &backend,
        UPDATE_GROUP_TOOL,
        &json!({
            "group": {"id": "zone-1", "kind": "zone"},
            "metadata": {"name": "Backyard"},
        }),
    );
    let success = assert_success(&outcome);
    assert_eq!(success["result"]["resource_id"], json!("zone-1"));
    assert_eq!(success["result"]["resource_type"], json!("zone"));
    assert_eq!(success["result"]["state"]["kind"], json!("zone"));
    assert_eq!(
        success["result"]["state"]["metadata"],
        json!({"name": "Backyard"})
    );
    assert_eq!(
        backend.calls().last().cloned(),
        Some(RecordedCall::UpdateGroup {
            selector: "id:zone:zone-1".to_owned(),
            metadata: json!({"metadata": {"name": "Backyard"}}),
        })
    );
}

#[test]
fn group_delete_tool_passes_force_and_echoes_errors() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        DELETE_GROUP_TOOL,
        &json!({
            "group": {"id": "room-1", "kind": "room"},
            "force": true,
            "request_id": "req-delete-group",
            "verify": false,
        }),
    );
    let success = assert_success(&outcome);
    let result = &success["result"];
    assert_eq!(result["resource_id"], json!("room-1"));
    assert_eq!(result["resource_type"], json!("room"));
    assert_eq!(result["state"]["kind"], json!("room"));
    assert_eq!(result["state"]["detached_children"], json!([]));
    assert_eq!(result["verified"], json!(true));
    assert_eq!(result["request_id"], json!("req-delete-group"));
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::DeleteGroup {
            selector: "id:room:room-1".to_owned(),
            force: true,
        }]
    );
    assert!(!backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());

    let outcome = execute_tool(
        &backend,
        DELETE_GROUP_TOOL,
        &json!({"group": {"name": "Garden zone", "kind": "zone"}}),
    );
    assert_success(&outcome);
    assert_eq!(
        backend.calls().last().cloned(),
        Some(RecordedCall::DeleteGroup {
            selector: "name:zone:Garden zone".to_owned(),
            force: false,
        })
    );

    let mut failing = FakeBackend::new();
    failing.group_write_error = Some(
        HueError::rejected("bridge rejected group delete", vec!["room: busy".to_owned()]),
    );
    let outcome = execute_tool(
        &failing,
        DELETE_GROUP_TOOL,
        &json!({
            "group": {"id": "room-1"},
            "request_id": "req-delete-error",
        }),
    );
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "rejected",
                "message": "bridge rejected group delete",
                "diagnostics": ["room: busy"],
                "request_id": "req-delete-error",
            }
        })
    );
}

#[test]
fn group_lifecycle_results_report_detached_children_and_grouped_light() {
    let mut backend = FakeBackend::new();
    let state = GroupWriteState::new(GroupKind::Zone)
        .with_children(vec![group_member_child("light-1", "light")])
        .with_detached_children(vec![group_member_child("light-2", "light")])
        .with_grouped_light_id(ResourceId::parse("grouped-1").expect("resource id"));
    assert_eq!(state.kind(), GroupKind::Zone);
    assert_eq!(state.children().expect("children").len(), 1);
    assert_eq!(
        state.detached_children().expect("detached").len(),
        1
    );
    assert_eq!(
        state.grouped_light_id().expect("grouped").as_str(),
        "grouped-1"
    );
    backend.group_write_state = Some(state);
    let outcome = execute_tool(
        &backend,
        DELETE_GROUP_TOOL,
        &json!({"group": {"id": "zone-1", "kind": "zone"}}),
    );
    let success = assert_success(&outcome);
    let value = &success["result"]["state"];
    assert_eq!(
        value["children"],
        json!([{"rid": "light-1", "rtype": "light"}])
    );
    assert_eq!(
        value["detached_children"],
        json!([{"rid": "light-2", "rtype": "light"}])
    );
    assert_eq!(value["grouped_light_id"], json!("grouped-1"));
}

#[test]
fn group_lifecycle_validation_rejects_invalid_arguments_without_backend_calls() {
    let cases: Vec<(&str, Value, &str)> = vec![
        (CREATE_GROUP_TOOL, json!("room"), "arguments must be a JSON object"),
        (
            CREATE_GROUP_TOOL,
            json!({"metadata": {"name": "Room", "archetype": "living_room"}}),
            "missing required argument: kind",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "light", "metadata": {"name": "Room", "archetype": "living_room"}}),
            "argument kind must be one of: room, zone",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": "secret"}),
            "argument metadata must be a JSON object",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room"}}),
            "metadata.archetype is required when creating a group",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "", "archetype": "living_room"}}),
            "metadata.name must be between 1 and 32 characters",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "spaceship"}}),
            "metadata.archetype must be a supported CLIP room archetype",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room", "owner": "me"}}),
            "unknown argument: metadata.owner",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room", "image": {"rid": "bad id", "rtype": "image"}}}),
            "invalid argument metadata.image.rid",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "zone", "metadata": {"name": "Zone", "archetype": "garden"}, "add": [{"id": "device-1", "kind": "device"}]}),
            "argument add.0.kind must be light for zone members",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room"}, "add": [{"id": "light-1", "kind": "light"}, {"id": "light-1", "kind": "light"}]}),
            "duplicate member: add.1",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room"}, "add": [{"id": "light-1"}]}),
            "missing required argument: add.0.kind",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room"}, "add": [{"id": "light-1", "kind": "light", "owner": "me"}]}),
            "unknown argument: add.0.owner",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room"}, "allow_room_reassign": "yes"}),
            "argument allow_room_reassign must be a boolean",
        ),
        (
            CREATE_GROUP_TOOL,
            json!({"kind": "room", "metadata": {"name": "Room", "archetype": "living_room"}, "unknown": true}),
            "unknown argument: unknown",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}, "metadata": {}}),
            "group update metadata must set at least one field",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}, "metadata": {"name": ""}}),
            "metadata.name must be between 1 and 32 characters",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"metadata": {"name": "Den"}}),
            "missing required argument: group",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}}),
            "missing required argument: metadata",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1", "name": "Living"}, "metadata": {"name": "Den"}}),
            "argument group must set exactly one of id or name",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"kind": "room"}, "metadata": {"name": "Den"}}),
            "argument group must set exactly one of id or name",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1", "kind": "light"}, "metadata": {"name": "Den"}}),
            "argument group.kind must be one of: room, zone",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "bad id"}, "metadata": {"name": "Den"}}),
            "invalid argument group.id",
        ),
        (
            UPDATE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}, "metadata": {"name": "Den"}, "add": []}),
            "unknown argument: add",
        ),
        (
            DELETE_GROUP_TOOL,
            json!({"group": {"kind": "room"}}),
            "argument group must set exactly one of id or name",
        ),
        (
            DELETE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}, "force": "yes"}),
            "argument force must be a boolean",
        ),
        (
            DELETE_GROUP_TOOL,
            json!({"group": {"id": "room-1"}, "request_id": "bad id"}),
            "argument request_id must be 1 to 128 characters",
        ),
        (
            DELETE_GROUP_TOOL,
            json!({}),
            "missing required argument: group",
        ),
    ];
    for (tool, arguments, needle) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, tool, &arguments);
        assert_error_contains(&outcome, "validation", needle);
        assert!(
            backend.calls().is_empty(),
            "backend called for invalid {tool} arguments: {arguments}"
        );
    }
    let backend = FakeBackend::new();
    let wide_add: Vec<Value> = (0..65)
        .map(|index| json!({"id": format!("light-{index}"), "kind": "light"}))
        .collect();
    let outcome = execute_tool(
        &backend,
        CREATE_GROUP_TOOL,
        &json!({
            "kind": "room",
            "metadata": {"name": "Room", "archetype": "living_room"},
            "add": wide_add,
        }),
    );
    assert_error_contains(&outcome, "validation", "argument add allows at most 64 members");
    assert!(backend.calls().is_empty());
}

#[test]
fn group_selectors_and_member_selectors_expose_parts() {
    let group = GroupSelector::from_name("Living Room", Some(GroupKind::Room));
    assert_eq!(group.kind(), Some(GroupKind::Room));
    assert_eq!(group.name(), Some("Living Room"));
    assert!(group.id().is_none());
    let group_id = ResourceId::parse("room-1").expect("resource id");
    let group = GroupSelector::from_id(group_id.clone(), None);
    assert_eq!(group.kind(), None);
    assert_eq!(group.id(), Some(&group_id));
    assert!(group.name().is_none());

    let member_id = ResourceId::parse("device-1").expect("resource id");
    let member = GroupMemberSelector::from_id(member_id.clone(), GroupMemberKind::Device);
    assert_eq!(member.kind(), GroupMemberKind::Device);
    assert_eq!(member.kind().as_str(), "device");
    assert_eq!(member.id(), Some(&member_id));
    assert!(member.name().is_none());
    let member = GroupMemberSelector::from_name("Desk", GroupMemberKind::Light);
    assert_eq!(member.kind(), GroupMemberKind::Light);
    assert_eq!(member.kind().as_str(), "light");
    assert_eq!(member.name(), Some("Desk"));
    assert!(member.id().is_none());
}

#[test]
fn group_delete_dependents_error_lists_counts_and_ids() {
    let group_id = ResourceId::parse("room-1").expect("resource id");
    let scenes = vec![
        ResourceId::parse("scene-1").expect("resource id"),
        ResourceId::parse("scene-2").expect("resource id"),
    ];
    let behavior_instances = vec![ResourceId::parse("behavior-1").expect("resource id")];
    let error = group_delete_dependents_error(
        GroupKind::Room,
        &group_id,
        &scenes,
        &[],
        &behavior_instances,
    );
    assert_eq!(error.category(), libhue::ErrorCategory::Validation);
    let context = error.context();
    assert!(context.contains("cannot delete room room-1 without force"));
    assert!(context.contains("2 scene(s) [scene-1, scene-2]"));
    assert!(context.contains("0 smart scene(s) [none]"));
    assert!(context.contains("1 behavior instance(s) [behavior-1]"));
    assert!(context.contains("set force true to delete anyway"));
    assert!(error.diagnostics().is_empty());
}


#[test]
fn group_membership_schema_requires_strict_targets() {
    let parameters = definition(SET_GROUP_MEMBERS_TOOL).parameters().clone();
    assert_eq!(parameters["type"], "object");
    assert_eq!(parameters["additionalProperties"], false);
    assert_eq!(parameters["required"], json!(["targets"]));
    assert_eq!(
        sorted_keys(&parameters["properties"]),
        sorted(&["targets", "request_id", "verify"])
    );
    let targets = &parameters["properties"]["targets"];
    assert_eq!(targets["type"], "array");
    assert_eq!(targets["minItems"], json!(1));
    assert_eq!(targets["maxItems"], json!(32));
    let item = &targets["items"];
    assert_eq!(item["type"], "object");
    assert_eq!(item["additionalProperties"], false);
    assert_eq!(item["required"], json!(["group"]));
    assert_eq!(
        sorted_keys(&item["properties"]),
        sorted(&[
            "group",
            "add",
            "remove",
            "allow_empty",
            "allow_room_reassign",
        ])
    );
    let group = &item["properties"]["group"];
    assert_eq!(group["additionalProperties"], false);
    assert_eq!(
        group["oneOf"],
        json!([{"required": ["id"]}, {"required": ["name"]}])
    );
    assert_eq!(group["properties"]["kind"]["enum"], json!(["room", "zone"]));
    for field in ["add", "remove"] {
        let array = &item["properties"][field];
        assert_eq!(array["type"], "array");
        assert_eq!(array["maxItems"], json!(64));
        let member = &array["items"];
        assert_eq!(member["type"], "object");
        assert_eq!(member["additionalProperties"], false);
        assert_eq!(member["required"], json!(["kind"]));
        assert_eq!(
            member["properties"]["kind"]["enum"],
            json!(["light", "device"])
        );
        assert_eq!(
            member["oneOf"],
            json!([{"required": ["id"]}, {"required": ["name"]}])
        );
    }
    assert_eq!(item["properties"]["allow_empty"]["type"], "boolean");
    assert_eq!(item["properties"]["allow_room_reassign"]["type"], "boolean");
    assert!(parameters["properties"].get("request_id").is_some());
    assert!(parameters["properties"].get("verify").is_some());
}

#[test]
fn group_membership_tool_forwards_multiple_targets_deltas_and_flags() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        SET_GROUP_MEMBERS_TOOL,
        &json!({
            "targets": [
                {
                    "group": {"id": "room-1", "kind": "room"},
                    "add": [
                        {"id": "light-1", "kind": "light"},
                        {"name": "Desk plug", "kind": "device"},
                    ],
                    "remove": [{"name": "Ceiling", "kind": "light"}],
                    "allow_room_reassign": true,
                },
                {
                    "group": {"name": "Garden zone", "kind": "zone"},
                    "add": [{"id": "garden-light", "kind": "light"}],
                    "remove": [{"id": "old-light", "kind": "light"}],
                    "allow_empty": true,
                },
            ],
            "request_id": "req-members",
            "verify": false,
        }),
    );
    let success = assert_success(&outcome);
    let result = &success["result"];
    assert_eq!(result["request_id"], json!("req-members"));
    assert_eq!(result["verified"], json!(true));
    assert_eq!(result["status"], json!("applied_verified"));
    let entries = result["results"].as_array().expect("results array");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0]["resource_id"], json!("room-1"));
    assert_eq!(entries[0]["resource_type"], json!("room"));
    assert_eq!(entries[0]["state"]["kind"], json!("room"));
    assert_eq!(entries[0]["state"]["changed"], json!(true));
    assert_eq!(entries[1]["resource_id"], json!("resolved-group"));
    assert_eq!(entries[1]["resource_type"], json!("zone"));
    assert_eq!(entries[1]["state"]["kind"], json!("zone"));
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::SetGroupMembers {
            targets: vec![
                RecordedMembershipTarget {
                    group: "id:room:room-1".to_owned(),
                    add: vec![
                        "id:light:light-1".to_owned(),
                        "name:device:Desk plug".to_owned(),
                    ],
                    remove: vec!["name:light:Ceiling".to_owned()],
                    allow_empty: false,
                    allow_room_reassign: true,
                },
                RecordedMembershipTarget {
                    group: "name:zone:Garden zone".to_owned(),
                    add: vec!["id:light:garden-light".to_owned()],
                    remove: vec!["id:light:old-light".to_owned()],
                    allow_empty: true,
                    allow_room_reassign: false,
                },
            ],
        }]
    );
    assert!(!backend
        .last_verification
        .lock()
        .expect("verification lock")
        .expect("set")
        .is_enabled());
}

#[test]
fn group_membership_accepts_device_selector_when_group_kind_is_unresolved() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        SET_GROUP_MEMBERS_TOOL,
        &json!({
            "targets": [
                {"group": {"id": "group-1"}, "add": [{"id": "device-1", "kind": "device"}]},
            ],
        }),
    );
    assert_success(&outcome);
    assert_eq!(
        backend.calls(),
        vec![RecordedCall::SetGroupMembers {
            targets: vec![RecordedMembershipTarget {
                group: "id:group-1".to_owned(),
                add: vec!["id:device:device-1".to_owned()],
                remove: Vec::new(),
                allow_empty: false,
                allow_room_reassign: false,
            }],
        }]
    );
}

#[test]
fn group_membership_noop_result_serializes_unchanged_no_change() {
    assert_eq!(WriteStatus::Unchanged.as_str(), "unchanged");
    assert!(!WriteStatus::Unchanged.is_failure());
    assert_eq!(WriteStatus::Unchanged.failure_category(), None);
    assert_eq!(
        serde_json::to_value(WriteStatus::Unchanged).expect("status json"),
        json!("unchanged")
    );
    assert_eq!(WriteReason::NoChange.as_str(), "no_change");
    assert_eq!(
        serde_json::to_value(WriteReason::NoChange).expect("reason json"),
        json!("no_change")
    );

    let mut backend = FakeBackend::new();
    let state = GroupMembershipWriteState::new(GroupKind::Room);
    let observed = serde_json::to_value(&state).expect("membership state json");
    let result = HueWriteResult::new(
        ResourceId::parse("room-1").expect("resource id"),
        ResourceType::Room,
        state,
        true,
        observed,
        Vec::new(),
    )
    .with_status_reason(WriteStatus::Unchanged, WriteReason::NoChange);
    backend.group_membership_results = Some(vec![result]);
    let outcome = execute_tool(
        &backend,
        SET_GROUP_MEMBERS_TOOL,
        &json!({
            "targets": [
                {"group": {"id": "room-1", "kind": "room"}, "add": [{"id": "light-1", "kind": "light"}]},
            ],
            "request_id": "req-noop",
        }),
    );
    let success = assert_success(&outcome);
    let result = &success["result"];
    assert_eq!(result["verified"], json!(true));
    assert_eq!(result["status"], json!("unchanged"));
    assert_eq!(result["request_id"], json!("req-noop"));
    let entry = &result["results"][0];
    assert_eq!(entry["status"], json!("unchanged"));
    assert_eq!(entry["reason"], json!("no_change"));
    assert_eq!(entry["state"]["changed"], json!(false));
    assert_eq!(entry["state"]["added_light_ids"], json!([]));
    assert_eq!(entry["state"]["removed_light_ids"], json!([]));
    assert_eq!(entry["state"]["affected_light_ids"], json!([]));
    assert_eq!(entry["state"]["device_ids"], json!([]));
    assert_eq!(entry["state"]["affected_scene_ids"], json!([]));
    assert_eq!(entry["state"]["affected_smart_scene_ids"], json!([]));
    assert_eq!(entry["state"]["affected_behavior_instance_ids"], json!([]));
    assert_eq!(entry["state"]["prior_room_ids"], json!([]));
    assert!(entry["state"].get("grouped_light_id").is_none());
    assert_eq!(entry["verification_attempts"], json!([]));
}

#[test]
fn group_membership_state_reports_deltas_devices_and_affected_resources() {
    let id = |value: &str| ResourceId::parse(value).expect("resource id");
    let state = GroupMembershipWriteState::new(GroupKind::Room)
        .with_changed(true)
        .with_light_ids(
            vec![id("light-1")],
            vec![id("light-2")],
            vec![id("light-1"), id("light-2")],
        )
        .with_device_ids(vec![id("device-1")])
        .with_affected_resources(
            vec![id("scene-1")],
            vec![id("smart-1")],
            vec![id("behavior-1")],
        )
        .with_prior_room_ids(vec![id("room-2")])
        .with_grouped_light(Some(id("grouped-1")), true);
    assert_eq!(state.kind(), GroupKind::Room);
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[id("light-1")]);
    assert_eq!(state.removed_light_ids(), &[id("light-2")]);
    assert_eq!(state.affected_light_ids(), &[id("light-1"), id("light-2")]);
    assert_eq!(state.device_ids(), &[id("device-1")]);
    assert_eq!(state.affected_scene_ids(), &[id("scene-1")]);
    assert_eq!(state.affected_smart_scene_ids(), &[id("smart-1")]);
    assert_eq!(state.affected_behavior_instance_ids(), &[id("behavior-1")]);
    assert_eq!(state.prior_room_ids(), &[id("room-2")]);
    assert_eq!(state.grouped_light_id(), Some(&id("grouped-1")));
    assert_eq!(state.grouped_light_present(), Some(true));
    let value = serde_json::to_value(&state).expect("state json");
    assert_eq!(value["kind"], json!("room"));
    assert_eq!(value["changed"], json!(true));
    assert_eq!(value["added_light_ids"], json!(["light-1"]));
    assert_eq!(value["removed_light_ids"], json!(["light-2"]));
    assert_eq!(value["affected_light_ids"], json!(["light-1", "light-2"]));
    assert_eq!(value["device_ids"], json!(["device-1"]));
    assert_eq!(value["affected_scene_ids"], json!(["scene-1"]));
    assert_eq!(value["affected_smart_scene_ids"], json!(["smart-1"]));
    assert_eq!(
        value["affected_behavior_instance_ids"],
        json!(["behavior-1"])
    );
    assert_eq!(value["prior_room_ids"], json!(["room-2"]));
    assert_eq!(value["grouped_light_id"], json!("grouped-1"));
    assert_eq!(value["grouped_light_present"], json!(true));

    let no_grouped = GroupMembershipWriteState::new(GroupKind::Zone);
    assert_eq!(no_grouped.grouped_light_id(), None);
    assert_eq!(no_grouped.grouped_light_present(), None);
    let value = serde_json::to_value(&no_grouped).expect("state json");
    assert!(value.get("grouped_light_id").is_none());
    assert!(value.get("grouped_light_present").is_none());
}

#[test]
fn group_membership_tool_maps_backend_and_target_errors_to_envelopes() {
    let mut failing = FakeBackend::new();
    failing.group_write_error = Some(HueError::validation(
        "unknown member selector: targets.0.add.0",
    ));
    let outcome = execute_tool(
        &failing,
        SET_GROUP_MEMBERS_TOOL,
        &json!({
            "targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}]}],
            "request_id": "req-member-error",
        }),
    );
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": false,
            "error": {
                "category": "validation",
                "message": "unknown member selector: targets.0.add.0",
                "request_id": "req-member-error",
            }
        })
    );

    let mut rejected = FakeBackend::new();
    let rejected_state = GroupMembershipWriteState::new(GroupKind::Room).with_changed(true);
    let observed = serde_json::to_value(&rejected_state).expect("membership state json");
    let rejected_result = HueWriteResult::new(
        ResourceId::parse("room-1").expect("resource id"),
        ResourceType::Room,
        rejected_state,
        false,
        observed,
        vec!["bridge rejected children".to_owned()],
    )
    .with_status_reason(WriteStatus::Rejected, WriteReason::Rejected);
    let ok_state = GroupMembershipWriteState::new(GroupKind::Room).with_changed(true);
    let ok_observed = serde_json::to_value(&ok_state).expect("membership state json");
    let ok_result = HueWriteResult::new(
        ResourceId::parse("room-2").expect("resource id"),
        ResourceType::Room,
        ok_state,
        true,
        ok_observed,
        Vec::new(),
    );
    rejected.group_membership_results = Some(vec![rejected_result, ok_result]);
    let outcome = execute_tool(
        &rejected,
        SET_GROUP_MEMBERS_TOOL,
        &json!({
            "targets": [
                {"group": {"id": "room-1", "kind": "room"}, "add": [{"id": "light-1", "kind": "light"}]},
                {"group": {"id": "room-2", "kind": "room"}, "remove": [{"id": "light-2", "kind": "light"}]},
            ],
            "request_id": "req-rejected",
        }),
    );
    assert!(outcome.is_error());
    let value = outcome_json(&outcome);
    assert_eq!(value["error"]["category"], json!("rejected"));
    assert_eq!(
        value["error"]["message"],
        json!("hue_set_group_members write failed for 1 of 2 targets: write rejected")
    );
    assert_eq!(value["error"]["diagnostics"], json!(["bridge rejected children"]));
    assert_eq!(value["error"]["request_id"], json!("req-rejected"));
    let results = value["error"]["results"].as_array().expect("results");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0]["status"], json!("rejected"));
    assert_eq!(results[0]["reason"], json!("rejected"));
    assert_eq!(results[0]["verified"], json!(false));
    assert_eq!(results[1]["status"], json!("applied_verified"));
}

#[test]
fn group_membership_validation_rejects_invalid_arguments_without_backend_calls() {
    let cases: Vec<(Value, &str)> = vec![
        (json!("room"), "arguments must be a JSON object"),
        (json!({}), "missing required argument: targets"),
        (json!({"targets": "room"}), "argument targets must be an array"),
        (json!({"targets": []}), "targets must contain at least one target"),
        (json!({"targets": ["room"]}), "argument targets.0 must be a JSON object"),
        (
            json!({"targets": [{"add": [{"id": "light-1", "kind": "light"}]}]}),
            "missing required argument: targets.0.group",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}], "mode": "replace"}]}),
            "unknown argument: targets.0.mode",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1", "name": "Living"}, "add": [{"id": "light-1", "kind": "light"}]}]}),
            "argument targets.0.group must set exactly one of id or name",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1", "kind": "light"}, "add": [{"id": "light-1", "kind": "light"}]}]}),
            "argument targets.0.group.kind must be one of: room, zone",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": "light-1"}]}),
            "argument targets.0.add must be an array",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}], "remove": "light-2"}]}),
            "argument targets.0.remove must be an array",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1"}]}]}),
            "missing required argument: targets.0.add.0.kind",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "room"}]}]}),
            "argument targets.0.add.0.kind must be one of: light, device",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "name": "Desk", "kind": "light"}]}]}),
            "argument targets.0.add.0 must set exactly one of id or name",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light", "owner": "me"}]}]}),
            "unknown argument: targets.0.add.0.owner",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "bad id", "kind": "light"}]}]}),
            "invalid argument targets.0.add.0.id",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}, {"id": "light-1", "kind": "light"}]}]}),
            "duplicate member: targets.0.add.1",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "remove": [{"name": "Desk", "kind": "light"}, {"name": "desk", "kind": "light"}]}]}),
            "duplicate member: targets.0.remove.1",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}], "remove": [{"id": "light-1", "kind": "light"}]}]}),
            "member selector targets.0.remove.0 cannot also be added",
        ),
        (
            json!({"targets": [{"group": {"id": "zone-1", "kind": "zone"}, "add": [{"id": "device-1", "kind": "device"}]}]}),
            "argument targets.0.add.0.kind must be light for zone members",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}}]}),
            "argument targets.0 must add or remove at least one member",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [], "remove": []}]}),
            "argument targets.0 must add or remove at least one member",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}], "allow_empty": "yes"}]}),
            "argument targets.0.allow_empty must be a boolean",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}], "allow_room_reassign": "yes"}]}),
            "argument targets.0.allow_room_reassign must be a boolean",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}]}], "mode": "replace"}),
            "unknown argument: mode",
        ),
        (
            json!({"targets": [{"group": {"id": "room-1"}, "add": [{"id": "light-1", "kind": "light"}]}], "request_id": "bad id"}),
            "argument request_id must be 1 to 128 characters",
        ),
        (
            json!({"targets": [
                {"group": {"name": "Living Room"}, "add": [{"id": "light-1", "kind": "light"}]},
                {"group": {"name": "living room"}, "remove": [{"id": "light-2", "kind": "light"}]},
            ]}),
            "duplicate target: targets.1",
        ),
    ];
    for (arguments, needle) in cases {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, SET_GROUP_MEMBERS_TOOL, &arguments);
        assert_error_contains(&outcome, "validation", needle);
        assert!(
            backend.calls().is_empty(),
            "backend called for invalid membership arguments: {arguments}"
        );
    }
    let backend = FakeBackend::new();
    let too_many_targets: Vec<Value> = (0..33)
        .map(|index| {
            json!({
                "group": {"id": format!("room-{index}")},
                "add": [{"id": format!("light-{index}"), "kind": "light"}],
            })
        })
        .collect();
    let outcome = execute_tool(
        &backend,
        SET_GROUP_MEMBERS_TOOL,
        &json!({"targets": too_many_targets}),
    );
    assert_error_contains(&outcome, "validation", "targets must contain at most 32 targets");
    assert!(backend.calls().is_empty());
    let wide_add: Vec<Value> = (0..65)
        .map(|index| json!({"id": format!("light-{index}"), "kind": "light"}))
        .collect();
    let outcome = execute_tool(
        &backend,
        SET_GROUP_MEMBERS_TOOL,
        &json!({"targets": [{"group": {"id": "room-1"}, "add": wide_add}]}),
    );
    assert_error_contains(
        &outcome,
        "validation",
        "argument targets.0.add allows at most 64 members",
    );
    assert!(backend.calls().is_empty());
}
