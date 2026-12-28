use libhue::{
    BehaviorInstanceResource, BehaviorScriptResource, BridgeResource, ErrorCategory,
    GroupedLightResource, LightResource, ResourceEnvelope, ResourceId, ResourceType, RoomResource,
    SceneResource, SmartSceneResource, SmartSceneStartTimeKind, SmartSceneState, Weekday,
    ZoneResource,
};

#[test]
fn bridge_and_light_models_parse_and_roundtrip_with_additive_fields() {
    let bridge_json = r#"{
        "id": "bridge-1",
        "type": "bridge",
        "id_v1": "/bridges/1",
        "owner": {"rid": "device-0", "rtype": "device"},
        "bridge_id": "ecb5fafffe0001",
        "time_zone": {"time_zone": "Europe/Berlin"},
        "firmware": {"version": "1.100.0", "additive": true}
    }"#;
    let bridge: BridgeResource = serde_json::from_str(bridge_json).expect("bridge model");
    assert_eq!(bridge.id().as_str(), "bridge-1");
    assert_eq!(bridge.resource_type(), ResourceType::Bridge);
    assert_eq!(bridge.id_v1(), Some("/bridges/1"));
    assert_eq!(bridge.owner().rid().as_str(), "device-0");
    assert_eq!(bridge.owner().rtype(), "device");
    assert_eq!(bridge.bridge_id(), "ecb5fafffe0001");
    assert_eq!(
        bridge.time_zone().map(|zone| zone.time_zone()),
        Some("Europe/Berlin")
    );
    let bridge_roundtrip: BridgeResource =
        serde_json::from_str(&serde_json::to_string(&bridge).expect("serialize bridge"))
            .expect("deserialize bridge");
    assert_eq!(bridge_roundtrip, bridge);

    let light_json = r#"{
        "id": "light-1",
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": "Desk lamp", "archetype": "desk_lamp", "extra": 1},
        "on": {"on": true},
        "dimming": {"brightness": 82.5, "min_dim_level": 0.5},
        "color_temperature": {
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        },
        "color": {
            "xy": {"x": 0.31, "y": 0.33},
            "gamut": {
                "red": {"x": 0.7, "y": 0.3},
                "green": {"x": 0.17, "y": 0.7},
                "blue": {"x": 0.15, "y": 0.06}
            },
            "gamut_type": "C"
        },
        "mode": "normal",
        "dynamics": {"status": "none"},
        "effects": {"status": "no_effect"}
    }"#;
    let light: LightResource = serde_json::from_str(light_json).expect("light model");
    assert_eq!(light.id().as_str(), "light-1");
    assert_eq!(light.resource_type(), ResourceType::Light);
    assert_eq!(light.id_v1(), Some("/lights/1"));
    assert_eq!(light.metadata().name(), "Desk lamp");
    assert_eq!(light.metadata().archetype(), Some("desk_lamp"));
    assert!(light.on().on());
    assert_eq!(light.dimming().expect("dimming").brightness(), 82.5);
    assert_eq!(
        light.dimming().expect("dimming").min_dim_level(),
        Some(0.5)
    );
    let temperature = light.color_temperature().expect("color temperature");
    assert_eq!(temperature.mirek(), Some(300));
    assert_eq!(temperature.mirek_valid(), Some(true));
    let schema = temperature.mirek_schema().expect("mirek schema");
    assert_eq!(schema.mirek_minimum(), 153);
    assert_eq!(schema.mirek_maximum(), 500);
    let color = light.color().expect("color");
    assert_eq!(color.xy().x(), 0.31);
    assert_eq!(color.xy().y(), 0.33);
    assert_eq!(color.gamut_type(), Some("C"));
    let gamut = color.gamut().expect("gamut");
    assert_eq!(gamut.red().x(), 0.7);
    assert_eq!(gamut.green().y(), 0.7);
    assert_eq!(gamut.blue().x(), 0.15);
    assert_eq!(light.mode(), Some("normal"));
    let light_roundtrip: LightResource =
        serde_json::from_str(&serde_json::to_string(&light).expect("serialize light"))
            .expect("deserialize light");
    assert_eq!(light_roundtrip, light);

    let grouped_json = r#"{
        "id": "gl-1",
        "type": "grouped_light",
        "id_v1": "/groups/1",
        "owner": {"rid": "room-1", "rtype": "room"},
        "on": {"on": false},
        "dimming": {"brightness": 40.0},
        "color_temperature": {"mirek": 250},
        "color": {"xy": {"x": 0.4, "y": 0.5}}
    }"#;
    let grouped: GroupedLightResource =
        serde_json::from_str(grouped_json).expect("grouped light model");
    assert_eq!(grouped.id().as_str(), "gl-1");
    assert_eq!(grouped.resource_type(), ResourceType::GroupedLight);
    assert_eq!(grouped.owner().rid().as_str(), "room-1");
    assert_eq!(grouped.owner().rtype(), "room");
    assert!(!grouped.on().on());
    assert_eq!(grouped.dimming().expect("dimming").brightness(), 40.0);
    assert_eq!(
        grouped.color_temperature().expect("temperature").mirek(),
        Some(250)
    );
    assert_eq!(grouped.color().expect("color").xy().x(), 0.4);
}

