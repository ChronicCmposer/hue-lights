use libhue::state::{
    AlertAction, AlertState, ColorState, ColorTemperatureState, DeltaAction, DimmingDelta,
    DimmingState, DynamicsState, Effect, EffectsState, GradientMode, GradientPoint, GradientState,
    GroupedLightState, LightState, RecallAction, SceneRecall, Signal, SignalingState, XyColor,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, ConfigurationValidation, ErrorCategory,
    GroupCreate, GroupKind, GroupMetadataInput, GroupUpdate, HueError,
    MAX_CONFIGURATION_ERRORS, MAX_CONFIGURATION_SCHEMA_DEPTH, MAX_RESOURCE_NAME_LEN,
    MAX_TRANSITION_DURATION_MS, RoomArchetype, SceneCreate, SmartSceneCreate, SmartSceneUpdate,
    validate_behavior_configuration,
};
use serde_json::{Map, Value, json};

fn light_value(state: &LightState) -> Value {
    serde_json::to_value(state).expect("serialize light state")
}

fn grouped_value(state: &GroupedLightState) -> Value {
    serde_json::to_value(state).expect("serialize grouped light state")
}

fn recall_value(recall: &SceneRecall) -> Value {
    serde_json::to_value(recall).expect("serialize scene recall")
}

fn assert_validation(result: Result<(), HueError>, needle: &str) {
    let error = result.expect_err("expected validation error");
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert!(
        error.context().contains(needle),
        "context {:?} should contain {:?}",
        error.context(),
        needle
    );
}

fn gradient_points(count: usize) -> Vec<GradientPoint> {
    (0..count)
        .map(|index| {
            let x = 0.1 + index as f64 * 0.1;
            let color = ColorState::new(XyColor::new(x, 0.2).expect("xy"));
            GradientPoint::new(color)
        })
        .collect()
}

