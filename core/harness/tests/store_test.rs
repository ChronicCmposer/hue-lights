use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hue_harness_core::{
    Clock, Effect, FetchStatus, FileStateLogger, FileToolMetricsLogger, FixedClock, ListenerStatus,
    MAX_FETCH_STATES, MemoryStateLogger, ResourceKey, ResourceSnapshot, SeedStatus,
    StateLogError, Store, StoreAction, StoreEffects, StateUpdateLogger, StateUpdateRecord,
    StoreState, ToolMetricsError, reduce,
};
use libhue::{ErrorCategory, EventMessage, HueError, ResourceId};
use serde_json::{Value, json};

const FIXED_TIMESTAMP: &str = "2020-01-01T12:34:56.789Z";
const EPOCH_TIMESTAMP: &str = "1970-01-01T00:00:00.000Z";

struct StepClock {
    millis: Mutex<u64>,
}

impl StepClock {
    fn new(millis: u64) -> Self {
        Self {
            millis: Mutex::new(millis),
        }
    }

    fn set(&self, millis: u64) {
        *self.millis.lock().expect("clock lock") = millis;
    }
}

impl Clock for StepClock {
    fn now(&self) -> SystemTime {
        let millis = *self.millis.lock().expect("clock lock");
        UNIX_EPOCH + Duration::from_millis(millis)
    }
}

fn apply(store: &Store, action: StoreAction) {
    store.dispatch(action).expect("dispatch");
}

fn with_updated_at(mut value: Value, updated_at: &str) -> Value {
    if let Value::Object(map) = &mut value {
        map.insert("updated_at".to_owned(), json!(updated_at));
    }
    value
}

fn fixed_clock(millis_since_epoch: u64) -> Arc<dyn Clock> {
    Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(millis_since_epoch),
    ))
}

fn temp_log_path(name: &str) -> PathBuf {
    let base = std::env::var_os("TEST_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("hue_harness_{name}"));
    let _ = fs::remove_dir_all(&dir);
    dir.join("state-updates.jsonl")
}

fn log_values(logger: &MemoryStateLogger) -> Vec<Value> {
    logger
        .lines()
        .into_iter()
        .map(|line| serde_json::from_str(&line).expect("state log json line"))
        .collect()
}

fn snapshot(value: Value) -> ResourceSnapshot {
    ResourceSnapshot::from_json_value(value).expect("resource snapshot")
}

fn resource_id(id: &str) -> ResourceId {
    ResourceId::parse(id).expect("resource id")
}

fn resource_key(resource_type: &str, id: &str) -> ResourceKey {
    ResourceKey::new(resource_type, resource_id(id))
}

fn bridge_json() -> Value {
    json!({
        "id": "bridge-1",
        "type": "bridge",
        "id_v1": "/bridge/1",
        "owner": {"rid": "device-0", "rtype": "device"},
        "bridge_id": "001788fffe123456",
        "time_zone": {"time_zone": "UTC"}
    })
}

fn light_json(id: &str, owner: &str, name: &str, on: bool, brightness: f64) -> Value {
    json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": owner, "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on},
        "dimming": {"brightness": brightness, "min_dim_level": 1.0},
        "color_temperature": {
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        },
        "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
    })
}

fn room_json(id: &str, name: &str, children: Value) -> Value {
    json!({
        "id": id,
        "type": "room",
        "id_v1": "/groups/1",
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "living_room"}
    })
}

fn zone_json(id: &str, name: &str, children: Value) -> Value {
    json!({
        "id": id,
        "type": "zone",
        "id_v1": "/groups/2",
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "downstairs"}
    })
}

fn grouped_light_json(
    id: &str,
    owner_id: &str,
    owner_type: &str,
    on: bool,
    brightness: f64,
) -> Value {
    json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": "/groups/1/grouped_light",
        "owner": {"rid": owner_id, "rtype": owner_type},
        "on": {"on": on},
        "dimming": {"brightness": brightness}
    })
}

fn scene_json(id: &str, group_id: &str) -> Value {
    json!({
        "id": id,
        "type": "scene",
        "id_v1": "/scenes/1",
        "actions": [],
        "group": {"rid": group_id, "rtype": "room"},
        "metadata": {"name": format!("Scene {id}"), "archetype": "alternate"},
        "speed": 0.5,
        "auto_dynamic": false,
        "status": {"active": "inactive"}
    })
}

fn device_json(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "type": "device",
        "id_v1": "/lights/1",
        "metadata": {"name": name, "archetype": "desk_lamp"}
    })
}

fn event_message(operation: &str, resources: Vec<Value>) -> EventMessage {
    serde_json::from_value(json!({
        "id": "event-1",
        "creationtime": "2026-12-27T00:00:00Z",
        "type": operation,
        "data": resources
    }))
    .expect("event message")
}

fn seed_store(store: &Store, resources: Vec<Value>) {
    apply(&store, StoreAction::SeedStarted);
    let generation = store.select(StoreState::seed_generation);
    apply(&store, StoreAction::SeedSucceeded {
        generation,
        resources: resources.into_iter().map(snapshot).collect(),
    });
}

fn seeded(resources: Vec<Value>) -> Store {
    let store = Store::new();
    seed_store(&store, resources);
    store
}

struct RecordingEffects {
    calls: Mutex<Vec<String>>,
}

impl RecordingEffects {
    fn new() -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().expect("calls lock").clone()
    }
}

impl StoreEffects for RecordingEffects {
    fn load_seed(&self, _store: &Store, generation: u64) {
        self.calls
            .lock()
            .expect("calls lock")
            .push(format!("seed:{generation}"));
    }

    fn fetch_resource(&self, _store: &Store, key: ResourceKey) {
        self.calls.lock().expect("calls lock").push(format!(
            "fetch:{}/{}",
            key.resource_type(),
            key.id()
        ));
    }
}

struct SeedingEffects {
    observed: Mutex<Vec<(u64, u64, SeedStatus)>>,
    snapshot: ResourceSnapshot,
}

impl StoreEffects for SeedingEffects {
    fn load_seed(&self, store: &Store, generation: u64) {
        let (current_generation, status) =
            store.select(|state| (state.seed_generation(), state.seed_status().clone()));
        self.observed.lock().expect("observed lock").push((
            generation,
            current_generation,
            status,
        ));
        apply(&store, StoreAction::SeedSucceeded {
            generation,
            resources: vec![self.snapshot.clone()],
        });
    }

    fn fetch_resource(&self, _store: &Store, _key: ResourceKey) {
        panic!("unexpected fetch_resource effect");
    }
}

struct FetchingEffects {
    key: ResourceKey,
    snapshot: ResourceSnapshot,
    observed_loading: AtomicBool,
}

impl StoreEffects for FetchingEffects {
    fn load_seed(&self, _store: &Store, _generation: u64) {
        panic!("unexpected load_seed effect");
    }

    fn fetch_resource(&self, store: &Store, key: ResourceKey) {
        assert_eq!(key, self.key);
        let loading = store.select(|state| {
            state.fetch_status(&key) == Some(&FetchStatus::Loading)
        });
        self.observed_loading.store(loading, Ordering::SeqCst);
        apply(&store, StoreAction::LiveFetchSucceeded {
            snapshot: self.snapshot.clone(),
        });
    }
}

#[test]
fn initial_state_selectors_report_missing_and_empty_resources() {
    let state = StoreState::default();

    assert_eq!(state.listener_status(), ListenerStatus::Disconnected);
    assert_eq!(state.seed_status(), &SeedStatus::Idle);
    assert_eq!(state.seed_generation(), 0);
    assert_eq!(state.resource_count(), 0);
    assert!(state.resources().next().is_none());
    assert_eq!(
        state.bridge_info().expect_err("missing bridge").category(),
        ErrorCategory::NotFound
    );
    let id = resource_id("light-1");
    assert_eq!(
        state.light(&id).expect_err("missing light").category(),
        ErrorCategory::NotFound
    );
    assert_eq!(
        state.group(&id).expect_err("missing group").category(),
        ErrorCategory::NotFound
    );
    assert!(state.lights().expect("empty lights").is_empty());
    assert!(state.groups().expect("empty groups").is_empty());
    assert!(state.scenes().expect("empty scenes").is_empty());
}

#[test]
fn snapshot_validation_rejects_missing_identity_without_echoing_values() {
    let missing_type =
        ResourceSnapshot::from_json_value(json!({"id": "light-1"})).expect_err("missing type");
    assert_eq!(missing_type.category(), ErrorCategory::Protocol);

    let invalid_type = ResourceSnapshot::from_json_value(json!({
        "id": "light-1",
        "type": "bad type value"
    }))
    .expect_err("invalid type");
    assert_eq!(invalid_type.category(), ErrorCategory::Protocol);
    assert!(!invalid_type.context().contains("bad type value"));
}

