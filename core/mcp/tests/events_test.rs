use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hue_mcp::{
    Advertisement, Advertiser, Server, ServerOptions, ServiceRecord,
    events::{
        EventRecord, EventsHub, MAX_EVENTS_PER_SUBSCRIBER, SubscriptionTermination,
        active_params, event_params, heartbeat_params, parse_events_stream_params,
        request_key_from_request_id, terminated_params,
    },
};
use hue_scheduler::{SCHEDULER_SCHEMA_VERSION, SchedulerData, SchedulerStore, format_utc_ms};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const BRIDGE_DATE: &str = "Wed, 31 Dec 2026 12:00:00 GMT";
const PROTOCOL_VERSION: &str = "2026-07-28";

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-mcp-test-{label}-{}-{id}",
            std::process::id()
        ));
        std::fs::create_dir_all(&path).expect("temp dir");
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

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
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
        "id_v1": format!("/lights/{id}"),
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "desk_lamp"},
        "on": {"on": on},
        "dimming": {"brightness": brightness, "min_dim_level": 1.0}
    })
}

fn bridge_resources() -> Vec<Value> {
    vec![
        bridge_json(),
        light_json("light-a", &format!("Alpha Lamp {APP_KEY}"), false, 20.0),
        light_json("light-b", "Beta Lamp", true, 80.0),
    ]
}

struct MockBridge {
    endpoint: String,
    stop: Arc<AtomicBool>,
    join: Mutex<Option<thread::JoinHandle<()>>>,
}

impl MockBridge {
    fn start() -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = Arc::clone(&stop);
        let requests = Arc::new(Mutex::new(Vec::new()));
        let thread_requests = Arc::clone(&requests);
        let (sender, receiver) = std::sync::mpsc::channel();
        let join = thread::spawn(move || {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("bridge runtime");
            runtime.block_on(async move {
                let listener = TokioTcpListener::bind("127.0.0.1:0")
                    .await
                    .expect("bind bridge");
                let address = listener.local_addr().expect("bridge address");
                sender.send(address).expect("send bridge address");
                let acceptor = bridge_acceptor();
                loop {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    match tokio::time::timeout(Duration::from_millis(20), listener.accept())
                        .await
                    {
                        Ok(Ok((socket, _))) => {
                            let acceptor = acceptor.clone();
                            let requests = Arc::clone(&thread_requests);
                            tokio::spawn(async move {
                                let _ = serve_bridge_connection(socket, acceptor, requests).await;
                            });
                        }
                        Ok(Err(_)) => break,
                        Err(_) => continue,
                    }
                }
            });
        });
        let address = receiver.recv().expect("bridge address");
        Self {
            endpoint: address.to_string(),
            stop,
            join: Mutex::new(Some(join)),
        }
    }

    fn endpoint(&self) -> &str {
        &self.endpoint
    }
}