#[test]
fn room_zone_and_scene_models_parse_with_actions_and_additive_fields() {
    let room_json = r#"{
        "id": "room-1",
        "type": "room",
        "id_v1": "/groups/1",
        "children": [{"rid": "device-1", "rtype": "device"}],
        "services": [{"rid": "gl-1", "rtype": "grouped_light"}],
        "metadata": {"name": "Living room", "archetype": "living_room"},
        "extra": {"ignored": true}
    }"#;
    let room: RoomResource = serde_json::from_str(room_json).expect("room model");
    assert_eq!(room.id().as_str(), "room-1");
    assert_eq!(room.resource_type(), ResourceType::Room);
    assert_eq!(room.id_v1(), Some("/groups/1"));
    assert_eq!(room.children().len(), 1);
    assert_eq!(room.children()[0].rid().as_str(), "device-1");
    assert_eq!(room.children()[0].rtype(), "device");
    assert_eq!(room.services()[0].rid().as_str(), "gl-1");
    assert_eq!(room.metadata().name(), "Living room");
    assert_eq!(room.metadata().archetype(), Some("living_room"));

    let zone_json = r#"{
        "id": "zone-1",
        "type": "zone",
        "children": [{"rid": "light-1", "rtype": "light"}],
        "services": [{"rid": "gl-2", "rtype": "grouped_light"}],
        "metadata": {"name": "Desk zone", "archetype": "ata_zone"}
    }"#;
    let zone: ZoneResource = serde_json::from_str(zone_json).expect("zone model");
    assert_eq!(zone.id().as_str(), "zone-1");
    assert_eq!(zone.resource_type(), ResourceType::Zone);
    assert_eq!(zone.id_v1(), None);
    assert_eq!(zone.children()[0].rtype(), "light");
    assert_eq!(zone.metadata().archetype(), Some("ata_zone"));

    let scene_json = r#"{
        "id": "scene-1",
        "type": "scene",
        "id_v1": "/scenes/1",
        "actions": [
            {
                "target": {"rid": "light-1", "rtype": "light"},
                "action": {
                    "on": {"on": true},
                    "dimming": {"brightness": 60.0},
                    "color_temperature": {"mirek": 350},
                    "color": {"xy": {"x": 0.5, "y": 0.4}}
                }
            }
        ],
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": "Relax"},
        "palette": {"color": [], "dimming": [{"brightness": 60.0}]},
        "speed": 0.5,
        "auto_dynamic": false,
        "status": {"active": "static"}
    }"#;
    let scene: SceneResource = serde_json::from_str(scene_json).expect("scene model");
    assert_eq!(scene.id().as_str(), "scene-1");
    assert_eq!(scene.resource_type(), ResourceType::Scene);
    assert_eq!(scene.id_v1(), Some("/scenes/1"));
    assert_eq!(scene.metadata().name(), "Relax");
    assert_eq!(scene.group().rid().as_str(), "room-1");
    assert_eq!(scene.group().rtype(), "room");
    assert_eq!(scene.speed(), Some(0.5));
    assert_eq!(scene.auto_dynamic(), Some(false));
    assert_eq!(
        scene.status().map(|status| status.active()),
        Some("static")
    );
    assert_eq!(scene.actions().len(), 1);
    let action = &scene.actions()[0];
    assert_eq!(action.target().rid().as_str(), "light-1");
    assert!(action.action().on().expect("on").on());
    assert_eq!(
        action
            .action()
            .dimming()
            .expect("dimming")
            .brightness(),
        60.0
    );
    assert_eq!(
        action
            .action()
            .color_temperature()
            .expect("temperature")
            .mirek(),
        Some(350)
    );
    assert_eq!(
        action.action().color().expect("color").xy().y(),
        0.4
    );
    let scene_roundtrip: SceneResource =
        serde_json::from_str(&serde_json::to_string(&scene).expect("serialize scene"))
            .expect("deserialize scene");
    assert_eq!(scene_roundtrip, scene);
}