#[test]
fn light_state_serializes_each_writable_field_only_when_set() {
    assert_eq!(
        light_value(&LightState::new().with_on(true)),
        json!({"on": {"on": true}})
    );
    assert_eq!(
        light_value(&LightState::new().with_dimming(DimmingState::new(42.5).expect("dimming"))),
        json!({"dimming": {"brightness": 42.5}})
    );
    assert_eq!(
        light_value(
            &LightState::new().with_dimming_delta(DimmingDelta::new(DeltaAction::Up))
        ),
        json!({"dimming_delta": {"action": "up"}})
    );
    let delta = DimmingDelta::new(DeltaAction::Down)
        .with_brightness_delta(10.0)
        .expect("delta");
    assert_eq!(
        light_value(&LightState::new().with_dimming_delta(delta)),
        json!({"dimming_delta": {"action": "down", "brightness_delta": 10.0}})
    );
    let color = ColorState::new(XyColor::new(0.31, 0.32).expect("xy"));
    assert_eq!(
        light_value(&LightState::new().with_color(color)),
        json!({"color": {"xy": {"x": 0.31, "y": 0.32}}})
    );
    let temperature = ColorTemperatureState::new(250).expect("mirek");
    assert_eq!(
        light_value(&LightState::new().with_color_temperature(temperature)),
        json!({"color_temperature": {"mirek": 250}})
    );
    let gradient = GradientState::new(gradient_points(2))
        .expect("gradient")
        .with_mode(GradientMode::RandomPixelated);
    assert_eq!(
        light_value(&LightState::new().with_gradient(gradient)),
        json!({
            "gradient": {
                "points": [
                    {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                    {"color": {"xy": {"x": 0.2, "y": 0.2}}}
                ],
                "mode": "random_pixelated"
            }
        })
    );
    let gradient_without_mode = GradientState::new(gradient_points(2)).expect("gradient");
    assert_eq!(
        light_value(&LightState::new().with_gradient(gradient_without_mode)),
        json!({
            "gradient": {
                "points": [
                    {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                    {"color": {"xy": {"x": 0.2, "y": 0.2}}}
                ]
            }
        })
    );
    assert_eq!(
        light_value(&LightState::new().with_effects(EffectsState::new(Effect::Candle))),
        json!({"effects": {"effect": "candle"}})
    );
    assert_eq!(
        light_value(
            &LightState::new().with_alert(AlertState::new(AlertAction::Breathe))
        ),
        json!({"alert": {"action": "breathe"}})
    );
    assert_eq!(
        light_value(
            &LightState::new().with_dynamics(DynamicsState::new().with_duration(400))
        ),
        json!({"dynamics": {"duration": 400}})
    );
    let dynamics = DynamicsState::new()
        .with_duration(400)
        .with_speed(0.5)
        .expect("dynamics");
    assert_eq!(
        light_value(&LightState::new().with_dynamics(dynamics)),
        json!({"dynamics": {"duration": 400, "speed": 0.5}})
    );
    let speed_only = DynamicsState::new().with_speed(0.25).expect("dynamics");
    assert_eq!(
        light_value(&LightState::new().with_dynamics(speed_only)),
        json!({"dynamics": {"speed": 0.25}})
    );
    assert_eq!(
        light_value(
            &LightState::new().with_signaling(SignalingState::new(Signal::NoSignal))
        ),
        json!({"signaling": {"signal": "no_signal"}})
    );
    let signaling = SignalingState::new(Signal::OnOffColor)
        .with_duration(1000)
        .expect("duration")
        .with_colors(vec![ColorState::new(XyColor::new(0.6, 0.4).expect("xy"))])
        .expect("colors");
    assert_eq!(
        light_value(&LightState::new().with_signaling(signaling)),
        json!({
            "signaling": {
                "signal": "on_off_color",
                "duration": 1000,
                "color": [{"xy": {"x": 0.6, "y": 0.4}}]
            }
        })
    );

    assert_eq!(
        grouped_value(&GroupedLightState::new().with_on(false)),
        json!({"on": {"on": false}})
    );
    let grouped_delta = DimmingDelta::new(DeltaAction::Stop);
    assert_eq!(
        grouped_value(&GroupedLightState::new().with_dimming_delta(grouped_delta)),
        json!({"dimming_delta": {"action": "stop"}})
    );
    let grouped_temperature = ColorTemperatureState::new(300).expect("mirek");
    assert_eq!(
        grouped_value(
            &GroupedLightState::new().with_color_temperature(grouped_temperature)
        ),
        json!({"color_temperature": {"mirek": 300}})
    );
    let grouped_dynamics = DynamicsState::new().with_duration(250);
    assert_eq!(
        grouped_value(&GroupedLightState::new().with_dynamics(grouped_dynamics)),
        json!({"dynamics": {"duration": 250}})
    );
    assert_eq!(
        grouped_value(
            &GroupedLightState::new().with_signaling(SignalingState::new(Signal::OnOff))
        ),
        json!({"signaling": {"signal": "on_off"}})
    );
}

#[test]
fn light_state_deserializes_and_roundtrips_all_fields() {
    let full_json = json!({
        "on": {"on": true},
        "dimming": {"brightness": 82.5},
        "color": {"xy": {"x": 0.31, "y": 0.32}},
        "gradient": {
            "points": [
                {"color": {"xy": {"x": 0.1, "y": 0.2}}},
                {"color": {"xy": {"x": 0.3, "y": 0.4}}}
            ],
            "mode": "interpolated_palette"
        },
        "effects": {"effect": "sparkle"},
        "alert": {"action": "breathe"},
        "dynamics": {"duration": 400, "speed": 0.5},
        "signaling": {
            "signal": "alternating",
            "duration": 1200,
            "color": [
                {"xy": {"x": 0.6, "y": 0.4}},
                {"xy": {"x": 0.2, "y": 0.7}}
            ]
        }
    });
    let state: LightState =
        serde_json::from_value(full_json.clone()).expect("light state");
    assert!(state.validate().is_ok());
    assert_eq!(state.on().map(|on| on.on()), Some(true));
    assert_eq!(state.dimming().expect("dimming").brightness(), 82.5);
    let color = state.color().expect("color");
    assert_eq!(color.xy().x(), 0.31);
    assert_eq!(color.xy().y(), 0.32);
    let gradient = state.gradient().expect("gradient");
    assert_eq!(gradient.points().len(), 2);
    assert_eq!(gradient.points()[0].color().xy().x(), 0.1);
    assert_eq!(gradient.mode(), Some(GradientMode::InterpolatedPalette));
    assert_eq!(state.effects().expect("effects").effect(), Effect::Sparkle);
    assert_eq!(
        state.alert().expect("alert").action(),
        AlertAction::Breathe
    );
    let dynamics = state.dynamics().expect("dynamics");
    assert_eq!(dynamics.duration_ms(), Some(400));
    assert_eq!(dynamics.speed(), Some(0.5));
    let signaling = state.signaling().expect("signaling");
    assert_eq!(signaling.signal(), Signal::Alternating);
    assert_eq!(signaling.duration(), Some(1200));
    let colors = signaling.colors().expect("colors");
    assert_eq!(colors.len(), 2);
    assert_eq!(colors[1].xy().y(), 0.7);
    assert_eq!(light_value(&state), full_json);
    let roundtrip: LightState =
        serde_json::from_value(light_value(&state)).expect("roundtrip light state");
    assert_eq!(roundtrip, state);

    let delta_json = json!({
        "dimming_delta": {"action": "stop", "brightness_delta": 25.0},
        "color_temperature": {"mirek": 300}
    });
    let delta_state: LightState =
        serde_json::from_value(delta_json.clone()).expect("delta state");
    assert!(delta_state.validate().is_ok());
    let delta = delta_state.dimming_delta().expect("dimming delta");
    assert_eq!(delta.action(), DeltaAction::Stop);
    assert_eq!(delta.brightness_delta(), Some(25.0));
    assert_eq!(
        delta_state
            .color_temperature()
            .expect("temperature")
            .mirek(),
        300
    );
    assert_eq!(light_value(&delta_state), delta_json);

    let grouped_json = json!({
        "on": {"on": false},
        "dimming": {"brightness": 40.0},
        "color": {"xy": {"x": 0.4, "y": 0.5}},
        "alert": {"action": "breathe"},
        "dynamics": {"duration": 250},
        "signaling": {"signal": "on_off"}
    });
    let grouped: GroupedLightState =
        serde_json::from_value(grouped_json.clone()).expect("grouped state");
    assert!(grouped.validate().is_ok());
    assert_eq!(grouped.on().map(|on| on.on()), Some(false));
    assert_eq!(grouped.dimming().expect("dimming").brightness(), 40.0);
    assert_eq!(grouped.color().expect("color").xy().x(), 0.4);
    assert_eq!(
        grouped.alert().expect("alert").action(),
        AlertAction::Breathe
    );
    assert_eq!(
        grouped.dynamics().expect("dynamics").duration_ms(),
        Some(250)
    );
    assert_eq!(
        grouped.signaling().expect("signaling").signal(),
        Signal::OnOff
    );
    assert_eq!(grouped_value(&grouped), grouped_json);
    let grouped_roundtrip: GroupedLightState =
        serde_json::from_value(grouped_value(&grouped)).expect("roundtrip grouped state");
    assert_eq!(grouped_roundtrip, grouped);
}

#[test]
fn empty_states_and_empty_nested_objects_are_rejected() {
    assert_validation(
        LightState::new().validate(),
        "light state must set at least one field",
    );
    assert_validation(
        GroupedLightState::new().validate(),
        "grouped light state must set at least one field",
    );
    let empty: LightState = serde_json::from_str("{}").expect("empty object");
    assert!(empty.is_empty());
    assert_validation(empty.validate(), "light state must set at least one field");
    let empty_grouped: GroupedLightState =
        serde_json::from_str("{}").expect("empty grouped object");
    assert!(empty_grouped.is_empty());
    assert_validation(
        empty_grouped.validate(),
        "grouped light state must set at least one field",
    );

    for body in [
        r#"{"on":{}}"#,
        r#"{"dimming":{}}"#,
        r#"{"dimming_delta":{}}"#,
        r#"{"color":{}}"#,
        r#"{"color":{"xy":{}}}"#,
        r#"{"color_temperature":{}}"#,
        r#"{"gradient":{}}"#,
        r#"{"effects":{}}"#,
        r#"{"alert":{}}"#,
        r#"{"signaling":{}}"#,
    ] {
        assert!(
            serde_json::from_str::<LightState>(body).is_err(),
            "expected missing-field error for {body}"
        );
    }
    for body in [
        r#"{"on":{}}"#,
        r#"{"dimming":{}}"#,
        r#"{"color":{"xy":{}}}"#,
        r#"{"color_temperature":{}}"#,
        r#"{"alert":{}}"#,
        r#"{"signaling":{}}"#,
    ] {
        assert!(
            serde_json::from_str::<GroupedLightState>(body).is_err(),
            "expected missing-field error for grouped {body}"
        );
    }
    let empty_gradient: LightState =
        serde_json::from_str(r#"{"gradient":{"points":[]}}"#).expect("empty gradient");
    assert_validation(empty_gradient.validate(), "gradient points");
    let one_point: LightState = serde_json::from_str(
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}}}]}}"#,
    )
    .expect("one point gradient");
    assert_validation(one_point.validate(), "gradient points");
    let empty_dynamics: LightState =
        serde_json::from_str(r#"{"dynamics":{}}"#).expect("empty dynamics");
    assert_validation(empty_dynamics.validate(), "dynamics must set duration or speed");
    let empty_grouped_dynamics: GroupedLightState =
        serde_json::from_str(r#"{"dynamics":{}}"#).expect("empty grouped dynamics");
    assert_validation(
        empty_grouped_dynamics.validate(),
        "dynamics must set duration or speed",
    );
    assert!(serde_json::from_str::<SceneRecall>("{}").is_err());
}

#[test]
fn range_boundaries_are_validated() {
    assert!(DimmingState::new(0.0).is_ok());
    assert!(DimmingState::new(100.0).is_ok());
    assert_validation(
        DimmingState::new(-0.01).map(|_| ()),
        "dimming brightness",
    );
    assert_validation(
        DimmingState::new(100.01).map(|_| ()),
        "dimming brightness",
    );
    assert_validation(
        DimmingState::new(f64::NAN).map(|_| ()),
        "dimming brightness",
    );
    assert_validation(
        DimmingState::new(f64::INFINITY).map(|_| ()),
        "dimming brightness",
    );
    let out_of_range_brightness: LightState =
        serde_json::from_str(r#"{"dimming":{"brightness":100.5}}"#).expect("brightness state");
    assert_validation(out_of_range_brightness.validate(), "dimming brightness");

    assert!(XyColor::new(0.0, 0.0).is_ok());
    assert!(XyColor::new(1.0, 1.0).is_ok());
    assert_validation(XyColor::new(-0.01, 0.5).map(|_| ()), "color xy.x");
    assert_validation(XyColor::new(0.5, 1.01).map(|_| ()), "color xy.y");
    assert_validation(XyColor::new(f64::NAN, 0.5).map(|_| ()), "color xy.x");
    let out_of_range_color: LightState =
        serde_json::from_str(r#"{"color":{"xy":{"x":0.5,"y":1.01}}}"#).expect("color state");
    assert_validation(out_of_range_color.validate(), "color xy.y");

    assert!(ColorTemperatureState::new(153).is_ok());
    assert!(ColorTemperatureState::new(500).is_ok());
    assert_validation(ColorTemperatureState::new(152).map(|_| ()), "mirek");
    assert_validation(ColorTemperatureState::new(501).map(|_| ()), "mirek");
    let out_of_range_mirek: LightState =
        serde_json::from_str(r#"{"color_temperature":{"mirek":501}}"#).expect("mirek state");
    assert_validation(out_of_range_mirek.validate(), "mirek");

    assert!(DimmingDelta::new(DeltaAction::Up).validate().is_ok());
    assert!(
        DimmingDelta::new(DeltaAction::Down)
            .with_brightness_delta(0.0)
            .is_ok()
    );
    assert!(
        DimmingDelta::new(DeltaAction::Up)
            .with_brightness_delta(100.0)
            .is_ok()
    );
    assert_validation(
        DimmingDelta::new(DeltaAction::Up)
            .with_brightness_delta(-0.1)
            .map(|_| ()),
        "brightness_delta",
    );
    assert_validation(
        DimmingDelta::new(DeltaAction::Up)
            .with_brightness_delta(100.1)
            .map(|_| ()),
        "brightness_delta",
    );

    assert!(DynamicsState::new().with_duration(0).validate().is_ok());
    assert!(
        DynamicsState::new()
            .with_duration(400)
            .with_speed(0.0)
            .is_ok()
    );
    assert!(
        DynamicsState::new()
            .with_duration(400)
            .with_speed(1.0)
            .is_ok()
    );
    assert_validation(
        DynamicsState::new().with_speed(-0.1).map(|_| ()),
        "dynamics speed",
    );
    assert_validation(
        DynamicsState::new().with_speed(1.1).map(|_| ()),
        "dynamics speed",
    );
    assert_validation(
        DynamicsState::new().validate(),
        "dynamics must set duration or speed",
    );
    let bad_speed: LightState =
        serde_json::from_str(r#"{"dynamics":{"duration":100,"speed":1.5}}"#).expect("dynamics state");
    assert_validation(bad_speed.validate(), "dynamics speed");

    let color_one = ColorState::new(XyColor::new(0.1, 0.2).expect("xy"));
    let color_two = ColorState::new(XyColor::new(0.3, 0.4).expect("xy"));
    assert!(
        SignalingState::new(Signal::OnOff)
            .with_duration(0)
            .is_ok()
    );
    assert!(
        SignalingState::new(Signal::OnOff)
            .with_duration(65_534_000)
            .is_ok()
    );
    assert_validation(
        SignalingState::new(Signal::OnOff)
            .with_duration(65_534_001)
            .map(|_| ()),
        "signaling duration",
    );
    assert_validation(
        SignalingState::new(Signal::OnOffColor)
            .with_colors(vec![])
            .map(|_| ()),
        "signaling color",
    );
    assert!(
        SignalingState::new(Signal::OnOffColor)
            .with_colors(vec![color_one])
            .is_ok()
    );
    assert!(
        SignalingState::new(Signal::Alternating)
            .with_colors(vec![color_one, color_two])
            .is_ok()
    );
    assert_validation(
        SignalingState::new(Signal::Alternating)
            .with_colors(vec![color_one, color_two, color_one])
            .map(|_| ()),
        "signaling color",
    );
    let bad_signal_color: LightState = serde_json::from_str(
        r#"{"signaling":{"signal":"on_off_color","color":[{"xy":{"x":2.0,"y":0.5}}]}}"#,
    )
    .expect("signaling state");
    assert_validation(bad_signal_color.validate(), "color xy.x");

    assert!(GradientState::new(gradient_points(2)).is_ok());
    assert!(GradientState::new(gradient_points(5)).is_ok());
    assert_validation(
        GradientState::new(gradient_points(1)).map(|_| ()),
        "gradient points",
    );
    assert_validation(
        GradientState::new(gradient_points(6)).map(|_| ()),
        "gradient points",
    );
    let bad_gradient_point: LightState = serde_json::from_str(
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}}},{"color":{"xy":{"x":1.5,"y":0.4}}}]}}"#,
    )
    .expect("gradient state");
    assert_validation(bad_gradient_point.validate(), "color xy.x");

    let bad_recall: SceneRecall =
        serde_json::from_str(r#"{"action":"active","dimming":{"brightness":101.0}}"#)
            .expect("recall");
    assert_validation(bad_recall.validate(), "dimming brightness");
    assert!(
        serde_json::from_str::<SceneRecall>(r#"{"action":"active","duration":-1}"#).is_err()
    );
}

#[test]
fn enum_values_use_bridge_wire_names() {
    let effects = [
        (Effect::Prism, "prism"),
        (Effect::Opal, "opal"),
        (Effect::Glisten, "glisten"),
        (Effect::Sparkle, "sparkle"),
        (Effect::Fire, "fire"),
        (Effect::Candle, "candle"),
        (Effect::NoEffect, "no_effect"),
        (Effect::Underwater, "underwater"),
        (Effect::Cosmos, "cosmos"),
        (Effect::Sunbeam, "sunbeam"),
        (Effect::Enchant, "enchant"),
    ];
    for (effect, wire) in effects {
        assert_eq!(
            serde_json::to_value(EffectsState::new(effect)).expect("effects"),
            json!({"effect": wire})
        );
    }
    let modes = [
        (
            GradientMode::InterpolatedPalette,
            "interpolated_palette",
        ),
        (
            GradientMode::InterpolatedPaletteMirrored,
            "interpolated_palette_mirrored",
        ),
        (GradientMode::RandomPixelated, "random_pixelated"),
        (GradientMode::SegmentedPalette, "segmented_palette"),
    ];
    for (mode, wire) in modes {
        let gradient = GradientState::new(gradient_points(2))
            .expect("gradient")
            .with_mode(mode);
        assert_eq!(
            serde_json::to_value(&gradient).expect("gradient")["mode"],
            json!(wire)
        );
    }
    let signals = [
        (Signal::NoSignal, "no_signal"),
        (Signal::OnOff, "on_off"),
        (Signal::OnOffColor, "on_off_color"),
        (Signal::Alternating, "alternating"),
    ];
    for (signal, wire) in signals {
        assert_eq!(
            serde_json::to_value(SignalingState::new(signal)).expect("signaling"),
            json!({"signal": wire})
        );
    }
    let delta_actions = [
        (DeltaAction::Up, "up"),
        (DeltaAction::Down, "down"),
        (DeltaAction::Stop, "stop"),
    ];
    for (action, wire) in delta_actions {
        assert_eq!(
            serde_json::to_value(DimmingDelta::new(action)).expect("dimming delta"),
            json!({"action": wire})
        );
    }
    let recall_actions = [
        (RecallAction::Active, "active"),
        (RecallAction::DynamicPalette, "dynamic_palette"),
        (RecallAction::Static, "static"),
    ];
    for (action, wire) in recall_actions {
        assert_eq!(
            serde_json::to_value(SceneRecall::new(action)).expect("recall"),
            json!({"action": wire})
        );
    }
    assert_eq!(
        serde_json::to_value(AlertState::new(AlertAction::Breathe)).expect("alert"),
        json!({"action": "breathe"})
    );
}

#[test]
fn mutually_exclusive_fields_are_rejected() {
    let dimming = DimmingState::new(50.0).expect("dimming");
    let delta = DimmingDelta::new(DeltaAction::Up);
    let color = ColorState::new(XyColor::new(0.2, 0.3).expect("xy"));
    let temperature = ColorTemperatureState::new(300).expect("mirek");
    assert!(LightState::new().with_dimming(dimming).validate().is_ok());
    assert!(
        LightState::new()
            .with_dimming_delta(delta)
            .validate()
            .is_ok()
    );
    assert_validation(
        LightState::new()
            .with_dimming(dimming)
            .with_dimming_delta(delta)
            .validate(),
        "dimming and dimming_delta are mutually exclusive",
    );
    assert!(LightState::new().with_color(color).validate().is_ok());
    assert!(
        LightState::new()
            .with_color_temperature(temperature)
            .validate()
            .is_ok()
    );
    assert_validation(
        LightState::new()
            .with_color(color)
            .with_color_temperature(temperature)
            .validate(),
        "color and color_temperature are mutually exclusive",
    );
    assert!(
        GroupedLightState::new()
            .with_dimming(dimming)
            .validate()
            .is_ok()
    );
    assert_validation(
        GroupedLightState::new()
            .with_dimming(dimming)
            .with_dimming_delta(delta)
            .validate(),
        "dimming and dimming_delta are mutually exclusive",
    );
    assert!(
        GroupedLightState::new()
            .with_color(color)
            .validate()
            .is_ok()
    );
    assert_validation(
        GroupedLightState::new()
            .with_color(color)
            .with_color_temperature(temperature)
            .validate(),
        "color and color_temperature are mutually exclusive",
    );
    let speed_only = DynamicsState::new().with_speed(0.5).expect("dynamics");
    assert!(
        LightState::new()
            .with_dynamics(speed_only)
            .validate()
            .is_ok()
    );
    assert_validation(
        GroupedLightState::new()
            .with_dynamics(speed_only)
            .validate(),
        "grouped light dynamics supports duration only",
    );
    let grouped_speed_serde: GroupedLightState =
        serde_json::from_str(r#"{"dynamics":{"speed":0.5}}"#).expect("grouped dynamics");
    assert_validation(
        grouped_speed_serde.validate(),
        "grouped light dynamics supports duration only",
    );
    assert!(
        GroupedLightState::new()
            .with_dynamics(DynamicsState::new().with_duration(300))
            .validate()
            .is_ok()
    );
}

#[test]
fn unknown_read_only_and_invalid_enum_fields_are_rejected() {
    for body in [
        r#"{"unknown":{}}"#,
        r#"{"type":"light"}"#,
        r#"{"on":{"on":true,"extra":1}}"#,
        r#"{"dimming":{"brightness":50.0,"min_dim_level":0.0}}"#,
        r#"{"dimming_delta":{"action":"up","extra":true}}"#,
        r#"{"color":{"xy":{"x":0.2,"y":0.3},"gamut_type":"C"}}"#,
        r#"{"color":{"xy":{"x":0.2,"y":0.3,"z":0.1}}}"#,
        r#"{"color_temperature":{"mirek":300,"mirek_valid":true}}"#,
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}},"extra":true}]}}"#,
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}}},{"color":{"xy":{"x":0.3,"y":0.4}}}],"extra":1}}"#,
        r#"{"effects":{"effect":"sparkle","extra":true}}"#,
        r#"{"alert":{"action":"breathe","extra":true}}"#,
        r#"{"dynamics":{"duration":100,"extra":1}}"#,
        r#"{"signaling":{"signal":"on_off","colors":[]}}"#,
        r#"{"effects":{"effect":"disco"}}"#,
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}}},{"color":{"xy":{"x":0.3,"y":0.4}}}],"mode":"spiral"}}"#,
        r#"{"signaling":{"signal":"disco"}}"#,
        r#"{"alert":{"action":"none"}}"#,
        r#"{"dimming_delta":{"action":"sideways"}}"#,
    ] {
        assert!(
            serde_json::from_str::<LightState>(body).is_err(),
            "expected rejection for {body}"
        );
    }
    for body in [
        r#"{"unknown":true}"#,
        r#"{"on":{"on":true,"extra":1}}"#,
        r#"{"gradient":{"points":[{"color":{"xy":{"x":0.1,"y":0.2}}},{"color":{"xy":{"x":0.3,"y":0.4}}}]}}"#,
        r#"{"effects":{"effect":"sparkle"}}"#,
    ] {
        assert!(
            serde_json::from_str::<GroupedLightState>(body).is_err(),
            "expected grouped rejection for {body}"
        );
    }
    for body in [
        r#"{"action":"active","extra":true}"#,
        r#"{"action":"unknown"}"#,
        r#"{"recall":{"action":"active"}}"#,
        r#"{"action":"active","dimming":{"brightness":50.0,"extra":true}}"#,
    ] {
        assert!(
            serde_json::from_str::<SceneRecall>(body).is_err(),
            "expected recall rejection for {body}"
        );
    }
}