#[test]
fn grouped_light_empty_optional_state_objects_decode_in_store_selectors() {
    let store = seeded(vec![
        light_json("light-1", "device-1", "Alpha", true, 70.0),
        room_json(
            "room-1",
            "Living Room",
            json!([{"rid": "light-1", "rtype": "light"}]),
        ),
        json!({
            "id": "grouped-room",
            "type": "grouped_light",
            "id_v1": "/groups/1/grouped_light",
            "owner": {"rid": "room-1", "rtype": "room"},
            "on": {"on": true},
            "dimming": {"brightness": 65.61},
            "dimming_delta": {},
            "color_temperature": {},
            "color_temperature_delta": {},
            "color": {},
            "alert": {"action_values": ["breathe"]},
            "signaling": {"signal_values": ["alternating", "no_signal", "on_off", "on_off_color"]},
            "dynamics": {}
        }),
    ]);

    let groups = store.state().groups().expect("groups selector");
    assert_eq!(groups.len(), 1);
    let grouped = groups[0].grouped_light().expect("grouped light");
    assert_eq!(grouped.dimming().expect("dimming").brightness(), 65.61);
    assert!(grouped.color_temperature().is_none());
    assert!(grouped.color().is_none());
}

#[test]
fn seed_started_increments_generation_and_requests_seed_effect() {
    let initial = StoreState::default();

    let first = reduce(&initial, StoreAction::SeedStarted, FIXED_TIMESTAMP);
    assert_eq!(first.state.seed_generation(), 1);
    assert_eq!(first.state.seed_status(), &SeedStatus::Loading);
    assert_eq!(first.effects, vec![Effect::LoadSeed { generation: 1 }]);

    let second = reduce(&first.state, StoreAction::SeedStarted, FIXED_TIMESTAMP);
    assert_eq!(second.state.seed_generation(), 2);
    assert_eq!(second.state.seed_status(), &SeedStatus::Loading);
    assert_eq!(second.effects, vec![Effect::LoadSeed { generation: 2 }]);
    assert_eq!(initial, StoreState::default());
}

#[test]
fn seed_succeeded_populates_snapshots_and_selectors() {
    let store = seeded(vec![
        bridge_json(),
        light_json("light-2", "device-2", "Beta", false, 20.0),
        light_json("light-1", "device-1", "Alpha", true, 70.0),
        room_json(
            "room-1",
            "Living Room",
            json!([
                {"rid": "light-1", "rtype": "light"},
                {"rid": "device-2", "rtype": "device"}
            ]),
        ),
        zone_json("zone-1", "Downstairs", json!([{"rid": "light-2", "rtype": "light"}])),
        grouped_light_json("grouped-room", "room-1", "room", true, 70.0),
        grouped_light_json("grouped-zone", "zone-1", "zone", false, 20.0),
        scene_json("scene-1", "room-1"),
        device_json("device-2", "Beta Device"),
    ]);

    let state = store.state();
    assert_eq!(state.seed_status(), &SeedStatus::Ready);
    assert_eq!(state.seed_generation(), 1);
    assert_eq!(state.resource_count(), 9);

    let bridge = state.bridge_info().expect("bridge selector");
    assert_eq!(bridge.id(), &resource_id("bridge-1"));
    assert_eq!(bridge.bridge_id(), "001788fffe123456");

    let lights: Vec<String> = state
        .lights()
        .expect("lights selector")
        .into_iter()
        .map(|light| light.id().as_str().to_owned())
        .collect();
    assert_eq!(lights, vec!["light-1", "light-2"]);
    let single = state.light(&resource_id("light-1")).expect("light selector");
    assert_eq!(single.metadata().name(), "Alpha");
    assert!(single.on().on());
    assert_eq!(single.dimming().expect("dimming").brightness(), 70.0);

    let groups = state.groups().expect("groups selector");
    assert_eq!(groups.len(), 2);
    assert_eq!(groups[0].id(), &resource_id("room-1"));
    assert_eq!(groups[0].name(), "Living Room");
    assert_eq!(groups[0].child_light_ids(), &[
        resource_id("light-1"),
        resource_id("light-2")
    ]);
    assert_eq!(
        groups[0].grouped_light().expect("room grouped light").id(),
        &resource_id("grouped-room")
    );
    assert_eq!(groups[1].id(), &resource_id("zone-1"));
    assert_eq!(groups[1].child_light_ids(), &[resource_id("light-2")]);
    assert_eq!(
        state
            .group(&resource_id("room-1"))
            .expect("group selector"),
        groups[0]
    );
    assert_eq!(
        state
            .group(&resource_id("missing-group"))
            .expect_err("missing group")
            .category(),
        ErrorCategory::NotFound
    );

    let scenes = state.scenes().expect("scenes selector");
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0].id(), &resource_id("scene-1"));
    assert_eq!(scenes[0].group().rid(), &resource_id("room-1"));

    let device = state
        .resource(&resource_key("device", "device-2"))
        .expect("generic resource");
    assert_eq!(
        device.field("metadata"),
        Some(&json!({"name": "Beta Device", "archetype": "desk_lamp"}))
    );
}

#[test]
fn snapshots_track_last_update_time_from_the_injected_clock() {
    let clock = Arc::new(StepClock::new(1_577_882_096_789));
    let store = Store::with_logger_and_clock(Arc::new(MemoryStateLogger::new()), clock.clone());
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedSucceeded {
        generation: 1,
        resources: vec![
            snapshot(light_json("light-1", "device-1", "Desk", true, 42.5)),
            snapshot(light_json("light-2", "device-2", "Lamp", false, 20.0)),
            snapshot(bridge_json()),
        ],
    });
    let first_key = resource_key("light", "light-1");
    let second_key = resource_key("light", "light-2");
    let bridge_key = resource_key("bridge", "bridge-1");
    let state = store.state();
    assert_eq!(
        state.resource(&first_key).expect("light").updated_at(),
        FIXED_TIMESTAMP
    );
    assert_eq!(
        state.resource(&bridge_key).expect("bridge").updated_at(),
        FIXED_TIMESTAMP
    );
    assert_eq!(state.oldest_updated_at(&["light"]), Some(FIXED_TIMESTAMP));
    assert_eq!(state.oldest_updated_at(&["scene"]), None);

    clock.set(1_577_882_097_789);
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({"id": "light-1", "type": "light", "on": {"on": false}})],
        )],
    });
    let state = store.state();
    assert_eq!(
        state.resource(&first_key).expect("light").updated_at(),
        "2020-01-01T12:34:57.789Z"
    );
    assert_eq!(state.oldest_updated_at(&["light"]), Some(FIXED_TIMESTAMP));

    clock.set(1_577_882_098_789);
    apply(&store, StoreAction::LiveFetchStarted {
        key: second_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-2", "device-2", "Lamp", true, 30.0)),
    });
    let state = store.state();
    assert_eq!(
        state.resource(&second_key).expect("light").updated_at(),
        "2020-01-01T12:34:58.789Z"
    );
    assert_eq!(
        state.oldest_updated_at(&["light"]),
        Some("2020-01-01T12:34:57.789Z")
    );

    clock.set(1_577_882_099_789);
    apply(&store, StoreAction::ResourcesStored {
        replace: false,
        snapshots: vec![snapshot(light_json(
            "light-2", "device-2", "Lamp", false, 35.0,
        ))],
    });
    let state = store.state();
    assert_eq!(
        state.resource(&second_key).expect("light").updated_at(),
        "2020-01-01T12:34:59.789Z"
    );
    assert_eq!(
        state.oldest_updated_at(&["light"]),
        Some("2020-01-01T12:34:57.789Z")
    );
    assert_eq!(
        state.oldest_updated_at(&["light", "bridge"]),
        Some(FIXED_TIMESTAMP)
    );
}

