use std::collections::VecDeque;
use std::sync::mpsc::sync_channel;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;

use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, BridgeEndpoint, BridgeResource,
    BridgeTrustConfig, EventResource, GroupCreate, GroupUpdate, GroupedLightState, HueClient,
    HueClientOptions, HueError, LightState, MutationResult, ResourceId, ResourceType, SceneCreate,
    SceneRecall, SmartSceneCreate, SmartSceneUpdate,
};

const DEFAULT_WORKERS: usize = 4;
const MAX_WORKERS: usize = 16;
const MAX_PENDING_COMMANDS: usize = 32;

type Job = Box<dyn FnOnce(&HueClient, &tokio::runtime::Runtime) + Send + 'static>;

struct QueueState {
    jobs: VecDeque<Job>,
    accepting: bool,
}

struct CommandQueue {
    capacity: usize,
    state: Mutex<QueueState>,
    ready: Condvar,
    space: Condvar,
}

impl CommandQueue {
    fn new(capacity: usize) -> Self {
        Self {
            capacity,
            state: Mutex::new(QueueState {
                jobs: VecDeque::new(),
                accepting: true,
            }),
            ready: Condvar::new(),
            space: Condvar::new(),
        }
    }

    fn enqueue(&self, job: Job) -> Result<(), HueError> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while state.accepting && state.jobs.len() >= self.capacity {
            state = self
                .space
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        if !state.accepting {
            return Err(HueError::protocol("Hue service is not running"));
        }
        state.jobs.push_back(job);
        self.ready.notify_one();
        Ok(())
    }

    fn dequeue(&self) -> Option<Job> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        loop {
            if let Some(job) = state.jobs.pop_front() {
                self.space.notify_one();
                return Some(job);
            }
            if !state.accepting {
                return None;
            }
            state = self
                .ready
                .wait(state)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
    }

    fn close(&self) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.accepting = false;
        self.ready.notify_all();
        self.space.notify_all();
    }
}

pub struct HueService {
    queue: Arc<CommandQueue>,
    workers: Mutex<Option<Vec<JoinHandle<()>>>>,
}

impl HueService {
    pub fn new(
        endpoint: BridgeEndpoint,
        trust: BridgeTrustConfig,
        options: HueClientOptions,
    ) -> Result<Self, HueError> {
        Self::with_workers(endpoint, trust, options, DEFAULT_WORKERS)
    }

    fn with_workers(
        endpoint: BridgeEndpoint,
        trust: BridgeTrustConfig,
        options: HueClientOptions,
        workers: usize,
    ) -> Result<Self, HueError> {
        Self::with_limits(endpoint, trust, options, workers, MAX_PENDING_COMMANDS)
    }

    fn with_limits(
        endpoint: BridgeEndpoint,
        trust: BridgeTrustConfig,
        options: HueClientOptions,
        workers: usize,
        capacity: usize,
    ) -> Result<Self, HueError> {
        if workers == 0 || workers > MAX_WORKERS {
            return Err(HueError::config(format!(
                "Hue service worker count must be between 1 and {MAX_WORKERS}"
            )));
        }
        if capacity == 0 {
            return Err(HueError::config(
                "Hue service command queue capacity must be at least 1",
            ));
        }
        let queue = Arc::new(CommandQueue::new(capacity));
        let mut handles = Vec::with_capacity(workers);
        for index in 0..workers {
            match spawn_worker(index, &endpoint, &trust, &options, Arc::clone(&queue)) {
                Ok(handle) => handles.push(handle),
                Err(error) => {
                    queue.close();
                    for handle in handles {
                        let _ = handle.join();
                    }
                    return Err(error);
                }
            }
        }
        Ok(Self {
            queue,
            workers: Mutex::new(Some(handles)),
        })
    }

    fn enqueue(&self, job: Job) -> Result<(), HueError> {
        self.queue.enqueue(job)
    }

