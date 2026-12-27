use std::fmt;
use std::net::{IpAddr, Ipv6Addr};

use crate::error::HueError;

pub const BRIDGE_HOST_ENV: &str = "HUE_BRIDGE_HOST";

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum BridgeHost {
    Name(String),
    Ip(IpAddr),
}

impl BridgeHost {
    pub fn parse(value: &str) -> Result<Self, HueError> {
        if value.is_empty() || value.len() > 255 {
            return Err(HueError::config("invalid bridge host"));
        }
        if value.starts_with('[') || value.ends_with(']') {
            return Err(HueError::config(
                "bridge host must not contain IPv6 brackets",
            ));
        }
        if let Ok(address) = value.parse::<IpAddr>() {
            return Ok(Self::Ip(address));
        }
        if value.contains(':') {
            return Err(HueError::config("invalid bridge host"));
        }
        if !value.is_ascii() {
            return Err(HueError::config("bridge host must be ASCII"));
        }
        if value
            .bytes()
            .all(|byte| byte.is_ascii_digit() || byte == b'.')
        {
            return Err(HueError::config(
                "bridge host looks like an IPv4 address but is invalid",
            ));
        }
        if value.len() > 253 {
            return Err(HueError::config("bridge host name is too long"));
        }
        for label in value.split('.') {
            if label.is_empty() || label.len() > 63 {
                return Err(HueError::config("invalid bridge host name label"));
            }
            if label.starts_with('-') || label.ends_with('-') {
                return Err(HueError::config(
                    "bridge host name label must not start or end with a hyphen",
                ));
            }
            if !label
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
            {
                return Err(HueError::config("invalid bridge host name character"));
            }
        }
        Ok(Self::Name(value.to_ascii_lowercase()))
    }
}

impl fmt::Display for BridgeHost {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Name(name) => formatter.write_str(name),
            Self::Ip(address) => write!(formatter, "{address}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct BridgeEndpoint {
    host: BridgeHost,
    port: u16,
}

impl BridgeEndpoint {
    pub const DEFAULT_PORT: u16 = 443;

    pub fn parse(value: &str) -> Result<Self, HueError> {
        if value.is_empty() || value.len() > 300 {
            return Err(HueError::config("invalid bridge endpoint"));
        }
        if value.bytes().any(|byte| {
            byte.is_ascii_whitespace()
                || byte.is_ascii_control()
                || matches!(byte, b'/' | b'\\' | b'?' | b'#' | b'@')
        }) {
            return Err(HueError::config("invalid bridge endpoint"));
        }
        if value.starts_with('[') {
            let closing = value
                .find(']')
                .ok_or_else(|| HueError::config("invalid bracketed bridge endpoint"))?;
            let host_part = &value[1..closing];
            let address = host_part
                .parse::<Ipv6Addr>()
                .map_err(|_| HueError::config("invalid IPv6 bridge endpoint host"))?;
            let remainder = &value[closing + 1..];
            let port = if remainder.is_empty() {
                Self::DEFAULT_PORT
            } else {
                let port_part = remainder
                    .strip_prefix(':')
                    .ok_or_else(|| HueError::config("invalid bridge endpoint after IPv6 host"))?;
                parse_port_value(port_part)?
            };
            return Self::new(BridgeHost::Ip(IpAddr::V6(address)), port);
        }
        let colon_count = value.bytes().filter(|byte| *byte == b':').count();
        if colon_count > 1 {
            return Err(HueError::config(
                "unbracketed IPv6 bridge endpoint must use brackets",
            ));
        }
        let (host_part, port) = match value.split_once(':') {
            Some((host_part, port_part)) => (host_part, parse_port_value(port_part)?),
            None => (value, Self::DEFAULT_PORT),
        };
        let host = BridgeHost::parse(host_part)?;
        Self::new(host, port)
    }

    pub fn new(host: BridgeHost, port: u16) -> Result<Self, HueError> {
        if port == 0 {
            return Err(HueError::config(
                "bridge endpoint port must be between 1 and 65535",
            ));
        }
        Ok(Self { host, port })
    }

    pub fn host(&self) -> &BridgeHost {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn authority(&self) -> String {
        self.to_string()
    }

    pub fn base_url(&self) -> String {
        format!("https://{self}")
    }
}

impl fmt::Display for BridgeEndpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            BridgeHost::Ip(IpAddr::V6(address)) => write!(formatter, "[{address}]:{}", self.port),
            other => write!(formatter, "{other}:{}", self.port),
        }
    }
}

pub(crate) fn parse_port_value(value: &str) -> Result<u16, HueError> {
    if value.is_empty() || !value.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(HueError::config("invalid bridge endpoint port"));
    }
    let port = value
        .parse::<u16>()
        .map_err(|_| HueError::config("bridge endpoint port must be between 1 and 65535"))?;
    if port == 0 {
        return Err(HueError::config(
            "bridge endpoint port must be between 1 and 65535",
        ));
    }
    Ok(port)
}

pub fn resolve_bridge_override<F>(
    explicit: Option<&str>,
    lookup: F,
) -> Result<Option<BridgeEndpoint>, HueError>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(value) = explicit {
        return BridgeEndpoint::parse(value).map(Some);
    }
    match lookup(BRIDGE_HOST_ENV) {
        Some(value) if !value.is_empty() => BridgeEndpoint::parse(&value).map(Some),
        Some(_) | None => Ok(None),
    }
}
