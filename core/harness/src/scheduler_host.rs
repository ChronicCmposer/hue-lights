use std::sync::Arc;

use hue_scheduler::{
    Baseline, BridgeTime, BridgeTimeSource, HostError, ObservedState, ObservedStateReader,
    ObservedStateRequest, ResolvedTarget, ResolvedTargets, TargetResolver, TargetSpec,
    TrackedTransition, TransitionTracker,
};
use libhue::{HueError, ResourceId, ResourceType};
use serde_json::Value;

use crate::backend::{
    TransitionLedger, capture_scheduler_baseline, read_scheduler_observed_state,
    resolve_scheduler_targets,
};
use crate::service::HueService;
use crate::state::ResourceKey;
use crate::store::Store;

pub(crate) struct SchedulerHost {
    store: Store,
    service: Arc<HueService>,
    transitions: Arc<TransitionLedger>,
}

impl SchedulerHost {
    pub(crate) fn new(
        store: Store,
        service: Arc<HueService>,
        transitions: Arc<TransitionLedger>,
    ) -> Self {
        Self {
            store,
            service,
            transitions,
        }
    }
}

fn host_error(error: HueError) -> HostError {
    HostError::new(error.context().to_owned())
}

impl BridgeTimeSource for SchedulerHost {
    fn bridge_time(&self) -> Result<BridgeTime, HostError> {
        let now_ms = self.service.bridge_time_ms().map_err(host_error)?;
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

impl ObservedStateReader for SchedulerHost {
    fn read_observed_state(&self, light_ids: &[String]) -> Result<ObservedState, HostError> {
        let request = ObservedStateRequest::new(light_ids.to_vec());
        self.read_observed_state_bounded(&request)
    }

    fn read_observed_state_bounded(
        &self,
        request: &ObservedStateRequest,
    ) -> Result<ObservedState, HostError> {
        let lights = read_scheduler_observed_state(
            &self.store,
            &self.service,
            request.light_ids(),
            request.max_age_ms(),
        )
        .map_err(host_error)?;
        Ok(ObservedState::new(lights))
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

impl TransitionTracker for SchedulerHost {
    fn tracked_transition(&self, light_id: &str) -> Result<Option<TrackedTransition>, HostError> {
        let id = ResourceId::parse(light_id).map_err(host_error)?;
        let key = ResourceKey::new(ResourceType::Light.as_str(), id);
        Ok(self
            .transitions
            .tracked(&key, self.store.now())
            .map(|lookup| {
                TrackedTransition::new(
                    lookup.remaining_ms,
                    lookup.expected_state.map(Value::Object),
                )
            }))
    }
}
