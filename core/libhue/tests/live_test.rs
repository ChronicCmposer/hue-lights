use std::time::Duration;

use libhue::state::DimmingState;
use libhue::{
    BridgeTrustConfig, ErrorCategory, GroupCreate, GroupMetadataInput, GroupUpdate,
    GroupedLightState, HueClient, LightState, ResourceIdentifier, ResourceType, RoomArchetype,
    discover_bridge, resolve_bridge_override,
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

fn child_keys(children: &[ResourceIdentifier]) -> Vec<(String, String)> {
    let mut keys: Vec<(String, String)> = children
        .iter()
        .map(|child| (child.rid().as_str().to_owned(), child.rtype().to_owned()))
        .collect();
    keys.sort();
    keys
}

#[test]
#[ignore]
fn live_room_zone_lifecycle_roundtrip_restores_original() {
    runtime().block_on(async {
        if !mutation_enabled(&|name| std::env::var(name).ok()) {
            return;
        }
        let Some(client) = live_client().await else {
            return;
        };
        let rooms = client.list_rooms().await.expect("live list rooms");
        if let Some(room) = rooms.first() {
            let id = room.id().clone();
            let original_name = room.metadata().name().to_owned();
            let original_archetype_text = room.metadata().archetype().map(str::to_owned);
            let original_archetype = original_archetype_text
                .as_deref()
                .and_then(|value| RoomArchetype::parse(value).ok());
            let original_children = room.children().to_vec();
            let temporary_name: String = {
                let mut value: String = original_name.chars().take(24).collect();
                value.push_str(" libhue-tmp");
                value.chars().take(32).collect()
            };
            let update_name = GroupUpdate::new()
                .with_metadata(GroupMetadataInput::new(temporary_name.clone()));
            let applied = client.update_room(&id, &update_name).await;
            let readback = client.get_room(&id).await;
            let mut restore_metadata = GroupMetadataInput::new(original_name.clone());
            if let Some(archetype) = original_archetype {
                restore_metadata = restore_metadata.with_archetype(archetype);
            }
            let restore_name = GroupUpdate::new().with_metadata(restore_metadata);
            let restored = client.update_room(&id, &restore_name).await;
            let restore_children = GroupUpdate::new().with_children(original_children.clone());
            let children_restored = client.update_room(&id, &restore_children).await;
            let final_room = client.get_room(&id).await;

            applied.expect("live room metadata update");
            let readback = readback.expect("live room readback");
            assert_eq!(readback.metadata().name(), temporary_name);
            restored.expect("live room metadata restore");
            children_restored.expect("live room children restore");
            let final_room = final_room.expect("live final room");
            assert_eq!(final_room.metadata().name(), original_name);
            assert_eq!(
                final_room.metadata().archetype(),
                original_archetype_text.as_deref()
            );
            assert_eq!(
                child_keys(final_room.children()),
                child_keys(&original_children)
            );
        }

        let pid = std::process::id();
        let room_name = format!("libhue-tmp-{pid}-r");
        let room_create = GroupCreate::new(
            GroupMetadataInput::new(room_name.clone()).with_archetype(RoomArchetype::Other),
            Vec::new(),
        );
        let room_id = client
            .create_room(&room_create)
            .await
            .expect("live temp room create");
        let fetched_room = client.get_room(&room_id).await;
        let room_renamed = format!("libhue-tmp-{pid}-u");
        let room_update = GroupUpdate::new().with_metadata(
            GroupMetadataInput::new(room_renamed.clone()).with_archetype(RoomArchetype::Hallway),
        );
        let updated_room = client.update_room(&room_id, &room_update).await;
        let updated_fetched = client.get_room(&room_id).await;
        let deleted_room = client.delete_room(&room_id).await;
        let deleted_room_lookup = client.get_room(&room_id).await;

        let fetched_room = fetched_room.expect("live temp room fetch");
        assert_eq!(fetched_room.metadata().name(), room_name);
        assert_eq!(fetched_room.metadata().archetype(), Some("other"));
        assert!(fetched_room.children().is_empty());
        updated_room.expect("live temp room update");
        let updated_fetched = updated_fetched.expect("live temp room updated fetch");
        assert_eq!(updated_fetched.metadata().name(), room_renamed);
        assert_eq!(updated_fetched.metadata().archetype(), Some("hallway"));
        deleted_room.expect("live temp room delete");
        let error = deleted_room_lookup.expect_err("live temp room deleted");
        assert_eq!(error.category(), ErrorCategory::NotFound);

        let zone_name = format!("libhue-tmp-{pid}-z");
        let zone_create = GroupCreate::new(
            GroupMetadataInput::new(zone_name.clone()).with_archetype(RoomArchetype::Other),
            Vec::new(),
        );
        let zone_id = client
            .create_zone(&zone_create)
            .await
            .expect("live temp zone create");
        let fetched_zone = client.get_zone(&zone_id).await;
        let zone_renamed = format!("libhue-tmp-{pid}-v");
        let zone_update = GroupUpdate::new().with_metadata(
            GroupMetadataInput::new(zone_renamed.clone()).with_archetype(RoomArchetype::Garden),
        );
        let updated_zone = client.update_zone(&zone_id, &zone_update).await;
        let updated_zone_fetched = client.get_zone(&zone_id).await;
        let deleted_zone = client.delete_zone(&zone_id).await;
        let deleted_zone_lookup = client.get_zone(&zone_id).await;

        let fetched_zone = fetched_zone.expect("live temp zone fetch");
        assert_eq!(fetched_zone.metadata().name(), zone_name);
        assert_eq!(fetched_zone.metadata().archetype(), Some("other"));
        assert!(fetched_zone.children().is_empty());
        updated_zone.expect("live temp zone update");
        let updated_zone_fetched = updated_zone_fetched.expect("live temp zone updated fetch");
        assert_eq!(updated_zone_fetched.metadata().name(), zone_renamed);
        assert_eq!(updated_zone_fetched.metadata().archetype(), Some("garden"));
        deleted_zone.expect("live temp zone delete");
        let error = deleted_zone_lookup.expect_err("live temp zone deleted");
        assert_eq!(error.category(), ErrorCategory::NotFound);
    });
}
