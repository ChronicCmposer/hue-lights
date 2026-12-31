use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hue_mcp::{
    INSTANCE_NAME, PATH_TXT_KEY, PATH_TXT_VALUE, SERVICE_HOST_NAME, SERVICE_TYPE, Server,
    ServerOptions, VERSION_TXT_KEY, VERSION_TXT_VALUE, mdns_txt_json,
};
use hue_scheduler::SchedulerStore;
use hue_tools::tool_definitions;
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Map, Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener as TokioTcpListener, TcpStream as TokioTcpStream};
use tokio_rustls::TlsAcceptor;

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";
const PROTOCOL_VERSION: &str = "2026-07-28";
const ORIGIN_SESSION: &str = "session-e2e-origin";

static NEXT_TEMP_ID: AtomicUsize = AtomicUsize::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = NEXT_TEMP_ID.fetch_add(1, Ordering::SeqCst);
        let path = std::env::temp_dir().join(format!(
            "hue-mcp-e2e-{label}-{}-{id}",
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
                            tokio::spawn(async move {
                                let _ = serve_bridge_connection(socket, acceptor).await;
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
                ("GET", "/clip/v2/resource") => (200, "OK", envelope(&bridge_resources())),
                ("GET", "/clip/v2/resource/bridge") => (200, "OK", envelope(&[bridge_json()])),
                _ => (404, "Not Found", envelope(&[])),
            };
            let response = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: application/json\r\nDate: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                line,
                http_date_now(),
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

fn http_date_now() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let days = (seconds / 86_400) as i64;
    let day_seconds = seconds % 86_400;
    let (year, month, day) = civil_from_days(days);
    let weekdays = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let months = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let weekday = weekdays[days.rem_euclid(7) as usize];
    let month_name = months[(month - 1) as usize];
    format!(
        "{weekday}, {day:02} {month_name} {year} {:02}:{:02}:{:02} GMT",
        day_seconds / 3600,
        (day_seconds % 3600) / 60,
        day_seconds % 60
    )
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (year + if month <= 2 { 1 } else { 0 }, month, day)
}

fn envelope(resources: &[Value]) -> String {
    json!({"errors": [], "data": resources}).to_string()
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
        let env = server_env();
        let options = ServerOptions::new(
            Some(bridge.endpoint().to_owned()),
            0,
            Some(temp.path().to_path_buf()),
        );
        let server = Server::start(&options, &env).expect("start MCP server");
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

    fn shutdown(&mut self) {
        if let Some(server) = self.server.take() {
            server.shutdown().expect("shutdown MCP server");
        }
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
        json!({"name": "e2e-test", "version": "1.0"}),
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
    let mut headers = format!(
        "POST /mcp HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nAccept: application/json, text/event-stream\r\nMCP-Protocol-Version: {PROTOCOL_VERSION}\r\nMcp-Method: {method}\r\n"
    );
    if method == "tools/call" {
        let name = body["params"]["name"].as_str().unwrap_or_default();
        headers.push_str(&format!("Mcp-Name: {name}\r\n"));
    }
    let request = format!(
        "{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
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
    head.split_whitespace()
        .nth(1)
        .and_then(|value| value.parse::<u16>().ok())
        .unwrap_or_else(|| panic!("missing status in response: {head}"))
}

fn tools_list(address: &str) -> Value {
    post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/list",
            "params": {"_meta": metadata(None)}
        }),
    )
}

fn call_tool(address: &str, name: &str, arguments: Value, session_id: Option<&str>) -> Value {
    post_mcp(
        address,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": name,
                "arguments": arguments,
                "_meta": metadata(session_id)
            }
        }),
    )
}