#[test]
fn nullable_and_optional_fields_accept_null_or_absence() {
    let minimal = r#"{
        "id": "light-2",
        "type": "light",
        "owner": {"rid": "device-2", "rtype": "device"},
        "metadata": {"name": "Minimal"},
        "on": {"on": false}
    }"#;
    let light: LightResource = serde_json::from_str(minimal).expect("minimal light");
    assert_eq!(light.id_v1(), None);
    assert_eq!(light.dimming(), None);
    assert_eq!(light.color_temperature(), None);
    assert_eq!(light.color(), None);
    assert_eq!(light.mode(), None);
    assert!(!light.on().on());

    let explicit_nulls = r#"{
        "id": "light-3",
        "type": "light",
        "id_v1": null,
        "owner": {"rid": "device-3", "rtype": "device"},
        "metadata": {"name": "Nulls"},
        "on": {"on": true},
        "dimming": null,
        "color_temperature": {"mirek": null, "mirek_valid": null, "mirek_schema": null},
        "color": null,
        "mode": null
    }"#;
    let light: LightResource = serde_json::from_str(explicit_nulls).expect("null light");
    assert_eq!(light.id_v1(), None);
    assert_eq!(light.dimming(), None);
    let temperature = light.color_temperature().expect("temperature object");
    assert_eq!(temperature.mirek(), None);
    assert_eq!(temperature.mirek_valid(), None);
    assert_eq!(temperature.mirek_schema(), None);
    assert_eq!(light.color(), None);
    assert_eq!(light.mode(), None);

    let scene_json = r#"{
        "id": "scene-2",
        "type": "scene",
        "actions": [],
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": "Minimal scene"},
        "speed": null,
        "auto_dynamic": null,
        "status": null
    }"#;
    let scene: SceneResource = serde_json::from_str(scene_json).expect("minimal scene");
    assert_eq!(scene.id_v1(), None);
    assert_eq!(scene.speed(), None);
    assert_eq!(scene.auto_dynamic(), None);
    assert_eq!(scene.status(), None);
}

#[test]
fn empty_optional_state_objects_decode_as_absent() {
    let light_json = r#"{
        "id": "light-empty-state",
        "type": "light",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": "Empty State"},
        "on": {"on": false},
        "dimming": {},
        "color_temperature": {},
        "color": {}
    }"#;
    let light: LightResource = serde_json::from_str(light_json).expect("light empty states");
    assert!(light.dimming().is_none());
    assert!(light.color_temperature().is_none());
    assert!(light.color().is_none());

    let grouped_json = r#"{
        "id": "grouped-empty-state",
        "type": "grouped_light",
        "owner": {"rid": "room-1", "rtype": "room"},
        "on": {"on": true},
        "dimming": {"brightness": 65.61},
        "color_temperature": {},
        "color": {}
    }"#;
    let grouped: GroupedLightResource =
        serde_json::from_str(grouped_json).expect("grouped empty states");
    assert_eq!(grouped.dimming().expect("dimming").brightness(), 65.61);
    assert!(grouped.color_temperature().is_none());
    assert!(grouped.color().is_none());

    let scene_json = r#"{
        "id": "scene-empty-state",
        "type": "scene",
        "actions": [
            {
                "target": {"rid": "light-empty-state", "rtype": "light"},
                "action": {
                    "on": {},
                    "dimming": {},
                    "color_temperature": {},
                    "color": {}
                }
            }
        ],
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": "Empty Action"}
    }"#;
    let scene: SceneResource = serde_json::from_str(scene_json).expect("scene empty states");
    let action = &scene.actions()[0].action();
    assert!(action.on().is_none());
    assert!(action.dimming().is_none());
    assert!(action.color_temperature().is_none());
    assert!(action.color().is_none());
}

