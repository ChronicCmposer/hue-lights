use libhue::{
    DiagnosticResourceType, GroupKind, MAX_RESOURCE_ID_LEN, MAX_TRANSITION_DURATION_MS,
    RoomArchetype,
};
use libhue::state::{
    AlertAction, BRIGHTNESS_MAX, BRIGHTNESS_MIN, DeltaAction, Effect, GRADIENT_POINTS_MAX,
    GRADIENT_POINTS_MIN, GradientMode, MIREK_MAX, MIREK_MIN, RecallAction, SIGNALING_COLORS_MAX,
    SIGNALING_COLORS_MIN, SIGNALING_DURATION_MAX_MS, SPEED_MAX, SPEED_MIN, Signal, XY_MAX, XY_MIN,
};
use hue_scheduler::{
    DEFAULT_DRIFT_BRIGHTNESS, DEFAULT_DRIFT_MIREK, DEFAULT_DRIFT_XY, MAX_DRIFT_BRIGHTNESS,
    MAX_DRIFT_MIREK, MAX_DRIFT_XY, MAX_JOB_DELAY_MS, OnDrift,
};
use serde_json::{Map, Value, json};

use crate::backend::{GroupMemberKind, TargetKind};

pub const BRIDGE_INFO_TOOL: &str = "hue_bridge_info";
pub const LIST_LIGHTS_TOOL: &str = "hue_list_lights";
pub const GET_LIGHT_TOOL: &str = "hue_get_light";
pub const SET_LIGHT_TOOL: &str = "hue_set_light";
pub const LIST_GROUPS_TOOL: &str = "hue_list_groups";
pub const GET_GROUP_TOOL: &str = "hue_get_group";
pub const SET_GROUP_TOOL: &str = "hue_set_group";
pub const CREATE_GROUP_TOOL: &str = "hue_create_group";
pub const UPDATE_GROUP_TOOL: &str = "hue_update_group";
pub const DELETE_GROUP_TOOL: &str = "hue_delete_group";
pub const SET_GROUP_MEMBERS_TOOL: &str = "hue_set_group_members";
pub const HUE_SET_TOOL: &str = "hue_set";
pub const HUE_ADJUST_TOOL: &str = "hue_adjust";
pub const LIST_SCENES_TOOL: &str = "hue_list_scenes";
pub const RECALL_SCENE_TOOL: &str = "hue_recall_scene";
pub const LIST_SMART_SCENES_TOOL: &str = "hue_list_smart_scenes";
pub const GET_SMART_SCENE_TOOL: &str = "hue_get_smart_scene";
pub const LIST_BEHAVIOR_SCRIPTS_TOOL: &str = "hue_list_behavior_scripts";
pub const GET_BEHAVIOR_SCRIPT_TOOL: &str = "hue_get_behavior_script";
pub const LIST_BEHAVIOR_INSTANCES_TOOL: &str = "hue_list_behavior_instances";
pub const GET_BEHAVIOR_INSTANCE_TOOL: &str = "hue_get_behavior_instance";
pub const LIST_RESOURCES_TOOL: &str = "hue_list_resources";
pub const GET_RESOURCE_TOOL: &str = "hue_get_resource";
pub const CREATE_SMART_SCENE_TOOL: &str = "hue_create_smart_scene";
pub const UPDATE_SMART_SCENE_TOOL: &str = "hue_update_smart_scene";
pub const DELETE_SMART_SCENE_TOOL: &str = "hue_delete_smart_scene";
pub const CREATE_BEHAVIOR_INSTANCE_TOOL: &str = "hue_create_behavior_instance";
pub const UPDATE_BEHAVIOR_INSTANCE_TOOL: &str = "hue_update_behavior_instance";
pub const DELETE_BEHAVIOR_INSTANCE_TOOL: &str = "hue_delete_behavior_instance";
pub const CREATE_SCENE_TOOL: &str = "hue_create_scene";
pub const DELETE_SCENE_TOOL: &str = "hue_delete_scene";
pub const HUE_SET_AT_TOOL: &str = "hue_set_at";
pub const HUE_LIST_SCHEDULED_TOOL: &str = "hue_list_scheduled";
pub const HUE_CANCEL_SCHEDULED_TOOL: &str = "hue_cancel_scheduled";
pub const MAX_SET_TARGETS: usize = 32;
pub(crate) const MAX_GROUP_MEMBERS: usize = 64;

pub(crate) const TARGET_KIND_VARIANTS: &[(&str, TargetKind)] = &[
    ("light", TargetKind::Light),
    ("room", TargetKind::Room),
    ("zone", TargetKind::Zone),
];

pub(crate) const GROUP_KIND_VARIANTS: &[(&str, GroupKind)] = &[
    ("room", GroupKind::Room),
    ("zone", GroupKind::Zone),
];

pub(crate) const GROUP_MEMBER_KIND_VARIANTS: &[(&str, GroupMemberKind)] = &[
    ("light", GroupMemberKind::Light),
    ("device", GroupMemberKind::Device),
];

pub(crate) const DELTA_ACTION_VARIANTS: &[(&str, DeltaAction)] = &[
    ("up", DeltaAction::Up),
    ("down", DeltaAction::Down),
    ("stop", DeltaAction::Stop),
];

pub(crate) const GRADIENT_MODE_VARIANTS: &[(&str, GradientMode)] = &[
    ("interpolated_palette", GradientMode::InterpolatedPalette),
    (
        "interpolated_palette_mirrored",
        GradientMode::InterpolatedPaletteMirrored,
    ),
    ("random_pixelated", GradientMode::RandomPixelated),
    ("segmented_palette", GradientMode::SegmentedPalette),
];

pub(crate) const EFFECT_VARIANTS: &[(&str, Effect)] = &[
    ("prism", Effect::Prism),
    ("opal", Effect::Opal),
    ("glisten", Effect::Glisten),
    ("sparkle", Effect::Sparkle),
    ("fire", Effect::Fire),
    ("candle", Effect::Candle),
    ("no_effect", Effect::NoEffect),
    ("underwater", Effect::Underwater),
    ("cosmos", Effect::Cosmos),
    ("sunbeam", Effect::Sunbeam),
    ("enchant", Effect::Enchant),
];

