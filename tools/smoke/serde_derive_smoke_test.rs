use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LightState {
    id: String,
    on: bool,
    brightness: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    color_xy: Option<[f32; 2]>,
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
struct BridgeSnapshot {
    bridge_id: String,
    lights: Vec<LightState>,
}

#[test]
fn derived_structs_roundtrip_through_serde_json() {
    let snapshot = BridgeSnapshot {
        bridge_id: "bridge-1".to_string(),
        lights: vec![
            LightState {
                id: "light-1".to_string(),
                on: true,
                brightness: 80,
                color_xy: Some([0.32, 0.33]),
            },
            LightState {
                id: "light-2".to_string(),
                on: false,
                brightness: 0,
                color_xy: None,
            },
        ],
    };
    let rendered = serde_json::to_string(&snapshot).expect("serialize");
    let expected = json!({
        "bridge_id": "bridge-1",
        "lights": [
            {"id": "light-1", "on": true, "brightness": 80, "colorXy": [0.32, 0.33]},
            {"id": "light-2", "on": false, "brightness": 0},
        ],
    });
    assert_eq!(
        serde_json::from_str::<Value>(&rendered).expect("parse rendered"),
        expected
    );
    let parsed: BridgeSnapshot = serde_json::from_str(&rendered).expect("deserialize");
    assert_eq!(parsed, snapshot);
}

#[test]
fn derived_deserialize_rejects_unknown_field() {
    let error = serde_json::from_str::<LightState>(
        r#"{"id":"light-1","on":true,"brightness":80,"unknown":1}"#,
    )
    .expect_err("unknown field must fail");
    assert!(error.to_string().contains("unknown field"));
}

#[test]
fn derived_deserialize_reports_missing_required_field() {
    let error =
        serde_json::from_str::<LightState>(r#"{"id":"light-1","on":true}"#)
            .expect_err("missing brightness must fail");
    assert!(error.to_string().contains("missing field `brightness`"));
}
