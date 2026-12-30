use std::time::{Duration, Instant};

use hue_harness_core::{Harness, HarnessOptions, ListenerStatus, SeedStatus, resolve_startup};
use serde_json::{Value, json};

const LIVE_ENV: &str = "HUE_LIVE_BRIDGE";
const MUTATE_ENV: &str = "HUE_LIVE_MUTATE";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn wait_until(label: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for {label}");
}

fn live_enabled(lookup: &impl Fn(&str) -> Option<String>) -> bool {
    lookup(LIVE_ENV).as_deref() == Some("1")
}

fn mutation_enabled(lookup: &impl Fn(&str) -> Option<String>) -> bool {
    live_enabled(lookup) && lookup(MUTATE_ENV).as_deref() == Some("1")
}

async fn live_harness() -> Option<Harness> {
    if !live_enabled(&|name| std::env::var(name).ok()) {
        return None;
    }
    let resolved = resolve_startup(None, |name| std::env::var(name).ok())
        .await
        .expect("live startup resolution");
    let (endpoint, trust) = resolved.into_parts();
    Some(Harness::start(HarnessOptions::new(endpoint, trust)).expect("live harness start"))
}

fn tool_result(harness: &Harness, name: &str, arguments: &Value) -> Value {
    let outcome = hue_tools::execute_tool(harness.backend().as_ref(), name, arguments);
    serde_json::from_str(outcome.content()).expect("tool outcome JSON")
}

#[test]
fn live_tests_require_explicit_environment_opt_in() {
    let none = |_: &str| None;
    let bridge_only = |name: &str| (name == LIVE_ENV).then(|| "1".to_owned());
    let mutation_only = |name: &str| (name == MUTATE_ENV).then(|| "1".to_owned());
    let both = |name: &str| (name == LIVE_ENV || name == MUTATE_ENV).then(|| "1".to_owned());
    assert!(!live_enabled(&none));
    assert!(live_enabled(&bridge_only));
    assert!(!mutation_enabled(&none));
    assert!(!mutation_enabled(&bridge_only));
    assert!(!mutation_enabled(&mutation_only));
    assert!(mutation_enabled(&both));
}

#[test]
#[ignore]
fn live_bridge_seed_listener_and_reads_work() {
    runtime().block_on(async {
        let Some(harness) = live_harness().await else {
            return;
        };
        assert!(matches!(
            harness.store().state().seed_status(),
            SeedStatus::Ready
        ));
        wait_until("live listener connected", Duration::from_secs(10), || {
            harness
                .store()
                .select(|state| state.listener_status() == ListenerStatus::Connected)
        });
        let backend = harness.backend();
        let bridge = backend.bridge_info().expect("live bridge info");
        assert!(!bridge.value().bridge_id().is_empty());
        assert!(bridge.source().as_str() == "cache" || bridge.source().as_str() == "live");
        assert!(!bridge.as_of().is_empty());
        let lights = backend.list_lights().expect("live list lights");
        if let Some(first) = lights.value().first() {
            let fetched = backend
                .get_light(first.id())
                .expect("live get light")
                .into_value();
            assert_eq!(fetched.id(), first.id());
        }
        let _groups = backend.list_groups().expect("live list groups");
        let _scenes = backend.list_scenes().expect("live list scenes");
        harness.shutdown().expect("live harness shutdown");
    });
}

#[test]
#[ignore]
fn live_tools_read_only_queries_work() {
    runtime().block_on(async {
        let Some(harness) = live_harness().await else {
            return;
        };
        wait_until("live listener connected", Duration::from_secs(10), || {
            harness
                .store()
                .select(|state| state.listener_status() == ListenerStatus::Connected)
        });
        for name in [
            "hue_bridge_info",
            "hue_list_lights",
            "hue_list_groups",
            "hue_list_scenes",
        ] {
            let result = tool_result(&harness, name, &json!({}));
            assert_eq!(result["ok"], true, "{name} failed: {result}");
            assert!(result["result"]["source"].is_string(), "{name} source");
            assert!(result["result"]["as_of"].is_string(), "{name} as_of");
        }
        let lights = tool_result(&harness, "hue_list_lights", &json!({}));
        if let Some(first) = lights["result"]["lights"]
            .as_array()
            .and_then(|lights| lights.first())
        {
            let id = first["id"].as_str().expect("light id");
            let result = tool_result(&harness, "hue_get_light", &json!({"id": id}));
            assert_eq!(result["ok"], true, "hue_get_light failed: {result}");
            assert_eq!(result["result"]["light"]["id"], id);
        }
        harness.shutdown().expect("live harness shutdown");
    });
}

