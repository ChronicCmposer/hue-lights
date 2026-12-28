use libhue::{EventMessage, HueError};

use crate::state::{ResourceKey, ResourceSnapshot};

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
    ResourcesStored {
        replace: bool,
        snapshots: Vec<ResourceSnapshot>,
    },
    ResourceRemoved {
        key: ResourceKey,
    },
}

impl StoreAction {
    pub(crate) fn type_name(&self) -> &'static str {
        match self {
            Self::SeedStarted => "seed_started",
            Self::SeedSucceeded { .. } => "seed_succeeded",
            Self::SeedFailed { .. } => "seed_failed",
            Self::EventReceived { .. } => "event_received",
            Self::ListenerConnected => "listener_connected",
            Self::ListenerDisconnected => "listener_disconnected",
            Self::LiveFetchStarted { .. } => "live_fetch_started",
            Self::LiveFetchSucceeded { .. } => "live_fetch_succeeded",
            Self::LiveFetchFailed { .. } => "live_fetch_failed",
            Self::ResourcesStored { .. } => "resources_stored",
            Self::ResourceRemoved { .. } => "resource_removed",
        }
    }
}
