use hue_mcp::{
    INSTANCE_NAME, PATH_TXT_KEY, PATH_TXT_VALUE, SERVICE_HOST_NAME, SERVICE_TYPE,
    VERSION_TXT_KEY, VERSION_TXT_VALUE, mdns_txt_json,
};
use serde_json::{Value, json};

#[test]
fn service_identity_and_metadata_use_settled_values() {
    assert_eq!(SERVICE_TYPE, "_hue-lights-mcp._tcp.local.");
    assert_eq!(INSTANCE_NAME, "Hue Lights MCP");
    assert_eq!(SERVICE_HOST_NAME, "hue-lights-mcp.local.");
    assert_eq!(PATH_TXT_KEY, "path");
    assert_eq!(PATH_TXT_VALUE, "/mcp");
    assert_eq!(VERSION_TXT_KEY, "v");
    assert_eq!(VERSION_TXT_VALUE, "1");
    let txt: Value = serde_json::from_str(&mdns_txt_json()).expect("TXT JSON");
    assert_eq!(
        txt,
        json!({
            "path": "/mcp",
            "v": "1",
        })
    );
    assert_eq!(txt.as_object().map(|object| object.len()), Some(2));
}
