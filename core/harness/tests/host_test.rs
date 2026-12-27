use std::collections::BTreeMap;
use std::future::Future;
use std::io::{self, Cursor, Read, Write};
use std::net::{Shutdown as SocketShutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hue_host::{
    Command, HostStreams, RunOptions, SharedWriter, STATE_LOG_ENV, build_snapshot, parse_args,
    resolve_state_log_path, run_host,
};
use libhue::{
    BridgeEndpoint, GroupedLightResource, HueError, LightResource, RoomResource, ZoneResource,
    build_group_views,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

mod test_build_info {
    include!(env!("HOST_BUILD_INFO_RS"));
}

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const MODEL_TOKEN: &str = "cfg-secret-token-value";
const SYSTEM_PROMPT: &str = "SYSTEM_PROMPT_SENTINEL";

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-host-test-{label}-{}-{id}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).expect("create temp dir");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone)]
struct SharedBuffer {
    bytes: Arc<Mutex<Vec<u8>>>,
}

impl SharedBuffer {
    fn new() -> Self {
        Self {
            bytes: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn text(&self) -> String {
        String::from_utf8(
            self.bytes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .clone(),
        )
        .expect("utf-8 output")
    }
}

impl Write for SharedBuffer {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        self.bytes
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .extend_from_slice(buffer);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn host_streams(input: &str) -> (HostStreams, SharedBuffer, SharedBuffer) {
    let stdout = SharedBuffer::new();
    let stderr = SharedBuffer::new();
    let streams = HostStreams::new(
        Box::new(Cursor::new(input.as_bytes().to_vec())),
        SharedWriter::new(Box::new(stdout.clone())),
        SharedWriter::new(Box::new(stderr.clone())),
    );
    (streams, stdout, stderr)
}

fn run_capture<D, Fut>(
    args: &[String],
    input: &str,
    env: &impl Fn(&str) -> Option<String>,
    discover: D,
) -> (u8, String, String)
where
    D: FnOnce() -> Fut,
    Fut: Future<Output = Result<BridgeEndpoint, HueError>>,
{
    let (mut streams, stdout, stderr) = host_streams(input);
    let code = run_host(args, env, discover, &mut streams);
    (code, stdout.text(), stderr.text())
}

fn env_lookup(entries: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> + use<> {
    let map: BTreeMap<String, String> = entries
        .iter()
        .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect();
    move |name| map.get(name).cloned()
}

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

struct ConfigSpec<'a> {
    base_url: &'a str,
    api_token: &'a str,
    system_prompt: &'a str,
    context_window_tokens: usize,
    reserved_output_tokens: usize,
    safety_margin_tokens: usize,
    max_tool_output_bytes: usize,
    max_tool_rounds: usize,
}

fn write_config(dir: &TempDir, name: &str, spec: &ConfigSpec<'_>) -> PathBuf {
    let path = dir.path().join(name);
    let document = json!({
        "apiToken": spec.api_token,
        "baseUrl": format!("{}/v1", spec.base_url),
        "model": "deepseek-v4.1-flash",
        "systemPrompt": spec.system_prompt,
        "contextWindowTokens": spec.context_window_tokens,
        "reservedOutputTokens": spec.reserved_output_tokens,
        "safetyMarginTokens": spec.safety_margin_tokens,
        "maxToolOutputBytes": spec.max_tool_output_bytes,
        "maxToolRounds": spec.max_tool_rounds
    });
    std::fs::write(&path, document.to_string()).expect("write config");
    path
}

fn default_spec<'a>(base_url: &'a str) -> ConfigSpec<'a> {
    ConfigSpec {
        base_url,
        api_token: MODEL_TOKEN,
        system_prompt: SYSTEM_PROMPT,
        context_window_tokens: 100_000,
        reserved_output_tokens: 1_000,
        safety_margin_tokens: 64,
        max_tool_output_bytes: 16_384,
        max_tool_rounds: 4,
    }
}

fn host_env(log_path: &Path) -> impl Fn(&str) -> Option<String> + use<> {
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let log_text = log_path.to_string_lossy().into_owned();
    let entries = vec![
        ("HUE_BRIDGE_CERT_SHA256", fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY.to_owned()),
        (STATE_LOG_ENV, log_text),
    ];
    let map: BTreeMap<String, String> = entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect();
    move |name| map.get(name).cloned()
}

fn host_args(config: &Path, server: &TestBridge, prompt: Option<&str>) -> Vec<String> {
    let mut args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        server.endpoint.to_string(),
    ];
    if let Some(prompt) = prompt {
        args.push(prompt.to_owned());
    }
    args
}

fn assert_no_secret(label: &str, text: &str, secret: &str) {
    assert!(
        !text.contains(secret),
        "{label} leaked secret {secret:?}: {text}"
    );
}

fn wait_until(label: &str, timeout: Duration, condition: impl Fn() -> bool) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if condition() {
            return;
        }
        thread::sleep(Duration::from_millis(5));
    }
    panic!("timed out waiting for {label}");
}

