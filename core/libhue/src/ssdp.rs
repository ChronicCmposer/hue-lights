use std::collections::BTreeSet;
use std::net::{Ipv4Addr, SocketAddr};
use std::time::Duration;

use tokio::net::UdpSocket;

use crate::endpoint::{BridgeEndpoint, BridgeHost, parse_port_value};
use crate::error::HueError;

pub const DEFAULT_SSDP_TIMEOUT: Duration = Duration::from_secs(2);
pub const MAX_SSDP_DATAGRAM_BYTES: usize = 4096;
pub const SSDP_M_SEARCH_REQUEST: &str = "M-SEARCH * HTTP/1.1\r\nHOST: 239.255.255.250:1900\r\nMAN: \"ssdp:discover\"\r\nMX: 1\r\nST: urn:schemas-upnp-org:device:basic:1\r\n\r\n";

const RECEIVE_BUFFER_BYTES: usize = 8192;
const MAX_SSDP_RESPONSES: usize = 64;
const MAX_SSDP_HEADERS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct BridgeAdvertisement {
    endpoint: BridgeEndpoint,
    bridge_id: Option<String>,
}

impl BridgeAdvertisement {
    pub fn new(endpoint: BridgeEndpoint, bridge_id: Option<String>) -> Self {
        Self {
            endpoint,
            bridge_id,
        }
    }

    pub fn endpoint(&self) -> &BridgeEndpoint {
        &self.endpoint
    }

    pub fn bridge_id(&self) -> Option<&str> {
        self.bridge_id.as_deref()
    }

    pub fn into_endpoint(self) -> BridgeEndpoint {
        self.endpoint
    }
}

pub fn parse_ssdp_response(datagram: &[u8]) -> Result<BridgeAdvertisement, HueError> {
    if datagram.is_empty() || datagram.len() > MAX_SSDP_DATAGRAM_BYTES {
        return Err(HueError::discovery(
            "SSDP response is empty or exceeds the size limit",
        ));
    }
    let text = std::str::from_utf8(datagram)
        .map_err(|_| HueError::discovery("SSDP response is not valid UTF-8"))?;
    let mut lines = text.split("\r\n");
    let status_line = lines
        .next()
        .ok_or_else(|| HueError::discovery("SSDP response is missing a status line"))?;
    if status_line != "HTTP/1.1 200 OK" && status_line != "HTTP/1.0 200 OK" {
        return Err(HueError::discovery(
            "SSDP response status line is not HTTP 200 OK",
        ));
    }
    let mut location: Option<String> = None;
    let mut bridge_id: Option<String> = None;
    let mut header_count = 0_usize;
    for line in lines {
        if line.is_empty() {
            break;
        }
        header_count += 1;
        if header_count > MAX_SSDP_HEADERS {
            return Err(HueError::discovery("SSDP response has too many headers"));
        }
        let (name, value) = line
            .split_once(':')
            .ok_or_else(|| HueError::discovery("malformed SSDP response header"))?;
        let name = name.trim();
        let value = value.trim();
        if name.eq_ignore_ascii_case("location") {
            if location.is_some() {
                return Err(HueError::discovery(
                    "SSDP response has a duplicate LOCATION header",
                ));
            }
            if value.is_empty() {
                return Err(HueError::discovery("SSDP LOCATION header is empty"));
            }
            location = Some(value.to_owned());
        } else if name.eq_ignore_ascii_case("hue-bridgeid") {
            if bridge_id.is_some() {
                return Err(HueError::discovery(
                    "SSDP response has a duplicate hue-bridgeid header",
                ));
            }
            if value.is_empty()
                || value.len() > 64
                || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
            {
                return Err(HueError::discovery(
                    "SSDP hue-bridgeid header is invalid",
                ));
            }
            bridge_id = Some(value.to_owned());
        }
    }
    let location =
        location.ok_or_else(|| HueError::discovery("SSDP response is missing a LOCATION header"))?;
    let host = location_host(&location)?;
    let endpoint = BridgeEndpoint::new(host, BridgeEndpoint::DEFAULT_PORT)?;
    Ok(BridgeAdvertisement {
        endpoint,
        bridge_id,
    })
}