#[test]
fn seed_success_replaces_cache_and_clears_fetch_state() {
    let store = seeded(vec![light_json("light-old", "device-1", "Old", true, 50.0)]);
    let old_key = resource_key("light", "light-old");
    apply(&store, StoreAction::LiveFetchStarted {
        key: old_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: old_key.clone(),
        error: HueError::timeout("fetch timed out"),
    });
    apply(&store, StoreAction::SeedStarted);
    let generation = store.select(StoreState::seed_generation);
    let state_during_load = store.state();
    assert_eq!(state_during_load.seed_status(), &SeedStatus::Loading);
    assert!(state_during_load.light(&resource_id("light-old")).is_ok());

    apply(&store, StoreAction::SeedSucceeded {
        generation,
        resources: vec![snapshot(light_json(
            "light-new",
            "device-1",
            "New",
            false,
            10.0,
        ))],
    });

    let state = store.state();
    assert_eq!(state.seed_status(), &SeedStatus::Ready);
    assert_eq!(state.resource_count(), 1);
    assert_eq!(
        state
            .light(&resource_id("light-old"))
            .expect_err("old light cleared")
            .category(),
        ErrorCategory::NotFound
    );
    assert!(state.light(&resource_id("light-new")).is_ok());
    assert_eq!(state.fetch_status(&old_key), None);
    assert_eq!(store.select(StoreState::resource_count), 1);
}

#[test]
fn stale_seed_results_are_ignored() {
    let store = Store::new();
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedStarted);
    let state = store.state();
    assert_eq!(state.seed_generation(), 2);
    assert_eq!(state.seed_status(), &SeedStatus::Loading);

    let stale_success = reduce(
        &state,
        StoreAction::SeedSucceeded {
            generation: 1,
            resources: vec![snapshot(light_json(
                "light-1", "device-1", "Stale", true, 50.0,
            ))],
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(stale_success.state, state);
    assert!(stale_success.effects.is_empty());

    let stale_failure = reduce(
        &state,
        StoreAction::SeedFailed {
            generation: 1,
            error: HueError::timeout("stale timeout"),
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(stale_failure.state, state);
    assert!(stale_failure.effects.is_empty());

    apply(&store, StoreAction::SeedFailed {
        generation: 2,
        error: HueError::protocol("seed rejected"),
    });
    let failed = store.state();
    assert_eq!(
        failed.seed_status(),
        &SeedStatus::Failed(HueError::protocol("seed rejected"))
    );
    assert_eq!(failed.resource_count(), 0);
    assert_eq!(failed.seed_generation(), 2);

    let late_success = reduce(
        &failed,
        StoreAction::SeedSucceeded {
            generation: 2,
            resources: vec![snapshot(light_json(
                "light-1", "device-1", "Late", true, 50.0,
            ))],
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(late_success.state, failed);
    let late_failure = reduce(
        &failed,
        StoreAction::SeedFailed {
            generation: 2,
            error: HueError::timeout("late timeout"),
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(late_failure.state, failed);
}

#[test]
fn seed_failure_keeps_existing_cache_and_records_error() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let key = resource_key("light", "light-1");
    apply(&store, StoreAction::LiveFetchStarted {
        key: key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("live timeout"),
    });
    apply(&store, StoreAction::SeedStarted);
    let generation = store.select(StoreState::seed_generation);
    assert_eq!(generation, 2);

    apply(&store, StoreAction::SeedFailed {
        generation,
        error: HueError::http("reseed failed"),
    });

    let state = store.state();
    assert_eq!(
        state.seed_status(),
        &SeedStatus::Failed(HueError::http("reseed failed"))
    );
    assert_eq!(state.seed_generation(), 2);
    assert!(state.light(&resource_id("light-1")).is_ok());
    assert_eq!(
        state.fetch_status(&key),
        Some(&FetchStatus::Failed(HueError::timeout("live timeout")))
    );
}

#[test]
fn listener_status_tracks_connect_and_disconnect_without_clearing_cache() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    assert_eq!(store.state().listener_status(), ListenerStatus::Disconnected);

    apply(&store, StoreAction::ListenerConnected);
    assert_eq!(store.state().listener_status(), ListenerStatus::Connected);
    apply(&store, StoreAction::ListenerConnected);
    assert_eq!(store.state().listener_status(), ListenerStatus::Connected);

    apply(&store, StoreAction::ListenerDisconnected);
    let state = store.state();
    assert_eq!(state.listener_status(), ListenerStatus::Disconnected);
    assert!(state.light(&resource_id("light-1")).is_ok());
}

#[test]
fn event_add_inserts_and_replaces_snapshots() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![
            event_message(
                "add",
                vec![light_json("light-2", "device-2", "Lamp", false, 15.0)],
            ),
            event_message("add", vec![device_json("device-9", "Sensor")]),
        ],
    });

    let state = store.state();
    assert_eq!(state.resource_count(), 3);
    let added = state.light(&resource_id("light-2")).expect("added light");
    assert_eq!(added.metadata().name(), "Lamp");
    assert!(!added.on().on());
    assert!(
        state
            .resource(&resource_key("device", "device-9"))
            .is_some()
    );

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "add",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "id_v1": "/lights/1",
                "owner": {"rid": "device-1", "rtype": "device"},
                "metadata": {"name": "Replaced", "archetype": "desk_lamp"},
                "on": {"on": false}
            })],
        )],
    });

    let replaced = store
        .state()
        .light(&resource_id("light-1"))
        .expect("replaced light");
    assert_eq!(replaced.metadata().name(), "Replaced");
    assert!(!replaced.on().on());
    assert!(replaced.dimming().is_none());
    assert_eq!(store.state().resource_count(), 3);
}

#[test]
fn event_update_merges_changed_fields_and_preserves_others() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let before = store.state();
    let before_light = before.light(&resource_id("light-1")).expect("before light");

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": false},
                "dimming": {"brightness": 80.0}
            })],
        )],
    });

    let after = store.state();
    let updated = after.light(&resource_id("light-1")).expect("updated light");
    assert!(!updated.on().on());
    assert_eq!(updated.dimming().expect("dimming").brightness(), 80.0);
    assert_eq!(updated.metadata().name(), "Desk");
    assert_eq!(
        updated
            .color_temperature()
            .expect("color temperature")
            .mirek(),
        Some(300)
    );
    assert_eq!(updated.color().expect("color").xy().x(), 0.3);
    assert!(before_light.on().on());
    assert_eq!(before_light.dimming().expect("dimming").brightness(), 42.5);
    assert!(
        before
            .light(&resource_id("light-1"))
            .expect("cached")
            .on()
            .on()
    );
}

#[test]
fn event_update_with_null_gamut_preserves_cached_color_fields() {
    let mut seeded_light = light_json("light-1", "device-1", "Desk", true, 42.5);
    seeded_light["color"]["gamut"] = json!({
        "red": {"x": 0.7, "y": 0.3},
        "green": {"x": 0.17, "y": 0.7},
        "blue": {"x": 0.15, "y": 0.06}
    });
    let store = seeded(vec![seeded_light]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "color": {"xy": {"x": 0.5, "y": 0.5}, "gamut": null}
            })],
        )],
    });

    let state = store.state();
    let raw = state
        .resource(&resource_key("light", "light-1"))
        .expect("cached light")
        .field("color")
        .cloned();
    assert_eq!(
        raw,
        Some(json!({
            "xy": {"x": 0.5, "y": 0.5},
            "gamut": {
                "red": {"x": 0.7, "y": 0.3},
                "green": {"x": 0.17, "y": 0.7},
                "blue": {"x": 0.15, "y": 0.06}
            },
            "gamut_type": "C"
        }))
    );
    let light = state.light(&resource_id("light-1")).expect("decoded light");
    let color = light.color().expect("color");
    assert_eq!(color.xy().x(), 0.5);
    assert_eq!(color.xy().y(), 0.5);
    assert!(color.gamut().is_some());
    assert_eq!(color.gamut_type(), Some("C"));
}

#[test]
fn event_update_with_empty_objects_preserves_cached_state_and_adds_nothing() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {},
                "dimming": {},
                "color_temperature": {},
                "color": {"xy": {}, "gamut": {}},
                "dynamics": {}
            })],
        )],
    });

    let state = store.state();
    let snapshot = state
        .resource(&resource_key("light", "light-1"))
        .expect("cached light");
    assert_eq!(snapshot.field("on"), Some(&json!({"on": true})));
    assert_eq!(
        snapshot.field("dimming"),
        Some(&json!({"brightness": 42.5, "min_dim_level": 1.0}))
    );
    assert_eq!(
        snapshot.field("color"),
        Some(&json!({
            "xy": {"x": 0.3, "y": 0.4},
            "gamut_type": "C"
        }))
    );
    assert_eq!(
        snapshot.field("color_temperature"),
        Some(&json!({
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        }))
    );
    assert_eq!(snapshot.field("dynamics"), None);
    let light = state.light(&resource_id("light-1")).expect("decoded light");
    assert!(light.on().on());
    assert_eq!(light.dimming().expect("dimming").brightness(), 42.5);
    assert_eq!(
        light
            .color_temperature()
            .expect("color temperature")
            .mirek(),
        Some(300)
    );
    assert_eq!(light.color().expect("color").xy().x(), 0.3);
}

