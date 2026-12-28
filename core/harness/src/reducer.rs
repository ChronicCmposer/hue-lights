use std::collections::BTreeMap;

use libhue::{EventOperation, EventResource};

use crate::actions::StoreAction;
use crate::effects::Effect;
use crate::state::{
    FetchStatus, ListenerStatus, MAX_FETCH_STATES, ResourceKey, ResourceSnapshot, SeedStatus,
    StoreState,
};

#[derive(Debug, Clone, PartialEq)]
pub struct Transition {
    pub state: StoreState,
    pub effects: Vec<Effect>,
}

fn unchanged(state: &StoreState) -> Transition {
    Transition {
        state: state.clone(),
        effects: Vec::new(),
    }
}

pub fn reduce(state: &StoreState, action: StoreAction, timestamp: &str) -> Transition {
    match action {
        StoreAction::SeedStarted => {
            let generation = state.seed_generation + 1;
            let mut next = state.clone();
            next.seed_generation = generation;
            next.seed_status = SeedStatus::Loading;
            Transition {
                state: next,
                effects: vec![Effect::LoadSeed { generation }],
            }
        }
        StoreAction::SeedSucceeded {
            generation,
            resources,
        } => {
            if generation != state.seed_generation
                || state.seed_status != SeedStatus::Loading
            {
                return unchanged(state);
            }
            let mut next = state.clone();
            let mut snapshots = BTreeMap::new();
            for snapshot in resources {
                let key = snapshot.key().clone();
                snapshots.insert(key, snapshot.with_updated_at(timestamp));
            }
            next.resources = snapshots;
            next.fetches.clear();
            next.seed_status = SeedStatus::Ready;
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::SeedFailed { generation, error } => {
            if generation != state.seed_generation
                || state.seed_status != SeedStatus::Loading
            {
                return unchanged(state);
            }
            let mut next = state.clone();
            next.seed_status = SeedStatus::Failed(error);
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::EventReceived { messages } => {
            let mut next = state.clone();
            for message in messages {
                let operation = message.operation();
                for resource in message.into_resources() {
                    apply_event(&mut next, operation, resource, timestamp);
                }
            }
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::ListenerConnected => {
            let mut next = state.clone();
            next.listener_status = ListenerStatus::Connected;
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::ListenerDisconnected => {
            let mut next = state.clone();
            next.listener_status = ListenerStatus::Disconnected;
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::LiveFetchStarted { key } => {
            let mut next = state.clone();
            insert_fetch(&mut next.fetches, key.clone(), FetchStatus::Loading);
            Transition {
                state: next,
                effects: vec![Effect::FetchResource { key }],
            }
        }
        StoreAction::LiveFetchSucceeded { snapshot } => {
            let key = snapshot.key().clone();
            if state.fetches.get(&key) != Some(&FetchStatus::Loading) {
                return unchanged(state);
            }
            let mut next = state.clone();
            next.resources
                .insert(key.clone(), snapshot.with_updated_at(timestamp));
            next.fetches.remove(&key);
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::LiveFetchFailed { key, error } => {
            if state.fetches.get(&key) != Some(&FetchStatus::Loading) {
                return unchanged(state);
            }
            let mut next = state.clone();
            insert_fetch(&mut next.fetches, key, FetchStatus::Failed(error));
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::ResourceRemoved { key } => {
            let mut next = state.clone();
            next.resources.remove(&key);
            next.fetches.remove(&key);
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
        StoreAction::ResourcesStored { replace, snapshots } => {
            let mut next = state.clone();
            if replace {
                next.resources.clear();
                next.fetches.clear();
            }
            for snapshot in snapshots {
                let key = snapshot.key().clone();
                next.resources
                    .insert(key.clone(), snapshot.with_updated_at(timestamp));
                next.fetches.remove(&key);
            }
            Transition {
                state: next,
                effects: Vec::new(),
            }
        }
    }
}

fn insert_fetch(
    fetches: &mut BTreeMap<ResourceKey, FetchStatus>,
    key: ResourceKey,
    status: FetchStatus,
) {
    if !fetches.contains_key(&key) && fetches.len() >= MAX_FETCH_STATES {
        let evict = fetches
            .iter()
            .find(|(_, value)| !matches!(value, FetchStatus::Loading))
            .map(|(candidate, _)| candidate)
            .or_else(|| fetches.keys().next())
            .cloned();
        if let Some(evict) = evict {
            fetches.remove(&evict);
        }
    }
    fetches.insert(key, status);
}

fn apply_event(
    state: &mut StoreState,
    operation: EventOperation,
    resource: EventResource,
    timestamp: &str,
) {
    let snapshot = ResourceSnapshot::from_event_resource(resource);
    let key = snapshot.key().clone();
    match operation {
        EventOperation::Add => {
            state
                .resources
                .insert(key.clone(), snapshot.with_updated_at(timestamp));
            state.fetches.remove(&key);
        }
        EventOperation::Update => {
            let merged = state
                .resources
                .get(&key)
                .map(|existing| existing.merged(snapshot.fields()));
            if let Some(merged) = merged {
                state
                    .resources
                    .insert(key.clone(), merged.with_updated_at(timestamp));
                state.fetches.remove(&key);
            }
        }
        EventOperation::Delete => {
            state.resources.remove(&key);
            state.fetches.remove(&key);
        }
    }
}