fn tool_text(response: &Value) -> String {
    response["result"]["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("tool text missing: {response}"))
        .to_owned()
}

fn set_at_arguments(request_id: &str, delay_ms: u64) -> Value {
    json!({
        "targets": [{"target": {"id": "light-a"}, "state": {"on": {"on": true}}}],
        "delay_ms": delay_ms,
        "request_id": request_id
    })
}

fn job_id_from_response(response: &Value) -> String {
    assert_eq!(response["result"]["isError"], json!(false), "{response}");
    let payload: Value = serde_json::from_str(&tool_text(response)).expect("tool payload");
    assert_eq!(payload["ok"], json!(true), "{payload}");
    payload["result"]["job_id"]
        .as_str()
        .expect("job id")
        .to_owned()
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

fn stream_body_with_cursor(id: u64, session_id: &str, cursor: &str) -> Value {
    let mut body = stream_body(id, session_id);
    body["params"]["cursor"] = json!(cursor);
    body
}

fn cancel_stream(address: &str, id: u64, client: &mut SseClient) {
    assert_eq!(
        post_notification_status(
            address,
            &json!({
                "jsonrpc": "2.0",
                "method": "notifications/cancelled",
                "params": {"requestId": id}
            })
        ),
        202
    );
    let cancelled = client.expect_message();
    assert_eq!(cancelled["error"]["code"], json!(-32800), "{cancelled}");
}

fn wait_for_notification_delivered(store: &SchedulerStore, id: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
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
        assert!(
            Instant::now() < deadline,
            "notification {id} was not delivered"
        );
        thread::sleep(Duration::from_millis(10));
    }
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

    fn set_read_timeout(&mut self, timeout: Duration) {
        self.reader
            .get_ref()
            .set_read_timeout(Some(timeout))
            .expect("read timeout");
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

#[test]
fn e2e_tool_surface_mdns_identity_and_no_secret_leak() {
    let temp = TempDir::new("surface");
    let bridge = MockBridge::start();
    let mut server = TestServer::start(&temp, &bridge);
    assert_eq!(SERVICE_TYPE, "_hue-lights-mcp._tcp.local.");
    assert_eq!(INSTANCE_NAME, "Hue Lights MCP");
    assert_eq!(SERVICE_HOST_NAME, "hue-lights-mcp.local.");
    assert_eq!(PATH_TXT_KEY, "path");
    assert_eq!(PATH_TXT_VALUE, "/mcp");
    assert_eq!(VERSION_TXT_KEY, "v");
    assert_eq!(VERSION_TXT_VALUE, "1");
    let txt: Value = serde_json::from_str(&mdns_txt_json()).expect("TXT JSON");
    assert_eq!(
        txt,
        json!({
            "path": "/mcp",
            "v": "1",
        })
    );
    let response = tools_list(server.address());
    let tools = response["result"]["tools"]
        .as_array()
        .unwrap_or_else(|| panic!("tools array missing: {response}"));
    let definitions = tool_definitions();
    assert_eq!(tools.len(), definitions.len());
    for definition in &definitions {
        let tool = tools
            .iter()
            .find(|tool| tool["name"] == definition.name())
            .unwrap_or_else(|| panic!("missing tool {}", definition.name()));
        assert_eq!(tool["description"], json!(definition.description()));
        assert_eq!(tool["inputSchema"], *definition.parameters());
    }
    let port = server
        .address()
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .expect("server port");
    assert_ne!(port, 0);
    let health_request = format!(
        "GET /health HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        server.address()
    );
    let health = raw_exchange(server.address(), health_request.as_bytes());
    let health_text = String::from_utf8_lossy(&health);
    assert!(health_text.starts_with("HTTP/1.1 200"), "{health_text}");
    assert!(health_text.contains("{\"status\":\"ok\"}"), "{health_text}");
    let lights = call_tool(server.address(), "hue_list_lights", json!({}), None);
    assert_eq!(lights["result"]["isError"], json!(false));
    assert!(lights.to_string().contains("[REDACTED]"), "{lights}");
    assert!(!lights.to_string().contains(APP_KEY), "{lights}");
    let state_log = std::fs::read_to_string(temp.path().join("state-updates.jsonl"))
        .expect("state log");
    assert!(!state_log.contains(APP_KEY), "{state_log}");
    assert!(state_log.contains("[REDACTED]"), "{state_log}");
    server.shutdown();
    std::net::TcpListener::bind(("127.0.0.1", port))
        .expect("HTTP listener must be released after shutdown");
    let lock = hue_scheduler::SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("scheduler owner lock must be released after shutdown");
    drop(lock);
}

#[test]
fn live_mdns_advertisement_matches_identity_and_port_when_enabled() {
    if std::env::var("HUE_MCP_LIVE_MDNS").ok().as_deref() != Some("1") {
        return;
    }
    let temp = TempDir::new("live-mdns");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let port = server
        .address()
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .expect("server port");
    let browser = mdns_sd::ServiceDaemon::new().expect("browser daemon");
    let receiver = browser.browse(SERVICE_TYPE).expect("browse service type");
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut found = false;
    while Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(Instant::now());
        match receiver.recv_timeout(remaining) {
            Ok(mdns_sd::ServiceEvent::ServiceResolved(info)) => {
                let properties = info.get_properties();
                if info.get_port() == port
                    && info.get_fullname().ends_with(SERVICE_TYPE)
                    && info.get_fullname().contains(INSTANCE_NAME)
                    && properties.get_property_val_str(PATH_TXT_KEY) == Some(PATH_TXT_VALUE)
                    && properties.get_property_val_str(VERSION_TXT_KEY) == Some(VERSION_TXT_VALUE)
                {
                    found = true;
                    break;
                }
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }
    let _ = browser.stop_browse(SERVICE_TYPE);
    if let Ok(shutdown) = browser.shutdown() {
        let _ = shutdown.recv_timeout(Duration::from_secs(2));
    }
    drop(server);
    assert!(found, "advertised mDNS service was not resolved");
}

#[test]
fn e2e_scheduled_job_event_delivery_replay_truncation_and_no_origin_ack() {
    let temp = TempDir::new("events");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let fixture = fixture_json();
    let events_list = post_mcp(
        server.address(),
        &json!({
            "jsonrpc": "2.0",
            "id": 200,
            "method": "events/list",
            "params": {"_meta": metadata(None)}
        }),
    );
    assert_eq!(
        events_list["result"]["events"][0], fixture["event_type"],
        "{events_list}"
    );
    let store = SchedulerStore::new(temp.path().join("scheduler.json"));
    let mut stream = SseClient::open(server.address(), &stream_body(201, ORIGIN_SESSION));
    let active = stream.expect_message();
    assert_eq!(active["method"], fixture["messages"]["active"]["method"]);
    assert_eq!(active["params"]["truncated"], json!(false));
    assert_eq!(active["params"]["cursor"], Value::Null);
    let response = call_tool(
        server.address(),
        "hue_set_at",
        set_at_arguments("req-e2e-origin", 250),
        Some(ORIGIN_SESSION),
    );
    let job_id = job_id_from_response(&response);
    assert!(!response.to_string().contains(ORIGIN_SESSION), "{response}");
    assert!(!response.to_string().contains(APP_KEY), "{response}");
    let notification_id = format!("notification-{job_id}");
    let event = stream.expect_message();
    assert_eq!(event["method"], fixture["messages"]["event"]["method"]);
    assert_eq!(event["params"]["eventId"], json!(notification_id));
    assert_eq!(event["params"]["cursor"], json!(notification_id));
    assert_eq!(
        event["params"]["_meta"],
        json!({"io.modelcontextprotocol/subscriptionId": 201})
    );
    assert_eq!(
        event["params"]
            .as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>()),
        fixture["messages"]["event"]["params"]
            .as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>())
    );
    let data = &event["params"]["data"];
    assert_eq!(
        data.as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>()),
        fixture["messages"]["event"]["params"]["data"]
            .as_object()
            .map(|object| object.keys().cloned().collect::<Vec<_>>())
    );
    assert_eq!(data["session_id"], json!(ORIGIN_SESSION));
    assert_eq!(data["description"], data["text"]);
    assert_eq!(data["id"], json!(notification_id));
    assert_eq!(data["source"], json!("hue-scheduler"));
    assert_eq!(data["kind"], json!("scheduled_job_terminal"));
    assert_eq!(data["metadata"]["origin_session_id"], json!(ORIGIN_SESSION));
    assert_eq!(data["metadata"]["request_id"], json!("req-e2e-origin"));
    assert_eq!(data["metadata"]["job_id"], json!(job_id));
    assert!(!event.to_string().contains(APP_KEY), "{event}");
    wait_for_notification_delivered(&store, &notification_id);
    let data = store.load().expect("load scheduler store");
    let job = data.find_by_request_id("req-e2e-origin").expect("origin job");
    assert_eq!(job.job_id(), job_id);
    assert_eq!(
        job.origin().map(|origin| origin.session_id()),
        Some(ORIGIN_SESSION)
    );
    let plain = call_tool(
        server.address(),
        "hue_set_at",
        set_at_arguments("req-e2e-no-origin", 250),
        None,
    );
    let plain_job_id = job_id_from_response(&plain);
    let plain_notification_id = format!("notification-{plain_job_id}");
    wait_for_notification_delivered(&store, &plain_notification_id);
    let data = store.load().expect("load scheduler store");
    assert!(data
        .find_by_request_id("req-e2e-no-origin")
        .expect("plain job")
        .origin()
        .is_none());
    stream.set_read_timeout(Duration::from_millis(300));
    assert!(
        stream.next_message().is_none(),
        "no-origin job must not publish an event"
    );
    stream.set_read_timeout(Duration::from_secs(10));
    cancel_stream(server.address(), 201, &mut stream);
    let mut replay = SseClient::open(server.address(), &stream_body(202, ORIGIN_SESSION));
    let replay_active = replay.expect_message();
    assert_eq!(replay_active["method"], "notifications/events/active");
    assert_eq!(replay_active["params"]["truncated"], json!(false));
    assert_eq!(replay_active["params"]["cursor"], json!(notification_id));
    let replayed = replay.expect_message();
    assert_eq!(replayed["params"]["eventId"], json!(notification_id));
    assert_eq!(replayed["params"]["data"]["session_id"], json!(ORIGIN_SESSION));
    cancel_stream(server.address(), 202, &mut replay);
    let mut truncated = SseClient::open(
        server.address(),
        &stream_body_with_cursor(203, ORIGIN_SESSION, "notification-pruned"),
    );
    let truncated_active = truncated.expect_message();
    assert_eq!(truncated_active["method"], "notifications/events/active");
    assert_eq!(truncated_active["params"]["truncated"], json!(true));
    assert_eq!(truncated_active["params"]["cursor"], json!(notification_id));
    let retained = truncated.expect_message();
    assert_eq!(retained["params"]["eventId"], json!(notification_id));
    cancel_stream(server.address(), 203, &mut truncated);
    for name in ["state-updates.jsonl", "tool-metrics.jsonl", "scheduler.json"] {
        let content = std::fs::read_to_string(temp.path().join(name)).expect("state file");
        assert!(!content.contains(APP_KEY), "{name} leaked secret: {content}");
    }
}
