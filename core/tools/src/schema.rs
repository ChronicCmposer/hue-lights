use libhue::MAX_RESOURCE_ID_LEN;
use serde_json::{Value, json};

pub const BRIDGE_INFO_TOOL: &str = "hue_bridge_info";
pub const LIST_LIGHTS_TOOL: &str = "hue_list_lights";
pub const GET_LIGHT_TOOL: &str = "hue_get_light";
pub const LIST_GROUPS_TOOL: &str = "hue_list_groups";
pub const GET_GROUP_TOOL: &str = "hue_get_group";
pub const LIST_SCENES_TOOL: &str = "hue_list_scenes";

#[derive(Debug, Clone, PartialEq)]
pub struct ToolDefinition {
    name: String,
    description: String,
    parameters: Value,
}

impl ToolDefinition {
    fn new(name: &str, description: &str, parameters: Value) -> Self {
        Self {
            name: name.to_owned(),
            description: description.to_owned(),
            parameters,
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn description(&self) -> &str {
        &self.description
    }

    pub fn parameters(&self) -> &Value {
        &self.parameters
    }

    pub fn to_json(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": &self.name,
                "description": &self.description,
                "parameters": &self.parameters,
            }
        })
    }
}

fn no_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {},
        "additionalProperties": false,
    })
}

fn id_arguments_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": {
                "type": "string",
                "description": description,
                "minLength": 1,
                "maxLength": MAX_RESOURCE_ID_LEN,
                "pattern": "^[A-Za-z0-9_-]+$",
            }
        },
        "required": ["id"],
        "additionalProperties": false,
    })
}

pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::new(
            BRIDGE_INFO_TOOL,
            "Get Hue bridge metadata such as bridge ID, owner, and time zone.",
            no_arguments_schema(),
        ),
        ToolDefinition::new(
            LIST_LIGHTS_TOOL,
            "List all Hue lights with their current on, brightness, color, and metadata state.",
            no_arguments_schema(),
        ),
        ToolDefinition::new(
            GET_LIGHT_TOOL,
            "Get one Hue light by resource ID.",
            id_arguments_schema("The Hue light resource ID."),
        ),
        ToolDefinition::new(
            LIST_GROUPS_TOOL,
            "List all unified Hue rooms and zones with member light IDs and grouped-light state.",
            no_arguments_schema(),
        ),
        ToolDefinition::new(
            GET_GROUP_TOOL,
            "Get one unified Hue room or zone by resource ID.",
            id_arguments_schema("The Hue room or zone resource ID."),
        ),
        ToolDefinition::new(
            LIST_SCENES_TOOL,
            "List all Hue scenes with their group and action definitions.",
            no_arguments_schema(),
        ),
    ]
}