impl Drop for MockBridge {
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
fn bridge_acceptor() -> TlsAcceptor {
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

async fn serve_bridge_connection(
    socket: TokioTcpStream,
    acceptor: TlsAcceptor,
    requests: Arc<Mutex<Vec<String>>>,
) -> std::io::Result<()> {
    let mut tls = acceptor.accept(socket).await?;
    let mut buffer = Vec::new();
    let mut scratch = [0_u8; 1024];
    loop {
        if let Some(position) = buffer
            .windows(4)
            .position(|window| window == b"\r\n\r\n")
        {
            let head = String::from_utf8_lossy(&buffer[..position]).to_string();
            let request_line = head.lines().next().unwrap_or_default();
            let mut parts = request_line.split_whitespace();
            let method = parts.next().unwrap_or_default().to_owned();
            let target = parts.next().unwrap_or_default().to_owned();
            requests
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .push(format!("{method} {target}"));
            if method == "GET" && target == "/eventstream/clip/v2" {
                let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                tls.write_all(header.as_bytes()).await?;
                tls.flush().await?;
                let mut read_buffer = [0_u8; 64];
                loop {
                    match tls.read(&mut read_buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => continue,
                    }
                }
                return Ok(());
            }
            let (status, line, body) = match (method.as_str(), target.as_str()) {
                ("GET", "/clip/v2/resource") => {
                    (200, "OK", envelope(&bridge_resources()))
                }
                ("GET", "/clip/v2/resource/bridge") => {
                    (200, "OK", envelope(&[bridge_json()]))
                }
                _ => (404, "Not Found", envelope(&[])),
            };
            let response = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nDate: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                line,
                BRIDGE_DATE,
                body.len()
            );
            tls.write_all(response.as_bytes()).await?;
            tls.write_all(body.as_bytes()).await?;
            tls.flush().await?;
            let _ = tls.shutdown().await;
            return Ok(());
        }
        let count = tls.read(&mut scratch).await?;
        if count == 0 {
            return Ok(());
        }
        buffer.extend_from_slice(&scratch[..count]);
    }
}

fn envelope(resources: &[Value]) -> String {
    json!({"errors": [], "data": resources}).to_string()
}

#[derive(Default)]
struct AdvertisementState {
    registrations: Vec<ServiceRecord>,
    unregisters: usize,
    live: usize,
}

struct FakeAdvertisement {
    state: Arc<Mutex<AdvertisementState>>,
}

impl Advertisement for FakeAdvertisement {
    fn unregister(&mut self) -> Result<(), String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.unregisters += 1;
        state.live = state.live.saturating_sub(1);
        Ok(())
    }
}

struct FakeAdvertiser {
    state: Arc<Mutex<AdvertisementState>>,
}

impl FakeAdvertiser {
    fn new() -> (Self, Arc<Mutex<AdvertisementState>>) {
        let state = Arc::new(Mutex::new(AdvertisementState::default()));
        (
            Self {
                state: Arc::clone(&state),
            },
            state,
        )
    }
}

impl Advertiser for FakeAdvertiser {
    fn advertise(&self, record: &ServiceRecord) -> Result<Box<dyn Advertisement>, String> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.registrations.push(record.clone());
        state.live += 1;
        drop(state);
        Ok(Box::new(FakeAdvertisement {
            state: Arc::clone(&self.state),
        }))
    }
}

fn server_env() -> impl Fn(&str) -> Option<String> {
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let env_values = [
        ("HUE_BRIDGE_CERT_SHA256".to_owned(), fingerprint),
        ("HUE_APPLICATION_KEY".to_owned(), APP_KEY.to_owned()),
    ];
    move |name: &str| {
        env_values
            .iter()
            .find(|(key, _)| key.as_str() == name)
            .map(|(_, value)| value.clone())
    }
}

struct TestServer {
    server: Option<Server>,
    address: String,
}

impl TestServer {
    fn start(temp: &TempDir, bridge: &MockBridge) -> Self {
        Self::start_with_heartbeat(temp, bridge, Duration::from_secs(30))
    }

    fn start_with_heartbeat(temp: &TempDir, bridge: &MockBridge, heartbeat: Duration) -> Self {
        let (advertiser, _) = FakeAdvertiser::new();
        let env = server_env();
        let options = ServerOptions::new(Some(bridge.endpoint().to_owned()), 0, Some(temp.path().to_path_buf()));
        let server = Server::start_with_advertiser_and_heartbeat(&options, &env, &advertiser, heartbeat)
            .expect("start MCP server");
        let address = server.local_addr();
        assert_eq!(address.ip().to_string(), "127.0.0.1");
        assert_ne!(address.port(), 0);
        Self {
            server: Some(server),
            address: address.to_string(),
        }
    }

    fn address(&self) -> &str {
        &self.address
    }

    fn events(&self) -> EventsHub {
        self.server.as_ref().expect("server running").events()
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        if let Some(server) = self.server.take() {
            let _ = server.shutdown();
        }
    }
}