#[test]
fn models_reject_missing_required_fields_and_unknown_resource_types() {
    let error = serde_json::from_str::<LightResource>(
        r#"{"id":"light-1","type":"light","metadata":{"name":"No owner"},"on":{"on":true}}"#,
    )
    .expect_err("missing owner must fail");
    assert!(error.to_string().contains("missing field `owner`"));

    let error = serde_json::from_str::<LightResource>(
        r#"{"id":"light-1","type":"light","owner":{"rid":"device-1","rtype":"device"},"metadata":{},"on":{"on":true}}"#,
    )
    .expect_err("missing metadata name must fail");
    assert!(error.to_string().contains("missing field `name`"));

    let error = serde_json::from_str::<LightResource>(
        r#"{"id":"light-1","type":"light","owner":{"rid":"device-1","rtype":"device"},"metadata":{"name":"Wrong on"},"on":"yes"}"#,
    )
    .expect_err("wrong on shape must fail");
    assert!(error.to_string().contains("invalid type"));

    let error = serde_json::from_str::<LightResource>(
        r#"{"id":"light-1","type":"sensor","owner":{"rid":"device-1","rtype":"device"},"metadata":{"name":"Unknown type"},"on":{"on":true}}"#,
    )
    .expect_err("unknown resource type must fail");
    assert!(error.to_string().contains("unknown variant"));

    let error = serde_json::from_str::<RoomResource>(
        r#"{"id":"room-1","type":"room","services":[],"metadata":{"name":"No children"}}"#,
    )
    .expect_err("missing children must fail");
    assert!(error.to_string().contains("missing field `children`"));

    let error = serde_json::from_str::<ZoneResource>(
        r#"{"id":"zone-1","type":"zone","children":[],"metadata":{"name":"No services"}}"#,
    )
    .expect_err("missing services must fail");
    assert!(error.to_string().contains("missing field `services`"));

    let error = serde_json::from_str::<SceneResource>(
        r#"{"id":"scene-1","type":"scene","group":{"rid":"room-1","rtype":"room"},"metadata":{"name":"No actions"}}"#,
    )
    .expect_err("missing actions must fail");
    assert!(error.to_string().contains("missing field `actions`"));

    let error = serde_json::from_str::<ResourceEnvelope<LightResource>>(
        r#"{"data":[]}"#,
    )
    .expect_err("missing errors must fail");
    assert!(error.to_string().contains("missing field `errors`"));

    let error = serde_json::from_str::<ResourceEnvelope<LightResource>>(
        r#"{"errors":[]}"#,
    )
    .expect_err("missing data must fail");
    assert!(error.to_string().contains("missing field `data`"));
}

#[test]
fn resource_id_validation_and_serialization_are_stable() {
    let id = ResourceId::parse("light-1").expect("valid id");
    assert_eq!(id.as_str(), "light-1");
    assert_eq!(id.as_ref(), "light-1");
    assert_eq!(id.to_string(), "light-1");
    assert_eq!(
        serde_json::to_string(&id).expect("serialize id"),
        "\"light-1\""
    );
    let parsed: ResourceId = serde_json::from_str("\"abc_DEF-123\"").expect("deserialize id");
    assert_eq!(parsed.as_str(), "abc_DEF-123");

    for invalid in ["", "a/b", "a b", "a?b", "a.b", "é", "a\nb"] {
        let error = ResourceId::parse(invalid).expect_err("invalid id");
        assert_eq!(error.category(), ErrorCategory::Validation);
    }
    let too_long = "a".repeat(129);
    let error = ResourceId::parse(&too_long).expect_err("too long id");
    assert_eq!(error.category(), ErrorCategory::Validation);
    let error = serde_json::from_str::<ResourceId>("\"bad/id\"").expect_err("invalid JSON id");
    assert!(error.to_string().contains("invalid characters"));
}

#[test]
fn resource_envelope_exposes_errors_and_data() {
    let envelope: ResourceEnvelope<LightResource> = serde_json::from_str(
        r#"{"errors":[{"description":"resource not found","type":404}],"data":[]}"#,
    )
    .expect("envelope with errors");
    assert_eq!(envelope.errors().len(), 1);
    assert_eq!(envelope.errors()[0].error_type(), Some(404));
    assert_eq!(envelope.errors()[0].description(), "resource not found");
    assert!(envelope.data().is_empty());
    let rendered = serde_json::to_string(&envelope).expect("serialize envelope");
    assert!(rendered.contains("\"type\":404"));
    assert!(envelope.into_data().is_empty());
    let description_only: ResourceEnvelope<LightResource> = serde_json::from_str(
        r#"{"errors":[{"description":"device is unreachable"}],"data":[]}"#,
    )
    .expect("description-only error");
    assert_eq!(description_only.errors()[0].error_type(), None);
    assert_eq!(
        description_only.errors()[0].description(),
        "device is unreachable"
    );
    let rendered_description =
        serde_json::to_string(&description_only).expect("serialize description-only envelope");
    assert!(!rendered_description.contains("\"type\""));
    let non_numeric_type: ResourceEnvelope<LightResource> = serde_json::from_str(
        r#"{"errors":[{"description":"unauthorized","type":"unauthorized"}],"data":[]}"#,
    )
    .expect("non-numeric type tolerated");
    assert_eq!(non_numeric_type.errors()[0].error_type(), None);
    assert_eq!(non_numeric_type.errors()[0].description(), "unauthorized");
}