fn wait_for_log_contains(path: &Path, needle: &str, timeout: Duration) {
    wait_until(
        &format!("state log to contain {needle}"),
        timeout,
        || {
            std::fs::read_to_string(path)
                .map(|text| text.contains(needle))
                .unwrap_or(false)
        },
    );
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

fn light_resource_json(
    id: &str,
    name: &str,
    on: bool,
    brightness: Option<f64>,
    color_xy: Option<(f64, f64)>,
    mirek: Option<u16>,
) -> Value {
    let mut value = json!({
        "id": id,
        "type": "light",
        "id_v1": format!("/lights/{id}"),
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on}
    });
    if let Some(brightness) = brightness {
        value["dimming"] = json!({"brightness": brightness, "min_dim_level": 1.0});
    }
    if let Some((x, y)) = color_xy {
        value["color"] = json!({"xy": {"x": x, "y": y}, "gamut_type": "C"});
    }
    if let Some(mirek) = mirek {
        value["color_temperature"] = json!({
            "mirek": mirek,
            "mirek_valid": true,
            "mirek_schema": {"mirek_minimum": 153, "mirek_maximum": 500}
        });
    }
    value
}

fn group_resource_json(kind: &str, id: &str, name: &str, light_ids: &[&str]) -> Value {
    let children: Vec<Value> = light_ids
        .iter()
        .map(|id| json!({"rid": id, "rtype": "light"}))
        .collect();
    json!({
        "id": id,
        "type": kind,
        "id_v1": format!("/groups/{id}"),
        "children": children,
        "services": [],
        "metadata": {"name": name, "archetype": "living_room"}
    })
}

fn grouped_light_json(
    id: &str,
    owner_rid: &str,
    owner_rtype: &str,
    on: bool,
    brightness: Option<f64>,
    color_xy: Option<(f64, f64)>,
) -> Value {
    let mut value = json!({
        "id": id,
        "type": "grouped_light",
        "id_v1": format!("/groups/{id}"),
        "owner": {"rid": owner_rid, "rtype": owner_rtype},
        "on": {"on": on}
    });
    if let Some(brightness) = brightness {
        value["dimming"] = json!({"brightness": brightness});
    }
    if let Some((x, y)) = color_xy {
        value["color"] = json!({"xy": {"x": x, "y": y}});
    }
    value
}

fn scene_json(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "type": "scene",
        "id_v1": format!("/scenes/{id}"),
        "actions": [],
        "group": {"rid": "room-living", "rtype": "room"},
        "metadata": {"name": name},
        "status": {"active": "inactive"},
        "speed": 1.0,
        "auto_dynamic": false
    })
}

fn snapshot_resources() -> Vec<Value> {
    let mut light_b = light_resource_json(
        "light-b",
        "Zed Desk",
        true,
        Some(50.0),
        Some((0.3, 0.4)),
        Some(250),
    );
    light_b["effects"] = json!({"effect": "prism"});
    light_b["alert"] = json!({"action": "breathe"});
    light_b["gradient"] = json!({"points": [{"color": {"xy": {"x": 0.1, "y": 0.2}}}]});
    vec![
        bridge_json(),
        light_b,
        light_resource_json("light-a", "Alpha Lamp", false, Some(20.0), None, Some(300)),
        light_resource_json("light-c", "Alpha Lamp", true, None, None, None),
        group_resource_json("room", "room-living", "Living Room", &["light-b", "light-a"]),
        group_resource_json("zone", "zone-hall", "Hall", &["light-a"]),
        grouped_light_json(
            "grouped-room",
            "room-living",
            "room",
            true,
            Some(75.0),
            Some((0.5, 0.6)),
        ),
        scene_json("scene-1", "Scene Should Be Omitted"),
    ]
}

const EXPECTED_SNAPSHOT: &str = "Lights:\n- id=light-a name=\"Alpha Lamp\"\n- id=light-c name=\"Alpha Lamp\"\n- id=light-b name=\"Zed Desk\"\nGroups:\n- id=zone-hall name=\"Hall\"\n- id=room-living name=\"Living Room\"";

fn snapshot_from_resources(resources: &[Value]) -> String {
    let lights: Vec<LightResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("light"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("light model"))
        .collect();
    let rooms: Vec<RoomResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("room"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("room model"))
        .collect();
    let zones: Vec<ZoneResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("zone"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("zone model"))
        .collect();
    let grouped_lights: Vec<GroupedLightResource> = resources
        .iter()
        .filter(|resource| resource.get("type").and_then(Value::as_str) == Some("grouped_light"))
        .map(|resource| serde_json::from_value(resource.clone()).expect("grouped light model"))
        .collect();
    let groups = build_group_views(&rooms, &zones, &grouped_lights, &lights);
    build_snapshot(&lights, &groups)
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
    stream_connects: AtomicUsize,
    active_streams: AtomicUsize,
    events: tokio::sync::broadcast::Sender<StreamMessage>,
}

impl BridgeState {
    fn new(resources: Vec<Value>) -> Self {
        let (events, _) = tokio::sync::broadcast::channel(64);
        Self {
            resources: Mutex::new(resources),
            requests: Mutex::new(Vec::new()),
            fail_seeds: AtomicUsize::new(0),
            stream_connects: AtomicUsize::new(0),
            active_streams: AtomicUsize::new(0),
            events,
        }
    }

