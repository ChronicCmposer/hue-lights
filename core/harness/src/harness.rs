use std::sync::Arc;
use std::thread;
use std::time::Duration;

use hue_scheduler::{
    BridgeTimeSource, EngineHost, ObservedStateReader, ScheduledWriteExecutor, SchedulerClock,
    SchedulerControl, SchedulerEngine, SchedulerOwnerLock, SchedulerSleeper, SchedulerStore,
    TargetResolver, TransitionTracker,
};
use hue_tools::HueBackend;
use libhue::{BridgeEndpoint, BridgeTrustConfig, HueClient, HueClientOptions, HueError, RetryPolicy};

use crate::actions::StoreAction;
use crate::backend::{
    ConfirmationSleeper, DEFAULT_WRITE_CONFIRMATION_TIMEOUT, HueEffects, HueStoreBackend,
    TransitionLedger, map_state_log_error,
};
use crate::listener::SseListenerHandle;
use crate::notification_inbox::SchedulerInbox;
use crate::service::HueService;
use crate::state::SeedStatus;
use crate::scheduler_host::SchedulerHost;
use crate::scheduler_worker::{
    SchedulerWorker, SystemSchedulerClock, ThreadSchedulerSleeper,
};
use crate::state_log::{Clock, StateUpdateLogger, SystemClock};
use crate::store::Store;
use crate::tool_metrics::{
    CallMetricsState, ToolExecutor, ToolMetricsLogger, ToolMetricsWarning,
    default_tool_metrics_warning,
};

pub struct HarnessOptions {
    endpoint: BridgeEndpoint,
    trust: BridgeTrustConfig,
    client_options: HueClientOptions,
    reconnect: RetryPolicy,
    logger: Option<Arc<dyn StateUpdateLogger>>,
    clock: Arc<dyn Clock>,
    write_confirmation_timeout: Duration,
    confirmation_sleeper: ConfirmationSleeper,
    metrics_logger: Option<Arc<dyn ToolMetricsLogger>>,
    metrics_warning: ToolMetricsWarning,
    scheduler_store: Option<SchedulerStore>,
    scheduler_clock: Arc<dyn SchedulerClock>,
    scheduler_sleeper: Option<Arc<dyn SchedulerSleeper>>,
    scheduler_executor: Option<Arc<dyn ScheduledWriteExecutor>>,
}

impl HarnessOptions {
    pub fn new(endpoint: BridgeEndpoint, trust: BridgeTrustConfig) -> Self {
        Self {
            endpoint,
            trust,
            client_options: HueClientOptions::default(),
            reconnect: RetryPolicy::default(),
            logger: None,
            clock: Arc::new(SystemClock),
            write_confirmation_timeout: DEFAULT_WRITE_CONFIRMATION_TIMEOUT,
            confirmation_sleeper: Arc::new(thread::sleep),
            metrics_logger: None,
            metrics_warning: default_tool_metrics_warning(),
            scheduler_store: None,
            scheduler_clock: Arc::new(SystemSchedulerClock),
            scheduler_sleeper: None,
            scheduler_executor: None,
        }
    }

    pub fn with_tool_metrics(
        mut self,
        logger: Arc<dyn ToolMetricsLogger>,
        warning: ToolMetricsWarning,
    ) -> Self {
        self.metrics_logger = Some(logger);
        self.metrics_warning = warning;
        self
    }

    pub fn with_client_options(mut self, client_options: HueClientOptions) -> Self {
        self.client_options = client_options;
        self
    }

    pub fn with_reconnect(mut self, reconnect: RetryPolicy) -> Self {
        self.reconnect = reconnect;
        self
    }

    pub fn with_logger(mut self, logger: Arc<dyn StateUpdateLogger>) -> Self {
        self.logger = Some(logger);
        self
    }

    pub fn with_clock(mut self, clock: Arc<dyn Clock>) -> Self {
        self.clock = clock;
        self
    }

    pub fn with_write_confirmation_timeout(mut self, timeout: Duration) -> Self {
        self.write_confirmation_timeout = timeout;
        self
    }

    pub fn with_confirmation_sleeper(mut self, sleeper: ConfirmationSleeper) -> Self {
        self.confirmation_sleeper = sleeper;
        self
    }

    pub fn with_scheduler_store(mut self, scheduler_store: SchedulerStore) -> Self {
        self.scheduler_store = Some(scheduler_store);
        self
    }

    pub fn with_scheduler_clock(mut self, clock: Arc<dyn SchedulerClock>) -> Self {
        self.scheduler_clock = clock;
        self
    }

    pub fn with_scheduler_sleeper(mut self, sleeper: Arc<dyn SchedulerSleeper>) -> Self {
        self.scheduler_sleeper = Some(sleeper);
        self
    }

    pub fn with_scheduler_executor(
        mut self,
        executor: Arc<dyn ScheduledWriteExecutor>,
    ) -> Self {
        self.scheduler_executor = Some(executor);
        self
    }
}

pub struct Harness {
    store: Store,
    service: Arc<HueService>,
    backend: Arc<HueStoreBackend>,
    listener: Option<SseListenerHandle>,
    executor: ToolExecutor,
    scheduler_worker: Option<SchedulerWorker>,
    scheduler_owner_lock: Option<SchedulerOwnerLock>,
    scheduler_inbox: Option<SchedulerInbox>,
}

