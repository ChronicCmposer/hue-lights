pub mod client;
pub mod endpoint;
pub mod error;
pub mod ssdp;
pub mod tls;
pub mod trust;

pub use client::{HttpTimeouts, HueClient, HueClientOptions, HueResponse, RetryPolicy};
pub use endpoint::{BRIDGE_HOST_ENV, BridgeEndpoint, BridgeHost, resolve_bridge_override};
pub use error::{ErrorCategory, FingerprintError, HueError};
pub use ssdp::{
    BridgeAdvertisement, DEFAULT_SSDP_TIMEOUT, MAX_SSDP_DATAGRAM_BYTES, SSDP_M_SEARCH_REQUEST,
    discover_bridge, discover_bridge_at, discover_bridge_with_timeout, parse_ssdp_response,
    select_bridge,
};
pub use tls::bridge_tls_config;
pub use trust::{
    APPLICATION_KEY_ENV, ApplicationKey, BRIDGE_CERT_SHA256_ENV, BridgeFingerprint,
    BridgeTrustConfig,
};