#[test]
fn event_update_merges_nested_objects_preserving_untouched_fields() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "metadata": {"name": "Reading"},
                "color": {"xy": {"x": 0.6}}
            })],
        )],
    });

    let state = store.state();
    let snapshot = state
        .resource(&resource_key("light", "light-1"))
        .expect("cached light");
    assert_eq!(
        snapshot.field("metadata"),
        Some(&json!({"name": "Reading", "archetype": "desk_lamp"}))
    );
    assert_eq!(
        snapshot.field("color"),
        Some(&json!({
            "xy": {"x": 0.6, "y": 0.4},
            "gamut_type": "C"
        }))
    );
    let light = state.light(&resource_id("light-1")).expect("decoded light");
    assert_eq!(light.metadata().name(), "Reading");
    assert_eq!(light.color().expect("color").xy().x(), 0.6);
    assert_eq!(light.color().expect("color").xy().y(), 0.4);
    assert_eq!(light.color().expect("color").gamut_type(), Some("C"));
}

#[test]
fn event_update_replaces_arrays_and_scalars_while_merging_objects() {
    let store = seeded(vec![room_json(
        "room-1",
        "Living Room",
        json!([
            {"rid": "light-1", "rtype": "light"},
            {"rid": "light-2", "rtype": "light"}
        ]),
    )]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "id_v1": "/groups/9",
                "children": [{"rid": "light-3", "rtype": "light"}],
                "metadata": {"name": "Den"}
            })],
        )],
    });

    let state = store.state();
    let snapshot = state
        .resource(&resource_key("room", "room-1"))
        .expect("cached room");
    assert_eq!(snapshot.field("id_v1"), Some(&json!("/groups/9")));
    assert_eq!(
        snapshot.field("children"),
        Some(&json!([{"rid": "light-3", "rtype": "light"}]))
    );
    assert_eq!(
        snapshot.field("metadata"),
        Some(&json!({"name": "Den", "archetype": "living_room"}))
    );

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": []
            })],
        )],
    });
    let cleared = store
        .state()
        .resource(&resource_key("room", "room-1"))
        .expect("cached room")
        .field("children")
        .cloned();
    assert_eq!(cleared, Some(json!([])));
}

#[test]
fn event_add_replaces_snapshot_and_delete_removes_it_while_update_merges() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "add",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "id_v1": "/lights/1",
                "owner": {"rid": "device-1", "rtype": "device"},
                "metadata": {"name": "Replaced", "archetype": "desk_lamp"},
                "on": {"on": false}
            })],
        )],
    });
    let state = store.state();
    let after_add = state
        .resource(&resource_key("light", "light-1"))
        .expect("added light");
    assert_eq!(
        after_add.field("metadata"),
        Some(&json!({"name": "Replaced", "archetype": "desk_lamp"}))
    );
    assert_eq!(after_add.field("dimming"), None);
    assert_eq!(after_add.field("color"), None);
    assert_eq!(after_add.field("color_temperature"), None);

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "dimming": {"brightness": 77.0}
            })],
        )],
    });
    let after_update = store.state();
    let updated = after_update
        .resource(&resource_key("light", "light-1"))
        .expect("updated light");
    assert_eq!(
        updated.field("metadata"),
        Some(&json!({"name": "Replaced", "archetype": "desk_lamp"}))
    );
    assert_eq!(
        updated.field("dimming"),
        Some(&json!({"brightness": 77.0}))
    );
    let updated_json = updated.to_json();
    assert_eq!(updated_json["id"], json!("light-1"));
    assert_eq!(updated_json["type"], json!("light"));

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "delete",
            vec![json!({"id": "light-1", "type": "light"})],
        )],
    });
    assert_eq!(store.state().resource_count(), 0);
}

#[test]
fn event_update_for_missing_resource_is_ignored() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let missing_key = resource_key("light", "light-9");
    apply(&store, StoreAction::LiveFetchStarted {
        key: missing_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: missing_key.clone(),
        error: HueError::not_found("light light-9 was not found"),
    });
    let before = store.state();

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-9",
                "type": "light",
                "on": {"on": true}
            })],
        )],
    });

    let after = store.state();
    assert_eq!(after.resource(&missing_key), None);
    assert_eq!(
        after
            .light(&resource_id("light-9"))
            .expect_err("missing light")
            .category(),
        ErrorCategory::NotFound
    );
    assert_eq!(
        after.fetch_status(&missing_key),
        Some(&FetchStatus::Failed(HueError::not_found(
            "light light-9 was not found"
        )))
    );
    assert_eq!(after.resource_count(), before.resource_count());
}

#[test]
fn event_delete_removes_resource_and_fetch_state() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let key = resource_key("light", "light-1");
    apply(&store, StoreAction::LiveFetchStarted {
        key: key.clone(),
    });
    assert_eq!(store.state().fetch_status(&key), Some(&FetchStatus::Loading));

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "delete",
            vec![json!({"id": "light-1", "type": "light"})],
        )],
    });

    let state = store.state();
    assert_eq!(state.resource_count(), 0);
    assert_eq!(state.fetch_status(&key), None);
    assert_eq!(
        state
            .light(&resource_id("light-1"))
            .expect_err("deleted light")
            .category(),
        ErrorCategory::NotFound
    );

    let unchanged = reduce(
        &state,
        StoreAction::EventReceived {
            messages: vec![event_message(
                "delete",
                vec![json!({"id": "light-404", "type": "light"})],
            )],
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(unchanged.state, state);
}

#[test]
fn event_messages_apply_in_order() {
    let store = seeded(Vec::new());

    apply(&store, StoreAction::EventReceived {
        messages: vec![
            event_message(
                "add",
                vec![light_json("light-2", "device-1", "Lamp", true, 10.0)],
            ),
            event_message(
                "update",
                vec![json!({
                    "id": "light-2",
                    "type": "light",
                    "dimming": {"brightness": 20.0}
                })],
            ),
        ],
    });
    let merged = store
        .state()
        .light(&resource_id("light-2"))
        .expect("added then updated");
    assert!(merged.on().on());
    assert_eq!(merged.dimming().expect("dimming").brightness(), 20.0);

    apply(&store, StoreAction::EventReceived {
        messages: vec![
            event_message(
                "delete",
                vec![json!({"id": "light-2", "type": "light"})],
            ),
            event_message(
                "add",
                vec![light_json("light-2", "device-1", "Lamp", false, 30.0)],
            ),
        ],
    });
    let readded = store
        .state()
        .light(&resource_id("light-2"))
        .expect("readded light");
    assert!(!readded.on().on());
    assert_eq!(readded.dimming().expect("dimming").brightness(), 30.0);
}

#[test]
fn live_fetch_started_records_loading_and_requests_effect() {
    let initial = StoreState::default();
    let key = resource_key("light", "light-2");
    let transition = reduce(
        &initial,
        StoreAction::LiveFetchStarted { key: key.clone() },
        FIXED_TIMESTAMP,
    );
    assert_eq!(
        transition.state.fetch_status(&key),
        Some(&FetchStatus::Loading)
    );
    assert_eq!(
        transition.effects,
        vec![Effect::FetchResource { key: key.clone() }]
    );
    assert_eq!(transition.state.resource_count(), 0);

    let with_failure = reduce(
        &transition.state,
        StoreAction::LiveFetchFailed {
            key: key.clone(),
            error: HueError::timeout("timed out"),
        },
        FIXED_TIMESTAMP,
    );
    assert_eq!(
        with_failure.state.fetch_status(&key),
        Some(&FetchStatus::Failed(HueError::timeout("timed out")))
    );
    let retried = reduce(
        &with_failure.state,
        StoreAction::LiveFetchStarted { key: key.clone() },
        FIXED_TIMESTAMP,
    );
    assert_eq!(
        retried.state.fetch_status(&key),
        Some(&FetchStatus::Loading)
    );
}

#[test]
fn live_fetch_success_caches_snapshot_and_clears_status() {
    let store = Store::new();
    let key = resource_key("light", "light-2");
    apply(&store, StoreAction::LiveFetchStarted {
        key: key.clone(),
    });
    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-2", "device-1", "Lamp", true, 55.0)),
    });

    let state = store.state();
    assert_eq!(state.fetch_status(&key), None);
    let light = state.light(&resource_id("light-2")).expect("healed light");
    assert_eq!(light.metadata().name(), "Lamp");
    assert_eq!(light.dimming().expect("dimming").brightness(), 55.0);
}

