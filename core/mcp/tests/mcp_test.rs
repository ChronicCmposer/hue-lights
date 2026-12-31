use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hue_mcp::{Server, ServerOptions};
use hue_scheduler::{SchedulerData, SchedulerStore};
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
    requests: Arc<Mutex<Vec<String>>>,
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
            requests,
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
        let options = ServerOptions::new(Some(bridge.endpoint().to_owned()), 0, Some(temp.path().to_path_buf()));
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

    fn shutdown(mut self) {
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
        json!({"name": "mcp-test", "version": "1.0"}),
    );
    if let Some(session_id) = session_id {
        meta.insert("ai.opencode/sessionID".to_owned(), json!(session_id));
    }
    Value::Object(meta)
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

fn set_at_arguments(request_id: &str) -> Value {
    json!({
        "targets": [{"target": {"id": "light-a"}, "state": {"on": {"on": true}}}],
        "delay_ms": 3600000,
        "request_id": request_id
    })
}

fn scheduled_data(temp: &TempDir) -> SchedulerData {
    SchedulerStore::new(temp.path().join("scheduler.json"))
        .load()
        .expect("load scheduler data")
}

#[test]
fn tools_list_matches_hue_tools_and_rejects_other_paths() {
    let temp = TempDir::new("list");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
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
    let request = format!(
        "GET /other HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
        server.address()
    );
    let response = raw_exchange(server.address(), request.as_bytes());
    let head = String::from_utf8_lossy(&response);
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    server.shutdown();
}

#[test]
fn tool_calls_redact_application_key_and_set_error_flag() {
    let temp = TempDir::new("redact");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let response = call_tool(server.address(), "hue_list_lights", json!({}), None);
    assert_eq!(response["result"]["isError"], json!(false));
    assert!(response["result"].get("structuredContent").is_none());
    let text = tool_text(&response);
    assert!(text.contains("[REDACTED]"), "{text}");
    assert!(!text.contains(APP_KEY), "{text}");
    let log = std::fs::read_to_string(temp.path().join("state-updates.jsonl"))
        .expect("state log");
    assert!(!log.contains(APP_KEY), "{log}");
    assert!(log.contains("[REDACTED]"), "{log}");
    let error_response = call_tool(server.address(), "missing_tool", json!({}), None);
    assert_eq!(error_response["result"]["isError"], json!(true));
    let error_text = tool_text(&error_response);
    let parsed: Value = serde_json::from_str(&error_text).expect("error payload JSON");
    assert_eq!(parsed["ok"], json!(false));
    let metrics = std::fs::read_to_string(temp.path().join("tool-metrics.jsonl"))
        .expect("metrics log");
    assert!(metrics.contains("hue_list_lights"), "{metrics}");
    assert!(!metrics.contains(APP_KEY), "{metrics}");
    server.shutdown();
}

