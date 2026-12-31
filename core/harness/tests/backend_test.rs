use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hue_harness_core::{
    Clock, FileToolMetricsLogger, FixedClock, Harness, HarnessOptions, ListenerStatus,
    MemoryToolMetricsLogger, ResourceKey, SeedStatus, ToolMetricsError, ToolMetricsLogger,
    ToolMetricsRecord,
};
use hue_scheduler::{
    CancelScheduledRequest, ControlError, CreateScheduledRequest, ListScheduledRequest,
    ScheduledJobView, SchedulerClock, SchedulerSleeper, SchedulerStore,
    TargetKind as SchedulerTargetKind, TargetResultStatus, TargetSpec, TargetWriteSpec,
    TerminalStatus, TriggerSelection, WriteSpec, notification_id_for_job,
};
use hue_tools::{
    BrightnessAdjustment, GET_LIGHT_TOOL, GroupCreateRequest, GroupMemberKind,
    GroupMemberSelector, GroupMembershipTarget, GroupSelector, HUE_ADJUST_TOOL, HUE_SET_TOOL,
    HueReadSource,
    LIST_LIGHTS_TOOL, RECALL_SCENE_TOOL, SET_LIGHT_TOOL, TargetKind, TargetSelector, TargetState,
    TargetWrite, Verification, WritePath, WriteReason, WriteStatus, execute_tool,
};
use libhue::state::{
    AlertAction, AlertState, ColorState, DeltaAction, DimmingDelta, DimmingState, DynamicsState,
    Effect, EffectsState, GradientPoint, GradientState, RecallAction, Signal, SignalingState,
    XyColor,
};
use libhue::{
    BehaviorInstanceCreate, BehaviorInstanceUpdate, BridgeEndpoint, BridgeTrustConfig,
    DiagnosticResourceType, ErrorCategory, GroupKind, GroupMetadataInput, GroupUpdate,
    GroupedLightState, HueClientOptions, HttpTimeouts, LightState, ResourceId, ResourceType,
    RetryPolicy, RoomArchetype, SceneCreate, SceneRecall, SmartSceneCreate, SmartSceneUpdate,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn trust_config() -> BridgeTrustConfig {
    BridgeTrustConfig::from_strings(&cert_fingerprint(SERVER_CERT_DER), APP_KEY).expect("trust")
}

fn client_options() -> HueClientOptions {
    HueClientOptions::new(
        HttpTimeouts::new(
            Duration::from_millis(800),
            Duration::from_secs(2),
            Duration::from_secs(4),
        )
        .expect("timeouts"),
        RetryPolicy::new(1, Duration::ZERO, Duration::ZERO).expect("retry"),
    )
}

fn reconnect_policy() -> RetryPolicy {
    RetryPolicy::new(8, Duration::from_millis(120), Duration::from_millis(240)).expect("reconnect")
}

#[allow(deprecated)]
fn server_acceptor() -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certificate = CertificateDer::from(SERVER_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(SERVER_KEY_PKCS8_DER.to_vec()));
    let mut config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("server certificate");
    config.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsAcceptor::from(Arc::new(config))
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
    body: String,
}

#[derive(Clone)]
enum StreamMessage {
    Data(String),
    Close,
}

struct BridgeState {
    resources: Mutex<Vec<Value>>,
    requests: Mutex<Vec<RecordedRequest>>,
    fail_seeds: AtomicUsize,
    fail_puts: AtomicUsize,
    advisory_puts: AtomicUsize,
    stream_connects: AtomicUsize,
    active_streams: AtomicUsize,
    recall_resources: Mutex<Option<Vec<Value>>>,
    events: tokio::sync::broadcast::Sender<StreamMessage>,
    response_delay_ms: AtomicU64,
}

impl BridgeState {
    fn new(resources: Vec<Value>) -> Self {
        let (events, _) = tokio::sync::broadcast::channel(64);
        Self {
            resources: Mutex::new(resources),
            requests: Mutex::new(Vec::new()),
            fail_seeds: AtomicUsize::new(0),
            fail_puts: AtomicUsize::new(0),
            advisory_puts: AtomicUsize::new(0),
            stream_connects: AtomicUsize::new(0),
            active_streams: AtomicUsize::new(0),
            recall_resources: Mutex::new(None),
            events,
            response_delay_ms: AtomicU64::new(0),
        }
    }

    fn set_response_delay_ms(&self, delay_ms: u64) {
        self.response_delay_ms.store(delay_ms, Ordering::SeqCst);
    }

    fn set_recall_resources(&self, resources: Vec<Value>) {
        *self
            .recall_resources
            .lock()
            .expect("recall resources lock") = Some(resources);
    }

    fn set_resources(&self, resources: Vec<Value>) {
        *self.resources.lock().expect("resources lock") = resources;
    }

    fn add_resource(&self, resource: Value) {
        let mut resources = self.resources.lock().expect("resources lock");
        let id = resource.get("id").and_then(Value::as_str).map(str::to_owned);
        let kind = resource
            .get("type")
            .and_then(Value::as_str)
            .map(str::to_owned);
        resources.retain(|existing| {
            !(existing.get("id").and_then(Value::as_str) == id.as_deref()
                && existing.get("type").and_then(Value::as_str) == kind.as_deref())
        });
        resources.push(resource);
    }

    fn remove_resource(&self, kind: &str, id: &str) {
        let mut resources = self.resources.lock().expect("resources lock");
        resources.retain(|existing| {
            !(existing.get("id").and_then(Value::as_str) == Some(id)
                && existing.get("type").and_then(Value::as_str) == Some(kind))
        });
    }

    fn fail_next_seeds(&self, count: usize) {
        self.fail_seeds.store(count, Ordering::SeqCst);
    }

    fn fail_next_puts(&self, count: usize) {
        self.fail_puts.store(count, Ordering::SeqCst);
    }

    fn advisory_next_puts(&self, count: usize) {
        self.advisory_puts.store(count, Ordering::SeqCst);
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn count_requests(&self, method: &str, target: &str) -> usize {
        self.requests()
            .iter()
            .filter(|request| request.method == method && request.target == target)
            .count()
    }

    fn emit_event(&self, operation: &str, event_id: &str, resources: Vec<Value>) {
        let payload = serde_json::to_string(&json!([{
            "id": event_id,
            "creationtime": "2026-12-27T00:00:00Z",
            "type": operation,
            "data": resources
        }]))
        .expect("payload");
        let _ = self.events.send(StreamMessage::Data(format!(
            "id: {event_id}\ndata: {payload}\n\n"
        )));
    }

    fn emit_update(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("update", event_id, resources);
    }

    fn emit_add(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("add", event_id, resources);
    }

    fn emit_delete(&self, event_id: &str, resources: Vec<Value>) {
        self.emit_event("delete", event_id, resources);
    }

    fn close_streams(&self) {
        let _ = self.events.send(StreamMessage::Close);
    }

    fn active_streams(&self) -> usize {
        self.active_streams.load(Ordering::SeqCst)
    }

    fn stream_connects(&self) -> usize {
        self.stream_connects.load(Ordering::SeqCst)
    }

    fn envelope(data: Vec<Value>) -> String {
        json!({"errors": [], "data": data}).to_string()
    }

    fn resource_by_type_and_id(&self, kind: &str, id: &str) -> Option<Value> {
        self.resources
            .lock()
            .expect("resources lock")
            .iter()
            .find(|resource| {
                resource.get("type").and_then(Value::as_str) == Some(kind)
                    && resource.get("id").and_then(Value::as_str) == Some(id)
            })
            .cloned()
    }
}

struct TestBridge {
    endpoint: BridgeEndpoint,
    state: Arc<BridgeState>,
    stop: Option<Arc<std::sync::atomic::AtomicBool>>,
    join: Option<JoinHandle<()>>,
}

impl TestBridge {
    fn start(resources: Vec<Value>) -> Self {
        let state = Arc::new(BridgeState::new(resources));
        let state_for_thread = state.clone();
        let (address_sender, address_receiver) = mpsc::channel();
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let join = std::thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("server runtime");
            runtime.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
                let address = listener.local_addr().expect("local address");
                address_sender.send(address).expect("send address");
                let acceptor = server_acceptor();
                loop {
                    if stop_for_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match tokio::time::timeout(
                        Duration::from_millis(20),
                        listener.accept(),
                    )
                    .await
                    {
                        Ok(Ok((socket, _))) => {
                            let acceptor = acceptor.clone();
                            let state = state_for_thread.clone();
                            tokio::spawn(async move {
                                let _ = serve_connection(socket, acceptor, state).await;
                            });
                        }
                        Ok(Err(_)) => break,
                        Err(_) => continue,
                    }
                }
            });
        });
        let address = address_receiver.recv().expect("server address");
        let endpoint =
            BridgeEndpoint::parse(&format!("127.0.0.1:{}", address.port())).expect("endpoint");
        Self {
            endpoint,
            state,
            stop: Some(stop),
            join: Some(join),
        }
    }

    fn harness(&self) -> Harness {
        self.harness_with(Duration::from_millis(1000), reconnect_policy())
    }

    fn harness_with(&self, timeout: Duration, reconnect: RetryPolicy) -> Harness {
        Harness::start(
            HarnessOptions::new(self.endpoint.clone(), trust_config())
                .with_client_options(client_options())
                .with_reconnect(reconnect)
                .with_write_confirmation_timeout(timeout),
        )
        .expect("harness start")
    }

    fn harness_with_clock(&self, clock: Arc<dyn Clock>) -> Harness {
        Harness::start(
            HarnessOptions::new(self.endpoint.clone(), trust_config())
                .with_client_options(client_options())
                .with_reconnect(reconnect_policy())
                .with_clock(clock),
        )
        .expect("harness start")
    }

    fn harness_with_scheduler(&self, scheduler_store: SchedulerStore) -> Harness {
        Harness::start(
            HarnessOptions::new(self.endpoint.clone(), trust_config())
                .with_client_options(client_options())
                .with_reconnect(reconnect_policy())
                .with_write_confirmation_timeout(Duration::from_millis(1000))
                .with_scheduler_store(scheduler_store)
                .with_scheduler_clock(Arc::new(FixedSchedulerClock {
                    now_ms: SCHEDULER_TEST_BRIDGE_MS,
                })),
        )
        .expect("harness start")
    }

    fn harness_with_metrics(
        &self,
        clock: Arc<dyn Clock>,
        logger: Arc<dyn ToolMetricsLogger>,
        warning: Arc<dyn Fn(&str) + Send + Sync>,
    ) -> Harness {
        Harness::start(
            HarnessOptions::new(self.endpoint.clone(), trust_config())
                .with_client_options(client_options())
                .with_reconnect(reconnect_policy())
                .with_clock(clock)
                .with_tool_metrics(logger, warning),
        )
        .expect("harness start")
    }

    fn stop(mut self) {
        if let Some(stop) = self.stop.take() {
            stop.store(true, Ordering::SeqCst);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        400 => "Bad Request",
        401 => "Unauthorized",
        404 => "Not Found",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

fn merge_json_value(target: &mut Value, patch: &Value) {
    match (target, patch) {
        (Value::Object(target), Value::Object(patch)) => {
            for (name, value) in patch {
                match target.get_mut(name) {
                    Some(existing) => merge_json_value(existing, value),
                    None => {
                        target.insert(name.clone(), value.clone());
                    }
                }
            }
        }
        (target, patch) => {
            *target = patch.clone();
        }
    }
}

async fn serve_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    state: Arc<BridgeState>,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    let header_end = loop {
        if let Some(position) = buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            break position;
        }
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            return Ok(());
        }
        if buffer.len() + count > 64 * 1024 {
            return Ok(());
        }
        buffer.extend_from_slice(&scratch[..count]);
    };
    let header_text = String::from_utf8_lossy(&buffer[..header_end]).to_string();
    let mut lines = header_text.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default().to_owned();
    let target = parts.next().unwrap_or_default().to_owned();
    let content_length = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    if method == "GET" && target == "/eventstream/clip/v2" {
        state
            .requests
            .lock()
            .expect("requests lock")
            .push(RecordedRequest {
                method: method.clone(),
                target: target.clone(),
                body: String::new(),
            });
        let mut events = state.events.subscribe();
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        tls.write_all(header.as_bytes()).await?;
        tls.flush().await?;
        state.stream_connects.fetch_add(1, Ordering::SeqCst);
        state.active_streams.fetch_add(1, Ordering::SeqCst);
        loop {
            match events.recv().await {
                Ok(StreamMessage::Data(chunk)) => {
                    tls.write_all(chunk.as_bytes()).await?;
                    tls.flush().await?;
                }
                Ok(StreamMessage::Close) | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            }
        }
        state.active_streams.fetch_sub(1, Ordering::SeqCst);
        let _ = tls.shutdown().await;
        return Ok(());
    }
    let body_start = header_end + 4;
    while buffer.len() < body_start + content_length {
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            break;
        }
        if buffer.len() + count > 64 * 1024 {
            return Ok(());
        }
        buffer.extend_from_slice(&scratch[..count]);
    }
    let body_end = (body_start + content_length).min(buffer.len());
    let body = String::from_utf8_lossy(&buffer[body_start..body_end]).to_string();
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
            body: body.clone(),
        });
    let delay_ms = state.response_delay_ms.load(Ordering::SeqCst);
    if delay_ms > 0 {
        tokio::time::sleep(Duration::from_millis(delay_ms)).await;
    }
    let (status, body) = match (method.as_str(), target.as_str()) {
        ("GET", "/clip/v2/resource") => {
            if state
                .fail_seeds
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (500, "{\"errors\":[],\"data\":[]}".to_owned())
            } else {
                let resources = state.resources.lock().expect("resources lock").clone();
                (200, BridgeState::envelope(resources))
            }
        }
        ("GET", "/clip/v2/resource/bridge") => {
            let bridge = state
                .resources
                .lock()
                .expect("resources lock")
                .iter()
                .find(|resource| {
                    resource.get("type").and_then(Value::as_str) == Some("bridge")
                })
                .cloned();
            match bridge {
                Some(bridge) => (200, BridgeState::envelope(vec![bridge])),
                None => (404, BridgeState::envelope(vec![])),
            }
        }
        ("GET", path)
            if path.starts_with("/clip/v2/resource/light/")
                || path.starts_with("/clip/v2/resource/scene/")
                || path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/")
                || path.starts_with("/clip/v2/resource/grouped_light/")
                || path.starts_with("/clip/v2/resource/smart_scene/")
                || path.starts_with("/clip/v2/resource/behavior_instance/")
                || path.starts_with("/clip/v2/resource/behavior_script/") =>
        {
            let mut segments = path.rsplit('/');
            let id = segments.next().unwrap_or_default();
            let kind = segments.next().unwrap_or_default();
            match state.resource_by_type_and_id(kind, id) {
                Some(resource) => (200, BridgeState::envelope(vec![resource])),
                None => (404, BridgeState::envelope(vec![])),
            }
        }
        ("PUT", path)
            if path.starts_with("/clip/v2/resource/light/")
                || path.starts_with("/clip/v2/resource/grouped_light/")
                || path.starts_with("/clip/v2/resource/scene/")
                || path.starts_with("/clip/v2/resource/smart_scene/")
                || path.starts_with("/clip/v2/resource/behavior_instance/")
                || path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            if state
                .fail_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else if state
                .advisory_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (
                    200,
                    "{\"errors\":[{\"description\":\"bridge reported communication issues\"}],\"data\":[]}"
                        .to_owned(),
                )
            } else {
                let mut segments = path.rsplit('/');
                let id = segments.next().unwrap_or_default();
                let kind = segments.next().unwrap_or_default();
                if kind == "scene" {
                    let next = state
                        .recall_resources
                        .lock()
                        .expect("recall resources lock")
                        .take();
                    if let Some(resources) = next {
                        *state.resources.lock().expect("resources lock") = resources;
                    }
                }
                if kind == "room" || kind == "zone" {
                    let patch: Value =
                        serde_json::from_str(&body).unwrap_or(Value::Null);
                    let mut resources = state.resources.lock().expect("resources lock");
                    if let Some(existing) = resources.iter_mut().find(|resource| {
                        resource.get("id").and_then(Value::as_str) == Some(id)
                            && resource.get("type").and_then(Value::as_str) == Some(kind)
                    }) {
                        merge_json_value(existing, &patch);
                    }
                    if let Some(children) = patch.get("children") {
                        let empty = children
                            .as_array()
                            .map(|items| items.is_empty())
                            .unwrap_or(false);
                        if empty {
                            resources.retain(|resource| {
                                let grouped = resource
                                    .get("type")
                                    .and_then(Value::as_str)
                                    == Some("grouped_light");
                                let owned = resource
                                    .get("owner")
                                    .and_then(|owner| owner.get("rid"))
                                    .and_then(Value::as_str)
                                    == Some(id)
                                    && resource
                                        .get("owner")
                                        .and_then(|owner| owner.get("rtype"))
                                        .and_then(Value::as_str)
                                        == Some(kind);
                                !(grouped && owned)
                            });
                            if let Some(existing) = resources.iter_mut().find(|resource| {
                                resource.get("id").and_then(Value::as_str) == Some(id)
                                    && resource.get("type").and_then(Value::as_str)
                                        == Some(kind)
                            }) {
                                if let Some(services) = existing
                                    .get_mut("services")
                                    .and_then(Value::as_array_mut)
                                {
                                    services.retain(|service| {
                                        service.get("rtype").and_then(Value::as_str)
                                            != Some("grouped_light")
                                    });
                                }
                            }
                        } else {
                            let existing_grouped = resources
                                .iter()
                                .find(|resource| {
                                    resource.get("type").and_then(Value::as_str)
                                        == Some("grouped_light")
                                        && resource
                                            .get("owner")
                                            .and_then(|owner| owner.get("rid"))
                                            .and_then(Value::as_str)
                                            == Some(id)
                                        && resource
                                            .get("owner")
                                            .and_then(|owner| owner.get("rtype"))
                                            .and_then(Value::as_str)
                                            == Some(kind)
                                })
                                .and_then(|resource| {
                                    resource
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .map(str::to_owned)
                                });
                            let grouped_id = match existing_grouped {
                                Some(grouped_id) => grouped_id,
                                None => {
                                    let created = format!("grouped-{kind}-{id}");
                                    resources.push(json!({
                                        "id": created,
                                        "type": "grouped_light",
                                        "id_v1": "/groups/1/grouped_light",
                                        "owner": {"rid": id, "rtype": kind},
                                        "on": {"on": true},
                                        "dimming": {"brightness": 0.0}
                                    }));
                                    created
                                }
                            };
                            if let Some(existing) = resources.iter_mut().find(|resource| {
                                resource.get("id").and_then(Value::as_str) == Some(id)
                                    && resource.get("type").and_then(Value::as_str)
                                        == Some(kind)
                            }) {
                                let has_service = existing
                                    .get("services")
                                    .and_then(Value::as_array)
                                    .is_some_and(|services| {
                                        services.iter().any(|service| {
                                            service.get("rtype").and_then(Value::as_str)
                                                == Some("grouped_light")
                                        })
                                    });
                                if !has_service {
                                    if existing.get("services").and_then(Value::as_array).is_none() {
                                        existing["services"] = json!([]);
                                    }
                                    if let Some(services) = existing
                                        .get_mut("services")
                                        .and_then(Value::as_array_mut)
                                    {
                                        services.push(json!({
                                            "rid": grouped_id,
                                            "rtype": "grouped_light"
                                        }));
                                    }
                                }
                            }
                        }
                    }
                }
                let identifier = json!({"rid": id, "rtype": kind});
                (200, BridgeState::envelope(vec![identifier]))
            }
        }
        ("POST", path)
            if path == "/clip/v2/resource/smart_scene"
                || path == "/clip/v2/resource/behavior_instance"
                || path == "/clip/v2/resource/scene"
                || path == "/clip/v2/resource/room"
                || path == "/clip/v2/resource/zone" =>
        {
            if state
                .fail_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else if state
                .advisory_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (
                    200,
                    "{\"errors\":[{\"description\":\"bridge reported communication issues\"}],\"data\":[]}"
                        .to_owned(),
                )
            } else {
                let (kind, id) = match path {
                    "/clip/v2/resource/smart_scene" => ("smart_scene", "smart-new"),
                    "/clip/v2/resource/behavior_instance" => ("behavior_instance", "behavior-new"),
                    "/clip/v2/resource/room" => ("room", "room-new"),
                    "/clip/v2/resource/zone" => ("zone", "zone-new"),
                    _ => ("scene", "scene-new"),
                };
                if kind == "room" || kind == "zone" {
                    let request: Value =
                        serde_json::from_str(&body).unwrap_or(Value::Null);
                    state.add_resource(json!({
                        "id": id,
                        "type": kind,
                        "id_v1": "/groups/1",
                        "children": request.get("children").cloned().unwrap_or_else(|| json!([])),
                        "services": [],
                        "metadata": request.get("metadata").cloned().unwrap_or_else(|| json!({}))
                    }));
                }
                (200, BridgeState::envelope(vec![json!({"rid": id, "rtype": kind})]))
            }
        }
        ("DELETE", path)
            if path.starts_with("/clip/v2/resource/smart_scene/")
                || path.starts_with("/clip/v2/resource/behavior_instance/")
                || path.starts_with("/clip/v2/resource/scene/")
                || path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            if state
                .fail_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (400, "{\"errors\":[{\"description\":\"rejected\"}],\"data\":[]}".to_owned())
            } else if state
                .advisory_puts
                .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |remaining| {
                    remaining.checked_sub(1)
                })
                .is_ok()
            {
                (
                    200,
                    "{\"errors\":[{\"description\":\"bridge reported communication issues\"}],\"data\":[]}"
                        .to_owned(),
                )
            } else {
                let mut segments = path.rsplit('/');
                let id = segments.next().unwrap_or_default();
                let kind = segments.next().unwrap_or_default();
                if kind == "room" || kind == "zone" {
                    state.remove_resource(kind, id);
                }
                (200, BridgeState::envelope(vec![json!({"rid": id, "rtype": kind})]))
            }
        }
        _ => (404, BridgeState::envelope(vec![])),
    };
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nDate: Mon, 28 Dec 2026 00:00:00 GMT\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        reason(status),
        body.len()
    );
    tls.write_all(response.as_bytes()).await?;
    tls.write_all(body.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

fn bridge_json() -> Value {
    json!({
        "id": "bridge-1",
        "type": "bridge",
        "id_v1": "/bridge/1",
        "owner": {"rid": "device-0", "rtype": "device"},
        "bridge_id": "001788fffe123456",
        "time_zone": {"time_zone": "UTC"}
    })
}

fn light_json(id: &str, name: &str, on: bool, brightness: f64) -> Value {
    json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on},
        "dimming": {"brightness": brightness, "min_dim_level": 1.0},
        "color_temperature": {
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        },
        "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
    })
}

fn room_json() -> Value {
    json!({
        "id": "room-1",
        "type": "room",
        "id_v1": "/groups/1",
        "children": [{"rid": "light-1", "rtype": "light"}],
        "services": [],
        "metadata": {"name": "Living Room", "archetype": "living_room"}
    })
}

fn grouped_light_json() -> Value {
    json!({
        "id": "grouped-1",
        "type": "grouped_light",
        "id_v1": "/groups/1/grouped_light",
        "owner": {"rid": "room-1", "rtype": "room"},
        "on": {"on": true},
        "dimming": {"brightness": 65.0}
    })
}

fn grouped_light_json_with_brightness(brightness: f64) -> Value {
    json!({
        "id": "grouped-1",
        "type": "grouped_light",
        "id_v1": "/groups/1/grouped_light",
        "owner": {"rid": "room-1", "rtype": "room"},
        "on": {"on": true},
        "dimming": {"brightness": brightness}
    })
}

fn scene_json() -> Value {
    json!({
        "id": "scene-1",
        "type": "scene",
        "id_v1": "/scenes/1",
        "actions": [],
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": "Relax", "archetype": "relax"}
    })
}

fn smart_scene_json(id: &str, name: &str, state: &str) -> Value {
    json!({
        "id": id,
        "type": "smart_scene",
        "id_v1": "/smart_scenes/1",
        "metadata": {"name": name},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 30}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 300000,
        "state": state,
        "active_timeslot": {"timeslot_id": 1, "weekday": "monday"}
    })
}

fn behavior_script_json(id: &str) -> Value {
    json!({
        "id": id,
        "type": "behavior_script",
        "id_v1": "/behavior_scripts/1",
        "metadata": {"name": "Slow ramp", "category": "automation"},
        "description": "Fades lights slowly",
        "version": "1.0.0",
        "configuration_schema": {
            "type": "object",
            "properties": {"duration": {"type": "integer"}},
            "required": ["duration"],
            "additionalProperties": false
        },
        "state_schema": {"type": "object"},
        "trigger_schema": {"type": "object"}
    })
}

fn behavior_instance_json(id: &str, status: &str) -> Value {
    json!({
        "id": id,
        "type": "behavior_instance",
        "id_v1": "/behavior_instances/1",
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"duration": 60000},
        "metadata": {"name": "Ramp instance"},
        "state": {"status": status},
        "status": status,
        "dependees": [{
            "target": {"rid": "light-1", "rtype": "light"},
            "level": "critical",
            "type": "ResourceDependee"
        }]
    })
}

fn device_json(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "type": "device",
        "id_v1": "/devices/1",
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "product_data": {
            "model_id": "LCT001",
            "product_name": "Hue color lamp",
            "manufacturer_name": "Signify"
        },
        "owner": {"rid": "bridge-1", "rtype": "bridge"}
    })
}