pub(crate) const ALERT_ACTION_VARIANTS: &[(&str, AlertAction)] = &[("breathe", AlertAction::Breathe)];

pub(crate) const SIGNAL_VARIANTS: &[(&str, Signal)] = &[
    ("no_signal", Signal::NoSignal),
    ("on_off", Signal::OnOff),
    ("on_off_color", Signal::OnOffColor),
    ("alternating", Signal::Alternating),
];

pub(crate) const RECALL_ACTION_VARIANTS: &[(&str, RecallAction)] = &[
    ("active", RecallAction::Active),
    ("dynamic_palette", RecallAction::DynamicPalette),
    ("static", RecallAction::Static),
];

pub(crate) const ON_DRIFT_VARIANTS: &[(&str, OnDrift)] =
    &[("abort", OnDrift::Abort), ("proceed", OnDrift::Proceed)];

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

fn variant_names<'a, T>(variants: &'a [(&'a str, T)]) -> Vec<&'a str> {
    variants.iter().map(|(name, _)| *name).collect()
}

fn list_lights_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "on": {
                "type": "boolean",
                "description": "Return only lights whose on state matches this value.",
            },
            "detail": {
                "type": "boolean",
                "description": "Return full light resources instead of compact rows.",
            },
            "ids": ids_property("Return only lights whose resource ID is in this list."),
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "additionalProperties": false,
    })
}

fn list_detail_arguments_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "detail": {
                "type": "boolean",
                "description": description,
            },
            "ids": ids_property("Return only rows whose resource ID is in this list."),
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "additionalProperties": false,
    })
}

fn id_property(description: &str) -> Value {
    json!({
        "type": "string",
        "description": description,
        "minLength": 1,
        "maxLength": MAX_RESOURCE_ID_LEN,
        "pattern": "^[A-Za-z0-9_-]+$",
    })
}

fn ids_property(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "minItems": 1,
        "maxItems": 64,
        "uniqueItems": true,
        "items": id_property("A Hue resource ID."),
    })
}

fn freshness_only_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "additionalProperties": false,
    })
}

fn freshness_arguments_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "properties": {
            "id": id_property(description),
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "required": ["id"],
        "additionalProperties": false,
    })
}

fn diagnostic_type_names() -> Vec<&'static str> {
    DiagnosticResourceType::ALL
        .iter()
        .map(|resource_type| resource_type.as_str())
        .collect()
}

fn diagnostic_type_property() -> Value {
    json!({
        "type": "string",
        "description": "Diagnostic resource type.",
        "enum": diagnostic_type_names(),
    })
}

fn list_resources_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": diagnostic_type_property(),
            "detail": {
                "type": "boolean",
                "description": "Return full diagnostic resources instead of compact rows.",
            },
            "ids": ids_property("Return only resources whose resource ID is in this list."),
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "required": ["type"],
        "additionalProperties": false,
    })
}

fn get_resource_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "type": diagnostic_type_property(),
            "id": id_property("The Hue diagnostic resource ID."),
            "fresh": {
                "type": "boolean",
                "description": "Force a live read instead of serving cached state.",
            },
            "max_age_ms": {
                "type": "integer",
                "minimum": 0,
                "maximum": u32::MAX,
                "description": "Allow cached state at most this old; older or missing snapshots trigger a live read.",
            },
        },
        "required": ["type", "id"],
        "additionalProperties": false,
    })
}

fn verify_schema() -> Value {
    json!({
        "description": "Confirmation polling control. false disables waiting; true or omitted uses defaults (poll_ms 500, max_ms 5000 independent of transition duration); an object sets poll_ms or max_ms, and an explicit max_ms overrides the 5000 ms default.",
        "oneOf": [
            {"type": "boolean"},
            {
                "type": "object",
                "properties": {
                    "poll_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 60000,
                    },
                    "max_ms": {
                        "type": "integer",
                        "minimum": 1,
                        "maximum": 86400000,
                    },
                },
                "additionalProperties": false,
            },
        ],
    })
}

fn request_id_schema() -> Value {
    json!({
        "type": "string",
        "description": "Optional correlation ID echoed in the write result.",
        "minLength": 1,
        "maxLength": 128,
        "pattern": "^[A-Za-z0-9_-]+$",
    })
}

fn mutation_arguments_schema(
    id_description: &str,
    field: &str,
    field_schema: Value,
    supports_verify: bool,
) -> Value {
    let mut properties = Map::new();
    properties.insert("id".to_owned(), id_property(id_description));
    properties.insert(field.to_owned(), field_schema);
    properties.insert("request_id".to_owned(), request_id_schema());
    if supports_verify {
        properties.insert("verify".to_owned(), verify_schema());
    }
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["id", field],
        "additionalProperties": false,
    })
}

fn on_state_schema() -> Value {
    json!({
        "type": "object",
        "description": "Turn the light on or off.",
        "properties": {
            "on": {
                "type": "boolean",
                "description": "True to turn on, false to turn off.",
            }
        },
        "required": ["on"],
        "additionalProperties": false,
    })
}

fn dimming_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "brightness": {
                "type": "number",
                "description": "Brightness percentage.",
                "minimum": BRIGHTNESS_MIN,
                "maximum": BRIGHTNESS_MAX,
            }
        },
        "required": ["brightness"],
        "additionalProperties": false,
    })
}

fn dimming_delta_schema() -> Value {
    json!({
        "type": "object",
        "description": "Relative brightness change.",
        "properties": {
            "action": {
                "type": "string",
                "description": "Direction of the brightness change.",
                "enum": variant_names(DELTA_ACTION_VARIANTS),
            },
            "brightness_delta": {
                "type": "number",
                "description": "Brightness change percentage.",
                "minimum": BRIGHTNESS_MIN,
                "maximum": BRIGHTNESS_MAX,
            },
        },
        "required": ["action"],
        "additionalProperties": false,
    })
}

fn xy_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "x": {
                "type": "number",
                "minimum": XY_MIN,
                "maximum": XY_MAX,
            },
            "y": {
                "type": "number",
                "minimum": XY_MIN,
                "maximum": XY_MAX,
            },
        },
        "required": ["x", "y"],
        "additionalProperties": false,
    })
}

