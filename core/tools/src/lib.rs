pub mod backend;
pub mod read_tools;
pub mod schema;

pub use backend::{HueBackend, HueResult};
pub use read_tools::{ToolOutcome, execute_tool, execute_tool_json};
pub use schema::{
    BRIDGE_INFO_TOOL, GET_GROUP_TOOL, GET_LIGHT_TOOL, LIST_GROUPS_TOOL, LIST_LIGHTS_TOOL,
    LIST_SCENES_TOOL, ToolDefinition, tool_definitions,
};