    fn fail_next_seeds(&self, count: usize) {
        self.fail_seeds.store(count, Ordering::SeqCst);
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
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
            .unwrap_or_else(|poisoned| poisoned.into_inner())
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
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl TestBridge {
    fn start(resources: Vec<Value>) -> Self {
        let state = Arc::new(BridgeState::new(resources));
        let state_for_thread = state.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_for_thread = stop.clone();
        let (address_sender, address_receiver) = std::sync::mpsc::channel();
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("server runtime");
            runtime.block_on(async move {
                let listener = TokioTcpListener::bind("127.0.0.1:0").await.expect("bind");
                let address = listener.local_addr().expect("local address");
                address_sender.send(address).expect("send address");
                let acceptor = server_acceptor();
                loop {
                    if stop_for_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match tokio::time::timeout(Duration::from_millis(20), listener.accept()).await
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
            stop,
            join: Mutex::new(Some(join)),
        }
    }
}

impl Drop for TestBridge {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let join = self
            .join
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .take();
        if let Some(join) = join {
            let _ = join.join();
        }
    }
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
    socket: TokioTcpStream,
    acceptor: TlsAcceptor,
    state: Arc<BridgeState>,
) -> io::Result<()> {
    let tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    let mut tls = tls;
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
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .push(RecordedRequest {
            method: method.clone(),
            target: target.clone(),
        });
    let content_length = lines
        .find_map(|line| {
            let (name, value) = line.split_once(':')?;
            if name.trim().eq_ignore_ascii_case("content-length") {
                value.trim().parse::<usize>().ok()
            } else {
                None
            }
        })
        .unwrap_or(0);
    let mut body = buffer[header_end + 4..].to_vec();
    while body.len() < content_length {
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            break;
        }
        body.extend_from_slice(&scratch[..count]);
    }
    if method == "GET" && target == "/eventstream/clip/v2" {
        let mut events = state.events.subscribe();
        let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
        tls.write_all(header.as_bytes()).await?;
        tls.flush().await?;
        state.stream_connects.fetch_add(1, Ordering::SeqCst);
        state.active_streams.fetch_add(1, Ordering::SeqCst);
        let (mut reader, mut writer) = tokio::io::split(tls);
        let reader_state = state.clone();
        let reader_task = tokio::spawn(async move {
            let mut read_buffer = [0_u8; 64];
            loop {
                match reader.read(&mut read_buffer).await {
                    Ok(0) | Err(_) => {
                        let _ = reader_state.events.send(StreamMessage::Close);
                        break;
                    }
                    Ok(_) => continue,
                }
            }
        });
        loop {
            match events.recv().await {
                Ok(StreamMessage::Data(chunk)) => {
                    writer.write_all(chunk.as_bytes()).await?;
                    writer.flush().await?;
                }
                Ok(StreamMessage::Close) | Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    break;
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
            }
        }
        reader_task.abort();
        state.active_streams.fetch_sub(1, Ordering::SeqCst);
        let _ = writer.shutdown().await;
        return Ok(());
    }
    let (status, response_body) = match (method.as_str(), target.as_str()) {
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
                let resources = state
                    .resources
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .clone();
                (200, BridgeState::envelope(resources))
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
        _ => (404, BridgeState::envelope(vec![])),
    };
    let response = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        status,
        reason(status),
        response_body.len()
    );
    tls.write_all(response.as_bytes()).await?;
    tls.write_all(response_body.as_bytes()).await?;
    tls.flush().await?;
    let _ = tls.shutdown().await;
    Ok(())
}

#[derive(Clone, Debug)]
struct CapturedRequest {
    head: String,
    body: Vec<u8>,
}

impl CapturedRequest {
    fn json(&self) -> Value {
        serde_json::from_slice(&self.body).expect("request JSON")
    }

    fn messages(&self) -> Vec<Value> {
        self.json()["messages"]
            .as_array()
            .cloned()
            .expect("messages array")
    }
}

struct ResponseSpec {
    status: &'static str,
    content_type: Option<&'static str>,
    body: Vec<u8>,
    chunk_size: usize,
    gate: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl ResponseSpec {
    fn sse(events: Vec<Value>) -> Self {
        let mut body = String::new();
        for event in &events {
            body.push_str(&format!("data: {event}\n\n"));
        }
        body.push_str("data: [DONE]\n\n");
        Self {
            status: "200 OK",
            content_type: Some("text/event-stream"),
            body: body.into_bytes(),
            chunk_size: 19,
            gate: None,
        }
    }

    fn sse_gated(events: Vec<Value>, gate: Arc<dyn Fn() + Send + Sync>) -> Self {
        let first_event_size = format!("data: {}\n\n", events[0]).len().max(1);
        let mut spec = Self::sse(events);
        spec.chunk_size = first_event_size;
        spec.gate = Some(gate);
        spec
    }

    fn status(status: &'static str, body: Value) -> Self {
        Self {
            status,
            content_type: Some("application/json"),
            body: body.to_string().into_bytes(),
            chunk_size: 19,
            gate: None,
        }
    }

    fn write(&self, stream: &mut TcpStream) {
        let mut head = format!(
            "HTTP/1.1 {}\r\nConnection: close\r\nContent-Length: {}\r\n",
            self.status,
            self.body.len()
        );
        if let Some(content_type) = self.content_type {
            head.push_str(&format!("Content-Type: {content_type}\r\n"));
        }
        head.push_str("\r\n");
        if stream.write_all(head.as_bytes()).is_err() {
            return;
        }
        for (index, chunk) in self.body.chunks(self.chunk_size.max(1)).enumerate() {
            if stream.write_all(chunk).is_err() {
                return;
            }
            let _ = stream.flush();
            if index == 0 {
                if let Some(gate) = &self.gate {
                    gate();
                }
            }
        }
    }
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn content_length(head: &str) -> usize {
    for line in head.lines() {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            return value.trim().parse().unwrap_or(0);
        }
    }
    0
}

fn read_request(stream: &mut TcpStream) -> CapturedRequest {
    let mut buffer = Vec::new();
    let mut temp = [0u8; 1024];
    loop {
        if let Some(position) = find_bytes(&buffer, b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buffer[..position]).to_string();
            let expected = content_length(&head);
            let mut body = buffer[position + 4..].to_vec();
            while body.len() < expected {
                match stream.read(&mut temp) {
                    Ok(0) | Err(_) => break,
                    Ok(read) => body.extend_from_slice(&temp[..read]),
                }
            }
            body.truncate(expected);
            return CapturedRequest { head, body };
        }
        match stream.read(&mut temp) {
            Ok(0) | Err(_) => {
                return CapturedRequest {
                    head: String::from_utf8_lossy(&buffer).to_string(),
                    body: Vec::new(),
                };
            }
            Ok(read) => buffer.extend_from_slice(&temp[..read]),
        }
    }
}

struct MockOpenAi {
    base_url: String,
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockOpenAi {
    fn start<H>(mut handler: H) -> Self
    where
        H: FnMut(usize, &CapturedRequest) -> ResponseSpec + Send + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let address = listener.local_addr().expect("local addr");
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_thread = Arc::clone(&captured);
        thread::spawn(move || {
            let mut index = 0;
            loop {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let request = read_request(&mut stream);
                captured_thread
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .push(request.clone());
                let reply = handler(index, &request);
                index += 1;
                reply.write(&mut stream);
                let _ = stream.shutdown(SocketShutdown::Write);
            }
        });
        Self {
            base_url: format!("http://{address}"),
            captured,
        }
    }