fn metadata(session_id: Option<&str>) -> Value {
    let mut meta = Map::new();
    meta.insert(
        "io.modelcontextprotocol/protocolVersion".to_owned(),
        json!(PROTOCOL_VERSION),
    );
    meta.insert(
        "io.modelcontextprotocol/clientCapabilities".to_owned(),
        json!({}),
    );
    meta.insert(
        "io.modelcontextprotocol/clientInfo".to_owned(),
        json!({"name": "events-test", "version": "1.0"}),
    );
    if let Some(session_id) = session_id {
        meta.insert("ai.opencode/sessionID".to_owned(), json!(session_id));
    }
    Value::Object(meta)
}

fn raw_exchange(address: &str, request: &[u8]) -> Vec<u8> {
    let mut stream = TcpStream::connect(address).expect("connect MCP server");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("read timeout");
    stream.write_all(request).expect("write request");
    stream.flush().expect("flush request");
    let mut response = Vec::new();
    stream.read_to_end(&mut response).expect("read response");
    response
}

fn post_mcp(address: &str, body: &Value) -> Value {
    let payload = body.to_string();
    let method = body["method"].as_str().unwrap_or_default();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: {PROTOCOL_VERSION}\r\nMcp-Method: {method}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let response = raw_exchange(address, request.as_bytes());
    let split = response
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .expect("response header separator");
    let head = String::from_utf8_lossy(&response[..split]);
    let body = String::from_utf8_lossy(&response[split + 4..]);
    assert!(
        head.starts_with("HTTP/1.1 200"),
        "unexpected HTTP response: {head}\n{body}"
    );
    serde_json::from_str(&body).unwrap_or_else(|error| {
        panic!("invalid JSON response: {error}: {body}")
    })
}

fn post_notification_status(address: &str, body: &Value) -> u16 {
    let payload = body.to_string();
    let method = body["method"].as_str().unwrap_or_default();
    let request = format!(
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: {PROTOCOL_VERSION}\r\nMcp-Method: {method}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        payload.len(),
        payload
    );
    let response = raw_exchange(address, request.as_bytes());
    let head = String::from_utf8_lossy(&response[..response.len().min(64)]);
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("missing status in response: {head}"));
    status
}

fn mcp_params(params: Value) -> Value {
    match params {
        Value::Object(mut map) => {
            map.insert("_meta".to_owned(), metadata(None));
            Value::Object(map)
        }
        other => other,
    }
}

fn stream_body(id: u64, session_id: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "events/stream",
        "params": {
            "name": "hue.scheduled_job.finished",
            "arguments": {"session_id": session_id},
            "_meta": metadata(Some(session_id))
        }
    })
}

fn stream_body_with_cursor(id: u64, session_id: &str, cursor: Option<&str>) -> Value {
    let mut body = stream_body(id, session_id);
    if let Some(cursor) = cursor {
        body["params"]["cursor"] = json!(cursor);
    }
    body
}

fn scheduler_store_for(temp: &TempDir) -> SchedulerStore {
    SchedulerStore::new(temp.path().join("scheduler.json"))
}

fn notification_value(
    id: &str,
    session_id: Option<&str>,
    text: &str,
    created_at_ms: u64,
    delivered: bool,
) -> Value {
    let mut metadata = Map::new();
    metadata.insert("job_id".to_owned(), json!("job-1"));
    if let Some(session_id) = session_id {
        metadata.insert("origin_session_id".to_owned(), json!(session_id));
    }
    let mut value = json!({
        "notification_id": id,
        "job_id": "job-1",
        "status": "fired",
        "created_at_ms": created_at_ms,
        "text": text,
        "metadata": Value::Object(metadata),
    });
    if delivered {
        value["delivered_at_ms"] = json!(created_at_ms);
    }
    value
}

fn seed_notifications(temp: &TempDir, notifications: Vec<Value>) {
    let data: SchedulerData = serde_json::from_value(json!({
        "schema_version": SCHEDULER_SCHEMA_VERSION,
        "next_job_sequence": 1,
        "jobs": [],
        "notifications": notifications,
    }))
    .expect("scheduler data");
    scheduler_store_for(temp)
        .save(&data)
        .expect("save scheduler store");
}