#[test]
fn scene_recall_roundtrips_and_validates() {
    let active = SceneRecall::new(RecallAction::Active);
    assert_eq!(recall_value(&active), json!({"action": "active"}));
    assert!(active.validate().is_ok());
    let dynamic = SceneRecall::new(RecallAction::DynamicPalette)
        .with_duration(400)
        .with_dimming(DimmingState::new(70.0).expect("dimming"));
    assert_eq!(
        recall_value(&dynamic),
        json!({
            "action": "dynamic_palette",
            "duration": 400,
            "dimming": {"brightness": 70.0}
        })
    );
    assert_eq!(
        recall_value(&SceneRecall::new(RecallAction::Static)),
        json!({"action": "static"})
    );
    let serialized = serde_json::to_string(&dynamic).expect("serialize recall");
    let parsed: SceneRecall = serde_json::from_str(&serialized).expect("parse recall");
    assert_eq!(parsed, dynamic);
    assert_eq!(parsed.action(), RecallAction::DynamicPalette);
    assert_eq!(parsed.duration(), Some(400));
    assert_eq!(parsed.dimming().expect("dimming").brightness(), 70.0);
    assert!(parsed.validate().is_ok());
}

#[test]
fn transition_duration_cap_is_enforced_for_dynamics_and_scene_recall() {
    assert_eq!(MAX_TRANSITION_DURATION_MS, 6_000_000);
    let max_dynamics = DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS);
    assert!(
        LightState::new()
            .with_dynamics(max_dynamics)
            .validate()
            .is_ok()
    );
    assert!(
        GroupedLightState::new()
            .with_dynamics(max_dynamics)
            .validate()
            .is_ok()
    );
    assert!(
        SceneRecall::new(RecallAction::DynamicPalette)
            .with_duration(MAX_TRANSITION_DURATION_MS)
            .validate()
            .is_ok()
    );

    let over = DynamicsState::new().with_duration(MAX_TRANSITION_DURATION_MS + 1);
    assert_validation(
        LightState::new().with_dynamics(over).validate(),
        "6000000",
    );
    assert_validation(
        GroupedLightState::new().with_dynamics(over).validate(),
        "6000000",
    );
    assert_validation(
        SceneRecall::new(RecallAction::DynamicPalette)
            .with_duration(MAX_TRANSITION_DURATION_MS + 1)
            .validate(),
        "6000000",
    );
}