    fn call<T: Send + 'static>(
        &self,
        job: impl FnOnce(&HueClient, &tokio::runtime::Runtime) -> Result<T, HueError>
            + Send
            + 'static,
    ) -> Result<T, HueError> {
        let (reply_sender, reply_receiver) = sync_channel::<Result<T, HueError>>(1);
        self.enqueue(Box::new(move |client, runtime| {
            let value = job(client, runtime);
            let _ = reply_sender.send(value);
        }))?;
        reply_receiver
            .recv()
            .map_err(|_| HueError::protocol("Hue service did not complete the request"))?
    }

    pub fn shutdown(&self) -> Result<(), HueError> {
        let handles = {
            let mut guard = self
                .workers
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        let Some(handles) = handles else {
            return Ok(());
        };
        self.queue.close();
        let mut panicked = false;
        for handle in handles {
            if handle.join().is_err() {
                panicked = true;
            }
        }
        if panicked {
            Err(HueError::protocol("Hue service thread panicked"))
        } else {
            Ok(())
        }
    }

    pub fn seed_resources(&self) -> Result<Vec<EventResource>, HueError> {
        self.call(|client, runtime| runtime.block_on(client.all_resources()))
    }

    pub fn fetch_resource(
        &self,
        resource_type: ResourceType,
        id: ResourceId,
    ) -> Result<EventResource, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.get_resource(resource_type, &id))
        })
    }

    pub fn bridge_info(&self) -> Result<BridgeResource, HueError> {
        self.call(|client, runtime| runtime.block_on(client.bridge_info()))
    }

    pub fn bridge_time_ms(&self) -> Result<u64, HueError> {
        self.call(|client, runtime| runtime.block_on(client.bridge_time_ms()))
    }

    pub fn set_light(
        &self,
        id: ResourceId,
        state: LightState,
    ) -> Result<MutationResult<LightState>, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.set_light(&id, &state))
        })
    }

    pub fn set_group(
        &self,
        id: ResourceId,
        state: GroupedLightState,
    ) -> Result<MutationResult<GroupedLightState>, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.set_group(&id, &state))
        })
    }

    pub fn recall_scene(
        &self,
        id: ResourceId,
        recall: SceneRecall,
    ) -> Result<MutationResult<SceneRecall>, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.recall_scene(&id, &recall))
        })
    }

    pub fn create_smart_scene(&self, request: SmartSceneCreate) -> Result<ResourceId, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.create_smart_scene(&request))
        })
    }

    pub fn update_smart_scene(
        &self,
        id: ResourceId,
        request: SmartSceneUpdate,
    ) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.update_smart_scene(&id, &request))
        })
    }

    pub fn delete_smart_scene(&self, id: ResourceId) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.delete_smart_scene(&id))
        })
    }

    pub fn create_behavior_instance(
        &self,
        request: BehaviorInstanceCreate,
    ) -> Result<ResourceId, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.create_behavior_instance(&request))
        })
    }

    pub fn update_behavior_instance(
        &self,
        id: ResourceId,
        request: BehaviorInstanceUpdate,
    ) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.update_behavior_instance(&id, &request))
        })
    }

    pub fn delete_behavior_instance(&self, id: ResourceId) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.delete_behavior_instance(&id))
        })
    }

    pub fn create_room(&self, request: GroupCreate) -> Result<ResourceId, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.create_room(&request))
        })
    }

    pub fn update_room(&self, id: ResourceId, request: GroupUpdate) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.update_room(&id, &request))
        })
    }

    pub fn delete_room(&self, id: ResourceId) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.delete_room(&id))
        })
    }

    pub fn create_zone(&self, request: GroupCreate) -> Result<ResourceId, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.create_zone(&request))
        })
    }

    pub fn update_zone(&self, id: ResourceId, request: GroupUpdate) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.update_zone(&id, &request))
        })
    }

    pub fn delete_zone(&self, id: ResourceId) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.delete_zone(&id))
        })
    }

    pub fn create_scene(&self, request: SceneCreate) -> Result<ResourceId, HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.create_scene(&request))
        })
    }

    pub fn delete_scene(&self, id: ResourceId) -> Result<(), HueError> {
        self.call(move |client, runtime| {
            runtime.block_on(client.delete_scene(&id))
        })
    }
}

fn spawn_worker(
    index: usize,
    endpoint: &BridgeEndpoint,
    trust: &BridgeTrustConfig,
    options: &HueClientOptions,
    queue: Arc<CommandQueue>,
) -> Result<JoinHandle<()>, HueError> {
    let endpoint = endpoint.clone();
    let trust = trust.clone();
    let options = options.clone();
    let (ready_sender, ready_receiver) = sync_channel::<Result<(), HueError>>(1);
    let handle = std::thread::Builder::new()
        .name(format!("hue-service-{index}"))
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            {
                Ok(runtime) => runtime,
                Err(error) => {
                    let _ = ready_sender.send(Err(HueError::config(format!(
                        "failed to build Hue service runtime: {error}"
                    ))));
                    return;
                }
            };
            let client = match HueClient::with_options(endpoint, trust, options) {
                Ok(client) => client,
                Err(error) => {
                    let _ = ready_sender.send(Err(error));
                    return;
                }
            };
            if ready_sender.send(Ok(())).is_err() {
                return;
            }
            while let Some(job) = queue.dequeue() {
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    job(&client, &runtime)
                }));
            }
        })
        .map_err(|error| {
            HueError::config(format!("failed to spawn Hue service thread: {error}"))
        })?;
    match ready_receiver.recv() {
        Ok(Ok(())) => Ok(handle),
        Ok(Err(error)) => {
            let _ = handle.join();
            Err(error)
        }
        Err(_) => {
            let _ = handle.join();
            Err(HueError::protocol("Hue service thread stopped during startup"))
        }
    }
}

#[cfg(test)]
#[path = "../tests/service_test.rs"]
mod service_test;

impl Drop for HueService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
