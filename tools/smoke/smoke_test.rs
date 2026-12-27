mod build_info {
    include!(env!("SMOKE_BUILD_INFO_RS"));
}

use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::{json, Value};

struct BridgeSummary {
    id: &'static str,
    lights: u32,
}

impl Serialize for BridgeSummary {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("id", self.id)?;
        map.serialize_entry("lights", &self.lights)?;
        map.end()
    }
}

#[test]
fn serde_json_roundtrips_bridge_summary() {
    let summary = BridgeSummary {
        id: "bridge-1",
        lights: 3,
    };
    let rendered = serde_json::to_string(&summary).expect("serialize");
    assert_eq!(rendered, r#"{"id":"bridge-1","lights":3}"#);
    let parsed: Value = serde_json::from_str(&rendered).expect("parse");
    assert_eq!(parsed, json!({"id": "bridge-1", "lights": 3}));
}

#[test]
fn serde_json_rejects_malformed_payload() {
    assert!(serde_json::from_str::<Value>(r#"{"id":"#).is_err());
}

#[test]
fn generated_build_info_has_unstamped_defaults() {
    assert_eq!(build_info::VERSION, "0.0.0");
    assert_eq!(build_info::COMMIT, "0000000000000000000000000000000000000000");
}