fn wait_for_notification_delivered(store: &SchedulerStore, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let data = store.load().expect("load scheduler store");
        let delivered = data
            .notifications()
            .iter()
            .find(|notification| notification.notification_id() == id)
            .is_some_and(|notification| notification.is_delivered());
        if delivered {
            return;
        }
        assert!(Instant::now() < deadline, "notification {id} was not delivered");
        thread::sleep(Duration::from_millis(10));
    }
}

fn sample_record(session_id: &str, cursor: &str, event_id: &str) -> EventRecord {
    let frame = json!({
        "id": event_id,
        "source": "hue-scheduler",
        "kind": "scheduled_job_terminal",
        "text": "Scheduled job finished: lights on",
        "metadata": {"job_id": "job-1"}
    })
    .to_string();
    EventRecord::scheduled_job_finished(
        event_id,
        "2026-12-31T12:00:00.000Z",
        cursor,
        session_id,
        "Scheduled job finished: lights on",
        &frame,
    )
    .expect("sample event record")
}

fn fixture_json() -> Value {
    serde_json::from_str(include_str!("fixtures/events_opencode_2_6_7.json")).expect("parse fixture")
}

struct SseClient {
    reader: BufReader<TcpStream>,
    chunked: bool,
    pending: Vec<u8>,
}

impl SseClient {
    fn open(address: &str, body: &Value) -> Self {
        let payload = body.to_string();
        let method = body["method"].as_str().unwrap_or_default();
        let request = format!(
            "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: {PROTOCOL_VERSION}\r\nMcp-Method: {method}\r\nContent-Length: {}\r\n\r\n{}",
            payload.len(),
            payload
        );
        let mut stream = TcpStream::connect(address).expect("connect MCP server");
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .expect("read timeout");
        stream.write_all(request.as_bytes()).expect("write stream request");
        stream.flush().expect("flush stream request");
        let mut reader = BufReader::new(stream);
        let mut status = String::new();
        reader.read_line(&mut status).expect("read status line");
        assert!(
            status.starts_with("HTTP/1.1 200"),
            "unexpected stream status: {status}"
        );
        let mut chunked = false;
        loop {
            let mut header = String::new();
            reader.read_line(&mut header).expect("read stream header");
            let trimmed = header.trim_end_matches(['\r', '\n']);
            if trimmed.is_empty() {
                break;
            }
            if trimmed.to_ascii_lowercase().starts_with("transfer-encoding:")
                && trimmed.to_ascii_lowercase().contains("chunked")
            {
                chunked = true;
            }
        }
        Self {
            reader,
            chunked,
            pending: Vec::new(),
        }
    }

    fn read_more(&mut self) -> bool {
        if self.chunked {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) | Err(_) => return false,
                Ok(_) => {}
            }
            let trimmed = line.trim();
            let size_text = trimmed.split(';').next().unwrap_or_default();
            let size = match usize::from_str_radix(size_text, 16) {
                Ok(size) => size,
                Err(_) => return false,
            };
            if size == 0 {
                return false;
            }
            let mut chunk = vec![0_u8; size];
            if self.reader.read_exact(&mut chunk).is_err() {
                return false;
            }
            self.pending.extend_from_slice(&chunk);
            let mut crlf = [0_u8; 2];
            let _ = self.reader.read_exact(&mut crlf);
            true
        } else {
            let mut buffer = [0_u8; 4096];
            match self.reader.read(&mut buffer) {
                Ok(0) | Err(_) => false,
                Ok(count) => {
                    self.pending.extend_from_slice(&buffer[..count]);
                    true
                }
            }
        }
    }

    fn next_message(&mut self) -> Option<Value> {
        loop {
            if let Some(frame) = take_sse_frame(&mut self.pending) {
                let frame = String::from_utf8_lossy(&frame).into_owned();
                let mut data = String::new();
                for line in frame.lines() {
                    if let Some(rest) = line.strip_prefix("data:") {
                        if !data.is_empty() {
                            data.push('\n');
                        }
                        data.push_str(rest.trim_start());
                    }
                }
                if data.is_empty() {
                    continue;
                }
                return Some(serde_json::from_str(&data).unwrap_or_else(|error| {
                    panic!("invalid SSE JSON: {error}: {data}")
                }));
            }
            if !self.read_more() {
                return None;
            }
        }
    }

    fn expect_message(&mut self) -> Value {
        self.next_message().expect("expected SSE message")
    }
}

