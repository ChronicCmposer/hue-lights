use std::collections::BTreeMap;
use std::sync::Mutex;

use hue_scheduler::{
    CancelScheduledRequest, CancelScheduledResult, ControlError, CreateScheduledRequest,
    CreateScheduledResult, HostError, ListScheduledRequest, ListScheduledResult,
};
use hue_tools::{
    BRIDGE_INFO_TOOL, GET_BEHAVIOR_INSTANCE_TOOL, GET_BEHAVIOR_SCRIPT_TOOL, GET_GROUP_TOOL,
    GET_LIGHT_TOOL, GET_RESOURCE_TOOL, GET_SMART_SCENE_TOOL, LIST_BEHAVIOR_INSTANCES_TOOL,
    LIST_BEHAVIOR_SCRIPTS_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL, LIST_RESOURCES_TOOL,
    LIST_SCENES_TOOL, LIST_SMART_SCENES_TOOL, BrightnessAdjustment, Freshness, HueBackend,
    HueReadResult, HueReadSource, HueResult, HueWriteResult, SceneRecallResult, TargetSelector,
    TargetWrite, TargetWriteResult, ToolDefinition, ToolOutcome, TransitionTiming, execute_tool,
    execute_tool_json, tool_definitions,
};
use libhue::{
    BehaviorInstanceResource, BehaviorScriptResource, BridgeResource, DiagnosticResourceType,
    EventResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MAX_RESOURCE_ID_LEN, MAX_TRANSITION_DURATION_MS, ResourceId, SceneRecall, SceneResource,
    SmartSceneResource,
};
use serde_json::{Value, json};

const DEFAULT_AS_OF: &str = "2026-12-27T00:00:00.000Z";

struct FakeBackend {
    bridge: HueResult<BridgeResource>,
    lights: HueResult<Vec<LightResource>>,
    light: HueResult<LightResource>,
    groups: HueResult<Vec<GroupView>>,
    group: HueResult<GroupView>,
    scenes: HueResult<Vec<SceneResource>>,
    smart_scenes: HueResult<Vec<SmartSceneResource>>,
    smart_scene: HueResult<SmartSceneResource>,
    behavior_scripts: HueResult<Vec<BehaviorScriptResource>>,
    behavior_script: HueResult<BehaviorScriptResource>,
    behavior_instances: HueResult<Vec<BehaviorInstanceResource>>,
    behavior_instance: HueResult<BehaviorInstanceResource>,
    resources: HueResult<Vec<EventResource>>,
    resource: HueResult<EventResource>,
    source: HueReadSource,
    as_of: String,
    freshness: BTreeMap<String, Freshness>,
    transitions: BTreeMap<String, TransitionTiming>,
    last_fresh: Mutex<Option<(bool, Option<u64>)>>,
    calls: Mutex<Vec<String>>,
}

impl FakeBackend {
    fn new() -> Self {
        Self {
            bridge: Ok(sample_bridge()),
            lights: Ok(vec![sample_light("light-1"), sample_light("light-2")]),
            light: Ok(sample_light("light-1")),
            groups: Ok(vec![sample_group("room-1", "room")]),
            group: Ok(sample_group("room-1", "room")),
            scenes: Ok(vec![sample_scene("scene-1")]),
            smart_scenes: Ok(vec![sample_smart_scene("smart-1")]),
            smart_scene: Ok(sample_smart_scene("smart-1")),
            behavior_scripts: Ok(vec![sample_behavior_script("script-1")]),
            behavior_script: Ok(sample_behavior_script("script-1")),
            behavior_instances: Ok(vec![sample_behavior_instance("instance-1")]),
            behavior_instance: Ok(sample_behavior_instance("instance-1")),
            resources: Ok(vec![
                sample_device("device-1"),
                sample_device_power("power-1"),
                sample_zigbee_discovery("disc-1"),
            ]),
            resource: Ok(sample_device("device-1")),
            source: HueReadSource::Cache,
            as_of: DEFAULT_AS_OF.to_owned(),
            freshness: BTreeMap::new(),
            transitions: BTreeMap::new(),
            last_fresh: Mutex::new(None),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("calls lock").push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }

    fn read<T>(&self, value: HueResult<T>) -> HueResult<HueReadResult<T>> {
        value.map(|value| {
            HueReadResult::new(value, self.source, self.as_of.clone())
                .with_freshness(self.freshness.clone())
                .with_transitions(self.transitions.clone())
        })
    }
}

impl HueBackend for FakeBackend {
    fn bridge_info(&self) -> HueResult<HueReadResult<BridgeResource>> {
        self.record("bridge_info");
        self.read(self.bridge.clone())
    }

    fn list_lights(&self) -> HueResult<HueReadResult<Vec<LightResource>>> {
        self.record("list_lights");
        self.read(self.lights.clone())
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<HueReadResult<LightResource>> {
        self.record(format!("get_light:{}", id.as_str()));
        self.read(self.light.clone())
    }

    fn bridge_info_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BridgeResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.bridge_info()
    }

    fn list_lights_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<LightResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_lights()
    }