#[test]
fn live_fetch_failure_records_error_without_touching_cache() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let missing_key = resource_key("light", "light-9");
    apply(&store, StoreAction::LiveFetchStarted {
        key: missing_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: missing_key.clone(),
        error: HueError::timeout("live timeout"),
    });
    let state = store.state();
    assert_eq!(
        state.fetch_status(&missing_key),
        Some(&FetchStatus::Failed(HueError::timeout("live timeout")))
    );
    assert_eq!(
        state
            .light(&resource_id("light-9"))
            .expect_err("missing light")
            .category(),
        ErrorCategory::NotFound
    );

    let existing_key = resource_key("light", "light-1");
    apply(&store, StoreAction::LiveFetchStarted {
        key: existing_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: existing_key.clone(),
        error: HueError::http("server error"),
    });
    let after = store.state();
    assert_eq!(
        after.fetch_status(&existing_key),
        Some(&FetchStatus::Failed(HueError::http("server error")))
    );
    let cached = after.light(&resource_id("light-1")).expect("cached light");
    assert!(cached.on().on());
    assert_eq!(cached.dimming().expect("dimming").brightness(), 42.5);
}

#[test]
fn fetch_state_map_is_bounded() {
    let store = Store::new();
    for index in 0..MAX_FETCH_STATES {
        let key = resource_key("light", &format!("light-{index:03}"));
        apply(&store, StoreAction::LiveFetchStarted { key: key.clone() });
        apply(&store, StoreAction::LiveFetchFailed {
            key,
            error: HueError::timeout("timeout"),
        });
    }
    assert_eq!(store.select(StoreState::fetch_count), MAX_FETCH_STATES);

    let loading_key = resource_key("light", "light-100");
    apply(&store, StoreAction::LiveFetchStarted {
        key: loading_key.clone(),
    });
    assert_eq!(store.select(StoreState::fetch_count), MAX_FETCH_STATES);
    assert_eq!(
        store.state().fetch_status(&loading_key),
        Some(&FetchStatus::Loading)
    );
    assert_eq!(
        store.state().fetch_status(&resource_key("light", "light-000")),
        None
    );

    let overflow_key = resource_key("light", "light-101");
    apply(&store, StoreAction::LiveFetchStarted {
        key: overflow_key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: overflow_key.clone(),
        error: HueError::timeout("timeout"),
    });
    assert_eq!(store.select(StoreState::fetch_count), MAX_FETCH_STATES);
    assert_eq!(
        store.state().fetch_status(&overflow_key),
        Some(&FetchStatus::Failed(HueError::timeout("timeout")))
    );
    assert_eq!(
        store.state().fetch_status(&resource_key("light", "light-001")),
        None
    );
    assert_eq!(
        store.state().fetch_status(&loading_key),
        Some(&FetchStatus::Loading)
    );
}

#[test]
fn live_fetch_results_require_a_pending_fetch() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let key = resource_key("light", "light-1");
    let before = store.state();

    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-2", "device-1", "Lamp", true, 55.0)),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("unexpected timeout"),
    });
    assert_eq!(store.state(), before);

    apply(&store, StoreAction::LiveFetchStarted {
        key: key.clone(),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("live timeout"),
    });
    let failed = store.state();
    assert_eq!(
        failed.fetch_status(&key),
        Some(&FetchStatus::Failed(HueError::timeout("live timeout")))
    );
    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-1", "device-1", "Newer", false, 10.0)),
    });
    assert_eq!(store.state(), failed);
}

#[test]
fn event_delete_invalidates_pending_live_fetch() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let key = resource_key("light", "light-1");
    apply(&store, StoreAction::LiveFetchStarted {
        key: key.clone(),
    });
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "delete",
            vec![json!({"id": "light-1", "type": "light"})],
        )],
    });
    assert_eq!(store.state().fetch_status(&key), None);

    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-1", "device-1", "Stale", true, 42.5)),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("late timeout"),
    });

    let state = store.state();
    assert_eq!(state.resource_count(), 0);
    assert_eq!(state.fetch_status(&key), None);
    assert_eq!(
        state
            .light(&resource_id("light-1"))
            .expect_err("deleted light")
            .category(),
        ErrorCategory::NotFound
    );
}

#[test]
fn resource_keys_include_resource_type_and_id() {
    let store = seeded(vec![
        light_json("shared", "device-1", "Desk", true, 42.5),
        room_json("shared", "Shared Room", json!([])),
    ]);
    assert_eq!(store.state().resource_count(), 2);

    apply(&store, StoreAction::EventReceived {
        messages: vec![
            event_message(
                "update",
                vec![json!({
                    "id": "shared",
                    "type": "light",
                    "on": {"on": false}
                })],
            ),
            event_message(
                "delete",
                vec![json!({"id": "shared", "type": "room"})],
            ),
        ],
    });

    let state = store.state();
    assert_eq!(state.resource_count(), 1);
    assert!(
        !state
            .light(&resource_id("shared"))
            .expect("light")
            .on()
            .on()
    );
    assert_eq!(
        state
            .group(&resource_id("shared"))
            .expect_err("deleted room")
            .category(),
        ErrorCategory::NotFound
    );
}

#[test]
fn selector_decode_failure_reports_protocol_error_without_value_echo() {
    let store = seeded(vec![json!({"id": "light-1", "type": "light"})]);
    let state = store.state();
    assert_eq!(state.resource_count(), 1);

    let lights_error = state.lights().expect_err("malformed light");
    assert_eq!(lights_error.category(), ErrorCategory::Protocol);
    assert!(lights_error.context().contains("could not be decoded"));
    let light_error = state
        .light(&resource_id("light-1"))
        .expect_err("malformed light");
    assert_eq!(light_error.category(), ErrorCategory::Protocol);
    assert!(!light_error.context().contains("apiToken"));
    assert_eq!(
        state.bridge_info().expect_err("no bridge").category(),
        ErrorCategory::NotFound
    );
}

#[test]
fn reducer_and_store_do_not_alias_previous_state() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let before = store.state();
    let before_light = before.light(&resource_id("light-1")).expect("before light");
    let message = event_message(
        "update",
        vec![json!({
            "id": "light-1",
            "type": "light",
            "on": {"on": false},
            "dimming": {"brightness": 80.0}
        })],
    );
    let action = StoreAction::EventReceived {
        messages: vec![message.clone()],
    };

    let first = reduce(&before, action.clone(), FIXED_TIMESTAMP);
    let second = reduce(&before, action.clone(), FIXED_TIMESTAMP);
    assert_eq!(first.state, second.state);
    apply(&store, action);

    let after = store.state();
    assert_ne!(before, after);
    assert_eq!(before.seed_status(), &SeedStatus::Ready);
    assert!(before_light.on().on());
    assert_eq!(before_light.dimming().expect("dimming").brightness(), 42.5);
    let before_again = before.light(&resource_id("light-1")).expect("before again");
    assert!(before_again.on().on());
    assert_eq!(before_again.dimming().expect("dimming").brightness(), 42.5);
    let after_light = after.light(&resource_id("light-1")).expect("after light");
    assert!(!after_light.on().on());
    assert_eq!(after_light.dimming().expect("dimming").brightness(), 80.0);
}

#[test]
fn store_clone_shares_state_and_returned_snapshots_are_independent() {
    let store = seeded(vec![light_json("light-1", "device-1", "Desk", true, 42.5)]);
    let clone = store.clone();
    let snapshot_state = store.state();

    apply(&clone, StoreAction::ListenerConnected);
    assert_eq!(store.select(StoreState::listener_status), ListenerStatus::Connected);
    assert_eq!(
        snapshot_state.listener_status(),
        ListenerStatus::Disconnected
    );

    apply(&clone, StoreAction::EventReceived {
        messages: vec![event_message(
            "delete",
            vec![json!({"id": "light-1", "type": "light"})],
        )],
    });
    assert_eq!(store.select(StoreState::resource_count), 0);
    assert!(snapshot_state.light(&resource_id("light-1")).is_ok());
}