#[test]
fn session_meta_stamps_scheduled_origin_and_invalid_values_are_ignored() {
    let temp = TempDir::new("origin");
    let bridge = MockBridge::start();
    let session_id = "mcp-session-123";
    let server = {
        let fingerprint = cert_fingerprint(SERVER_CERT_DER);
        let env_values = [
            ("HUE_BRIDGE_CERT_SHA256", fingerprint),
            ("HUE_APPLICATION_KEY", APP_KEY.to_owned()),
        ];
        let env = |name: &str| -> Option<String> {
            env_values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
        };
        let options = ServerOptions::new(
            Some(bridge.endpoint().to_owned()),
            0,
            Some(temp.path().to_path_buf()),
        );
        let server = Server::start(&options, &env).expect("start MCP server");
        let address = server.local_addr().to_string();
        let stamped = call_tool(
            &address,
            "hue_set_at",
            set_at_arguments("req-mcp-origin"),
            Some(session_id),
        );
        assert_eq!(stamped["result"]["isError"], json!(false));
        assert!(!stamped.to_string().contains(session_id), "{stamped}");
        let plain = call_tool(
            &address,
            "hue_set_at",
            set_at_arguments("req-mcp-plain"),
            None,
        );
        assert_eq!(plain["result"]["isError"], json!(false));
        let invalid = call_tool(
            &address,
            "hue_set_at",
            set_at_arguments("req-mcp-invalid"),
            Some("bad\nsession"),
        );
        assert_eq!(invalid["result"]["isError"], json!(false));
        let listed = call_tool(
            &address,
            "hue_list_scheduled",
            json!({"detail": true}),
            Some(session_id),
        );
        assert_eq!(listed["result"]["isError"], json!(false));
        assert!(!listed.to_string().contains(session_id), "{listed}");
        let metrics = std::fs::read_to_string(temp.path().join("tool-metrics.jsonl"))
            .expect("metrics log");
        assert!(!metrics.contains(session_id), "{metrics}");
        let log = std::fs::read_to_string(temp.path().join("state-updates.jsonl"))
            .expect("state log");
        assert!(!log.contains(session_id), "{log}");
        server
    };
    let data = scheduled_data(&temp);
    let stamped = data
        .find_by_request_id("req-mcp-origin")
        .expect("stamped job");
    assert_eq!(
        stamped.origin().map(|origin| origin.session_id()),
        Some(session_id)
    );
    assert!(data
        .find_by_request_id("req-mcp-plain")
        .expect("plain job")
        .origin()
        .is_none());
    assert!(data
        .find_by_request_id("req-mcp-invalid")
        .expect("invalid job")
        .origin()
        .is_none());
    server.shutdown().expect("shutdown MCP server");
}

fn binary_path() -> PathBuf {
    PathBuf::from(std::env::var("MCP_BIN").expect("MCP_BIN environment variable"))
}

fn spawn_binary(args: &[String]) -> Child {
    let fingerprint = cert_fingerprint(SERVER_CERT_DER);
    let mut command = Command::new(binary_path());
    command.args(args);
    command.env_clear();
    command.env("HUE_BRIDGE_CERT_SHA256", fingerprint);
    command.env("HUE_APPLICATION_KEY", APP_KEY);
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command.spawn().expect("spawn MCP binary")
}

fn parse_port(line: &str) -> u16 {
    let marker = "http://127.0.0.1:";
    let start = line.find(marker).expect("loopback URL") + marker.len();
    let rest = &line[start..];
    let end = rest.find("/mcp").expect("/mcp path");
    rest[..end].parse().expect("loopback port")
}

#[test]
fn binary_starts_on_loopback_ephemeral_port_and_shuts_down_on_sigterm() {
    let temp = TempDir::new("binary");
    let bridge = MockBridge::start();
    let args = vec![
        "--bridge".to_owned(),
        bridge.endpoint().to_owned(),
        "--state-dir".to_owned(),
        temp.path().display().to_string(),
        "--port".to_owned(),
        "0".to_owned(),
    ];
    let mut child = spawn_binary(&args);
    let stderr = child.stderr.take().expect("stderr pipe");
    let mut reader = BufReader::new(stderr);
    let mut line = String::new();
    reader.read_line(&mut line).expect("read startup line");
    assert!(line.contains("listening on http://127.0.0.1:"), "{line}");
    let port = parse_port(&line);
    assert_ne!(port, 0);
    let address = format!("127.0.0.1:{port}");
    let response = tools_list(&address);
    assert_eq!(
        response["result"]["tools"].as_array().map(|tools| tools.len()),
        Some(tool_definitions().len())
    );
    let pid = child.id() as libc::pid_t;
    assert_eq!(unsafe { libc::kill(pid, libc::SIGTERM) }, 0);
    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.try_wait().expect("wait child") {
            Some(status) => break status,
            None if Instant::now() >= deadline => panic!("MCP binary did not stop on SIGTERM"),
            None => thread::sleep(Duration::from_millis(20)),
        }
    };
    assert_eq!(status.code(), Some(0));
    let mut rest = String::new();
    let _ = reader.read_line(&mut rest);
    assert!(!rest.contains(APP_KEY), "{rest}");
}