fn device_power_json() -> Value {
    json!({
        "id": "power-1",
        "type": "device_power",
        "id_v1": "/devices/1/power",
        "owner": {"rid": "device-1", "rtype": "device"},
        "power_state": {"battery_level": 87.0, "battery_state": "normal"}
    })
}

fn scheduling_resources(device_name: &str, smart_state: &str, instance_status: &str) -> Vec<Value> {
    vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        room_json(),
        grouped_light_json(),
        scene_json(),
        smart_scene_json("smart-1", "Wake", smart_state),
        behavior_script_json("script-1"),
        behavior_instance_json("instance-1", instance_status),
        device_json("device-1", device_name),
        device_power_json(),
    ]
}

fn scene_action_json(light_id: &str, action: Value) -> Value {
    json!({
        "target": {"rid": light_id, "rtype": "light"},
        "action": action
    })
}

fn scene_with_actions_json(id: &str, actions: Vec<Value>) -> Value {
    json!({
        "id": id,
        "type": "scene",
        "id_v1": "/scenes/1",
        "actions": actions,
        "group": {"rid": "room-1", "rtype": "room"},
        "metadata": {"name": "Relax", "archetype": "relax"}
    })
}

fn resource_id(id: &str) -> ResourceId {
    ResourceId::parse(id).expect("resource id")
}

fn room_with_lights_json(id: &str, name: &str, light_ids: &[&str]) -> Value {
    let children: Vec<Value> = light_ids
        .iter()
        .map(|light_id| json!({"rid": light_id, "rtype": "light"}))
        .collect();
    json!({
        "id": id,
        "type": "room",
        "id_v1": "/groups/1",
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "living_room"}
    })
}

fn zone_with_lights_json(id: &str, name: &str, light_ids: &[&str]) -> Value {
    let children: Vec<Value> = light_ids
        .iter()
        .map(|light_id| json!({"rid": light_id, "rtype": "light"}))
        .collect();
    json!({
        "id": id,
        "type": "zone",
        "id_v1": "/zones/1",
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "hallway"}
    })
}

fn grouped_light_owned_json(
    id: &str,
    owner_kind: &str,
    owner_id: &str,
    on: bool,
    brightness: f64,
) -> Value {
    json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": "/groups/1/grouped_light",
        "owner": {"rid": owner_id, "rtype": owner_kind},
        "on": {"on": on},
        "dimming": {"brightness": brightness}
    })
}

fn light_owned_json(
    id: &str,
    owner_id: &str,
    name: &str,
    on: bool,
    brightness: f64,
) -> Value {
    let mut light = light_json(id, name, on, brightness);
    light["owner"] = json!({"rid": owner_id, "rtype": "device"});
    light
}

fn room_with_devices_json(id: &str, name: &str, device_ids: &[&str]) -> Value {
    let children: Vec<Value> = device_ids
        .iter()
        .map(|device_id| json!({"rid": device_id, "rtype": "device"}))
        .collect();
    json!({
        "id": id,
        "type": "room",
        "id_v1": "/groups/1",
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "living_room"}
    })
}

fn behavior_instance_group_dependee_json(id: &str, kind: &str, group_id: &str) -> Value {
    let mut instance = behavior_instance_json(id, "running");
    instance["dependees"] = json!([{
        "target": {"rid": group_id, "rtype": kind},
        "level": "critical",
        "type": "ResourceDependee"
    }]);
    instance
}

fn group_metadata(name: &str, archetype: RoomArchetype) -> GroupMetadataInput {
    GroupMetadataInput::new(name).with_archetype(archetype)
}

fn write_id(id: &str, state: LightState) -> TargetWrite {
    TargetWrite::new(TargetSelector::from_id(resource_id(id), None), state)
}

fn write_name(name: &str, kind: Option<TargetKind>, state: LightState) -> TargetWrite {
    TargetWrite::new(TargetSelector::from_name(name, kind), state)
}

fn selector_id(id: &str) -> TargetSelector {
    TargetSelector::from_id(resource_id(id), None)
}

fn selector_name(name: &str, kind: Option<TargetKind>) -> TargetSelector {
    TargetSelector::from_name(name, kind)
}

fn wait_until(label: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {label}");
}

fn wait_connected(harness: &Harness) {
    wait_until("listener connected", Duration::from_secs(3), || {
        harness
            .store()
            .select(|state| state.listener_status() == ListenerStatus::Connected)
    });
}

fn wait_disconnected(harness: &Harness) {
    wait_until("listener disconnected", Duration::from_secs(3), || {
        harness
            .store()
            .select(|state| state.listener_status() == ListenerStatus::Disconnected)
    });
}

#[test]
fn startup_seed_populates_store_and_listener_events_update_selectors() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    assert!(matches!(
        harness.store().state().seed_status(),
        SeedStatus::Ready
    ));
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        1
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let lights = backend.list_lights().expect("lights").into_value();
    assert_eq!(lights.len(), 1);
    assert!(!lights[0].on().on());
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    server.state.emit_update(
        "evt-update-1",
        vec![json!({
            "id": "light-1",
            "type": "light",
            "on": {"on": true},
            "dimming": {"brightness": 65.0}
        })],
    );
    wait_until("event update reflected", Duration::from_secs(2), || {
        backend
            .get_light(&resource_id("light-1"))
            .map(|light| {
                let light = light.into_value();
                light.on().on()
                    && light
                        .dimming()
                        .expect("dimming")
                        .brightness()
                        == 65.0
            })
            .unwrap_or(false)
    });
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    server.state.add_resource(light_json("light-2", "New", true, 33.0));
    let light = backend
        .get_light(&resource_id("light-2"))
        .expect("cache miss live fetch")
        .into_value();
    assert_eq!(light.metadata().name(), "New");
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-2"),
        1
    );
    backend
        .get_light(&resource_id("light-2"))
        .expect("cache hit")
        .into_value();
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.state.close_streams();
    wait_until("stream closed", Duration::from_secs(2), || {
        server.state.active_streams() == 0
    });
    server.stop();
}

#[test]
fn read_results_report_cache_or_live_source_and_snapshot_timestamp() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        room_json(),
        grouped_light_json(),
        scene_json(),
    ]);
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let timestamp = "2020-01-01T12:34:56.789Z";

    let bridge = backend.bridge_info().expect("cached bridge");
    assert_eq!(bridge.source(), HueReadSource::Cache);
    assert_eq!(bridge.as_of(), timestamp);
    assert_eq!(bridge.value().id(), &resource_id("bridge-1"));

    let lights = backend.list_lights().expect("cached lights");
    assert_eq!(lights.source(), HueReadSource::Cache);
    assert_eq!(lights.as_of(), timestamp);
    assert_eq!(lights.value().len(), 1);

    let light = backend
        .get_light(&resource_id("light-1"))
        .expect("cached light");
    assert_eq!(light.source(), HueReadSource::Cache);
    assert_eq!(light.as_of(), timestamp);
    assert!(!light.value().on().on());

    let groups = backend.list_groups().expect("cached groups");
    assert_eq!(groups.source(), HueReadSource::Cache);
    assert_eq!(groups.as_of(), timestamp);
    assert_eq!(groups.value().len(), 1);

    let group = backend
        .get_group(&resource_id("room-1"))
        .expect("cached group");
    assert_eq!(group.source(), HueReadSource::Cache);
    assert_eq!(group.as_of(), timestamp);
    assert_eq!(group.value().name(), "Living Room");

    let scenes = backend.list_scenes().expect("cached scenes");
    assert_eq!(scenes.source(), HueReadSource::Cache);
    assert_eq!(scenes.as_of(), timestamp);
    assert_eq!(scenes.value().len(), 1);

    server.state.close_streams();
    wait_disconnected(&harness);
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 77.0),
        room_json(),
        grouped_light_json(),
        scene_json(),
    ]);

    let live = backend
        .get_light(&resource_id("light-1"))
        .expect("live light");
    assert_eq!(live.source(), HueReadSource::Live);
    assert_eq!(live.as_of(), timestamp);
    assert!(live.value().on().on());

    let live_list = backend.list_lights().expect("live lights");
    assert_eq!(live_list.source(), HueReadSource::Live);
    assert_eq!(live_list.as_of(), timestamp);
    assert!(live_list.value()[0].on().on());

    let live_bridge = backend.bridge_info().expect("live bridge");
    assert_eq!(live_bridge.source(), HueReadSource::Live);
    assert_eq!(live_bridge.as_of(), timestamp);

    harness.shutdown().expect("shutdown");
    server.state.close_streams();
    wait_until("stream closed", Duration::from_secs(2), || {
        server.state.active_streams() == 0
    });
    server.stop();
}

#[test]
fn seed_failure_fails_startup_fast_without_starting_listener() {
    let server = TestBridge::start(vec![bridge_json()]);
    server.state.fail_next_seeds(1);
    let options = HarnessOptions::new(server.endpoint.clone(), trust_config())
        .with_client_options(client_options())
        .with_reconnect(reconnect_policy());
    let error = match Harness::start(options) {
        Ok(harness) => {
            let _ = harness.shutdown();
            panic!("startup should fail when seed fails");
        }
        Err(error) => error,
    };
    assert_eq!(error.category(), ErrorCategory::Http);
    assert_eq!(error.status_code(), Some(500));
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        1
    );
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.state.stream_connects(), 0);
    server.stop();
}

#[test]
fn disconnect_uses_live_fallback_and_reconnect_reseeds_store() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    assert!(!backend
        .get_light(&resource_id("light-1"))
        .expect("cached light")
        .into_value()
        .on()
        .on());
    server.state.close_streams();
    wait_disconnected(&harness);
    assert_eq!(server.state.active_streams(), 0);
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 77.0),
        light_json("light-2", "Added", true, 50.0),
    ]);
    let live = backend
        .get_light(&resource_id("light-1"))
        .expect("live fallback")
        .into_value();
    assert!(live.on().on());
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    wait_until("reconnect reseed", Duration::from_secs(4), || {
        server.state.count_requests("GET", "/clip/v2/resource") >= 2
            && harness
                .store()
                .select(|state| state.light(&resource_id("light-2")).is_ok())
    });
    wait_connected(&harness);
    assert!(harness
        .store()
        .select(|state| state.light(&resource_id("light-2")).is_ok()));
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.state.close_streams();
    wait_until("stream closed", Duration::from_secs(2), || {
        server.state.active_streams() == 0
    });
    server.stop();
}

#[test]
fn set_success_patches_cache_and_set_failure_leaves_cache_untouched() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(42.0).expect("dimming"));
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("set put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-set-confirm",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true},
                "dimming": {"brightness": 42.0}
            })],
        );
    });
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    emitter.join().expect("join emitter");
    assert!(write.verified());
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(write.observed()["dimming"]["brightness"], 42.0);
    assert!(write.diagnostics().is_empty());
    let light = backend
        .get_light(&resource_id("light-1"))
        .expect("light")
        .into_value();
    assert!(light.on().on());
    assert_eq!(light.dimming().expect("dimming").brightness(), 42.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    server.state.fail_next_puts(1);
    let failing = LightState::new().with_on(false);
    let error = match backend.set_light(&resource_id("light-1"), &failing) {
        Ok(_) => panic!("set should fail"),
        Err(error) => error,
    };
    assert_eq!(error.category(), ErrorCategory::Http);
    assert_eq!(error.status_code(), Some(400));
    let unchanged = backend
        .get_light(&resource_id("light-1"))
        .expect("light")
        .into_value();
    assert!(unchanged.on().on());
    assert_eq!(unchanged.dimming().expect("dimming").brightness(), 42.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_light_waits_for_confirming_event_before_returning_and_reading() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let backend_for_call = backend.clone();
    let (sender, receiver) = mpsc::channel();
    let handle = std::thread::spawn(move || {
        let outcome = execute_tool(
            backend_for_call.as_ref(),
            SET_LIGHT_TOOL,
            &json!({
                "id": "light-1",
                "state": {"on": {"on": true}, "dimming": {"brightness": 42.0}}
            }),
        );
        let _ = sender.send(outcome);
    });
    wait_until("set light request", Duration::from_secs(2), || {
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1")
            == 1
    });
    std::thread::sleep(Duration::from_millis(80));
    assert!(
        receiver.try_recv().is_err(),
        "hue_set_light returned before a confirming event"
    );
    let cached = backend
        .get_light(&resource_id("light-1"))
        .expect("cached light")
        .into_value();
    assert!(
        !cached.on().on(),
        "optimistic echo changed the cache before the confirming event"
    );
    assert_eq!(cached.dimming().expect("dimming").brightness(), 20.0);
    server.state.emit_update(
        "evt-confirm",
        vec![json!({
            "id": "light-1",
            "type": "light",
            "on": {"on": true},
            "dimming": {"brightness": 42.0}
        })],
    );
    let outcome = receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("tool outcome after confirming event");
    handle.join().expect("join set thread");
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["verified"], true);
    assert_eq!(value["result"]["observed"]["on"]["on"], true);
    assert_eq!(value["result"]["observed"]["dimming"]["brightness"], 42.0);
    let confirmed = backend
        .get_light(&resource_id("light-1"))
        .expect("confirmed light")
        .into_value();
    assert!(confirmed.on().on());
    assert_eq!(confirmed.dimming().expect("dimming").brightness(), 42.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn advisory_error_array_is_rejected_with_diagnostics_and_pre_state() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.advisory_next_puts(1);
    let outcome = execute_tool(
        backend.as_ref(),
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 30.0}}
        }),
    );
    assert!(outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["category"], "rejected");
    assert_eq!(
        value["error"]["diagnostics"],
        json!(["bridge reported communication issues"])
    );
    let result = &value["error"]["results"][0];
    assert_eq!(result["status"], "rejected");
    assert_eq!(result["reason"], "rejected");
    assert_eq!(result["verified"], false);
    assert_eq!(result["observed"]["on"]["on"], false);
    assert_eq!(result["observed"]["dimming"]["brightness"], 20.0);
    assert_eq!(result["pre_state"], result["observed"]);
    assert_eq!(result["post_state"], result["observed"]);
    assert_eq!(result["changed_fields"], json!([]));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn cached_matching_state_confirms_without_waiting_for_event() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(42.0).expect("dimming"));
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    assert!(write.verified());
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(write.observed()["dimming"]["brightness"], 42.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_light_dimming_delta_confirms_derived_brightness_from_cache() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("delta up put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-delta-up",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "dimming": {"brightness": 30.0}
            })],
        );
    });
    let delta = DimmingDelta::new(DeltaAction::Up)
        .with_brightness_delta(10.0)
        .expect("delta");
    let state = LightState::new().with_dimming_delta(delta);
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    emitter.join().expect("join emitter");
    assert!(write.verified());
    assert_eq!(write.observed()["dimming"]["brightness"], 30.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_light_dimming_delta_down_clamps_to_brightness_minimum() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 5.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("delta down put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-delta-down",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "dimming": {"brightness": 0.0}
            })],
        );
    });
    let delta = DimmingDelta::new(DeltaAction::Down)
        .with_brightness_delta(20.0)
        .expect("delta");
    let state = LightState::new().with_dimming_delta(delta);
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    emitter.join().expect("join emitter");
    assert!(write.verified());
    assert_eq!(write.observed()["dimming"]["brightness"], 0.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_light_stop_dimming_delta_confirms_without_brightness_event() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new().with_dimming_delta(DimmingDelta::new(DeltaAction::Stop));
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    assert!(write.verified());
    assert_eq!(write.observed()["dimming"]["brightness"], 20.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_light_transient_fields_confirm_once_accepted_without_event() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_alert(AlertState::new(AlertAction::Breathe))
        .with_dynamics(DynamicsState::new().with_duration(250))
        .with_signaling(SignalingState::new(Signal::OnOff));
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    assert!(write.verified());
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_group_dimming_delta_confirms_derived_brightness_from_cache() {
    let server = TestBridge::start(vec![bridge_json(), grouped_light_json()]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("grouped delta put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "PUT",
                "/clip/v2/resource/grouped_light/grouped-1",
            ) == 1
        });
        state_for_emitter.emit_update(
            "evt-grouped-delta",
            vec![json!({
                "id": "grouped-1",
                "type": "grouped_light",
                "dimming": {"brightness": 50.0}
            })],
        );
    });
    let delta = DimmingDelta::new(DeltaAction::Down)
        .with_brightness_delta(15.0)
        .expect("delta");
    let state = GroupedLightState::new().with_dimming_delta(delta);
    let write = backend
        .set_group(&resource_id("grouped-1"), &state)
        .expect("set group");
    emitter.join().expect("join emitter");
    assert!(write.verified());
    assert_eq!(write.observed()["dimming"]["brightness"], 50.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_light_dimming_delta_confirms_derived_brightness_from_cache() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("target delta put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-target-delta",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "dimming": {"brightness": 30.0}
            })],
        );
    });
    let delta = DimmingDelta::new(DeltaAction::Up)
        .with_brightness_delta(10.0)
        .expect("delta");
    let results = backend
        .set_targets(&[write_id(
            "light-1",
            LightState::new().with_dimming_delta(delta),
        )])
        .expect("set targets");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 30.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_group_dimming_delta_confirms_derived_brightness_from_cache() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_with_lights_json("room-1", "Living Room", &["light-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(120), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("target grouped delta put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "PUT",
                "/clip/v2/resource/grouped_light/grouped-1",
            ) == 1
        });
        state_for_emitter.emit_update(
            "evt-target-grouped-delta",
            vec![json!({
                "id": "grouped-1",
                "type": "grouped_light",
                "dimming": {"brightness": 50.0}
            })],
        );
    });
    let delta = DimmingDelta::new(DeltaAction::Down)
        .with_brightness_delta(15.0)
        .expect("delta");
    let results = backend
        .set_targets(&[write_name(
            "Living Room",
            Some(TargetKind::Room),
            LightState::new().with_dimming_delta(delta),
        )])
        .expect("set targets");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].path(), WritePath::GroupedLight);
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 50.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn huge_confirmation_timeout_waits_for_event_without_overflow() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::MAX, reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("set put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-huge-timeout",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true}
            })],
        );
    });
    let state = LightState::new().with_on(true);
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    emitter.join().expect("join emitter");
    assert!(write.verified());
    assert_eq!(write.observed()["on"]["on"], true);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn unconfirmed_timeout_reports_observed_cache() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let outcome = execute_tool(
        backend.as_ref(),
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 55.0}}
        }),
    );
    assert!(!outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], true);
    let result = &value["result"];
    let observed = json!({
        "on": {"on": false},
        "dimming": {"brightness": 20.0, "min_dim_level": 1.0},
        "color_temperature": {
            "mirek": 300,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        },
        "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
    });
    assert_eq!(result["resource_id"], json!("light-1"));
    assert_eq!(result["resource_type"], json!("light"));
    assert_eq!(result["verified"], json!(false));
    assert_eq!(result["status"], json!("applied_unverified"));
    assert_eq!(result["reason"], json!("no_state_echo"));
    assert_eq!(result["observed"], observed);
    assert_eq!(result["pre_state"], observed);
    assert_eq!(
        result["expected"],
        json!({"on": {"on": true}, "dimming": {"brightness": 55.0}})
    );
    assert_eq!(result["post_state"], observed);
    assert_eq!(result["changed_fields"], json!([]));
    assert_eq!(result["affected_light_ids"], json!(["light-1"]));
    assert_eq!(result["skipped_light_ids"], json!([]));
    assert!(result["written_at"].is_string());
    assert!(result.get("diagnostics").is_none());
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn disconnected_listener_confirms_with_live_get_and_reports_fresh_observed() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(
        Duration::from_secs(1),
        RetryPolicy::new(1, Duration::from_secs(30), Duration::from_secs(30)).expect("reconnect"),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.close_streams();
    wait_disconnected(&harness);
    server
        .state
        .add_resource(light_json("light-1", "Desk", true, 55.0));
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(55.0).expect("dimming"));
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    assert!(write.verified());
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(write.observed()["dimming"]["brightness"], 55.0);
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn disconnected_listener_verifies_hue_quantized_brightness() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(
        Duration::from_secs(1),
        RetryPolicy::new(1, Duration::from_secs(30), Duration::from_secs(30)).expect("reconnect"),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.close_streams();
    wait_disconnected(&harness);
    server
        .state
        .add_resource(light_json("light-1", "Desk", true, 54.8));
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(55.0).expect("dimming"));
    let write = backend
        .set_light(&resource_id("light-1"), &state)
        .expect("set light");
    assert!(write.verified());
    assert_eq!(write.observed()["dimming"]["brightness"], 54.8);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn shutdown_cancels_listener_and_joins_without_stream_leak() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    assert_eq!(server.state.active_streams(), 1);
    harness.shutdown().expect("shutdown");
    server.state.close_streams();
    wait_until("stream closed", Duration::from_secs(2), || {
        server.state.active_streams() == 0
    });
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(server.state.stream_connects(), 1);
    server.stop();
}