#[test]
fn scheduling_models_parse_and_roundtrip() {
    assert_eq!(ResourceType::SmartScene.as_str(), "smart_scene");
    assert_eq!(ResourceType::BehaviorInstance.as_str(), "behavior_instance");
    assert_eq!(ResourceType::BehaviorScript.as_str(), "behavior_script");

    let smart_scene_json = r#"{
        "id": "smart-1",
        "type": "smart_scene",
        "id_v1": "/smart_scene/1",
        "metadata": {"name": "Morning ramp", "image": {"rid": "image-1", "rtype": "public_image"}},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday", "wednesday"],
            "timeslots": [
                {
                    "start_time": {"kind": "time", "time": {"hour": 7, "minute": 30, "second": 0}},
                    "target": {"rid": "scene-1", "rtype": "scene"}
                },
                {
                    "start_time": {"kind": "sunrise"},
                    "target": {"rid": "scene-2", "rtype": "scene"}
                }
            ]
        }],
        "transition_duration": 300000,
        "state": "active",
        "active_timeslot": {"timeslot_id": 1, "weekday": "monday"}
    }"#;
    let smart_scene: SmartSceneResource =
        serde_json::from_str(smart_scene_json).expect("smart scene model");
    assert_eq!(smart_scene.id().as_str(), "smart-1");
    assert_eq!(smart_scene.resource_type(), ResourceType::SmartScene);
    assert_eq!(smart_scene.id_v1(), Some("/smart_scene/1"));
    assert_eq!(smart_scene.metadata().name(), "Morning ramp");
    assert_eq!(smart_scene.group().rid().as_str(), "room-1");
    assert_eq!(smart_scene.group().rtype(), "room");
    assert_eq!(smart_scene.week_timeslots().len(), 1);
    let day = &smart_scene.week_timeslots()[0];
    assert_eq!(day.recurrence(), &[Weekday::Monday, Weekday::Wednesday]);
    assert_eq!(day.timeslots().len(), 2);
    let timed = &day.timeslots()[0];
    assert_eq!(timed.start_time().kind(), SmartSceneStartTimeKind::Time);
    let time = timed.start_time().time().expect("time");
    assert_eq!(time.hour(), Some(7));
    assert_eq!(time.minute(), Some(30));
    assert_eq!(time.second(), Some(0));
    assert_eq!(timed.target().rid().as_str(), "scene-1");
    assert_eq!(timed.target().rtype(), "scene");
    assert_eq!(
        day.timeslots()[1].start_time().kind(),
        SmartSceneStartTimeKind::Sunrise
    );
    assert!(day.timeslots()[1].start_time().time().is_none());
    assert_eq!(smart_scene.transition_duration(), Some(300000));
    assert_eq!(smart_scene.state(), SmartSceneState::Active);
    let active = smart_scene.active_timeslot().expect("active timeslot");
    assert_eq!(active.timeslot_id(), 1);
    assert_eq!(active.weekday(), Weekday::Monday);
    let roundtrip: SmartSceneResource =
        serde_json::from_str(&serde_json::to_string(&smart_scene).expect("serialize"))
            .expect("deserialize smart scene");
    assert_eq!(roundtrip, smart_scene);

    let behavior_script_json = r#"{
        "id": "script-1",
        "type": "behavior_script",
        "id_v1": "/behavior_script/1",
        "metadata": {"name": "Wake up", "category": "light"},
        "description": "Wake up gently",
        "version": "1.0.0",
        "configuration_schema": {
            "type": "object",
            "required": ["where"],
            "properties": {"where": {"type": "array"}, "duration": {"type": "integer"}}
        },
        "state_schema": {"type": "object"},
        "trigger_schema": {"type": "object"}
    }"#;
    let script: BehaviorScriptResource =
        serde_json::from_str(behavior_script_json).expect("behavior script model");
    assert_eq!(script.id().as_str(), "script-1");
    assert_eq!(script.resource_type(), ResourceType::BehaviorScript);
    assert_eq!(script.id_v1(), Some("/behavior_script/1"));
    let script_metadata = script.metadata().expect("script metadata");
    assert_eq!(script_metadata.name(), Some("Wake up"));
    assert_eq!(script_metadata.category(), Some("light"));
    assert_eq!(script.description(), Some("Wake up gently"));
    assert_eq!(script.version(), Some("1.0.0"));
    let schema = script.configuration_schema().expect("configuration schema");
    assert_eq!(schema.get("type").and_then(|value| value.as_str()), Some("object"));
    assert!(script.state_schema().is_some());
    assert!(script.trigger_schema().is_some());
    let script_roundtrip: BehaviorScriptResource =
        serde_json::from_str(&serde_json::to_string(&script).expect("serialize"))
            .expect("deserialize behavior script");
    assert_eq!(script_roundtrip, script);

    let behavior_instance_json = r#"{
        "id": "instance-1",
        "type": "behavior_instance",
        "id_v1": "/behavior_instance/1",
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"where": []},
        "metadata": {"name": "Wake"},
        "state": {"progress": 0},
        "status": "running",
        "last_error": null,
        "dependees": [{
            "target": {"rid": "script-1", "rtype": "behavior_script"},
            "level": "critical",
            "type": "ResourceDependee"
        }]
    }"#;
    let instance: BehaviorInstanceResource =
        serde_json::from_str(behavior_instance_json).expect("behavior instance model");
    assert_eq!(instance.id().as_str(), "instance-1");
    assert_eq!(instance.resource_type(), ResourceType::BehaviorInstance);
    assert_eq!(instance.id_v1(), Some("/behavior_instance/1"));
    assert_eq!(
        instance.script_id().map(|id| id.as_str()),
        Some("script-1")
    );
    assert_eq!(instance.enabled(), Some(true));
    assert!(instance.configuration().expect("configuration").contains_key("where"));
    assert_eq!(
        instance.metadata().and_then(|metadata| metadata.name()),
        Some("Wake")
    );
    assert!(instance.state().expect("state").contains_key("progress"));
    assert_eq!(instance.status(), Some("running"));
    assert_eq!(instance.last_error(), None);
    let dependee = &instance.dependees().expect("dependees")[0];
    assert_eq!(dependee.target().rid().as_str(), "script-1");
    assert_eq!(dependee.target().rtype(), "behavior_script");
    assert_eq!(dependee.level(), "critical");
    assert_eq!(dependee.dependee_type(), "ResourceDependee");
    let instance_roundtrip: BehaviorInstanceResource =
        serde_json::from_str(&serde_json::to_string(&instance).expect("serialize"))
            .expect("deserialize behavior instance");
    assert_eq!(instance_roundtrip, instance);
}