    fn list_groups_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<GroupView>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_groups()
    }

    fn list_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_scenes()
    }

    fn get_light_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<LightResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_light(id)
    }

    fn get_group_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<GroupView>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_group(id)
    }

    fn list_groups(&self) -> HueResult<HueReadResult<Vec<GroupView>>> {
        self.record("list_groups");
        self.read(self.groups.clone())
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<HueReadResult<GroupView>> {
        self.record(format!("get_group:{}", id.as_str()));
        self.read(self.group.clone())
    }

    fn list_scenes(&self) -> HueResult<HueReadResult<Vec<SceneResource>>> {
        self.record("list_scenes");
        self.read(self.scenes.clone())
    }

    fn list_smart_scenes(&self) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        self.record("list_smart_scenes");
        self.read(self.smart_scenes.clone())
    }

    fn list_smart_scenes_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<SmartSceneResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_smart_scenes()
    }

    fn get_smart_scene(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        self.record(format!("get_smart_scene:{}", id.as_str()));
        self.read(self.smart_scene.clone())
    }

    fn get_smart_scene_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<SmartSceneResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_smart_scene(id)
    }

    fn list_behavior_scripts(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        self.record("list_behavior_scripts");
        self.read(self.behavior_scripts.clone())
    }

    fn list_behavior_scripts_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorScriptResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_behavior_scripts()
    }

    fn get_behavior_script(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        self.record(format!("get_behavior_script:{}", id.as_str()));
        self.read(self.behavior_script.clone())
    }

    fn get_behavior_script_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorScriptResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_behavior_script(id)
    }

    fn list_behavior_instances(
        &self,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        self.record("list_behavior_instances");
        self.read(self.behavior_instances.clone())
    }

    fn list_behavior_instances_fresh(
        &self,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<BehaviorInstanceResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_behavior_instances()
    }

    fn get_behavior_instance(
        &self,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        self.record(format!("get_behavior_instance:{}", id.as_str()));
        self.read(self.behavior_instance.clone())
    }

    fn get_behavior_instance_fresh(
        &self,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<BehaviorInstanceResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_behavior_instance(id)
    }

    fn list_resources(
        &self,
        resource_type: DiagnosticResourceType,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        self.record(format!("list_resources:{}", resource_type.as_str()));
        let value = match &self.resources {
            Ok(resources) => Ok(resources
                .iter()
                .filter(|resource| resource.resource_type() == resource_type.as_str())
                .cloned()
                .collect()),
            Err(error) => Err(error.clone()),
        };
        self.read(value)
    }

    fn list_resources_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<Vec<EventResource>>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.list_resources(resource_type)
    }

    fn get_resource(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
    ) -> HueResult<HueReadResult<EventResource>> {
        self.record(format!(
            "get_resource:{}:{}",
            resource_type.as_str(),
            id.as_str()
        ));
        self.read(self.resource.clone())
    }

    fn get_resource_fresh(
        &self,
        resource_type: DiagnosticResourceType,
        id: &ResourceId,
        fresh: bool,
        max_age_ms: Option<u64>,
    ) -> HueResult<HueReadResult<EventResource>> {
        *self.last_fresh.lock().expect("fresh lock") = Some((fresh, max_age_ms));
        self.get_resource(resource_type, id)
    }

    fn set_light(
        &self,
        id: &ResourceId,
        _state: &LightState,
    ) -> HueResult<HueWriteResult<LightState>> {
        self.record(format!("set_light:{}", id.as_str()));
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn set_group(
        &self,
        grouped_light_id: &ResourceId,
        _state: &GroupedLightState,
    ) -> HueResult<HueWriteResult<GroupedLightState>> {
        self.record(format!("set_group:{}", grouped_light_id.as_str()));
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn set_targets(&self, _targets: &[TargetWrite]) -> HueResult<Vec<TargetWriteResult>> {
        self.record("set_targets");
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn adjust_brightness(
        &self,
        _targets: &[TargetSelector],
        _adjustment: BrightnessAdjustment,
        _duration: u32,
        _include_off: bool,
    ) -> HueResult<Vec<TargetWriteResult>> {
        self.record("adjust_brightness");
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        _recall: &SceneRecall,
    ) -> HueResult<SceneRecallResult> {
        self.record(format!("recall_scene:{}", scene_id.as_str()));
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn create_smart_scene(
        &self,
        _request: &libhue::SmartSceneCreate,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn update_smart_scene(
        &self,
        _id: &ResourceId,
        _request: &libhue::SmartSceneUpdate,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn delete_smart_scene(
        &self,
        _id: &ResourceId,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn create_behavior_instance(
        &self,
        _request: &libhue::BehaviorInstanceCreate,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn update_behavior_instance(
        &self,
        _id: &ResourceId,
        _request: &libhue::BehaviorInstanceUpdate,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn delete_behavior_instance(
        &self,
        _id: &ResourceId,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn create_scene(
        &self,
        _request: &libhue::SceneCreate,
    ) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn delete_scene(&self, _id: &ResourceId) -> HueResult<hue_tools::ResourceWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn create_group(
        &self,
        _request: &hue_tools::GroupCreateRequest,
    ) -> HueResult<hue_tools::GroupWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn update_group(
        &self,
        _selector: &hue_tools::GroupSelector,
        _request: &libhue::GroupUpdate,
    ) -> HueResult<hue_tools::GroupWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn delete_group(
        &self,
        _selector: &hue_tools::GroupSelector,
        _force: bool,
    ) -> HueResult<hue_tools::GroupWriteResult> {
        Err(HueError::validation(
            "mutation tools are not implemented in this phase",
        ))
    }

    fn create_scheduled(
        &self,
        _request: &CreateScheduledRequest,
    ) -> Result<CreateScheduledResult, ControlError> {
        Err(ControlError::Host(HostError::new(
            "scheduler tools are not implemented in this phase",
        )))
    }

    fn list_scheduled(
        &self,
        _request: &ListScheduledRequest,
    ) -> Result<ListScheduledResult, ControlError> {
        Err(ControlError::Host(HostError::new(
            "scheduler tools are not implemented in this phase",
        )))
    }

    fn cancel_scheduled(
        &self,
        _request: &CancelScheduledRequest,
    ) -> Result<CancelScheduledResult, ControlError> {
        Err(ControlError::Host(HostError::new(
            "scheduler tools are not implemented in this phase",
        )))
    }
}

fn sample_bridge() -> BridgeResource {
    serde_json::from_value(json!({
        "id": "bridge-1",
        "type": "bridge",
        "id_v1": "/bridge/1",
        "owner": {"rid": "device-0", "rtype": "device"},
        "bridge_id": "001788fffe123456",
        "time_zone": {"time_zone": "UTC"}
    }))
    .expect("bridge fixture")
}

fn light_fixture(id: &str, on: bool, extra: Value) -> LightResource {
    let mut value = json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": format!("Light {id}"), "archetype": "desk_lamp"},
        "on": {"on": on},
    });
    if let Value::Object(extra) = extra {
        if let Value::Object(map) = &mut value {
            for (key, item) in extra {
                map.insert(key, item);
            }
        }
    }
    serde_json::from_value(value).expect("light fixture")
}

fn full_light_json(light: &LightResource) -> Value {
    let mut value = serde_json::to_value(light).expect("light json");
    if let Some(mode) = light.color_mode() {
        value["color_mode"] = json!(mode);
    }
    value
}

fn sample_light(id: &str) -> LightResource {
    light_fixture(
        id,
        true,
        json!({
            "dimming": {"brightness": 42.5, "min_dim_level": 1.0},
            "color_temperature": {
                "mirek": 300,
                "mirek_valid": true,
                "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
            },
            "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
        }),
    )
}

fn group_fixture(id: &str, kind: &str, grouped_light: Option<Value>) -> GroupView {
    let mut value = json!({
        "id": id,
        "kind": kind,
        "name": format!("Group {id}"),
        "archetype": "living_room",
        "child_light_ids": ["light-1", "light-2"],
    });
    if let Some(grouped_light) = grouped_light {
        value["grouped_light"] = grouped_light;
    }
    serde_json::from_value(value).expect("group fixture")
}

fn sample_group(id: &str, kind: &str) -> GroupView {
    group_fixture(
        id,
        kind,
        Some(json!({
            "id": "grouped-1",
            "type": "grouped_light",
            "owner": {"rid": id, "rtype": kind},
            "on": {"on": true},
            "dimming": {"brightness": 75.0}
        })),
    )
}

fn sample_scene(id: &str) -> SceneResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "scene",
        "id_v1": "/scenes/1",
        "actions": [],
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": format!("Scene {id}"), "archetype": "alternate"},
        "speed": 0.5,
        "auto_dynamic": false,
        "status": {"active": "inactive"}
    }))
    .expect("scene fixture")
}

fn sample_smart_scene(id: &str) -> SmartSceneResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "smart_scene",
        "id_v1": "/smart_scenes/1",
        "metadata": {"name": format!("Smart {id}")},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 30}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 300000,
        "state": "active",
        "active_timeslot": {"timeslot_id": 1, "weekday": "monday"}
    }))
    .expect("smart scene fixture")
}

fn sample_behavior_script(id: &str) -> BehaviorScriptResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "behavior_script",
        "id_v1": "/behavior_scripts/1",
        "metadata": {"name": "Slow ramp", "category": "automation"},
        "description": "Fades lights slowly",
        "version": "1.0.0",
        "configuration_schema": {
            "type": "object",
            "properties": {"duration": {"type": "integer"}},
            "required": ["duration"],
            "additionalProperties": false
        },
        "state_schema": {"type": "object"},
        "trigger_schema": {"type": "object"}
    }))
    .expect("behavior script fixture")
}

fn sample_behavior_instance(id: &str) -> BehaviorInstanceResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "behavior_instance",
        "id_v1": "/behavior_instances/1",
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"duration": 60000},
        "metadata": {"name": "Ramp instance"},
        "state": {"status": "running"},
        "status": "running",
        "dependees": [{
            "target": {"rid": "light-1", "rtype": "light"},
            "level": "critical",
            "type": "ResourceDependee"
        }]
    }))
    .expect("behavior instance fixture")
}

fn sample_device(id: &str) -> EventResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "device",
        "id_v1": "/devices/1",
        "metadata": {"name": "Desk Lamp", "archetype": "desk_lamp"},
        "product_data": {
            "model_id": "LCT001",
            "product_name": "Hue color lamp",
            "manufacturer_name": "Signify"
        },
        "owner": {"rid": "bridge-1", "rtype": "bridge"}
    }))
    .expect("device fixture")
}

fn sample_device_power(id: &str) -> EventResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "device_power",
        "id_v1": "/devices/1/power",
        "owner": {"rid": "device-1", "rtype": "device"},
        "power_state": {"battery_level": 87.0, "battery_state": "normal"}
    }))
    .expect("device power fixture")
}

fn sample_zigbee_discovery(id: &str) -> EventResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "zigbee_device_discovery",
        "id_v1": "/discovery/1",
        "owner": {"rid": "bridge-1", "rtype": "bridge"},
        "status": "ready",
        "action": {"action_type_values": ["search"]}
    }))
    .expect("zigbee device discovery fixture")
}

const READ_TOOL_NAMES: [&str; 14] = [
    BRIDGE_INFO_TOOL,
    LIST_LIGHTS_TOOL,
    GET_LIGHT_TOOL,
    LIST_GROUPS_TOOL,
    GET_GROUP_TOOL,
    LIST_SCENES_TOOL,
    LIST_SMART_SCENES_TOOL,
    GET_SMART_SCENE_TOOL,
    LIST_BEHAVIOR_SCRIPTS_TOOL,
    GET_BEHAVIOR_SCRIPT_TOOL,
    LIST_BEHAVIOR_INSTANCES_TOOL,
    GET_BEHAVIOR_INSTANCE_TOOL,
    LIST_RESOURCES_TOOL,
    GET_RESOURCE_TOOL,
];