fn color_schema() -> Value {
    json!({
        "type": "object",
        "description": "Color in CIE xy coordinates.",
        "properties": {
            "xy": xy_schema(),
        },
        "required": ["xy"],
        "additionalProperties": false,
    })
}

fn color_temperature_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "mirek": {
                "type": "integer",
                "description": "Color temperature in mirek.",
                "minimum": MIREK_MIN,
                "maximum": MIREK_MAX,
            }
        },
        "required": ["mirek"],
        "additionalProperties": false,
    })
}

fn gradient_schema() -> Value {
    json!({
        "type": "object",
        "description": "Light gradient with two to five color points.",
        "properties": {
            "points": {
                "type": "array",
                "minItems": GRADIENT_POINTS_MIN,
                "maxItems": GRADIENT_POINTS_MAX,
                "items": {
                    "type": "object",
                    "properties": {
                        "color": color_schema(),
                    },
                    "required": ["color"],
                    "additionalProperties": false,
                },
            },
            "mode": {
                "type": "string",
                "enum": variant_names(GRADIENT_MODE_VARIANTS),
            },
        },
        "required": ["points"],
        "additionalProperties": false,
    })
}

fn effects_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "effect": {
                "type": "string",
                "description": "Light effect name.",
                "enum": variant_names(EFFECT_VARIANTS),
            }
        },
        "required": ["effect"],
        "additionalProperties": false,
    })
}

fn alert_state_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "description": "Alert pattern.",
                "enum": variant_names(ALERT_ACTION_VARIANTS),
            }
        },
        "required": ["action"],
        "additionalProperties": false,
    })
}

fn light_dynamics_schema() -> Value {
    json!({
        "type": "object",
        "description": "Transition timing in milliseconds and transition speed.",
        "properties": {
            "duration": {
                "type": "integer",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            },
            "speed": {
                "type": "number",
                "minimum": SPEED_MIN,
                "maximum": SPEED_MAX,
            },
        },
        "minProperties": 1,
        "additionalProperties": false,
    })
}

fn grouped_dynamics_schema() -> Value {
    json!({
        "type": "object",
        "description": "Transition duration in milliseconds. Grouped lights support duration only.",
        "properties": {
            "duration": {
                "type": "integer",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            }
        },
        "required": ["duration"],
        "additionalProperties": false,
    })
}

fn signaling_schema() -> Value {
    json!({
        "type": "object",
        "description": "Temporary signaling animation.",
        "properties": {
            "signal": {
                "type": "string",
                "description": "Signal pattern.",
                "enum": variant_names(SIGNAL_VARIANTS),
            },
            "duration": {
                "type": "integer",
                "minimum": 0,
                "maximum": SIGNALING_DURATION_MAX_MS,
            },
            "color": {
                "type": "array",
                "description": "One or two signal colors.",
                "minItems": SIGNALING_COLORS_MIN,
                "maxItems": SIGNALING_COLORS_MAX,
                "items": color_schema(),
            },
        },
        "required": ["signal"],
        "additionalProperties": false,
    })
}

fn light_state_schema_with_description(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "on": on_state_schema(),
            "dimming": dimming_state_schema(),
            "dimming_delta": dimming_delta_schema(),
            "color": color_schema(),
            "color_temperature": color_temperature_schema(),
            "gradient": gradient_schema(),
            "effects": effects_schema(),
            "alert": alert_state_schema(),
            "dynamics": light_dynamics_schema(),
            "signaling": signaling_schema(),
        },
        "minProperties": 1,
        "additionalProperties": false,
    })
}

fn light_state_schema() -> Value {
    light_state_schema_with_description(
        "Writable light state. Set at least one field; omitted fields stay unchanged. dimming and dimming_delta are mutually exclusive; color and color_temperature are mutually exclusive.",
    )
}

fn target_state_schema() -> Value {
    light_state_schema_with_description(
        "Writable light or group state. Set at least one field; omitted fields stay unchanged. dimming and dimming_delta are mutually exclusive; color and color_temperature are mutually exclusive. Group targets reject gradient, effects, and dynamics speed.",
    )
}

fn grouped_light_state_schema() -> Value {
    json!({
        "type": "object",
        "description": "Writable grouped-light state. Set at least one field; omitted fields stay unchanged. dimming and dimming_delta are mutually exclusive; color and color_temperature are mutually exclusive; dynamics supports duration only.",
        "properties": {
            "on": on_state_schema(),
            "dimming": dimming_state_schema(),
            "dimming_delta": dimming_delta_schema(),
            "color": color_schema(),
            "color_temperature": color_temperature_schema(),
            "alert": alert_state_schema(),
            "dynamics": grouped_dynamics_schema(),
            "signaling": signaling_schema(),
        },
        "minProperties": 1,
        "additionalProperties": false,
    })
}

fn room_archetype_names() -> Vec<&'static str> {
    RoomArchetype::ALL
        .iter()
        .map(|archetype| archetype.as_str())
        .collect()
}

fn group_metadata_properties(require_create_fields: bool) -> Value {
    let properties = json!({
        "name": resource_name_property("Group name."),
        "archetype": {
            "type": "string",
            "description": "CLIP room archetype.",
            "enum": room_archetype_names(),
        },
        "appdata": {
            "type": "string",
            "description": "Application-defined data attached to the group.",
        },
        "image": resource_reference_schema("Optional image resource reference.", None),
    });
    if require_create_fields {
        json!({
            "type": "object",
            "description": "Metadata for a created Hue room or zone.",
            "properties": properties,
            "required": ["name", "archetype"],
            "additionalProperties": false,
        })
    } else {
        json!({
            "type": "object",
            "description": "Metadata update for a Hue room or zone; set at least one field.",
            "properties": properties,
            "minProperties": 1,
            "additionalProperties": false,
        })
    }
}

fn group_selector_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "id": id_property("The Hue room or zone resource ID."),
            "name": {
                "type": "string",
                "description": "Exact Hue room or zone name, matched case-insensitively.",
                "minLength": 1,
            },
            "kind": {
                "type": "string",
                "description": "Group kind filter.",
                "enum": variant_names(GROUP_KIND_VARIANTS),
            },
        },
        "oneOf": [
            {"required": ["id"]},
            {"required": ["name"]},
        ],
        "additionalProperties": false,
    })
}

