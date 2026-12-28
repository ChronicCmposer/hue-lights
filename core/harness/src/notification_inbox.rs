use std::sync::Arc;

use hue_scheduler::{SchedulerClock, SchedulerError, SchedulerNotification, SchedulerStore};

#[derive(Clone)]
pub struct SchedulerInbox {
    store: SchedulerStore,
    clock: Arc<dyn SchedulerClock>,
}

impl SchedulerInbox {
    pub fn new(store: SchedulerStore, clock: Arc<dyn SchedulerClock>) -> Self {
        Self { store, clock }
    }

    pub fn store(&self) -> &SchedulerStore {
        &self.store
    }

    pub fn oldest_pending(&self) -> Result<Option<SchedulerNotification>, SchedulerError> {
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
        Ok(pending.into_iter().next())
    }

    pub fn acknowledge(&self, notification_id: &str) -> Result<(), SchedulerError> {
        let now_ms = self.clock.now_ms();
        self.store.update(|data| {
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
        })
    }
}