#[test]
fn write_results_report_pre_expected_post_changed_fields_and_written_at() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("light put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-light-on",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true},
                "dimming": {"brightness": 55.0}
            })],
        );
    });
    let outcome = execute_tool(
        backend.as_ref(),
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 55.0}},
            "request_id": "req-123"
        }),
    );
    emitter.join().expect("join emitter");
    assert!(!outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    let result = &value["result"];
    assert_eq!(result["verified"], json!(true));
    assert_eq!(result["status"], json!("applied_verified"));
    assert_eq!(result["reason"], json!("confirmed"));
    assert_eq!(
        result["pre_state"],
        json!({
            "on": {"on": false},
            "dimming": {"brightness": 20.0, "min_dim_level": 1.0},
            "color_temperature": {
                "mirek": 300,
                "mirek_valid": true,
                "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
            },
            "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
        })
    );
    assert_eq!(
        result["expected"],
        json!({"on": {"on": true}, "dimming": {"brightness": 55.0}})
    );
    assert_eq!(
        result["post_state"],
        json!({
            "on": {"on": true},
            "dimming": {"brightness": 55.0, "min_dim_level": 1.0},
            "color_temperature": {
                "mirek": 300,
                "mirek_valid": true,
                "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
            },
            "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
        })
    );
    assert_eq!(result["changed_fields"], json!(["dimming", "on"]));
    assert_eq!(result["affected_light_ids"], json!(["light-1"]));
    assert_eq!(result["skipped_light_ids"], json!([]));
    assert_eq!(result["written_at"], json!("2020-01-01T12:34:56.789Z"));
    assert_eq!(result["request_id"], json!("req-123"));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn write_transition_timing_is_derived_from_injected_clock_and_reads_surface_it() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let write = backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new()
                .with_dimming(DimmingState::new(55.0).expect("dimming"))
                .with_dynamics(DynamicsState::new().with_duration(2000)),
            Verification::disabled(),
        )
        .expect("write");
    assert_eq!(write.written_at(), Some("2020-01-01T12:34:56.789Z"));
    let read = backend
        .get_light(&resource_id("light-1"))
        .expect("read light");
    let timing = read.transitions().get("light-1").expect("light timing");
    assert_eq!(timing.duration_ms(), 2000);
    assert_eq!(timing.started_at(), "2020-01-01T12:34:56.789Z");
    assert_eq!(timing.ends_at(), "2020-01-01T12:34:58.789Z");
    assert_eq!(timing.remaining_ms(), 2000);
    let compact = execute_tool(
        backend.as_ref(),
        LIST_LIGHTS_TOOL,
        &json!({"ids": ["light-1"]}),
    );
    assert!(!compact.is_error());
    let value: Value = serde_json::from_str(compact.content()).expect("compact json");
    assert_eq!(
        value["result"]["lights"][0]["dynamics"],
        json!({
            "status": "transitioning",
            "duration_ms": 2000,
            "started_at": "2020-01-01T12:34:56.789Z",
            "ends_at": "2020-01-01T12:34:58.789Z",
            "remaining_ms": 2000
        })
    );
    let detail = execute_tool(
        backend.as_ref(),
        GET_LIGHT_TOOL,
        &json!({"id": "light-1"}),
    );
    assert!(!detail.is_error());
    let value: Value = serde_json::from_str(detail.content()).expect("detail json");
    assert_eq!(value["result"]["light"]["dynamics"]["started_at"], "2020-01-01T12:34:56.789Z");
    assert_eq!(value["result"]["light"]["dynamics"]["remaining_ms"], 2000);
    backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new()
                .with_dimming(DimmingState::new(55.0).expect("dimming"))
                .with_dynamics(DynamicsState::new().with_duration(0)),
            Verification::disabled(),
        )
        .expect("immediate write");
    let cleared = backend
        .get_light(&resource_id("light-1"))
        .expect("read after immediate write");
    assert!(cleared.transitions().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn write_transition_timing_expires_from_injected_clock() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let clock = Arc::new(StepClock::new(1_000_000));
    let harness = server.harness_with_clock(clock.clone());
    wait_connected(&harness);
    let backend = harness.backend();
    backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new()
                .with_dimming(DimmingState::new(55.0).expect("dimming"))
                .with_dynamics(DynamicsState::new().with_duration(50)),
            Verification::disabled(),
        )
        .expect("write");
    let active = backend
        .get_light(&resource_id("light-1"))
        .expect("active read");
    assert!(active.transitions().contains_key("light-1"));
    *clock.current.lock().expect("clock lock") = 1_010_000;
    let expired = backend
        .get_light(&resource_id("light-1"))
        .expect("expired read");
    assert!(expired.transitions().is_empty());
    let compact = execute_tool(
        backend.as_ref(),
        LIST_LIGHTS_TOOL,
        &json!({"ids": ["light-1"]}),
    );
    let value: Value = serde_json::from_str(compact.content()).expect("compact json");
    assert!(value["result"]["lights"][0].get("dynamics").is_none());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn grouped_write_transition_timing_surfaces_on_group_and_affected_member_lights() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    backend
        .set_group_with_verification(
            &resource_id("grouped-1"),
            &GroupedLightState::new()
                .with_dimming(DimmingState::new(40.0).expect("dimming"))
                .with_dynamics(DynamicsState::new().with_duration(3000)),
            Verification::disabled(),
        )
        .expect("group write");
    let group = backend
        .get_group(&resource_id("room-1"))
        .expect("read group");
    assert!(group.transitions().contains_key("room-1"));
    assert!(group.transitions().contains_key("grouped-1"));
    let affected = backend
        .get_light(&resource_id("light-2"))
        .expect("read affected light");
    assert_eq!(
        affected
            .transitions()
            .get("light-2")
            .map(|timing| timing.duration_ms()),
        Some(3000)
    );
    let skipped = backend
        .get_light(&resource_id("light-1"))
        .expect("read skipped light");
    assert!(!skipped.transitions().contains_key("light-1"));
    let groups = execute_tool(
        backend.as_ref(),
        hue_tools::LIST_GROUPS_TOOL,
        &json!({}),
    );
    assert!(!groups.is_error());
    let value: Value = serde_json::from_str(groups.content()).expect("groups json");
    assert_eq!(
        value["result"]["groups"][0]["dynamics"]["status"],
        "transitioning"
    );
    assert_eq!(
        value["result"]["groups"][0]["dynamics"]["duration_ms"],
        3000
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn grouped_write_results_report_affected_and_skipped_member_light_ids() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("grouped put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "PUT",
                "/clip/v2/resource/grouped_light/grouped-1",
            ) == 1
        });
        state_for_emitter.emit_update(
            "evt-grouped-dim",
            vec![json!({
                "id": "grouped-1",
                "type": "grouped_light",
                "dimming": {"brightness": 40.0}
            })],
        );
    });
    let results = backend
        .set_targets(&[write_name(
            "Living Room",
            Some(TargetKind::Room),
            LightState::new().with_dimming(DimmingState::new(40.0).expect("dimming")),
        )])
        .expect("set group");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.path(), WritePath::GroupedLight);
    assert_eq!(result.status().as_str(), "applied_verified");
    assert_eq!(result.reason().as_str(), "confirmed");
    assert_eq!(result.affected_light_ids(), &["light-2".to_owned()]);
    assert_eq!(result.skipped_light_ids(), &["light-1".to_owned()]);
    assert_eq!(result.changed_fields(), &["dimming".to_owned()]);
    assert!(result.written_at().is_some());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_resolves_explicit_ids_and_case_insensitive_names() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Floor Lamp", true, 80.0),
        room_with_lights_json("room-1", "Den", &["light-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let results = backend
        .set_targets(&[
            write_name(
                "floor lamp",
                Some(TargetKind::Light),
                LightState::new().with_dimming(DimmingState::new(80.0).expect("dimming")),
            ),
            write_id("light-1", LightState::new().with_on(true)),
        ])
        .expect("set targets");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-2"));
    assert_eq!(results[0].resource_type(), ResourceType::Light);
    assert_eq!(results[0].path(), WritePath::Lights);
    assert!(results[0].verified());
    assert_eq!(results[1].resource_id(), &resource_id("light-1"));
    assert_eq!(results[1].resource_type(), ResourceType::Light);
    assert_eq!(results[1].path(), WritePath::Lights);
    assert!(results[1].verified());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_reports_selector_errors_with_candidates_without_echoing_values() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Desk", &["light-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let ambiguous = backend
        .set_targets(&[write_name(
            "desk",
            None,
            LightState::new().with_on(true),
        )])
        .expect_err("ambiguous name");
    assert_eq!(ambiguous.category(), ErrorCategory::Validation);
    assert_eq!(
        ambiguous.context(),
        "target 1: target name matched multiple resources: light/light-1 \"Desk\", room/room-1 \"Desk\""
    );
    let unknown = backend
        .set_targets(&[write_name(
            "SECRET-NAME",
            Some(TargetKind::Room),
            LightState::new().with_on(true),
        )])
        .expect_err("unknown name");
    assert_eq!(unknown.category(), ErrorCategory::Validation);
    assert_eq!(
        unknown.context(),
        "target 1: target name was not found; candidates: room/room-1 \"Desk\""
    );
    assert!(!unknown.context().contains("SECRET-NAME"));
    let unknown_id = backend
        .set_targets(&[write_id(
            "SECRET-ID",
            LightState::new().with_on(true),
        )])
        .expect_err("unknown id");
    assert_eq!(unknown_id.category(), ErrorCategory::Validation);
    assert_eq!(unknown_id.context(), "target 1: target id was not found");
    assert!(!unknown_id.context().contains("SECRET-ID"));
    let unknown_kind = backend
        .set_targets(&[write_name(
            "desk",
            Some(TargetKind::Zone),
            LightState::new().with_on(true),
        )])
        .expect_err("unknown kind");
    assert_eq!(
        unknown_kind.context(),
        "target 1: target name was not found; candidates: none"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        0
    );
    let resolved = backend
        .set_targets(&[write_name(
            "DESK",
            Some(TargetKind::Light),
            LightState::new().with_on(true),
        )])
        .expect("kind narrows name");
    assert_eq!(resolved.len(), 1);
    assert_eq!(resolved[0].resource_id(), &resource_id("light-1"));
    assert!(resolved[0].verified());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_uses_grouped_light_when_off_members_do_not_need_changes() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("grouped put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "PUT",
                "/clip/v2/resource/grouped_light/grouped-1",
            ) == 1
        });
        state_for_emitter.emit_update(
            "evt-grouped-dim",
            vec![json!({
                "id": "grouped-1",
                "type": "grouped_light",
                "on": {"on": true},
                "dimming": {"brightness": 40.0}
            })],
        );
    });
    let results = backend
        .set_targets(&[write_name(
            "living room",
            Some(TargetKind::Room),
            LightState::new().with_dimming(DimmingState::new(40.0).expect("dimming")),
        )])
        .expect("set group");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].resource_id(), &resource_id("grouped-1"));
    assert_eq!(results[0].resource_type(), ResourceType::GroupedLight);
    assert_eq!(results[0].path(), WritePath::GroupedLight);
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 40.0);
    assert!(matches!(results[0].state(), TargetState::Grouped(_)));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_fans_out_to_member_lights_when_off_members_turn_on() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("member put requests", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2")
                    == 1
        });
        state_for_emitter.emit_update(
            "evt-fanout-on",
            vec![
                json!({"id": "light-1", "type": "light", "on": {"on": true}}),
                json!({"id": "light-2", "type": "light", "on": {"on": true}}),
            ],
        );
    });
    let results = backend
        .set_targets(&[write_name(
            "Living Room",
            Some(TargetKind::Room),
            LightState::new()
                .with_on(true)
                .with_dynamics(DynamicsState::new().with_duration(250)),
        )])
        .expect("fan out");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert_eq!(results[0].resource_type(), ResourceType::Light);
    assert_eq!(results[0].path(), WritePath::Lights);
    assert!(results[0].verified());
    assert!(matches!(results[0].state(), TargetState::Light(_)));
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert_eq!(results[1].resource_type(), ResourceType::Light);
    assert_eq!(results[1].path(), WritePath::Lights);
    assert!(results[1].verified());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_uses_grouped_light_when_no_members_are_off() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let results = backend
        .set_targets(&[write_name(
            "Living Room",
            Some(TargetKind::Room),
            LightState::new().with_on(true),
        )])
        .expect("grouped on");
    assert_eq!(results.len(), 1);
    assert_eq!(results[0].resource_id(), &resource_id("grouped-1"));
    assert_eq!(results[0].resource_type(), ResourceType::GroupedLight);
    assert_eq!(results[0].path(), WritePath::GroupedLight);
    assert!(results[0].verified());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_fans_out_when_group_has_no_grouped_light() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 80.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let results = backend
        .set_targets(&[write_name(
            "Living Room",
            Some(TargetKind::Room),
            LightState::new().with_on(true),
        )])
        .expect("fan out without grouped light");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert_eq!(results[0].path(), WritePath::Lights);
    assert_eq!(results[1].path(), WritePath::Lights);
    assert!(results[0].verified());
    assert!(results[1].verified());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_rejects_light_only_state_for_group_targets() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_with_lights_json("room-1", "Living Room", &["light-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let gradient = GradientState::new(vec![
        GradientPoint::new(ColorState::new(XyColor::new(0.3, 0.4).expect("xy"))),
        GradientPoint::new(ColorState::new(XyColor::new(0.5, 0.6).expect("xy"))),
    ])
    .expect("gradient");
    let cases = [
        (
            LightState::new().with_gradient(gradient),
            "target 1: grouped light state does not support gradient",
        ),
        (
            LightState::new().with_effects(EffectsState::new(Effect::Prism)),
            "target 1: grouped light state does not support effects",
        ),
        (
            LightState::new().with_dynamics(DynamicsState::new().with_speed(0.5).expect("speed")),
            "target 1: grouped light dynamics supports duration only",
        ),
    ];
    for (state, message) in cases {
        let error = backend
            .set_targets(&[write_name("Living Room", Some(TargetKind::Room), state)])
            .expect_err("light-only group state");
        assert_eq!(error.category(), ErrorCategory::Validation);
        assert_eq!(error.context(), message);
    }
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_shares_one_confirmation_deadline_across_targets() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 30.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(700), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("shared deadline puts", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2")
                    == 1
        });
        std::thread::sleep(Duration::from_millis(450));
        state_for_emitter.emit_update(
            "evt-shared-first",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true}
            })],
        );
        std::thread::sleep(Duration::from_millis(550));
        state_for_emitter.emit_update(
            "evt-shared-second",
            vec![json!({
                "id": "light-2",
                "type": "light",
                "on": {"on": true}
            })],
        );
    });
    let started = Instant::now();
    let results = backend
        .set_targets(&[
            write_id("light-1", LightState::new().with_on(true)),
            write_id("light-2", LightState::new().with_on(true)),
        ])
        .expect("set targets");
    let elapsed = started.elapsed();
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert!(results[0].verified());
    assert!(!results[1].verified());
    assert!(elapsed < Duration::from_millis(950));
    harness.shutdown().expect("shutdown");
    server.stop();
}

struct StepClock {
    current: Mutex<u64>,
}

impl StepClock {
    fn new(start: u64) -> Self {
        Self {
            current: Mutex::new(start),
        }
    }
}

impl Clock for StepClock {
    fn now(&self) -> SystemTime {
        let mut current = self.current.lock().expect("clock lock");
        let value = *current;
        *current += 1;
        UNIX_EPOCH + Duration::from_millis(value)
    }
}

