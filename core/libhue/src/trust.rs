use std::fmt;

use crate::error::FingerprintError;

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