fn read_tool_definitions() -> Vec<ToolDefinition> {
    tool_definitions()
        .into_iter()
        .filter(|definition| READ_TOOL_NAMES.contains(&definition.name()))
        .collect()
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

fn assert_no_nulls(value: &Value) {
    match value {
        Value::Null => panic!("unexpected null value"),
        Value::Array(items) => {
            for item in items {
                assert_no_nulls(item);
            }
        }
        Value::Object(map) => {
            for (key, item) in map {
                assert!(!item.is_null(), "null field {key}");
                assert_no_nulls(item);
            }
        }
        _ => {}
    }
}

fn cache_result(payload: Value) -> Value {
    let mut result = payload.as_object().expect("payload object").clone();
    result.insert("source".to_owned(), json!("cache"));
    result.insert("as_of".to_owned(), json!(DEFAULT_AS_OF));
    json!({"ok": true, "result": Value::Object(result)})
}

fn compact_light_json(id: &str) -> Value {
    json!({
        "id": id,
        "name": format!("Light {id}"),
        "on": true,
        "brightness": 42.5,
        "min_dim_level": 1.0,
        "color": {"xy": {"x": 0.3, "y": 0.4}},
        "color_temperature": {"mirek": 300},
        "color_mode": "color_temperature"
    })
}

#[test]
fn tool_definitions_expose_fourteen_read_tool_contracts() {
    let definitions = read_tool_definitions();
    let names: Vec<&str> = definitions.iter().map(ToolDefinition::name).collect();
    assert_eq!(
        names,
        vec![
            BRIDGE_INFO_TOOL,
            LIST_LIGHTS_TOOL,
            GET_LIGHT_TOOL,
            LIST_GROUPS_TOOL,
            GET_GROUP_TOOL,
            LIST_SCENES_TOOL,
            LIST_SMART_SCENES_TOOL,
            GET_SMART_SCENE_TOOL,
            LIST_BEHAVIOR_SCRIPTS_TOOL,
            GET_BEHAVIOR_SCRIPT_TOOL,
            LIST_BEHAVIOR_INSTANCES_TOOL,
            GET_BEHAVIOR_INSTANCE_TOOL,
            LIST_RESOURCES_TOOL,
            GET_RESOURCE_TOOL,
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
fn tool_definitions_match_argument_requirements() {
    let definitions = read_tool_definitions();
    for definition in &definitions {
        let parameters = definition.parameters();
        let properties = parameters["properties"]
            .as_object()
            .expect("properties object");
        match definition.name() {
            BRIDGE_INFO_TOOL => {
                assert_eq!(properties.len(), 2);
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert_eq!(properties["max_age_ms"]["maximum"], json!(u32::MAX));
                assert!(parameters.get("required").is_none());
            }
            LIST_LIGHTS_TOOL => {
                assert_eq!(properties.len(), 5);
                assert_eq!(properties["on"]["type"], "boolean");
                assert_eq!(properties["detail"]["type"], "boolean");
                assert_eq!(properties["ids"]["type"], "array");
                assert_eq!(properties["ids"]["maxItems"], json!(64));
                assert_eq!(properties["ids"]["uniqueItems"], json!(true));
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert!(parameters.get("required").is_none());
            }
            LIST_GROUPS_TOOL
            | LIST_SCENES_TOOL
            | LIST_SMART_SCENES_TOOL
            | LIST_BEHAVIOR_SCRIPTS_TOOL
            | LIST_BEHAVIOR_INSTANCES_TOOL => {
                assert_eq!(properties.len(), 4);
                assert_eq!(properties["detail"]["type"], "boolean");
                assert_eq!(properties["ids"]["type"], "array");
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert!(parameters.get("required").is_none());
            }
            GET_LIGHT_TOOL
            | GET_GROUP_TOOL
            | GET_SMART_SCENE_TOOL
            | GET_BEHAVIOR_SCRIPT_TOOL
            | GET_BEHAVIOR_INSTANCE_TOOL => {
                assert_eq!(properties.len(), 3);
                let id = &properties["id"];
                assert_eq!(id["type"], "string");
                assert_eq!(id["minLength"], 1);
                assert_eq!(id["maxLength"], MAX_RESOURCE_ID_LEN);
                assert_eq!(id["pattern"], "^[A-Za-z0-9_-]+$");
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert_eq!(properties["max_age_ms"]["minimum"], json!(0));
                assert_eq!(properties["max_age_ms"]["maximum"], json!(u32::MAX));
                assert_eq!(parameters["required"], json!(["id"]));
            }
            LIST_RESOURCES_TOOL => {
                assert_eq!(properties.len(), 5);
                assert_eq!(
                    properties["type"]["enum"],
                    json!([
                        "device",
                        "zigbee_connectivity",
                        "zigbee_device_discovery",
                        "device_power",
                        "device_software_update",
                    ])
                );
                assert_eq!(properties["detail"]["type"], "boolean");
                assert_eq!(properties["ids"]["type"], "array");
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert_eq!(parameters["required"], json!(["type"]));
            }
            GET_RESOURCE_TOOL => {
                assert_eq!(properties.len(), 4);
                assert_eq!(
                    properties["type"]["enum"],
                    json!([
                        "device",
                        "zigbee_connectivity",
                        "zigbee_device_discovery",
                        "device_power",
                        "device_software_update",
                    ])
                );
                let id = &properties["id"];
                assert_eq!(id["type"], "string");
                assert_eq!(id["minLength"], 1);
                assert_eq!(id["maxLength"], MAX_RESOURCE_ID_LEN);
                assert_eq!(id["pattern"], "^[A-Za-z0-9_-]+$");
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert_eq!(parameters["required"], json!(["type", "id"]));
            }
            other => panic!("unexpected read tool: {other}"),
        }
    }
}

#[test]
fn read_tools_accept_empty_object_and_call_backend() {
    let backend = FakeBackend::new();
    for tool in [
        BRIDGE_INFO_TOOL,
        LIST_LIGHTS_TOOL,
        LIST_GROUPS_TOOL,
        LIST_SCENES_TOOL,
    ] {
        let outcome = execute_tool(&backend, tool, &json!({}));
        assert_success(&outcome);
    }
    assert_eq!(
        backend.calls(),
        vec!["bridge_info", "list_lights", "list_groups", "list_scenes"]
    );
}

#[test]
fn read_tools_reject_unknown_arguments_without_calling_backend() {
    for tool in [
        BRIDGE_INFO_TOOL,
        LIST_LIGHTS_TOOL,
        LIST_GROUPS_TOOL,
        LIST_SCENES_TOOL,
    ] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, tool, &json!({"name": "desk"}));
        assert_error(&outcome, "validation", "unknown argument: name");
        assert!(backend.calls().is_empty());
    }
    for tool in [LIST_LIGHTS_TOOL, LIST_GROUPS_TOOL, LIST_SCENES_TOOL] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(
            &backend,
            tool,
            &json!({"fresh_within_ms": 5000}),
        );
        assert_error(
            &outcome,
            "validation",
            "unknown argument: fresh_within_ms",
        );
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn list_argument_validation_rejects_invalid_types_without_calling_backend() {
    for value in [Value::Null, json!(1), json!("true"), json!([])] {
        for tool in [LIST_GROUPS_TOOL, LIST_SCENES_TOOL] {
            let backend = FakeBackend::new();
            let outcome = execute_tool(&backend, tool, &json!({"detail": value}));
            assert_error(
                &outcome,
                "validation",
                "argument detail must be a boolean",
            );
            assert!(backend.calls().is_empty());
        }
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({"detail": value}));
        assert_error(
            &outcome,
            "validation",
            "argument detail must be a boolean",
        );
        let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({"on": value}));
        assert_error(&outcome, "validation", "argument on must be a boolean");
        assert!(backend.calls().is_empty());
    }
    for tool in [LIST_GROUPS_TOOL, LIST_SCENES_TOOL] {
        let backend = FakeBackend::new();
        let outcome = execute_tool(&backend, tool, &json!({"on": true}));
        assert_error(&outcome, "validation", "unknown argument: on");
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn read_tools_reject_non_object_arguments() {
    for tool in [
        BRIDGE_INFO_TOOL,
        LIST_LIGHTS_TOOL,
        GET_LIGHT_TOOL,
        LIST_GROUPS_TOOL,
        GET_GROUP_TOOL,
        LIST_SCENES_TOOL,
    ] {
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
    }
}

#[test]
fn get_tools_require_string_id() {
    for tool in [GET_LIGHT_TOOL, GET_GROUP_TOOL] {
        let backend = FakeBackend::new();
        let missing = execute_tool(&backend, tool, &json!({}));
        assert_error(&missing, "validation", "missing required argument: id");
        for value in [
            Value::Null,
            json!(true),
            json!(7),
            json!(["id"]),
            json!({"id": "x"}),
        ] {
            let outcome = execute_tool(&backend, tool, &json!({"id": value}));
            assert_error(&outcome, "validation", "argument id must be a string");
        }
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn get_tools_reject_unknown_fields_and_invalid_ids() {
    for tool in [GET_LIGHT_TOOL, GET_GROUP_TOOL] {
        let backend = FakeBackend::new();
        let extra = execute_tool(&backend, tool, &json!({"id": "light-1", "extra": 1}));
        assert_error(&extra, "validation", "unknown argument: extra");
        let empty = execute_tool(&backend, tool, &json!({"id": ""}));
        assert_error(
            &empty,
            "validation",
            "invalid argument id: resource ID must not be empty",
        );
        let invalid_chars = execute_tool(&backend, tool, &json!({"id": "bad id"}));
        assert_error(
            &invalid_chars,
            "validation",
            "invalid argument id: resource ID contains invalid characters",
        );
        let too_long = "a".repeat(MAX_RESOURCE_ID_LEN + 1);
        let long = execute_tool(&backend, tool, &json!({"id": too_long}));
        assert_error(
            &long,
            "validation",
            &format!(
                "invalid argument id: resource ID must be at most {MAX_RESOURCE_ID_LEN} characters"
            ),
        );
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn invalid_id_errors_do_not_echo_argument_value() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, GET_LIGHT_TOOL, &json!({"id": "SECRET-VALUE!"}));
    assert_error(
        &outcome,
        "validation",
        "invalid argument id: resource ID contains invalid characters",
    );
    assert!(!outcome.content().contains("SECRET-VALUE"));
}

#[test]
fn bridge_info_returns_stable_success_envelope_with_freshness_metadata() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, BRIDGE_INFO_TOOL, &json!({}));
    let value = assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        cache_result(json!({
            "bridge": serde_json::to_value(sample_bridge()).expect("bridge json"),
            "capabilities": {"max_transition_ms": 6000000},
        }))
    );
    assert_eq!(value["result"]["capabilities"]["max_transition_ms"], MAX_TRANSITION_DURATION_MS);
}

#[test]
fn list_lights_returns_compact_rows_by_default() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({}));
    let value = assert_success(&outcome);
    assert_eq!(
        value,
        cache_result(json!({
            "lights": [compact_light_json("light-1"), compact_light_json("light-2")],
        }))
    );
    assert_no_nulls(&value);
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({"detail": false}))),
        value
    );
}

