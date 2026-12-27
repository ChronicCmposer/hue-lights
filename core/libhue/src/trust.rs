use std::fmt;

use crate::error::{FingerprintError, HueError};

pub const BRIDGE_CERT_SHA256_ENV: &str = "HUE_BRIDGE_CERT_SHA256";
pub const APPLICATION_KEY_ENV: &str = "HUE_APPLICATION_KEY";

pub const MAX_APPLICATION_KEY_LEN: usize = 256;

#[derive(Clone, PartialEq, Eq)]
pub struct BridgeFingerprint([u8; 32]);

impl BridgeFingerprint {
    pub const HEX_LENGTH: usize = 64;

    pub fn parse(value: &str) -> Result<Self, FingerprintError> {
        let count = value.chars().count();
        if count != Self::HEX_LENGTH {
            return Err(FingerprintError::WrongLength { found: count });
        }
        let mut bytes = [0u8; 32];
        for (index, character) in value.chars().enumerate() {
            let nibble = match character {
                '0'..='9' => character as u8 - b'0',
                'a'..='f' => character as u8 - b'a' + 10,
                _ => {
                    return Err(FingerprintError::InvalidCharacter {
                        index,
                        found: character,
                    })
                }
            };
            if index % 2 == 0 {
                bytes[index / 2] = nibble << 4;
            } else {
                bytes[index / 2] |= nibble;
            }
        }
        Ok(Self(bytes))
    }

    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for BridgeFingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(formatter, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for BridgeFingerprint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "BridgeFingerprint({self})")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct ApplicationKey(String);

impl ApplicationKey {
    pub fn parse(value: &str) -> Result<Self, HueError> {
        if value.is_empty()
            || value.len() > MAX_APPLICATION_KEY_LEN
            || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
        {
            return Err(HueError::config(
                "HUE_APPLICATION_KEY must be 1 to 256 visible ASCII characters",
            ));
        }
        Ok(Self(value.to_owned()))
    }

    pub(crate) fn secret(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ApplicationKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("ApplicationKey([REDACTED])")
    }
}

impl fmt::Display for ApplicationKey {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("[REDACTED]")
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct BridgeTrustConfig {
    fingerprint: BridgeFingerprint,
    application_key: ApplicationKey,
}

impl BridgeTrustConfig {
    pub fn from_env() -> Result<Self, HueError> {
        Self::from_lookup(|name| std::env::var(name).ok())
    }

    pub fn from_lookup<F>(lookup: F) -> Result<Self, HueError>
    where
        F: Fn(&str) -> Option<String>,
    {
        let fingerprint_value = lookup(BRIDGE_CERT_SHA256_ENV)
            .ok_or_else(|| HueError::config("missing HUE_BRIDGE_CERT_SHA256"))?;
        let fingerprint = BridgeFingerprint::parse(&fingerprint_value).map_err(|error| {
            HueError::config(format!("invalid HUE_BRIDGE_CERT_SHA256: {error}"))
        })?;
        let application_key_value = lookup(APPLICATION_KEY_ENV)
            .ok_or_else(|| HueError::config("missing HUE_APPLICATION_KEY"))?;
        let application_key = ApplicationKey::parse(&application_key_value)?;
        Ok(Self {
            fingerprint,
            application_key,
        })
    }

    pub fn from_strings(fingerprint: &str, application_key: &str) -> Result<Self, HueError> {
        let fingerprint = BridgeFingerprint::parse(fingerprint)?;
        let application_key = ApplicationKey::parse(application_key)?;
        Ok(Self {
            fingerprint,
            application_key,
        })
    }

    pub fn fingerprint(&self) -> &BridgeFingerprint {
        &self.fingerprint
    }

    pub fn redact(&self, text: &str) -> String {
        crate::client::redact_secret(text, self.application_key.secret())
    }

    pub(crate) fn application_key(&self) -> &ApplicationKey {
        &self.application_key
    }
}

impl fmt::Debug for BridgeTrustConfig {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("BridgeTrustConfig")
            .field("fingerprint", &self.fingerprint)
            .field("application_key", &self.application_key)
            .finish()
    }
}