impl Harness {
    pub fn start(options: HarnessOptions) -> Result<Self, HueError> {
        let service = Arc::new(HueService::new(
            options.endpoint.clone(),
            options.trust.clone(),
            options.client_options.clone(),
        )?);
        let scheduler_owner_lock = match options.scheduler_store.as_ref() {
            Some(store) => match store.acquire_owner_lock() {
                Ok(lock) => Some(lock),
                Err(error) => {
                    let _ = service.shutdown();
                    return Err(HueError::config(format!(
                        "scheduler owner lock failed: {error}"
                    )));
                }
            },
            None => None,
        };
        let effects = Arc::new(HueEffects::new(service.clone()));
        let call_metrics = Arc::new(CallMetricsState::default());
        let store = Store::with_effects_and_optional_logger(
            effects,
            options.logger,
            options.clock.clone(),
        );
        let seed_result = (|| -> Result<(), HueError> {
            store.start_session().map_err(map_state_log_error)?;
            store
                .dispatch(StoreAction::SeedStarted)
                .map_err(map_state_log_error)?;
            match store.state().seed_status() {
                SeedStatus::Ready => Ok(()),
                SeedStatus::Failed(error) => Err(error.clone()),
                _ => Err(HueError::protocol("startup seed did not complete")),
            }
        })();
        if let Err(error) = seed_result {
            let _ = service.shutdown();
            return Err(error);
        }
        let listener_client = match HueClient::with_options(
            options.endpoint,
            options.trust,
            options.client_options,
        ) {
            Ok(client) => client,
            Err(error) => {
                let _ = service.shutdown();
                return Err(error);
            }
        };
        let listener = match SseListenerHandle::spawn(
            store.clone(),
            listener_client,
            options.reconnect,
        ) {
            Ok(listener) => listener,
            Err(error) => {
                let _ = service.shutdown();
                return Err(error);
            }
        };
        let transitions = Arc::new(TransitionLedger::new());
        let scheduler_host = options.scheduler_store.as_ref().map(|_| {
            Arc::new(SchedulerHost::new(
                store.clone(),
                service.clone(),
                transitions.clone(),
            ))
        });
        let scheduler = match (&options.scheduler_store, &scheduler_host) {
            (Some(scheduler_store), Some(host)) => {
                let bridge_time: Arc<dyn BridgeTimeSource> = host.clone();
                let target_resolver: Arc<dyn TargetResolver> = host.clone();
                let transition_tracker: Arc<dyn TransitionTracker> = host.clone();
                Some(Arc::new(SchedulerControl::new(
                    scheduler_store.clone(),
                    bridge_time,
                    target_resolver,
                    transition_tracker,
                )))
            }
            _ => None,
        };
        let backend = Arc::new(HueStoreBackend::new(
            store.clone(),
            service.clone(),
            options.write_confirmation_timeout,
            options.confirmation_sleeper,
            call_metrics.clone(),
            scheduler,
            transitions,
        ));
        let scheduler_worker = match (&options.scheduler_store, &scheduler_host) {
            (Some(scheduler_store), Some(host)) => {
                let resolver: Arc<dyn TargetResolver> = host.clone();
                let observed: Arc<dyn ObservedStateReader> = host.clone();
                let write_executor: Arc<dyn ScheduledWriteExecutor> =
                    match options.scheduler_executor.clone() {
                        Some(executor) => executor,
                        None => backend.clone(),
                    };
                let clock = options.scheduler_clock.clone();
                let sleeper: Arc<dyn SchedulerSleeper> =
                    options.scheduler_sleeper.clone().unwrap_or_else(|| {
                        Arc::new(ThreadSchedulerSleeper::new(scheduler_store.clone()))
                    });
                let engine_host = EngineHost::new(
                    resolver,
                    observed,
                    write_executor,
                    clock,
                    sleeper.clone(),
                );
                let engine = SchedulerEngine::new(scheduler_store.clone(), engine_host);
                if let Err(error) = engine.recover() {
                    let _ = listener.shutdown();
                    let _ = service.shutdown();
                    return Err(HueError::config(format!(
                        "scheduler recovery failed: {error}"
                    )));
                }
                match SchedulerWorker::start(engine, sleeper) {
                    Ok(worker) => Some(worker),
                    Err(error) => {
                        let _ = listener.shutdown();
                        let _ = service.shutdown();
                        return Err(error);
                    }
                }
            }
            _ => None,
        };
        let scheduler_inbox = options.scheduler_store.clone().map(|store| {
            SchedulerInbox::new(store, options.scheduler_clock.clone())
        });
        let executor = ToolExecutor::new(
            backend.clone(),
            call_metrics,
            options.clock,
            options.metrics_logger,
            options.metrics_warning,
        );
        Ok(Self {
            store,
            service,
            backend,
            listener: Some(listener),
            executor,
            scheduler_worker,
            scheduler_owner_lock,
            scheduler_inbox,
        })
    }

    pub fn scheduler_inbox(&self) -> Option<SchedulerInbox> {
        self.scheduler_inbox.clone()
    }

    pub fn store(&self) -> &Store {
        &self.store
    }

    pub fn backend(&self) -> Arc<dyn HueBackend> {
        self.backend.clone()
    }

    pub fn tool_executor(&self) -> ToolExecutor {
        self.executor.clone()
    }

    pub fn shutdown(mut self) -> Result<(), HueError> {
        let worker_result = match self.scheduler_worker.take() {
            Some(mut worker) => worker.shutdown(),
            None => Ok(()),
        };
        let owner_lock = self.scheduler_owner_lock.take();
        let listener_result = match self.listener.take() {
            Some(listener) => listener.shutdown(),
            None => Ok(()),
        };
        let service_result = self.service.shutdown();
        drop(owner_lock);
        worker_result?;
        listener_result?;
        service_result?;
        Ok(())
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if let Some(mut worker) = self.scheduler_worker.take() {
            let _ = worker.shutdown();
        }
        let _ = self.scheduler_owner_lock.take();
        if let Some(listener) = self.listener.take() {
            let _ = listener.shutdown();
        }
        let _ = self.service.shutdown();
    }
}