#[test]
fn list_lights_detail_returns_full_shape() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({"detail": true}));
    let value = assert_success(&outcome);
    let lights = vec![sample_light("light-1"), sample_light("light-2")];
    assert_eq!(
        value,
        cache_result(json!({
            "lights": [
                full_light_json(&lights[0]),
                full_light_json(&lights[1]),
            ],
        }))
    );
}

#[test]
fn list_tools_filter_by_ids_and_validate_id_lists() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(vec![sample_light("light-1"), sample_light("light-2")]);
    let lights = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"ids": ["light-2"]}),
    ));
    assert_eq!(lights["result"]["lights"].as_array().expect("rows").len(), 1);
    assert_eq!(lights["result"]["lights"][0]["id"], "light-2");
    let detailed = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"ids": ["light-1"], "detail": true}),
    ));
    assert_eq!(detailed["result"]["lights"].as_array().expect("rows").len(), 1);
    assert_eq!(detailed["result"]["lights"][0]["id"], "light-1");
    let groups = assert_success(&execute_tool(
        &backend,
        LIST_GROUPS_TOOL,
        &json!({"ids": ["room-1"]}),
    ));
    assert_eq!(groups["result"]["groups"].as_array().expect("rows").len(), 1);
    assert_eq!(groups["result"]["groups"][0]["id"], "room-1");
    let scenes = assert_success(&execute_tool(
        &backend,
        LIST_SCENES_TOOL,
        &json!({"ids": ["scene-1"]}),
    ));
    assert_eq!(scenes["result"]["scenes"].as_array().expect("rows").len(), 1);
    assert_eq!(scenes["result"]["scenes"][0]["id"], "scene-1");

    for bad in [
        json!({"ids": []}),
        json!({"ids": ["light-1", "light-1"]}),
        json!({"ids": ["bad id with spaces"]}),
        json!({"ids": "light-1"}),
        json!({"ids": ["light-1", 2]}),
        json!({"ids": ["light-unknown"]}),
    ] {
        let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &bad);
        assert_eq!(outcome.error_category(), Some("validation"));
        assert!(!outcome.content().contains("bad id with spaces"));
    }
}

#[test]
fn compact_and_detail_reads_surface_derived_transition_timing() {
    let mut backend = FakeBackend::new();
    backend.transitions.insert(
        "light-1".to_owned(),
        TransitionTiming::new(
            2000,
            "2026-12-27T00:00:00.000Z",
            "2026-12-27T00:00:02.000Z",
            1500,
        ),
    );
    let compact = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"ids": ["light-1"]}),
    ));
    let dynamics = &compact["result"]["lights"][0]["dynamics"];
    assert_eq!(dynamics["status"], "transitioning");
    assert_eq!(dynamics["duration_ms"], 2000);
    assert_eq!(dynamics["started_at"], "2026-12-27T00:00:00.000Z");
    assert_eq!(dynamics["ends_at"], "2026-12-27T00:00:02.000Z");
    assert_eq!(dynamics["remaining_ms"], 1500);

    let detail = assert_success(&execute_tool(
        &backend,
        GET_LIGHT_TOOL,
        &json!({"id": "light-1"}),
    ));
    let dynamics = &detail["result"]["light"]["dynamics"];
    assert_eq!(dynamics["status"], "transitioning");
    assert_eq!(dynamics["duration_ms"], 2000);
    assert_eq!(dynamics["started_at"], "2026-12-27T00:00:00.000Z");
    assert_eq!(dynamics["ends_at"], "2026-12-27T00:00:02.000Z");
    assert_eq!(dynamics["remaining_ms"], 1500);
}

#[test]
fn compact_group_reads_surface_derived_transition_timing_on_grouped_light() {
    let mut backend = FakeBackend::new();
    backend.transitions.insert(
        "room-1".to_owned(),
        TransitionTiming::new(
            1200,
            "2026-12-27T00:00:00.000Z",
            "2026-12-27T00:00:01.200Z",
            900,
        ),
    );
    let value = assert_success(&execute_tool(
        &backend,
        LIST_GROUPS_TOOL,
        &json!({}),
    ));
    let dynamics = &value["result"]["groups"][0]["dynamics"];
    assert_eq!(dynamics["status"], "transitioning");
    assert_eq!(dynamics["duration_ms"], 1200);
    assert_eq!(dynamics["remaining_ms"], 900);
}

#[test]
fn compact_group_rows_surface_dynamics_color_mode_and_min_dim_level() {
    let mut backend = FakeBackend::new();
    backend.groups = Ok(vec![group_fixture(
        "zone-ramp",
        "zone",
        Some(json!({
            "id": "grouped-ramp",
            "type": "grouped_light",
            "owner": {"rid": "zone-ramp", "rtype": "zone"},
            "on": {"on": true},
            "dimming": {"brightness": 33.0, "min_dim_level": 0.1},
            "color": {"xy": {"x": 0.3, "y": 0.4}},
            "color_temperature": {"mirek": 300, "mirek_valid": false},
            "dynamics": {"status": "transitioning", "duration": 1200}
        })),
    )]);
    let value = assert_success(&execute_tool(&backend, LIST_GROUPS_TOOL, &json!({})));
    let row = &value["result"]["groups"][0];
    assert_eq!(row["color_mode"], "xy");
    assert_eq!(row["min_dim_level"], 0.1);
    assert_eq!(
        row["dynamics"],
        json!({"status": "transitioning", "duration": 1200, "duration_ms": 1200})
    );
}

#[test]
fn compact_light_rows_surface_dynamics_color_mode_and_min_dim_level() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(vec![light_fixture(
        "light-ramp",
        true,
        json!({
            "dimming": {"brightness": 54.0, "min_dim_level": 0.07},
            "color": {"xy": {"x": 0.3, "y": 0.4}},
            "color_temperature": {"mirek": 300, "mirek_valid": false},
            "dynamics": {"status": "dynamic_palette", "speed": 0.5, "duration": 60000}
        }),
    )]);
    let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({}));
    let value = assert_success(&outcome);
    assert_eq!(value["result"]["lights"][0]["color_mode"], "xy");
    assert_eq!(value["result"]["lights"][0]["min_dim_level"], 0.07);
    assert_eq!(
        value["result"]["lights"][0]["dynamics"],
        json!({
            "status": "dynamic_palette",
            "speed": 0.5,
            "duration": 60000,
            "duration_ms": 60000
        })
    );
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"detail": true}),
    ));
    assert_eq!(
        detail["result"]["lights"][0]["dynamics"]["status"],
        "dynamic_palette"
    );
    assert_eq!(
        detail["result"]["lights"][0]["dynamics"]["speed"],
        0.5
    );
}

