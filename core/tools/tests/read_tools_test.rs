use std::sync::Mutex;

use hue_tools::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL, HueBackend, HueResult, HueWriteResult, ToolDefinition, ToolOutcome,
    execute_tool, execute_tool_json, tool_definitions,
};
use libhue::{
    BridgeResource, GroupView, GroupedLightState, HueError, LightResource, LightState,
    MAX_RESOURCE_ID_LEN, MutationResult, ResourceId, SceneRecall, SceneResource,
};
use serde_json::{Value, json};

struct FakeBackend {
    bridge: HueResult<BridgeResource>,
    lights: HueResult<Vec<LightResource>>,
    light: HueResult<LightResource>,
    groups: HueResult<Vec<GroupView>>,
    group: HueResult<GroupView>,
    scenes: HueResult<Vec<SceneResource>>,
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
            calls: Mutex::new(Vec::new()),
        }
    }

    fn record(&self, call: impl Into<String>) {
        self.calls.lock().expect("calls lock").push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl HueBackend for FakeBackend {
    fn bridge_info(&self) -> HueResult<BridgeResource> {
        self.record("bridge_info");
        self.bridge.clone()
    }

    fn list_lights(&self) -> HueResult<Vec<LightResource>> {
        self.record("list_lights");
        self.lights.clone()
    }

    fn get_light(&self, id: &ResourceId) -> HueResult<LightResource> {
        self.record(format!("get_light:{}", id.as_str()));
        self.light.clone()
    }

    fn list_groups(&self) -> HueResult<Vec<GroupView>> {
        self.record("list_groups");
        self.groups.clone()
    }

    fn get_group(&self, id: &ResourceId) -> HueResult<GroupView> {
        self.record(format!("get_group:{}", id.as_str()));
        self.group.clone()
    }

    fn list_scenes(&self) -> HueResult<Vec<SceneResource>> {
        self.record("list_scenes");
        self.scenes.clone()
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

    fn recall_scene(
        &self,
        scene_id: &ResourceId,
        _recall: &SceneRecall,
    ) -> HueResult<MutationResult<SceneRecall>> {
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

fn sample_light(id: &str) -> LightResource {
    serde_json::from_value(json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": format!("Light {id}"), "archetype": "desk_lamp"},
        "on": {"on": true},
        "dimming": {"brightness": 42.5, "min_dim_level": 1.0},
        "color_temperature": {
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        },
        "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
    }))
    .expect("light fixture")
}

fn sample_group(id: &str, kind: &str) -> GroupView {
    serde_json::from_value(json!({
        "id": id,
        "kind": kind,
        "name": format!("Group {id}"),
        "archetype": "living_room",
        "child_light_ids": ["light-1", "light-2"],
        "grouped_light": {
            "id": "grouped-1",
            "type": "grouped_light",
            "owner": {"rid": id, "rtype": kind},
            "on": {"on": true},
            "dimming": {"brightness": 75.0}
        }
    }))
    .expect("group fixture")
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
    let no_argument_tools = [
        BRIDGE_INFO_TOOL,
        LIST_LIGHTS_TOOL,
        LIST_GROUPS_TOOL,
        LIST_SCENES_TOOL,
    ];
    for definition in &definitions {
        let parameters = definition.parameters();
        let properties = parameters["properties"]
            .as_object()
            .expect("properties object");
        if no_argument_tools.contains(&definition.name()) {
            assert!(properties.is_empty());
            assert!(parameters.get("required").is_none());
        } else {
            assert_eq!(properties.len(), 1);
            let id = &properties["id"];
            assert_eq!(id["type"], "string");
            assert_eq!(id["minLength"], 1);
            assert_eq!(id["maxLength"], MAX_RESOURCE_ID_LEN);
            assert_eq!(id["pattern"], "^[A-Za-z0-9_-]+$");
            assert_eq!(parameters["required"], json!(["id"]));
        }
    }
}

#[test]
fn no_argument_tools_accept_empty_object_and_call_backend() {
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
fn no_argument_tools_reject_unknown_arguments_without_calling_backend() {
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
fn bridge_info_returns_stable_success_envelope() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, BRIDGE_INFO_TOOL, &json!({}));
    assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": true,
            "result": {
                "bridge": serde_json::to_value(sample_bridge()).expect("bridge json"),
            }
        })
    );
}

#[test]
fn list_lights_returns_stable_success_envelope() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({}));
    assert_success(&outcome);
    let lights = vec![sample_light("light-1"), sample_light("light-2")];
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": true,
            "result": {
                "lights": serde_json::to_value(&lights).expect("lights json"),
            }
        })
    );
}

#[test]
fn get_light_forwards_validated_id_and_returns_light() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, GET_LIGHT_TOOL, &json!({"id": "light-1"}));
    assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": true,
            "result": {
                "light": serde_json::to_value(sample_light("light-1")).expect("light json"),
            }
        })
    );
    assert_eq!(backend.calls(), vec!["get_light:light-1"]);
}

#[test]
fn list_groups_returns_stable_group_shape() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_GROUPS_TOOL, &json!({}));
    let value = assert_success(&outcome);
    let groups = value["result"]["groups"]
        .as_array()
        .expect("groups array");
    assert_eq!(groups.len(), 1);
    let group = &groups[0];
    assert_eq!(group["id"], "room-1");
    assert_eq!(group["kind"], "room");
    assert_eq!(group["name"], "Group room-1");
    assert_eq!(group["archetype"], "living_room");
    assert_eq!(group["child_light_ids"], json!(["light-1", "light-2"]));
    assert_eq!(group["grouped_light"]["id"], "grouped-1");
    assert_eq!(group["grouped_light"]["on"]["on"], true);
    let groups = vec![sample_group("room-1", "room")];
    assert_eq!(
        value,
        json!({
            "ok": true,
            "result": {
                "groups": serde_json::to_value(&groups).expect("groups json"),
            }
        })
    );
}

#[test]
fn get_group_forwards_validated_id_and_returns_group() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, GET_GROUP_TOOL, &json!({"id": "room-1"}));
    assert_success(&outcome);
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": true,
            "result": {
                "group": serde_json::to_value(sample_group("room-1", "room"))
                    .expect("group json"),
            }
        })
    );
    assert_eq!(backend.calls(), vec!["get_group:room-1"]);
}

#[test]
fn list_scenes_returns_stable_success_envelope() {
    let backend = FakeBackend::new();
    let outcome = execute_tool(&backend, LIST_SCENES_TOOL, &json!({}));
    assert_success(&outcome);
    let scenes = vec![sample_scene("scene-1")];
    assert_eq!(
        outcome_json(&outcome),
        json!({
            "ok": true,
            "result": {
                "scenes": serde_json::to_value(&scenes).expect("scenes json"),
            }
        })
    );
}

#[test]
fn list_tools_return_empty_arrays() {
    let mut backend = FakeBackend::new();
    backend.lights = Ok(Vec::new());
    backend.groups = Ok(Vec::new());
    backend.scenes = Ok(Vec::new());
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_LIGHTS_TOOL, &json!({}))),
        json!({"ok": true, "result": {"lights": []}})
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_GROUPS_TOOL, &json!({}))),
        json!({"ok": true, "result": {"groups": []}})
    );
    assert_eq!(
        outcome_json(&execute_tool(&backend, LIST_SCENES_TOOL, &json!({}))),
        json!({"ok": true, "result": {"scenes": []}})
    );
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
