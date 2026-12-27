use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use libhue::{
    BRIDGE_HOST_ENV, BridgeEndpoint, BridgeHost, ErrorCategory, resolve_bridge_override,
};

#[test]
fn endpoint_parse_defaults_to_port_443_and_normalizes_host() {
    let endpoint = BridgeEndpoint::parse("Philips-Hue.local").expect("endpoint");
    assert_eq!(
        *endpoint.host(),
        BridgeHost::Name("philips-hue.local".to_owned())
    );
    assert_eq!(endpoint.port(), 443);
    assert_eq!(endpoint.authority(), "philips-hue.local:443");
    assert_eq!(endpoint.base_url(), "https://philips-hue.local:443");
}

#[test]
fn endpoint_parse_accepts_ipv4_ipv6_and_explicit_ports() {
    let endpoint = BridgeEndpoint::parse("192.168.1.20:8443").expect("ipv4 endpoint");
    assert_eq!(
        *endpoint.host(),
        BridgeHost::Ip(IpAddr::V4(Ipv4Addr::new(192, 168, 1, 20)))
    );
    assert_eq!(endpoint.port(), 8443);
    assert_eq!(endpoint.authority(), "192.168.1.20:8443");
    let endpoint = BridgeEndpoint::parse("[fd00::1]:443").expect("ipv6 endpoint");
    assert_eq!(
        *endpoint.host(),
        BridgeHost::Ip(IpAddr::V6(Ipv6Addr::new(0xfd00, 0, 0, 0, 0, 0, 0, 1)))
    );
    assert_eq!(endpoint.authority(), "[fd00::1]:443");
    let endpoint = BridgeEndpoint::parse("[fd00::1]").expect("ipv6 default port");
    assert_eq!(endpoint.port(), 443);
    assert_eq!(endpoint.base_url(), "https://[fd00::1]:443");
}

#[test]
fn endpoint_parse_rejects_malformed_endpoints() {
    for invalid in [
        "",
        " ",
        "host:",
        ":443",
        "host:0",
        "host:65536",
        "host:abc",
        "host/path",
        "https://host",
        "user@host",
        "host::443",
        "fd00::1",
        "[fd00::1",
        "[fd00::1]x",
        "[not-ipv6]",
        "999.1.1.1",
        "bad_host",
        "-bad.local",
        "bad-.local",
        "a..b",
        ".leading",
        "trailing.",
        "host name",
        "host\n",
    ] {
        let error = BridgeEndpoint::parse(invalid).expect_err("invalid endpoint");
        assert_eq!(error.category(), ErrorCategory::Config, "input {invalid:?}");
    }
    let long_label = format!("{}.local", "a".repeat(64));
    assert_eq!(
        BridgeEndpoint::parse(&long_label)
            .expect_err("long label")
            .category(),
        ErrorCategory::Config
    );
}

#[test]
fn endpoint_new_rejects_zero_port() {
    let error = BridgeEndpoint::new(BridgeHost::Name("bridge.local".to_owned()), 0)
        .expect_err("zero port");
    assert_eq!(error.category(), ErrorCategory::Config);
}

#[test]
fn bridge_host_parse_rejects_brackets_and_colons() {
    assert_eq!(
        BridgeHost::parse("[fd00::1]")
            .expect_err("bracketed host")
            .category(),
        ErrorCategory::Config
    );
    assert_eq!(
        BridgeHost::parse("fd00::1")
            .expect("bare ipv6 host")
            .to_string(),
        "fd00::1"
    );
}

#[test]
fn resolve_override_prefers_explicit_flag_over_environment() {
    let endpoint = resolve_bridge_override(Some("flag.local:1234"), |name| match name {
        BRIDGE_HOST_ENV => Some("env.local".to_owned()),
        _ => None,
    })
    .expect("valid override")
    .expect("explicit endpoint");
    assert_eq!(endpoint.authority(), "flag.local:1234");
}

#[test]
fn resolve_override_uses_environment_when_no_flag_is_given() {
    let endpoint = resolve_bridge_override(None, |name| match name {
        BRIDGE_HOST_ENV => Some("192.168.1.5".to_owned()),
        _ => None,
    })
    .expect("valid environment")
    .expect("environment endpoint");
    assert_eq!(endpoint.authority(), "192.168.1.5:443");
}

#[test]
fn resolve_override_returns_none_for_discovery_when_no_override_exists() {
    assert!(
        resolve_bridge_override(None, |_| None)
            .expect("no override")
            .is_none()
    );
    assert!(
        resolve_bridge_override(None, |_| Some(String::new()))
            .expect("empty environment")
            .is_none()
    );
}

#[test]
fn resolve_override_rejects_invalid_explicit_or_environment_value() {
    let error = resolve_bridge_override(Some("bad/path"), |name| match name {
        BRIDGE_HOST_ENV => Some("env.local".to_owned()),
        _ => None,
    })
    .expect_err("invalid explicit value must not fall back");
    assert_eq!(error.category(), ErrorCategory::Config);
    let error = resolve_bridge_override(None, |name| match name {
        BRIDGE_HOST_ENV => Some("bad host".to_owned()),
        _ => None,
    })
    .expect_err("invalid environment value");
    assert_eq!(error.category(), ErrorCategory::Config);
}
