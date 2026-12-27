use std::time::Duration;

use libhue::state::DimmingState;
use libhue::{
    BridgeTrustConfig, GroupedLightState, HueClient, LightState, ResourceType, discover_bridge,
    resolve_bridge_override,
};

const LIVE_ENV: &str = "HUE_LIVE_BRIDGE";
const MUTATE_ENV: &str = "HUE_LIVE_MUTATE";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn live_enabled(lookup: &impl Fn(&str) -> Option<String>) -> bool {
    lookup(LIVE_ENV).as_deref() == Some("1")
}

fn mutation_enabled(lookup: &impl Fn(&str) -> Option<String>) -> bool {
    live_enabled(lookup) && lookup(MUTATE_ENV).as_deref() == Some("1")
}

async fn live_client() -> Option<HueClient> {
    if !live_enabled(&|name| std::env::var(name).ok()) {
        return None;
    }
    let trust = BridgeTrustConfig::from_env().expect("live bridge trust environment");
    let endpoint = match resolve_bridge_override(None, |name| std::env::var(name).ok())
        .expect("bridge override")
    {
        Some(endpoint) => endpoint,
        None => discover_bridge().await.expect("SSDP bridge discovery"),
    };
    Some(HueClient::new(endpoint, trust).expect("live client"))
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
fn live_bridge_info_and_lights_are_readable() {
    runtime().block_on(async {
        let Some(client) = live_client().await else {
            return;
        };
        let bridge = client.bridge_info().await.expect("live bridge info");
        assert!(!bridge.bridge_id().is_empty());
        assert_eq!(bridge.resource_type(), ResourceType::Bridge);
        let lights = client.list_lights().await.expect("live list lights");
        for light in &lights {
            assert_eq!(light.resource_type(), ResourceType::Light);
        }
        if let Some(first) = lights.first() {
            let fetched = client
                .get_light(first.id())
                .await
                .expect("live get light");
            assert_eq!(fetched.id(), first.id());
        }
    });
}

#[test]
#[ignore]
fn live_groups_and_scenes_are_readable() {
    runtime().block_on(async {
        let Some(client) = live_client().await else {
            return;
        };
        let groups = client.list_groups().await.expect("live list groups");
        if let Some(first) = groups.first() {
            let fetched = client
                .get_group(first.id())
                .await
                .expect("live get group");
            assert_eq!(fetched.id(), first.id());
        }
        let scenes = client.list_scenes().await.expect("live list scenes");
        for scene in &scenes {
            assert_eq!(scene.resource_type(), ResourceType::Scene);
        }
    });
}

#[test]
#[ignore]
fn live_event_stream_connects_and_decodes() {
    runtime().block_on(async {
        let Some(client) = live_client().await else {
            return;
        };
        let mut stream = client.event_stream().await.expect("live event stream");
        match tokio::time::timeout(Duration::from_secs(5), stream.next_batch()).await {
            Ok(Ok(Some(batch))) => {
                for message in batch.messages() {
                    assert!(!message.id().is_empty());
                    assert!(!message.creationtime().is_empty());
                    for resource in message.resources() {
                        assert!(!resource.resource_type().is_empty());
                    }
                }
            }
            Ok(Ok(None)) => {}
            Ok(Err(error)) => panic!("live SSE stream failed: {error}"),
            Err(_) => {}
        }
    });
}

#[test]
#[ignore]
fn live_light_state_roundtrip_restores_original() {
    runtime().block_on(async {
        if !mutation_enabled(&|name| std::env::var(name).ok()) {
            return;
        }
        let Some(client) = live_client().await else {
            return;
        };
        let lights = client.list_lights().await.expect("live list lights");
        let Some(light) = lights.first() else {
            return;
        };
        let original_on = light.on().on();
        let original_dimming = light.dimming().map(|dimming| dimming.brightness());
        let target = match original_dimming {
            Some(brightness) => {
                let candidate = if (brightness - 45.0).abs() < 5.0 {
                    30.0
                } else {
                    45.0
                };
                LightState::new()
                    .with_on(original_on)
                    .with_dimming(DimmingState::new(candidate).expect("dimming"))
            }
            None => LightState::new().with_on(!original_on),
        };
        let restore = match original_dimming {
            Some(brightness) => LightState::new()
                .with_on(original_on)
                .with_dimming(DimmingState::new(brightness).expect("dimming")),
            None => LightState::new().with_on(original_on),
        };
        let applied = client.set_light(light.id(), &target).await;
        let readback = client.get_light(light.id()).await;
        let restored = client.set_light(light.id(), &restore).await;
        let final_light = client.get_light(light.id()).await;
        applied.expect("live set light");
        readback.expect("live readback light");
        restored.expect("live restore light");
        let final_light = final_light.expect("live final light");
        assert_eq!(final_light.on().on(), original_on);
        if let Some(brightness) = original_dimming {
            let final_brightness = final_light
                .dimming()
                .expect("restored dimming")
                .brightness();
            assert!((final_brightness - brightness).abs() < 0.01);
        }
    });
}

#[test]
#[ignore]
fn live_grouped_light_state_roundtrip_restores_original() {
    runtime().block_on(async {
        if !mutation_enabled(&|name| std::env::var(name).ok()) {
            return;
        }
        let Some(client) = live_client().await else {
            return;
        };
        let grouped_lights = client
            .list_grouped_lights()
            .await
            .expect("live list grouped lights");
        let Some(grouped) = grouped_lights.first() else {
            return;
        };
        let id = grouped.id();
        let original_on = grouped.on().on();
        let original_dimming = grouped.dimming().map(|dimming| dimming.brightness());
        let target = match original_dimming {
            Some(brightness) => {
                let candidate = if (brightness - 45.0).abs() < 5.0 {
                    30.0
                } else {
                    45.0
                };
                GroupedLightState::new()
                    .with_on(original_on)
                    .with_dimming(DimmingState::new(candidate).expect("dimming"))
            }
            None => GroupedLightState::new().with_on(!original_on),
        };
        let restore = match original_dimming {
            Some(brightness) => GroupedLightState::new()
                .with_on(original_on)
                .with_dimming(DimmingState::new(brightness).expect("dimming")),
            None => GroupedLightState::new().with_on(original_on),
        };
        let applied = client.set_group(id, &target).await;
        let readback = client.list_grouped_lights().await;
        let restored = client.set_group(id, &restore).await;
        let final_groups = client.list_grouped_lights().await;
        applied.expect("live set group");
        readback.expect("live readback group");
        restored.expect("live restore group");
        let final_groups = final_groups.expect("live final groups");
        let final_grouped = final_groups
            .iter()
            .find(|grouped_light| grouped_light.id() == id)
            .expect("restored grouped light");
        assert_eq!(final_grouped.on().on(), original_on);
        if let Some(brightness) = original_dimming {
            let final_brightness = final_grouped
                .dimming()
                .expect("restored dimming")
                .brightness();
            assert!((final_brightness - brightness).abs() < 0.01);
        }
    });
}