#[test]
fn fresh_light_and_group_reads_force_live_fetches_and_report_live_source() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 77.0),
        room_json(),
        grouped_light_json_with_brightness(88.0),
    ]);
    let light = backend
        .get_light_fresh(&resource_id("light-1"), true, None)
        .expect("fresh light");
    assert_eq!(light.source(), HueReadSource::Live);
    assert_eq!(light.value().on().on(), true);
    assert_eq!(
        light.value().dimming().map(|dimming| dimming.brightness()),
        Some(77.0)
    );
    assert_eq!(
        light.freshness().get("light-1").map(|freshness| freshness.source()),
        Some(HueReadSource::Live)
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    let group = backend
        .get_group_fresh(&resource_id("room-1"), true, None)
        .expect("fresh group");
    assert_eq!(group.source(), HueReadSource::Live);
    assert_eq!(
        group
            .value()
            .grouped_light()
            .and_then(|light| light.dimming())
            .map(|dimming| dimming.brightness()),
        Some(88.0)
    );
    let list = backend
        .list_lights_fresh(true, None)
        .expect("fresh list");
    assert_eq!(list.source(), HueReadSource::Live);
    assert_eq!(
        list.value()
            .first()
            .and_then(|light| light.dimming())
            .map(|dimming| dimming.brightness()),
        Some(77.0)
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn max_age_ms_serves_young_cache_and_refreshes_older_or_missing_snapshots() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let clock = Arc::new(StepClock::new(10_000_000));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let fresh = backend
        .get_light_fresh(&resource_id("light-1"), false, Some(5_000_000))
        .expect("young cache light");
    assert_eq!(fresh.source(), HueReadSource::Cache);
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 55.0),
        room_json(),
        grouped_light_json(),
    ]);
    let stale = backend
        .get_light_fresh(&resource_id("light-1"), false, Some(0))
        .expect("expired cache light");
    assert_eq!(stale.source(), HueReadSource::Live);
    assert_eq!(stale.value().on().on(), true);
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    let group_young = backend
        .get_group_fresh(&resource_id("room-1"), false, Some(5_000_000))
        .expect("young cache group");
    assert_eq!(group_young.source(), HueReadSource::Cache);
    let group_expired = backend
        .get_group_fresh(&resource_id("room-1"), false, Some(0))
        .expect("expired cache group");
    assert_eq!(group_expired.source(), HueReadSource::Live);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_as_of_advances_when_grouped_light_state_changes() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let clock = Arc::new(StepClock::new(1_000_000));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let first = backend
        .get_group(&resource_id("room-1"))
        .expect("first group");
    let first_as_of = first.as_of().to_owned();
    let first_freshness = first
        .freshness()
        .get("room-1")
        .expect("group freshness")
        .clone();
    assert_eq!(first_freshness.source(), HueReadSource::Cache);
    assert!(!first_freshness.stale());
    assert!(first_as_of >= first_freshness.as_of().to_owned());

    server.state.emit_update(
        "evt-grouped-ramp",
        vec![json!({
            "id": "grouped-1",
            "type": "grouped_light",
            "dimming": {"brightness": 77.0}
        })],
    );
    wait_until("grouped brightness update", Duration::from_secs(2), || {
        backend
            .get_group(&resource_id("room-1"))
            .map(|group| group.value().grouped_light().map(|light| {
                light.dimming().map(|dimming| dimming.brightness()) == Some(77.0)
            }).unwrap_or(false))
            .unwrap_or(false)
    });
    let second = backend
        .get_group(&resource_id("room-1"))
        .expect("second group");
    assert!(second.as_of() > first_as_of.as_str());
    assert_ne!(second.as_of(), first.as_of());
    assert_eq!(second.source(), HueReadSource::Cache);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn list_light_rows_report_mixed_age_freshness_and_stale_flags() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", false, 30.0),
    ]);
    let clock = Arc::new(StepClock::new(2_000_000));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.emit_update(
        "evt-light-1-change",
        vec![json!({
            "id": "light-1",
            "type": "light",
            "dimming": {"brightness": 60.0}
        })],
    );
    wait_until("light-1 update", Duration::from_secs(2), || {
        backend
            .get_light(&resource_id("light-1"))
            .map(|light| {
                light
                    .value()
                    .dimming()
                    .map(|dimming| dimming.brightness())
                    == Some(60.0)
            })
            .unwrap_or(false)
    });
    let lights = backend.list_lights().expect("lights");
    let freshness = lights.freshness();
    let fresh = freshness.get("light-1").expect("light-1 freshness");
    let stale = freshness.get("light-2").expect("light-2 freshness");
    assert_eq!(fresh.source(), HueReadSource::Cache);
    assert_eq!(stale.source(), HueReadSource::Cache);
    assert!(!fresh.stale());
    assert!(stale.stale());
    assert!(fresh.as_of() > stale.as_of());
    let list_as_of = lights.as_of().to_owned();
    assert_eq!(list_as_of.as_str(), fresh.as_of());

    let rows = execute_tool(
        backend.as_ref(),
        LIST_LIGHTS_TOOL,
        &json!({}),
    );
    assert!(!rows.is_error());
    let value: Value = serde_json::from_str(rows.content()).expect("rows json");
    assert_eq!(value["result"]["lights"][0]["stale"], false);
    assert_eq!(value["result"]["lights"][0]["source"], "cache");
    assert_eq!(value["result"]["lights"][0]["as_of"], fresh.as_of());
    assert_eq!(value["result"]["lights"][1]["stale"], true);
    assert_eq!(value["result"]["lights"][1]["as_of"], stale.as_of());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn verify_false_returns_unverified_without_waiting_or_attempts() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(700), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let started = Instant::now();
    let result = backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new().with_on(true),
            Verification::disabled(),
        )
        .expect("set light");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_millis(200));
    assert!(!result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedUnverified);
    assert_eq!(result.reason(), WriteReason::VerificationDisabled);
    assert!(result.verification_attempts().is_empty());
    assert!(result.confirmed_at().is_none());
    assert_eq!(result.observed()["on"]["on"], false);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn verify_window_records_poll_attempts_and_confirmed_at() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(700), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("light put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        std::thread::sleep(Duration::from_millis(45));
        state_for_emitter.emit_update(
            "evt-verify-window",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true}
            })],
        );
    });
    let result = backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new().with_on(true),
            Verification::enabled_with(15, Some(500)),
        )
        .expect("set light");
    emitter.join().expect("join emitter");
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(result.reason(), WriteReason::Confirmed);
    assert!(result.confirmed_at().is_some());
    let attempts = result.verification_attempts();
    assert!(attempts.len() >= 2, "attempts: {}", attempts.len());
    assert_eq!(attempts[0].observed()["on"]["on"], false);
    assert_eq!(attempts.last().expect("last attempt").observed()["on"]["on"], true);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn verify_window_expiry_reports_attempts_and_unconfirmed_reason() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(700), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let result = backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new().with_on(true),
            Verification::enabled_with(15, Some(60)),
        )
        .expect("set light");
    assert!(!result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedUnverified);
    assert_eq!(result.reason(), WriteReason::NoStateEcho);
    assert!(result.confirmed_at().is_none());
    let attempts = result.verification_attempts();
    assert!(attempts.len() >= 2, "attempts: {}", attempts.len());
    assert_eq!(attempts[0].observed()["on"]["on"], false);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_reports_partial_put_failure_and_confirmed_target() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 30.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.fail_next_puts(1);
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("second light put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
        });
        state_for_emitter.emit_update(
            "evt-partial-second",
            vec![json!({
                "id": "light-2",
                "type": "light",
                "on": {"on": true}
            })],
        );
    });
    let results = backend
        .set_targets(&[
            write_id("light-1", LightState::new().with_on(true)),
            write_id("light-2", LightState::new().with_on(true)),
        ])
        .expect("partial results");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert_eq!(results[0].path(), WritePath::Lights);
    assert!(!results[0].verified());
    let error = results[0].error().expect("first target error");
    assert_eq!(error.category(), ErrorCategory::Http);
    assert_eq!(error.status_code(), Some(400));
    assert_eq!(results[0].observed()["on"]["on"], false);
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert_eq!(results[1].path(), WritePath::Lights);
    assert!(results[1].verified());
    assert!(results[1].error().is_none());
    assert_eq!(results[1].observed()["on"]["on"], true);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn set_targets_rejects_duplicates_that_resolve_to_the_same_resource() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let error = backend
        .set_targets(&[
            write_id("light-1", LightState::new().with_on(true)),
            write_name(
                "Desk",
                Some(TargetKind::Light),
                LightState::new().with_on(true),
            ),
        ])
        .expect_err("resolved duplicate");
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert_eq!(error.context(), "target 2: duplicate target: light");
    assert!(!error.context().contains("light-1"));
    assert!(!error.context().contains("Desk"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_factor_rounds_half_up_and_applies_multiplier() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 33.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("factor puts", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-factor",
            vec![
                json!({"id": "light-1", "type": "light", "dimming": {"brightness": 10.0}}),
                json!({"id": "light-2", "type": "light", "dimming": {"brightness": 17.0}}),
            ],
        );
    });
    let results = backend
        .adjust_brightness(
            &[selector_id("light-1"), selector_id("light-2")],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust factor");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert_eq!(results[0].path(), WritePath::Lights);
    assert!(!results[0].skipped());
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 10.0);
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert!(results[1].verified());
    assert_eq!(results[1].observed()["dimming"]["brightness"], 17.0);
    match results[0].state() {
        TargetState::Light(state) => {
            assert!(state.on().is_none());
            assert_eq!(state.dimming().expect("dimming").brightness(), 10.0);
            assert_eq!(
                state.dynamics().expect("dynamics").duration_ms(),
                Some(0)
            );
        }
        other => panic!("unexpected state: {other:?}"),
    }
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_factor_clamps_to_brightness_bounds() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-high", "High", true, 70.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("factor high put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-high") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-high-clamp",
            vec![json!({"id": "light-high", "type": "light", "dimming": {"brightness": 100.0}})],
        );
    });
    let high = backend
        .adjust_brightness(
            &[selector_id("light-high")],
            BrightnessAdjustment::Factor(2.0),
            0,
            false,
        )
        .expect("adjust high");
    emitter.join().expect("join emitter");
    assert_eq!(high.len(), 1);
    assert!(high[0].verified());
    assert_eq!(high[0].observed()["dimming"]["brightness"], 100.0);

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("factor zero put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-high") == 2
        });
        state_for_emitter.emit_update(
            "evt-adjust-low-clamp",
            vec![json!({"id": "light-high", "type": "light", "dimming": {"brightness": 0.0}})],
        );
    });
    let low = backend
        .adjust_brightness(
            &[selector_id("light-high")],
            BrightnessAdjustment::Factor(0.0),
            0,
            false,
        )
        .expect("adjust low");
    emitter.join().expect("join emitter");
    assert_eq!(low.len(), 1);
    assert!(low[0].verified());
    assert_eq!(low[0].observed()["dimming"]["brightness"], 0.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_delta_math_rounds_and_clamps() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 40.0),
        light_json("light-2", "Lamp", true, 90.0),
        light_json("light-3", "Low", true, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("delta puts", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-3") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-delta",
            vec![
                json!({"id": "light-1", "type": "light", "dimming": {"brightness": 15.0}}),
                json!({"id": "light-2", "type": "light", "dimming": {"brightness": 65.0}}),
                json!({"id": "light-3", "type": "light", "dimming": {"brightness": 0.0}}),
            ],
        );
    });
    let results = backend
        .adjust_brightness(
            &[
                selector_id("light-1"),
                selector_id("light-2"),
                selector_id("light-3"),
            ],
            BrightnessAdjustment::Delta(-25.5),
            0,
            false,
        )
        .expect("adjust delta");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 3);
    assert!(results.iter().all(|result| result.verified()));
    assert_eq!(results[0].observed()["dimming"]["brightness"], 15.0);
    assert_eq!(results[1].observed()["dimming"]["brightness"], 65.0);
    assert_eq!(results[2].observed()["dimming"]["brightness"], 0.0);

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("delta clamp put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 2
        });
        state_for_emitter.emit_update(
            "evt-adjust-delta-high",
            vec![json!({"id": "light-1", "type": "light", "dimming": {"brightness": 100.0}})],
        );
    });
    let clamped = backend
        .adjust_brightness(
            &[selector_id("light-1")],
            BrightnessAdjustment::Delta(100.0),
            0,
            false,
        )
        .expect("adjust delta high");
    emitter.join().expect("join emitter");
    assert_eq!(clamped.len(), 1);
    assert!(clamped[0].verified());
    assert_eq!(clamped[0].observed()["dimming"]["brightness"], 100.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_expands_room_and_zone_targets_to_member_lights() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 40.0),
        light_json("light-3", "Hall Light", true, 60.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
        zone_with_lights_json("zone-1", "Hall", &["light-3"]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("group expansion puts", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
                && state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-3") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-groups",
            vec![
                json!({"id": "light-1", "type": "light", "dimming": {"brightness": 10.0}}),
                json!({"id": "light-2", "type": "light", "dimming": {"brightness": 20.0}}),
                json!({"id": "light-3", "type": "light", "dimming": {"brightness": 30.0}}),
            ],
        );
    });
    let results = backend
        .adjust_brightness(
            &[
                selector_name("living room", Some(TargetKind::Room)),
                selector_name("Hall", Some(TargetKind::Zone)),
            ],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust groups");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 3);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert_eq!(results[2].resource_id(), &resource_id("light-3"));
    assert!(results.iter().all(|result| result.verified()));
    assert!(results
        .iter()
        .all(|result| result.path() == WritePath::Lights));
    assert_eq!(results[0].observed()["dimming"]["brightness"], 10.0);
    assert_eq!(results[1].observed()["dimming"]["brightness"], 20.0);
    assert_eq!(results[2].observed()["dimming"]["brightness"], 30.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/grouped_light/grouped-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_skips_off_lights_by_default_and_reports_skipped() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Off", false, 30.0),
        light_json("light-2", "On", true, 40.0),
        room_with_lights_json("room-1", "Living Room", &["light-1", "light-2"]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("skip adjust put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-skip",
            vec![json!({"id": "light-2", "type": "light", "dimming": {"brightness": 20.0}})],
        );
    });
    let results = backend
        .adjust_brightness(
            &[selector_name("Living Room", Some(TargetKind::Room))],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust skipping off");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert_eq!(results[0].resource_id(), &resource_id("light-1"));
    assert!(results[0].skipped());
    assert!(!results[0].verified());
    assert!(results[0].error().is_none());
    assert_eq!(results[0].observed()["on"]["on"], false);
    assert_eq!(results[0].observed()["dimming"]["brightness"], 30.0);
    assert_eq!(results[1].resource_id(), &resource_id("light-2"));
    assert!(!results[1].skipped());
    assert!(results[1].verified());
    assert_eq!(results[1].observed()["dimming"]["brightness"], 20.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_include_off_adjusts_off_light_without_turning_on() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Off", false, 30.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("include off put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-include-off",
            vec![json!({"id": "light-1", "type": "light", "dimming": {"brightness": 15.0}})],
        );
    });
    let results = backend
        .adjust_brightness(
            &[selector_id("light-1")],
            BrightnessAdjustment::Factor(0.5),
            250,
            true,
        )
        .expect("adjust include off");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    assert!(!results[0].skipped());
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 15.0);
    assert_eq!(results[0].observed()["on"]["on"], false);
    match results[0].state() {
        TargetState::Light(state) => {
            assert!(state.on().is_none());
            assert_eq!(state.dimming().expect("dimming").brightness(), 15.0);
            assert_eq!(
                state.dynamics().expect("dynamics").duration_ms(),
                Some(250)
            );
        }
        other => panic!("unexpected state: {other:?}"),
    }
    let light = backend
        .get_light(&resource_id("light-1"))
        .expect("light")
        .into_value();
    assert!(!light.on().on());
    assert_eq!(light.dimming().expect("dimming").brightness(), 15.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_confirms_after_member_light_events() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 20.0),
        scene_with_actions_json(
            "scene-1",
            vec![
                scene_action_json(
                    "light-1",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
                scene_action_json(
                    "light-2",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
            ],
        ),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("scene recall put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/scene/scene-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-recall-confirm",
            vec![
                json!({
                    "id": "light-1",
                    "type": "light",
                    "on": {"on": true},
                    "dimming": {"brightness": 42.0}
                }),
                json!({
                    "id": "light-2",
                    "type": "light",
                    "on": {"on": true},
                    "dimming": {"brightness": 42.0}
                }),
            ],
        );
    });
    let result = backend
        .recall_scene(
            &resource_id("scene-1"),
            &SceneRecall::new(RecallAction::Active),
        )
        .expect("recall scene");
    emitter.join().expect("join emitter");
    assert!(result.verified());
    assert_eq!(result.resource_id(), &resource_id("scene-1"));
    assert_eq!(result.resource_type(), ResourceType::Scene);
    assert_eq!(result.recall().action(), RecallAction::Active);
    assert_eq!(result.lights().len(), 2);
    assert_eq!(result.lights()[0].resource_id(), &resource_id("light-1"));
    assert!(result.lights()[0].verified());
    assert_eq!(result.lights()[0].observed()["on"]["on"], true);
    assert_eq!(result.lights()[0].observed()["dimming"]["brightness"], 42.0);
    assert_eq!(result.lights()[1].resource_id(), &resource_id("light-2"));
    assert!(result.lights()[1].verified());
    assert_eq!(result.lights()[1].observed()["on"]["on"], true);
    assert_eq!(result.lights()[1].observed()["dimming"]["brightness"], 42.0);
    assert!(result.diagnostics().is_empty());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/scene/scene-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_already_matching_members_confirm_without_events() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
        light_json("light-2", "Lamp", true, 42.0),
        scene_with_actions_json(
            "scene-1",
            vec![
                scene_action_json(
                    "light-1",
                    json!({
                        "on": {"on": true},
                        "dimming": {"brightness": 42.0},
                        "color_temperature": {"mirek": 300},
                        "color": {"xy": {"x": 0.3, "y": 0.4}},
                    }),
                ),
                scene_action_json(
                    "light-2",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
            ],
        ),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let result = backend
        .recall_scene(
            &resource_id("scene-1"),
            &SceneRecall::new(RecallAction::Active),
        )
        .expect("recall scene");
    assert!(result.verified(), "{result:?}");
    assert_eq!(result.lights().len(), 2);
    assert!(result.lights().iter().all(|light| light.verified()), "{result:?}");
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/scene/scene-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-2"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_partial_confirmation_reports_confirmed_and_unconfirmed_lights() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 20.0),
        scene_with_actions_json(
            "scene-1",
            vec![
                scene_action_json(
                    "light-1",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
                scene_action_json(
                    "light-2",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
            ],
        ),
    ]);
    let harness = server.harness_with(Duration::from_millis(300), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("scene recall partial put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/scene/scene-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-recall-partial",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true},
                "dimming": {"brightness": 42.0}
            })],
        );
    });
    let result = backend
        .recall_scene(
            &resource_id("scene-1"),
            &SceneRecall::new(RecallAction::Active),
        )
        .expect("recall scene");
    emitter.join().expect("join emitter");
    assert!(!result.verified());
    assert_eq!(result.lights().len(), 2);
    assert!(result.lights()[0].verified());
    assert_eq!(result.lights()[0].observed()["on"]["on"], true);
    assert_eq!(result.lights()[0].observed()["dimming"]["brightness"], 42.0);
    assert!(!result.lights()[1].verified());
    assert_eq!(result.lights()[1].observed()["on"]["on"], false);
    assert_eq!(result.lights()[1].observed()["dimming"]["brightness"], 20.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_unconfirmed_timeout_reports_observed_light() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        scene_with_actions_json(
            "scene-1",
            vec![scene_action_json(
                "light-1",
                json!({"on": {"on": true}, "dimming": {"brightness": 55.0}}),
            )],
        ),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let outcome = execute_tool(
        backend.as_ref(),
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert!(!outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["verified"], false);
    assert_eq!(value["result"]["status"], "applied_unverified");
    assert_eq!(value["result"]["results"][0]["resource_id"], "light-1");
    assert_eq!(value["result"]["results"][0]["verified"], false);
    assert_eq!(value["result"]["results"][0]["status"], "applied_unverified");
    assert_eq!(value["result"]["results"][0]["reason"], "no_state_echo");
    assert_eq!(value["result"]["results"][0]["observed"]["on"]["on"], false);
    assert_eq!(
        value["result"]["results"][0]["observed"]["dimming"]["brightness"],
        20.0
    );
    assert!(value["result"].get("diagnostics").is_none());
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_disconnected_listener_confirms_with_live_gets() {
    let actions = vec![
        scene_action_json(
            "light-1",
            json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
        ),
        scene_action_json(
            "light-2",
            json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
        ),
    ];
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 20.0),
        scene_with_actions_json("scene-1", actions.clone()),
    ]);
    let harness = server.harness_with(
        Duration::from_secs(1),
        RetryPolicy::new(1, Duration::from_secs(30), Duration::from_secs(30)).expect("reconnect"),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.close_streams();
    wait_disconnected(&harness);
    server.state.set_recall_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
        light_json("light-2", "Lamp", true, 42.0),
        scene_with_actions_json("scene-1", actions),
    ]);
    let result = backend
        .recall_scene(
            &resource_id("scene-1"),
            &SceneRecall::new(RecallAction::Active),
        )
        .expect("recall scene");
    assert!(result.verified());
    assert_eq!(result.lights().len(), 2);
    assert!(result.lights().iter().all(|light| light.verified()));
    assert_eq!(result.lights()[0].observed()["on"]["on"], true);
    assert_eq!(result.lights()[0].observed()["dimming"]["brightness"], 42.0);
    assert_eq!(result.lights()[1].observed()["on"]["on"], true);
    assert_eq!(result.lights()[1].observed()["dimming"]["brightness"], 42.0);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/scene/scene-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-2"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn recall_scene_dimming_argument_overrides_expected_member_brightness() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
        scene_with_actions_json(
            "scene-1",
            vec![scene_action_json(
                "light-1",
                json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
            )],
        ),
    ]);
    let harness = server.harness_with(Duration::from_millis(300), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("scene recall dimming put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/scene/scene-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-recall-dimming",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "dimming": {"brightness": 30.0}
            })],
        );
    });
    let recall = SceneRecall::new(RecallAction::Active)
        .with_dimming(DimmingState::new(30.0).expect("dimming"));
    let result = backend
        .recall_scene(&resource_id("scene-1"), &recall)
        .expect("recall scene");
    emitter.join().expect("join emitter");
    assert!(result.verified());
    assert_eq!(result.lights().len(), 1);
    assert!(result.lights()[0].verified());
    assert_eq!(result.lights()[0].observed()["dimming"]["brightness"], 30.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_reads_confirmed_cache_brightness() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.emit_update(
        "evt-adjust-cache",
        vec![json!({"id": "light-1", "type": "light", "dimming": {"brightness": 80.0}})],
    );
    wait_until("cache brightness update", Duration::from_secs(2), || {
        backend
            .get_light(&resource_id("light-1"))
            .map(|light| {
                light
                    .into_value()
                    .dimming()
                    .is_some_and(|dimming| dimming.brightness() == 80.0)
            })
            .unwrap_or(false)
    });
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("cache adjust put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-cache-result",
            vec![json!({"id": "light-1", "type": "light", "dimming": {"brightness": 40.0}})],
        );
    });
    let results = backend
        .adjust_brightness(
            &[selector_id("light-1")],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust cache");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    assert!(results[0].verified());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 40.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_reports_partial_put_failure_and_confirmed_target() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        light_json("light-2", "Lamp", true, 40.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.fail_next_puts(1);
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("partial adjust put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-2") == 1
        });
        state_for_emitter.emit_update(
            "evt-adjust-partial",
            vec![json!({"id": "light-2", "type": "light", "dimming": {"brightness": 20.0}})],
        );
    });
    let results = backend
        .adjust_brightness(
            &[selector_id("light-1"), selector_id("light-2")],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust partial");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert!(!results[0].verified());
    let error = results[0].error().expect("first target error");
    assert_eq!(error.category(), ErrorCategory::Http);
    assert_eq!(error.status_code(), Some(400));
    assert_eq!(results[0].observed()["dimming"]["brightness"], 20.0);
    assert!(results[1].verified());
    assert!(results[1].error().is_none());
    assert_eq!(results[1].observed()["dimming"]["brightness"], 20.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_unconfirmed_target_reports_observed_cache() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(300), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let results = backend
        .adjust_brightness(
            &[selector_id("light-1")],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect("adjust unconfirmed");
    assert_eq!(results.len(), 1);
    assert!(!results[0].skipped());
    assert!(!results[0].verified());
    assert!(results[0].error().is_none());
    assert_eq!(results[0].observed()["dimming"]["brightness"], 20.0);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn adjust_brightness_rejects_missing_brightness_empty_group_and_duplicates() {
    let mut no_dimming = light_json("light-nodim", "No Dim", true, 0.0);
    no_dimming
        .as_object_mut()
        .expect("light object")
        .remove("dimming");
    let server = TestBridge::start(vec![
        bridge_json(),
        no_dimming,
        light_json("light-1", "Desk", true, 20.0),
        room_with_lights_json("room-1", "Living Room", &["light-1"]),
        room_with_lights_json("room-empty", "Empty", &[]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let missing = backend
        .adjust_brightness(
            &[selector_id("light-nodim")],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect_err("missing brightness");
    assert_eq!(missing.category(), ErrorCategory::Validation);
    assert_eq!(missing.context(), "target 1: light has no brightness");
    let empty = backend
        .adjust_brightness(
            &[selector_name("Empty", Some(TargetKind::Room))],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect_err("empty group");
    assert_eq!(empty.category(), ErrorCategory::Validation);
    assert_eq!(empty.context(), "target 1: group has no member lights");
    let duplicate = backend
        .adjust_brightness(
            &[
                selector_id("light-1"),
                selector_name("Living Room", Some(TargetKind::Room)),
            ],
            BrightnessAdjustment::Factor(0.5),
            0,
            false,
        )
        .expect_err("duplicate expanded target");
    assert_eq!(duplicate.category(), ErrorCategory::Validation);
    assert_eq!(duplicate.context(), "target 2: duplicate target: light");
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

struct SequenceClock {
    times: Mutex<VecDeque<SystemTime>>,
}

impl SequenceClock {
    fn new() -> Self {
        Self {
            times: Mutex::new(VecDeque::new()),
        }
    }

    fn reset(&self, millis: &[u64]) {
        let mut times = self.times.lock().expect("clock lock");
        times.clear();
        for value in millis {
            times.push_back(UNIX_EPOCH + Duration::from_millis(*value));
        }
    }
}

impl Clock for SequenceClock {
    fn now(&self) -> SystemTime {
        self.times
            .lock()
            .expect("clock lock")
            .pop_front()
            .unwrap_or(UNIX_EPOCH)
    }
}

struct WarningLog {
    messages: Mutex<Vec<String>>,
}

impl WarningLog {
    fn new() -> Self {
        Self {
            messages: Mutex::new(Vec::new()),
        }
    }

    fn sink(self: &Arc<Self>) -> Arc<dyn Fn(&str) + Send + Sync> {
        let log = self.clone();
        Arc::new(move |message: &str| {
            log.messages
                .lock()
                .expect("warnings lock")
                .push(message.to_owned());
        })
    }

    fn messages(&self) -> Vec<String> {
        self.messages.lock().expect("warnings lock").clone()
    }
}

struct FailingMetricsLogger;

impl ToolMetricsLogger for FailingMetricsLogger {
    fn log(&self, _record: &ToolMetricsRecord) -> Result<(), ToolMetricsError> {
        Err(ToolMetricsError::Write {
            path: "test-metrics".to_owned(),
            message: "disk full".to_owned(),
        })
    }
}

fn metric_values(logger: &MemoryToolMetricsLogger) -> Vec<Value> {
    logger
        .lines()
        .into_iter()
        .map(|line| serde_json::from_str(&line).expect("metrics json line"))
        .collect()
}

fn assert_metric_shape(record: &Value) {
    let object = record.as_object().expect("record object");
    let mut keys: Vec<&String> = object.keys().collect();
    keys.sort();
    assert_eq!(
        keys,
        vec![
            "accept_ms",
            "event_ms",
            "outcome",
            "put_count",
            "target_count",
            "tool",
            "total_ms"
        ]
    );
}

#[test]
fn tool_metrics_records_single_write_phases_from_injected_clock() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1100, 1250, 1400]);
    let outcome = executor.execute_json(
        SET_LIGHT_TOOL,
        &json!({"id": "light-1", "state": {"on": {"on": false}}}).to_string(),
    );
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_metric_shape(&records[0]);
    assert_eq!(records[0]["tool"], json!("hue_set_light"));
    assert_eq!(records[0]["target_count"], json!(1));
    assert_eq!(records[0]["put_count"], json!(1));
    assert_eq!(records[0]["accept_ms"], json!(100));
    assert_eq!(records[0]["event_ms"], json!(150));
    assert_eq!(records[0]["total_ms"], json!(400));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_records_composite_target_and_put_counts() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Lamp", false, 20.0),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1100, 1250, 1400]);
    let outcome = executor.execute_json(
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {"target": {"id": "light-1"}, "state": {"on": {"on": false}}},
                {"target": {"id": "light-2"}, "state": {"on": {"on": false}}}
            ]
        })
        .to_string(),
    );
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_metric_shape(&records[0]);
    assert_eq!(records[0]["tool"], json!("hue_set"));
    assert_eq!(records[0]["target_count"], json!(2));
    assert_eq!(records[0]["put_count"], json!(2));
    assert_eq!(records[0]["accept_ms"], json!(100));
    assert_eq!(records[0]["event_ms"], json!(150));
    assert_eq!(records[0]["total_ms"], json!(400));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(server.state.count_requests("PUT", "/clip/v2/resource/light/light-1"), 1);
    assert_eq!(server.state.count_requests("PUT", "/clip/v2/resource/light/light-2"), 1);
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_records_skipped_adjust_target_without_put() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1300]);
    let outcome = executor.execute_json(
        HUE_ADJUST_TOOL,
        &json!({
            "targets": [{"id": "light-1"}],
            "brightness_delta": 10
        })
        .to_string(),
    );
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_metric_shape(&records[0]);
    assert_eq!(records[0]["tool"], json!("hue_adjust"));
    assert_eq!(records[0]["target_count"], json!(1));
    assert_eq!(records[0]["put_count"], json!(0));
    assert_eq!(records[0]["accept_ms"], json!(0));
    assert_eq!(records[0]["event_ms"], json!(0));
    assert_eq!(records[0]["total_ms"], json!(300));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_records_recall_timings_and_target_count() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
        scene_with_actions_json(
            "scene-1",
            vec![scene_action_json(
                "light-1",
                json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
            )],
        ),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1100, 1250, 1400]);
    let outcome = executor.execute_json(
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}).to_string(),
    );
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_metric_shape(&records[0]);
    assert_eq!(records[0]["tool"], json!("hue_recall_scene"));
    assert_eq!(records[0]["target_count"], json!(1));
    assert_eq!(records[0]["put_count"], json!(1));
    assert_eq!(records[0]["accept_ms"], json!(100));
    assert_eq!(records[0]["event_ms"], json!(150));
    assert_eq!(records[0]["total_ms"], json!(400));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/scene/scene-1"),
        1
    );
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_records_live_read_total_time_without_write_counts() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    server.state.add_resource(light_json("light-2", "New", true, 33.0));
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1100, 1250, 1400]);
    let outcome = executor.execute_json(GET_LIGHT_TOOL, &json!({"id": "light-2"}).to_string());
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_metric_shape(&records[0]);
    assert_eq!(records[0]["tool"], json!("hue_get_light"));
    assert_eq!(records[0]["target_count"], json!(0));
    assert_eq!(records[0]["put_count"], json!(0));
    assert_eq!(records[0]["accept_ms"], json!(0));
    assert_eq!(records[0]["event_ms"], json!(0));
    assert_eq!(records[0]["total_ms"], json!(400));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-2"),
        1
    );
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_records_are_ordered_and_free_of_secrets() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 50.0),
    ]);
    let clock = Arc::new(FixedClock::new(UNIX_EPOCH + Duration::from_millis(1000)));
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock, logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    let first = executor.execute_json(LIST_LIGHTS_TOOL, "{}");
    assert!(!first.is_error());
    let secret = "cfg-secret-token-value";
    let second = executor.execute_json(
        SET_LIGHT_TOOL,
        &json!({"id": "light-1", "state": {"apiToken": secret}}).to_string(),
    );
    assert!(second.is_error());
    assert_eq!(second.error_category(), Some("validation"));
    let third = executor.execute_json(secret, "{}");
    assert!(third.is_error());
    assert_eq!(third.error_category(), Some("unknown_tool"));
    let records = metric_values(&logger);
    assert_eq!(records.len(), 3);
    for record in &records {
        assert_metric_shape(record);
    }
    assert_eq!(records[0]["tool"], json!("hue_list_lights"));
    assert_eq!(records[0]["outcome"], json!("ok"));
    assert_eq!(records[0]["target_count"], json!(0));
    assert_eq!(records[0]["put_count"], json!(0));
    assert_eq!(records[1]["tool"], json!("hue_set_light"));
    assert_eq!(records[1]["outcome"], json!("validation"));
    assert_eq!(records[1]["target_count"], json!(0));
    assert_eq!(records[1]["put_count"], json!(0));
    assert_eq!(records[2]["tool"], json!("unknown"));
    assert_eq!(records[2]["outcome"], json!("unknown_tool"));
    let joined = logger.lines().join("\n");
    for forbidden in [
        secret,
        APP_KEY,
        "apiToken",
        "application_key",
        "HUE_APPLICATION_KEY",
        "HUE_BRIDGE_CERT_SHA256",
    ] {
        assert!(
            !joined.contains(forbidden),
            "secret-like value {forbidden} in metrics records: {joined}"
        );
    }
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn tool_metrics_logger_failure_warns_without_changing_tool_result() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 50.0),
    ]);
    let clock = Arc::new(FixedClock::new(UNIX_EPOCH + Duration::from_millis(1000)));
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock, Arc::new(FailingMetricsLogger), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    let outcome = executor.execute_json(LIST_LIGHTS_TOOL, "{}");
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], true);
    assert_eq!(value["result"]["lights"][0]["name"], json!("Desk"));
    let messages = warnings.messages();
    assert_eq!(messages.len(), 1);
    assert!(messages[0].contains("tool metrics log failed"));
    assert!(messages[0].contains("failed to write tool metrics log test-metrics: disk full"));
    assert!(!messages[0].contains(APP_KEY));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn file_tool_metrics_logger_appends_records_after_existing_content() {
    let base = std::env::var_os("TEST_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join(format!("hue_tool_metrics_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create metrics dir");
    let path = dir.join("tool-metrics.jsonl");
    std::fs::write(&path, "{\"existing\":true}\n").expect("existing metrics line");
    let logger = Arc::new(FileToolMetricsLogger::open(&path).expect("open metrics log"));
    assert_eq!(logger.path(), path.as_path());
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 50.0),
    ]);
    let clock = Arc::new(FixedClock::new(UNIX_EPOCH + Duration::from_millis(1000)));
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock, logger.clone(), warnings.sink());
    wait_connected(&harness);
    let executor = harness.tool_executor();
    let outcome = executor.execute_json(LIST_LIGHTS_TOOL, "{}");
    assert!(
        !outcome.is_error(),
        "unexpected error outcome: {}",
        outcome.content()
    );
    let contents = std::fs::read_to_string(&path).expect("metrics file");
    let lines: Vec<&str> = contents.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], "{\"existing\":true}");
    let record: Value = serde_json::from_str(lines[1]).expect("metrics line");
    assert_metric_shape(&record);
    assert_eq!(record["tool"], json!("hue_list_lights"));
    assert_eq!(record["outcome"], json!("ok"));
    assert_eq!(record["total_ms"], json!(0));
    assert!(warnings.messages().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
    std::fs::remove_dir_all(&dir).expect("cleanup metrics dir");
}

