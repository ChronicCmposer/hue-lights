use hue_harness_core::{resolve_startup, resolve_startup_with_discovery};
use libhue::{
    APPLICATION_KEY_ENV, BRIDGE_CERT_SHA256_ENV, BRIDGE_HOST_ENV, BridgeEndpoint,
    ErrorCategory,
};

const FINGERPRINT: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";

fn lookup_with(entries: &[(&str, &str)], secret: &str) -> impl Fn(&str) -> Option<String> {
    let entries: Vec<(String, String)> = entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    let secret = secret.to_owned();
    move |name| match entries
        .iter()
        .find(|(entry_name, _)| entry_name == name)
        .map(|(_, value)| value.clone())
    {
        Some(value) => Some(value),
        None if name == APPLICATION_KEY_ENV => Some(secret.clone()),
        None if name == BRIDGE_CERT_SHA256_ENV => Some(FINGERPRINT.to_owned()),
        None => None,
    }
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn endpoint(value: &str) -> BridgeEndpoint {
    BridgeEndpoint::parse(value).expect("endpoint")
}

#[test]
fn startup_resolution_prefers_explicit_then_env_then_ssdp() {
    runtime().block_on(async {
        let resolved = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            lookup_with(&[(BRIDGE_HOST_ENV, "192.168.1.9")], APP_KEY),
            || async { panic!("discovery must not run when explicit bridge is set") },
        )
        .await
        .expect("explicit resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "192.168.1.5");
        assert_eq!(resolved.endpoint().port(), 443);

        let resolved = resolve_startup_with_discovery(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "192.168.1.9:8443")], APP_KEY),
            || async { panic!("discovery must not run when env bridge is set") },
        )
        .await
        .expect("env resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "192.168.1.9");
        assert_eq!(resolved.endpoint().port(), 8443);

        let discovered = endpoint("192.168.1.20:9443");
        let expected = discovered.clone();
        let resolved = resolve_startup_with_discovery(
            None,
            lookup_with(&[], APP_KEY),
            move || {
                let discovered = discovered.clone();
                async move { Ok(discovered) }
            },
        )
        .await
        .expect("ssdp resolution");
        assert_eq!(resolved.endpoint(), &expected);
    });
}

#[test]
fn startup_resolution_wraps_lookup_through_public_entrypoint() {
    runtime().block_on(async {
        let resolved = resolve_startup(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "10.0.0.2:443")], APP_KEY),
        )
        .await
        .expect("public resolution");
        assert_eq!(resolved.endpoint().host().to_string(), "10.0.0.2");
        assert_eq!(resolved.trust().fingerprint().to_string(), FINGERPRINT);
    });
}

#[test]
fn startup_resolution_rejects_missing_or_malformed_secrets_and_bridge_values() {
    runtime().block_on(async {
        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |_| None,
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("missing secrets");
        assert_eq!(error.category(), ErrorCategory::Config);
        assert!(error.to_string().contains("HUE_BRIDGE_CERT_SHA256"));

        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |name| match name {
                BRIDGE_CERT_SHA256_ENV => Some("short".to_owned()),
                APPLICATION_KEY_ENV => Some(APP_KEY.to_owned()),
                _ => None,
            },
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed fingerprint");
        assert_eq!(error.category(), ErrorCategory::Config);
        assert!(!error.to_string().contains(APP_KEY));

        let error = resolve_startup_with_discovery(
            Some("192.168.1.5"),
            |name| match name {
                BRIDGE_CERT_SHA256_ENV => Some(FINGERPRINT.to_owned()),
                APPLICATION_KEY_ENV => Some(String::new()),
                _ => None,
            },
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("empty application key");
        assert_eq!(error.category(), ErrorCategory::Config);

        let error = resolve_startup_with_discovery(
            Some("not a host/?secret"),
            lookup_with(&[], APP_KEY),
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed explicit bridge");
        assert_eq!(error.category(), ErrorCategory::Config);

        let error = resolve_startup_with_discovery(
            None,
            lookup_with(&[(BRIDGE_HOST_ENV, "bad/host")], APP_KEY),
            || async { panic!("discovery must not run") },
        )
        .await
        .expect_err("malformed env bridge");
        assert_eq!(error.category(), ErrorCategory::Config);
    });
}