#[test]
fn list_lights_on_filter_selects_matching_lights() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(vec![
        light_fixture("light-on", true, json!({"dimming": {"brightness": 55.0}})),
        light_fixture("light-off", false, json!({"dimming": {"brightness": 10.0}})),
        light_fixture("light-min", false, json!({})),
    ]);

    let on_true = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"on": true}),
    ));
    let expected_on = json!([
        {"id": "light-on", "name": "Light light-on", "on": true, "brightness": 55.0}
    ]);
    assert_eq!(
        on_true,
        cache_result(json!({"lights": expected_on}))
    );

    let on_false = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"on": false}),
    ));
    let expected_off = json!([
        {"id": "light-off", "name": "Light light-off", "on": false, "brightness": 10.0},
        {"id": "light-min", "name": "Light light-min", "on": false}
    ]);
    assert_eq!(
        on_false,
        cache_result(json!({"lights": expected_off}))
    );
    assert_eq!(backend.calls(), vec!["list_lights", "list_lights"]);

    let all = assert_success(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({})));
    assert_eq!(all["result"]["lights"].as_array().expect("lights").len(), 3);

    let detailed_off = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"on": false, "detail": true}),
    ));
    let full_off = vec![
        light_fixture("light-off", false, json!({"dimming": {"brightness": 10.0}})),
        light_fixture("light-min", false, json!({})),
    ];
    assert_eq!(
        detailed_off,
        cache_result(json!({
            "lights": serde_json::to_value(&full_off).expect("lights json"),
        }))
    );
}

#[test]
fn compact_rows_omit_absent_optional_fields_without_nulls() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(vec![
        light_fixture("light-min", false, json!({})),
        light_fixture(
            "light-warm",
            true,
            json!({"color_temperature": {"mirek": 400}, "dimming": {"brightness": 12.0}}),
        ),
    ]);
    backend.groups = Ok(vec![
        group_fixture("room-empty", "room", None),
        group_fixture(
            "zone-on",
            "zone",
            Some(json!({
                "id": "grouped-2",
                "type": "grouped_light",
                "owner": {"rid": "zone-on", "rtype": "zone"},
                "on": {"on": false}
            })),
        ),
    ]);
    let lights = assert_success(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({})));
    assert_eq!(
        lights["result"]["lights"],
        json!([
            {"id": "light-min", "name": "Light light-min", "on": false},
            {
                "id": "light-warm",
                "name": "Light light-warm",
                "on": true,
                "brightness": 12.0,
                "color_temperature": {"mirek": 400},
                "color_mode": "color_temperature"
            }
        ])
    );
    assert_no_nulls(&lights);
    assert!(lights["result"]["lights"][0].get("brightness").is_none());
    assert!(lights["result"]["lights"][0].get("color").is_none());
    assert!(lights["result"]["lights"][0].get("color_temperature").is_none());

    let groups = assert_success(&execute_tool(&backend, LIST_GROUPS_TOOL, &json!({})));
    assert_eq!(
        groups["result"]["groups"],
        json!([
            {"id": "room-empty", "name": "Group room-empty", "kind": "room"},
            {
                "id": "zone-on",
                "name": "Group zone-on",
                "kind": "zone",
                "grouped_light_id": "grouped-2",
                "on": false
            }
        ])
    );
    assert_no_nulls(&groups);
    assert!(groups["result"]["groups"][0].get("grouped_light_id").is_none());
    assert!(groups["result"]["groups"][0].get("on").is_none());
    assert!(groups["result"]["groups"][0].get("brightness").is_none());
    assert!(groups["result"]["groups"][1].get("brightness").is_none());
}

#[test]
fn get_light_forwards_validated_id_and_returns_full_light_with_metadata() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, GET_LIGHT_TOOL, &json!({"id": "light-1"}));
    assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        cache_result(json!({
            "light": full_light_json(&sample_light("light-1")),
        }))
    );
    assert_eq!(backend.calls(), vec!["get_light:light-1"]);
}

#[test]
fn list_groups_returns_compact_rows_by_default() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_GROUPS_TOOL, &json!({}));
    let value = assert_success(&outcome);
    assert_eq!(
        value,
        cache_result(json!({
            "groups": [{
                "id": "room-1",
                "name": "Group room-1",
                "kind": "room",
                "grouped_light_id": "grouped-1",
                "on": true,
                "brightness": 75.0
            }],
        }))
    );
    assert_no_nulls(&value);
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_GROUPS_TOOL, &json!({"detail": false}))),
        value
    );
}

#[test]
fn list_groups_detail_returns_full_shape() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_GROUPS_TOOL, &json!({"detail": true}));
    let value = assert_success(&outcome);
    let groups = vec![sample_group("room-1", "room")];
    assert_eq!(
        value,
        cache_result(json!({
            "groups": serde_json::to_value(&groups).expect("groups json"),
        }))
    );
    let group = &value["result"]["groups"][0];
    assert_eq!(group["id"], "room-1");
    assert_eq!(group["kind"], "room");
    assert_eq!(group["name"], "Group room-1");
    assert_eq!(group["archetype"], "living_room");
    assert_eq!(group["child_light_ids"], json!(["light-1", "light-2"]));
    assert_eq!(group["grouped_light"]["id"], "grouped-1");
    assert_eq!(group["grouped_light"]["on"]["on"], true);
}

#[test]
fn get_group_forwards_validated_id_and_returns_group_with_metadata() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, GET_GROUP_TOOL, &json!({"id": "room-1"}));
    assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        cache_result(json!({
            "group": serde_json::to_value(sample_group("room-1", "room"))
                .expect("group json"),
        }))
    );
    assert_eq!(backend.calls(), vec!["get_group:room-1"]);
}

#[test]
fn list_scenes_returns_compact_rows_by_default() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_SCENES_TOOL, &json!({}));
    let value = assert_success(&outcome);
    assert_eq!(
        value,
        cache_result(json!({
            "scenes": [{
                "id": "scene-1",
                "name": "Scene scene-1",
                "group_id": "room-1"
            }],
        }))
    );
    assert_no_nulls(&value);
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_SCENES_TOOL, &json!({"detail": false}))),
        value
    );
}

#[test]
fn list_scenes_detail_returns_full_shape() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_SCENES_TOOL, &json!({"detail": true}));
    let value = assert_success(&outcome);
    let scenes = vec![sample_scene("scene-1")];
    assert_eq!(
        value,
        cache_result(json!({
            "scenes": serde_json::to_value(&scenes).expect("scenes json"),
        }))
    );
}