fn map_value(value: Value) -> Map<String, Value> {
    value.as_object().expect("object").clone()
}

#[test]
fn smart_scene_requests_validate_structure_and_serialize() {
    let valid = json!({
        "metadata": {"name": "Ramp"},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday", "wednesday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 0, "second": 0}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 600000,
        "recall": {"action": "activate"}
    });
    let request: SmartSceneCreate =
        serde_json::from_value(valid.clone()).expect("smart scene create");
    request.validate().expect("valid smart scene create");
    let serialized = serde_json::to_value(&request).expect("serialize smart scene create");
    assert_eq!(serialized["metadata"]["name"], "Ramp");
    assert_eq!(serialized["group"]["rtype"], "room");
    assert_eq!(serialized["week_timeslots"][0]["recurrence"][0], "monday");
    assert_eq!(serialized["recall"]["action"], "activate");
    assert_eq!(serialized["transition_duration"], 600000);
    assert!(serialized.get("state").is_none());
    assert_eq!(request.metadata().name(), Some("Ramp"));
    assert_eq!(request.group().rtype(), "room");
    assert_eq!(request.week_timeslots().len(), 1);
    assert_eq!(request.transition_duration(), Some(600000));
    assert!(request.recall().is_some());

    let mut missing_name = valid.clone();
    missing_name["metadata"]
        .as_object_mut()
        .expect("metadata")
        .remove("name");
    let mut empty_name = valid.clone();
    empty_name["metadata"]["name"] = json!("   ");
    let mut long_name = valid.clone();
    long_name["metadata"]["name"] = json!("a".repeat(MAX_RESOURCE_NAME_LEN + 1));
    let mut wrong_group = valid.clone();
    wrong_group["group"]["rtype"] = json!("light");
    let mut empty_week = valid.clone();
    empty_week["week_timeslots"] = json!([]);
    let mut empty_recurrence = valid.clone();
    empty_recurrence["week_timeslots"][0]["recurrence"] = json!([]);
    let mut repeated_recurrence = valid.clone();
    repeated_recurrence["week_timeslots"][0]["recurrence"] = json!(["monday", "monday"]);
    let mut empty_timeslots = valid.clone();
    empty_timeslots["week_timeslots"][0]["timeslots"] = json!([]);
    let mut missing_time_object = valid.clone();
    missing_time_object["week_timeslots"][0]["timeslots"][0]["start_time"] = json!({"kind": "time"});
    let mut missing_minute = valid.clone();
    missing_minute["week_timeslots"][0]["timeslots"][0]["start_time"]["time"] = json!({"hour": 7});
    let mut bad_hour = valid.clone();
    bad_hour["week_timeslots"][0]["timeslots"][0]["start_time"]["time"]["hour"] = json!(24);
    let mut bad_minute = valid.clone();
    bad_minute["week_timeslots"][0]["timeslots"][0]["start_time"]["time"]["minute"] = json!(60);
    let mut bad_second = valid.clone();
    bad_second["week_timeslots"][0]["timeslots"][0]["start_time"]["time"]["second"] = json!(60);
    let mut sunrise_with_time = valid.clone();
    sunrise_with_time["week_timeslots"][0]["timeslots"][0]["start_time"] =
        json!({"kind": "sunrise", "time": {"hour": 7, "minute": 0}});
    let mut wrong_target = valid.clone();
    wrong_target["week_timeslots"][0]["timeslots"][0]["target"]["rtype"] = json!("light");
    let mut over_cap = valid.clone();
    over_cap["transition_duration"] = json!(MAX_TRANSITION_DURATION_MS + 1);

    let cases = vec![
        ("metadata.name", missing_name),
        ("metadata.name", empty_name),
        ("metadata.name", long_name),
        ("group rtype", wrong_group),
        ("week_timeslots", empty_week),
        ("recurrence", empty_recurrence),
        ("repeat", repeated_recurrence),
        ("timeslots", empty_timeslots),
        ("time object", missing_time_object),
        ("hour and minute", missing_minute),
        ("hour must be at most 23", bad_hour),
        ("minute must be at most 59", bad_minute),
        ("second must be at most 59", bad_second),
        ("must be omitted", sunrise_with_time),
        ("target rtype", wrong_target),
        ("6000000", over_cap),
    ];
    for (needle, value) in cases {
        let request: SmartSceneCreate =
            serde_json::from_value(value).expect("decode invalid smart scene");
        assert_validation(request.validate(), needle);
    }

    let mut unknown_state = valid.clone();
    unknown_state["state"] = json!("active");
    assert!(serde_json::from_value::<SmartSceneCreate>(unknown_state).is_err());
    let mut bad_kind = valid.clone();
    bad_kind["week_timeslots"][0]["timeslots"][0]["start_time"]["kind"] = json!("dawn");
    assert!(serde_json::from_value::<SmartSceneCreate>(bad_kind).is_err());
    let mut bad_day = valid.clone();
    bad_day["week_timeslots"][0]["recurrence"] = json!(["funday"]);
    assert!(serde_json::from_value::<SmartSceneCreate>(bad_day).is_err());
    let mut bad_recall = valid.clone();
    bad_recall["recall"]["action"] = json!("start");
    assert!(serde_json::from_value::<SmartSceneCreate>(bad_recall).is_err());

    let update: SmartSceneUpdate =
        serde_json::from_value(json!({"transition_duration": 420000})).expect("update");
    update.validate().expect("valid update");
    assert_eq!(
        serde_json::to_value(&update).expect("serialize update"),
        json!({"transition_duration": 420000})
    );
    assert_eq!(update.transition_duration(), Some(420000));

    let empty_update: SmartSceneUpdate =
        serde_json::from_value(json!({})).expect("empty update");
    assert_validation(empty_update.validate(), "at least one field");
    let bad_update: SmartSceneUpdate =
        serde_json::from_value(json!({"metadata": {"name": ""}})).expect("bad update");
    assert_validation(bad_update.validate(), "metadata.name");
    let bad_update_week: SmartSceneUpdate =
        serde_json::from_value(json!({"week_timeslots": []})).expect("bad week update");
    assert_validation(bad_update_week.validate(), "week_timeslots");
    let recall_update: SmartSceneUpdate =
        serde_json::from_value(json!({"recall": {"action": "deactivate"}})).expect("recall update");
    recall_update.validate().expect("valid recall update");
    assert!(serde_json::from_value::<SmartSceneUpdate>(json!({"state": "active"})).is_err());
    assert!(serde_json::from_value::<SmartSceneUpdate>(json!({"group": {"rid": "room-1", "rtype": "room"}})).is_err());
}