fn group_member_selector_schema(description: &str) -> Value {
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "id": id_property("The Hue light or device resource ID."),
            "name": {
                "type": "string",
                "description": "Exact Hue light or device name, matched case-insensitively.",
                "minLength": 1,
            },
            "kind": {
                "type": "string",
                "description": "Member resource kind.",
                "enum": variant_names(GROUP_MEMBER_KIND_VARIANTS),
            },
        },
        "required": ["kind"],
        "oneOf": [
            {"required": ["id"]},
            {"required": ["name"]},
        ],
        "additionalProperties": false,
    })
}

fn group_create_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "kind".to_owned(),
        json!({
            "type": "string",
            "description": "Group kind to create: room (device children) or zone (light children).",
            "enum": variant_names(GROUP_KIND_VARIANTS),
        }),
    );
    properties.insert("metadata".to_owned(), group_metadata_properties(true));
    properties.insert(
        "add".to_owned(),
        json!({
            "type": "array",
            "description": "Optional initial members to add to the new group; rooms accept lights and devices and zones accept lights only.",
            "maxItems": MAX_GROUP_MEMBERS,
            "items": group_member_selector_schema("A light or device to add to the new group."),
        }),
    );
    properties.insert(
        "allow_room_reassign".to_owned(),
        json!({
            "type": "boolean",
            "description": "Allow room members currently owned by another room to move into this room; defaults to false.",
        }),
    );
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["kind", "metadata"],
        "additionalProperties": false,
    })
}

fn group_update_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "group".to_owned(),
        group_selector_schema("The room or zone to update. Set exactly one of id or name; optional kind restricts the match."),
    );
    properties.insert("metadata".to_owned(), group_metadata_properties(false));
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["group", "metadata"],
        "additionalProperties": false,
    })
}

fn group_delete_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "group".to_owned(),
        group_selector_schema("The room or zone to delete. Set exactly one of id or name; optional kind restricts the match."),
    );
    properties.insert(
        "force".to_owned(),
        json!({
            "type": "boolean",
            "description": "Delete even when scenes, smart scenes, or behavior instances reference the group; defaults to false.",
        }),
    );
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["group"],
        "additionalProperties": false,
    })
}

fn group_membership_member_array_schema(description: &str) -> Value {
    json!({
        "type": "array",
        "description": description,
        "maxItems": MAX_GROUP_MEMBERS,
        "items": group_member_selector_schema("A light or device member selector."),
    })
}

fn group_membership_target_schema() -> Value {
    json!({
        "type": "object",
        "description": "One room or zone membership change; set at least one member in add or remove.",
        "properties": {
            "group": group_selector_schema("The room or zone whose members to change. Set exactly one of id or name; optional kind restricts the match."),
            "add": group_membership_member_array_schema("Members to add; rooms accept lights and devices and zones accept lights only."),
            "remove": group_membership_member_array_schema("Members to remove; rooms accept lights and devices and zones accept lights only."),
            "allow_empty": {
                "type": "boolean",
                "description": "Allow the resulting group to have no members; defaults to false.",
            },
            "allow_room_reassign": {
                "type": "boolean",
                "description": "Allow room members currently owned by another room to move into this room; defaults to false.",
            },
        },
        "required": ["group"],
        "additionalProperties": false,
    })
}

fn set_group_members_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "targets".to_owned(),
        json!({
            "type": "array",
            "description": "One to 32 room or zone membership changes; each target must add or remove at least one member.",
            "minItems": 1,
            "maxItems": MAX_SET_TARGETS,
            "items": group_membership_target_schema(),
        }),
    );
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["targets"],
        "additionalProperties": false,
    })
}

fn target_selector_schema() -> Value {
    json!({
        "type": "object",
        "description": "Target selector. Set exactly one of id or name. Names match case-insensitively and exactly; optional kind restricts matches to light, room, or zone.",
        "properties": {
            "id": id_property("The Hue light, room, or zone resource ID."),
            "name": {
                "type": "string",
                "description": "Exact Hue light, room, or zone name, matched case-insensitively.",
                "minLength": 1,
            },
            "kind": {
                "type": "string",
                "description": "Resource kind filter.",
                "enum": variant_names(TARGET_KIND_VARIANTS),
            },
        },
        "additionalProperties": false,
    })
}

fn hue_set_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "targets": {
                "type": "array",
                "description": "Lights, rooms, or zones to update, with one state patch each.",
                "minItems": 1,
                "maxItems": MAX_SET_TARGETS,
                "items": {
                    "type": "object",
                    "properties": {
                        "target": target_selector_schema(),
                        "state": target_state_schema(),
                    },
                    "required": ["target", "state"],
                    "additionalProperties": false,
                },
            },
            "duration": {
                "type": "integer",
                "description": "Transition duration in milliseconds; defaults to 0. Do not combine with state.dynamics.",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            },
            "request_id": request_id_schema(),
            "verify": verify_schema(),
        },
        "required": ["targets"],
        "additionalProperties": false,
    })
}

fn hue_adjust_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "targets": {
                "type": "array",
                "description": "Lights, rooms, or zones whose brightness to adjust relative to each light's confirmed brightness.",
                "minItems": 1,
                "maxItems": MAX_SET_TARGETS,
                "items": target_selector_schema(),
            },
            "factor": {
                "type": "number",
                "description": "Multiplier applied to each light's confirmed brightness. Set exactly one of factor or brightness_delta.",
                "minimum": 0,
            },
            "brightness_delta": {
                "type": "number",
                "description": "Percentage points added to each light's confirmed brightness. Set exactly one of factor or brightness_delta.",
            },
            "duration": {
                "type": "integer",
                "description": "Transition duration in milliseconds; defaults to 0.",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            },
            "include_off": {
                "type": "boolean",
                "description": "Adjust off lights without turning them on; defaults to false, which skips off lights.",
            },
            "request_id": request_id_schema(),
            "verify": verify_schema(),
        },
        "required": ["targets"],
        "additionalProperties": false,
    })
}