#[test]
fn rejected_write_reports_pre_state_and_records_no_transition() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.advisory_next_puts(1);
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(55.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(2000));
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &state, Verification::default_enabled())
        .expect("rejected write result");
    assert!(!write.verified());
    assert_eq!(write.status(), WriteStatus::Rejected);
    assert_eq!(write.reason(), WriteReason::Rejected);
    assert_eq!(
        write.diagnostics(),
        ["bridge reported communication issues".to_owned()]
    );
    assert_eq!(write.observed()["on"]["on"], false);
    assert_eq!(write.observed()["dimming"]["brightness"], 20.0);
    assert_eq!(write.pre_state(), write.observed());
    assert_eq!(write.post_state(), write.observed());
    assert!(write.changed_fields().is_empty());
    assert!(write.verification_attempts().is_empty());
    assert!(write.confirmed_at().is_none());
    assert!(write.written_at().is_some());
    let read = backend
        .get_light(&resource_id("light-1"))
        .expect("light read");
    assert!(read.transitions().is_empty());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn rejected_write_with_changed_post_state_reports_partial() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 30.0),
    ]);
    server.state.advisory_next_puts(1);
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(30.0).expect("dimming"));
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &state, Verification::default_enabled())
        .expect("partial write result");
    assert!(!write.verified());
    assert_eq!(write.status(), WriteStatus::Partial);
    assert_eq!(write.reason(), WriteReason::Rejected);
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(write.observed()["dimming"]["brightness"], 30.0);
    assert_eq!(write.changed_fields(), ["dimming", "on"]);
    assert_eq!(
        write.diagnostics(),
        ["bridge reported communication issues".to_owned()]
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn accepted_max_duration_records_transition_timing() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let write = backend
        .set_light_with_verification(
            &resource_id("light-1"),
            &LightState::new()
                .with_dimming(DimmingState::new(55.0).expect("dimming"))
                .with_dynamics(DynamicsState::new().with_duration(6_000_000)),
            Verification::disabled(),
        )
        .expect("max duration write");
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    let read = backend
        .get_light(&resource_id("light-1"))
        .expect("light read");
    let timing = read.transitions().get("light-1").expect("transition timing");
    assert_eq!(timing.duration_ms(), 6_000_000);
    assert_eq!(timing.started_at(), "2020-01-01T12:34:56.789Z");
    assert_eq!(timing.ends_at(), "2020-01-01T14:14:56.789Z");
    assert_eq!(timing.remaining_ms(), 6_000_000);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn long_transition_default_verify_cap_is_flat_not_duration_scaled() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(6_000_000));
    let started = Instant::now();
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &state, Verification::default_enabled())
        .expect("long write");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "elapsed: {elapsed:?}");
    assert!(!write.verified());
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    assert_eq!(write.reason(), WriteReason::NoStateEcho);
    assert_eq!(write.observed()["on"]["on"], false);
    assert!(write.diagnostics().is_empty());
    let read = backend
        .get_light(&resource_id("light-1"))
        .expect("light read");
    assert_eq!(
        read.transitions()
            .get("light-1")
            .expect("transition timing")
            .duration_ms(),
        6_000_000
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn verify_false_refreshes_observed_from_live_read() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.set_resources(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
    ]);
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(42.0).expect("dimming"));
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &state, Verification::disabled())
        .expect("verify false write");
    assert!(!write.verified());
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    assert_eq!(write.reason(), WriteReason::VerificationDisabled);
    assert_eq!(write.observed()["on"]["on"], true);
    assert_eq!(write.observed()["dimming"]["brightness"], 42.0);
    assert_eq!(write.post_state(), write.observed());
    assert_eq!(write.changed_fields(), ["dimming", "on"]);
    assert!(write.verification_attempts().is_empty());
    let fresh = backend
        .get_light_fresh(&resource_id("light-1"), true, None)
        .expect("fresh light");
    assert_eq!(fresh.value().on().on(), true);
    assert_eq!(
        fresh.value().dimming().expect("dimming").brightness(),
        42.0
    );
    assert_eq!(write.observed()["on"]["on"], fresh.value().on().on());
    assert_eq!(
        write.observed()["dimming"]["brightness"],
        fresh.value().dimming().expect("dimming").brightness()
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/light/light-1"),
        2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn over_cap_duration_fails_before_request_with_zero_put_metric() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
    ]);
    let clock = Arc::new(SequenceClock::new());
    let logger = Arc::new(MemoryToolMetricsLogger::new());
    let warnings = Arc::new(WarningLog::new());
    let harness = server.harness_with_metrics(clock.clone(), logger.clone(), warnings.sink());
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dynamics(DynamicsState::new().with_duration(6_000_001));
    let error = match backend.set_light(&resource_id("light-1"), &state) {
        Ok(_) => panic!("over-cap set light should fail"),
        Err(error) => error,
    };
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert!(error.context().contains("6000000"), "{}", error.context());
    let adjust_error = match backend.adjust_brightness(
        &[selector_id("light-1")],
        BrightnessAdjustment::Factor(0.5),
        6_000_001,
        false,
    ) {
        Ok(_) => panic!("over-cap adjust should fail"),
        Err(error) => error,
    };
    assert_eq!(adjust_error.category(), ErrorCategory::Validation);
    let executor = harness.tool_executor();
    clock.reset(&[1000, 1100]);
    let outcome = executor.execute_json(
        HUE_SET_TOOL,
        &json!({
            "targets": [
                {
                    "target": {"id": "light-1"},
                    "state": {"dynamics": {"duration": 6000001}}
                }
            ]
        })
        .to_string(),
    );
    assert!(outcome.is_error());
    let records = metric_values(&logger);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0]["put_count"], json!(0));
    assert_eq!(records[0]["target_count"], json!(0));
    assert_eq!(records[0]["outcome"], json!("validation"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    let read = backend
        .get_light(&resource_id("light-1"))
        .expect("light read");
    assert!(read.transitions().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduling_and_diagnostic_reads_use_cache_and_report_freshness() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let clock = Arc::new(FixedClock::new(
        UNIX_EPOCH + Duration::from_millis(1_577_882_096_789),
    ));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    let timestamp = "2020-01-01T12:34:56.789Z";

    let smart_scenes = backend.list_smart_scenes().expect("cached smart scenes");
    assert_eq!(smart_scenes.source(), HueReadSource::Cache);
    assert_eq!(smart_scenes.as_of(), timestamp);
    assert_eq!(smart_scenes.value().len(), 1);
    assert_eq!(smart_scenes.value()[0].metadata().name(), "Wake");
    assert_eq!(
        smart_scenes
            .freshness()
            .get("smart-1")
            .map(|freshness| freshness.stale()),
        Some(false)
    );
    let smart_scene = backend
        .get_smart_scene(&resource_id("smart-1"))
        .expect("cached smart scene");
    assert_eq!(smart_scene.source(), HueReadSource::Cache);
    assert_eq!(smart_scene.as_of(), timestamp);
    assert_eq!(smart_scene.value().week_timeslots().len(), 1);
    assert_eq!(
        smart_scene
            .freshness()
            .get("smart-1")
            .map(|freshness| freshness.source()),
        Some(HueReadSource::Cache)
    );

    let scripts = backend.list_behavior_scripts().expect("cached scripts");
    assert_eq!(scripts.source(), HueReadSource::Cache);
    assert_eq!(scripts.value().len(), 1);
    assert_eq!(
        scripts.value()[0]
            .configuration_schema()
            .and_then(|schema| schema.get("required")),
        Some(&json!(["duration"]))
    );
    let script = backend
        .get_behavior_script(&resource_id("script-1"))
        .expect("cached script");
    assert_eq!(script.source(), HueReadSource::Cache);
    assert_eq!(script.value().description(), Some("Fades lights slowly"));

    let instances = backend
        .list_behavior_instances()
        .expect("cached instances");
    assert_eq!(instances.source(), HueReadSource::Cache);
    assert_eq!(instances.value().len(), 1);
    assert_eq!(instances.value()[0].enabled(), Some(true));
    let instance = backend
        .get_behavior_instance(&resource_id("instance-1"))
        .expect("cached instance");
    assert_eq!(instance.source(), HueReadSource::Cache);
    assert_eq!(instance.value().status(), Some("running"));
    assert_eq!(
        instance
            .value()
            .configuration()
            .and_then(|configuration| configuration.get("duration")),
        Some(&json!(60000))
    );

    let devices = backend
        .list_resources(DiagnosticResourceType::Device)
        .expect("cached devices");
    assert_eq!(devices.source(), HueReadSource::Cache);
    assert_eq!(devices.value().len(), 1);
    assert_eq!(devices.value()[0].id(), &resource_id("device-1"));
    assert_eq!(devices.value()[0].resource_type(), "device");
    let power = backend
        .get_resource(
            DiagnosticResourceType::DevicePower,
            &resource_id("power-1"),
        )
        .expect("cached device power");
    assert_eq!(power.source(), HueReadSource::Cache);
    assert_eq!(
        power
            .value()
            .field("power_state")
            .and_then(|state| state.get("battery_level")),
        Some(&json!(87.0))
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        1
    );

    server.state.emit_update(
        "evt-smart-state",
        vec![json!({
            "id": "smart-1",
            "type": "smart_scene",
            "state": "inactive"
        })],
    );
    wait_until("smart scene event update", Duration::from_secs(2), || {
        backend
            .get_smart_scene(&resource_id("smart-1"))
            .map(|scene| scene.value().state().as_str() == "inactive")
            .unwrap_or(false)
    });
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn new_reads_refresh_live_when_disconnected_or_fresh_is_requested() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    assert_eq!(
        backend
            .get_resource(DiagnosticResourceType::Device, &resource_id("device-1"))
            .expect("cached device")
            .source(),
        HueReadSource::Cache
    );
    server.state.close_streams();
    wait_disconnected(&harness);
    server.state.set_resources(scheduling_resources(
        "Renamed Lamp",
        "inactive",
        "stopped",
    ));
    let live_scenes = backend.list_smart_scenes().expect("live smart scenes");
    assert_eq!(live_scenes.source(), HueReadSource::Live);
    assert_eq!(
        live_scenes.value()[0].state().as_str(),
        "inactive"
    );
    let live_instance = backend
        .get_behavior_instance(&resource_id("instance-1"))
        .expect("live behavior instance");
    assert_eq!(live_instance.source(), HueReadSource::Live);
    assert_eq!(live_instance.value().status(), Some("stopped"));
    let live_devices = backend
        .list_resources(DiagnosticResourceType::Device)
        .expect("live devices");
    assert_eq!(live_devices.source(), HueReadSource::Live);
    assert_eq!(
        live_devices.value()[0]
            .field("metadata")
            .and_then(|metadata| metadata.get("name")),
        Some(&json!("Renamed Lamp"))
    );
    let live_script = backend
        .get_behavior_script(&resource_id("script-1"))
        .expect("live script");
    assert_eq!(live_script.source(), HueReadSource::Live);
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn new_reads_honor_fresh_and_max_age_controls_with_live_refresh() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let clock = Arc::new(StepClock::new(10_000_000));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();

    let young = backend
        .list_smart_scenes_fresh(false, Some(5_000_000))
        .expect("young cache");
    assert_eq!(young.source(), HueReadSource::Cache);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        1
    );
    let expired = backend
        .get_smart_scene_fresh(&resource_id("smart-1"), false, Some(0))
        .expect("expired cache");
    assert_eq!(expired.source(), HueReadSource::Live);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        2
    );
    let forced = backend
        .list_behavior_instances_fresh(true, None)
        .expect("forced live instances");
    assert_eq!(forced.source(), HueReadSource::Live);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        3
    );
    let resource = backend
        .get_resource_fresh(
            DiagnosticResourceType::Device,
            &resource_id("device-1"),
            true,
            None,
        )
        .expect("forced live device");
    assert_eq!(resource.source(), HueReadSource::Live);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        4
    );
    let young_script = backend
        .get_behavior_script_fresh(&resource_id("script-1"), false, Some(5_000_000))
        .expect("young script cache");
    assert_eq!(young_script.source(), HueReadSource::Cache);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        4
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn new_list_rows_report_mixed_age_freshness_and_stale_flags() {
    let mut resources = scheduling_resources("Desk Lamp", "active", "running");
    resources.push(smart_scene_json("smart-2", "Sleep", "inactive"));
    let server = TestBridge::start(resources);
    let clock = Arc::new(StepClock::new(2_000_000));
    let harness = server.harness_with_clock(clock);
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.emit_update(
        "evt-smart-1-change",
        vec![json!({
            "id": "smart-1",
            "type": "smart_scene",
            "state": "inactive"
        })],
    );
    wait_until("smart scene update reflected", Duration::from_secs(2), || {
        backend
            .get_smart_scene(&resource_id("smart-1"))
            .map(|scene| scene.value().state().as_str() == "inactive")
            .unwrap_or(false)
    });
    let scenes = backend.list_smart_scenes().expect("smart scenes");
    let freshness = scenes.freshness();
    let fresh = freshness.get("smart-1").expect("smart-1 freshness");
    let stale = freshness.get("smart-2").expect("smart-2 freshness");
    assert_eq!(fresh.source(), HueReadSource::Cache);
    assert_eq!(stale.source(), HueReadSource::Cache);
    assert!(!fresh.stale());
    assert!(stale.stale());
    assert!(fresh.as_of() > stale.as_of());
    assert_eq!(scenes.as_of(), fresh.as_of());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduling_and_diagnostic_missing_ids_return_not_found() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    for error in [
        backend
            .get_smart_scene(&resource_id("missing-smart"))
            .expect_err("missing smart scene"),
        backend
            .get_behavior_script(&resource_id("missing-script"))
            .expect_err("missing behavior script"),
        backend
            .get_behavior_instance(&resource_id("missing-instance"))
            .expect_err("missing behavior instance"),
        backend
            .get_resource(
                DiagnosticResourceType::Device,
                &resource_id("missing-device"),
            )
            .expect_err("missing device"),
    ] {
        assert_eq!(error.category(), ErrorCategory::NotFound);
    }
    let update_resources = backend
        .list_resources(DiagnosticResourceType::DeviceSoftwareUpdate)
        .expect("empty diagnostic type");
    assert!(update_resources.value().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

fn smart_scene_create_request() -> SmartSceneCreate {
    serde_json::from_value(json!({
        "metadata": {"name": "Ramp"},
        "group": {"rid": "room-1", "rtype": "room"},
        "week_timeslots": [{
            "recurrence": ["monday"],
            "timeslots": [{
                "start_time": {"kind": "time", "time": {"hour": 7, "minute": 30}},
                "target": {"rid": "scene-1", "rtype": "scene"}
            }]
        }],
        "transition_duration": 300000,
        "recall": {"action": "activate"}
    }))
    .expect("smart scene create request")
}

fn behavior_instance_create_request(configuration: Value) -> BehaviorInstanceCreate {
    serde_json::from_value(json!({
        "script_id": "script-1",
        "enabled": true,
        "configuration": configuration
    }))
    .expect("behavior instance create request")
}

fn behavior_instance_update_request(body: Value) -> BehaviorInstanceUpdate {
    serde_json::from_value(body).expect("behavior instance update request")
}

fn scene_create_request() -> SceneCreate {
    serde_json::from_value(json!({
        "metadata": {"name": "Evening"},
        "group": {"rid": "room-1", "rtype": "room"},
        "actions": [{
            "target": {"rid": "light-1", "rtype": "light"},
            "action": {"on": {"on": true}, "dimming": {"brightness": 40.0}}
        }],
        "speed": 0.5,
        "auto_dynamic": false
    }))
    .expect("scene create request")
}

#[test]
fn smart_scene_writes_confirm_through_events_and_report_state_changes() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("smart scene post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/smart_scene") == 1
        });
        let resource = smart_scene_json("smart-new", "Ramp", "active");
        state_for_emitter.add_resource(resource.clone());
        state_for_emitter.emit_add("evt-smart-add", vec![resource]);
    });
    let created = backend
        .create_smart_scene(&smart_scene_create_request())
        .expect("create smart scene");
    emitter.join().expect("join emitter");
    assert_eq!(created.resource_id(), &resource_id("smart-new"));
    assert_eq!(created.resource_type(), ResourceType::SmartScene);
    assert!(created.verified());
    assert_eq!(created.status(), WriteStatus::AppliedVerified);
    assert_eq!(created.reason(), WriteReason::Confirmed);
    assert_eq!(created.pre_state(), &Value::Null);
    assert!(created.changed_fields().contains(&"metadata".to_owned()));
    assert!(created.written_at().is_some());
    assert!(created.confirmed_at().is_some());
    assert!(!created.verification_attempts().is_empty());
    assert_eq!(
        created.observed()["transition_duration"],
        json!(300000)
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("smart scene put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/smart_scene/smart-new") == 1
        });
        state_for_emitter.emit_update(
            "evt-smart-update",
            vec![json!({
                "id": "smart-new",
                "type": "smart_scene",
                "transition_duration": 420000
            })],
        );
    });
    let update: SmartSceneUpdate =
        serde_json::from_value(json!({"transition_duration": 420000})).expect("update");
    let updated = backend
        .update_smart_scene(&resource_id("smart-new"), &update)
        .expect("update smart scene");
    emitter.join().expect("join emitter");
    assert!(updated.verified());
    assert_eq!(updated.changed_fields(), &["transition_duration".to_owned()]);
    assert_eq!(updated.pre_state()["transition_duration"], json!(300000));
    assert_eq!(updated.post_state()["transition_duration"], json!(420000));
    assert_eq!(updated.expected(), &json!({"transition_duration": 420000}));

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("smart scene delete request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "DELETE",
                "/clip/v2/resource/smart_scene/smart-new",
            ) == 1
        });
        state_for_emitter.remove_resource("smart_scene", "smart-new");
        state_for_emitter.emit_delete(
            "evt-smart-delete",
            vec![json!({"id": "smart-new", "type": "smart_scene"})],
        );
    });
    let deleted = backend
        .delete_smart_scene(&resource_id("smart-new"))
        .expect("delete smart scene");
    emitter.join().expect("join emitter");
    assert!(deleted.verified());
    assert_eq!(deleted.observed(), &Value::Null);
    assert_eq!(deleted.post_state(), &Value::Null);
    assert_eq!(deleted.pre_state()["transition_duration"], json!(420000));
    assert!(deleted.changed_fields().contains(&"metadata".to_owned()));
    assert!(deleted.written_at().is_some());
    assert!(deleted.confirmed_at().is_some());
    assert!(!deleted.verification_attempts().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn behavior_instance_writes_validate_configuration_and_confirm() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("behavior post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/behavior_instance") == 1
        });
        let resource = behavior_instance_json("behavior-new", "running");
        state_for_emitter.add_resource(resource.clone());
        state_for_emitter.emit_add("evt-behavior-add", vec![resource]);
    });
    let created = backend
        .create_behavior_instance(&behavior_instance_create_request(
            json!({"duration": 60000}),
        ))
        .expect("create behavior instance");
    emitter.join().expect("join emitter");
    assert_eq!(created.resource_id(), &resource_id("behavior-new"));
    assert_eq!(created.resource_type(), ResourceType::BehaviorInstance);
    assert!(created.verified());
    assert_eq!(created.status(), WriteStatus::AppliedVerified);
    assert_eq!(created.observed()["configuration"]["duration"], json!(60000));
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/behavior_instance"),
        1
    );

    let invalid = backend
        .create_behavior_instance(&behavior_instance_create_request(
            json!({"duration": "long"}),
        ))
        .expect_err("invalid behavior configuration");
    assert_eq!(invalid.category(), ErrorCategory::Validation);
    assert!(
        invalid.context().contains("configuration.duration"),
        "{}",
        invalid.context()
    );
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/behavior_instance"),
        1
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("behavior put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "PUT",
                "/clip/v2/resource/behavior_instance/instance-1",
            ) == 1
        });
        state_for_emitter.emit_update(
            "evt-behavior-update",
            vec![json!({
                "id": "instance-1",
                "type": "behavior_instance",
                "enabled": false,
                "configuration": {"duration": 30000}
            })],
        );
    });
    let update = behavior_instance_update_request(json!({
        "enabled": false,
        "configuration": {"duration": 30000}
    }));
    let updated = backend
        .update_behavior_instance(&resource_id("instance-1"), &update)
        .expect("update behavior instance");
    emitter.join().expect("join emitter");
    assert!(updated.verified());
    assert_eq!(
        updated.changed_fields(),
        &["configuration".to_owned(), "enabled".to_owned()]
    );
    assert_eq!(updated.post_state()["enabled"], json!(false));

    let invalid_update = behavior_instance_update_request(json!({
        "configuration": {"other": 1}
    }));
    let error = backend
        .update_behavior_instance(&resource_id("instance-1"), &invalid_update)
        .expect_err("invalid behavior update");
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert!(error.context().contains("configuration.duration"));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/behavior_instance/instance-1"),
        1
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("behavior delete request", Duration::from_secs(2), || {
            state_for_emitter.count_requests(
                "DELETE",
                "/clip/v2/resource/behavior_instance/instance-1",
            ) == 1
        });
        state_for_emitter.remove_resource("behavior_instance", "instance-1");
        state_for_emitter.emit_delete(
            "evt-behavior-delete",
            vec![json!({"id": "instance-1", "type": "behavior_instance"})],
        );
    });
    let deleted = backend
        .delete_behavior_instance(&resource_id("instance-1"))
        .expect("delete behavior instance");
    emitter.join().expect("join emitter");
    assert!(deleted.verified());
    assert_eq!(deleted.observed(), &Value::Null);
    assert_eq!(deleted.pre_state()["enabled"], json!(false));
    assert!(deleted.changed_fields().contains(&"configuration".to_owned()));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scene_writes_confirm_through_events() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        room_json(),
        grouped_light_json(),
        scene_json(),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("scene post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/scene") == 1
        });
        let resource = json!({
            "id": "scene-new",
            "type": "scene",
            "metadata": {"name": "Evening"},
            "group": {"rid": "room-1", "rtype": "room"},
            "actions": [{
                "target": {"rid": "light-1", "rtype": "light"},
                "action": {"on": {"on": true}, "dimming": {"brightness": 40.0}}
            }],
            "speed": 0.5,
            "auto_dynamic": false
        });
        state_for_emitter.add_resource(resource.clone());
        state_for_emitter.emit_add("evt-scene-add", vec![resource]);
    });
    let created = backend
        .create_scene(&scene_create_request())
        .expect("create scene");
    emitter.join().expect("join emitter");
    assert_eq!(created.resource_id(), &resource_id("scene-new"));
    assert_eq!(created.resource_type(), ResourceType::Scene);
    assert!(created.verified());
    assert_eq!(created.status(), WriteStatus::AppliedVerified);
    for field in ["actions", "auto_dynamic", "group", "metadata", "speed"] {
        assert!(
            created.changed_fields().contains(&field.to_owned()),
            "missing changed field {field}"
        );
    }

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("scene delete request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("DELETE", "/clip/v2/resource/scene/scene-1") == 1
        });
        state_for_emitter.remove_resource("scene", "scene-1");
        state_for_emitter.emit_delete(
            "evt-scene-delete",
            vec![json!({"id": "scene-1", "type": "scene"})],
        );
    });
    let deleted = backend
        .delete_scene(&resource_id("scene-1"))
        .expect("delete scene");
    emitter.join().expect("join emitter");
    assert!(deleted.verified());
    assert_eq!(deleted.observed(), &Value::Null);
    assert_eq!(deleted.pre_state()["metadata"]["name"], json!("Relax"));
    assert!(deleted.changed_fields().contains(&"metadata".to_owned()));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduling_writes_with_verify_false_refresh_observed_unverified() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();

    server.state.remove_resource("smart_scene", "smart-1");
    let deleted = backend
        .delete_smart_scene_with_verification(
            &resource_id("smart-1"),
            Verification::disabled(),
        )
        .expect("delete smart scene unverified");
    assert!(!deleted.verified());
    assert_eq!(deleted.status(), WriteStatus::AppliedUnverified);
    assert_eq!(deleted.reason(), WriteReason::VerificationDisabled);
    assert_eq!(deleted.observed(), &Value::Null);
    assert_eq!(deleted.post_state(), &Value::Null);
    assert_eq!(deleted.pre_state()["metadata"]["name"], json!("Wake"));
    assert!(deleted.written_at().is_some());
    assert!(deleted.confirmed_at().is_none());
    assert!(deleted.verification_attempts().is_empty());

    let created_resource = json!({
        "id": "behavior-new",
        "type": "behavior_instance",
        "script_id": "script-1",
        "enabled": true,
        "configuration": {"duration": 60000}
    });
    server.state.add_resource(created_resource);
    let created = backend
        .create_behavior_instance_with_verification(
            &behavior_instance_create_request(json!({"duration": 60000})),
            Verification::disabled(),
        )
        .expect("create behavior instance unverified");
    assert!(!created.verified());
    assert_eq!(created.status(), WriteStatus::AppliedUnverified);
    assert_eq!(created.reason(), WriteReason::VerificationDisabled);
    assert_eq!(created.resource_id(), &resource_id("behavior-new"));
    assert_eq!(created.observed()["configuration"]["duration"], json!(60000));
    assert_eq!(created.post_state()["enabled"], json!(true));
    assert!(created.verification_attempts().is_empty());

    let scene_resource = json!({
        "id": "scene-new",
        "type": "scene",
        "metadata": {"name": "Evening"},
        "group": {"rid": "room-1", "rtype": "room"},
        "actions": [{
            "target": {"rid": "light-1", "rtype": "light"},
            "action": {"on": {"on": true}, "dimming": {"brightness": 40.0}}
        }],
        "speed": 0.5,
        "auto_dynamic": false
    });
    server.state.add_resource(scene_resource);
    let created_scene = backend
        .create_scene_with_verification(&scene_create_request(), Verification::disabled())
        .expect("create scene unverified");
    assert!(!created_scene.verified());
    assert_eq!(created_scene.resource_id(), &resource_id("scene-new"));
    assert_eq!(created_scene.status(), WriteStatus::AppliedUnverified);
    assert_eq!(created_scene.post_state()["metadata"]["name"], json!("Evening"));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduling_write_rejection_reports_rejected_result_and_diagnostics() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();

    server.state.advisory_next_puts(1);
    let update: SmartSceneUpdate =
        serde_json::from_value(json!({"transition_duration": 1000})).expect("update");
    let rejected = backend
        .update_smart_scene(&resource_id("smart-1"), &update)
        .expect("rejected smart scene update result");
    assert!(!rejected.verified());
    assert_eq!(rejected.status(), WriteStatus::Rejected);
    assert_eq!(rejected.reason(), WriteReason::Rejected);
    assert_eq!(
        rejected.diagnostics(),
        &["bridge reported communication issues".to_owned()]
    );
    assert_eq!(rejected.observed()["transition_duration"], json!(300000));
    assert_eq!(rejected.pre_state()["transition_duration"], json!(300000));
    assert!(rejected.changed_fields().is_empty());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/smart_scene/smart-1"),
        1
    );

    server.state.advisory_next_puts(1);
    let rejected_delete = backend
        .delete_behavior_instance(&resource_id("instance-1"))
        .expect("rejected behavior instance delete result");
    assert!(!rejected_delete.verified());
    assert_eq!(rejected_delete.status(), WriteStatus::Rejected);
    assert_eq!(rejected_delete.pre_state()["enabled"], json!(true));
    assert_eq!(
        server
            .state
            .count_requests(
                "DELETE",
                "/clip/v2/resource/behavior_instance/instance-1",
            ),
        1
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource/behavior_instance/instance-1"),
        1
    );

    server.state.advisory_next_puts(1);
    let error = backend
        .create_smart_scene(&smart_scene_create_request())
        .expect_err("rejected smart scene create");
    assert_eq!(error.category(), ErrorCategory::Rejected);
    assert_eq!(
        error.diagnostics(),
        &["bridge reported communication issues".to_owned()]
    );
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/smart_scene"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn behavior_instance_configuration_falls_back_when_script_is_missing() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let resource = json!({
        "id": "behavior-new",
        "type": "behavior_instance",
        "script_id": "script-missing",
        "enabled": true,
        "configuration": {"anything": 1}
    });
    server.state.add_resource(resource);
    let request: BehaviorInstanceCreate = serde_json::from_value(json!({
        "script_id": "script-missing",
        "enabled": true,
        "configuration": {"anything": 1}
    }))
    .expect("missing script request");
    let created = backend
        .create_behavior_instance_with_verification(&request, Verification::disabled())
        .expect("fallback behavior instance create");
    assert_eq!(created.resource_id(), &resource_id("behavior-new"));
    assert_eq!(created.status(), WriteStatus::AppliedUnverified);
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/behavior_instance"),
        1
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/behavior_instance/behavior-new"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduling_default_verify_cap_is_flat_not_duration_scaled() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    let update: SmartSceneUpdate =
        serde_json::from_value(json!({"transition_duration": 6_000_000})).expect("update");
    let started = Instant::now();
    let write = backend
        .update_smart_scene_with_verification(
            &resource_id("smart-1"),
            &update,
            Verification::default_enabled(),
        )
        .expect("long smart scene write");
    let elapsed = started.elapsed();
    assert!(elapsed < Duration::from_secs(1), "elapsed: {elapsed:?}");
    assert!(!write.verified());
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    assert_eq!(write.reason(), WriteReason::NoStateEcho);
    assert_eq!(write.observed()["transition_duration"], json!(300000));
    assert!(write.diagnostics().is_empty());
    let read = backend
        .get_smart_scene(&resource_id("smart-1"))
        .expect("smart scene read");
    assert!(read.transitions().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

static NEXT_SCHEDULER_STORE: AtomicUsize = AtomicUsize::new(0);

#[test]
fn group_create_confirms_metadata_and_children_through_sse() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("room post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/room") == 1
        });
        let room = json!({
            "id": "room-new",
            "type": "room",
            "id_v1": "/groups/9",
            "children": [
                {"rid": "device-1", "rtype": "device"},
                {"rid": "device-2", "rtype": "device"}
            ],
            "services": [],
            "metadata": {"name": "Den", "archetype": "office", "appdata": "work"}
        });
        let grouped = grouped_light_owned_json("grouped-new", "room", "room-new", true, 60.0);
        state_for_emitter.add_resource(room.clone());
        state_for_emitter.add_resource(grouped.clone());
        state_for_emitter.emit_add("evt-room-add", vec![room, grouped]);
    });
    let metadata = group_metadata("Den", RoomArchetype::Office).with_appdata("work");
    let request = GroupCreateRequest::new(
        GroupKind::Room,
        metadata.clone(),
        vec![
            GroupMemberSelector::from_id(resource_id("light-1"), GroupMemberKind::Light),
            GroupMemberSelector::from_name("floor lamp", GroupMemberKind::Device),
        ],
        false,
    );
    let created = backend.create_group(&request).expect("create room");
    emitter.join().expect("join emitter");
    assert_eq!(created.resource_id(), &resource_id("room-new"));
    assert_eq!(created.resource_type(), ResourceType::Room);
    assert!(created.verified());
    assert_eq!(created.status(), WriteStatus::AppliedVerified);
    assert_eq!(created.reason(), WriteReason::Confirmed);
    assert_eq!(created.pre_state(), &Value::Null);
    assert!(created.changed_fields().contains(&"metadata".to_owned()));
    assert!(created.changed_fields().contains(&"children".to_owned()));
    assert_eq!(created.state().kind(), GroupKind::Room);
    assert_eq!(created.state().metadata(), Some(&metadata));
    let children = created.state().children().expect("children");
    assert_eq!(children.len(), 2);
    assert_eq!(children[0].rid(), &resource_id("device-1"));
    assert_eq!(children[0].rtype(), "device");
    assert_eq!(children[1].rid(), &resource_id("device-2"));
    assert_eq!(children[1].rtype(), "device");
    assert_eq!(
        created.state().grouped_light_id(),
        Some(&resource_id("grouped-new"))
    );
    let requests = server.state.requests();
    let post = requests
        .iter()
        .find(|request| {
            request.method == "POST" && request.target == "/clip/v2/resource/room"
        })
        .expect("room post request");
    let body: Value = serde_json::from_str(&post.body).expect("room post body");
    let body_map = body.as_object().expect("body object");
    assert_eq!(body_map.len(), 2);
    assert_eq!(
        body["metadata"],
        json!({"name": "Den", "archetype": "office", "appdata": "work"})
    );
    assert_eq!(
        body["children"],
        json!([
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-2", "rtype": "device"}
        ])
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_create_zone_maps_light_members_and_empty_create_sends_empty_children() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("zone post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/zone") == 1
        });
        let zone = json!({
            "id": "zone-new",
            "type": "zone",
            "id_v1": "/zones/9",
            "children": [{"rid": "light-1", "rtype": "light"}],
            "services": [],
            "metadata": {"name": "Garden zone", "archetype": "garden"}
        });
        state_for_emitter.add_resource(zone.clone());
        state_for_emitter.emit_add("evt-zone-add", vec![zone]);
    });
    let metadata = group_metadata("Garden zone", RoomArchetype::Garden);
    let request = GroupCreateRequest::new(
        GroupKind::Zone,
        metadata.clone(),
        vec![GroupMemberSelector::from_name("desk", GroupMemberKind::Light)],
        false,
    );
    let created = backend.create_group(&request).expect("create zone");
    emitter.join().expect("join emitter");
    assert!(created.verified());
    assert_eq!(created.resource_id(), &resource_id("zone-new"));
    assert_eq!(created.resource_type(), ResourceType::Zone);
    assert_eq!(created.state().metadata(), Some(&metadata));
    let children = created.state().children().expect("children");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].rid(), &resource_id("light-1"));
    assert_eq!(children[0].rtype(), "light");
    let zone_post = server
        .state
        .requests()
        .into_iter()
        .find(|request| {
            request.method == "POST" && request.target == "/clip/v2/resource/zone"
        })
        .expect("zone post request");
    let first_body: Value =
        serde_json::from_str(&zone_post.body).expect("zone post body");
    assert_eq!(
        first_body["children"],
        json!([{"rid": "light-1", "rtype": "light"}])
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("empty zone post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/zone") == 2
        });
        let zone = json!({
            "id": "zone-new",
            "type": "zone",
            "id_v1": "/zones/9",
            "children": [],
            "services": [],
            "metadata": {"name": "Empty zone", "archetype": "other"}
        });
        state_for_emitter.add_resource(zone.clone());
        state_for_emitter.emit_add("evt-empty-zone-add", vec![zone]);
    });
    let empty_metadata = group_metadata("Empty zone", RoomArchetype::Other);
    let empty_request =
        GroupCreateRequest::new(GroupKind::Zone, empty_metadata.clone(), Vec::new(), false);
    let empty = backend
        .create_group(&empty_request)
        .expect("create empty zone");
    emitter.join().expect("join emitter");
    assert!(empty.verified());
    assert_eq!(empty.state().metadata(), Some(&empty_metadata));
    assert_eq!(empty.state().children().expect("children").len(), 0);
    let zone_requests: Vec<_> = server
        .state
        .requests()
        .into_iter()
        .filter(|request| {
            request.method == "POST" && request.target == "/clip/v2/resource/zone"
        })
        .collect();
    assert_eq!(zone_requests.len(), 2);
    let empty_body: Value =
        serde_json::from_str(&zone_requests[1].body).expect("empty zone post body");
    assert_eq!(empty_body["children"], json!([]));
    assert_eq!(empty_body["metadata"], json!({"name": "Empty zone", "archetype": "other"}));
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_create_rejects_member_errors_and_room_reassign_without_flag() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-other", "Other", &["device-2"]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let metadata = group_metadata("Den", RoomArchetype::Office);

    let unknown = backend
        .create_group(&GroupCreateRequest::new(
            GroupKind::Room,
            metadata.clone(),
            vec![GroupMemberSelector::from_name(
                "SECRET-NAME",
                GroupMemberKind::Light,
            )],
            false,
        ))
        .expect_err("unknown member name");
    assert_eq!(unknown.category(), ErrorCategory::Validation);
    assert_eq!(
        unknown.context(),
        "member 1: member name was not found; candidates: light/light-1 \"Desk\", light/light-2 \"Floor\""
    );
    assert!(!unknown.context().contains("SECRET-NAME"));
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/room"),
        0
    );

    let reassign = backend
        .create_group(&GroupCreateRequest::new(
            GroupKind::Room,
            metadata.clone(),
            vec![GroupMemberSelector::from_id(
                resource_id("light-2"),
                GroupMemberKind::Light,
            )],
            false,
        ))
        .expect_err("room reassign requires flag");
    assert_eq!(reassign.category(), ErrorCategory::Validation);
    assert_eq!(
        reassign.context(),
        "member 1: device device-2 is assigned to room room-other \"Other\"; set allow_room_reassign true to move it"
    );
    assert_eq!(
        server
            .state
            .count_requests("POST", "/clip/v2/resource/room"),
        0
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("reassigned room post request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("POST", "/clip/v2/resource/room") == 1
        });
        let room = json!({
            "id": "room-new",
            "type": "room",
            "id_v1": "/groups/9",
            "children": [{"rid": "device-2", "rtype": "device"}],
            "services": [],
            "metadata": {"name": "Den", "archetype": "office"}
        });
        state_for_emitter.add_resource(room.clone());
        state_for_emitter.emit_add("evt-reassigned-room-add", vec![room]);
    });
    let created = backend
        .create_group(&GroupCreateRequest::new(
            GroupKind::Room,
            metadata,
            vec![GroupMemberSelector::from_id(
                resource_id("light-2"),
                GroupMemberKind::Light,
            )],
            true,
        ))
        .expect("create room with reassign flag");
    emitter.join().expect("join emitter");
    assert!(created.verified());
    let children = created.state().children().expect("children");
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].rid(), &resource_id("device-2"));
    assert_eq!(children[0].rtype(), "device");
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_update_resolves_name_selector_and_sends_metadata_only() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("room update request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-room-update",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "metadata": {"name": "Den", "archetype": "office"}
            })],
        );
    });
    let metadata = group_metadata("Den", RoomArchetype::Office);
    let update = GroupUpdate::new().with_metadata(metadata.clone());
    let selector = GroupSelector::from_name("living room", Some(GroupKind::Room));
    let updated = backend
        .update_group(&selector, &update)
        .expect("update room");
    emitter.join().expect("join emitter");
    assert!(updated.verified());
    assert_eq!(updated.resource_id(), &resource_id("room-1"));
    assert_eq!(updated.resource_type(), ResourceType::Room);
    assert_eq!(updated.state().kind(), GroupKind::Room);
    assert_eq!(updated.state().metadata(), Some(&metadata));
    assert_eq!(
        updated.state().grouped_light_id(),
        Some(&resource_id("grouped-1"))
    );
    assert_eq!(updated.pre_state()["metadata"]["name"], json!("Living Room"));
    assert_eq!(updated.post_state()["metadata"]["name"], json!("Den"));
    assert_eq!(updated.post_state()["metadata"]["archetype"], json!("office"));
    assert_eq!(updated.changed_fields(), &["metadata".to_owned()]);
    assert_eq!(updated.expected(), &json!({"metadata": metadata}));
    let requests = server.state.requests();
    let put = requests
        .iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("room put request");
    let body: Value = serde_json::from_str(&put.body).expect("room put body");
    let body_map = body.as_object().expect("body object");
    assert_eq!(body_map.len(), 1);
    assert_eq!(
        body["metadata"],
        json!({"name": "Den", "archetype": "office"})
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_selectors_report_candidates_without_echoing_values() {
    let server = TestBridge::start(vec![
        bridge_json(),
        room_with_devices_json("room-1", "Office", &[]),
        zone_with_lights_json("zone-1", "Office", &[]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let update = GroupUpdate::new().with_metadata(GroupMetadataInput::new("Den"));

    let ambiguous = backend
        .update_group(
            &GroupSelector::from_name("office", None),
            &update,
        )
        .expect_err("ambiguous group name");
    assert_eq!(ambiguous.category(), ErrorCategory::Validation);
    assert_eq!(
        ambiguous.context(),
        "group name matched multiple resources: room/room-1 \"Office\", zone/zone-1 \"Office\""
    );

    let unknown = backend
        .update_group(
            &GroupSelector::from_name("SECRET-NAME", Some(GroupKind::Room)),
            &update,
        )
        .expect_err("unknown group name");
    assert_eq!(
        unknown.context(),
        "group name was not found; candidates: room/room-1 \"Office\""
    );
    assert!(!unknown.context().contains("SECRET-NAME"));

    let unknown_id = backend
        .update_group(
            &GroupSelector::from_id(resource_id("SECRET-ID"), Some(GroupKind::Room)),
            &update,
        )
        .expect_err("unknown group id");
    assert_eq!(unknown_id.context(), "group id was not found");
    assert!(!unknown_id.context().contains("SECRET-ID"));

    let unknown_delete = backend
        .delete_group(
            &GroupSelector::from_id(resource_id("SECRET-ID"), None),
            true,
        )
        .expect_err("unknown delete group id");
    assert_eq!(unknown_delete.context(), "group id was not found");
    assert!(!unknown_delete.context().contains("SECRET-ID"));

    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/zone/zone-1"),
        0
    );
    assert_eq!(
        server
            .state
            .count_requests("DELETE", "/clip/v2/resource/room/room-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_delete_refuses_dependents_unless_forced_with_fresh_reads() {
    let base_resources = vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1", "device-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ];
    let server = TestBridge::start(base_resources.clone());
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let mut dependent_resources = base_resources;
    dependent_resources.push(scene_json());
    dependent_resources.push(smart_scene_json("smart-1", "Wake", "active"));
    dependent_resources.push(behavior_instance_group_dependee_json(
        "instance-1", "room", "room-1",
    ));
    server.state.set_resources(dependent_resources);
    let selector = GroupSelector::from_name("living room", Some(GroupKind::Room));
    let error = backend
        .delete_group(&selector, false)
        .expect_err("delete refused with dependents");
    assert_eq!(error.category(), ErrorCategory::Validation);
    assert_eq!(
        error.context(),
        "cannot delete room room-1 without force: referenced by 1 scene(s) [scene-1], 1 smart scene(s) [smart-1], and 1 behavior instance(s) [instance-1]; set force true to delete anyway"
    );
    assert_eq!(
        server
            .state
            .count_requests("DELETE", "/clip/v2/resource/room/room-1"),
        0
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );

    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("room delete request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("DELETE", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.remove_resource("room", "room-1");
        state_for_emitter.emit_delete(
            "evt-room-delete",
            vec![json!({"id": "room-1", "type": "room"})],
        );
    });
    let deleted = backend.delete_group(&selector, true).expect("forced delete");
    emitter.join().expect("join emitter");
    assert!(deleted.verified());
    assert_eq!(deleted.status(), WriteStatus::AppliedVerified);
    assert_eq!(deleted.resource_id(), &resource_id("room-1"));
    assert_eq!(deleted.resource_type(), ResourceType::Room);
    assert_eq!(deleted.observed(), &Value::Null);
    assert_eq!(deleted.post_state(), &Value::Null);
    assert!(deleted.changed_fields().contains(&"children".to_owned()));
    assert_eq!(deleted.pre_state()["children"].as_array().expect("children").len(), 2);
    assert_eq!(deleted.state().kind(), GroupKind::Room);
    let detached = deleted.state().detached_children().expect("detached children");
    assert_eq!(detached.len(), 2);
    assert_eq!(detached[0].rid(), &resource_id("device-1"));
    assert_eq!(detached[0].rtype(), "device");
    assert_eq!(detached[1].rid(), &resource_id("device-2"));
    assert_eq!(detached[1].rtype(), "device");
    assert_eq!(
        deleted.state().grouped_light_id(),
        Some(&resource_id("grouped-1"))
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 2
    );
    assert_eq!(
        server
            .state
            .count_requests("DELETE", "/clip/v2/resource/room/room-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_lifecycle_confirms_with_live_get_when_listener_disconnected() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 65.0),
    ]);
    let harness = server.harness_with(
        Duration::from_secs(1),
        RetryPolicy::new(1, Duration::from_secs(30), Duration::from_secs(30))
            .expect("reconnect"),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.close_streams();
    wait_disconnected(&harness);

    let zone_metadata = group_metadata("Garden", RoomArchetype::Garden);
    let created = backend
        .create_group(&GroupCreateRequest::new(
            GroupKind::Zone,
            zone_metadata.clone(),
            Vec::new(),
            false,
        ))
        .expect("create zone disconnected");
    assert!(created.verified());
    assert_eq!(created.resource_id(), &resource_id("zone-new"));
    assert_eq!(created.state().metadata(), Some(&zone_metadata));
    assert_eq!(created.state().children().expect("children").len(), 0);
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/zone/zone-new"),
        1
    );

    let update_metadata = GroupMetadataInput::new("Den");
    let updated = backend
        .update_group(
            &GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
            &GroupUpdate::new().with_metadata(update_metadata.clone()),
        )
        .expect("update room disconnected");
    assert!(updated.verified());
    assert_eq!(updated.state().metadata(), Some(&update_metadata));
    assert_eq!(updated.pre_state()["metadata"]["name"], json!("Living Room"));
    assert_eq!(updated.post_state()["metadata"]["name"], json!("Den"));
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/room/room-1"),
        1
    );

    let deleted = backend
        .delete_group(
            &GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
            false,
        )
        .expect("delete room disconnected");
    assert!(deleted.verified());
    assert_eq!(deleted.observed(), &Value::Null);
    let detached = deleted.state().detached_children().expect("detached children");
    assert_eq!(detached.len(), 1);
    assert_eq!(detached[0].rid(), &resource_id("device-1"));
    assert_eq!(
        deleted.state().grouped_light_id(),
        Some(&resource_id("grouped-1"))
    );
    assert_eq!(
        server
            .state
            .count_requests("GET", "/clip/v2/resource/room/room-1"),
        2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}


fn membership_target(
    group: GroupSelector,
    add: Vec<GroupMemberSelector>,
    remove: Vec<GroupMemberSelector>,
    allow_empty: bool,
    allow_room_reassign: bool,
) -> GroupMembershipTarget {
    GroupMembershipTarget::new(group, add, remove, allow_empty, allow_room_reassign)
}

fn fast_verification() -> Verification {
    Verification::enabled_with(10, Some(2000))
}

#[test]
fn group_membership_maps_room_lights_to_devices_and_reports_deltas_through_sse() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-1", "Desk Twin", true, 50.0),
        light_owned_json("light-3", "device-2", "Floor", true, 50.0),
        light_owned_json("light-4", "device-4", "Lamp A", true, 50.0),
        light_owned_json("light-5", "device-4", "Lamp B", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        device_json("device-4", "Multi Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1", "device-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
        scene_json(),
        smart_scene_json("smart-1", "Wake", "active"),
        behavior_instance_group_dependee_json("instance-1", "room", "room-1"),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("membership room put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-membership-room",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [
                    {"rid": "device-4", "rtype": "device"},
                    {"rid": "device-1", "rtype": "device"}
                ]
            })],
        );
    });
    let target = membership_target(
        GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
        vec![
            GroupMemberSelector::from_name("desk twin", GroupMemberKind::Light),
            GroupMemberSelector::from_id(resource_id("light-4"), GroupMemberKind::Light),
            GroupMemberSelector::from_name("lamp b", GroupMemberKind::Light),
        ],
        vec![GroupMemberSelector::from_id(
            resource_id("device-2"),
            GroupMemberKind::Device,
        )],
        false,
        false,
    );
    let results = backend.set_group_members(&[target]).expect("membership");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 1);
    let result = &results[0];
    assert_eq!(result.resource_id(), &resource_id("room-1"));
    assert_eq!(result.resource_type(), ResourceType::Room);
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(result.reason(), WriteReason::Confirmed);
    assert_eq!(
        result.pre_state()["children"],
        json!([
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-2", "rtype": "device"}
        ])
    );
    assert_eq!(
        result.expected(),
        &json!({"children": [
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-4", "rtype": "device"}
        ]})
    );
    assert_eq!(
        result.post_state()["children"],
        json!([
            {"rid": "device-4", "rtype": "device"},
            {"rid": "device-1", "rtype": "device"}
        ])
    );
    assert!(result.changed_fields().contains(&"children".to_owned()));
    assert!(!result.verification_attempts().is_empty());
    assert!(result.confirmed_at().is_some());
    let state = result.state();
    assert_eq!(state.kind(), GroupKind::Room);
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[resource_id("light-4"), resource_id("light-5")]);
    assert_eq!(state.removed_light_ids(), &[resource_id("light-3")]);
    assert_eq!(
        state.affected_light_ids(),
        &[
            resource_id("light-3"),
            resource_id("light-4"),
            resource_id("light-5")
        ]
    );
    assert_eq!(state.device_ids(), &[resource_id("device-2"), resource_id("device-4")]);
    assert!(state.prior_room_ids().is_empty());
    assert_eq!(state.affected_scene_ids(), &[resource_id("scene-1")]);
    assert_eq!(state.affected_smart_scene_ids(), &[resource_id("smart-1")]);
    assert_eq!(
        state.affected_behavior_instance_ids(),
        &[resource_id("instance-1")]
    );
    assert_eq!(state.grouped_light_id(), Some(&resource_id("grouped-1")));
    assert_eq!(state.grouped_light_present(), Some(true));
    let put = server
        .state
        .requests()
        .into_iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("room put request");
    let body: Value = serde_json::from_str(&put.body).expect("room put body");
    let body_map = body.as_object().expect("body object");
    assert_eq!(body_map.len(), 1);
    assert_eq!(
        body["children"],
        json!([
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-4", "rtype": "device"}
        ])
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_zone_resolves_lights_and_rejects_device_selectors() {
    let mut zone = zone_with_lights_json("zone-1", "Hall", &["light-1"]);
    zone["services"] = json!([{"rid": "grouped-zone", "rtype": "grouped_light"}]);
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        zone,
        grouped_light_owned_json("grouped-zone", "zone", "zone-1", true, 40.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let rejected = backend
        .set_group_members(&[membership_target(
            GroupSelector::from_id(resource_id("zone-1"), Some(GroupKind::Zone)),
            vec![GroupMemberSelector::from_id(
                resource_id("device-1"),
                GroupMemberKind::Device,
            )],
            Vec::new(),
            false,
            false,
        )])
        .expect_err("zone device selector rejected");
    assert_eq!(rejected.category(), ErrorCategory::Validation);
    assert_eq!(
        rejected.context(),
        "target 1: add member 1: zone members must be lights"
    );
    assert_eq!(
        server.state.count_requests("PUT", "/clip/v2/resource/zone/zone-1"),
        0
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("zone membership put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/zone/zone-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-membership-zone",
            vec![json!({
                "id": "zone-1",
                "type": "zone",
                "children": [{"rid": "light-2", "rtype": "light"}]
            })],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                GroupSelector::from_id(resource_id("zone-1"), Some(GroupKind::Zone)),
                vec![GroupMemberSelector::from_name(
                    "floor",
                    GroupMemberKind::Light,
                )],
                vec![GroupMemberSelector::from_id(
                    resource_id("light-1"),
                    GroupMemberKind::Light,
                )],
                false,
                false,
            )],
            fast_verification(),
        )
        .expect("zone membership");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(result.resource_id(), &resource_id("zone-1"));
    assert_eq!(result.resource_type(), ResourceType::Zone);
    let state = result.state();
    assert_eq!(state.kind(), GroupKind::Zone);
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[resource_id("light-2")]);
    assert_eq!(state.removed_light_ids(), &[resource_id("light-1")]);
    assert_eq!(
        state.affected_light_ids(),
        &[resource_id("light-1"), resource_id("light-2")]
    );
    assert!(state.device_ids().is_empty());
    assert_eq!(state.grouped_light_id(), Some(&resource_id("grouped-zone")));
    assert_eq!(state.grouped_light_present(), Some(true));
    let put = server
        .state
        .requests()
        .into_iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/zone/zone-1"
        })
        .expect("zone put request");
    let body: Value = serde_json::from_str(&put.body).expect("zone put body");
    assert_eq!(
        body["children"],
        json!([{"rid": "light-2", "rtype": "light"}])
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_rejects_non_member_remove_overlap_and_ambiguous_names() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Lamp", true, 50.0),
        light_owned_json("light-2", "device-2", "Lamp", true, 50.0),
        light_owned_json("light-3", "device-3", "Desk", true, 50.0),
        device_json("device-1", "First"),
        device_json("device-2", "Second"),
        device_json("device-3", "Third"),
        zone_with_lights_json("zone-1", "Hall", &["light-3"]),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let selector = || GroupSelector::from_id(resource_id("zone-1"), Some(GroupKind::Zone));

    let non_member = backend
        .set_group_members(&[membership_target(
            selector(),
            Vec::new(),
            vec![GroupMemberSelector::from_id(
                resource_id("light-1"),
                GroupMemberKind::Light,
            )],
            false,
            false,
        )])
        .expect_err("remove non-member");
    assert_eq!(non_member.category(), ErrorCategory::Validation);
    assert_eq!(
        non_member.context(),
        "target 1: remove member 1: light light-1 is not a member of the target group"
    );

    let overlap = backend
        .set_group_members(&[membership_target(
            selector(),
            vec![GroupMemberSelector::from_id(
                resource_id("light-3"),
                GroupMemberKind::Light,
            )],
            vec![GroupMemberSelector::from_name(
                "desk",
                GroupMemberKind::Light,
            )],
            false,
            false,
        )])
        .expect_err("overlapping add and remove");
    assert_eq!(overlap.category(), ErrorCategory::Validation);
    assert_eq!(
        overlap.context(),
        "target 1: light light-3 cannot be both added and removed"
    );

    let ambiguous = backend
        .set_group_members(&[membership_target(
            selector(),
            vec![GroupMemberSelector::from_name(
                "lamp",
                GroupMemberKind::Light,
            )],
            Vec::new(),
            false,
            false,
        )])
        .expect_err("ambiguous member name");
    assert_eq!(ambiguous.category(), ErrorCategory::Validation);
    assert_eq!(
        ambiguous.context(),
        "target 1: add member 1: member name matched multiple resources: light/light-1 \"Lamp\", light/light-2 \"Lamp\""
    );

    let unknown = backend
        .set_group_members(&[membership_target(
            selector(),
            vec![GroupMemberSelector::from_name(
                "SECRET-NAME",
                GroupMemberKind::Light,
            )],
            Vec::new(),
            false,
            false,
        )])
        .expect_err("unknown member name");
    assert_eq!(unknown.category(), ErrorCategory::Validation);
    assert_eq!(
        unknown.context(),
        "target 1: add member 1: member name was not found; candidates: light/light-1 \"Lamp\", light/light-2 \"Lamp\", light/light-3 \"Desk\""
    );
    assert!(!unknown.context().contains("SECRET-NAME"));
    assert_eq!(
        server.state.count_requests("PUT", "/clip/v2/resource/zone/zone-1"),
        0
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 4
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_uses_live_pre_read_instead_of_cache() {
    let resources = vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ];
    let server = TestBridge::start(resources.clone());
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let mut updated = resources;
    updated.retain(|resource| {
        !(resource.get("type").and_then(Value::as_str) == Some("room")
            && resource.get("id").and_then(Value::as_str) == Some("room-1"))
    });
    updated.push(room_with_devices_json(
        "room-1",
        "Living Room",
        &["device-2"],
    ));
    server.state.set_resources(updated);
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("live pre-read room put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-live-membership",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [
                    {"rid": "device-2", "rtype": "device"},
                    {"rid": "device-1", "rtype": "device"}
                ]
            })],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
                vec![GroupMemberSelector::from_id(
                    resource_id("device-1"),
                    GroupMemberKind::Device,
                )],
                Vec::new(),
                false,
                false,
            )],
            fast_verification(),
        )
        .expect("live membership");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(
        result.pre_state()["children"],
        json!([{"rid": "device-2", "rtype": "device"}])
    );
    assert_eq!(
        result.expected(),
        &json!({"children": [
            {"rid": "device-2", "rtype": "device"},
            {"rid": "device-1", "rtype": "device"}
        ]})
    );
    let state = result.state();
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[resource_id("light-1")]);
    assert!(state.removed_light_ids().is_empty());
    assert_eq!(state.affected_light_ids(), &[resource_id("light-1")]);
    assert_eq!(state.device_ids(), &[resource_id("device-1")]);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        1
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_batch_targets_write_sequentially_and_share_verification() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "One", true, 50.0),
        light_owned_json("light-2", "device-2", "Two", true, 50.0),
        light_owned_json("light-3", "device-3", "Three", true, 50.0),
        light_owned_json("light-4", "device-4", "Four", true, 50.0),
        device_json("device-1", "Device One"),
        device_json("device-2", "Device Two"),
        device_json("device-3", "Device Three"),
        device_json("device-4", "Device Four"),
        room_with_devices_json("room-1", "Room One", &["device-1"]),
        room_with_devices_json("room-2", "Room Two", &["device-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 50.0),
        grouped_light_owned_json("grouped-2", "room", "room-2", true, 50.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("batch room one put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-batch-one",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [
                    {"rid": "device-1", "rtype": "device"},
                    {"rid": "device-3", "rtype": "device"}
                ]
            })],
        );
        wait_until("batch room two put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-2") == 1
        });
        state_for_emitter.emit_update(
            "evt-batch-two",
            vec![json!({
                "id": "room-2",
                "type": "room",
                "children": [
                    {"rid": "device-2", "rtype": "device"},
                    {"rid": "device-4", "rtype": "device"}
                ]
            })],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[
                membership_target(
                    GroupSelector::from_name("room one", Some(GroupKind::Room)),
                    vec![GroupMemberSelector::from_id(
                        resource_id("device-3"),
                        GroupMemberKind::Device,
                    )],
                    Vec::new(),
                    false,
                    false,
                ),
                membership_target(
                    GroupSelector::from_id(resource_id("room-2"), Some(GroupKind::Room)),
                    vec![GroupMemberSelector::from_id(
                        resource_id("light-4"),
                        GroupMemberKind::Light,
                    )],
                    Vec::new(),
                    false,
                    false,
                ),
            ],
            fast_verification(),
        )
        .expect("batch membership");
    emitter.join().expect("join emitter");
    assert_eq!(results.len(), 2);
    assert!(results.iter().all(|result| result.verified()));
    assert_eq!(results[0].resource_id(), &resource_id("room-1"));
    assert_eq!(results[1].resource_id(), &resource_id("room-2"));
    assert_eq!(results[0].state().added_light_ids(), &[resource_id("light-3")]);
    assert_eq!(results[0].state().device_ids(), &[resource_id("device-3")]);
    assert_eq!(results[1].state().added_light_ids(), &[resource_id("light-4")]);
    assert_eq!(results[1].state().device_ids(), &[resource_id("device-4")]);
    let requests = server.state.requests();
    let first_put = requests
        .iter()
        .position(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("room one put");
    let second_put = requests
        .iter()
        .position(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-2"
        })
        .expect("room two put");
    assert!(first_put < second_put);
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_noop_returns_unchanged_without_put() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let results = backend
        .set_group_members(&[membership_target(
            GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
            vec![
                GroupMemberSelector::from_id(
                    resource_id("device-1"),
                    GroupMemberKind::Device,
                ),
                GroupMemberSelector::from_id(
                    resource_id("light-1"),
                    GroupMemberKind::Light,
                ),
            ],
            Vec::new(),
            false,
            false,
        )])
        .expect("no-op membership");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::Unchanged);
    assert_eq!(result.reason(), WriteReason::NoChange);
    assert_eq!(result.resource_id(), &resource_id("room-1"));
    assert_eq!(result.resource_type(), ResourceType::Room);
    assert!(result.verification_attempts().is_empty());
    assert!(result.written_at().is_none());
    assert!(result.confirmed_at().is_none());
    assert_eq!(result.pre_state(), result.post_state());
    assert!(result.changed_fields().is_empty());
    let state = result.state();
    assert_eq!(state.kind(), GroupKind::Room);
    assert!(!state.changed());
    assert!(state.added_light_ids().is_empty());
    assert!(state.removed_light_ids().is_empty());
    assert!(state.affected_light_ids().is_empty());
    assert!(state.device_ids().is_empty());
    assert!(state.prior_room_ids().is_empty());
    assert!(state.affected_scene_ids().is_empty());
    assert!(state.affected_smart_scene_ids().is_empty());
    assert!(state.affected_behavior_instance_ids().is_empty());
    assert_eq!(state.grouped_light_id(), Some(&resource_id("grouped-1")));
    assert_eq!(state.grouped_light_present(), Some(true));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        0
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_empty_gate_rejects_then_allows_removal_of_last_member() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let selector = || GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room));
    let remove = || {
        vec![GroupMemberSelector::from_id(
            resource_id("device-1"),
            GroupMemberKind::Device,
        )]
    };
    let rejected = backend
        .set_group_members(&[membership_target(
            selector(),
            Vec::new(),
            remove(),
            false,
            false,
        )])
        .expect_err("empty result rejected");
    assert_eq!(rejected.category(), ErrorCategory::Validation);
    assert_eq!(
        rejected.context(),
        "target 1: removing all members would leave room room-1 with no children; set allow_empty true to allow"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        0
    );
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("empty membership put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-empty-room-update",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [],
                "services": []
            })],
        );
        state_for_emitter.emit_delete(
            "evt-empty-grouped-delete",
            vec![json!({"id": "grouped-1", "type": "grouped_light"})],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                selector(),
                Vec::new(),
                remove(),
                true,
                false,
            )],
            fast_verification(),
        )
        .expect("allowed empty membership");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(result.reason(), WriteReason::Confirmed);
    let state = result.state();
    assert!(state.changed());
    assert_eq!(state.removed_light_ids(), &[resource_id("light-1")]);
    assert_eq!(state.affected_light_ids(), &[resource_id("light-1")]);
    assert_eq!(state.device_ids(), &[resource_id("device-1")]);
    assert_eq!(state.grouped_light_id(), None);
    assert_eq!(state.grouped_light_present(), Some(false));
    let put = server
        .state
        .requests()
        .into_iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("empty put");
    let body: Value = serde_json::from_str(&put.body).expect("empty put body");
    assert_eq!(body["children"], json!([]));
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_room_reassign_gate_reports_prior_room_and_allows_with_flag() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        room_with_devices_json("room-2", "Other Room", &["device-2"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
        grouped_light_owned_json("grouped-2", "room", "room-2", true, 60.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let selector = || GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room));
    let add = || {
        vec![GroupMemberSelector::from_id(
            resource_id("device-2"),
            GroupMemberKind::Device,
        )]
    };
    let rejected = backend
        .set_group_members(&[membership_target(
            selector(),
            add(),
            Vec::new(),
            false,
            false,
        )])
        .expect_err("reassign rejected");
    assert_eq!(rejected.category(), ErrorCategory::Validation);
    assert_eq!(
        rejected.context(),
        "target 1: moving device device-2 into room room-1 requires reassigning it from room room-2 \"Other Room\"; set allow_room_reassign true"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        0
    );
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("reassign membership put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-reassign",
            vec![
                json!({
                    "id": "room-1",
                    "type": "room",
                    "children": [
                        {"rid": "device-1", "rtype": "device"},
                        {"rid": "device-2", "rtype": "device"}
                    ]
                }),
                json!({
                    "id": "room-2",
                    "type": "room",
                    "children": []
                }),
            ],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                selector(),
                add(),
                Vec::new(),
                false,
                true,
            )],
            fast_verification(),
        )
        .expect("reassign membership allowed");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    let state = result.state();
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[resource_id("light-2")]);
    assert_eq!(state.affected_light_ids(), &[resource_id("light-2")]);
    assert_eq!(state.device_ids(), &[resource_id("device-2")]);
    assert_eq!(state.prior_room_ids(), &[resource_id("room-2")]);
    assert_eq!(state.grouped_light_id(), Some(&resource_id("grouped-1")));
    let put = server
        .state
        .requests()
        .into_iter()
        .find(|request| {
            request.method == "PUT" && request.target == "/clip/v2/resource/room/room-1"
        })
        .expect("reassign put");
    let body: Value = serde_json::from_str(&put.body).expect("reassign put body");
    assert_eq!(
        body["children"],
        json!([
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-2", "rtype": "device"}
        ])
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_clobber_reports_unverified_without_rollback() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        light_owned_json("light-3", "device-3", "Lamp", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        device_json("device-3", "Lamp Device"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let seed_gets = server.state.count_requests("GET", "/clip/v2/resource");
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("clobber membership put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-clobber",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [{"rid": "device-3", "rtype": "device"}]
            })],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
                vec![GroupMemberSelector::from_id(
                    resource_id("device-2"),
                    GroupMemberKind::Device,
                )],
                Vec::new(),
                false,
                false,
            )],
            Verification::enabled_with(10, Some(120)),
        )
        .expect("clobbered membership");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(!result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedUnverified);
    assert_eq!(result.reason(), WriteReason::NoStateEcho);
    assert_eq!(
        result.diagnostics(),
        &["group membership did not confirm the expected children and grouped_light state".to_owned()]
    );
    assert_eq!(
        result.post_state()["children"],
        json!([{"rid": "device-3", "rtype": "device"}])
    );
    assert!(result.state().changed());
    assert!(!result.verification_attempts().is_empty());
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        1
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        seed_gets + 1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_grouped_light_presence_is_required_for_confirmation() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("presence membership put", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/room/room-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-presence-room",
            vec![json!({
                "id": "room-1",
                "type": "room",
                "children": [
                    {"rid": "device-1", "rtype": "device"},
                    {"rid": "device-2", "rtype": "device"}
                ]
            })],
        );
        state_for_emitter.emit_delete(
            "evt-presence-grouped-delete",
            vec![json!({"id": "grouped-1", "type": "grouped_light"})],
        );
    });
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
                vec![GroupMemberSelector::from_id(
                    resource_id("device-2"),
                    GroupMemberKind::Device,
                )],
                Vec::new(),
                false,
                false,
            )],
            Verification::enabled_with(10, Some(120)),
        )
        .expect("presence mismatch membership");
    emitter.join().expect("join emitter");
    let result = &results[0];
    assert!(!result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedUnverified);
    assert_eq!(
        result.post_state()["children"],
        json!([
            {"rid": "device-1", "rtype": "device"},
            {"rid": "device-2", "rtype": "device"}
        ])
    );
    let state = result.state();
    assert!(state.changed());
    assert_eq!(state.grouped_light_id(), None);
    assert_eq!(state.grouped_light_present(), Some(false));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn group_membership_disconnected_listener_confirms_with_live_get() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_owned_json("light-1", "device-1", "Desk", true, 50.0),
        light_owned_json("light-2", "device-2", "Floor", true, 50.0),
        device_json("device-1", "Desk Lamp"),
        device_json("device-2", "Floor Lamp"),
        room_with_devices_json("room-1", "Living Room", &["device-1"]),
        grouped_light_owned_json("grouped-1", "room", "room-1", true, 60.0),
    ]);
    let harness = server.harness_with(
        Duration::from_secs(1),
        RetryPolicy::new(1, Duration::from_secs(30), Duration::from_secs(30))
            .expect("reconnect"),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.close_streams();
    wait_disconnected(&harness);
    let gets_before = server.state.count_requests("GET", "/clip/v2/resource");
    let results = backend
        .set_group_members_with_verification(
            &[membership_target(
                GroupSelector::from_id(resource_id("room-1"), Some(GroupKind::Room)),
                vec![GroupMemberSelector::from_id(
                    resource_id("device-2"),
                    GroupMemberKind::Device,
                )],
                Vec::new(),
                false,
                false,
            )],
            fast_verification(),
        )
        .expect("disconnected membership");
    let result = &results[0];
    assert!(result.verified());
    assert_eq!(result.status(), WriteStatus::AppliedVerified);
    assert_eq!(result.reason(), WriteReason::Confirmed);
    let state = result.state();
    assert!(state.changed());
    assert_eq!(state.added_light_ids(), &[resource_id("light-2")]);
    assert_eq!(state.device_ids(), &[resource_id("device-2")]);
    assert_eq!(state.grouped_light_id(), Some(&resource_id("grouped-1")));
    assert_eq!(state.grouped_light_present(), Some(true));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/room/room-1"),
        1
    );
    assert_eq!(
        server.state.count_requests("GET", "/clip/v2/resource"),
        gets_before + 2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

fn temp_scheduler_path() -> PathBuf {
    let index = NEXT_SCHEDULER_STORE.fetch_add(1, Ordering::SeqCst);
    std::env::temp_dir().join(format!(
        "hue-harness-scheduler-{}-{}.json",
        std::process::id(),
        index
    ))
}

fn scheduler_request(
    request_id: &str,
    trigger: TriggerSelection,
    targets: Vec<(TargetSpec, LightState)>,
) -> CreateScheduledRequest {
    let entries = targets
        .into_iter()
        .map(|(target, state)| TargetWriteSpec::new(target, state).expect("target write spec"))
        .collect();
    let spec = WriteSpec::new(entries).expect("write spec");
    CreateScheduledRequest::new(request_id, trigger, spec)
}

fn scheduled_light_state() -> LightState {
    LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(40.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(5000))
}

#[test]
fn scheduler_control_persists_jobs_and_captures_bridge_baseline() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path.clone()));
    wait_connected(&harness);
    let backend = harness.backend();
    let light_target = TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
        .expect("light target");
    let request = scheduler_request(
        "req-harness-1",
        TriggerSelection::new().delay(60_000),
        vec![(light_target, scheduled_light_state())],
    );
    let created = backend.create_scheduled(&request).expect("create scheduled");
    assert!(created.created());
    let summary = created.job().summary();
    assert_eq!(summary.job_id(), "job-000000000001");
    assert_eq!(summary.request_id(), "req-harness-1");
    assert_eq!(summary.status().as_str(), "pending");
    assert_eq!(
        summary.scheduled_at_ms(),
        Some(created.bridge_time_ms() + 60_000)
    );
    assert_eq!(
        summary.expected_completion_at_ms(),
        Some(created.bridge_time_ms() + 65_000)
    );
    assert_eq!(created.bridge_time_zone(), "UTC");
    let baseline = created.job().baseline();
    let light_baseline = baseline.get("light-1").expect("light baseline");
    assert_eq!(light_baseline["on"]["on"], json!(false));
    assert_eq!(light_baseline["dimming"]["brightness"], json!(20.0));
    assert!(path.exists());

    let room_target =
        TargetSpec::from_id("room-1", Some(SchedulerTargetKind::Room)).expect("room target");
    let room_request = scheduler_request(
        "req-harness-room",
        TriggerSelection::new().delay(120_000),
        vec![(room_target, LightState::new().with_on(true))],
    );
    let room_created = backend
        .create_scheduled(&room_request)
        .expect("create room scheduled");
    assert_eq!(
        room_created.job().summary().job_id(),
        "job-000000000002"
    );
    assert!(
        room_created.job().baseline().get("light-1").is_some(),
        "room target baseline should resolve member lights"
    );

    let listed = backend
        .list_scheduled(&ListScheduledRequest::new(true))
        .expect("list scheduled");
    assert!(listed.detail());
    assert_eq!(listed.bridge_time_zone(), "UTC");
    assert_eq!(listed.jobs().len(), 2);
    match &listed.jobs()[0] {
        ScheduledJobView::Detail(detail) => {
            assert_eq!(detail.summary().request_id(), "req-harness-1");
            assert_eq!(
                detail.baseline().get("light-1").expect("detail baseline")["on"]["on"],
                json!(false)
            );
        }
        other => panic!("expected detail view, got {other:?}"),
    }

    let cancelled = backend
        .cancel_scheduled(&CancelScheduledRequest::new("job-000000000002"))
        .expect("cancel scheduled");
    assert_eq!(
        cancelled.cancelled_job_ids(),
        &["job-000000000002".to_owned()]
    );
    assert_eq!(
        cancelled.cancelled_jobs()[0].status(),
        TerminalStatus::Cancelled
    );

    let repeat = backend.create_scheduled(&request).expect("repeat create");
    assert!(!repeat.created());
    assert_eq!(repeat.job().summary().job_id(), "job-000000000001");
    let repeat_room = backend
        .create_scheduled(&room_request)
        .expect("repeat room create");
    assert!(!repeat_room.created());
    assert_eq!(
        repeat_room.job().summary().status().as_str(),
        "cancelled"
    );

    harness.shutdown().expect("shutdown");
    let restarted = server.harness_with_scheduler(SchedulerStore::new(path.clone()));
    wait_connected(&restarted);
    let restarted_backend = restarted.backend();
    let listed_after = restarted_backend
        .list_scheduled(&ListScheduledRequest::new(false))
        .expect("list after restart");
    assert_eq!(listed_after.jobs().len(), 2);
    assert_eq!(listed_after.jobs()[0].status().as_str(), "pending");
    assert_eq!(listed_after.jobs()[1].status().as_str(), "cancelled");
    restarted.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_control_reports_resolution_errors_without_persisting_jobs() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path.clone()));
    wait_connected(&harness);
    let backend = harness.backend();

    let duplicate = scheduler_request(
        "req-dup",
        TriggerSelection::new().delay(60_000),
        vec![
            (
                TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
                    .expect("light target"),
                LightState::new().with_on(true),
            ),
            (
                TargetSpec::from_id("room-1", Some(SchedulerTargetKind::Room))
                    .expect("room target"),
                LightState::new().with_on(true),
            ),
        ],
    );
    let error = backend
        .create_scheduled(&duplicate)
        .expect_err("duplicate resolution should fail");
    assert!(matches!(error, ControlError::Host(_)));
    assert!(error.to_string().contains("duplicate target: light"));

    let missing = scheduler_request(
        "req-missing",
        TriggerSelection::new().delay(60_000),
        vec![(
            TargetSpec::from_id("light-missing", None).expect("missing target"),
            LightState::new().with_on(true),
        )],
    );
    let error = backend
        .create_scheduled(&missing)
        .expect_err("missing target should fail");
    assert!(matches!(error, ControlError::Host(_)));
    assert!(error.to_string().contains("target id was not found"));

    let light_target = TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
        .expect("light target");
    let anchor_job = scheduler_request(
        "req-anchor-job",
        TriggerSelection::new().after_job("job-000000000001"),
        vec![(light_target.clone(), LightState::new().with_on(true))],
    );
    let error = backend
        .create_scheduled(&anchor_job)
        .expect_err("after_job anchor with unknown predecessor should be rejected");
    assert!(matches!(error, ControlError::Validation(_)));
    assert!(error.to_string().contains("was not found"));

    let anchor_transition = scheduler_request(
        "req-anchor-transition",
        TriggerSelection::new().after_transition_of(vec!["light-1".to_owned()]),
        vec![(light_target, LightState::new().with_on(true))],
    );
    let error = backend
        .create_scheduled(&anchor_transition)
        .expect_err("after_transition_of anchor without a tracked transition should be rejected");
    assert!(matches!(error, ControlError::Validation(_)));
    assert!(error.to_string().contains("tracked transition"));

    let listed = backend
        .list_scheduled(&ListScheduledRequest::new(false))
        .expect("list scheduled");
    assert!(listed.jobs().is_empty());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_methods_report_unconfigured_store() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    let request = scheduler_request(
        "req-unconfigured",
        TriggerSelection::new().delay(60_000),
        vec![(
            TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
                .expect("light target"),
            LightState::new().with_on(true),
        )],
    );
    let create_error = backend
        .create_scheduled(&request)
        .expect_err("create should fail without scheduler");
    assert!(matches!(create_error, ControlError::Host(_)));
    assert!(create_error
        .to_string()
        .contains("scheduler store is not configured"));
    let list_error = backend
        .list_scheduled(&ListScheduledRequest::new(false))
        .expect_err("list should fail without scheduler");
    assert!(list_error
        .to_string()
        .contains("scheduler store is not configured"));
    let cancel_error = backend
        .cancel_scheduled(&CancelScheduledRequest::new("job-000000000001"))
        .expect_err("cancel should fail without scheduler");
    assert!(cancel_error
        .to_string()
        .contains("scheduler store is not configured"));
    harness.shutdown().expect("shutdown");
    server.stop();
}
const SCHEDULER_TEST_BRIDGE_MS: u64 = 1_798_416_000_000;

