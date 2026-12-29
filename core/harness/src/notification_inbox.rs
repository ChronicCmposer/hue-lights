use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use hue_scheduler::{SchedulerClock, SchedulerError, SchedulerNotification, SchedulerStore};

#[derive(Clone)]
pub struct SchedulerInbox {
    store: SchedulerStore,
    clock: Arc<dyn SchedulerClock>,
    injected: Arc<Mutex<HashSet<String>>>,
}

impl SchedulerInbox {
    pub fn new(store: SchedulerStore, clock: Arc<dyn SchedulerClock>) -> Self {
        Self {
            store,
            clock,
            injected: Arc::new(Mutex::new(HashSet::new())),
        }
    }

    pub fn store(&self) -> &SchedulerStore {
        &self.store
    }

    pub fn pending_batch(&self) -> Result<Vec<SchedulerNotification>, SchedulerError> {
        let data = self.store.load()?;
        let mut pending: Vec<SchedulerNotification> = data
            .notifications()
            .iter()
            .filter(|notification| !notification.is_delivered())
            .cloned()
            .collect();
        pending.sort_by(|left, right| {
            left.created_at_ms()
                .cmp(&right.created_at_ms())
                .then_with(|| left.notification_id().cmp(right.notification_id()))
        });
        Ok(pending)
    }

    pub fn next_pending(&self) -> Result<Option<SchedulerNotification>, SchedulerError> {
        let pending = self.pending_batch()?;
        let mut injected = self
            .injected
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let Some(next) = pending
            .into_iter()
            .find(|notification| !injected.contains(notification.notification_id()))
        else {
            return Ok(None);
        };
        injected.insert(next.notification_id().to_owned());
        Ok(Some(next))
    }

    pub fn clear_injected(&self) {
        self.injected
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clear();
    }

    pub fn acknowledge(&self, notification_id: &str) -> Result<(), SchedulerError> {
        let now_ms = self.clock.now_ms();
        let result = self.store.update(|data| {
            let Some(notification) = data
                .notifications()
                .iter()
                .find(|notification| notification.notification_id() == notification_id)
            else {
                return Err(SchedulerError::Validation(format!(
                    "notification {notification_id} was not found"
                )));
            };
            let delivered_at_ms = now_ms.max(notification.created_at_ms());
            data.deliver_notification(notification_id, delivered_at_ms)
                .map(|_| ())
        });
        if result.is_ok() {
            self.injected
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(notification_id);
        }
        result
    }
}