fn take_sse_frame(pending: &mut Vec<u8>) -> Option<Vec<u8>> {
    let mut line_start = 0;
    let mut index = 0;
    while index < pending.len() {
        if pending[index] == b'\n' {
            let mut content_end = index;
            if content_end > line_start && pending[content_end - 1] == b'\r' {
                content_end -= 1;
            }
            if content_end == line_start {
                let frame = pending[..line_start].to_vec();
                pending.drain(..=index);
                return Some(frame);
            }
            line_start = index + 1;
        }
        index += 1;
    }
    None
}

fn wait_for_subscribers(events: &EventsHub, expected: usize) {
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if events.subscriber_count() == expected {
            return;
        }
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(events.subscriber_count(), expected);
}

#[test]
fn events_capability_list_and_validation() {
    let temp = TempDir::new("events-list");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let address = server.address();
    let fixture = fixture_json();
    let discover = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "server/discover",
            "params": {"_meta": metadata(None)}
        }),
    );
    let extension = &discover["result"]["capabilities"]["extensions"]
        [fixture["capability_key"].as_str().expect("capability key")];
    assert_eq!(extension, &fixture["capability_value"], "{discover}");
    let list = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "events/list",
            "params": mcp_params(json!({}))
        }),
    );
    let events = list["result"]["events"]
        .as_array()
        .unwrap_or_else(|| panic!("events missing: {list}"));
    assert_eq!(events.len(), 1);
    assert_eq!(events[0], fixture["event_type"], "{list}");
    let unknown_event = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "events/stream",
            "params": mcp_params(json!({
                "name": "hue.unknown",
                "arguments": {"session_id": "session-a"}
            }))
        }),
    );
    assert_eq!(unknown_event["error"]["code"], json!(-32023), "{unknown_event}");
    let bad_arguments = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "events/stream",
            "params": mcp_params(json!({
                "name": "hue.scheduled_job.finished",
                "arguments": {"session_id": "session-a", "echo": "x"}
            }))
        }),
    );
    assert_eq!(bad_arguments["error"]["code"], json!(-32602), "{bad_arguments}");
    let too_long_session = "s".repeat(129);
    let long_session = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "events/stream",
            "params": mcp_params(json!({
                "name": "hue.scheduled_job.finished",
                "arguments": {"session_id": too_long_session}
            }))
        }),
    );
    assert_eq!(long_session["error"]["code"], json!(-32602), "{long_session}");
    let list_bad_cursor = post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "events/list",
            "params": mcp_params(json!({"cursor": "missing"}))
        }),
    );
    assert_eq!(list_bad_cursor["error"]["code"], json!(-32602), "{list_bad_cursor}");
}

#[test]
fn events_stream_mirrors_opencode_expected_messages() {
    let temp = TempDir::new("events-fixture");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let fixture = fixture_json();
    let mut stream = SseClient::open(server.address(), &stream_body(101, "session-fixture"));
    let active = stream.expect_message();
    assert_eq!(active["method"], fixture["messages"]["active"]["method"]);
    assert_eq!(active["params"], fixture["messages"]["active"]["params"], "{active}");
    let record = sample_record("session-fixture", "cur-1", "evt-1");
    assert_eq!(server.events().publish(record), 1);
    let event = stream.expect_message();
    assert_eq!(event["method"], fixture["messages"]["event"]["method"]);
    assert_eq!(event["params"], fixture["messages"]["event"]["params"], "{event}");
    let heartbeat = json!({
        "method": "notifications/events/heartbeat",
        "params": heartbeat_params(Some("cur-1"), &json!(101)),
    });
    assert_eq!(heartbeat, fixture["messages"]["heartbeat"]);
    server.events().shutdown();
    let terminated = stream.expect_message();
    assert_eq!(terminated["method"], fixture["messages"]["terminated"]["method"]);
    assert_eq!(
        terminated["params"],
        fixture["messages"]["terminated"]["params"],
        "{terminated}"
    );
    wait_for_subscribers(&server.events(), 0);
}