    fn requests(&self) -> Vec<CapturedRequest> {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
    }

    fn request_count(&self) -> usize {
        self.captured
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

fn text_events(content: &str, finish_reason: &str) -> Vec<Value> {
    vec![
        json!({"choices": [{"index": 0, "delta": {"content": content}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": finish_reason}]}),
    ]
}

fn tool_call_events(calls: &[(&str, &str, &str)]) -> Vec<Value> {
    let deltas: Vec<Value> = calls
        .iter()
        .enumerate()
        .map(|(index, (id, name, arguments))| {
            json!({
                "index": index,
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": arguments
                }
            })
        })
        .collect();
    vec![
        json!({"choices": [{"index": 0, "delta": {"tool_calls": deltas}}]}),
        json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "tool_calls"}]}),
    ]
}

fn no_discovery() -> impl Future<Output = Result<BridgeEndpoint, HueError>> {
    async { Err(HueError::discovery("discovery must not run")) }
}

#[test]
fn snapshot_content_order_membership_and_omission_are_deterministic() {
    let snapshot = snapshot_from_resources(&snapshot_resources());
    assert_eq!(snapshot, EXPECTED_SNAPSHOT);
    assert!(!snapshot.contains("Scene Should Be Omitted"));
    assert!(!snapshot.contains("prism"));
    assert!(!snapshot.contains("breathe"));
    assert!(!snapshot.contains("gradient"));
    assert!(snapshot.starts_with("Lights:\n"));
    assert!(snapshot.contains("\nGroups:\n"));
}

#[test]
fn snapshot_escapes_names_and_never_truncates() {
    let escaped = serde_json::from_value::<LightResource>(light_resource_json(
        "light-1",
        "Lamp \"Main\"\nLine",
        true,
        None,
        None,
        None,
    ))
    .expect("light");
    let snapshot = build_snapshot(&[escaped], &[]);
    assert_eq!(
        snapshot,
        "Lights:\n- id=light-1 name=\"Lamp \\\"Main\\\"\\nLine\"\nGroups:"
    );
    assert_eq!(snapshot.lines().count(), 3);

    let lights: Vec<LightResource> = (0..200)
        .map(|index| {
            let id = format!("light-{index:03}");
            let name = format!("Light {index:03}");
            serde_json::from_value(light_resource_json(
                &id,
                &name,
                index % 2 == 0,
                Some(50.0),
                None,
                None,
            ))
            .expect("light")
        })
        .collect();
    let large = build_snapshot(&lights, &[]);
    let lines: Vec<&str> = large.lines().collect();
    assert_eq!(lines.len(), 202);
    assert!(lines[1].contains("Light 000"));
    assert!(lines[200].contains("Light 199"));
    assert_eq!(lines[201], "Groups:");
}

#[test]
fn snapshot_handles_empty_sections() {
    assert_eq!(build_snapshot(&[], &[]), "Lights:\nGroups:");
}

#[test]
fn state_log_path_resolution_prefers_override_then_xdg_then_home() {
    let none = env_lookup(&[]);
    assert!(resolve_state_log_path(&none).is_err());

    let override_path = env_lookup(&[
        (STATE_LOG_ENV, "/var/log/custom.jsonl"),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("HOME", "/home/user"),
    ]);
    assert_eq!(
        resolve_state_log_path(&override_path).expect("override"),
        PathBuf::from("/var/log/custom.jsonl")
    );

    let xdg = env_lookup(&[
        (STATE_LOG_ENV, ""),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("HOME", "/home/user"),
    ]);
    assert_eq!(
        resolve_state_log_path(&xdg).expect("xdg"),
        PathBuf::from("/xdg/state/hue-lights/state-updates.jsonl")
    );

    let home = env_lookup(&[("XDG_STATE_HOME", ""), ("HOME", "/home/user")]);
    assert_eq!(
        resolve_state_log_path(&home).expect("home"),
        PathBuf::from("/home/user/.local/state/hue-lights/state-updates.jsonl")
    );
}

#[test]
fn args_parse_help_version_options_and_errors() {
    assert_eq!(
        parse_args(&[]).expect("empty"),
        Command::Run(RunOptions {
            config_path: None,
            bridge: None,
            prompt: None,
        })
    );
    assert_eq!(parse_args(&["--help".to_owned()]).expect("help"), Command::Help);
    assert_eq!(
        parse_args(&["--version".to_owned()]).expect("version"),
        Command::Version
    );
    assert_eq!(
        parse_args(&[
            "--config".to_owned(),
            "/tmp/config.json".to_owned(),
            "--bridge".to_owned(),
            "127.0.0.1:8443".to_owned(),
            "hello".to_owned(),
        ])
        .expect("run"),
        Command::Run(RunOptions {
            config_path: Some("/tmp/config.json".to_owned()),
            bridge: Some("127.0.0.1:8443".to_owned()),
            prompt: Some("hello".to_owned()),
        })
    );
    let errors = vec![
        vec!["--unknown".to_owned()],
        vec!["--config".to_owned()],
        vec!["--config".to_owned(), "--bridge".to_owned(), "x".to_owned()],
        vec!["--bridge".to_owned()],
        vec!["--bridge".to_owned(), "--config".to_owned(), "x".to_owned()],
        vec!["one".to_owned(), "two".to_owned()],
        vec!["--config".to_owned(), "a".to_owned(), "--config".to_owned(), "b".to_owned()],
        vec!["--bridge".to_owned(), "a".to_owned(), "--bridge".to_owned(), "b".to_owned()],
        vec![String::new()],
    ];
    for case in errors {
        assert!(parse_args(&case).is_err(), "expected error for {case:?}");
    }
}

#[test]
fn help_and_version_work_before_config_or_secrets() {
    let env = env_lookup(&[]);
    let (code, stdout, stderr) = run_capture(&["--help".to_owned()], "", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("usage: hue-harness"));
    assert!(stdout.contains("--config <path>"));
    assert!(stdout.contains("--bridge <host[:port]>"));
    assert!(stderr.is_empty());

    let (code, stdout, stderr) = run_capture(&["--version".to_owned()], "", &env, no_discovery);
    assert_eq!(code, 0);
    assert_eq!(
        stdout,
        format!(
            "hue-harness {} ({})\n",
            test_build_info::VERSION,
            test_build_info::COMMIT
        )
    );
    assert!(stderr.is_empty());

    let (code, stdout, stderr) = run_capture(
        &["--config".to_owned()],
        "",
        &env,
        no_discovery,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("--config requires a path"));
    assert!(stderr.contains("usage: hue-harness"));

    let (code, stdout, stderr) = run_capture(
        &["--unknown".to_owned()],
        "",
        &env,
        no_discovery,
    );
    assert_eq!(code, 2);
    assert!(stdout.is_empty());
    assert!(stderr.contains("unknown argument: --unknown"));
}

#[test]
fn config_load_failures_are_clear_and_secret_free() {
    let temp = TempDir::new("config-errors");
    let secret = "config-file-secret-token";
    let invalid = temp.path().join("invalid.json");
    std::fs::write(
        &invalid,
        json!({"baseUrl": "not-a-url", "apiToken": secret}).to_string(),
    )
    .expect("write invalid config");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let env = env_lookup(&[]);
    let args = vec![
        "--config".to_owned(),
        invalid.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
        "hello".to_owned(),
    ];
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("invalid config"));
    assert_no_secret("stderr", &stderr, secret);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);

