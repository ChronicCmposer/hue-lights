use std::time::Duration;

use libhue::{
    BridgeTrustConfig, HueClient, ResourceType, discover_bridge, resolve_bridge_override,
};

const LIVE_ENV: &str = "HUE_LIVE_BRIDGE";

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

async fn live_client() -> Option<HueClient> {
    if std::env::var(LIVE_ENV).ok().as_deref() != Some("1") {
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
