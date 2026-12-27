use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::SystemTime;

use crate::actions::StoreAction;
use crate::effects::{Effect, StoreEffects};
use crate::reducer::{Transition, reduce};
use crate::state::StoreState;
use crate::state_log::{
    Clock, StateLogError, StateUpdateLogger, StateUpdateRecord, SystemClock, format_timestamp,
};

struct StoreInner {
    state: RwLock<StoreState>,
    effects: Option<Arc<dyn StoreEffects>>,
    logger: Option<Arc<dyn StateUpdateLogger>>,
    clock: Arc<dyn Clock>,
    next_sequence: AtomicU64,
    dispatch_gate: Mutex<()>,
}

#[derive(Clone)]
pub struct Store {
    inner: Arc<StoreInner>,
}

impl Store {
    pub fn new() -> Self {
        Self::assemble(None, None, Arc::new(SystemClock))
    }

    pub fn with_effects(effects: Arc<dyn StoreEffects>) -> Self {
        Self::assemble(Some(effects), None, Arc::new(SystemClock))
    }

    pub fn with_logger(logger: Arc<dyn StateUpdateLogger>) -> Self {
        Self::assemble(None, Some(logger), Arc::new(SystemClock))
    }

    pub fn with_logger_and_clock(
        logger: Arc<dyn StateUpdateLogger>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::assemble(None, Some(logger), clock)
    }

    pub fn with_effects_and_logger(
        effects: Arc<dyn StoreEffects>,
        logger: Arc<dyn StateUpdateLogger>,
    ) -> Self {
        Self::assemble(Some(effects), Some(logger), Arc::new(SystemClock))
    }

    pub fn with_effects_and_optional_logger(
        effects: Arc<dyn StoreEffects>,
        logger: Option<Arc<dyn StateUpdateLogger>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self::assemble(Some(effects), logger, clock)
    }

    fn assemble(
        effects: Option<Arc<dyn StoreEffects>>,
        logger: Option<Arc<dyn StateUpdateLogger>>,
        clock: Arc<dyn Clock>,
    ) -> Self {
        Self {
            inner: Arc::new(StoreInner {
                state: RwLock::new(StoreState::default()),
                effects,
                logger,
                clock,
                next_sequence: AtomicU64::new(0),
                dispatch_gate: Mutex::new(()),
            }),
        }
    }

    pub fn dispatch(&self, action: StoreAction) -> Result<(), StateLogError> {
        let gate = self
            .inner
            .dispatch_gate
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let action_for_log = if self.inner.logger.is_some() {
            Some(action.clone())
        } else {
            None
        };
        let timestamp = format_timestamp(self.inner.clock.now());
        let effects;
        let log_result;
        {
            let mut guard = self
                .inner
                .state
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            let before = if self.inner.logger.is_some() {
                Some(guard.clone())
            } else {
                None
            };
            let Transition {
                state: after,
                effects: transition_effects,
            } = reduce(&guard, action, &timestamp);
            let changed = before.as_ref().is_some_and(|before| before != &after);
            let after_for_log = before.as_ref().map(|_| after.clone());
            *guard = after;
            drop(guard);
            log_result = match (
                &self.inner.logger,
                action_for_log,
                before,
                after_for_log,
            ) {
                (Some(logger), Some(action), Some(before), Some(after)) => {
                    let sequence = self
                        .inner
                        .next_sequence
                        .fetch_add(1, Ordering::SeqCst)
                        + 1;
                    let record = StateUpdateRecord::new(
                        sequence,
                        timestamp,
                        action,
                        changed,
                        transition_effects.clone(),
                        before,
                        after,
                    );
                    logger.log(&record)
                }
                _ => Ok(()),
            };
            effects = transition_effects;
        }
        drop(gate);
        if let Some(handler) = &self.inner.effects {
            for effect in effects {
                match effect {
                    Effect::LoadSeed { generation } => handler.load_seed(self, generation),
                    Effect::FetchResource { key } => handler.fetch_resource(self, key),
                }
            }
        }
        log_result
    }

    pub fn state(&self) -> StoreState {
        self.inner
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    pub fn select<T>(&self, selector: impl FnOnce(&StoreState) -> T) -> T {
        let guard = self
            .inner
            .state
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        selector(&guard)
    }

    pub(crate) fn now(&self) -> SystemTime {
        self.inner.clock.now()
    }

    pub(crate) fn now_timestamp(&self) -> String {
        format_timestamp(self.now())
    }
}

impl Default for Store {
    fn default() -> Self {
        Self::new()
    }
}