fn scene_recall_schema() -> Value {
    json!({
        "type": "object",
        "description": "Scene recall action with optional duration in milliseconds and optional dimming brightness.",
        "properties": {
            "action": {
                "type": "string",
                "description": "Recall mode.",
                "enum": variant_names(RECALL_ACTION_VARIANTS),
            },
            "duration": {
                "type": "integer",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            },
            "dimming": dimming_state_schema(),
        },
        "required": ["action"],
        "additionalProperties": false,
    })
}

fn write_control_properties(properties: &mut Map<String, Value>) {
    properties.insert("request_id".to_owned(), request_id_schema());
    properties.insert("verify".to_owned(), verify_schema());
}

fn resource_name_property(description: &str) -> Value {
    json!({
        "type": "string",
        "description": description,
        "minLength": 1,
        "maxLength": libhue::MAX_RESOURCE_NAME_LEN,
    })
}

fn resource_reference_schema(description: &str, rtype_names: Option<&[&str]>) -> Value {
    let rtype = match rtype_names {
        Some(names) => json!({
            "type": "string",
            "description": "The referenced Hue resource type.",
            "enum": names,
        }),
        None => json!({
            "type": "string",
            "description": "The referenced Hue resource type.",
            "minLength": 1,
            "maxLength": 64,
        }),
    };
    json!({
        "type": "object",
        "description": description,
        "properties": {
            "rid": id_property("The referenced Hue resource ID."),
            "rtype": rtype,
        },
        "required": ["rid", "rtype"],
        "additionalProperties": false,
    })
}

fn resource_metadata_input_schema() -> Value {
    json!({
        "type": "object",
        "description": "Metadata for a created Hue resource.",
        "properties": {
            "name": resource_name_property("Resource name."),
            "appdata": {
                "type": "string",
                "description": "Application-defined data attached to the resource.",
            },
            "image": resource_reference_schema("Optional image resource reference.", None),
        },
        "required": ["name"],
        "additionalProperties": false,
    })
}

fn behavior_instance_metadata_schema() -> Value {
    json!({
        "type": "object",
        "description": "Metadata for a Hue behavior instance.",
        "properties": {
            "name": resource_name_property("Behavior instance name."),
        },
        "required": ["name"],
        "additionalProperties": false,
    })
}

fn smart_scene_time_of_day_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "hour": {
                "type": "integer",
                "description": "Local hour.",
                "minimum": 0,
                "maximum": 23,
            },
            "minute": {
                "type": "integer",
                "description": "Local minute.",
                "minimum": 0,
                "maximum": 59,
            },
            "second": {
                "type": "integer",
                "description": "Local second.",
                "minimum": 0,
                "maximum": 59,
            },
        },
        "required": ["hour", "minute"],
        "additionalProperties": false,
    })
}

fn smart_scene_start_time_schema() -> Value {
    json!({
        "type": "object",
        "description": "Smart scene timeslot start time; time requires hour and minute; sunrise and sunset omit time.",
        "properties": {
            "kind": {
                "type": "string",
                "enum": ["time", "sunrise", "sunset"],
            },
            "time": smart_scene_time_of_day_schema(),
        },
        "required": ["kind"],
        "additionalProperties": false,
    })
}

fn smart_scene_timeslot_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "start_time": smart_scene_start_time_schema(),
            "target": resource_reference_schema(
                "The scene recalled by this timeslot.",
                Some(&["scene"]),
            ),
        },
        "required": ["start_time", "target"],
        "additionalProperties": false,
    })
}

fn smart_scene_day_timeslots_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "recurrence": {
                "type": "array",
                "description": "Weekdays this schedule applies to.",
                "minItems": 1,
                "maxItems": 7,
                "uniqueItems": true,
                "items": {
                    "type": "string",
                    "enum": [
                        "monday",
                        "tuesday",
                        "wednesday",
                        "thursday",
                        "friday",
                        "saturday",
                        "sunday",
                    ],
                },
            },
            "timeslots": {
                "type": "array",
                "description": "Ordered timeslots for the selected weekdays.",
                "minItems": 1,
                "maxItems": 24,
                "items": smart_scene_timeslot_schema(),
            },
        },
        "required": ["recurrence", "timeslots"],
        "additionalProperties": false,
    })
}

fn smart_scene_recall_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "action": {
                "type": "string",
                "description": "Smart scene recall action.",
                "enum": ["activate", "deactivate"],
            },
        },
        "required": ["action"],
        "additionalProperties": false,
    })
}

fn smart_scene_create_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "metadata".to_owned(),
        resource_metadata_input_schema(),
    );
    properties.insert(
        "group".to_owned(),
        resource_reference_schema("The room or zone for this smart scene.", Some(&["room", "zone"])),
    );
    properties.insert(
        "week_timeslots".to_owned(),
        json!({
            "type": "array",
            "description": "Weekly schedule timeslots.",
            "minItems": 1,
            "maxItems": 24,
            "items": smart_scene_day_timeslots_schema(),
        }),
    );
    properties.insert(
        "transition_duration".to_owned(),
        json!({
            "type": "integer",
            "description": "Scene recall transition duration in milliseconds.",
            "minimum": 0,
            "maximum": MAX_TRANSITION_DURATION_MS,
        }),
    );
    properties.insert("recall".to_owned(), smart_scene_recall_schema());
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["metadata", "group", "week_timeslots"],
        "additionalProperties": false,
    })
}

fn smart_scene_update_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "id".to_owned(),
        id_property("The Hue smart scene resource ID."),
    );
    properties.insert("metadata".to_owned(), resource_metadata_input_schema());
    properties.insert(
        "week_timeslots".to_owned(),
        json!({
            "type": "array",
            "description": "Replacement weekly schedule timeslots.",
            "minItems": 1,
            "maxItems": 24,
            "items": smart_scene_day_timeslots_schema(),
        }),
    );
    properties.insert(
        "transition_duration".to_owned(),
        json!({
            "type": "integer",
            "description": "Scene recall transition duration in milliseconds.",
            "minimum": 0,
            "maximum": MAX_TRANSITION_DURATION_MS,
        }),
    );
    properties.insert("recall".to_owned(), smart_scene_recall_schema());
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["id"],
        "additionalProperties": false,
    })
}

