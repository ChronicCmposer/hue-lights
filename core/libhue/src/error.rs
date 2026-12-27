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

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorCategory {
    Config,
    Tls,
    Timeout,
    Unconfirmed,
    Http,
    Discovery,
    Protocol,
    NotFound,
    Validation,
}

impl ErrorCategory {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Config => "config",
            Self::Tls => "tls",
            Self::Timeout => "timeout",
            Self::Unconfirmed => "unconfirmed",
            Self::Http => "http",
            Self::Discovery => "discovery",
            Self::Protocol => "protocol",
            Self::NotFound => "not_found",
            Self::Validation => "validation",
        }
    }
}

impl fmt::Display for ErrorCategory {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HueError {
    category: ErrorCategory,
    context: String,
    status_code: Option<u16>,
}

impl HueError {
    pub fn new(category: ErrorCategory, context: impl Into<String>) -> Self {
        Self {
            category,
            context: context.into(),
            status_code: None,
        }
    }

    pub fn config(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Config, context)
    }

    pub fn tls(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Tls, context)
    }

    pub fn timeout(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Timeout, context)
    }

    pub fn unconfirmed(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Unconfirmed, context)
    }

    pub fn http(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Http, context)
    }

    pub fn http_status(status_code: u16, context: impl Into<String>) -> Self {
        Self {
            category: ErrorCategory::Http,
            context: context.into(),
            status_code: Some(status_code),
        }
    }

    pub fn discovery(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Discovery, context)
    }

    pub fn protocol(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Protocol, context)
    }

    pub fn not_found(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::NotFound, context)
    }

    pub fn validation(context: impl Into<String>) -> Self {
        Self::new(ErrorCategory::Validation, context)
    }

    pub fn category(&self) -> ErrorCategory {
        self.category
    }

    pub fn context(&self) -> &str {
        &self.context
    }

    pub fn status_code(&self) -> Option<u16> {
        self.status_code
    }
}

impl fmt::Display for HueError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}: {}", self.category.as_str(), self.context)
    }
}

impl std::error::Error for HueError {}

impl From<FingerprintError> for HueError {
    fn from(error: FingerprintError) -> Self {
        Self::config(format!("invalid bridge certificate fingerprint: {error}"))
    }
}
