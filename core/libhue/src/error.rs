use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FingerprintError {
    WrongLength { found: usize },
    InvalidCharacter { index: usize, found: char },
}

impl fmt::Display for FingerprintError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::WrongLength { found } => write!(
                formatter,
                "bridge certificate fingerprint must be 64 lowercase hex characters, got {found}"
            ),
            Self::InvalidCharacter { index, found } => write!(
                formatter,
                "bridge certificate fingerprint has invalid character {found:?} at index {index}"
            ),
        }
    }
}

impl std::error::Error for FingerprintError {}