#[test]
fn stale_actions_do_not_emit_effects() {
    let effects = Arc::new(RecordingEffects::new());
    let store = Store::with_effects(effects.clone());

    apply(&store, StoreAction::SeedStarted);
    assert_eq!(effects.calls(), vec!["seed:1"]);

    apply(&store, StoreAction::SeedSucceeded {
        generation: 99,
        resources: vec![snapshot(light_json(
            "light-1", "device-1", "Desk", true, 42.5,
        ))],
    });
    apply(&store, StoreAction::ListenerConnected);
    apply(&store, StoreAction::LiveFetchFailed {
        key: resource_key("light", "light-1"),
        error: HueError::timeout("timeout"),
    });
    apply(&store, StoreAction::ResourcesStored {
        replace: false,
        snapshots: Vec::new(),
    });
    assert_eq!(effects.calls(), vec!["seed:1"]);

    apply(&store, StoreAction::LiveFetchStarted {
        key: resource_key("light", "light-1"),
    });
    assert_eq!(effects.calls(), vec!["seed:1", "fetch:light/light-1"]);
}

#[test]
fn dispatch_runs_seed_effect_after_commit_and_allows_reentrant_dispatch() {
    let effects = Arc::new(SeedingEffects {
        observed: Mutex::new(Vec::new()),
        snapshot: snapshot(light_json("light-1", "device-1", "Desk", true, 42.5)),
    });
    let store = Store::with_effects(effects.clone());

    apply(&store, StoreAction::SeedStarted);

    assert_eq!(
        effects.observed.lock().expect("observed lock").as_slice(),
        &[(1, 1, SeedStatus::Loading)]
    );
    let state = store.state();
    assert_eq!(state.seed_status(), &SeedStatus::Ready);
    assert_eq!(state.seed_generation(), 1);
    assert!(state.light(&resource_id("light-1")).is_ok());
}

#[test]
fn dispatch_runs_fetch_effect_after_commit_and_accepts_result_dispatch() {
    let key = resource_key("light", "light-2");
    let effects = Arc::new(FetchingEffects {
        key: key.clone(),
        snapshot: snapshot(light_json("light-2", "device-1", "Lamp", true, 55.0)),
        observed_loading: AtomicBool::new(false),
    });
    let store = Store::with_effects(effects.clone());

    apply(&store, StoreAction::LiveFetchStarted { key: key.clone() });

    assert!(effects.observed_loading.load(Ordering::SeqCst));
    let state = store.state();
    assert_eq!(state.fetch_status(&key), None);
    let light = state.light(&resource_id("light-2")).expect("fetched light");
    assert_eq!(light.metadata().name(), "Lamp");
}

fn replay_state(records: &[Value]) -> Value {
    let mut state = serde_json::to_value(StoreState::default()).expect("default state json");
    for record in records {
        if record["action"] == json!("session_started") {
            state = serde_json::to_value(StoreState::default()).expect("default state json");
            continue;
        }
        let delta = record["delta"].as_object().expect("delta object");
        for (key, change) in delta["resources"].as_object().expect("resources map") {
            apply_delta_change(
                state["resources"]
                    .as_object_mut()
                    .expect("replayed resources map"),
                key,
                change,
            );
        }
        for (field, change) in delta["state"].as_object().expect("state map") {
            replay_state_change(&mut state, field, change);
        }
        for (key, change) in delta["fetches"].as_object().expect("fetches map") {
            apply_delta_change(
                state["fetches"]
                    .as_object_mut()
                    .expect("replayed fetches map"),
                key,
                change,
            );
        }
    }
    state
}

fn apply_delta_change(
    section: &mut serde_json::Map<String, Value>,
    key: &str,
    change: &Value,
) {
    let before = change.get("before");
    let after = change.get("after");
    match (before, after) {
        (None, Some(after)) => {
            assert!(
                section.insert(key.to_owned(), after.clone()).is_none(),
                "added entry already existed"
            );
        }
        (Some(before), None) => {
            let removed = section.remove(key).expect("removed entry existed");
            assert_eq!(&removed, before, "removed entry matches before");
        }
        (Some(before), Some(after)) => {
            let current = section.get_mut(key).expect("updated entry existed");
            assert_eq!(current, before, "updated entry matches before");
            *current = after.clone();
        }
        (None, None) => panic!("delta entry has neither before nor after"),
    }
}

fn replay_state_change(state: &mut Value, field: &str, change: &Value) {
    let before = change.get("before").expect("state change before");
    let after = change.get("after").expect("state change after");
    assert_eq!(state.get(field), Some(before), "state field matches before");
    state[field] = after.clone();
}

struct FailingLogger {
    seen: Mutex<Vec<(u64, String)>>,
}

impl StateUpdateLogger for FailingLogger {
    fn log(&self, record: &StateUpdateRecord) -> Result<(), StateLogError> {
        self.seen
            .lock()
            .expect("seen lock")
            .push((record.sequence(), record.action().to_owned()));
        Err(StateLogError::Write {
            path: "test-sink".to_owned(),
            message: "disk full".to_owned(),
        })
    }
}

#[test]
fn state_log_records_session_envelope_and_skip_no_op_dispatches() {
    let logger = Arc::new(MemoryStateLogger::new());
    let store = Store::with_logger_and_clock(logger.clone(), fixed_clock(1_577_882_096_789));
    let key = resource_key("light", "light-2");

    store.start_session().expect("start session");
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedSucceeded {
        generation: 1,
        resources: vec![snapshot(light_json(
            "light-1", "device-1", "Desk", true, 42.5,
        ))],
    });
    apply(&store, StoreAction::SeedSucceeded {
        generation: 99,
        resources: vec![snapshot(light_json(
            "light-2", "device-1", "Lamp", false, 10.0,
        ))],
    });
    apply(&store, StoreAction::ListenerConnected);
    apply(&store, StoreAction::ListenerConnected);
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("live timeout"),
    });
    apply(&store, StoreAction::ResourcesStored {
        replace: false,
        snapshots: Vec::new(),
    });
    apply(&store, StoreAction::LiveFetchStarted { key: key.clone() });
    apply(&store, StoreAction::LiveFetchFailed {
        key: key.clone(),
        error: HueError::timeout("live timeout"),
    });
    apply(&store, StoreAction::LiveFetchStarted { key: key.clone() });
    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-2", "device-1", "Lamp", false, 10.0)),
    });

    let mid_count = logger.lines().len();
    let mid_state = serde_json::to_value(store.state()).expect("mid state json");

    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": false},
                "dimming": {"brightness": 80.0}
            })],
        )],
    });
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "delete",
            vec![json!({"id": "light-2", "type": "light"})],
        )],
    });
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({"id": "light-404", "type": "light", "on": {"on": true}})],
        )],
    });
    apply(&store, StoreAction::LiveFetchSucceeded {
        snapshot: snapshot(light_json("light-3", "device-1", "Third", true, 25.0)),
    });

    let lines = logger.lines();
    assert_eq!(lines.len(), 10);
    let records = log_values(&logger);
    let actions: Vec<&str> = records
        .iter()
        .map(|record| record["action"].as_str().expect("action name"))
        .collect();
    assert_eq!(
        actions,
        vec![
            "session_started",
            "seed_started",
            "seed_succeeded",
            "listener_connected",
            "live_fetch_started",
            "live_fetch_failed",
            "live_fetch_started",
            "live_fetch_succeeded",
            "event_received",
            "event_received",
        ]
    );
    for (index, (line, record)) in lines.iter().zip(records.iter()).enumerate() {
        assert!(!line.contains('\n'));
        let object = record.as_object().expect("record object");
        assert_eq!(object.len(), 4);
        for obsolete in ["before", "after", "effects", "changed"] {
            assert!(object.get(obsolete).is_none(), "obsolete field {obsolete}");
        }
        assert_eq!(record["sequence"], json!(index as u64 + 1));
        assert_eq!(record["timestamp"], json!(FIXED_TIMESTAMP));
        assert!(record["action"].is_string());
        let delta = record["delta"].as_object().expect("delta object");
        assert_eq!(delta.len(), 3);
        assert!(delta["resources"].is_object());
        assert!(delta["state"].is_object());
        assert!(delta["fetches"].is_object());
    }

    assert_eq!(
        records[0]["delta"],
        json!({"resources": {}, "state": {}, "fetches": {}})
    );
    assert_eq!(
        records[1]["delta"],
        json!({
            "resources": {},
            "state": {
                "seed_generation": {"before": 0, "after": 1},
                "seed_status": {
                    "before": {"state": "idle"},
                    "after": {"state": "loading"}
                }
            },
            "fetches": {}
        })
    );
    assert_eq!(
        records[2]["delta"]["resources"],
        json!({
            "light/light-1": {
                "after": with_updated_at(
                    light_json("light-1", "device-1", "Desk", true, 42.5),
                    FIXED_TIMESTAMP
                )
            }
        })
    );
    assert!(
        records[2]["delta"]["resources"]["light/light-1"]
            .get("before")
            .is_none()
    );
    assert_eq!(
        records[2]["delta"]["state"],
        json!({
            "seed_status": {
                "before": {"state": "loading"},
                "after": {"state": "ready"}
            }
        })
    );
    assert_eq!(records[2]["delta"]["fetches"], json!({}));
    assert_eq!(
        records[3]["delta"],
        json!({
            "resources": {},
            "state": {
                "listener_status": {
                    "before": "disconnected",
                    "after": "connected"
                }
            },
            "fetches": {}
        })
    );
    assert_eq!(
        records[4]["delta"],
        json!({
            "resources": {},
            "state": {},
            "fetches": {
                "light/light-2": {
                    "after": {"state": "loading"}
                }
            }
        })
    );
    let timeout_error = json!({
        "category": "timeout",
        "context": "live timeout",
        "status_code": null
    });
    assert_eq!(
        records[5]["delta"]["fetches"]["light/light-2"],
        json!({
            "before": {"state": "loading"},
            "after": {"state": "failed", "error": timeout_error}
        })
    );
    assert_eq!(
        records[6]["delta"]["fetches"]["light/light-2"],
        json!({
            "before": {"state": "failed", "error": timeout_error},
            "after": {"state": "loading"}
        })
    );
    assert_eq!(
        records[7]["delta"]["fetches"]["light/light-2"],
        json!({"before": {"state": "loading"}})
    );
    assert!(
        records[7]["delta"]["fetches"]["light/light-2"]
            .get("after")
            .is_none()
    );
    assert_eq!(
        records[7]["delta"]["resources"]["light/light-2"]["after"],
        with_updated_at(
            light_json("light-2", "device-1", "Lamp", false, 10.0),
            FIXED_TIMESTAMP
        )
    );
    assert!(
        records[7]["delta"]["resources"]["light/light-2"]
            .get("before")
            .is_none()
    );
    assert_eq!(
        records[8]["delta"]["resources"]["light/light-1"],
        json!({
            "before": with_updated_at(
                light_json("light-1", "device-1", "Desk", true, 42.5),
                FIXED_TIMESTAMP
            ),
            "after": with_updated_at(
                light_json("light-1", "device-1", "Desk", false, 80.0),
                FIXED_TIMESTAMP
            )
        })
    );
    assert_eq!(records[8]["delta"]["state"], json!({}));
    assert_eq!(records[8]["delta"]["fetches"], json!({}));
    assert_eq!(
        records[9]["delta"]["resources"]["light/light-2"],
        json!({
            "before": with_updated_at(
                light_json("light-2", "device-1", "Lamp", false, 10.0),
                FIXED_TIMESTAMP
            )
        })
    );
    assert!(
        records[9]["delta"]["resources"]["light/light-2"]
            .get("after")
            .is_none()
    );
    assert_eq!(mid_count, 8);
    assert_eq!(replay_state(&records[..mid_count]), mid_state);
    assert_eq!(
        replay_state(&records),
        serde_json::to_value(store.state()).expect("final state json")
    );
}