#[test]
fn scene_create_validates_name_group_actions_and_speed() {
    let valid = json!({
        "metadata": {"name": "Evening"},
        "group": {"rid": "zone-1", "rtype": "zone"},
        "actions": [
            {
                "target": {"rid": "light-1", "rtype": "light"},
                "action": {"on": {"on": true}, "dimming": {"brightness": 40.0}}
            },
            {
                "target": {"rid": "light-2", "rtype": "light"},
                "action": {"color_temperature": {"mirek": 300}, "dynamics": {"duration": 6000000}}
            }
        ],
        "speed": 0.5,
        "auto_dynamic": true
    });
    let request: SceneCreate = serde_json::from_value(valid.clone()).expect("scene create");
    request.validate().expect("valid scene create");
    let serialized = serde_json::to_value(&request).expect("serialize scene create");
    assert_eq!(serialized["metadata"]["name"], "Evening");
    assert_eq!(serialized["group"]["rtype"], "zone");
    assert_eq!(serialized["actions"].as_array().expect("actions").len(), 2);
    assert!(serialized["actions"][0]["action"].get("color").is_none());
    assert_eq!(serialized["speed"], 0.5);
    assert_eq!(serialized["auto_dynamic"], true);
    assert_eq!(request.metadata().name(), Some("Evening"));
    assert_eq!(request.actions().len(), 2);
    assert_eq!(request.speed(), Some(0.5));

    let mut missing_name = valid.clone();
    missing_name["metadata"]
        .as_object_mut()
        .expect("metadata")
        .remove("name");
    let mut wrong_group = valid.clone();
    wrong_group["group"]["rtype"] = json!("light");
    let mut wrong_target = valid.clone();
    wrong_target["actions"][0]["target"]["rtype"] = json!("room");
    let mut empty_action = valid.clone();
    empty_action["actions"][0]["action"] = json!({});
    let mut mutually_exclusive = valid.clone();
    mutually_exclusive["actions"][0]["action"]["color"] = json!({"xy": {"x": 0.3, "y": 0.3}});
    mutually_exclusive["actions"][0]["action"]["color_temperature"] = json!({"mirek": 300});
    let mut bad_brightness = valid.clone();
    bad_brightness["actions"][0]["action"]["dimming"]["brightness"] = json!(101.0);
    let mut bad_color = valid.clone();
    bad_color["actions"][0]["action"]["color"] = json!({"xy": {"x": 1.5, "y": 0.2}});
    let mut bad_mirek = valid.clone();
    bad_mirek["actions"][1]["action"]["color_temperature"]["mirek"] = json!(100);
    let mut bad_gradient = valid.clone();
    bad_gradient["actions"][0]["action"]["gradient"] =
        json!({"points": [{"color": {"xy": {"x": 0.1, "y": 0.2}}}]});
    let mut dynamics_speed = valid.clone();
    dynamics_speed["actions"][1]["action"]["dynamics"] = json!({"speed": 0.5});
    let mut dynamics_over_cap = valid.clone();
    dynamics_over_cap["actions"][1]["action"]["dynamics"] =
        json!({"duration": MAX_TRANSITION_DURATION_MS + 1});
    let mut bad_speed_high = valid.clone();
    bad_speed_high["speed"] = json!(1.1);
    let mut bad_speed_low = valid.clone();
    bad_speed_low["speed"] = json!(-0.1);

    let cases = vec![
        ("metadata.name", missing_name),
        ("scene group rtype", wrong_group),
        ("scene action target rtype", wrong_target),
        ("at least one field", empty_action),
        ("mutually exclusive", mutually_exclusive),
        ("dimming brightness", bad_brightness),
        ("color xy.x", bad_color),
        ("color_temperature mirek", bad_mirek),
        ("gradient points", bad_gradient),
        ("supports duration only", dynamics_speed),
        ("6000000", dynamics_over_cap),
        ("scene speed", bad_speed_high),
        ("scene speed", bad_speed_low),
    ];
    for (needle, value) in cases {
        let request: SceneCreate = serde_json::from_value(value).expect("decode invalid scene");
        assert_validation(request.validate(), needle);
    }
    let mut unknown_action_field = valid.clone();
    unknown_action_field["actions"][0]["action"]["dimming_delta"] =
        json!({"action": "up"});
    assert!(serde_json::from_value::<SceneCreate>(unknown_action_field).is_err());
}

