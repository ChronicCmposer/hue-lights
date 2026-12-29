use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hue_scheduler::{SchedulerClock, SchedulerEngine, SchedulerSleeper, SchedulerStore};
use libhue::HueError;

const RETRY_WAIT_MS: u64 = 200;

pub(crate) struct SystemSchedulerClock;

impl SchedulerClock for SystemSchedulerClock {
    fn now_ms(&self) -> u64 {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    }
}

pub(crate) struct ThreadSchedulerSleeper {
    store: SchedulerStore,
}

impl ThreadSchedulerSleeper {
    pub(crate) fn new(store: SchedulerStore) -> Self {
        Self { store }
    }
}

impl SchedulerSleeper for ThreadSchedulerSleeper {
    fn sleep(&self, duration: Duration) {
        let seen = self.store.armed_wait();
        self.store.wait_for_wake(seen, Some(duration));
    }
}

pub(crate) struct SchedulerWorker {
    stop: Arc<AtomicBool>,
    store: SchedulerStore,
    join: Option<JoinHandle<()>>,
}

impl SchedulerWorker {
    pub(crate) fn start(
        engine: SchedulerEngine,
        sleeper: Arc<dyn SchedulerSleeper>,
    ) -> Result<Self, HueError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let store = engine.store().clone();
        let store_thread = store.clone();
        let join = thread::Builder::new()
            .name("hue-scheduler".to_owned())
            .spawn(move || run_worker(engine, store_thread, sleeper, stop_thread))
            .map_err(|error| {
                HueError::config(format!("failed to spawn scheduler worker: {error}"))
            })?;
        Ok(Self {
            stop,
            store,
            join: Some(join),
        })
    }

    pub(crate) fn shutdown(&mut self) -> Result<(), HueError> {
        self.stop.store(true, Ordering::SeqCst);
        self.store.notify_wake();
        let Some(join) = self.join.take() else {
            return Ok(());
        };
        join.join()
            .map_err(|_| HueError::protocol("scheduler worker thread panicked"))
    }
}

impl Drop for SchedulerWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn run_worker(
    engine: SchedulerEngine,
    store: SchedulerStore,
    sleeper: Arc<dyn SchedulerSleeper>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::SeqCst) {
        let seen = store.wake_generation();
        match engine.readiness() {
            Ok(readiness) => {
                if readiness.is_due() {
                    match engine.run_due_jobs() {
                        Ok(reports) if !reports.is_empty() => continue,
                        Ok(_) => sleep_slice(&store, &sleeper, seen, Duration::from_millis(RETRY_WAIT_MS)),
                        Err(_) => sleep_slice(&store, &sleeper, seen, Duration::from_millis(RETRY_WAIT_MS)),
                    }
                    continue;
                }
                match readiness.wait_ms() {
                    Some(wait_ms) => {
                        sleep_slice(&store, &sleeper, seen, Duration::from_millis(wait_ms));
                    }
                    None => {
                        store.wait_for_wake(seen, None);
                    }
                }
            }
            Err(_) => sleep_slice(&store, &sleeper, seen, Duration::from_millis(RETRY_WAIT_MS)),
        }
    }
}

fn sleep_slice(
    store: &SchedulerStore,
    sleeper: &Arc<dyn SchedulerSleeper>,
    seen: u64,
    duration: Duration,
) {
    store.arm_wait(seen);
    sleeper.sleep(duration);
}

#[cfg(test)]
#[path = "../tests/scheduler_worker_test.rs"]
mod scheduler_worker_test;
