use std::sync::Arc;
use std::time::UNIX_EPOCH;

use hue_scheduler::{
    Baseline, BridgeTime, BridgeTimeSource, HostError, ResolvedTarget, ResolvedTargets,
    TargetResolver, TargetSpec,
};
use libhue::HueError;

use crate::backend::{capture_scheduler_baseline, resolve_scheduler_targets};
use crate::service::HueService;
use crate::store::Store;

pub(crate) struct SchedulerHost {
    store: Store,
    service: Arc<HueService>,
}

impl SchedulerHost {
    pub(crate) fn new(store: Store, service: Arc<HueService>) -> Self {
        Self { store, service }
    }
}

fn host_error(error: HueError) -> HostError {
    HostError::new(error.context().to_owned())
}

impl BridgeTimeSource for SchedulerHost {
    fn bridge_time(&self) -> Result<BridgeTime, HostError> {
        let now = self.store.now();
        let now_ms = u64::try_from(now.duration_since(UNIX_EPOCH).unwrap_or_default().as_millis())
            .unwrap_or(u64::MAX);
        let bridge = match self.store.select(|state| state.bridge_info().ok()) {
            Some(bridge) => bridge,
            None => self.service.bridge_info().map_err(host_error)?,
        };
        let time_zone = bridge
            .time_zone()
            .map(|zone| zone.time_zone().to_owned())
            .ok_or_else(|| HostError::new("bridge time zone is unavailable"))?;
        Ok(BridgeTime::new(now_ms, time_zone))
    }
}

impl TargetResolver for SchedulerHost {
    fn resolve_targets(&self, targets: &[TargetSpec]) -> Result<ResolvedTargets, HostError> {
        let resolved = resolve_scheduler_targets(&self.store, &self.service, targets)
            .map_err(host_error)?;
        Ok(ResolvedTargets::new(
            resolved
                .into_iter()
                .map(|(target, light_ids)| ResolvedTarget::new(target, light_ids))
                .collect(),
        ))
    }

    fn capture_baseline(&self, light_ids: &[String]) -> Result<Baseline, HostError> {
        let lights = capture_scheduler_baseline(&self.store, &self.service, light_ids)
            .map_err(host_error)?;
        Baseline::new(lights).map_err(|error| HostError::new(error.to_string()))
    }
}