#[test]
fn state_log_records_capture_seed_failure_state_changes() {
    let logger = Arc::new(MemoryStateLogger::new());
    let store = Store::with_logger_and_clock(logger.clone(), fixed_clock(0));
    store.start_session().expect("start session");
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedFailed {
        generation: 1,
        error: HueError::http_status(503, "bridge unavailable"),
    });
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedSucceeded {
        generation: 2,
        resources: vec![snapshot(bridge_json())],
    });
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({
                "id": "bridge-1",
                "type": "bridge",
                "metadata": {"name": "Renamed", "archetype": "bridge"}
            })],
        )],
    });

    let records = log_values(&logger);
    assert_eq!(records.len(), 6);
    let expected_error = json!({
        "category": "http",
        "context": "bridge unavailable",
        "status_code": 503,
    });
    for record in &records {
        assert_eq!(record["timestamp"], json!(EPOCH_TIMESTAMP));
        assert!(record["action"].is_string());
    }
    assert_eq!(
        records[2]["delta"]["state"],
        json!({
            "seed_status": {
                "before": {"state": "loading"},
                "after": {"state": "failed", "error": expected_error}
            }
        })
    );
    assert_eq!(
        records[3]["delta"]["state"],
        json!({
            "seed_generation": {"before": 1, "after": 2},
            "seed_status": {
                "before": {"state": "failed", "error": expected_error},
                "after": {"state": "loading"}
            }
        })
    );
    assert_eq!(
        records[4]["delta"]["resources"]["bridge/bridge-1"]["after"],
        with_updated_at(bridge_json(), EPOCH_TIMESTAMP)
    );
    assert_eq!(
        records[4]["delta"]["state"],
        json!({
            "seed_status": {
                "before": {"state": "loading"},
                "after": {"state": "ready"}
            }
        })
    );
    assert_eq!(
        records[5]["delta"]["resources"]["bridge/bridge-1"]["after"]["metadata"],
        json!({"name": "Renamed", "archetype": "bridge"})
    );
    assert_eq!(
        records[5]["delta"]["resources"]["bridge/bridge-1"]["before"]["metadata"],
        Value::Null
    );
    assert_eq!(
        replay_state(&records),
        serde_json::to_value(store.state()).expect("final state json")
    );
}

#[test]
fn state_log_records_contain_no_secrets() {
    let path = temp_log_path("redaction");
    let secret = "secret-app-key-0123456789";
    let logger = FileStateLogger::open_with_redaction(
        &path,
        &[secret, "bridge-certificate-fingerprint"],
    )
    .expect("open file state log");
    let store = Store::with_logger_and_clock(
        Arc::new(logger),
        fixed_clock(1_577_882_096_789),
    );

    store.start_session().expect("start session");
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedSucceeded {
        generation: 1,
        resources: vec![
            snapshot(bridge_json()),
            snapshot(light_json("light-1", "device-1", secret, true, 42.5)),
        ],
    });
    apply(&store, StoreAction::LiveFetchStarted {
        key: resource_key("light", "light-1"),
    });
    apply(&store, StoreAction::LiveFetchFailed {
        key: resource_key("light", "light-1"),
        error: HueError::http_status(401, format!("bridge rejected {secret}")),
    });
    apply(&store, StoreAction::EventReceived {
        messages: vec![event_message(
            "update",
            vec![json!({"id": "light-1", "type": "light", "on": {"on": false}})],
        )],
    });

    let contents = fs::read_to_string(&path).expect("read state log");
    assert_eq!(contents.lines().count(), 6);
    assert!(!contents.contains(secret));
    assert!(!contents.contains("bridge-certificate-fingerprint"));
    assert!(contents.contains("[REDACTED]"));
    for forbidden in [
        "apiToken",
        "api_token",
        "application_key",
        "applicationKey",
        "HUE_APPLICATION_KEY",
        "HUE_BRIDGE_CERT_SHA256",
    ] {
        assert!(
            !contents.contains(forbidden),
            "secret-like value in state log: {forbidden}"
        );
    }
    fs::remove_dir_all(path.parent().expect("log parent")).expect("cleanup redaction log");
}

#[test]
fn state_log_records_replay_resets_on_session_started() {
    let logger = Arc::new(MemoryStateLogger::new());
    let first = Store::with_logger_and_clock(logger.clone(), fixed_clock(0));
    first.start_session().expect("start first session");
    apply(&first, StoreAction::SeedStarted);
    apply(&first, StoreAction::SeedSucceeded {
        generation: 1,
        resources: vec![snapshot(light_json(
            "light-1", "device-1", "Desk", true, 42.5,
        ))],
    });
    let second = Store::with_logger_and_clock(logger.clone(), fixed_clock(0));
    second.start_session().expect("start second session");
    apply(&second, StoreAction::ListenerConnected);

    let records = log_values(&logger);
    let actions: Vec<&str> = records
        .iter()
        .map(|record| record["action"].as_str().expect("action name"))
        .collect();
    assert_eq!(
        actions,
        vec![
            "session_started",
            "seed_started",
            "seed_succeeded",
            "session_started",
            "listener_connected",
        ]
    );
    let sequences: Vec<u64> = records
        .iter()
        .map(|record| record["sequence"].as_u64().expect("sequence"))
        .collect();
    assert_eq!(sequences, vec![1, 2, 3, 1, 2]);
    assert_eq!(
        replay_state(&records[..3]),
        serde_json::to_value(first.state()).expect("first state json")
    );
    assert_eq!(
        replay_state(&records[..4]),
        serde_json::to_value(StoreState::default()).expect("default state json")
    );
    assert_eq!(
        replay_state(&records),
        serde_json::to_value(second.state()).expect("second state json")
    );
}

