use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::Mutex;
use std::thread::JoinHandle;

use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, BridgeEndpoint, BridgeResource,
    BridgeTrustConfig, EventResource, GroupedLightState, HueClient, HueClientOptions, HueError,
    LightState, MutationResult, ResourceId, ResourceType, SceneCreate, SceneRecall,
    SmartSceneCreate, SmartSceneUpdate,
};

const MAX_PENDING_COMMANDS: usize = 32;

type Job = Box<dyn FnOnce(&HueClient, &tokio::runtime::Runtime) + Send + 'static>;

enum ServiceCommand {
    Job(Job),
    Shutdown,
}

pub struct HueService {
    sender: SyncSender<ServiceCommand>,
    join: Mutex<Option<JoinHandle<()>>>,
}

impl HueService {
    pub fn new(
        endpoint: BridgeEndpoint,
        trust: BridgeTrustConfig,
        options: HueClientOptions,
    ) -> Result<Self, HueError> {
        let client = HueClient::with_options(endpoint, trust, options)?;
        let (sender, receiver) = sync_channel::<ServiceCommand>(MAX_PENDING_COMMANDS);
        let (ready_sender, ready_receiver) = sync_channel::<Result<(), HueError>>(1);
        let join = std::thread::Builder::new()
            .name("hue-service".to_owned())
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
                if ready_sender.send(Ok(())).is_err() {
                    return;
                }
                while let Ok(command) = receiver.recv() {
                    match command {
                        ServiceCommand::Job(job) => {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                || job(&client, &runtime),
                            ));
                        }
                        ServiceCommand::Shutdown => break,
                    }
                }
            })
            .map_err(|error| {
                HueError::config(format!("failed to spawn Hue service thread: {error}"))
            })?;
        match ready_receiver.recv() {
            Ok(Ok(())) => Ok(Self {
                sender,
                join: Mutex::new(Some(join)),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(_) => {
                let _ = join.join();
                Err(HueError::protocol("Hue service thread stopped during startup"))
            }
        }
    }

    fn call<T: Send + 'static>(
        &self,
        job: impl FnOnce(&HueClient, &tokio::runtime::Runtime) -> Result<T, HueError>
            + Send
            + 'static,
    ) -> Result<T, HueError> {
        let (reply_sender, reply_receiver) = sync_channel::<Result<T, HueError>>(1);
        let command = ServiceCommand::Job(Box::new(move |client, runtime| {
            let value = job(client, runtime);
            let _ = reply_sender.send(value);
        }));
        self.sender
            .send(command)
            .map_err(|_| HueError::protocol("Hue service is not running"))?;
        reply_receiver
            .recv()
            .map_err(|_| HueError::protocol("Hue service did not complete the request"))?
    }

    pub fn shutdown(&self) -> Result<(), HueError> {
        let join = {
            let mut guard = self
                .join
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            guard.take()
        };
        let Some(join) = join else {
            return Ok(());
        };
        let _ = self.sender.send(ServiceCommand::Shutdown);
        join.join()
            .map_err(|_| HueError::protocol("Hue service thread panicked"))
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

impl Drop for HueService {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}