#[test]
fn behavior_instance_requests_enforce_required_fields_and_metadata() {
    let valid = json!({
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"where": []},
        "metadata": {"name": "Wake"}
    });
    let request: BehaviorInstanceCreate =
        serde_json::from_value(valid).expect("behavior instance create");
    request.validate().expect("valid behavior instance create");
    assert_eq!(request.script_id().as_str(), "script-1");
    assert!(request.enabled());
    assert!(request.configuration().contains_key("where"));
    assert_eq!(
        request.metadata().and_then(|metadata| metadata.name()),
        Some("Wake")
    );
    let serialized = serde_json::to_value(&request).expect("serialize behavior instance create");
    assert_eq!(serialized["script_id"], "script-1");
    assert_eq!(serialized["enabled"], true);
    assert_eq!(serialized["configuration"]["where"], json!([]));

    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"enabled": true, "configuration": {}})
    )
    .expect_err("missing script_id")
    .to_string()
    .contains("missing field `script_id`"));
    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"script_id": "script-1", "configuration": {}})
    )
    .expect_err("missing enabled")
    .to_string()
    .contains("missing field `enabled`"));
    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"script_id": "script-1", "enabled": true})
    )
    .expect_err("missing configuration")
    .to_string()
    .contains("missing field `configuration`"));
    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"script_id": "script-1", "enabled": "yes", "configuration": {}})
    )
    .is_err());
    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"script_id": "script-1", "enabled": true, "configuration": []})
    )
    .is_err());
    assert!(serde_json::from_value::<BehaviorInstanceCreate>(
        json!({"script_id": "script-1", "enabled": true, "configuration": {}, "state": {}})
    )
    .is_err());

    for metadata in [json!({}), json!({"name": ""}), json!({"name": "a".repeat(MAX_RESOURCE_NAME_LEN + 1)})] {
        let request: BehaviorInstanceCreate = serde_json::from_value(json!({
            "script_id": "script-1",
            "enabled": true,
            "configuration": {},
            "metadata": metadata
        }))
        .expect("behavior instance create with metadata");
        assert_validation(request.validate(), "metadata.name");
    }

    let empty_update: BehaviorInstanceUpdate =
        serde_json::from_value(json!({})).expect("empty update");
    assert_validation(empty_update.validate(), "at least one field");
    let update: BehaviorInstanceUpdate =
        serde_json::from_value(json!({"enabled": false})).expect("update");
    update.validate().expect("valid update");
    assert_eq!(update.enabled(), Some(false));
    let config_update: BehaviorInstanceUpdate =
        serde_json::from_value(json!({"configuration": {"where": []}})).expect("config update");
    config_update.validate().expect("valid config update");
    assert!(config_update.configuration().is_some());
    let bad_update: BehaviorInstanceUpdate =
        serde_json::from_value(json!({"metadata": {"name": ""}})).expect("bad update");
    assert_validation(bad_update.validate(), "metadata.name");
    assert!(serde_json::from_value::<BehaviorInstanceUpdate>(json!({"script_id": "script-1"})).is_err());
}

