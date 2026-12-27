use std::time::{Duration, Instant};

use hue_harness::{Harness, HarnessOptions, ListenerStatus, SeedStatus, resolve_startup};

const LIVE_ENV: &str = "HUE_LIVE_BRIDGE";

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

#[test]
#[ignore]
fn live_bridge_seed_listener_and_reads_work() {
    if std::env::var(LIVE_ENV).ok().as_deref() != Some("1") {
        return;
    }
    let resolved = runtime().block_on(async {
        resolve_startup(None, |name| std::env::var(name).ok())
            .await
            .expect("live startup resolution")
    });
    let (endpoint, trust) = resolved.into_parts();
    let harness = Harness::start(HarnessOptions::new(endpoint, trust)).expect("live harness start");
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
    assert!(!bridge.bridge_id().is_empty());
    let lights = backend.list_lights().expect("live list lights");
    if let Some(first) = lights.first() {
        let fetched = backend.get_light(first.id()).expect("live get light");
        assert_eq!(fetched.id(), first.id());
    }
    let _groups = backend.list_groups().expect("live list groups");
    let _scenes = backend.list_scenes().expect("live list scenes");
    harness.shutdown().expect("live harness shutdown");
}