    let missing = temp.path().join("missing.json");
    let args = vec![
        "--config".to_owned(),
        missing.display().to_string(),
        "--bridge".to_owned(),
        bridge.endpoint.to_string(),
    ];
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("config file"));
    assert!(stderr.contains("does not exist"));
    assert!(!missing.exists());
    assert_eq!(model.request_count(), 0);
}

impl MockOpenAi {
    fn base_url(&self) -> &str {
        &self.base_url
    }
}

#[test]
fn missing_hue_secrets_fail_startup_before_seed_and_model() {
    let temp = TempDir::new("missing-secrets");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let args = host_args(&config, &bridge, Some("hello"));

    let missing_fingerprint = env_lookup(&[(STATE_LOG_ENV, log_path.to_str().expect("path"))]);
    let (code, stdout, stderr) =
        run_capture(&args, "", &missing_fingerprint, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("HUE_BRIDGE_CERT_SHA256"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);

    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let missing_key = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let (code, stdout, stderr) = run_capture(&args, "", &missing_key, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("HUE_APPLICATION_KEY"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn bridge_override_env_and_discovery_resolution_and_fail_fast() {
    let temp = TempDir::new("bridge-resolution");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let log_path = temp.path().join("state.jsonl");
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);

    let explicit_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_BRIDGE_HOST", "127.0.0.1:1"),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(&args, "", &explicit_env, no_discovery);
    assert_eq!(code, 0, "explicit override failed: {stderr}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);

    let env_host = bridge.endpoint.to_string();
    let env_bridge = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HUE_BRIDGE_HOST", &env_host),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = vec![
        "--config".to_owned(),
        config.display().to_string(),
    ];
    let (code, _stdout, stderr) = run_capture(&args, "", &env_bridge, no_discovery);
    assert_eq!(code, 0, "environment bridge failed: {stderr}");
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 2);

    let discovery_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let discovery_called = Arc::new(AtomicBool::new(false));
    let called_for_closure = discovery_called.clone();
    let discovered_endpoint = bridge.endpoint.clone();
    let (code, _stdout, stderr) = run_capture(
        &args,
        "",
        &discovery_env,
        move || {
            called_for_closure.store(true, Ordering::SeqCst);
            let endpoint = discovered_endpoint.clone();
            async move { Ok(endpoint) }
        },
    );
    assert_eq!(code, 0, "discovery bridge failed: {stderr}");
    assert!(discovery_called.load(Ordering::SeqCst));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);

    let (code, stdout, stderr) = run_capture(
        &args,
        "",
        &discovery_env,
        || async { Err(HueError::discovery("no bridge answered")) },
    );
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("no bridge answered"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);

    let malformed_args = vec![
        "--config".to_owned(),
        config.display().to_string(),
        "--bridge".to_owned(),
        "bad/host".to_owned(),
    ];
    let (code, stdout, stderr) = run_capture(&malformed_args, "", &discovery_env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("bridge endpoint"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 3);
}

#[test]
fn unwritable_state_log_fails_startup_before_seed() {
    let temp = TempDir::new("unwritable-log");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let blocker = temp.path().join("blocker");
    std::fs::write(&blocker, "not a directory").expect("write blocker");
    let log_path = blocker.join("state.jsonl");
    let env = env_lookup(&[
        (
            "HUE_BRIDGE_CERT_SHA256",
            &cert_fingerprint(SERVER_CERT_DER),
        ),
        ("HUE_APPLICATION_KEY", APP_KEY),
        (STATE_LOG_ENV, log_path.to_str().expect("path")),
    ]);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("state update log"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 0);
    assert_eq!(model.request_count(), 0);
}

#[test]
fn state_log_records_each_dispatch_during_startup_and_listener_activity() {
    let temp = TempDir::new("state-log");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("logs").join("state-updates.jsonl");
    let bridge_state = bridge.state.clone();
    let handler_log = log_path.clone();
    let model = MockOpenAi::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(4),
            );
            bridge_state.emit_update(
                "evt-update-1",
                vec![light_resource_json(
                    "light-a",
                    "Alpha Lamp",
                    true,
                    Some(30.0),
                    None,
                    Some(300),
                )],
            );
            wait_for_log_contains(&handler_log, "\"event_received\"", Duration::from_secs(4));
            ResponseSpec::sse(text_events("Logged.", "stop"))
        }
        _ => ResponseSpec::sse(text_events("Unexpected.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("snapshot"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Logged."), "{stdout}");
    assert_eq!(stdout.matches("Logged.").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");

    wait_until("listener stream closed", Duration::from_secs(3), || {
        bridge.state.active_streams() == 0
    });
    assert!(bridge.state.stream_connects() >= 1);

    let contents = std::fs::read_to_string(&log_path).expect("state log");
    let lines: Vec<&str> = contents.lines().collect();
    assert!(lines.len() >= 4);
    let mut actions = Vec::new();
    for (index, line) in lines.iter().enumerate() {
        let record: Value = serde_json::from_str(line).expect("jsonl record");
        assert_eq!(record["sequence"], json!(index as u64 + 1));
        assert!(record["timestamp"].as_str().is_some_and(|value| !value.is_empty()));
        assert!(record["changed"].is_boolean());
        let action = record["action"]["type"].as_str().expect("action type");
        actions.push(action.to_owned());
    }
    for expected in ["seed_started", "seed_succeeded", "listener_connected", "event_received"] {
        assert!(
            actions.iter().any(|action| action == expected),
            "missing {expected} in {actions:?}"
        );
    }
    assert_no_secret("state log", &contents, MODEL_TOKEN);
    assert_no_secret("state log", &contents, APP_KEY);
}

#[test]
fn state_log_uses_xdg_state_home_and_home_defaults() {
    let temp = TempDir::new("state-default");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let bridge = TestBridge::start(snapshot_resources());
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);

    let xdg_root = temp.path().join("xdg");
    let xdg_text = xdg_root.to_string_lossy().into_owned();
    let xdg_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("XDG_STATE_HOME", &xdg_text),
    ]);
    let args = host_args(&config, &bridge, None);
    let (code, _stdout, stderr) = run_capture(&args, "", &xdg_env, no_discovery);
    assert_eq!(code, 0, "xdg run failed: {stderr}");
    let xdg_log = xdg_root.join("hue-lights").join("state-updates.jsonl");
    let contents = std::fs::read_to_string(&xdg_log).expect("xdg log");
    assert!(contents.contains("seed_started"));
    assert!(contents.contains("seed_succeeded"));

    let home_root = temp.path().join("home");
    let home_text = home_root.to_string_lossy().into_owned();
    let home_env = env_lookup(&[
        ("HUE_BRIDGE_CERT_SHA256", &fingerprint),
        ("HUE_APPLICATION_KEY", APP_KEY),
        ("HOME", &home_text),
    ]);
    let (code, _stdout, stderr) = run_capture(&args, "", &home_env, no_discovery);
    assert_eq!(code, 0, "home run failed: {stderr}");
    let home_log = home_root
        .join(".local")
        .join("state")
        .join("hue-lights")
        .join("state-updates.jsonl");
    let contents = std::fs::read_to_string(&home_log).expect("home log");
    assert!(contents.contains("seed_started"));
}

