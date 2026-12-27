use libhue::{
    APPLICATION_KEY_ENV, ApplicationKey, BRIDGE_CERT_SHA256_ENV, BridgeFingerprint,
    BridgeTrustConfig, ErrorCategory, FingerprintError, HueError,
};

const SAMPLE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";

#[test]
fn parse_accepts_64_lowercase_hex_and_roundtrips() {
    let fingerprint = BridgeFingerprint::parse(SAMPLE).expect("valid fingerprint");
    assert_eq!(fingerprint.to_string(), SAMPLE);
    assert_eq!(fingerprint.as_bytes()[0], 0x01);
    assert_eq!(fingerprint.as_bytes()[31], 0xef);
}

#[test]
fn parse_rejects_wrong_lengths() {
    assert_eq!(
        BridgeFingerprint::parse(""),
        Err(FingerprintError::WrongLength { found: 0 })
    );
    let short = &SAMPLE[..63];
    assert_eq!(
        BridgeFingerprint::parse(short),
        Err(FingerprintError::WrongLength { found: 63 })
    );
    let long = format!("{SAMPLE}0");
    assert_eq!(
        BridgeFingerprint::parse(&long),
        Err(FingerprintError::WrongLength { found: 65 })
    );
}

#[test]
fn parse_rejects_uppercase_and_non_hex_characters() {
    let uppercase = SAMPLE.to_uppercase();
    assert_eq!(
        BridgeFingerprint::parse(&uppercase),
        Err(FingerprintError::InvalidCharacter {
            index: 10,
            found: 'A',
        })
    );
    let mut colon = SAMPLE.to_owned();
    colon.replace_range(2..3, ":");
    assert_eq!(
        BridgeFingerprint::parse(&colon),
        Err(FingerprintError::InvalidCharacter {
            index: 2,
            found: ':',
        })
    );
}

#[test]
fn parse_reports_non_ascii_characters_at_their_character_index() {
    let mut non_ascii = SAMPLE.to_owned();
    non_ascii.replace_range(1..2, "é");
    assert_eq!(
        BridgeFingerprint::parse(&non_ascii),
        Err(FingerprintError::InvalidCharacter {
            index: 1,
            found: 'é',
        })
    );
    assert_eq!(
        BridgeFingerprint::parse(&"é".repeat(64)),
        Err(FingerprintError::InvalidCharacter {
            index: 0,
            found: 'é',
        })
    );
}

#[test]
fn error_messages_state_the_rejection_reason() {
    let message = FingerprintError::WrongLength { found: 3 }.to_string();
    assert!(message.contains("64 lowercase hex characters"));
    assert!(message.contains("got 3"));
    let message = FingerprintError::InvalidCharacter {
        index: 0,
        found: 'Z',
    }
    .to_string();
    assert!(message.contains("invalid character 'Z' at index 0"));
}

#[test]
fn config_from_lookup_accepts_valid_trust_values() {
    let config = BridgeTrustConfig::from_lookup(|name| match name {
        BRIDGE_CERT_SHA256_ENV => Some(SAMPLE.to_owned()),
        APPLICATION_KEY_ENV => Some(APP_KEY.to_owned()),
        _ => None,
    })
    .expect("valid trust config");
    assert_eq!(config.fingerprint().to_string(), SAMPLE);
    assert!(!format!("{config:?}").contains(APP_KEY));
}

#[test]
fn config_from_lookup_fails_closed_on_missing_values() {
    let error = BridgeTrustConfig::from_lookup(|_| None).expect_err("missing fingerprint");
    assert_eq!(error.category(), ErrorCategory::Config);
    assert!(error.context().contains("HUE_BRIDGE_CERT_SHA256"));
    let error = BridgeTrustConfig::from_lookup(|name| match name {
        BRIDGE_CERT_SHA256_ENV => Some(SAMPLE.to_owned()),
        _ => None,
    })
    .expect_err("missing application key");
    assert_eq!(error.category(), ErrorCategory::Config);
    assert!(error.context().contains("HUE_APPLICATION_KEY"));
}

#[test]
fn config_from_lookup_rejects_invalid_fingerprint() {
    let error = BridgeTrustConfig::from_lookup(|name| match name {
        BRIDGE_CERT_SHA256_ENV => Some(SAMPLE.to_uppercase()),
        APPLICATION_KEY_ENV => Some(APP_KEY.to_owned()),
        _ => None,
    })
    .expect_err("uppercase fingerprint");
    assert_eq!(error.category(), ErrorCategory::Config);
    assert!(error.context().contains("HUE_BRIDGE_CERT_SHA256"));
}

#[test]
fn application_key_rejects_empty_whitespace_control_and_oversized_values() {
    for invalid in ["", "has space", "line\nbreak", "tab\tvalue", "non-ascii-é"] {
        let error = ApplicationKey::parse(invalid).expect_err("invalid key");
        assert_eq!(error.category(), ErrorCategory::Config);
        if !invalid.is_empty() {
            assert!(!error.context().contains(invalid));
        }
    }
    let oversized = "a".repeat(257);
    let error = ApplicationKey::parse(&oversized).expect_err("oversized key");
    assert_eq!(error.category(), ErrorCategory::Config);
    let maximum = "a".repeat(256);
    ApplicationKey::parse(&maximum).expect("maximum length key");
}

#[test]
fn application_key_and_config_debug_output_redacts_secret() {
    let key = ApplicationKey::parse(APP_KEY).expect("valid key");
    let debug = format!("{key:?}");
    assert!(!debug.contains(APP_KEY));
    assert!(debug.contains("REDACTED"));
    assert!(!format!("{key}").contains(APP_KEY));
    let config = BridgeTrustConfig::from_strings(SAMPLE, APP_KEY).expect("valid config");
    let debug = format!("{config:?}");
    assert!(!debug.contains(APP_KEY));
    assert!(debug.contains(SAMPLE));
    assert!(debug.contains("REDACTED"));
}

#[test]
fn config_from_strings_validates_both_values() {
    BridgeTrustConfig::from_strings(SAMPLE, APP_KEY).expect("valid values");
    let error = BridgeTrustConfig::from_strings("bad", APP_KEY).expect_err("bad fingerprint");
    assert_eq!(error.category(), ErrorCategory::Config);
    let error = BridgeTrustConfig::from_strings(SAMPLE, "bad key").expect_err("bad key");
    assert_eq!(error.category(), ErrorCategory::Config);
}

#[test]
fn fingerprint_error_converts_to_config_error() {
    let error: HueError = FingerprintError::WrongLength { found: 1 }.into();
    assert_eq!(error.category(), ErrorCategory::Config);
    assert!(error.to_string().contains("invalid bridge certificate fingerprint"));
}