#[test]
fn events_stream_rejects_other_paths_and_delivers_only_matching_session() {
    let temp = TempDir::new("events-filter");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let mut first = SseClient::open(server.address(), &stream_body(11, "session-a"));
    let mut second = SseClient::open(server.address(), &stream_body(12, "session-b"));
    let first_active = first.expect_message();
    let second_active = second.expect_message();
    assert_eq!(first_active["method"], "notifications/events/active");
    assert_eq!(second_active["method"], "notifications/events/active");
    assert_eq!(server.events().subscriber_count(), 2);
    assert_eq!(
        first_active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        json!(11)
    );
    assert_eq!(
        second_active["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        json!(12)
    );
    assert_eq!(
        server.events().publish(sample_record("session-a", "cur-a", "evt-a")),
        1
    );
    let event = first.expect_message();
    assert_eq!(event["method"], "notifications/events/event");
    assert_eq!(event["params"]["data"]["session_id"], json!("session-a"));
    assert_eq!(
        event["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        json!(11)
    );
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 11}
            })
        ),
        202
    );
    let cancelled = first.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
    wait_for_subscribers(&server.events(), 1);
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 12}
            })
        ),
        202
    );
    let second_cancelled = second.expect_message();
    assert_eq!(second_cancelled["error"]["code"], json!(-32800), "{second_cancelled}");
    wait_for_subscribers(&server.events(), 0);
}

#[test]
fn events_heartbeat_is_bounded_and_hub_buffers_are_bounded() {
    let temp = TempDir::new("events-heartbeat");
    let bridge = MockBridge::start();
    let server = TestServer::start_with_heartbeat(&temp, &bridge, Duration::from_millis(80));
    let mut stream = SseClient::open(server.address(), &stream_body(21, "session-heartbeat"));
    let active = stream.expect_message();
    assert_eq!(active["params"]["heartbeatMs"], json!(80));
    let heartbeat = stream.expect_message();
    assert_eq!(heartbeat["method"], "notifications/events/heartbeat");
    assert_eq!(heartbeat["params"]["cursor"], active["params"]["cursor"]);
    assert_eq!(
        heartbeat["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        json!(21)
    );
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 21}
            })
        ),
        202
    );
    let cancelled = stream.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
    wait_for_subscribers(&server.events(), 0);
    let hub = EventsHub::new();
    let params = json!({
        "name": "hue.scheduled_job.finished",
        "arguments": {"session_id": "session-buffer"}
    });
    let request = parse_events_stream_params(Some(&params)).expect("stream request");
    let subscription = hub.subscribe(request, "key-1".to_owned()).expect("subscribe");
    for index in 0..MAX_EVENTS_PER_SUBSCRIBER {
        let cursor = format!("cur-{index}");
        let record = sample_record("session-buffer", &cursor, "evt-buffer");
        assert_eq!(hub.publish(record), 1, "event {index}");
    }
    assert_eq!(subscription.termination(), SubscriptionTermination::Live);
    let overflow = sample_record("session-buffer", "cur-overflow", "evt-buffer");
    assert_eq!(hub.publish(overflow), 0);
    assert_eq!(subscription.termination(), SubscriptionTermination::Terminated);
    assert_eq!(hub.subscriber_count(), 1);
    drop(subscription);
    assert_eq!(hub.subscriber_count(), 0);
    assert_eq!(
        active_params(Some("e1-0000"), false, 30_000, &json!(101)),
        json!({
            "cursor": "e1-0000",
            "truncated": false,
            "heartbeatMs": 30000,
            "_meta": {"io.modelcontextprotocol/subscriptionId": 101}
        })
    );
    assert_eq!(
        event_params(&sample_record("session-fixture", "cur-1", "evt-1"), &json!(101)),
        json!({
            "eventId": "evt-1",
            "name": "hue.scheduled_job.finished",
            "timestamp": "2026-12-31T12:00:00.000Z",
            "data": {
                "session_id": "session-fixture",
                "description": "Scheduled job finished: lights on",
                "id": "evt-1",
                "source": "hue-scheduler",
                "kind": "scheduled_job_terminal",
                "text": "Scheduled job finished: lights on",
                "metadata": {"job_id": "job-1"}
            },
            "cursor": "cur-1",
            "_meta": {"io.modelcontextprotocol/subscriptionId": 101}
        })
    );
    assert_eq!(
        terminated_params(&json!(101)),
        json!({
            "error": {"code": -32603, "message": "event stream terminated"},
            "_meta": {"io.modelcontextprotocol/subscriptionId": 101}
        })
    );
    assert_ne!(
        request_key_from_request_id(&json!(11)),
        request_key_from_request_id(&json!("11"))
    );
}

