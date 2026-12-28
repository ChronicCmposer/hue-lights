use std::collections::BTreeMap;
use std::sync::Mutex;

use hue_tools::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL, BrightnessAdjustment, Freshness, HueBackend, HueReadResult, HueReadSource,
    HueResult,
    HueWriteResult, SceneRecallResult, TargetSelector, TargetWrite, TargetWriteResult,
    ToolDefinition, ToolOutcome, TransitionTiming, execute_tool, execute_tool_json,
    tool_definitions,
};
use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MAX_RESOURCE_ID_LEN, MAX_TRANSITION_DURATION_MS, ResourceId, SceneRecall, SceneResource,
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

const READ_TOOL_NAMES: [&str; 6] = [
    BRIDGE_INFO_TOOL,
    LIST_LIGHTS_TOOL,
    GET_LIGHT_TOOL,
    LIST_GROUPS_TOOL,
    GET_GROUP_TOOL,
    LIST_SCENES_TOOL,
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
fn tool_definitions_expose_six_read_tool_contracts() {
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
            LIST_GROUPS_TOOL | LIST_SCENES_TOOL => {
                assert_eq!(properties.len(), 4);
                assert_eq!(properties["detail"]["type"], "boolean");
                assert_eq!(properties["ids"]["type"], "array");
                assert_eq!(properties["fresh"]["type"], "boolean");
                assert_eq!(properties["max_age_ms"]["type"], "integer");
                assert!(parameters.get("required").is_none());
            }
            GET_LIGHT_TOOL | GET_GROUP_TOOL => {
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