#[test]
fn server_starts_on_loopback_with_health_and_releases_resources_on_shutdown() {
    let temp = TempDir::new("lifecycle");
    let bridge = MockBridge::start();
    let server = TestServer::start(&temp, &bridge);
    let requests = bridge
        .requests
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone();
    assert!(
        requests
            .iter()
            .any(|request| request == "GET /clip/v2/resource"),
        "bridge seed did not complete: {requests:?}"
    );
    let address = server.address().to_owned();
    let request = format!(
        "GET /health HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n"
    );
    let response = raw_exchange(&address, request.as_bytes());
    let text = String::from_utf8_lossy(&response);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");
    assert!(text.contains("{\"status\":\"ok\"}"), "{text}");
    let port = address
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse::<u16>().ok())
        .expect("loopback port");
    server.shutdown();
    std::net::TcpListener::bind(("127.0.0.1", port))
        .expect("HTTP listener must be released after shutdown");
    let lock = SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("scheduler owner lock must be released after shutdown");
    drop(lock);
}

#[test]
fn server_drop_releases_http_listener_and_scheduler_lock() {
    let temp = TempDir::new("drop");
    let bridge = MockBridge::start();
    let port = {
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
        address.port()
    };
    std::net::TcpListener::bind(("127.0.0.1", port))
        .expect("HTTP listener must be released after drop");
    let lock = SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("scheduler owner lock must be released after drop");
    drop(lock);
}

#[test]
fn startup_failure_releases_resources_when_http_bind_fails() {
    let temp = TempDir::new("bind");
    let bridge = MockBridge::start();
    let occupied = std::net::TcpListener::bind("127.0.0.1:0").expect("occupy loopback port");
    let port = occupied.local_addr().expect("occupied address").port();
    let env = server_env();
    let options = ServerOptions::new(
        Some(bridge.endpoint().to_owned()),
        port,
        Some(temp.path().to_path_buf()),
    );
    let error = Server::start(&options, &env)
        .err()
        .expect("occupied port must fail startup");
    assert!(
        error.contains("failed to bind loopback HTTP listener"),
        "{error}"
    );
    let lock = SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("scheduler owner lock must be released after failed startup");
    drop(lock);
    drop(occupied);
}

#[test]
fn startup_failure_releases_resources_when_bridge_seed_fails() {
    let temp = TempDir::new("seed");
    let env = server_env();
    let options = ServerOptions::new(
        Some("127.0.0.1:1".to_owned()),
        0,
        Some(temp.path().to_path_buf()),
    );
    let error = Server::start(&options, &env)
        .err()
        .expect("bridge seed failure must fail startup");
    assert!(!error.is_empty());
    let lock = SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("scheduler owner lock must be released after failed startup");
    drop(lock);
}

#[test]
fn startup_fails_when_scheduler_lock_is_busy() {
    let temp = TempDir::new("lock");
    let bridge = MockBridge::start();
    let lock = SchedulerStore::new(temp.path().join("scheduler.json"))
        .acquire_owner_lock()
        .expect("pre-acquire owner lock");
    let env = server_env();
    let options = ServerOptions::new(
        Some(bridge.endpoint().to_owned()),
        0,
        Some(temp.path().to_path_buf()),
    );
    let error = Server::start(&options, &env)
        .err()
        .expect("busy owner lock must fail startup");
    assert!(error.contains("scheduler owner lock failed"), "{error}");
    drop(lock);
}

#[test]
fn startup_fails_when_scheduler_recovery_fails() {
    let temp = TempDir::new("recover");
    let bridge = MockBridge::start();
    std::fs::write(temp.path().join("scheduler.json"), b"{not-json")
        .expect("write invalid scheduler store");
    let env = server_env();
    let options = ServerOptions::new(
        Some(bridge.endpoint().to_owned()),
        0,
        Some(temp.path().to_path_buf()),
    );
    let error = Server::start(&options, &env)
        .err()
        .expect("scheduler recovery failure must fail startup");
    assert!(error.contains("scheduler recovery failed"), "{error}");
}