fn location_host(location: &str) -> Result<BridgeHost, HueError> {
    let (scheme, rest) = location
        .split_once("://")
        .ok_or_else(|| HueError::discovery("SSDP LOCATION is not a URL"))?;
    if !scheme.eq_ignore_ascii_case("http") && !scheme.eq_ignore_ascii_case("https") {
        return Err(HueError::discovery(
            "SSDP LOCATION must use http or https",
        ));
    }
    let authority = rest
        .split(|character| matches!(character, '/' | '?' | '#'))
        .next()
        .unwrap_or("");
    if authority.is_empty()
        || authority.contains('@')
        || authority.contains('\\')
        || authority
            .bytes()
            .any(|byte| byte.is_ascii_whitespace() || byte.is_ascii_control())
    {
        return Err(HueError::discovery("SSDP LOCATION authority is invalid"));
    }
    if let Some(after_bracket) = authority.strip_prefix('[') {
        let closing = after_bracket
            .find(']')
            .ok_or_else(|| HueError::discovery("SSDP LOCATION has an invalid IPv6 host"))?;
        let host_part = &after_bracket[..closing];
        let remainder = &after_bracket[closing + 1..];
        if !remainder.is_empty() {
            let port_part = remainder.strip_prefix(':').ok_or_else(|| {
                HueError::discovery("SSDP LOCATION has an invalid IPv6 authority")
            })?;
            let _ = parse_port_value(port_part)
                .map_err(|_| HueError::discovery("SSDP LOCATION has an invalid port"))?;
        }
        return BridgeHost::parse(host_part)
            .map_err(|_| HueError::discovery("SSDP LOCATION has an invalid IPv6 host"));
    }
    let colon_count = authority.bytes().filter(|byte| *byte == b':').count();
    if colon_count > 1 {
        return Err(HueError::discovery(
            "SSDP LOCATION has an invalid authority",
        ));
    }
    let host_part = match authority.split_once(':') {
        Some((host_part, port_part)) => {
            let _ = parse_port_value(port_part)
                .map_err(|_| HueError::discovery("SSDP LOCATION has an invalid port"))?;
            host_part
        }
        None => authority,
    };
    BridgeHost::parse(host_part)
        .map_err(|_| HueError::discovery("SSDP LOCATION has an invalid host"))
}

pub fn select_bridge(advertisements: &[BridgeAdvertisement]) -> Result<BridgeEndpoint, HueError> {
    let endpoints: BTreeSet<BridgeEndpoint> = advertisements
        .iter()
        .map(|advertisement| advertisement.endpoint.clone())
        .collect();
    let listed = endpoints
        .iter()
        .map(|endpoint| endpoint.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    match endpoints.len() {
        0 => Err(HueError::discovery(
            "no Hue bridge was discovered via SSDP",
        )),
        1 => endpoints
            .into_iter()
            .next()
            .ok_or_else(|| HueError::discovery("no Hue bridge was discovered via SSDP")),
        count => Err(HueError::discovery(format!(
            "multiple Hue bridges were discovered via SSDP ({count}): {listed}"
        ))),
    }
}

pub async fn discover_bridge() -> Result<BridgeEndpoint, HueError> {
    discover_bridge_with_timeout(DEFAULT_SSDP_TIMEOUT).await
}

pub async fn discover_bridge_with_timeout(timeout: Duration) -> Result<BridgeEndpoint, HueError> {
    let socket = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
        .await
        .map_err(|error| HueError::discovery(format!("failed to bind SSDP socket: {error}")))?;
    socket.set_multicast_ttl_v4(2).map_err(|error| {
        HueError::discovery(format!("failed to set SSDP multicast TTL: {error}"))
    })?;
    let target = SocketAddr::from(([239, 255, 255, 250], 1900));
    discover_bridge_at(socket, target, timeout).await
}

pub async fn discover_bridge_at(
    socket: UdpSocket,
    target: SocketAddr,
    timeout: Duration,
) -> Result<BridgeEndpoint, HueError> {
    if timeout.is_zero() {
        return Err(HueError::discovery(
            "SSDP discovery timeout must be greater than zero",
        ));
    }
    socket
        .send_to(SSDP_M_SEARCH_REQUEST.as_bytes(), target)
        .await
        .map_err(|error| HueError::discovery(format!("SSDP send failed: {error}")))?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut advertisements = Vec::new();
    let mut received_datagrams = 0_usize;
    let mut buffer = [0_u8; RECEIVE_BUFFER_BYTES];
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, socket.recv_from(&mut buffer)).await {
            Ok(Ok((length, _peer))) => {
                received_datagrams += 1;
                if received_datagrams > MAX_SSDP_RESPONSES {
                    return Err(HueError::discovery("too many SSDP responses received"));
                }
                if let Ok(advertisement) = parse_ssdp_response(&buffer[..length]) {
                    advertisements.push(advertisement);
                }
            }
            Ok(Err(error)) => {
                return Err(HueError::discovery(format!(
                    "SSDP receive failed: {error}"
                )))
            }
            Err(_) => break,
        }
    }
    if advertisements.is_empty() {
        if received_datagrams == 0 {
            return Err(HueError::timeout(format!(
                "SSDP discovery timed out after {} ms with no bridge response",
                timeout.as_millis()
            )));
        }
        return Err(HueError::discovery(
            "no valid Hue bridge SSDP response received",
        ));
    }
    select_bridge(&advertisements)
}