#[test]
fn list_tools_return_empty_arrays_with_freshness_metadata() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(Vec::new());
    backend.groups = Ok(Vec::new());
    backend.scenes = Ok(Vec::new());
    backend.smart_scenes = Ok(Vec::new());
    backend.behavior_scripts = Ok(Vec::new());
    backend.behavior_instances = Ok(Vec::new());
    backend.resources = Ok(Vec::new());
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({}))),
        cache_result(json!({"lights": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_GROUPS_TOOL, &json!({}))),
        cache_result(json!({"groups": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_SCENES_TOOL, &json!({}))),
        cache_result(json!({"scenes": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_SMART_SCENES_TOOL, &json!({}))),
        cache_result(json!({"smart_scenes": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_BEHAVIOR_SCRIPTS_TOOL, &json!({}))),
        cache_result(json!({"behavior_scripts": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_BEHAVIOR_INSTANCES_TOOL, &json!({}))),
        cache_result(json!({"behavior_instances": []}))
    );
    assert_eq!(
        outcome_json(&execute_tool(
            &backend,
            LIST_RESOURCES_TOOL,
            &json!({"type": "device"}),
        )),
        cache_result(json!({"resources": []}))
    );
}

#[test]
fn get_read_tools_forward_freshness_controls_and_reject_unknown_ones() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        GET_LIGHT_TOOL,
        &json!({"id": "light-1", "fresh": true, "max_age_ms": 1500}),
    );
    assert_success(&outcome);
    assert_eq!(
        *backend.last_fresh.lock().expect("fresh lock"),
        Some((true, Some(1500)))
    );
    let outcome = execute_tool(
        &backend,
        GET_GROUP_TOOL,
        &json!({"id": "room-1", "max_age_ms": 0}),
    );
    assert_success(&outcome);
    assert_eq!(
        *backend.last_fresh.lock().expect("fresh lock"),
        Some((false, Some(0)))
    );
    for (tool, args, expected) in [
        (
            BRIDGE_INFO_TOOL,
            json!({"fresh": true, "max_age_ms": 250}),
            (true, Some(250)),
        ),
        (
            LIST_LIGHTS_TOOL,
            json!({"fresh": true}),
            (true, None),
        ),
        (
            LIST_GROUPS_TOOL,
            json!({"max_age_ms": 500}),
            (false, Some(500)),
        ),
        (
            LIST_SCENES_TOOL,
            json!({"fresh": false}),
            (false, None),
        ),
        (
            LIST_SMART_SCENES_TOOL,
            json!({"fresh": true}),
            (true, None),
        ),
        (
            GET_SMART_SCENE_TOOL,
            json!({"id": "smart-1", "max_age_ms": 750}),
            (false, Some(750)),
        ),
        (
            LIST_BEHAVIOR_SCRIPTS_TOOL,
            json!({"fresh": true, "max_age_ms": 100}),
            (true, Some(100)),
        ),
        (
            GET_BEHAVIOR_SCRIPT_TOOL,
            json!({"id": "script-1", "fresh": false}),
            (false, None),
        ),
        (
            LIST_BEHAVIOR_INSTANCES_TOOL,
            json!({"max_age_ms": 0}),
            (false, Some(0)),
        ),
        (
            GET_BEHAVIOR_INSTANCE_TOOL,
            json!({"id": "instance-1", "fresh": true}),
            (true, None),
        ),
        (
            LIST_RESOURCES_TOOL,
            json!({"type": "device", "fresh": true, "max_age_ms": 250}),
            (true, Some(250)),
        ),
        (
            GET_RESOURCE_TOOL,
            json!({"type": "device", "id": "device-1", "fresh": false}),
            (false, None),
        ),
    ] {
        let outcome = execute_tool(&backend, tool, &args);
        assert_success(&outcome);
        assert_eq!(*backend.last_fresh.lock().expect("fresh lock"), Some(expected));
    }
    for bad in [
        json!({"id": "light-1", "fresh": "yes"}),
        json!({"id": "light-1", "max_age_ms": -1}),
        json!({"id": "light-1", "max_age_ms": 5000000000u64}),
        json!({"id": "light-1", "fresh_within_ms": 1000}),
    ] {
        let outcome = execute_tool(&backend, GET_LIGHT_TOOL, &bad);
        assert_eq!(outcome.error_category(), Some("validation"));
    }
}

#[test]
fn read_tools_report_live_source_and_as_of_metadata() {
    let mut backend = FakeBackend::new();
    backend.source = HueReadSource::Live;
    backend.as_of = "2026-12-27T01:02:03.004Z".to_owned();
    for (tool, arguments) in [
        (BRIDGE_INFO_TOOL, json!({})),
        (LIST_LIGHTS_TOOL, json!({})),
        (GET_LIGHT_TOOL, json!({"id": "light-1"})),
        (LIST_GROUPS_TOOL, json!({})),
        (GET_GROUP_TOOL, json!({"id": "room-1"})),
        (LIST_SCENES_TOOL, json!({})),
        (LIST_SMART_SCENES_TOOL, json!({})),
        (GET_SMART_SCENE_TOOL, json!({"id": "smart-1"})),
        (LIST_BEHAVIOR_SCRIPTS_TOOL, json!({})),
        (GET_BEHAVIOR_SCRIPT_TOOL, json!({"id": "script-1"})),
        (LIST_BEHAVIOR_INSTANCES_TOOL, json!({})),
        (GET_BEHAVIOR_INSTANCE_TOOL, json!({"id": "instance-1"})),
        (LIST_RESOURCES_TOOL, json!({"type": "device"})),
        (
            GET_RESOURCE_TOOL,
            json!({"type": "device", "id": "device-1"}),
        ),
    ] {
        let value = assert_success(&execute_tool(&backend, tool, &arguments));
        assert_eq!(value["result"]["source"], "live", "{tool}");
        assert_eq!(
            value["result"]["as_of"], "2026-12-27T01:02:03.004Z",
            "{tool}"
        );
    }
}

#[test]
fn read_rows_carry_per_resource_freshness_metadata() {
    let mut backend = FakeBackend::new();
    backend.freshness.insert(
        "light-1".to_owned(),
        Freshness::new(
            HueReadSource::Cache,
            "2026-12-27T01:02:03.004Z",
            false,
        ),
    );
    backend.freshness.insert(
        "light-2".to_owned(),
        Freshness::new(
            HueReadSource::Cache,
            "2026-12-27T00:00:00.000Z",
            true,
        ),
    );
    let value = assert_success(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({})));
    let rows = value["result"]["lights"]
        .as_array()
        .expect("lights array");
    assert_eq!(rows[0]["source"], "cache");
    assert_eq!(rows[0]["as_of"], "2026-12-27T01:02:03.004Z");
    assert_eq!(rows[0]["stale"], false);
    assert_eq!(rows[1]["source"], "cache");
    assert_eq!(rows[1]["as_of"], "2026-12-27T00:00:00.000Z");
    assert_eq!(rows[1]["stale"], true);

    let detail = assert_success(&execute_tool(
        &backend,
        LIST_LIGHTS_TOOL,
        &json!({"detail": true}),
    ));
    assert_eq!(detail["result"]["lights"][1]["stale"], true);
    assert_eq!(detail["result"]["lights"][1]["as_of"], "2026-12-27T00:00:00.000Z");

    backend.freshness.clear();
    backend.freshness.insert(
        "light-1".to_owned(),
        Freshness::new(
            HueReadSource::Live,
            "2026-12-27T02:00:00.000Z",
            false,
        ),
    );
    let light = assert_success(&execute_tool(
        &backend,
        GET_LIGHT_TOOL,
        &json!({"id": "light-1"}),
    ));
    assert_eq!(light["result"]["light"]["source"], "live");
    assert_eq!(
        light["result"]["light"]["as_of"],
        "2026-12-27T02:00:00.000Z"
    );
    assert_eq!(light["result"]["light"]["stale"], false);
}

#[test]
fn read_tools_map_backend_errors_to_stable_envelopes() {
    let mut backend = FakeBackend::new();
    backend.bridge = Err(HueError::not_found("bridge was not found"));
    backend.lights = Err(HueError::timeout("bridge request timed out"));
    backend.light = Err(HueError::http_status(503, "bridge unavailable"));
    backend.groups = Err(HueError::tls("certificate fingerprint mismatch"));
    backend.group = Err(HueError::protocol("unexpected response"));
    backend.scenes = Err(HueError::http("bridge rejected the request"));
    backend.smart_scenes = Err(HueError::http("smart scenes rejected"));
    backend.smart_scene = Err(HueError::not_found("smart scene smart-1 was not found"));
    backend.behavior_scripts = Err(HueError::http("scripts rejected"));
    backend.behavior_script = Err(HueError::not_found(
        "behavior script script-1 was not found",
    ));
    backend.behavior_instances = Err(HueError::http("instances rejected"));
    backend.behavior_instance = Err(HueError::not_found(
        "behavior instance instance-1 was not found",
    ));
    backend.resources = Err(HueError::http("resources rejected"));
    backend.resource = Err(HueError::not_found("device device-1 was not found"));
    assert_error(
        &execute_tool(&backend, BRIDGE_INFO_TOOL, &json!({})),
        "not_found",
        "bridge was not found",
    );
    assert_error(
        &execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({})),
        "timeout",
        "bridge request timed out",
    );
    assert_error(
        &execute_tool(&backend, GET_LIGHT_TOOL, &json!({"id": "light-1"})),
        "http",
        "bridge unavailable",
    );
    assert_error(
        &execute_tool(&backend, LIST_GROUPS_TOOL, &json!({})),
        "tls",
        "certificate fingerprint mismatch",
    );
    assert_error(
        &execute_tool(&backend, GET_GROUP_TOOL, &json!({"id": "room-1"})),
        "protocol",
        "unexpected response",
    );
    assert_error(
        &execute_tool(&backend, LIST_SCENES_TOOL, &json!({})),
        "http",
        "bridge rejected the request",
    );
    assert_error(
        &execute_tool(&backend, LIST_SMART_SCENES_TOOL, &json!({})),
        "http",
        "smart scenes rejected",
    );
    assert_error(
        &execute_tool(&backend, GET_SMART_SCENE_TOOL, &json!({"id": "smart-1"})),
        "not_found",
        "smart scene smart-1 was not found",
    );
    assert_error(
        &execute_tool(&backend, LIST_BEHAVIOR_SCRIPTS_TOOL, &json!({})),
        "http",
        "scripts rejected",
    );
    assert_error(
        &execute_tool(&backend, GET_BEHAVIOR_SCRIPT_TOOL, &json!({"id": "script-1"})),
        "not_found",
        "behavior script script-1 was not found",
    );
    assert_error(
        &execute_tool(&backend, LIST_BEHAVIOR_INSTANCES_TOOL, &json!({})),
        "http",
        "instances rejected",
    );
    assert_error(
        &execute_tool(
            &backend,
            GET_BEHAVIOR_INSTANCE_TOOL,
            &json!({"id": "instance-1"}),
        ),
        "not_found",
        "behavior instance instance-1 was not found",
    );
    assert_error(
        &execute_tool(
            &backend,
            LIST_RESOURCES_TOOL,
            &json!({"type": "device"}),
        ),
        "http",
        "resources rejected",
    );
    assert_error(
        &execute_tool(
            &backend,
            GET_RESOURCE_TOOL,
            &json!({"type": "device", "id": "device-1"}),
        ),
        "not_found",
        "device device-1 was not found",
    );
}