#[test]
fn configuration_schema_subset_validator_handles_supported_constructs() {
    let schema = map_value(json!({
        "type": "object",
        "required": ["name", "mode"],
        "properties": {
            "name": {"type": "string"},
            "mode": {"type": "string", "enum": ["wakeup", "sleep"]},
            "count": {"type": "integer"},
            "ratio": {"type": "number"},
            "enabled": {"type": "boolean"},
            "flags": {"type": "array", "items": {"type": "boolean"}},
            "nested": {
                "type": "object",
                "required": ["x"],
                "properties": {"x": {"type": "number"}},
                "additionalProperties": false
            }
        },
        "additionalProperties": false
    }));

    let valid = map_value(json!({
        "name": "Wake",
        "mode": "wakeup",
        "count": 2,
        "ratio": 1.5,
        "enabled": true,
        "flags": [true, false],
        "nested": {"x": 0.5}
    }));
    assert_eq!(
        validate_behavior_configuration(&schema, &valid),
        ConfigurationValidation::Valid
    );

    let missing = map_value(json!({"mode": "wakeup"}));
    match validate_behavior_configuration(&schema, &missing) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors.iter().any(|error| error.contains("configuration.name is required")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let invalid = map_value(json!({
        "name": "Wake",
        "mode": "sleep",
        "count": "2",
        "ratio": 1.5,
        "enabled": true,
        "flags": [true, 1],
        "nested": {"x": 0.5, "extra": 1},
        "extra": "nope"
    }));
    match validate_behavior_configuration(&schema, &invalid) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.count must be an integer")));
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.flags[1] must be a boolean")));
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.nested.extra is not allowed")));
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.extra is not allowed")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let bad_enum = map_value(json!({"name": "Wake", "mode": "nap"}));
    match validate_behavior_configuration(&schema, &bad_enum) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.mode must be one of the allowed values")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let extra_schema = map_value(json!({
        "type": "object",
        "additionalProperties": {"type": "string"}
    }));
    assert_eq!(
        validate_behavior_configuration(&extra_schema, &map_value(json!({"a": "x", "b": "y"}))),
        ConfigurationValidation::Valid
    );
    match validate_behavior_configuration(&extra_schema, &map_value(json!({"a": 1}))) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.a must be a string")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let closed = map_value(json!({"type": "object", "additionalProperties": false}));
    assert_eq!(
        validate_behavior_configuration(&closed, &Map::new()),
        ConfigurationValidation::Valid
    );
    match validate_behavior_configuration(&closed, &map_value(json!({"x": 1}))) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration.x is not allowed")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let string_schema = map_value(json!({"type": "string"}));
    match validate_behavior_configuration(&string_schema, &Map::new()) {
        ConfigurationValidation::Invalid(errors) => {
            assert!(errors
                .iter()
                .any(|error| error.contains("configuration must be a string")));
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let annotations = map_value(json!({
        "$schema": "http://json-schema.org/draft-07/schema#",
        "$id": "wakeup",
        "title": "Wake up",
        "description": "Wake up configuration",
        "type": "object",
        "properties": {"minutes": {"type": "integer", "default": 20}},
        "examples": [{"minutes": 20}]
    }));
    assert_eq!(
        validate_behavior_configuration(&annotations, &map_value(json!({"minutes": 10}))),
        ConfigurationValidation::Valid
    );
}

#[test]
fn configuration_schema_subset_validator_bounds_and_unsupported_constructs() {
    let compatible = map_value(json!({"type": "object"}));
    let unsupported_schemas = vec![
        json!({"type": "object", "properties": {"x": {"oneOf": [{"type": "string"}]}}}),
        json!({"type": "object", "properties": {"x": {"type": "string", "minimum": 1}}}),
        json!({"type": "object", "properties": {"x": {"$ref": "#/x"}}}),
        json!({"type": "object", "properties": []}),
        json!({"type": "object", "required": "name"}),
        json!({"type": "object", "required": [1]}),
        json!({"type": "object", "enum": "yes"}),
        json!({"type": "object", "items": true}),
        json!({"type": "object", "additionalProperties": 1}),
        json!({"type": ["object", "null"]}),
        json!({"type": "date"}),
        json!({"type": "object", "properties": {"x": true}}),
    ];
    for schema in unsupported_schemas {
        let schema = map_value(schema);
        match validate_behavior_configuration(&schema, &Map::new()) {
            ConfigurationValidation::Unsupported(_) => {}
            other => panic!("expected unsupported, got {other:?}"),
        }
    }

    let mut deep_schema = json!({"type": "string"});
    for _ in 0..(MAX_CONFIGURATION_SCHEMA_DEPTH + 2) {
        deep_schema = json!({"type": "object", "properties": {"nested": deep_schema}});
    }
    match validate_behavior_configuration(&map_value(deep_schema), &Map::new()) {
        ConfigurationValidation::Unsupported(reason) => assert!(reason.contains("nesting")),
        other => panic!("expected unsupported depth, got {other:?}"),
    }

    let mut wide = Map::new();
    for index in 0..1100 {
        wide.insert(format!("field{index}"), json!({"type": "string"}));
    }
    let wide_schema = map_value(json!({"type": "object", "properties": wide}));
    match validate_behavior_configuration(&wide_schema, &Map::new()) {
        ConfigurationValidation::Unsupported(reason) => assert!(reason.contains("too large")),
        other => panic!("expected unsupported size, got {other:?}"),
    }

    let mut many_errors_schema = Map::new();
    let mut many_errors_config = Map::new();
    for index in 0..20 {
        many_errors_schema.insert(format!("field{index}"), json!({"type": "string"}));
        many_errors_config.insert(format!("field{index}"), json!(index));
    }
    let many_errors_schema = map_value(json!({
        "type": "object",
        "properties": many_errors_schema
    }));
    match validate_behavior_configuration(&many_errors_schema, &many_errors_config) {
        ConfigurationValidation::Invalid(errors) => {
            assert_eq!(errors.len(), MAX_CONFIGURATION_ERRORS);
        }
        other => panic!("expected invalid, got {other:?}"),
    }

    let array_schema = map_value(json!({"type": "object", "properties": {"list": {"type": "array", "items": {"type": "string"}}}}));
    let huge_list = json!({"list": (0..5000).collect::<Vec<u32>>()});
    match validate_behavior_configuration(&array_schema, &map_value(huge_list)) {
        ConfigurationValidation::Unsupported(reason) => assert!(reason.contains("too large")),
        other => panic!("expected unsupported steps, got {other:?}"),
    }

    assert_eq!(
        validate_behavior_configuration(&compatible, &Map::new()),
        ConfigurationValidation::Valid
    );
}

#[test]
fn group_write_models_validate_metadata_archetype_and_children() {
    assert_eq!(RoomArchetype::ALL.len(), 40);
    for archetype in RoomArchetype::ALL {
        assert_eq!(
            RoomArchetype::parse(archetype.as_str()).expect("parse archetype"),
            archetype
        );
        assert_eq!(archetype.to_string(), archetype.as_str());
        assert_eq!(
            serde_json::to_value(archetype).expect("serialize archetype"),
            json!(archetype.as_str())
        );
    }
    assert_eq!(
        serde_json::to_value(RoomArchetype::TopFloor).expect("serialize archetype"),
        json!("top_floor")
    );
    assert_eq!(
        serde_json::to_value(RoomArchetype::Tv).expect("serialize archetype"),
        json!("tv")
    );
    let error = RoomArchetype::parse("ballroom").expect_err("unknown archetype");
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert!(error.context().contains("archetype"));
    assert!(serde_json::from_value::<RoomArchetype>(json!("ballroom")).is_err());

    let room_value = json!({
        "metadata": {
            "name": "Living",
            "archetype": "living_room",
            "appdata": "app-data",
            "image": {"rid": "image-1", "rtype": "public_image"}
        },
        "children": [{"rid": "device-1", "rtype": "device"}]
    });
    let room_create: GroupCreate = serde_json::from_value(room_value.clone()).expect("room create");
    room_create.validate(GroupKind::Room).expect("valid room create");
    assert_eq!(room_create.metadata().name(), Some("Living"));
    assert_eq!(
        room_create.metadata().archetype(),
        Some(RoomArchetype::LivingRoom)
    );
    assert_eq!(room_create.metadata().appdata(), Some("app-data"));
    assert!(room_create.metadata().image().is_some());
    assert_eq!(room_create.children().len(), 1);
    assert_eq!(
        serde_json::to_value(&room_create).expect("serialize room create"),
        room_value
    );
    assert_validation(room_create.validate(GroupKind::Zone), "light");

    let empty_room: GroupCreate = serde_json::from_value(json!({
        "metadata": {"name": "Empty", "archetype": "other"}
    }))
    .expect("empty room create");
    empty_room
        .validate(GroupKind::Room)
        .expect("empty room children allowed");
    assert_eq!(
        serde_json::to_value(&empty_room).expect("serialize empty room"),
        json!({
            "metadata": {"name": "Empty", "archetype": "other"},
            "children": []
        })
    );

    let invalid_creates = vec![
        (
            "metadata.name",
            json!({"metadata": {"archetype": "other"}, "children": []}),
        ),
        (
            "metadata.name",
            json!({"metadata": {"name": "   ", "archetype": "other"}, "children": []}),
        ),
        (
            "metadata.name",
            json!({
                "metadata": {"name": "a".repeat(MAX_RESOURCE_NAME_LEN + 1), "archetype": "other"},
                "children": []
            }),
        ),
        (
            "metadata.archetype",
            json!({"metadata": {"name": "No archetype"}, "children": []}),
        ),
        (
            "metadata.appdata",
            json!({"metadata": {"name": "Blank appdata", "archetype": "other", "appdata": " "}, "children": []}),
        ),
        (
            "metadata.appdata",
            json!({"metadata": {"name": "Long appdata", "archetype": "other", "appdata": "a".repeat(17)}, "children": []}),
        ),
        (
            "device",
            json!({
                "metadata": {"name": "Mixed", "archetype": "other"},
                "children": [{"rid": "light-1", "rtype": "light"}]
            }),
        ),
        (
            "duplicate",
            json!({
                "metadata": {"name": "Duplicates", "archetype": "other"},
                "children": [
                    {"rid": "device-1", "rtype": "device"},
                    {"rid": "device-1", "rtype": "device"}
                ]
            }),
        ),
    ];
    for (needle, value) in invalid_creates {
        let request: GroupCreate =
            serde_json::from_value(value).expect("decode invalid group create");
        assert_validation(request.validate(GroupKind::Room), needle);
    }

    let zone_value = json!({
        "metadata": {"name": "Kitchen lights", "archetype": "kitchen"},
        "children": [{"rid": "light-1", "rtype": "light"}]
    });
    let zone_create: GroupCreate = serde_json::from_value(zone_value).expect("zone create");
    zone_create.validate(GroupKind::Zone).expect("valid zone create");
    assert_validation(zone_create.validate(GroupKind::Room), "device");
    for (needle, value) in [
        (
            "light",
            json!({
                "metadata": {"name": "Zone device", "archetype": "kitchen"},
                "children": [{"rid": "device-1", "rtype": "device"}]
            }),
        ),
        (
            "duplicate",
            json!({
                "metadata": {"name": "Zone duplicates", "archetype": "kitchen"},
                "children": [
                    {"rid": "light-1", "rtype": "light"},
                    {"rid": "light-1", "rtype": "light"}
                ]
            }),
        ),
    ] {
        let request: GroupCreate =
            serde_json::from_value(value).expect("decode invalid zone create");
        assert_validation(request.validate(GroupKind::Zone), needle);
    }

    let mut unknown_metadata = room_value.clone();
    unknown_metadata["metadata"]["unknown"] = json!(true);
    assert!(serde_json::from_value::<GroupCreate>(unknown_metadata).is_err());
    let mut bad_archetype = room_value.clone();
    bad_archetype["metadata"]["archetype"] = json!("ballroom");
    assert!(serde_json::from_value::<GroupCreate>(bad_archetype).is_err());
    let mut unknown_top = room_value;
    unknown_top["unknown"] = json!(true);
    assert!(serde_json::from_value::<GroupCreate>(unknown_top).is_err());

    let metadata_update: GroupUpdate =
        serde_json::from_value(json!({"metadata": {"name": "Renamed"}})).expect("metadata update");
    metadata_update
        .validate(GroupKind::Room)
        .expect("valid metadata update");
    assert_eq!(
        serde_json::to_value(&metadata_update).expect("serialize metadata update"),
        json!({"metadata": {"name": "Renamed"}})
    );
    assert!(metadata_update.metadata().is_some());
    assert!(metadata_update.children().is_none());

    let children_update: GroupUpdate = serde_json::from_value(json!({
        "children": [{"rid": "device-2", "rtype": "device"}]
    }))
    .expect("children update");
    children_update
        .validate(GroupKind::Room)
        .expect("valid children update");
    assert_eq!(
        serde_json::to_value(&children_update).expect("serialize children update"),
        json!({"children": [{"rid": "device-2", "rtype": "device"}]})
    );
    assert!(children_update.metadata().is_none());
    assert_eq!(children_update.children().expect("children").len(), 1);

    let empty_children_update: GroupUpdate =
        serde_json::from_value(json!({"children": []})).expect("empty children update");
    empty_children_update
        .validate(GroupKind::Room)
        .expect("empty room children update allowed");
    empty_children_update
        .validate(GroupKind::Zone)
        .expect("empty zone children update allowed");
    assert_eq!(
        serde_json::to_value(&empty_children_update).expect("serialize empty children update"),
        json!({"children": []})
    );

    for (needle, value) in [
        ("at least one field", json!({})),
        ("at least one field", json!({"metadata": {}})),
        ("metadata.name", json!({"metadata": {"name": ""}})),
        ("metadata.appdata", json!({"metadata": {"appdata": ""}})),
    ] {
        let request: GroupUpdate =
            serde_json::from_value(value).expect("decode invalid group update");
        assert_validation(request.validate(GroupKind::Room), needle);
    }
    let wrong_room_children: GroupUpdate =
        serde_json::from_value(json!({"children": [{"rid": "light-1", "rtype": "light"}]}))
            .expect("wrong room children update");
    assert_validation(wrong_room_children.validate(GroupKind::Room), "device");
    let wrong_zone_children: GroupUpdate =
        serde_json::from_value(json!({"children": [{"rid": "device-1", "rtype": "device"}]}))
            .expect("wrong zone children update");
    assert_validation(wrong_zone_children.validate(GroupKind::Zone), "light");
    let duplicate_room_children: GroupUpdate = serde_json::from_value(json!({
        "children": [
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-1", "rtype": "device"}
        ]
    }))
    .expect("duplicate room children update");
    assert_validation(duplicate_room_children.validate(GroupKind::Room), "duplicate");
    let duplicate_zone_children: GroupUpdate = serde_json::from_value(json!({
        "children": [
            {"rid": "light-1", "rtype": "light"},
            {"rid": "light-1", "rtype": "light"}
        ]
    }))
    .expect("duplicate zone children update");
    assert_validation(duplicate_zone_children.validate(GroupKind::Zone), "duplicate");
    assert!(serde_json::from_value::<GroupUpdate>(json!({"unknown": true})).is_err());
    assert!(
        serde_json::from_value::<GroupUpdate>(json!({"metadata": {"archetype": "ballroom"}}))
            .is_err()
    );
    assert!(
        serde_json::from_value::<GroupUpdate>(json!({"metadata": {"unknown": true}})).is_err()
    );

    let metadata = GroupMetadataInput::new("Kitchen")
        .with_archetype(RoomArchetype::Kitchen)
        .with_appdata("data");
    let create = GroupCreate::new(metadata, Vec::new());
    create.validate(GroupKind::Room).expect("programmatic room create");
    assert!(!create.metadata().is_empty());
    let update = GroupUpdate::new().with_metadata(
        GroupMetadataInput::default().with_archetype(RoomArchetype::Hallway),
    );
    update
        .validate(GroupKind::Zone)
        .expect("programmatic metadata-only update");
    assert_eq!(
        serde_json::to_value(&update).expect("serialize programmatic update"),
        json!({"metadata": {"archetype": "hallway"}})
    );
    assert_validation(
        GroupUpdate::new().validate(GroupKind::Room),
        "at least one field",
    );
}
