use libhue::state::{
    AlertAction, AlertState, ColorState, ColorTemperatureState, DeltaAction, DimmingDelta,
    DimmingState, DynamicsState, Effect, EffectsState, GradientMode, GradientPoint, GradientState,
    GroupedLightState, LightState, RecallAction, SceneRecall, Signal, SignalingState, XyColor,
};
use libhue::{ErrorCategory, HueError, MAX_TRANSITION_DURATION_MS};
use serde_json::{Value, json};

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
