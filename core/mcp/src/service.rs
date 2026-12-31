use serde_json::{Map, Value};

pub const SERVICE_TYPE: &str = "_hue-lights-mcp._tcp.local.";
pub const INSTANCE_NAME: &str = "Hue Lights MCP";
pub const SERVICE_HOST_NAME: &str = "hue-lights-mcp.local.";
pub const PATH_TXT_KEY: &str = "path";
pub const PATH_TXT_VALUE: &str = "/mcp";
pub const VERSION_TXT_KEY: &str = "v";
pub const VERSION_TXT_VALUE: &str = "1";

pub fn mdns_txt_json() -> String {
    let mut object = Map::new();
    object.insert(
        PATH_TXT_KEY.to_owned(),
        Value::String(PATH_TXT_VALUE.to_owned()),
    );
    object.insert(
        VERSION_TXT_KEY.to_owned(),
        Value::String(VERSION_TXT_VALUE.to_owned()),
    );
    Value::Object(object).to_string()
}
