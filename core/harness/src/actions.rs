use libhue::{EventMessage, HueError};
use serde::ser::{Serialize, Serializer};
use serde_json::{Map, Value, json};

use crate::state::{
    ResourceKey, ResourceSnapshot, hue_error_json, resource_key_label,
};

#[derive(Debug, Clone, PartialEq)]
pub enum StoreAction {
    SeedStarted,
    SeedSucceeded {
        generation: u64,
        resources: Vec<ResourceSnapshot>,
    },
    SeedFailed {
        generation: u64,
        error: HueError,
    },
    EventReceived {
        messages: Vec<EventMessage>,
    },
    ListenerConnected,
    ListenerDisconnected,
    LiveFetchStarted {
        key: ResourceKey,
    },
    LiveFetchSucceeded {
        snapshot: ResourceSnapshot,
    },
    LiveFetchFailed {
        key: ResourceKey,
        error: HueError,
    },
    SetApplied {
        key: ResourceKey,
        fields: Map<String, Value>,
    },
    ResourcesStored {
        replace: bool,
        snapshots: Vec<ResourceSnapshot>,
    },
}

impl Serialize for StoreAction {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = match self {
            Self::SeedStarted => json!({"type": "seed_started"}),
            Self::SeedSucceeded {
                generation,
                resources,
            } => json!({
                "type": "seed_succeeded",
                "generation": generation,
                "resources": resources.iter().map(ResourceSnapshot::to_json).collect::<Vec<_>>(),
            }),
            Self::SeedFailed { generation, error } => json!({
                "type": "seed_failed",
                "generation": generation,
                "error": hue_error_json(error),
            }),
            Self::EventReceived { messages } => json!({
                "type": "event_received",
                "messages": messages,
            }),
            Self::ListenerConnected => json!({"type": "listener_connected"}),
            Self::ListenerDisconnected => json!({"type": "listener_disconnected"}),
            Self::LiveFetchStarted { key } => json!({
                "type": "live_fetch_started",
                "key": resource_key_label(key),
            }),
            Self::LiveFetchSucceeded { snapshot } => json!({
                "type": "live_fetch_succeeded",
                "snapshot": snapshot.to_json(),
            }),
            Self::LiveFetchFailed { key, error } => json!({
                "type": "live_fetch_failed",
                "key": resource_key_label(key),
                "error": hue_error_json(error),
            }),
            Self::SetApplied { key, fields } => json!({
                "type": "set_applied",
                "key": resource_key_label(key),
                "fields": fields,
            }),
            Self::ResourcesStored { replace, snapshots } => json!({
                "type": "resources_stored",
                "replace": replace,
                "snapshots": snapshots.iter().map(ResourceSnapshot::to_json).collect::<Vec<_>>(),
            }),
        };
        value.serialize(serializer)
    }
}