#[test]
fn scheduling_models_reject_unknown_state_and_resource_type() {
    let error = serde_json::from_str::<SmartSceneResource>(
        r#"{
            "id": "smart-1",
            "type": "smart_scene",
            "metadata": {"name": "Bad state"},
            "group": {"rid": "room-1", "rtype": "room"},
            "week_timeslots": [],
            "state": "paused"
        }"#,
    )
    .expect_err("unknown smart scene state");
    assert!(error.to_string().contains("unknown variant"));

    let error = serde_json::from_str::<SmartSceneResource>(
        r#"{
            "id": "smart-1",
            "type": "sensor",
            "metadata": {"name": "Wrong type"},
            "group": {"rid": "room-1", "rtype": "room"},
            "week_timeslots": [],
            "state": "active"
        }"#,
    )
    .expect_err("unknown resource type in smart scene");
    assert!(error.to_string().contains("unknown variant"));

    assert_eq!(SmartSceneState::parse("active").expect("active"), SmartSceneState::Active);
    assert_eq!(
        SmartSceneState::parse("inactive").expect("inactive"),
        SmartSceneState::Inactive
    );
    assert_eq!(SmartSceneState::Active.as_str(), "active");
    assert_eq!(SmartSceneState::Inactive.to_string(), "inactive");
    assert_eq!(Weekday::parse("monday").expect("monday"), Weekday::Monday);
    assert_eq!(
        Weekday::parse("someday")
            .expect_err("invalid weekday")
            .category(),
        ErrorCategory::Validation
    );
    assert_eq!(
        SmartSceneState::parse("paused")
            .expect_err("invalid state")
            .category(),
        ErrorCategory::Validation
    );
}