#[test]
fn one_shot_tool_roundtrip_uses_real_hue_tools() {
    let temp = TempDir::new("tool-roundtrip");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let handler_log = log_path.clone();
    let model = MockOpenAi::start(move |index, _| match index {
        0 => {
            wait_for_log_contains(
                &handler_log,
                "\"listener_connected\"",
                Duration::from_secs(4),
            );
            ResponseSpec::sse(tool_call_events(&[("call_1", "hue_list_lights", "{}")]))
        }
        _ => ResponseSpec::sse(text_events("Listed the lights.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("What lights are there?"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Listed the lights."), "{stdout}");
    assert!(stdout.contains("[hue_list_lights]"), "{stdout}");
    assert!(stdout.contains("  {\"ok\":true"), "{stdout}");
    assert!(stdout.contains("[stats] tool step="), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_list_lights")
                && line.ends_with(" ok")),
        "{stdout}"
    );
    assert!(stdout.contains("[stats] assistant step="), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("hue-harness: tool"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stdout", &stdout, MODEL_TOKEN);
    assert_no_secret("stdout", &stdout, APP_KEY);
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_no_secret("stderr", &stderr, APP_KEY);

    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first = requests[0].json();
    assert_eq!(first["tools"].as_array().expect("tools").len(), 9);
    let second_messages = requests[1].messages();
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("tool result message");
    let tool_content = tool_message["content"].as_str().expect("tool content");
    assert!(tool_content.contains("\"ok\":true"));
    assert!(tool_content.contains("Zed Desk"));
    assert!(tool_content.contains("light-a"));
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);
}

#[test]
fn tool_error_continues_turn_and_reports_final_text() {
    let temp = TempDir::new("tool-error");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(move |index, _| match index {
        0 => ResponseSpec::sse(tool_call_events(&[("call_1", "hue_get_light", "{}")])),
        _ => ResponseSpec::sse(text_events("Recovered.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Fetch a light"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Recovered."), "{stdout}");
    assert_eq!(stdout.matches("Recovered.").count(), 1, "{stdout}");
    assert!(stdout.contains("[hue_get_light]"), "{stdout}");
    assert!(stdout.contains("\"ok\":false"), "{stdout}");
    assert!(stdout.contains("\"category\":\"validation\""), "{stdout}");
    assert!(
        stdout
            .lines()
            .any(|line| line.starts_with("[stats] tool step=")
                && line.contains("hue_get_light")
                && line.ends_with(" error")),
        "{stdout}"
    );
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("hue-harness: tool"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty(), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let second_messages = requests[1].messages();
    let tool_message = second_messages
        .iter()
        .find(|message| message["role"] == "tool")
        .expect("tool result message");
    let tool_content = tool_message["content"].as_str().expect("tool content");
    assert!(tool_content.contains("\"ok\":false"));
    assert!(tool_content.contains("\"category\":\"validation\""));
}

#[test]
fn one_shot_injects_snapshot_after_system_prompt_before_user_message() {
    let temp = TempDir::new("one-shot-snapshot");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("Hello from model", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("Explain"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("Hello from model"), "{stdout}");
    assert_eq!(stdout.matches("Hello from model").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] assistant step=1"), "{stdout}");
    assert!(stdout.contains("finish=stop"), "{stdout}");
    assert!(!stdout.contains("[stats] summary"), "{stdout}");
    assert!(!stdout.contains("[I]> "), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    let requests = model.requests();
    assert_eq!(requests.len(), 1);
    let messages = requests[0].messages();
    assert_eq!(messages.len(), 3);
    assert_eq!(messages[0]["role"], "system");
    assert_eq!(messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(messages[1]["role"], "user");
    assert_eq!(messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(messages[2]["role"], "user");
    assert_eq!(messages[2]["content"], "Explain");
    assert!(!stdout.contains("Lights:"));
    assert!(!stderr.contains("Lights:"));
    assert!(!stdout.contains("Scene Should Be Omitted"));
}

#[test]
fn repl_runs_multiple_turns_injects_snapshot_and_hides_context() {
    let temp = TempDir::new("repl");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::sse(text_events("first reply", "stop")),
        _ => ResponseSpec::sse(text_events("second reply", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(
        &args,
        "first question\nsecond question\n/exit\n",
        &env,
        no_discovery,
    );
    assert_eq!(code, 0, "host failed: {stderr}");
    assert!(stdout.contains("first reply"), "{stdout}");
    assert!(stdout.contains("second reply"), "{stdout}");
    assert_eq!(stdout.matches("first reply").count(), 1, "{stdout}");
    assert_eq!(stdout.matches("second reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=2 assistant_steps=2 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert!(!stdout.contains("Lights:"));
    assert!(!stdout.contains("SYSTEM_PROMPT_SENTINEL"));
    let requests = model.requests();
    assert_eq!(requests.len(), 2);
    let first_messages = requests[0].messages();
    assert_eq!(first_messages.len(), 3);
    assert_eq!(first_messages[0]["role"], "system");
    assert_eq!(first_messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(first_messages[1]["role"], "user");
    assert_eq!(first_messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(first_messages[2]["role"], "user");
    assert_eq!(first_messages[2]["content"], "first question");

    let second_messages = requests[1].messages();
    assert_eq!(second_messages.len(), 5);
    assert_eq!(second_messages[0]["content"], SYSTEM_PROMPT);
    assert_eq!(second_messages[1]["content"], EXPECTED_SNAPSHOT);
    assert_eq!(second_messages[2]["role"], "user");
    assert_eq!(second_messages[2]["content"], "first question");
    assert_eq!(second_messages[3]["role"], "assistant");
    assert_eq!(second_messages[3]["content"], "first reply");
    assert_eq!(second_messages[4]["role"], "user");
    assert_eq!(second_messages[4]["content"], "second question");
    for request in &requests {
        let rendered = request.head.clone() + &String::from_utf8_lossy(&request.body);
        assert!(!rendered.contains("/exit"));
    }
}

#[test]
fn repl_quit_and_eof_are_graceful_and_do_not_preflight_model_requests() {
    let temp = TempDir::new("repl-eof");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| {
        ResponseSpec::sse(text_events("tail reply", "stop"))
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);

    let (code, stdout, stderr) = run_capture(&args, "/quit\n", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0 assistant_steps=0 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 0);

    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("[I]> "), "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=0 assistant_steps=0 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 0);

    let (code, stdout, stderr) =
        run_capture(&args, "tail without newline", &env, no_discovery);
    assert_eq!(code, 0);
    assert!(stdout.contains("tail reply"), "{stdout}");
    assert_eq!(stdout.matches("tail reply").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=1 assistant_steps=1 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.is_empty());
    assert_eq!(model.request_count(), 1);
}

#[test]
fn repl_turn_error_writes_stderr_redacted_and_continues() {
    let temp = TempDir::new("repl-error");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|index, _| match index {
        0 => ResponseSpec::status(
            "500 Internal Server Error",
            json!({"error": format!("upstream rejected {MODEL_TOKEN}")}),
        ),
        _ => ResponseSpec::sse(text_events("Recovered.", "stop")),
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, None);
    let (code, stdout, stderr) = run_capture(
        &args,
        "first\ntwo\n",
        &env,
        no_discovery,
    );
    assert_eq!(code, 0);
    assert!(stdout.contains("Recovered."), "{stdout}");
    assert_eq!(stdout.matches("Recovered.").count(), 1, "{stdout}");
    assert!(stdout.contains("[stats] summary"), "{stdout}");
    assert!(stdout.contains("turns=1 assistant_steps=1 tool_calls=0"), "{stdout}");
    assert!(!stdout.contains("\x1b["), "{stdout}");
    assert!(stderr.contains("hue-harness: HTTP 500"), "{stderr}");
    assert!(stderr.contains("upstream rejected"), "{stderr}");
    assert!(!stderr.contains(MODEL_TOKEN), "{stderr}");
    assert!(!stderr.contains("\x1b["), "{stderr}");
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 2);
}

#[test]
fn streaming_text_is_written_before_turn_completes() {
    let temp = TempDir::new("streaming");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let stdout = SharedBuffer::new();
    let stderr = SharedBuffer::new();
    let stdout_probe = stdout.clone();
    let gate_ran = Arc::new(AtomicBool::new(false));
    let gate_ran_inner = gate_ran.clone();
    let model = MockOpenAi::start(move |_, _| {
        let probe = stdout_probe.clone();
        let ran = gate_ran_inner.clone();
        let gate: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            wait_until(
                "streamed first chunk",
                Duration::from_secs(4),
                || probe.text().contains("First chunk"),
            );
            ran.store(true, Ordering::SeqCst);
        });
        ResponseSpec::sse_gated(
            vec![
                json!({"choices": [{"index": 0, "delta": {"content": "First chunk"}}]}),
                json!({"choices": [{"index": 0, "delta": {"content": " second part"}}]}),
                json!({"choices": [{"index": 0, "delta": {}, "finish_reason": "stop"}]}),
            ],
            gate,
        )
    });
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("stream"));
    let mut streams = HostStreams::new(
        Box::new(Cursor::new(Vec::new())),
        SharedWriter::new(Box::new(stdout.clone())),
        SharedWriter::new(Box::new(stderr.clone())),
    );
    let code = run_host(&args, &env, no_discovery, &mut streams);
    assert_eq!(code, 0, "host failed: {}", stderr.text());
    let output = stdout.text();
    assert!(output.contains("First chunk"), "{output}");
    assert!(output.contains("First chunk second part"), "{output}");
    assert!(output.contains("[stats] assistant step=1"), "{output}");
    assert!(!output.contains("[stats] summary"), "{output}");
    assert!(!output.contains("[I]> "), "{output}");
    assert!(!output.contains("\x1b["), "{output}");
    assert!(stderr.text().is_empty(), "{}", stderr.text());
    assert!(gate_ran.load(Ordering::SeqCst));
    assert_eq!(model.request_count(), 1);
}

#[test]
fn snapshot_overflow_fails_startup_without_truncation_or_model_request() {
    let temp = TempDir::new("overflow");
    let bridge = TestBridge::start(snapshot_resources());
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let spec = ConfigSpec {
        base_url: model.base_url(),
        api_token: MODEL_TOKEN,
        system_prompt: SYSTEM_PROMPT,
        context_window_tokens: 160,
        reserved_output_tokens: 32,
        safety_margin_tokens: 16,
        max_tool_output_bytes: 1024,
        max_tool_rounds: 2,
    };
    let config = write_config(&temp, "config.json", &spec);
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert!(stderr.contains("initial context requires"));
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.count_requests("GET", "/clip/v2/resource"), 1);
}

#[test]
fn seed_failure_fails_startup_fast_and_logs_seed_records() {
    let temp = TempDir::new("seed-failure");
    let bridge = TestBridge::start(snapshot_resources());
    bridge.state.fail_next_seeds(5);
    let log_path = temp.path().join("state.jsonl");
    let model = MockOpenAi::start(|_, _| ResponseSpec::sse(text_events("unused", "stop")));
    let config = write_config(&temp, "config.json", &default_spec(model.base_url()));
    let env = host_env(&log_path);
    let args = host_args(&config, &bridge, Some("hello"));
    let (code, stdout, stderr) = run_capture(&args, "", &env, no_discovery);
    assert_eq!(code, 1);
    assert!(stdout.is_empty());
    assert!(stderr.contains("startup failed"));
    assert_no_secret("stderr", &stderr, MODEL_TOKEN);
    assert_eq!(model.request_count(), 0);
    assert_eq!(bridge.state.stream_connects(), 0);
    let contents = std::fs::read_to_string(&log_path).expect("state log");
    assert!(contents.contains("seed_started"));
    assert!(contents.contains("seed_failed"));
}
