use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use hue_scheduler::{SchedulerClock, SchedulerEngine, SchedulerSleeper};
use libhue::HueError;

const MAX_IDLE_SLEEP_SLICE_MS: u64 = 100;
const IDLE_POLL_INTERVAL_MS: u64 = 200;

pub(crate) struct SystemSchedulerClock;

impl SchedulerClock for SystemSchedulerClock {
    fn now_ms(&self) -> u64 {
        let duration = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
    }
}

pub(crate) struct ThreadSchedulerSleeper;

impl SchedulerSleeper for ThreadSchedulerSleeper {
    fn sleep(&self, duration: Duration) {
        thread::sleep(duration);
    }
}

pub(crate) struct SchedulerWorker {
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl SchedulerWorker {
    pub(crate) fn start(
        engine: SchedulerEngine,
        sleeper: Arc<dyn SchedulerSleeper>,
    ) -> Result<Self, HueError> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let join = thread::Builder::new()
            .name("hue-scheduler".to_owned())
            .spawn(move || run_worker(engine, sleeper, stop_thread))
            .map_err(|error| {
                HueError::config(format!("failed to spawn scheduler worker: {error}"))
            })?;
        Ok(Self {
            stop,
            join: Some(join),
        })
    }

    pub(crate) fn shutdown(&mut self) -> Result<(), HueError> {
        self.stop.store(true, Ordering::SeqCst);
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

fn run_worker(engine: SchedulerEngine, sleeper: Arc<dyn SchedulerSleeper>, stop: Arc<AtomicBool>) {
    while !stop.load(Ordering::SeqCst) {
        match engine.readiness() {
            Ok(readiness) => {
                if readiness.is_due() {
                    match engine.run_due_jobs() {
                        Ok(reports) if !reports.is_empty() => continue,
                        Ok(_) => sleep_slice(&sleeper, Duration::from_millis(1)),
                        Err(_) => sleep_slice(&sleeper, Duration::from_millis(IDLE_POLL_INTERVAL_MS)),
                    }
                    continue;
                }
                let wait_ms = readiness
                    .wait_ms()
                    .unwrap_or(IDLE_POLL_INTERVAL_MS)
                    .min(MAX_IDLE_SLEEP_SLICE_MS)
                    .max(1);
                sleep_slice(&sleeper, Duration::from_millis(wait_ms));
            }
            Err(_) => sleep_slice(&sleeper, Duration::from_millis(IDLE_POLL_INTERVAL_MS)),
        }
    }
}

fn sleep_slice(sleeper: &Arc<dyn SchedulerSleeper>, duration: Duration) {
    sleeper.sleep(duration);
}
