use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::time::Duration;

use libhue::{
    BRIDGE_HOST_ENV, BridgeAdvertisement, BridgeEndpoint, ErrorCategory, build_mdns_advertisement,
    discover_bridge_mdns_with_timeout, resolve_bridge_override, select_mdns_bridge,
};

fn endpoint(value: &str) -> BridgeEndpoint {
    BridgeEndpoint::parse(value).expect("endpoint")
}

fn v4(value: &str) -> IpAddr {
    IpAddr::V4(value.parse::<Ipv4Addr>().expect("ipv4"))
}

fn v6() -> IpAddr {
    IpAddr::V6("fd00::2".parse::<Ipv6Addr>().expect("ipv6"))
}

#[test]
fn build_mdns_advertisement_uses_ipv4_and_srv_port() {
    let advertisement = build_mdns_advertisement(
        "Philips-hue-001788fffe123456.local.",
        443,
        &[v4("10.0.0.6")],
        Some("001788FFFE123456"),
    )
    .expect("valid advertisement")
    .expect("advertisement");
    assert_eq!(advertisement.endpoint().authority(), "10.0.0.6:443");
    assert_eq!(advertisement.bridge_id(), Some("001788FFFE123456"));
    let advertisement = build_mdns_advertisement(
        "hue.local.",
        8443,
        &[v4("10.0.0.6")],
        Some("aabbccddeeff0011"),
    )
    .expect("valid port")
    .expect("advertisement");
    assert_eq!(advertisement.endpoint().authority(), "10.0.0.6:8443");
    assert_eq!(advertisement.bridge_id(), Some("aabbccddeeff0011"));
}

#[test]
fn build_mdns_advertisement_prefers_ipv4_and_ignores_ipv6() {
    let advertisement = build_mdns_advertisement(
        "hue.local.",
        443,
        &[v6(), v4("10.0.0.6"), v4("10.0.0.5")],
        Some("001788FFFE123456"),
    )
    .expect("valid advertisement")
    .expect("advertisement");
    assert_eq!(advertisement.endpoint().authority(), "10.0.0.5:443");
    let advertisement = build_mdns_advertisement(
        "hue.local.",
        443,
        &[v4("10.0.0.6"), v6()],
        Some("001788FFFE123456"),
    )
    .expect("valid advertisement")
    .expect("advertisement");
    assert_eq!(advertisement.endpoint().authority(), "10.0.0.6:443");
    let none = build_mdns_advertisement("hue.local.", 443, &[v6()], Some("001788FFFE123456"))
        .expect("ipv6 only is ignored");
    assert_eq!(none, None);
    let none = build_mdns_advertisement("hue.local.", 443, &[], None).expect("no addresses");
    assert_eq!(none, None);
}

#[test]
fn build_mdns_advertisement_rejects_malformed_fields() {
    let cases = [
        ("", 443, vec![v4("10.0.0.6")], Some("001788FFFE123456")),
        (".", 443, vec![v4("10.0.0.6")], Some("001788FFFE123456")),
        ("hue.local.", 0, vec![v4("10.0.0.6")], Some("001788FFFE123456")),
        ("hue.local.", 443, vec![v4("10.0.0.6")], Some("")),
        ("hue.local.", 443, vec![v4("10.0.0.6")], Some("bad id")),
    ];
    for (hostname, port, addresses, bridge_id) in cases {
        let error = build_mdns_advertisement(hostname, port, &addresses, bridge_id)
            .expect_err("malformed advertisement");
        assert_eq!(error.category(), ErrorCategory::Discovery);
    }
}

#[test]
fn select_mdns_bridge_deduplicates_bridge_id_case_insensitively() {
    let upper = BridgeAdvertisement::new(
        endpoint("10.0.0.6:443"),
        Some("AABBCCDDEEFF0011".to_owned()),
    );
    let lower = BridgeAdvertisement::new(
        endpoint("10.0.0.6:443"),
        Some("aabbccddeeff0011".to_owned()),
    );
    let selected = select_mdns_bridge(&[upper.clone(), lower, upper]).expect("deduplicated");
    assert_eq!(selected.authority(), "10.0.0.6:443");
}

#[test]
fn select_mdns_bridge_errors_on_none_and_multiple_bridges() {
    let error = select_mdns_bridge(&[]).expect_err("no bridge");
    assert_eq!(error.category(), ErrorCategory::Discovery);
    let first = BridgeAdvertisement::new(
        endpoint("10.0.0.6:443"),
        Some("AABBCCDDEEFF0011".to_owned()),
    );
    let second = BridgeAdvertisement::new(
        endpoint("10.0.0.7:443"),
        Some("1122334455667788".to_owned()),
    );
    let error = select_mdns_bridge(&[first.clone(), second]).expect_err("multiple bridges");
    assert_eq!(error.category(), ErrorCategory::Discovery);
    assert!(error.context().contains('2'));
    let conflict = BridgeAdvertisement::new(
        endpoint("10.0.0.8:443"),
        Some("AABBCCDDEEFF0011".to_owned()),
    );
    let error = select_mdns_bridge(&[first, conflict]).expect_err("conflicting endpoints");
    assert_eq!(error.category(), ErrorCategory::Discovery);
}

#[test]
fn discover_bridge_mdns_with_timeout_rejects_zero_timeout() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let error = discover_bridge_mdns_with_timeout(Duration::ZERO)
            .await
            .expect_err("zero timeout");
        assert_eq!(error.category(), ErrorCategory::Discovery);
    });
}

#[test]
fn live_mdns_discovery_is_opt_in() {
    if std::env::var("HUE_LIVE_BRIDGE").ok().as_deref() != Some("1") {
        return;
    }
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let endpoint = discover_bridge_mdns_with_timeout(Duration::from_secs(5))
            .await
            .expect("live mDNS discovery");
        assert!(endpoint.port() != 0);
    });
}

#[test]
fn explicit_bridge_override_precedence_is_unchanged() {
    let lookup = |name: &str| {
        (name == BRIDGE_HOST_ENV).then(|| "192.168.1.9:8443".to_owned())
    };
    let explicit = resolve_bridge_override(Some("192.168.1.5"), lookup)
        .expect("explicit override")
        .expect("endpoint");
    assert_eq!(explicit.authority(), "192.168.1.5:443");
    let from_env = resolve_bridge_override(None, lookup)
        .expect("env override")
        .expect("endpoint");
    assert_eq!(from_env.authority(), "192.168.1.9:8443");
    let none = resolve_bridge_override(None, |_| None).expect("no override");
    assert_eq!(none, None);
}