struct TestSchedulerClock {
    now_ms: AtomicU64,
    real_pause: Duration,
}

impl TestSchedulerClock {
    fn new(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
            real_pause: Duration::ZERO,
        }
    }

    fn with_real_pause(now_ms: u64, real_pause: Duration) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
            real_pause,
        }
    }
}

impl SchedulerClock for TestSchedulerClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

impl SchedulerSleeper for TestSchedulerClock {
    fn sleep(&self, duration: Duration) {
        if !self.real_pause.is_zero() {
            std::thread::sleep(self.real_pause.min(duration));
        }
        let delta = u64::try_from(duration.as_millis()).unwrap_or(u64::MAX);
        let _ = self.now_ms.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |current| Some(current.saturating_add(delta)),
        );
    }
}

struct FixedSchedulerClock {
    now_ms: u64,
}

impl SchedulerClock for FixedSchedulerClock {
    fn now_ms(&self) -> u64 {
        self.now_ms
    }
}

struct ManualSchedulerClock {
    now_ms: AtomicU64,
}

impl ManualSchedulerClock {
    fn new(now_ms: u64) -> Self {
        Self {
            now_ms: AtomicU64::new(now_ms),
        }
    }

    fn advance_ms(&self, delta_ms: u64) {
        let _ = self.now_ms.fetch_update(
            Ordering::SeqCst,
            Ordering::SeqCst,
            |current| Some(current.saturating_add(delta_ms)),
        );
    }
}