#[test]
fn events_stream_disconnect_drops_only_its_subscription() {
    let temp = TempDir::new("events-disconnect");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let mut first = SseClient::open(server.address(), &stream_body(31, "session-drop"));
    let mut second = SseClient::open(server.address(), &stream_body(32, "session-drop"));
    let first_active = first.expect_message();
    let second_active = second.expect_message();
    assert_eq!(first_active["method"], "notifications/events/active");
    assert_eq!(second_active["method"], "notifications/events/active");
    assert_eq!(server.events().subscriber_count(), 2);
    drop(first);
    wait_for_subscribers(&server.events(), 1);
    assert_eq!(
        server.events().publish(sample_record("session-drop", "cur-drop", "evt-drop")),
        1
    );
    let event = second.expect_message();
    assert_eq!(event["method"], "notifications/events/event");
    assert_eq!(
        event["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"],
        json!(32)
    );
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 32}
            })
        ),
        202
    );
    let cancelled = second.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
    wait_for_subscribers(&server.events(), 0);
}

#[test]
fn events_stream_replays_notifications_after_cursor() {
    let temp = TempDir::new("events-replay");
    let base = 1_800_000_000_000;
    seed_notifications(
        &temp,
        vec![
            notification_value("notification-job-a1", Some("session-a"), "first", base, true),
            notification_value("notification-job-a2", Some("session-a"), "second", base + 1_000, true),
            notification_value("notification-job-b1", Some("session-b"), "other", base + 2_000, true),
        ],
    );
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let mut stream = SseClient::open(
        server.address(),
        &stream_body_with_cursor(51, "session-a", Some("notification-job-a1")),
    );
    let active = stream.expect_message();
    assert_eq!(active["method"], json!("notifications/events/active"));
    assert_eq!(active["params"]["truncated"], json!(false));
    assert_eq!(active["params"]["cursor"], json!("notification-job-a2"));
    let event = stream.expect_message();
    assert_eq!(event["method"], json!("notifications/events/event"));
    assert_eq!(event["params"]["eventId"], json!("notification-job-a2"));
    assert_eq!(event["params"]["cursor"], json!("notification-job-a2"));
    assert_eq!(event["params"]["timestamp"], json!(format_utc_ms(base + 1_000)));
    let data = &event["params"]["data"];
    assert_eq!(data["id"], json!("notification-job-a2"));
    assert_eq!(data["source"], json!("hue-scheduler"));
    assert_eq!(data["kind"], json!("scheduled_job_terminal"));
    assert_eq!(data["text"], json!("second"));
    assert_eq!(data["session_id"], json!("session-a"));
    assert_eq!(data["metadata"]["origin_session_id"], json!("session-a"));
    assert_eq!(data["description"], json!("second"));
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 51}
            })
        ),
        202
    );
    let cancelled = stream.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
    wait_for_subscribers(&server.events(), 0);
}