fn delete_resource_arguments_schema(id_description: &str) -> Value {
    let mut properties = Map::new();
    properties.insert("id".to_owned(), id_property(id_description));
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["id"],
        "additionalProperties": false,
    })
}

fn behavior_instance_create_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "script_id".to_owned(),
        id_property("The behavior script resource ID."),
    );
    properties.insert(
        "enabled".to_owned(),
        json!({
            "type": "boolean",
            "description": "Whether the behavior instance is enabled.",
        }),
    );
    properties.insert(
        "configuration".to_owned(),
        json!({
            "type": "object",
            "description": "Behavior configuration validated against the script configuration schema when usable.",
        }),
    );
    properties.insert("metadata".to_owned(), behavior_instance_metadata_schema());
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["script_id", "enabled", "configuration"],
        "additionalProperties": false,
    })
}

fn behavior_instance_update_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert(
        "id".to_owned(),
        id_property("The Hue behavior instance resource ID."),
    );
    properties.insert(
        "enabled".to_owned(),
        json!({
            "type": "boolean",
            "description": "Whether the behavior instance is enabled.",
        }),
    );
    properties.insert(
        "configuration".to_owned(),
        json!({
            "type": "object",
            "description": "Behavior configuration validated against the script configuration schema when usable.",
        }),
    );
    properties.insert("metadata".to_owned(), behavior_instance_metadata_schema());
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["id"],
        "additionalProperties": false,
    })
}

fn scene_action_state_schema() -> Value {
    json!({
        "type": "object",
        "description": "Scene action state. Set at least one field; omitted fields stay unchanged.",
        "properties": {
            "on": on_state_schema(),
            "dimming": dimming_state_schema(),
            "color": color_schema(),
            "color_temperature": color_temperature_schema(),
            "gradient": gradient_schema(),
            "effects": effects_schema(),
            "dynamics": {
                "type": "object",
                "description": "Scene action transition duration in milliseconds.",
                "properties": {
                    "duration": {
                        "type": "integer",
                        "minimum": 0,
                        "maximum": MAX_TRANSITION_DURATION_MS,
                    },
                },
                "required": ["duration"],
                "additionalProperties": false,
            },
        },
        "minProperties": 1,
        "additionalProperties": false,
    })
}

fn scene_action_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "target": resource_reference_schema(
                "The light targeted by this scene action.",
                Some(&["light"]),
            ),
            "action": scene_action_state_schema(),
        },
        "required": ["target", "action"],
        "additionalProperties": false,
    })
}

fn scene_create_arguments_schema() -> Value {
    let mut properties = Map::new();
    properties.insert("metadata".to_owned(), resource_metadata_input_schema());
    properties.insert(
        "group".to_owned(),
        resource_reference_schema("The room or zone for this scene.", Some(&["room", "zone"])),
    );
    properties.insert(
        "actions".to_owned(),
        json!({
            "type": "array",
            "description": "Light actions included in this scene.",
            "maxItems": 64,
            "items": scene_action_schema(),
        }),
    );
    properties.insert(
        "speed".to_owned(),
        json!({
            "type": "number",
            "description": "Scene transition speed.",
            "minimum": SPEED_MIN,
            "maximum": SPEED_MAX,
        }),
    );
    properties.insert(
        "auto_dynamic".to_owned(),
        json!({
            "type": "boolean",
            "description": "Whether the scene recalls with dynamic colors.",
        }),
    );
    write_control_properties(&mut properties);
    json!({
        "type": "object",
        "properties": Value::Object(properties),
        "required": ["metadata", "group", "actions"],
        "additionalProperties": false,
    })
}

fn job_id_property(description: &str) -> Value {
    json!({
        "type": "string",
        "description": description,
        "minLength": 1,
        "maxLength": 128,
        "pattern": "^[A-Za-z0-9_-]+$",
    })
}

fn scheduled_request_id_schema() -> Value {
    json!({
        "type": "string",
        "description": "Idempotency key for this scheduled write; repeated calls with the same request_id return the existing job.",
        "minLength": 1,
        "maxLength": 128,
        "pattern": "^[A-Za-z0-9_-]+$",
    })
}

fn drift_tolerance_schema() -> Value {
    json!({
        "type": "object",
        "description": format!(
            "Allowed per-field drift before fire; set at least one of brightness, mirek, or xy. Omitted fields and an absent object use Hue quantization defaults: brightness {}, mirek {}, xy {}.",
            DEFAULT_DRIFT_BRIGHTNESS, DEFAULT_DRIFT_MIREK, DEFAULT_DRIFT_XY
        ),
        "properties": {
            "brightness": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_DRIFT_BRIGHTNESS,
            },
            "mirek": {
                "type": "integer",
                "minimum": 0,
                "maximum": MAX_DRIFT_MIREK,
            },
            "xy": {
                "type": "number",
                "minimum": 0,
                "maximum": MAX_DRIFT_XY,
            },
        },
        "minProperties": 1,
        "additionalProperties": false,
    })
}

fn hue_set_at_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "targets": {
                "type": "array",
                "description": "Lights, rooms, or zones to update, with one state patch each.",
                "minItems": 1,
                "maxItems": MAX_SET_TARGETS,
                "items": {
                    "type": "object",
                    "properties": {
                        "target": target_selector_schema(),
                        "state": target_state_schema(),
                    },
                    "required": ["target", "state"],
                    "additionalProperties": false,
                },
            },
            "duration": {
                "type": "integer",
                "description": "Transition duration in milliseconds; defaults to 0. Do not combine with state.dynamics.",
                "minimum": 0,
                "maximum": MAX_TRANSITION_DURATION_MS,
            },
            "run_at": {
                "type": "string",
                "description": "Absolute trigger time as ISO-8601 UTC or explicit offset; must not be in the past or more than 24 hours ahead.",
                "minLength": 20,
                "maxLength": 40,
            },
            "delay_ms": {
                "type": "integer",
                "description": "Relative trigger delay in milliseconds; at most 24 hours.",
                "minimum": 0,
                "maximum": MAX_JOB_DELAY_MS,
            },
            "after_transition_of": {
                "type": "array",
                "description": "Wait for tracked transitions on these light IDs to finish before writing.",
                "minItems": 1,
                "maxItems": MAX_SET_TARGETS,
                "uniqueItems": true,
                "items": id_property("A Hue light resource ID."),
            },
            "after_job": job_id_property(
                "Wait for this predecessor scheduled job to finish its write.",
            ),
            "on_drift": {
                "type": "string",
                "description": "Action when observed state drifted before fire; defaults to abort.",
                "enum": variant_names(ON_DRIFT_VARIANTS),
            },
            "include_off": {
                "type": "boolean",
                "description": "Write off lights too; defaults to false, which skips off lights.",
            },
            "drift_tolerance": drift_tolerance_schema(),
            "request_id": scheduled_request_id_schema(),
        },
        "required": ["targets", "request_id"],
        "oneOf": [
            {"required": ["run_at"]},
            {"required": ["delay_ms"]},
            {"required": ["after_transition_of"]},
            {"required": ["after_job"]},
        ],
        "additionalProperties": false,
    })
}