#[test]
fn unknown_tool_name_returns_unknown_tool_envelope() {
    let backend = FakeBackend::new();
    assert_error(
        &execute_tool(&backend, "hue_unknown", &json!({})),
        "unknown_tool",
        "unknown tool: hue_unknown",
    );
    assert_error(
        &execute_tool_json(&backend, "hue_unknown", "{}"),
        "unknown_tool",
        "unknown tool: hue_unknown",
    );
    assert!(backend.calls().is_empty());
}

#[test]
fn execute_tool_json_accepts_objects_and_treats_blank_as_empty() {
    let backend = FakeBackend::new();
    assert_success(&execute_tool_json(&backend, BRIDGE_INFO_TOOL, ""));
    assert_success(&execute_tool_json(&backend, BRIDGE_INFO_TOOL, "  \n\t"));
    assert_success(&execute_tool_json(
        &backend,
        GET_LIGHT_TOOL,
        r#"{"id":"light-1"}"#,
    ));
    assert_error(
        &execute_tool_json(&backend, GET_LIGHT_TOOL, ""),
        "validation",
        "missing required argument: id",
    );
}

#[test]
fn execute_tool_json_rejects_malformed_json_without_calling_backend() {
    for text in ["{not json", "[", "{\"id\":}", "\"unterminated", "{\"id\":1e9999}"] {
        let backend = FakeBackend::new();
        assert_error(
            &execute_tool_json(&backend, BRIDGE_INFO_TOOL, text),
            "validation",
            "arguments must be valid JSON",
        );
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn execute_tool_json_rejects_non_object_json() {
    for text in ["[]", "null", "42", "\"text\"", "true"] {
        let backend = FakeBackend::new();
        assert_error(
            &execute_tool_json(&backend, BRIDGE_INFO_TOOL, text),
            "validation",
            "arguments must be a JSON object",
        );
        assert!(backend.calls().is_empty());
    }
}

#[test]
fn malformed_values_produce_error_envelopes_without_panicking() {
    let backend = FakeBackend::new();
    for arguments in [
        json!({"id": {"nested": [1, 2, 3]}}),
        json!({"id": null}),
        json!({"id": 1.5}),
        json!({"id": true}),
        json!({"id": "a".repeat(10_000)}),
        json!({"id": "light-1", "extra": {"deep": [null, true, {"x": "y"}]}}),
    ] {
        let outcome = execute_tool(&backend, GET_LIGHT_TOOL, &arguments);
        assert!(outcome.is_error());
        assert!(outcome_json(&outcome).is_object());
    }
    for text in ["{\"id\":\"\\u0000\"}", "{\"id\":\"\u{0}\"}", "{\"id\":"] {
        let outcome = execute_tool_json(&backend, GET_LIGHT_TOOL, text);
        assert!(outcome.is_error());
        assert!(outcome_json(&outcome).is_object());
    }
    assert!(backend.calls().is_empty());
}

#[test]
fn list_smart_scenes_returns_compact_rows_and_detail_resources() {
    let backend = FakeBackend::new();
    let compact = assert_success(&execute_tool(
        &backend,
        LIST_SMART_SCENES_TOOL,
        &json!({}),
    ));
    assert_eq!(
        compact,
        cache_result(json!({
            "smart_scenes": [{
                "id": "smart-1",
                "name": "Smart smart-1",
                "group_id": "room-1",
                "state": "active",
                "transition_duration": 300000,
                "active_timeslot": {"timeslot_id": 1, "weekday": "monday"}
            }]
        }))
    );
    assert_no_nulls(&compact);
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_SMART_SCENES_TOOL,
        &json!({"detail": true, "ids": ["smart-1"]}),
    ));
    assert_eq!(
        detail,
        cache_result(json!({
            "smart_scenes": [serde_json::to_value(sample_smart_scene("smart-1")).expect("smart scene json")],
        }))
    );
    assert_eq!(
        detail["result"]["smart_scenes"][0]["week_timeslots"][0]["timeslots"][0]["start_time"]["kind"],
        "time"
    );
    let single = assert_success(&execute_tool(
        &backend,
        GET_SMART_SCENE_TOOL,
        &json!({"id": "smart-1"}),
    ));
    assert_eq!(
        single,
        cache_result(json!({
            "smart_scene": serde_json::to_value(sample_smart_scene("smart-1")).expect("smart scene json"),
        }))
    );
    assert_eq!(backend.calls(), vec!["list_smart_scenes", "list_smart_scenes", "get_smart_scene:smart-1"]);
}

#[test]
fn list_behavior_scripts_returns_compact_rows_and_detail_resources() {
    let backend = FakeBackend::new();
    let compact = assert_success(&execute_tool(
        &backend,
        LIST_BEHAVIOR_SCRIPTS_TOOL,
        &json!({}),
    ));
    assert_eq!(
        compact,
        cache_result(json!({
            "behavior_scripts": [{
                "id": "script-1",
                "name": "Slow ramp",
                "category": "automation",
                "version": "1.0.0",
                "description": "Fades lights slowly"
            }]
        }))
    );
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_BEHAVIOR_SCRIPTS_TOOL,
        &json!({"detail": true}),
    ));
    assert_eq!(
        detail,
        cache_result(json!({
            "behavior_scripts": [serde_json::to_value(sample_behavior_script("script-1")).expect("script json")],
        }))
    );
    assert_eq!(
        detail["result"]["behavior_scripts"][0]["configuration_schema"]["required"],
        json!(["duration"])
    );
    let single = assert_success(&execute_tool(
        &backend,
        GET_BEHAVIOR_SCRIPT_TOOL,
        &json!({"id": "script-1"}),
    ));
    assert_eq!(
        single,
        cache_result(json!({
            "behavior_script": serde_json::to_value(sample_behavior_script("script-1")).expect("script json"),
        }))
    );
}

#[test]
fn list_behavior_instances_returns_compact_rows_and_detail_resources() {
    let backend = FakeBackend::new();
    let compact = assert_success(&execute_tool(
        &backend,
        LIST_BEHAVIOR_INSTANCES_TOOL,
        &json!({}),
    ));
    assert_eq!(
        compact,
        cache_result(json!({
            "behavior_instances": [{
                "id": "instance-1",
                "name": "Ramp instance",
                "script_id": "script-1",
                "enabled": true,
                "status": "running"
            }]
        }))
    );
    assert_no_nulls(&compact);
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_BEHAVIOR_INSTANCES_TOOL,
        &json!({"detail": true}),
    ));
    assert_eq!(
        detail,
        cache_result(json!({
            "behavior_instances": [serde_json::to_value(sample_behavior_instance("instance-1")).expect("instance json")],
        }))
    );
    assert_eq!(
        detail["result"]["behavior_instances"][0]["configuration"]["duration"],
        60000
    );
    let single = assert_success(&execute_tool(
        &backend,
        GET_BEHAVIOR_INSTANCE_TOOL,
        &json!({"id": "instance-1"}),
    ));
    assert_eq!(
        single,
        cache_result(json!({
            "behavior_instance": serde_json::to_value(sample_behavior_instance("instance-1")).expect("instance json"),
        }))
    );
}

#[test]
fn list_and_get_resources_filter_allowlisted_type_and_support_detail() {
    let backend = FakeBackend::new();
    let devices = assert_success(&execute_tool(
        &backend,
        LIST_RESOURCES_TOOL,
        &json!({"type": "device"}),
    ));
    assert_eq!(
        devices,
        cache_result(json!({
            "resources": [{
                "id": "device-1",
                "type": "device",
                "name": "Desk Lamp",
                "owner_id": "bridge-1"
            }]
        }))
    );
    let power = assert_success(&execute_tool(
        &backend,
        LIST_RESOURCES_TOOL,
        &json!({"type": "device_power"}),
    ));
    assert_eq!(
        power,
        cache_result(json!({
            "resources": [{
                "id": "power-1",
                "type": "device_power",
                "owner_id": "device-1"
            }]
        }))
    );
    assert_no_nulls(&power);
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_RESOURCES_TOOL,
        &json!({"type": "device", "detail": true, "ids": ["device-1"]}),
    ));
    assert_eq!(
        detail,
        cache_result(json!({
            "resources": [serde_json::to_value(sample_device("device-1")).expect("device json")],
        }))
    );
    assert_eq!(
        detail["result"]["resources"][0]["product_data"]["product_name"],
        "Hue color lamp"
    );
    let single = assert_success(&execute_tool(
        &backend,
        GET_RESOURCE_TOOL,
        &json!({"type": "device", "id": "device-1"}),
    ));
    assert_eq!(
        single,
        cache_result(json!({
            "resource": serde_json::to_value(sample_device("device-1")).expect("device json"),
        }))
    );
    assert_eq!(
        backend.calls(),
        vec![
            "list_resources:device",
            "list_resources:device_power",
            "list_resources:device",
            "get_resource:device:device-1"
        ]
    );
}