impl SchedulerClock for ManualSchedulerClock {
    fn now_ms(&self) -> u64 {
        self.now_ms.load(Ordering::SeqCst)
    }
}

impl SchedulerSleeper for ManualSchedulerClock {
    fn sleep(&self, duration: Duration) {
        std::thread::sleep(duration.min(Duration::from_millis(5)));
    }
}

fn harness_with_manual_scheduler_clock(
    server: &TestBridge,
    store: SchedulerStore,
    clock: Arc<ManualSchedulerClock>,
    store_clock_ms: Option<u64>,
) -> Harness {
    let mut options = HarnessOptions::new(server.endpoint.clone(), trust_config())
        .with_client_options(client_options())
        .with_reconnect(reconnect_policy())
        .with_write_confirmation_timeout(Duration::from_millis(1000))
        .with_scheduler_store(store)
        .with_scheduler_clock(clock.clone())
        .with_scheduler_sleeper(clock);
    if let Some(now_ms) = store_clock_ms {
        options = options.with_clock(Arc::new(FixedClock::new(
            UNIX_EPOCH + Duration::from_millis(now_ms),
        )));
    }
    Harness::start(options).expect("harness with manual scheduler clock")
}

fn live_light_json(harness: &Harness, light_id: &str) -> Option<Value> {
    let id = ResourceId::parse(light_id).ok()?;
    let key = ResourceKey::new("light", id);
    harness
        .store()
        .select(|state| state.resource(&key).map(|snapshot| snapshot.to_json()))
}

fn emit_light_update(server: &TestBridge, event_id: &str, light: Value) {
    server.state.add_resource(light.clone());
    let resource = server
        .state
        .resource_by_type_and_id("light", "light-1")
        .unwrap_or(light);
    server.state.emit_update(event_id, vec![resource]);
}

fn harness_with_scheduler_clock(
    server: &TestBridge,
    store: SchedulerStore,
    clock: Arc<TestSchedulerClock>,
) -> Harness {
    Harness::start(
        HarnessOptions::new(server.endpoint.clone(), trust_config())
            .with_client_options(client_options())
            .with_reconnect(reconnect_policy())
            .with_write_confirmation_timeout(Duration::from_millis(1000))
            .with_scheduler_store(store)
            .with_scheduler_clock(clock.clone())
            .with_scheduler_sleeper(clock),
    )
    .expect("harness with scheduler clock")
}