fn hue_list_scheduled_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "detail": {
                "type": "boolean",
                "description": "Return full scheduled job views instead of compact rows.",
            },
        },
        "additionalProperties": false,
    })
}

fn hue_cancel_scheduled_arguments_schema() -> Value {
    json!({
        "type": "object",
        "properties": {
            "job_id": job_id_property("The scheduled Hue job ID."),
        },
        "required": ["job_id"],
        "additionalProperties": false,
    })
}

pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition::new(
            BRIDGE_INFO_TOOL,
            "Get Hue bridge metadata such as bridge ID, owner, and time zone. Set fresh true or max_age_ms to force or bound a live read.",
            freshness_only_schema(),
        ),
        ToolDefinition::new(
            LIST_LIGHTS_TOOL,
            "List Hue lights as compact rows (id, name, on, brightness, min_dim_level, color_mode, dynamics, and present color fields); set detail true for full resources; optional on and ids filters; fresh/max_age_ms force or bound a live read.",
            list_lights_arguments_schema(),
        ),
        ToolDefinition::new(
            GET_LIGHT_TOOL,
            "Get one Hue light by resource ID. Set fresh true or max_age_ms to force or bound a live read.",
            freshness_arguments_schema("The Hue light resource ID."),
        ),
        ToolDefinition::new(
            SET_LIGHT_TOOL,
            "Set writable state on a Hue light by resource ID. Provide at least one state field.",
            mutation_arguments_schema(
                "The Hue light resource ID.",
                "state",
                light_state_schema(),
                true,
            ),
        ),
        ToolDefinition::new(
            LIST_GROUPS_TOOL,
            "List unified Hue rooms and zones as compact rows (id, name, kind, grouped_light_id, on, brightness, min_dim_level, color_mode, dynamics); set detail true for full groups; optional ids filter; fresh/max_age_ms force or bound a live read. During transitions Hue may report interpolated brightness on the grouped light while member lights report target brightness; grouped_light writes skip member lights that are off.",
            list_detail_arguments_schema(
                "Return full group views instead of compact rows.",
            ),
        ),
        ToolDefinition::new(
            GET_GROUP_TOOL,
            "Get one unified Hue room or zone by resource ID. Set fresh true or max_age_ms to force or bound a live read. During transitions grouped_light brightness may be interpolated while member lights report target brightness.",
            freshness_arguments_schema("The Hue room or zone resource ID."),
        ),
        ToolDefinition::new(
            SET_GROUP_TOOL,
            "Set writable state on a Hue grouped light by grouped-light resource ID; use the id reported in grouped_light of hue_list_groups or hue_get_group. Grouped-light commands skip member lights that are off. During transitions grouped_light brightness may be interpolated while member lights report target brightness.",
            mutation_arguments_schema(
                "The Hue grouped-light resource ID.",
                "state",
                grouped_light_state_schema(),
                true,
            ),
        ),
        ToolDefinition::new(
            CREATE_GROUP_TOOL,
            "Create a Hue room or zone with metadata (name and archetype required, optional appdata and image) and optional initial members; rooms accept lights and devices and zones accept lights only; confirms the new group through events or a live read.",
            group_create_arguments_schema(),
        ),
        ToolDefinition::new(
            UPDATE_GROUP_TOOL,
            "Update metadata on a Hue room or zone selected by id or name; metadata is required and sets at least one of name, archetype, appdata, or image; children are never changed.",
            group_update_arguments_schema(),
        ),
        ToolDefinition::new(
            DELETE_GROUP_TOOL,
            "Delete a Hue room or zone selected by id or name and confirm the removal through events or a live read; scenes, smart scenes, or behavior instances referencing the group require force true; deleting a non-empty group detaches its members and reports them.",
            group_delete_arguments_schema(),
        ),
        ToolDefinition::new(
            SET_GROUP_MEMBERS_TOOL,
            "Add or remove members on one or more Hue rooms or zones selected by id or name; rooms accept lights and devices and zones accept lights only, room lights map to their owning device, allow_empty and allow_room_reassign default to false, and targets whose membership already matches return unchanged/no_change without a write; confirms each write through events or a live read.",
            set_group_members_arguments_schema(),
        ),
        ToolDefinition::new(
            LIST_SCENES_TOOL,
            "List Hue scenes as compact rows (id, name, group_id); set detail true for full scene resources; optional ids filter; fresh/max_age_ms force or bound a live read.",
            list_detail_arguments_schema(
                "Return full scene resources instead of compact rows.",
            ),
        ),
        ToolDefinition::new(
            RECALL_SCENE_TOOL,
            "Recall a Hue scene by scene resource ID with an optional duration in milliseconds and optional dimming brightness.",
            mutation_arguments_schema(
                "The Hue scene resource ID.",
                "recall",
                scene_recall_schema(),
                false,
            ),
        ),
        ToolDefinition::new(
            LIST_SMART_SCENES_TOOL,
            "List Hue smart scenes as compact rows (id, name, group_id, state, transition_duration, active_timeslot); set detail true for full smart scene resources including week_timeslots; optional ids filter; fresh/max_age_ms force or bound a live read.",
            list_detail_arguments_schema(
                "Return full smart scene resources instead of compact rows.",
            ),
        ),
        ToolDefinition::new(
            GET_SMART_SCENE_TOOL,
            "Get one Hue smart scene by resource ID including its week_timeslots and active timeslot. Set fresh true or max_age_ms to force or bound a live read.",
            freshness_arguments_schema("The Hue smart scene resource ID."),
        ),
        ToolDefinition::new(
            LIST_BEHAVIOR_SCRIPTS_TOOL,
            "List Hue behavior scripts as compact rows (id, name, category, version, description); set detail true for full resources including configuration_schema; optional ids filter; fresh/max_age_ms force or bound a live read.",
            list_detail_arguments_schema(
                "Return full behavior script resources instead of compact rows.",
            ),
        ),
        ToolDefinition::new(
            GET_BEHAVIOR_SCRIPT_TOOL,
            "Get one Hue behavior script by resource ID including its configuration_schema. Set fresh true or max_age_ms to force or bound a live read.",
            freshness_arguments_schema("The Hue behavior script resource ID."),
        ),
        ToolDefinition::new(
            LIST_BEHAVIOR_INSTANCES_TOOL,
            "List Hue behavior instances as compact rows (id, name, script_id, enabled, status); set detail true for full resources including configuration; optional ids filter; fresh/max_age_ms force or bound a live read.",
            list_detail_arguments_schema(
                "Return full behavior instance resources instead of compact rows.",
            ),
        ),
        ToolDefinition::new(
            GET_BEHAVIOR_INSTANCE_TOOL,
            "Get one Hue behavior instance by resource ID including its configuration and state. Set fresh true or max_age_ms to force or bound a live read.",
            freshness_arguments_schema("The Hue behavior instance resource ID."),
        ),
        ToolDefinition::new(
            LIST_RESOURCES_TOOL,
            "List read-only diagnostic Hue resources of an allowed type (device, zigbee_connectivity, zigbee_device_discovery, device_power, device_software_update) as compact rows (id, type, name, owner_id); set detail true for full resources; optional ids filter; fresh/max_age_ms force or bound a live read.",
            list_resources_arguments_schema(),
        ),
        ToolDefinition::new(
            GET_RESOURCE_TOOL,
            "Get one read-only diagnostic Hue resource by allowed type (device, zigbee_connectivity, zigbee_device_discovery, device_power, device_software_update) and resource ID. Set fresh true or max_age_ms to force or bound a live read.",
            get_resource_arguments_schema(),
        ),
        ToolDefinition::new(
            CREATE_SMART_SCENE_TOOL,
            "Create a Hue smart scene schedule with validated room or zone group, week_timeslots, optional capped transition_duration, and optional recall action. Confirms the new smart scene through events or a live read.",
            smart_scene_create_arguments_schema(),
        ),
        ToolDefinition::new(
            UPDATE_SMART_SCENE_TOOL,
            "Update a Hue smart scene by resource ID; provide at least one of metadata, week_timeslots, transition_duration, or recall.",
            smart_scene_update_arguments_schema(),
        ),
        ToolDefinition::new(
            DELETE_SMART_SCENE_TOOL,
            "Delete a Hue smart scene by resource ID and confirm the removal through events or a live read.",
            delete_resource_arguments_schema("The Hue smart scene resource ID."),
        ),
        ToolDefinition::new(
            CREATE_BEHAVIOR_INSTANCE_TOOL,
            "Create a Hue behavior instance for a behavior script; configuration is validated against the script configuration schema when usable and otherwise left to the bridge.",
            behavior_instance_create_arguments_schema(),
        ),
        ToolDefinition::new(
            UPDATE_BEHAVIOR_INSTANCE_TOOL,
            "Update a Hue behavior instance by resource ID; provide at least one of enabled, configuration, or metadata.",
            behavior_instance_update_arguments_schema(),
        ),
        ToolDefinition::new(
            DELETE_BEHAVIOR_INSTANCE_TOOL,
            "Delete a Hue behavior instance by resource ID and confirm the removal through events or a live read.",
            delete_resource_arguments_schema("The Hue behavior instance resource ID."),
        ),
        ToolDefinition::new(
            CREATE_SCENE_TOOL,
            "Create a Hue scene for a room or zone with light actions, optional speed, and optional auto_dynamic. Confirms the new scene through events or a live read.",
            scene_create_arguments_schema(),
        ),
        ToolDefinition::new(
            DELETE_SCENE_TOOL,
            "Delete a Hue scene by resource ID and confirm the removal through events or a live read.",
            delete_resource_arguments_schema("The Hue scene resource ID."),
        ),
        ToolDefinition::new(
            HUE_SET_TOOL,
            "Set state on one or more Hue lights, rooms, or zones by resource ID or exact case-insensitive name. Groups use one grouped-light write unless off members must be affected, then each member light. Duration defaults to 0 ms.",
            hue_set_arguments_schema(),
        ),
        ToolDefinition::new(
            HUE_ADJUST_TOOL,
            "Adjust brightness on one or more Hue lights, rooms, or zones relative to each light's confirmed brightness by factor or brightness_delta. Results round to the nearest integer and clamp to 0-100. Off lights are skipped unless include_off is true; duration defaults to 0 ms.",
            hue_adjust_arguments_schema(),
        ),
        ToolDefinition::new(
            HUE_SET_AT_TOOL,
            "Schedule a Hue state write for a future time, after a tracked transition, or after a predecessor job. Reuses hue_set target, state, and duration validation; set exactly one of run_at, delay_ms, after_transition_of, or after_job. Captures pre-state and returns job_id, trigger, and scheduled and expected times.",
            hue_set_at_arguments_schema(),
        ),
        ToolDefinition::new(
            HUE_LIST_SCHEDULED_TOOL,
            "List scheduled Hue jobs as compact rows (job_id, request_id, status, trigger, created_at, scheduled_at, expected_completion_at, target_count); set detail true for full job views including write_spec, pre_state, drift_tolerance, and terminal_result.",
            hue_list_scheduled_arguments_schema(),
        ),
        ToolDefinition::new(
            HUE_CANCEL_SCHEDULED_TOOL,
            "Cancel a pending scheduled Hue job by job ID; pending after_job dependents are cancelled recursively.",
            hue_cancel_scheduled_arguments_schema(),
        ),
    ]
}