#[test]
fn diagnostic_tools_accept_zigbee_device_discovery_type() {
    let mut backend = FakeBackend::new();
    backend.resource = Ok(sample_zigbee_discovery("disc-1"));
    let list = assert_success(&execute_tool(
        &backend,
        LIST_RESOURCES_TOOL,
        &json!({"type": "zigbee_device_discovery"}),
    ));
    assert_eq!(
        list,
        cache_result(json!({
            "resources": [{
                "id": "disc-1",
                "type": "zigbee_device_discovery",
                "owner_id": "bridge-1"
            }]
        }))
    );
    assert_no_nulls(&list);
    let detail = assert_success(&execute_tool(
        &backend,
        LIST_RESOURCES_TOOL,
        &json!({"type": "zigbee_device_discovery", "detail": true, "ids": ["disc-1"]}),
    ));
    assert_eq!(
        detail,
        cache_result(json!({
            "resources": [serde_json::to_value(sample_zigbee_discovery("disc-1")).expect("discovery json")],
        }))
    );
    let single = assert_success(&execute_tool(
        &backend,
        GET_RESOURCE_TOOL,
        &json!({"type": "zigbee_device_discovery", "id": "disc-1"}),
    ));
    assert_eq!(
        single,
        cache_result(json!({
            "resource": serde_json::to_value(sample_zigbee_discovery("disc-1")).expect("discovery json"),
        }))
    );
    assert_eq!(
        backend.calls(),
        vec![
            "list_resources:zigbee_device_discovery",
            "list_resources:zigbee_device_discovery",
            "get_resource:zigbee_device_discovery:disc-1"
        ]
    );
}

#[test]
fn new_list_tools_validate_ids_and_filter_rows() {
    let backend = FakeBackend::new();
    for (tool, arguments) in [
        (LIST_SMART_SCENES_TOOL, json!({"ids": ["smart-1"]})),
        (LIST_BEHAVIOR_SCRIPTS_TOOL, json!({"ids": ["script-1"]})),
        (LIST_BEHAVIOR_INSTANCES_TOOL, json!({"ids": ["instance-1"]})),
        (
            LIST_RESOURCES_TOOL,
            json!({"type": "device", "ids": ["device-1"]}),
        ),
    ] {
        assert_success(&execute_tool(&backend, tool, &arguments));
    }
    for (tool, arguments, forbidden) in [
        (
            LIST_SMART_SCENES_TOOL,
            json!({"ids": ["smart-missing"]}),
            "smart-missing",
        ),
        (
            LIST_BEHAVIOR_SCRIPTS_TOOL,
            json!({"ids": ["script-missing"]}),
            "script-missing",
        ),
        (
            LIST_BEHAVIOR_INSTANCES_TOOL,
            json!({"ids": ["instance-missing"]}),
            "instance-missing",
        ),
        (
            LIST_RESOURCES_TOOL,
            json!({"type": "device", "ids": ["device-missing"]}),
            "device-missing",
        ),
        (
            LIST_BEHAVIOR_INSTANCES_TOOL,
            json!({"ids": ["instance-1", "instance-1"]}),
            "instance-1",
        ),
    ] {
        let outcome = execute_tool(&backend, tool, &arguments);
        assert_eq!(outcome.error_category(), Some("validation"));
        assert!(!outcome.content().contains(forbidden));
    }
    assert_error(
        &execute_tool(&backend, LIST_SMART_SCENES_TOOL, &json!({"ids": []})),
        "validation",
        "argument ids must not be empty",
    );
}

#[test]
fn resource_tools_reject_types_outside_allowlist_without_echoing_values() {
    let allowed = "diagnostic resource type must be one of device, zigbee_connectivity, zigbee_device_discovery, device_power, device_software_update";
    for tool in [LIST_RESOURCES_TOOL, GET_RESOURCE_TOOL] {
        let mut missing_type_cases = vec![json!({})];
        if tool == GET_RESOURCE_TOOL {
            missing_type_cases.push(json!({"id": "device-1"}));
        }
        for arguments in missing_type_cases {
            let backend = FakeBackend::new();
            let outcome = execute_tool(&backend, tool, &arguments);
            assert_error(
                &outcome,
                "validation",
                "missing required argument: type",
            );
            assert!(backend.calls().is_empty());
        }
        for bad_type in [json!("light"), json!("bridge"), json!("secret-device-type")] {
            let backend = FakeBackend::new();
            let mut arguments = json!({"type": bad_type});
            if tool == GET_RESOURCE_TOOL {
                arguments["id"] = json!("device-1");
            }
            let outcome = execute_tool(&backend, tool, &arguments);
            assert_error(
                &outcome,
                "validation",
                &format!("invalid argument type: {allowed}"),
            );
            assert!(!outcome.content().contains("secret-device-type"));
            assert!(backend.calls().is_empty());
        }
        let backend = FakeBackend::new();
        let mut arguments = json!({"type": 7});
        if tool == GET_RESOURCE_TOOL {
            arguments["id"] = json!("device-1");
        }
        let outcome = execute_tool(&backend, tool, &arguments);
        assert_error(&outcome, "validation", "argument type must be a string");
        assert!(backend.calls().is_empty());
    }
    let backend = FakeBackend::new();
    let outcome = execute_tool(
        &backend,
        GET_RESOURCE_TOOL,
        &json!({"type": "device"}),
    );
    assert_error(&outcome, "validation", "missing required argument: id");
    assert!(backend.calls().is_empty());
    let outcome = execute_tool(
        &backend,
        GET_RESOURCE_TOOL,
        &json!({"type": "device", "id": "secret id with spaces"}),
    );
    assert_eq!(outcome.error_category(), Some("validation"));
    assert!(!outcome.content().contains("secret id with spaces"));
    assert!(backend.calls().is_empty());
}

#[test]
fn new_read_rows_and_singles_carry_freshness_metadata() {
    let mut backend = FakeBackend::new();
    backend.freshness.insert(
        "smart-1".to_owned(),
        Freshness::new(HueReadSource::Cache, "2026-12-27T01:00:00.000Z", false),
    );
    backend.freshness.insert(
        "script-1".to_owned(),
        Freshness::new(HueReadSource::Cache, "2026-12-27T01:00:01.000Z", true),
    );
    backend.freshness.insert(
        "instance-1".to_owned(),
        Freshness::new(HueReadSource::Cache, "2026-12-27T01:00:02.000Z", false),
    );
    backend.freshness.insert(
        "device-1".to_owned(),
        Freshness::new(HueReadSource::Cache, "2026-12-27T01:00:03.000Z", true),
    );
    for (tool, arguments, key, stale, as_of) in [
        (
            LIST_SMART_SCENES_TOOL,
            json!({}),
            "smart_scenes",
            false,
            "2026-12-27T01:00:00.000Z",
        ),
        (
            LIST_BEHAVIOR_SCRIPTS_TOOL,
            json!({}),
            "behavior_scripts",
            true,
            "2026-12-27T01:00:01.000Z",
        ),
        (
            LIST_BEHAVIOR_INSTANCES_TOOL,
            json!({}),
            "behavior_instances",
            false,
            "2026-12-27T01:00:02.000Z",
        ),
        (
            LIST_RESOURCES_TOOL,
            json!({"type": "device"}),
            "resources",
            true,
            "2026-12-27T01:00:03.000Z",
        ),
    ] {
        let value = assert_success(&execute_tool(&backend, tool, &arguments));
        let row = &value["result"][key][0];
        assert_eq!(row["source"], "cache", "{tool}");
        assert_eq!(row["as_of"], as_of, "{tool}");
        assert_eq!(row["stale"], stale, "{tool}");
    }
    for (tool, arguments, key, id, stale, as_of) in [
        (
            GET_SMART_SCENE_TOOL,
            json!({"id": "smart-1"}),
            "smart_scene",
            "smart-1",
            false,
            "2026-12-27T01:00:00.000Z",
        ),
        (
            GET_BEHAVIOR_SCRIPT_TOOL,
            json!({"id": "script-1"}),
            "behavior_script",
            "script-1",
            true,
            "2026-12-27T01:00:01.000Z",
        ),
        (
            GET_BEHAVIOR_INSTANCE_TOOL,
            json!({"id": "instance-1"}),
            "behavior_instance",
            "instance-1",
            false,
            "2026-12-27T01:00:02.000Z",
        ),
        (
            GET_RESOURCE_TOOL,
            json!({"type": "device", "id": "device-1"}),
            "resource",
            "device-1",
            true,
            "2026-12-27T01:00:03.000Z",
        ),
    ] {
        let mut single = FakeBackend::new();
        single.freshness.clear();
        single.freshness.insert(
            id.to_owned(),
            Freshness::new(HueReadSource::Cache, as_of, stale),
        );
        let value = assert_success(&execute_tool(&single, tool, &arguments));
        assert_eq!(value["result"][key]["source"], "cache", "{tool}");
        assert_eq!(value["result"][key]["as_of"], as_of, "{tool}");
        assert_eq!(value["result"][key]["stale"], stale, "{tool}");
    }
}
