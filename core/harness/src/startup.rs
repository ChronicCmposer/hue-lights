use std::future::Future;

use libhue::{
    BridgeEndpoint, BridgeTrustConfig, HueError, discover_bridge, resolve_bridge_override,
};

#[derive(Debug, Clone)]
pub struct StartupResolution {
    endpoint: BridgeEndpoint,
    trust: BridgeTrustConfig,
}

impl StartupResolution {
    pub fn endpoint(&self) -> &BridgeEndpoint {
        &self.endpoint
    }

    pub fn trust(&self) -> &BridgeTrustConfig {
        &self.trust
    }

    pub fn into_parts(self) -> (BridgeEndpoint, BridgeTrustConfig) {
        (self.endpoint, self.trust)
    }
}

pub async fn resolve_startup<F>(
    explicit_bridge: Option<&str>,
    lookup: F,
) -> Result<StartupResolution, HueError>
where
    F: Fn(&str) -> Option<String>,
{
    resolve_startup_with_discovery(explicit_bridge, lookup, discover_bridge).await
}

pub async fn resolve_startup_with_discovery<F, D, Fut>(
    explicit_bridge: Option<&str>,
    lookup: F,
    discover: D,
) -> Result<StartupResolution, HueError>
where
    F: Fn(&str) -> Option<String>,
    D: FnOnce() -> Fut,
    Fut: Future<Output = Result<BridgeEndpoint, HueError>>,
{
    let trust = BridgeTrustConfig::from_lookup(|name| lookup(name))?;
    let endpoint = match resolve_bridge_override(explicit_bridge, |name| lookup(name))? {
        Some(endpoint) => endpoint,
        None => discover().await?,
    };
    Ok(StartupResolution { endpoint, trust })
}