#[test]
fn events_stream_reports_pruned_cursor_as_truncated() {
    let temp = TempDir::new("events-pruned");
    let base = 1_800_000_000_000;
    seed_notifications(
        &temp,
        vec![notification_value(
            "notification-job-p1",
            Some("session-a"),
            "retained",
            base,
            true,
        )],
    );
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let mut stream = SseClient::open(
        server.address(),
        &stream_body_with_cursor(52, "session-a", Some("notification-job-pruned")),
    );
    let active = stream.expect_message();
    assert_eq!(active["method"], json!("notifications/events/active"));
    assert_eq!(active["params"]["truncated"], json!(true));
    assert_eq!(active["params"]["cursor"], json!("notification-job-p1"));
    let event = stream.expect_message();
    assert_eq!(event["params"]["eventId"], json!("notification-job-p1"));
    assert_eq!(event["params"]["cursor"], json!("notification-job-p1"));
    assert_eq!(event["params"]["data"]["id"], json!("notification-job-p1"));
    assert_eq!(
        post_notification_status(
            server.address(),
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": 52}
            })
        ),
        202
    );
    let cancelled = stream.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
    wait_for_subscribers(&server.events(), 0);
}

#[test]
fn events_notifier_routes_matching_origin_and_acknowledges_no_origin() {
    let temp = TempDir::new("events-notifier");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let mut first = SseClient::open(server.address(), &stream_body(61, "session-a"));
    let mut second = SseClient::open(server.address(), &stream_body(62, "session-b"));
    let first_active = first.expect_message();
    let second_active = second.expect_message();
    assert_eq!(first_active["method"], json!("notifications/events/active"));
    assert_eq!(second_active["method"], json!("notifications/events/active"));
    let store = scheduler_store_for(&temp);
    seed_notifications(
        &temp,
        vec![
            notification_value(
                "notification-job-a",
                Some("session-a"),
                &format!("finished {APP_KEY}"),
                100,
                false,
            ),
            notification_value("notification-job-b", Some("session-b"), "finished b", 200, false),
            notification_value("notification-job-none", None, "no origin", 300, false),
        ],
    );
    wait_for_notification_delivered(&store, "notification-job-a");
    wait_for_notification_delivered(&store, "notification-job-b");
    wait_for_notification_delivered(&store, "notification-job-none");
    let event_a = first.expect_message();
    assert_eq!(event_a["method"], json!("notifications/events/event"));
    assert_eq!(event_a["params"]["eventId"], json!("notification-job-a"));
    assert_eq!(event_a["params"]["data"]["session_id"], json!("session-a"));
    let text = event_a["params"]["data"]["text"].as_str().expect("text");
    assert!(text.contains("[REDACTED]"), "{text}");
    assert!(!text.contains(APP_KEY), "{text}");
    let event_b = second.expect_message();
    assert_eq!(event_b["params"]["eventId"], json!("notification-job-b"));
    assert_eq!(event_b["params"]["data"]["session_id"], json!("session-b"));
    first
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("short timeout");
    second
        .reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(250)))
        .expect("short timeout");
    assert!(first.next_message().is_none());
    assert!(second.next_message().is_none());
}

#[test]
fn events_hub_replay_truncation_keeps_stream_live() {
    let hub = EventsHub::new();
    let params = json!({
        "name": "hue.scheduled_job.finished",
        "arguments": {"session_id": "session-gap"}
    });
    let request = parse_events_stream_params(Some(&params)).expect("stream request");
    let mut subscription = hub
        .subscribe(request, "key-gap".to_owned())
        .expect("subscribe");
    let mut receiver = subscription.take_receiver().expect("receiver");
    let first = sample_record("session-gap", "notification-job-1", "notification-job-1");
    hub.replay(subscription.id(), true, std::slice::from_ref(&first));
    assert_eq!(subscription.termination(), SubscriptionTermination::Live);
    let live = sample_record("session-gap", "notification-job-2", "notification-job-2");
    assert_eq!(hub.publish(live), 1);
    let replayed = receiver.try_recv().expect("replayed event");
    assert_eq!(replayed.event_id(), "notification-job-1");
    let published = receiver.try_recv().expect("live event");
    assert_eq!(published.event_id(), "notification-job-2");
    assert_eq!(subscription.termination(), SubscriptionTermination::Live);
}
