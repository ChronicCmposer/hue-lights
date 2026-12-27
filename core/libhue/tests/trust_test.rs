use libhue::{BridgeFingerprint, FingerprintError};

const SAMPLE: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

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
