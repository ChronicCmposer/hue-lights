use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, UNIX_EPOCH};

use hue_harness::{Clock, FixedClock, Harness, HarnessOptions, ListenerStatus, SeedStatus};
use hue_tools::{
    BrightnessAdjustment, HueReadSource, RECALL_SCENE_TOOL, SET_LIGHT_TOOL, TargetKind,
    TargetSelector, TargetState, TargetWrite, WritePath, execute_tool,
};
use libhue::state::{
    ColorState, DimmingState, DynamicsState, Effect, EffectsState, GradientPoint, GradientState,
    RecallAction, XyColor,
};
use libhue::{
    BridgeEndpoint, BridgeTrustConfig, ErrorCategory, HueClientOptions, HttpTimeouts, LightState,
    ResourceId, ResourceType, RetryPolicy, SceneRecall,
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
        }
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

    fn emit_update(&self, event_id: &str, resources: Vec<Value>) {
        let payload = serde_json::to_string(&json!([{
            "id": event_id,
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "update",
            "data": resources
        }]))
        .expect("payload");
        let _ = self.events.send(StreamMessage::Data(format!(
            "id: {event_id}\ndata: {payload}\n\n"
        )));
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
    state
        .requests
        .lock()
        .expect("requests lock")
        .push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
        });
    if method == "GET" && target == "/eventstream/clip/v2" {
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
                || path.starts_with("/clip/v2/resource/grouped_light/") =>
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
                || path.starts_with("/clip/v2/resource/scene/") =>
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
                let identifier = json!({"rid": id, "rtype": kind});
                (200, BridgeState::envelope(vec![identifier]))
            }
        }
        _ => (404, BridgeState::envelope(vec![])),
    };
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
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
fn advisory_error_array_with_confirming_event_succeeds() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness();
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.advisory_next_puts(1);
    let state_for_emitter = server.state.clone();
    let emitter = std::thread::spawn(move || {
        wait_until("advisory put request", Duration::from_secs(2), || {
            state_for_emitter.count_requests("PUT", "/clip/v2/resource/light/light-1") == 1
        });
        state_for_emitter.emit_update(
            "evt-advisory-confirm",
            vec![json!({
                "id": "light-1",
                "type": "light",
                "on": {"on": true},
                "dimming": {"brightness": 30.0}
            })],
        );
    });
    let outcome = execute_tool(
        backend.as_ref(),
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 30.0}}
        }),
    );
    emitter.join().expect("join emitter");
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], true, "unexpected outcome: {}", outcome.content());
    assert_eq!(value["result"]["verified"], true);
    assert_eq!(value["result"]["observed"]["dimming"]["brightness"], 30.0);
    assert!(value["result"].get("diagnostics").is_none());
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
fn unconfirmed_timeout_reports_observed_cache_and_advisory_diagnostics() {
    let server = TestBridge::start(vec![
        bridge_json(),
        light_json("light-1", "Desk", false, 20.0),
    ]);
    let harness = server.harness_with(Duration::from_millis(80), reconnect_policy());
    wait_connected(&harness);
    let backend = harness.backend();
    server.state.advisory_next_puts(1);
    let outcome = execute_tool(
        backend.as_ref(),
        SET_LIGHT_TOOL,
        &json!({
            "id": "light-1",
            "state": {"on": {"on": true}, "dimming": {"brightness": 55.0}}
        }),
    );
    assert!(outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(
        value,
        json!({
            "ok": false,
            "error": {
                "category": "unconfirmed",
                "message": "light light-1 write was not confirmed",
                "results": [{
                    "resource_id": "light-1",
                    "resource_type": "light",
                    "verified": false,
                    "observed": {
                        "on": {"on": false},
                        "dimming": {"brightness": 20.0, "min_dim_level": 1.0},
                        "color_temperature": {
                            "mirek": 300,
                            "mirek_valid": true,
                            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
                        },
                        "color": {"xy": {"x": 0.3, "y": 0.4}, "gamut_type": "C"}
                    }
                }],
                "diagnostics": ["bridge reported communication issues"]
            }
        })
    );
    assert!(!outcome.content().contains("55.0"));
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
fn recall_scene_unconfirmed_timeout_reports_observed_light_and_advisory_diagnostics() {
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
    server.state.advisory_next_puts(1);
    let outcome = execute_tool(
        backend.as_ref(),
        RECALL_SCENE_TOOL,
        &json!({"id": "scene-1", "recall": {"action": "active"}}),
    );
    assert!(outcome.is_error());
    let value: Value = serde_json::from_str(outcome.content()).expect("outcome json");
    assert_eq!(value["ok"], false);
    assert_eq!(value["error"]["category"], "unconfirmed");
    assert_eq!(
        value["error"]["message"],
        "scene scene-1 recall was not confirmed for 1 of 1 lights"
    );
    assert_eq!(value["error"]["results"][0]["resource_id"], "light-1");
    assert_eq!(value["error"]["results"][0]["verified"], false);
    assert_eq!(value["error"]["results"][0]["observed"]["on"]["on"], false);
    assert_eq!(
        value["error"]["results"][0]["observed"]["dimming"]["brightness"],
        20.0
    );
    assert_eq!(
        value["error"]["diagnostics"],
        json!(["bridge reported communication issues"])
    );
    assert!(!outcome.content().contains("55.0"));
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
