use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr};
use std::time::Duration;

use mdns_sd::{ResolvedService, ServiceDaemon, ServiceEvent};

use crate::endpoint::{BridgeEndpoint, BridgeHost};
use crate::error::HueError;
use crate::ssdp::BridgeAdvertisement;

pub const DEFAULT_MDNS_TIMEOUT: Duration = Duration::from_secs(2);
pub const HUE_SERVICE_TYPE: &str = "_hue._tcp.local.";
const MAX_BRIDGE_ID_BYTES: usize = 64;

struct DaemonGuard {
    daemon: Option<ServiceDaemon>,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        if let Some(daemon) = self.daemon.take() {
            let _ = daemon.stop_browse(HUE_SERVICE_TYPE);
            let _ = daemon.shutdown();
        }
    }
}

fn select_ipv4(addresses: &[IpAddr]) -> Option<Ipv4Addr> {
    addresses
        .iter()
        .filter_map(|address| match address {
            IpAddr::V4(ipv4) => Some(*ipv4),
            IpAddr::V6(_) => None,
        })
        .min()
}

pub fn build_mdns_advertisement(
    hostname: &str,
    port: u16,
    addresses: &[IpAddr],
    bridge_id: Option<&str>,
) -> Result<Option<BridgeAdvertisement>, HueError> {
    if hostname.trim_end_matches('.').is_empty() {
        return Err(HueError::discovery("mDNS service has an empty hostname"));
    }
    let Some(address) = select_ipv4(addresses) else {
        return Ok(None);
    };
    if port == 0 {
        return Err(HueError::discovery(
            "mDNS SRV port must be between 1 and 65535",
        ));
    }
    let bridge_id = match bridge_id {
        Some(value) => {
            if value.is_empty()
                || value.len() > MAX_BRIDGE_ID_BYTES
                || !value.bytes().all(|byte| (0x21..=0x7e).contains(&byte))
            {
                return Err(HueError::discovery("mDNS TXT bridgeid is invalid"));
            }
            Some(value.to_owned())
        }
        None => None,
    };
    let endpoint = BridgeEndpoint::new(BridgeHost::Ip(IpAddr::V4(address)), port)
        .map_err(|_| HueError::discovery("mDNS SRV port must be between 1 and 65535"))?;
    Ok(Some(BridgeAdvertisement::new(endpoint, bridge_id)))
}

fn advertisement_from_resolved(
    resolved: &ResolvedService,
) -> Result<Option<BridgeAdvertisement>, HueError> {
    let addresses: Vec<IpAddr> = resolved
        .get_addresses()
        .iter()
        .map(|address| address.to_ip_addr())
        .collect();
    build_mdns_advertisement(
        resolved.get_hostname(),
        resolved.get_port(),
        &addresses,
        resolved.get_property_val_str("bridgeid"),
    )
}

pub fn select_mdns_bridge(
    advertisements: &[BridgeAdvertisement],
) -> Result<BridgeEndpoint, HueError> {
    let mut identities: BTreeMap<String, BTreeSet<BridgeEndpoint>> = BTreeMap::new();
    for advertisement in advertisements {
        let key = match advertisement.bridge_id() {
            Some(bridge_id) => format!("id:{}", bridge_id.to_ascii_lowercase()),
            None => format!("endpoint:{}", advertisement.endpoint()),
        };
        identities
            .entry(key)
            .or_default()
            .insert(advertisement.endpoint().clone());
    }
    if identities.is_empty() {
        return Err(HueError::discovery("no Hue bridge was discovered via mDNS"));
    }
    let listed = advertisements
        .iter()
        .map(|advertisement| advertisement.endpoint().to_string())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
        .join(", ");
    for candidates in identities.values() {
        if candidates.len() > 1 {
            return Err(HueError::discovery(
                "mDNS response advertised multiple endpoints for one Hue bridge",
            ));
        }
    }
    if identities.len() > 1 {
        return Err(HueError::discovery(format!(
            "multiple Hue bridges were discovered via mDNS ({}): {listed}",
            identities.len()
        )));
    }
    identities
        .values()
        .next()
        .and_then(|candidates| candidates.iter().next())
        .cloned()
        .ok_or_else(|| HueError::discovery("no Hue bridge was discovered via mDNS"))
}

async fn collect_running_daemon_bridge(
    daemon: &ServiceDaemon,
    timeout: Duration,
) -> Result<BridgeEndpoint, HueError> {
    let receiver = daemon
        .browse(HUE_SERVICE_TYPE)
        .map_err(|error| HueError::discovery(format!("mDNS browse failed: {error}")))?;
    let deadline = tokio::time::Instant::now() + timeout;
    let mut advertisements: Vec<BridgeAdvertisement> = Vec::new();
    let mut saw_resolved = 0_usize;
    let mut saw_found = false;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining, receiver.recv_async()).await {
            Ok(Ok(ServiceEvent::ServiceResolved(resolved))) => {
                saw_resolved += 1;
                if let Ok(Some(advertisement)) = advertisement_from_resolved(&resolved) {
                    if !advertisements.contains(&advertisement) {
                        advertisements.push(advertisement);
                    }
                }
            }
            Ok(Ok(ServiceEvent::ServiceFound(_, _))) => {
                saw_found = true;
            }
            Ok(Ok(_)) => {}
            Ok(Err(error)) => {
                return Err(HueError::discovery(format!(
                    "mDNS service receiver failed: {error}"
                )))
            }
            Err(_) => break,
        }
    }
    if advertisements.is_empty() {
        if saw_resolved > 0 || saw_found {
            return Err(HueError::discovery(
                "no valid Hue bridge mDNS response received",
            ));
        }
        return Err(HueError::timeout(format!(
            "mDNS discovery timed out after {} ms with no bridge response",
            timeout.as_millis()
        )));
    }
    select_mdns_bridge(&advertisements)
}

pub async fn discover_bridge_mdns() -> Result<BridgeEndpoint, HueError> {
    discover_bridge_mdns_with_timeout(DEFAULT_MDNS_TIMEOUT).await
}

pub async fn discover_bridge_mdns_with_timeout(
    timeout: Duration,
) -> Result<BridgeEndpoint, HueError> {
    if timeout.is_zero() {
        return Err(HueError::discovery(
            "mDNS discovery timeout must be greater than zero",
        ));
    }
    let daemon = ServiceDaemon::new()
        .map_err(|error| HueError::discovery(format!("mDNS daemon failed: {error}")))?;
    let guard = DaemonGuard {
        daemon: Some(daemon),
    };
    let daemon = guard
        .daemon
        .as_ref()
        .ok_or_else(|| HueError::discovery("mDNS daemon unavailable"))?;
    collect_running_daemon_bridge(daemon, timeout).await
}