#[test]
fn file_state_logger_appends_flushed_jsonl_records() {
    let path = temp_log_path("file_logger");
    fs::create_dir_all(path.parent().expect("log parent")).expect("create root");
    fs::write(&path, "{\"existing\":true}\n").expect("existing log line");
    let logger = FileStateLogger::open(&path).expect("open file state log");
    assert_eq!(logger.path(), path.as_path());
    let store = Store::with_logger_and_clock(Arc::new(logger), fixed_clock(1_577_882_096_789));

    store.start_session().expect("start session");
    apply(&store, StoreAction::SeedStarted);
    apply(&store, StoreAction::SeedSucceeded {
        generation: 1,
        resources: vec![snapshot(light_json(
            "light-1", "device-1", "Desk", true, 42.5,
        ))],
    });

    let first = fs::read_to_string(&path).expect("first read");
    assert!(first.starts_with("{\"existing\":true}\n"));
    assert!(first.ends_with('\n'));
    assert_eq!(first.lines().count(), 4);
    let session_line: Value = serde_json::from_str(first.lines().nth(1).expect("session line"))
        .expect("session json line");
    let seed_line: Value = serde_json::from_str(first.lines().nth(2).expect("seed line"))
        .expect("seed json line");
    let seed_success_line: Value =
        serde_json::from_str(first.lines().nth(3).expect("seed success line"))
            .expect("seed success json line");
    assert_eq!(session_line["sequence"], json!(1));
    assert_eq!(session_line["action"], json!("session_started"));
    assert_eq!(
        session_line["delta"],
        json!({"resources": {}, "state": {}, "fetches": {}})
    );
    assert_eq!(seed_line["sequence"], json!(2));
    assert_eq!(seed_line["action"], json!("seed_started"));
    assert_eq!(seed_success_line["sequence"], json!(3));
    assert_eq!(seed_success_line["action"], json!("seed_succeeded"));
    assert_eq!(seed_success_line["timestamp"], json!(FIXED_TIMESTAMP));
    assert_eq!(
        seed_success_line["delta"]["resources"]["light/light-1"]["after"],
        with_updated_at(
            light_json("light-1", "device-1", "Desk", true, 42.5),
            FIXED_TIMESTAMP
        )
    );

    apply(&store, StoreAction::ListenerConnected);
    let second = fs::read_to_string(&path).expect("second read");
    assert!(second.starts_with(&first));
    assert_eq!(second.lines().count(), 5);
    let listener_line: Value =
        serde_json::from_str(second.lines().nth(4).expect("listener line"))
            .expect("listener json line");
    assert_eq!(listener_line["sequence"], json!(4));
    assert_eq!(listener_line["action"], json!("listener_connected"));
    assert_eq!(
        listener_line["delta"]["state"]["listener_status"],
        json!({"before": "disconnected", "after": "connected"})
    );

    fs::remove_dir_all(path.parent().expect("log parent")).expect("cleanup file log");
}

#[test]
fn file_state_logger_open_failure_is_a_clear_error() {
    let path = temp_log_path("open_failure");
    let root = path.parent().expect("log parent").to_path_buf();
    fs::create_dir_all(&root).expect("create root");
    let blocker = root.join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker");
    let blocked = blocker.join("state-updates.jsonl");

    let error = match FileStateLogger::open(&blocked) {
        Ok(_) => panic!("expected open failure"),
        Err(error) => error,
    };
    match &error {
        StateLogError::Open { path, message } => {
            assert_eq!(path, &blocked.display().to_string());
            assert!(!message.is_empty());
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
    let rendered = error.to_string();
    assert!(rendered.contains("failed to open state update log"));
    assert!(rendered.contains(&blocked.display().to_string()));

    fs::remove_dir_all(&root).expect("cleanup open failure");
}

#[test]
fn state_log_records_reentrant_effect_dispatches_in_order() {
    let logger = Arc::new(MemoryStateLogger::new());
    let effects = Arc::new(SeedingEffects {
        observed: Mutex::new(Vec::new()),
        snapshot: snapshot(light_json("light-1", "device-1", "Desk", true, 42.5)),
    });
    let store = Store::with_effects_and_logger(effects.clone(), logger.clone());

    store.start_session().expect("start session");
    apply(&store, StoreAction::SeedStarted);

    let records = log_values(&logger);
    assert_eq!(records.len(), 3);
    assert_eq!(
        records
            .iter()
            .map(|record| record["action"].as_str().expect("action name"))
            .collect::<Vec<_>>(),
        vec!["session_started", "seed_started", "seed_succeeded"]
    );
    let sequences: Vec<u64> = records
        .iter()
        .map(|record| record["sequence"].as_u64().expect("sequence"))
        .collect();
    assert_eq!(sequences, vec![1, 2, 3]);
    assert_eq!(
        records[1]["delta"]["state"]["seed_status"],
        json!({
            "before": {"state": "idle"},
            "after": {"state": "loading"}
        })
    );
    assert_eq!(
        records[2]["delta"]["state"]["seed_status"],
        json!({
            "before": {"state": "loading"},
            "after": {"state": "ready"}
        })
    );
    assert!(
        records[2]["delta"]["resources"]["light/light-1"]
            .get("before")
            .is_none()
    );
    assert_eq!(
        replay_state(&records),
        serde_json::to_value(store.state()).expect("final state json")
    );
}

#[test]
fn dispatch_surfaces_logger_write_failures_without_swallowing_them() {
    let logger = Arc::new(FailingLogger {
        seen: Mutex::new(Vec::new()),
    });
    let effects = Arc::new(RecordingEffects::new());
    let store = Store::with_effects_and_logger(effects.clone(), logger.clone());

    let error = store
        .dispatch(StoreAction::SeedStarted)
        .expect_err("write failure surfaced");
    match &error {
        StateLogError::Write { path, message } => {
            assert_eq!(path, "test-sink");
            assert_eq!(message, "disk full");
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
    assert!(error.to_string().contains(
        "failed to write state update log test-sink: disk full"
    ));
    let state = store.state();
    assert_eq!(state.seed_generation(), 1);
    assert_eq!(state.seed_status(), &SeedStatus::Loading);
    assert_eq!(effects.calls(), vec!["seed:1"]);
    assert_eq!(
        *logger.seen.lock().expect("seen lock"),
        vec![(1, "seed_started".to_owned())]
    );

    let second = store
        .dispatch(StoreAction::ListenerConnected)
        .expect_err("second write failure surfaced");
    assert!(matches!(second, StateLogError::Write { .. }));
    assert_eq!(store.state().listener_status(), ListenerStatus::Connected);
    assert_eq!(
        *logger.seen.lock().expect("seen lock"),
        vec![
            (1, "seed_started".to_owned()),
            (2, "listener_connected".to_owned()),
        ]
    );
}

#[test]
fn store_start_session_surfaces_logger_write_failures() {
    let logger = Arc::new(FailingLogger {
        seen: Mutex::new(Vec::new()),
    });
    let store = Store::with_logger(logger.clone());

    let error = store
        .start_session()
        .expect_err("session start write failure surfaced");
    assert!(matches!(error, StateLogError::Write { .. }));
    assert_eq!(store.state(), StoreState::default());
    assert_eq!(
        *logger.seen.lock().expect("seen lock"),
        vec![(1, "session_started".to_owned())]
    );
}

#[test]
fn file_tool_metrics_logger_open_failure_is_a_clear_error() {
    let path = temp_log_path("metrics_open_failure");
    let root = path.parent().expect("log parent").to_path_buf();
    fs::create_dir_all(&root).expect("create root");
    let blocker = root.join("blocker");
    fs::write(&blocker, b"not a directory").expect("write blocker");
    let blocked = blocker.join("tool-metrics.jsonl");

    let error = match FileToolMetricsLogger::open(&blocked) {
        Ok(_) => panic!("expected open failure"),
        Err(error) => error,
    };
    match &error {
        ToolMetricsError::Open { path, message } => {
            assert_eq!(path, &blocked.display().to_string());
            assert!(!message.is_empty());
        }
        other => panic!("unexpected error variant: {other:?}"),
    }
    let rendered = error.to_string();
    assert!(rendered.contains("failed to open tool metrics log"));
    assert!(rendered.contains(&blocked.display().to_string()));

    fs::remove_dir_all(&root).expect("cleanup open failure");
}