fn spawn_scheduled_light_responder(
    server: &TestBridge,
) -> JoinHandle<()> {
    let state = server.state.clone();
    std::thread::spawn(move || {
        wait_until("scheduled light PUT", Duration::from_secs(5), || {
            state.count_requests("PUT", "/clip/v2/resource/light/light-1") > 0
        });
        state.add_resource(light_json("light-1", "Desk", true, 40.0));
        if let Some(light) = state.resource_by_type_and_id("light", "light-1") {
            state.emit_update("evt-scheduled-light-1", vec![light]);
        }
    })
}

#[test]
fn scheduler_worker_fires_due_job_once_and_persists_terminal_and_notification() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path.clone());
    let clock = Arc::new(TestSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_scheduler_clock(&server, store.clone(), clock);
    wait_connected(&harness);
    let responder = spawn_scheduled_light_responder(&server);
    let backend = harness.backend();
    let request = scheduler_request(
        "req-worker-fire",
        TriggerSelection::new().delay(200),
        vec![(
            TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
                .expect("light target"),
            scheduled_light_state(),
        )],
    )
    .with_include_off(true);
    let created = backend.create_scheduled(&request).expect("create scheduled");
    assert_eq!(created.bridge_time_ms(), SCHEDULER_TEST_BRIDGE_MS);
    let job_id = created.job().summary().job_id().to_owned();
    assert_eq!(created.job().summary().status().as_str(), "pending");
    wait_until("scheduled job fired", Duration::from_secs(5), || {
        store
            .load()
            .ok()
            .and_then(|data| {
                data.job(&job_id)
                    .map(|job| job.status().as_str() == "fired")
            })
            .unwrap_or(false)
    });
    responder.join().expect("scheduled responder");
    let data = store.load().expect("load scheduler store");
    let job = data.job(&job_id).expect("fired job");
    assert_eq!(job.status().as_str(), "fired");
    assert!(job.origin_session_id().is_none());
    let terminal = job.terminal_result().expect("terminal result");
    assert_eq!(terminal.status(), TerminalStatus::Fired);
    assert_eq!(terminal.targets().len(), 1);
    assert_eq!(terminal.targets()[0].light_id(), "light-1");
    assert_eq!(
        terminal.targets()[0].status(),
        TargetResultStatus::AppliedVerified
    );
    assert_eq!(terminal.targets()[0].transition_duration_ms(), Some(5000));
    assert_eq!(data.notifications().len(), 1);
    let notification = &data.notifications()[0];
    assert_eq!(notification.notification_id(), notification_id_for_job(&job_id));
    assert_eq!(notification.job_id(), &job_id);
    assert_eq!(notification.status(), TerminalStatus::Fired);
    assert!(!notification.is_delivered());
    assert!(notification.metadata().get("origin_session_id").is_none());
    let put_count = server
        .state
        .count_requests("PUT", "/clip/v2/resource/light/light-1");
    assert_eq!(put_count, 1);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_worker_starts_non_blocking_and_shuts_down_cleanly() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path.clone());
    let started = Instant::now();
    let harness = Harness::start(
        HarnessOptions::new(server.endpoint.clone(), trust_config())
            .with_client_options(client_options())
            .with_reconnect(reconnect_policy())
            .with_write_confirmation_timeout(Duration::from_millis(1000))
            .with_scheduler_store(store.clone())
            .with_scheduler_clock(Arc::new(FixedSchedulerClock {
                now_ms: SCHEDULER_TEST_BRIDGE_MS,
            })),
    )
    .expect("harness with scheduler");
    assert!(started.elapsed() < Duration::from_secs(2));
    wait_connected(&harness);
    let backend = harness.backend();
    let request = scheduler_request(
        "req-worker-idle",
        TriggerSelection::new().delay(3_600_000),
        vec![(
            TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
                .expect("light target"),
            scheduled_light_state(),
        )],
    );
    let created = backend.create_scheduled(&request).expect("create scheduled");
    let job_id = created.job().summary().job_id().to_owned();
    let shutdown_started = Instant::now();
    harness.shutdown().expect("shutdown");
    assert!(shutdown_started.elapsed() < Duration::from_secs(2));
    let data = store.load().expect("load pending store");
    assert_eq!(
        data.job(&job_id).expect("pending job").status().as_str(),
        "pending"
    );
    assert!(data.notifications().is_empty());
    server.stop();
}

#[test]
fn scheduler_worker_is_absent_without_scheduler_store() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let harness = server.harness();
    wait_connected(&harness);
    let started = Instant::now();
    harness.shutdown().expect("shutdown");
    assert!(started.elapsed() < Duration::from_secs(2));
    server.stop();
}

#[test]
fn scheduler_worker_and_tool_caller_overlap_through_bridge_pool() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path.clone());
    let clock = Arc::new(TestSchedulerClock::with_real_pause(
        SCHEDULER_TEST_BRIDGE_MS,
        Duration::from_millis(20),
    ));
    let harness = harness_with_scheduler_clock(&server, store.clone(), clock);
    wait_connected(&harness);
    let responder = spawn_scheduled_light_responder(&server);
    server.state.set_response_delay_ms(400);
    let backend = harness.backend();
    let request = scheduler_request(
        "req-worker-concurrency",
        TriggerSelection::new().delay(200),
        vec![(
            TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light))
                .expect("light target"),
            scheduled_light_state(),
        )],
    )
    .with_include_off(true);
    let created = backend.create_scheduled(&request).expect("create scheduled");
    let job_id = created.job().summary().job_id().to_owned();
    wait_until("scheduled PUT in flight", Duration::from_secs(5), || {
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1")
            > 0
    });
    let started = Instant::now();
    let outcome = harness
        .tool_executor()
        .execute_json(GET_LIGHT_TOOL, &json!({"id": "light-1"}).to_string());
    let elapsed = started.elapsed();
    assert!(!outcome.is_error(), "tool outcome: {}", outcome.content());
    assert!(
        elapsed < Duration::from_millis(650),
        "tool call did not overlap scheduled worker bridge call: {elapsed:?}"
    );
    wait_until("scheduled job fired", Duration::from_secs(5), || {
        store
            .load()
            .ok()
            .and_then(|data| {
                data.job(&job_id)
                    .map(|job| job.status().as_str() == "fired")
            })
            .unwrap_or(false)
    });
    responder.join().expect("scheduled responder");
    harness.shutdown().expect("shutdown");
    server.stop();
}


fn anchor_after_transition_request(
    request_id: &str,
    lights: &[&str],
) -> CreateScheduledRequest {
    let light_target =
        TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light)).expect("light target");
    scheduler_request(
        request_id,
        TriggerSelection::new().after_transition_of(
            lights
                .iter()
                .map(|light_id| (*light_id).to_owned())
                .collect(),
        ),
        vec![(light_target, LightState::new().with_on(true))],
    )
}

#[test]
fn scheduler_transition_anchor_records_direct_light_expected_state() {
    let server = TestBridge::start(scheduling_resources("Desk Lamp", "active", "running"));
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path));
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(70.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(4000));
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &state, Verification::disabled())
        .expect("direct light write");
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    let created = backend
        .create_scheduled(&anchor_after_transition_request(
            "req-anchor-direct",
            &["light-1"],
        ))
        .expect("create direct anchor");
    let expected = created
        .job()
        .anchor_expected_state()
        .expect("anchor expected state")
        .get("light-1")
        .expect("light expected state");
    assert_eq!(expected["on"]["on"], json!(true));
    assert_eq!(expected["dimming"]["brightness"], json!(70.0));
    assert!(expected.get("dynamics").is_none());
    let end = created
        .job()
        .anchor_expected_end_at_ms()
        .expect("anchor expected end");
    let now = created.bridge_time_ms();
    assert!(
        end > now + 2000 && end <= now + 4000,
        "end={end} now={now}"
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_transition_anchor_records_group_write_expected_state_for_members() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path));
    wait_connected(&harness);
    let backend = harness.backend();
    let state = GroupedLightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(55.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(3000));
    let write = backend
        .set_group_with_verification(&resource_id("grouped-1"), &state, Verification::disabled())
        .expect("group write");
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    let created = backend
        .create_scheduled(&anchor_after_transition_request(
            "req-anchor-group",
            &["light-1"],
        ))
        .expect("create group anchor");
    let expected = created
        .job()
        .anchor_expected_state()
        .expect("anchor expected state")
        .get("light-1")
        .expect("member light expected state");
    assert_eq!(expected["on"]["on"], json!(true));
    assert_eq!(expected["dimming"]["brightness"], json!(55.0));
    assert!(expected.get("dynamics").is_none());
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_transition_anchor_records_target_set_group_expansion_expected_state() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
        light_json("light-2", "Floor Lamp", true, 80.0),
        room_with_lights_json("room-1", "Den", &["light-1", "light-2"]),
    ]);
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path));
    wait_connected(&harness);
    let backend = harness.backend();
    let state = LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(30.0).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(2500));
    let results = backend
        .set_targets_with_verification(
            &[write_name("Den", Some(TargetKind::Room), state)],
            Verification::disabled(),
        )
        .expect("target set group expansion write");
    assert_eq!(results.len(), 2);
    assert!(
        results
            .iter()
            .all(|result| result.status() == WriteStatus::AppliedUnverified)
    );
    let created = backend
        .create_scheduled(&anchor_after_transition_request(
            "req-anchor-target-set",
            &["light-1", "light-2"],
        ))
        .expect("create target set anchor");
    let expected = created
        .job()
        .anchor_expected_state()
        .expect("anchor expected state");
    for light_id in ["light-1", "light-2"] {
        let light_expected = expected.get(light_id).expect("member expected state");
        assert_eq!(light_expected["on"]["on"], json!(true));
        assert_eq!(light_expected["dimming"]["brightness"], json!(30.0));
        assert!(light_expected.get("dynamics").is_none());
    }
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_transition_anchor_records_scene_recall_expected_state() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 42.0),
        light_json("light-2", "Floor Lamp", true, 60.0),
        scene_with_actions_json(
            "scene-1",
            vec![
                scene_action_json(
                    "light-1",
                    json!({"on": {"on": true}, "dimming": {"brightness": 42.0}}),
                ),
                scene_action_json(
                    "light-2",
                    json!({"on": {"on": true}, "dimming": {"brightness": 60.0}}),
                ),
            ],
        ),
    ]);
    let path = temp_scheduler_path();
    let harness = server.harness_with_scheduler(SchedulerStore::new(path));
    wait_connected(&harness);
    let backend = harness.backend();
    let recall = SceneRecall::new(RecallAction::Active).with_duration(2500);
    let result = backend
        .recall_scene(&resource_id("scene-1"), &recall)
        .expect("scene recall");
    assert!(result.verified());
    let created = backend
        .create_scheduled(&anchor_after_transition_request(
            "req-anchor-scene",
            &["light-1", "light-2"],
        ))
        .expect("create scene anchor");
    let expected = created
        .job()
        .anchor_expected_state()
        .expect("anchor expected state");
    let light_one = expected.get("light-1").expect("light-1 expected");
    assert_eq!(light_one["on"]["on"], json!(true));
    assert_eq!(light_one["dimming"]["brightness"], json!(42.0));
    let light_two = expected.get("light-2").expect("light-2 expected");
    assert_eq!(light_two["on"]["on"], json!(true));
    assert_eq!(light_two["dimming"]["brightness"], json!(60.0));
    let end = created
        .job()
        .anchor_expected_end_at_ms()
        .expect("anchor expected end");
    let now = created.bridge_time_ms();
    assert!(
        end > now + 1000 && end <= now + 2500,
        "end={end} now={now}"
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

fn scheduled_state_with_brightness(brightness: f64, duration_ms: u32) -> LightState {
    LightState::new()
        .with_on(true)
        .with_dimming(DimmingState::new(brightness).expect("dimming"))
        .with_dynamics(DynamicsState::new().with_duration(duration_ms))
}

fn scheduler_light_request(
    request_id: &str,
    trigger: TriggerSelection,
    brightness: f64,
    duration_ms: u32,
) -> CreateScheduledRequest {
    let light_target =
        TargetSpec::from_id("light-1", Some(SchedulerTargetKind::Light)).expect("light target");
    scheduler_request(
        request_id,
        trigger,
        vec![(
            light_target,
            scheduled_state_with_brightness(brightness, duration_ms),
        )],
    )
}

fn wait_job_status(store: &SchedulerStore, job_id: &str, status: TerminalStatus) {
    wait_until("scheduled job terminal status", Duration::from_secs(5), || {
        store
            .load()
            .ok()
            .and_then(|data| data.job(job_id).map(|job| job.status()))
            == Some(hue_scheduler::JobStatus::Terminal(status))
    });
}

#[test]
fn scheduler_after_transition_of_anchor_fires_after_observed_transition_ends() {
    let mut transitioning_light = light_json("light-1", "Desk", true, 70.0);
    transitioning_light["dynamics"] = json!({"status": "transitioning"});
    let server = TestBridge::start(vec![
        bridge_json(),
        transitioning_light.clone(),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path);
    let clock = Arc::new(ManualSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_manual_scheduler_clock(
        &server,
        store.clone(),
        clock.clone(),
        Some(SCHEDULER_TEST_BRIDGE_MS),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let write_state = scheduled_state_with_brightness(70.0, 5000);
    let write = backend
        .set_light_with_verification(&resource_id("light-1"), &write_state, Verification::disabled())
        .expect("transition setup write");
    assert_eq!(write.status(), WriteStatus::AppliedUnverified);
    assert_eq!(
        live_light_json(&harness, "light-1")
            .expect("transitioning light")
            .pointer("/dynamics/status"),
        Some(&json!("transitioning"))
    );
    let setup_puts = server
        .state
        .count_requests("PUT", "/clip/v2/resource/light/light-1");
    assert_eq!(setup_puts, 1);
    let created = backend
        .create_scheduled(&anchor_after_transition_request(
            "req-harness-transition-fire",
            &["light-1"],
        ))
        .expect("create transition anchor");
    let job_id = created.job().summary().job_id().to_owned();
    assert_eq!(created.job().summary().status().as_str(), "pending");
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        store
            .load()
            .expect("load pending anchor store")
            .job(&job_id)
            .expect("pending anchor")
            .status()
            .as_str(),
        "pending"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        setup_puts
    );
    let responder = {
        let state = server.state.clone();
        std::thread::spawn(move || {
            wait_until("scheduled PUT after anchor", Duration::from_secs(5), || {
                state.count_requests("PUT", "/clip/v2/resource/light/light-1") > setup_puts
            });
            state.add_resource(light_json("light-1", "Desk", true, 70.0));
            if let Some(light) = state.resource_by_type_and_id("light", "light-1") {
                state.emit_update("evt-anchor-scheduled-light", vec![light]);
            }
        })
    };
    let mut cleared = transitioning_light.clone();
    cleared["dynamics"] = json!({"status": "none"});
    emit_light_update(&server, "evt-anchor-transition-ended", cleared);
    wait_until("store anchor transition cleared", Duration::from_secs(2), || {
        live_light_json(&harness, "light-1")
            .and_then(|light| {
                light
                    .pointer("/dynamics/status")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
            })
            .as_deref()
            == Some("none")
    });
    clock.advance_ms(5_000);
    wait_job_status(&store, &job_id, TerminalStatus::Fired);
    responder.join().expect("anchor responder");
    let data = store.load().expect("load fired anchor store");
    let job = data.job(&job_id).expect("fired anchor");
    assert_eq!(job.status().as_str(), "fired");
    assert_eq!(data.notifications().len(), 1);
    assert_eq!(
        data.notifications()[0].status(),
        TerminalStatus::Fired
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        setup_puts + 1
    );
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        setup_puts + 1
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_after_job_anchor_fires_after_predecessor_transition_end() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path);
    let clock = Arc::new(ManualSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_manual_scheduler_clock(
        &server,
        store.clone(),
        clock.clone(),
        Some(SCHEDULER_TEST_BRIDGE_MS),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let predecessor = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-ramp-predecessor",
            TriggerSelection::new().delay(1_000),
            70.0,
            5_000,
        ))
        .expect("create predecessor");
    let predecessor_id = predecessor.job().summary().job_id().to_owned();
    let child = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-ramp-child",
            TriggerSelection::new().after_job(&predecessor_id),
            90.0,
            1_000,
        ))
        .expect("create child");
    let child_id = child.job().summary().job_id().to_owned();
    assert_eq!(child.job().summary().status().as_str(), "pending");
    let responder = {
        let state = server.state.clone();
        std::thread::spawn(move || {
            wait_until("ramp first PUT", Duration::from_secs(5), || {
                state.count_requests("PUT", "/clip/v2/resource/light/light-1") >= 1
            });
            state.add_resource(light_json("light-1", "Desk", true, 70.0));
            if let Some(light) = state.resource_by_type_and_id("light", "light-1") {
                state.emit_update("evt-ramp-first", vec![light]);
            }
            wait_until("ramp second PUT", Duration::from_secs(5), || {
                state.count_requests("PUT", "/clip/v2/resource/light/light-1") >= 2
            });
            state.add_resource(light_json("light-1", "Desk", true, 90.0));
            if let Some(light) = state.resource_by_type_and_id("light", "light-1") {
                state.emit_update("evt-ramp-second", vec![light]);
            }
        })
    };
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    clock.advance_ms(1_000);
    wait_job_status(&store, &predecessor_id, TerminalStatus::Fired);
    let data = store.load().expect("load predecessor store");
    let predecessor_terminal = data
        .job(&predecessor_id)
        .expect("predecessor")
        .terminal_result()
        .expect("predecessor terminal");
    assert_eq!(
        predecessor_terminal.targets()[0].transition_ends_at_ms(),
        Some(SCHEDULER_TEST_BRIDGE_MS + 5_000)
    );
    assert_eq!(
        data.job(&child_id).expect("pending child").status().as_str(),
        "pending"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    clock.advance_ms(3_999);
    assert_eq!(
        store
            .load()
            .expect("load pre-end store")
            .job(&child_id)
            .expect("child pre-end")
            .status()
            .as_str(),
        "pending"
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    clock.advance_ms(1);
    wait_job_status(&store, &child_id, TerminalStatus::Fired);
    responder.join().expect("ramp responder");
    let data = store.load().expect("load ramp store");
    assert_eq!(data.notifications().len(), 2);
    let child_terminal = data
        .job(&child_id)
        .expect("child")
        .terminal_result()
        .expect("child terminal");
    assert!(
        child_terminal.completed_at_ms() >= SCHEDULER_TEST_BRIDGE_MS + 5_000,
        "child completed too early: {}",
        child_terminal.completed_at_ms()
    );
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        2
    );
    wait_until("ramp final light state", Duration::from_secs(2), || {
        live_light_json(&harness, "light-1")
            .and_then(|light| {
                light
                    .pointer("/dimming/brightness")
                    .and_then(Value::as_f64)
            })
            == Some(90.0)
    });
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        2
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_after_job_drift_aborts_and_cancels_cascade_without_second_write() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path);
    let clock = Arc::new(ManualSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_manual_scheduler_clock(
        &server,
        store.clone(),
        clock.clone(),
        Some(SCHEDULER_TEST_BRIDGE_MS),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let predecessor = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-drift-predecessor",
            TriggerSelection::new().delay(1_000),
            70.0,
            5_000,
        ))
        .expect("create drift predecessor");
    let predecessor_id = predecessor.job().summary().job_id().to_owned();
    let child = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-drift-child",
            TriggerSelection::new().after_job(&predecessor_id),
            90.0,
            1_000,
        ))
        .expect("create drift child");
    let child_id = child.job().summary().job_id().to_owned();
    let grandchild = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-drift-grandchild",
            TriggerSelection::new().after_job(&child_id),
            95.0,
            1_000,
        ))
        .expect("create drift grandchild");
    let grandchild_id = grandchild.job().summary().job_id().to_owned();
    let responder = {
        let state = server.state.clone();
        std::thread::spawn(move || {
            wait_until("drift predecessor PUT", Duration::from_secs(5), || {
                state.count_requests("PUT", "/clip/v2/resource/light/light-1") >= 1
            });
            state.add_resource(light_json("light-1", "Desk", true, 70.0));
            if let Some(light) = state.resource_by_type_and_id("light", "light-1") {
                state.emit_update("evt-drift-predecessor", vec![light]);
            }
        })
    };
    clock.advance_ms(1_000);
    wait_job_status(&store, &predecessor_id, TerminalStatus::Fired);
    responder.join().expect("drift predecessor responder");
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    emit_light_update(
        &server,
        "evt-drift-after-predecessor",
        light_json("light-1", "Desk", true, 60.0),
    );
    wait_until("store drift observed", Duration::from_secs(2), || {
        live_light_json(&harness, "light-1")
            .and_then(|light| {
                light
                    .pointer("/dimming/brightness")
                    .and_then(Value::as_f64)
            })
            == Some(60.0)
    });
    clock.advance_ms(4_000);
    wait_job_status(&store, &child_id, TerminalStatus::AbortedStateDrift);
    wait_job_status(&store, &grandchild_id, TerminalStatus::Cancelled);
    let data = store.load().expect("load drift cascade store");
    assert_eq!(data.notifications().len(), 3);
    let aborted = data
        .job(&child_id)
        .expect("aborted child")
        .terminal_result()
        .expect("child terminal");
    assert_eq!(aborted.status(), TerminalStatus::AbortedStateDrift);
    assert_eq!(
        aborted.targets()[0]
            .drift()
            .first()
            .expect("drift entry")
            .baseline(),
        &json!(70.0)
    );
    assert_eq!(
        aborted.targets()[0]
            .drift()
            .first()
            .expect("drift entry")
            .observed(),
        &json!(60.0)
    );
    clock.advance_ms(30_000);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        1
    );
    assert_eq!(
        store
            .load()
            .expect("load drift store after wait")
            .job(&grandchild_id)
            .expect("grandchild cancelled")
            .status()
            .as_str(),
        "cancelled"
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_after_job_failure_cancels_cascade_without_second_write() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path);
    let clock = Arc::new(ManualSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_manual_scheduler_clock(
        &server,
        store.clone(),
        clock.clone(),
        Some(SCHEDULER_TEST_BRIDGE_MS),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let predecessor = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-failure-predecessor",
            TriggerSelection::new().delay(1_000),
            70.0,
            5_000,
        ))
        .expect("create failure predecessor");
    let predecessor_id = predecessor.job().summary().job_id().to_owned();
    let child = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-failure-child",
            TriggerSelection::new().after_job(&predecessor_id),
            90.0,
            1_000,
        ))
        .expect("create failure child");
    let child_id = child.job().summary().job_id().to_owned();
    let grandchild = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-failure-grandchild",
            TriggerSelection::new().after_job(&child_id),
            95.0,
            1_000,
        ))
        .expect("create failure grandchild");
    let grandchild_id = grandchild.job().summary().job_id().to_owned();
    server.state.fail_next_puts(3);
    clock.advance_ms(1_000);
    wait_job_status(&store, &predecessor_id, TerminalStatus::Failed);
    wait_job_status(&store, &child_id, TerminalStatus::Cancelled);
    wait_job_status(&store, &grandchild_id, TerminalStatus::Cancelled);
    let data = store.load().expect("load failure cascade store");
    assert_eq!(data.notifications().len(), 3);
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        3
    );
    clock.advance_ms(30_000);
    std::thread::sleep(Duration::from_millis(60));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        3
    );
    assert_eq!(
        store
            .load()
            .expect("load failure store after wait")
            .job(&child_id)
            .expect("child cancelled")
            .status()
            .as_str(),
        "cancelled"
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}

#[test]
fn scheduler_control_cancel_cascades_after_job_chain_without_later_write() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", true, 20.0),
        room_json(),
        grouped_light_json(),
    ]);
    let path = temp_scheduler_path();
    let store = SchedulerStore::new(path);
    let clock = Arc::new(ManualSchedulerClock::new(SCHEDULER_TEST_BRIDGE_MS));
    let harness = harness_with_manual_scheduler_clock(
        &server,
        store.clone(),
        clock.clone(),
        Some(SCHEDULER_TEST_BRIDGE_MS),
    );
    wait_connected(&harness);
    let backend = harness.backend();
    let predecessor = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-cancel-predecessor",
            TriggerSelection::new().delay(60_000),
            70.0,
            5_000,
        ))
        .expect("create cancel predecessor");
    let predecessor_id = predecessor.job().summary().job_id().to_owned();
    let child = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-cancel-child",
            TriggerSelection::new().after_job(&predecessor_id),
            90.0,
            1_000,
        ))
        .expect("create cancel child");
    let child_id = child.job().summary().job_id().to_owned();
    let grandchild = backend
        .create_scheduled(&scheduler_light_request(
            "req-harness-cancel-grandchild",
            TriggerSelection::new().after_job(&child_id),
            95.0,
            1_000,
        ))
        .expect("create cancel grandchild");
    let grandchild_id = grandchild.job().summary().job_id().to_owned();
    let cancelled = backend
        .cancel_scheduled(&CancelScheduledRequest::new(&predecessor_id))
        .expect("cancel cascade");
    assert_eq!(
        cancelled.cancelled_job_ids(),
        &[
            predecessor_id.clone(),
            child_id.clone(),
            grandchild_id.clone(),
        ]
    );
    let data = store.load().expect("load cancel cascade store");
    assert_eq!(data.notifications().len(), 3);
    for job_id in [&predecessor_id, &child_id, &grandchild_id] {
        assert_eq!(
            data.job(job_id).expect("cancelled job").status().as_str(),
            "cancelled"
        );
    }
    clock.advance_ms(120_000);
    std::thread::sleep(Duration::from_millis(80));
    assert_eq!(
        server
            .state
            .count_requests("PUT", "/clip/v2/resource/light/light-1"),
        0
    );
    harness.shutdown().expect("shutdown");
    server.stop();
}