#[test]
#[ignore]
fn live_tool_mutation_roundtrip_restores_original_state() {
    runtime().block_on(async {
        if !mutation_enabled(&|name| std::env::var(name).ok()) {
            return;
        }
        let Some(harness) = live_harness().await else {
            return;
        };
        wait_until("live listener connected", Duration::from_secs(10), || {
            harness
                .store()
                .select(|state| state.listener_status() == ListenerStatus::Connected)
        });
        let listed = tool_result(&harness, "hue_list_lights", &json!({}));
        assert_eq!(listed["ok"], true, "hue_list_lights failed: {listed}");
        let Some(light) = listed["result"]["lights"]
            .as_array()
            .and_then(|lights| lights.first())
            .cloned()
        else {
            harness.shutdown().expect("live harness shutdown");
            return;
        };
        let id = light["id"].as_str().expect("light id").to_owned();
        let original_on = light["on"].as_bool().expect("light on");
        let original_brightness = light["brightness"].as_f64();
        let mut original_state = json!({"on": {"on": original_on}});
        let mut target_state = json!({"on": {"on": original_on}});
        match original_brightness {
            Some(brightness) => {
                let target = if (brightness - 45.0).abs() < 5.0 {
                    30.0
                } else {
                    45.0
                };
                original_state["dimming"] = json!({"brightness": brightness});
                target_state["dimming"] = json!({"brightness": target});
            }
            None => {
                target_state["on"] = json!({"on": !original_on});
            }
        }
        let applied = tool_result(
            &harness,
            "hue_set_light",
            &json!({"id": id, "state": target_state}),
        );
        let readback = tool_result(&harness, "hue_get_light", &json!({"id": id}));
        let restored = tool_result(
            &harness,
            "hue_set_light",
            &json!({"id": id, "state": original_state}),
        );
        let final_light = tool_result(&harness, "hue_get_light", &json!({"id": id}));

        assert_eq!(applied["ok"], true, "hue_set_light failed: {applied}");
        assert_eq!(readback["ok"], true, "hue_get_light failed: {readback}");
        assert_eq!(restored["ok"], true, "restore failed: {restored}");
        assert_eq!(final_light["ok"], true, "final read failed: {final_light}");
        assert_eq!(final_light["result"]["light"]["on"]["on"], original_on);
        if let Some(brightness) = original_brightness {
            let restored_brightness = final_light["result"]["light"]["dimming"]["brightness"]
                .as_f64()
                .expect("restored brightness");
            assert!((restored_brightness - brightness).abs() < 0.01);
        }
        harness.shutdown().expect("live harness shutdown");
    });
}

#[test]
#[ignore]
fn live_group_membership_roundtrip_restores_original() {
    runtime().block_on(async {
        if !mutation_enabled(&|name| std::env::var(name).ok()) {
            return;
        }
        let Some(harness) = live_harness().await else {
            return;
        };
        wait_until("live listener connected", Duration::from_secs(10), || {
            harness
                .store()
                .select(|state| state.listener_status() == ListenerStatus::Connected)
        });
        let rooms = harness
            .store()
            .select(|state| state.event_resources("room").unwrap_or_default());
        let candidate = rooms.iter().find_map(|room| {
            let value = room.to_json();
            let id = value.get("id")?.as_str()?.to_owned();
            let children = value.get("children")?.as_array()?;
            if children.len() < 2 {
                return None;
            }
            let last = children.last()?;
            if last.get("rtype")?.as_str()? != "device" {
                return None;
            }
            Some((id, last.get("rid")?.as_str()?.to_owned()))
        });
        let Some((room_id, device_id)) = candidate else {
            harness.shutdown().expect("live harness shutdown");
            return;
        };
        let before = tool_result(&harness, "hue_get_group", &json!({"id": room_id, "fresh": true}));
        assert_eq!(before["ok"], true, "hue_get_group failed: {before}");
        let removed = tool_result(
            &harness,
            "hue_set_group_members",
            &json!({
                "targets": [{
                    "group": {"id": room_id, "kind": "room"},
                    "remove": [{"id": device_id, "kind": "device"}]
                }]
            }),
        );
        let restored = tool_result(
            &harness,
            "hue_set_group_members",
            &json!({
                "targets": [{
                    "group": {"id": room_id, "kind": "room"},
                    "add": [{"id": device_id, "kind": "device"}]
                }]
            }),
        );
        let after = tool_result(&harness, "hue_get_group", &json!({"id": room_id, "fresh": true}));
        assert_eq!(removed["ok"], true, "remove failed: {removed}");
        assert_eq!(restored["ok"], true, "restore failed: {restored}");
        assert_eq!(after["ok"], true, "final read failed: {after}");
        assert_eq!(removed["result"]["results"][0]["state"]["changed"], json!(true));
        assert_eq!(restored["result"]["results"][0]["state"]["changed"], json!(true));
        assert_eq!(
            after["result"]["group"]["child_light_ids"],
            before["result"]["group"]["child_light_ids"]
        );
        harness.shutdown().expect("live harness shutdown");
    });
}
