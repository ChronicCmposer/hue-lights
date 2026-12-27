use std::sync::{Arc, Mutex};
use std::time::Duration;

use libhue::{
    BridgeEndpoint, BridgeTrustConfig, ErrorCategory, EventOperation, HueClient, HueClientOptions,
    HttpTimeouts, LightResource, OnState, RetryPolicy, MAX_SSE_DATA_BYTES, MAX_SSE_LINE_BYTES,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::task::JoinHandle;
use tokio_rustls::TlsAcceptor;

const BRIDGE_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const BRIDGE_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const OTHER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/ca-cert.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";

fn cert_fingerprint(der: &[u8]) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, der);
    digest
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn fast_options() -> HueClientOptions {
    HueClientOptions::new(
        HttpTimeouts::new(
            Duration::from_millis(300),
            Duration::from_millis(300),
            Duration::from_millis(800),
        )
        .expect("timeouts"),
        RetryPolicy::new(1, Duration::ZERO, Duration::ZERO).expect("retry policy"),
    )
}

fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("runtime")
}

fn client_for(server: &MockBridge) -> HueClient {
    let trust = BridgeTrustConfig::from_strings(&cert_fingerprint(BRIDGE_CERT_DER), APP_KEY)
        .expect("trust config");
    HueClient::with_options(server.endpoint.clone(), trust, fast_options()).expect("client")
}

fn bytes(value: &str) -> Vec<u8> {
    value.as_bytes().to_vec()
}

#[derive(Clone, Debug)]
struct Chunk {
    bytes: Vec<u8>,
    delay: Duration,
}

impl Chunk {
    fn new(bytes: Vec<u8>) -> Self {
        Self {
            bytes,
            delay: Duration::ZERO,
        }
    }

    fn delayed(bytes: Vec<u8>, delay: Duration) -> Self {
        Self { bytes, delay }
    }
}

#[derive(Clone, Debug)]
enum Script {
    Stream {
        chunks: Vec<Chunk>,
        hold_open: bool,
    },
    Http {
        status: u16,
        content_type: String,
        body: Vec<u8>,
    },
}

fn stream_script(chunks: Vec<Chunk>) -> Script {
    Script::Stream {
        chunks,
        hold_open: false,
    }
}

fn held_stream_script(chunks: Vec<Chunk>) -> Script {
    Script::Stream {
        chunks,
        hold_open: true,
    }
}

fn http_script(status: u16, content_type: &str, body: Vec<u8>) -> Script {
    Script::Http {
        status,
        content_type: content_type.to_owned(),
        body,
    }
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    method: String,
    target: String,
    headers: Vec<(String, String)>,
}

impl RecordedRequest {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(header_name, _)| header_name.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[allow(deprecated)]
fn server_acceptor() -> TlsAcceptor {
    let provider = Arc::new(rustls::crypto::ring::default_provider());
    let certificate = CertificateDer::from(BRIDGE_CERT_DER.to_vec());
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(BRIDGE_KEY_PKCS8_DER.to_vec()));
    let mut server_config = ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .expect("protocol versions")
        .with_no_client_auth()
        .with_single_cert(vec![certificate], key)
        .expect("server certificate");
    server_config.alpn_protocols = vec![b"http/1.1".to_vec()];
    TlsAcceptor::from(Arc::new(server_config))
}

struct MockBridge {
    endpoint: BridgeEndpoint,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
    handle: Option<JoinHandle<()>>,
}

impl MockBridge {
    async fn start(scripts: Vec<Script>) -> Self {
        let scripts = Arc::new(scripts);
        let acceptor = server_acceptor();
        let listener = TcpListener::bind("127.0.0.1:0").await.expect("bind");
        let port = listener.local_addr().expect("local address").port();
        let endpoint = BridgeEndpoint::parse(&format!("127.0.0.1:{port}")).expect("endpoint");
        let requests = Arc::new(Mutex::new(Vec::new()));
        let requests_for_server = requests.clone();
        let handle = tokio::spawn(async move {
            let mut index = 0_usize;
            loop {
                let (socket, _) = match listener.accept().await {
                    Ok(pair) => pair,
                    Err(_) => break,
                };
                let script = if scripts.is_empty() {
                    stream_script(Vec::new())
                } else {
                    scripts[index.min(scripts.len() - 1)].clone()
                };
                index = index.saturating_add(1);
                let _ = serve_connection(
                    socket,
                    acceptor.clone(),
                    script,
                    requests_for_server.clone(),
                )
                .await;
            }
        });
        Self {
            endpoint,
            requests,
            handle: Some(handle),
        }
    }

    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    async fn stop(mut self) {
        if let Some(handle) = self.handle.take() {
            handle.abort();
            let _ = handle.await;
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        401 => "Unauthorized",
        _ => "Status",
    }
}

async fn serve_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    script: Script,
    requests: Arc<Mutex<Vec<RecordedRequest>>>,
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
    let mut request_parts = request_line.split_whitespace();
    let method = request_parts.next().unwrap_or_default().to_owned();
    let target = request_parts.next().unwrap_or_default().to_owned();
    let mut headers = Vec::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.push((
                name.trim().to_ascii_lowercase(),
                value.trim().to_owned(),
            ));
        }
    }
    requests.lock().expect("requests lock").push(RecordedRequest {
        method,
        target,
        headers,
    });
    match script {
        Script::Stream { chunks, hold_open } => {
            let header = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
            tls.write_all(header.as_bytes()).await?;
            tls.flush().await?;
            for chunk in chunks {
                if !chunk.delay.is_zero() {
                    tokio::time::sleep(chunk.delay).await;
                }
                tls.write_all(&chunk.bytes).await?;
                tls.flush().await?;
            }
            if hold_open {
                tokio::time::sleep(Duration::from_secs(30)).await;
            }
        }
        Script::Http {
            status,
            content_type,
            body,
        } => {
            let header = format!(
                "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                status,
                reason(status),
                content_type,
                body.len()
            );
            tls.write_all(header.as_bytes()).await?;
            tls.write_all(&body).await?;
            tls.flush().await?;
        }
    }
    let _ = tls.shutdown().await;
    Ok(())
}

fn frame(id: Option<&str>, event: Option<&str>, payload: &str) -> String {
    let mut text = String::new();
    if let Some(id) = id {
        text.push_str(&format!("id: {id}\n"));
    }
    if let Some(event) = event {
        text.push_str(&format!("event: {event}\n"));
    }
    text.push_str(&format!("data: {payload}\n\n"));
    text
}

fn light_json(id: &str, name: &str, on: bool) -> Value {
    json!({
        "id": id,
        "type": "light",
        "id_v1": "/lights/1",
        "owner": {"rid": "device-1", "rtype": "device"},
        "metadata": {"name": name, "archetype": "classic_bulb"},
        "on": {"on": on},
        "dimming": {"brightness": 80.0, "min_dim_level": 0.0},
        "color_temperature": {"mirek": 300, "mirek_valid": true},
        "color": {"xy": {"x": 0.3, "y": 0.4}},
        "mode": "normal"
    })
}

#[test]
fn event_stream_decodes_repeated_batches_with_fields_and_keepalives() {
    runtime().block_on(async {
        let add_payload = serde_json::to_string(&json!([{
            "id": "evt-1",
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "add",
            "data": [light_json("light-1", "Desk lamp", true)]
        }]))
        .expect("payload");
        let update_payload = serde_json::to_string(&json!([{
            "id": "evt-2",
            "creationtime": "2026-12-27T00:00:01Z",
            "type": "update",
            "data": [{
                "id": "grouped-1",
                "type": "grouped_light",
                "on": {"on": false},
                "dimming": {"brightness": 40.0}
            }]
        }]))
        .expect("payload");
        let single_payload = serde_json::to_string(&json!({
            "id": "evt-3",
            "creationtime": "2026-12-27T00:00:02Z",
            "type": "delete",
            "data": [{"id": "light-2", "type": "light"}]
        }))
        .expect("payload");
        let chunks = vec![
            Chunk::new(bytes(": keepalive\n\n")),
            Chunk::new(bytes(&frame(Some("101"), Some("clip"), &add_payload))),
            Chunk::new(bytes(": keepalive\n\n")),
            Chunk::new(bytes(&frame(Some("102"), None, &update_payload))),
            Chunk::new(bytes(&frame(Some("103"), None, &single_payload))),
        ];
        let server = MockBridge::start(vec![stream_script(chunks)]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");

        let first = stream
            .next_batch()
            .await
            .expect("first batch")
            .expect("first batch present");
        assert_eq!(first.stream_id(), Some("101"));
        assert_eq!(first.event_name(), Some("clip"));
        assert_eq!(first.messages().len(), 1);
        let first_message = &first.messages()[0];
        assert_eq!(first_message.id(), "evt-1");
        assert_eq!(first_message.creationtime(), "2026-12-27T00:00:00Z");
        assert_eq!(first_message.operation(), EventOperation::Add);
        assert_eq!(first_message.resources().len(), 1);
        assert_eq!(first_message.resources()[0].id().as_str(), "light-1");
        assert_eq!(first_message.resources()[0].resource_type(), "light");

        let second = stream
            .next_batch()
            .await
            .expect("second batch")
            .expect("second batch present");
        assert_eq!(second.stream_id(), Some("102"));
        assert_eq!(second.event_name(), None);
        assert_eq!(second.messages()[0].id(), "evt-2");
        assert_eq!(second.messages()[0].operation(), EventOperation::Update);
        assert_eq!(
            second.messages()[0].resources()[0].id().as_str(),
            "grouped-1"
        );
        assert_eq!(
            second.messages()[0].resources()[0].resource_type(),
            "grouped_light"
        );

        let third = stream
            .next_batch()
            .await
            .expect("third batch")
            .expect("third batch present");
        assert_eq!(third.stream_id(), Some("103"));
        assert_eq!(third.messages()[0].id(), "evt-3");
        assert_eq!(third.messages()[0].operation(), EventOperation::Delete);
        assert_eq!(
            third.messages()[0].resources()[0].id().as_str(),
            "light-2"
        );
        assert!(
            stream
                .next_batch()
                .await
                .expect("clean end")
                .is_none()
        );

        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].method, "GET");
        assert_eq!(requests[0].target, "/eventstream/clip/v2");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        assert_eq!(requests[0].header("accept"), Some("text/event-stream"));
        assert!(!format!("{stream:?}").contains(APP_KEY));
        server.stop().await;
    });
}

#[test]
fn event_stream_handles_split_chunks_crlf_and_multibyte_utf8() {
    runtime().block_on(async {
        let payload = serde_json::to_string(&json!([{
            "id": "evt-1",
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "update",
            "data": [{
                "id": "light-1",
                "type": "light",
                "metadata": {"name": "Büro"},
                "on": {"on": true}
            }]
        }]))
        .expect("payload");
        let text = format!("id: 7\r\ndata: {payload}\r\n\r\n");
        let mut raw = vec![0xef, 0xbb, 0xbf];
        raw.extend_from_slice(text.as_bytes());
        let chunks: Vec<Chunk> = raw
            .chunks(5)
            .map(|slice| {
                Chunk::delayed(slice.to_vec(), Duration::from_millis(1))
            })
            .collect();
        let server = MockBridge::start(vec![stream_script(chunks)]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let batch = stream
            .next_batch()
            .await
            .expect("batch")
            .expect("batch present");
        assert_eq!(batch.stream_id(), Some("7"));
        assert_eq!(batch.messages().len(), 1);
        let resource = &batch.messages()[0].resources()[0];
        assert_eq!(
            resource
                .metadata()
                .expect("metadata decode")
                .expect("metadata present")
                .name(),
            "Büro"
        );
        assert!(resource.on().expect("on decode").expect("on present").on());
        assert!(stream.next_batch().await.expect("end").is_none());
        server.stop().await;
    });
}

#[test]
fn event_stream_decodes_batched_messages_and_resource_updates() {
    runtime().block_on(async {
        let add_light = light_json("light-1", "Desk lamp", true);
        let payload = json!([
            {
                "id": "evt-add",
                "creationtime": "2026-12-27T00:00:00Z",
                "type": "add",
                "data": [
                    add_light,
                    {"id": "room-1", "type": "room"}
                ]
            },
            {
                "id": "evt-update",
                "creationtime": "2026-12-27T00:00:01Z",
                "type": "update",
                "data": [
                    {
                        "id": "light-1",
                        "type": "light",
                        "owner": {"rid": "device-1", "rtype": "device"},
                        "metadata": {"name": "Renamed"},
                        "on": {"on": false},
                        "dimming": {"brightness": 55.0},
                        "color_temperature": {"mirek": 250},
                        "color": {"xy": {"x": 0.5, "y": 0.5}}
                    },
                    {
                        "id": "grouped-1",
                        "type": "grouped_light",
                        "on": {"on": true}
                    }
                ]
            },
            {
                "id": "evt-delete",
                "creationtime": "2026-12-27T00:00:02Z",
                "type": "delete",
                "data": [{"id": "scene-1", "type": "scene"}]
            },
            {
                "id": "evt-bad-update",
                "creationtime": "2026-12-27T00:00:03Z",
                "type": "update",
                "data": [{"id": "light-2", "type": "light", "on": {"on": "bad"}}]
            }
        ]);
        let pretty = serde_json::to_string_pretty(&payload).expect("pretty payload");
        let mut text = String::new();
        for line in pretty.lines() {
            text.push_str("data: ");
            text.push_str(line);
            text.push('\n');
        }
        text.push('\n');
        let server = MockBridge::start(vec![stream_script(vec![Chunk::new(bytes(&text))])]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let batch = stream
            .next_batch()
            .await
            .expect("batch")
            .expect("batch present");
        assert_eq!(batch.messages().len(), 4);

        let add = &batch.messages()[0];
        assert_eq!(add.operation(), EventOperation::Add);
        assert_eq!(add.resources().len(), 2);
        let light: LightResource = add.resources()[0].decode().expect("light decode");
        assert_eq!(light.id().as_str(), "light-1");
        assert_eq!(light.metadata().name(), "Desk lamp");
        assert!(light.on().on());
        assert_eq!(
            add.resources()[0].to_json().get("id"),
            Some(&Value::String("light-1".to_owned()))
        );
        assert!(add.resources()[0].field("id").is_none());
        assert_eq!(add.resources()[1].resource_type(), "room");
        assert!(add.resources()[1].fields().is_empty());

        let update = &batch.messages()[1];
        assert_eq!(update.operation(), EventOperation::Update);
        assert_eq!(update.resources().len(), 2);
        let updated_light = &update.resources()[0];
        let on: OnState = updated_light
            .decode_field("on")
            .expect("on field")
            .expect("on present");
        assert!(!on.on());
        assert!(!updated_light.on().expect("typed on").expect("present").on());
        assert_eq!(
            updated_light
                .dimming()
                .expect("dimming")
                .expect("present")
                .brightness(),
            55.0
        );
        assert_eq!(
            updated_light
                .color_temperature()
                .expect("color temperature")
                .expect("present")
                .mirek(),
            Some(250)
        );
        assert_eq!(
            updated_light
                .color()
                .expect("color")
                .expect("present")
                .xy()
                .x(),
            0.5
        );
        assert_eq!(
            updated_light
                .owner()
                .expect("owner")
                .expect("present")
                .rid()
                .as_str(),
            "device-1"
        );
        assert_eq!(
            updated_light
                .metadata()
                .expect("metadata")
                .expect("present")
                .name(),
            "Renamed"
        );
        let grouped = &update.resources()[1];
        assert!(grouped.on().expect("grouped on").expect("present").on());

        let delete = &batch.messages()[2];
        assert_eq!(delete.operation(), EventOperation::Delete);
        assert_eq!(delete.resources()[0].id().as_str(), "scene-1");
        assert_eq!(delete.resources()[0].resource_type(), "scene");
        assert!(delete.resources()[0].fields().is_empty());

        let bad = &batch.messages()[3];
        let error = bad.resources()[0]
            .on()
            .expect_err("malformed on field must fail");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(!error.to_string().contains(APP_KEY));
        assert!(stream.next_batch().await.expect("end").is_none());
        server.stop().await;
    });
}

#[test]
fn event_stream_reports_malformed_frames_and_continues() {
    runtime().block_on(async {
        let bad_variant = format!(
            "[{{\"id\":\"e\",\"creationtime\":\"t\",\"type\":\"{APP_KEY}\",\"data\":[]}}]"
        );
        let chunks = vec![
            Chunk::new(bytes("data: not json\n\n")),
            Chunk::new(bytes("data: 42\n\n")),
            Chunk::new(bytes(&format!("data: {bad_variant}\n\n"))),
            Chunk::new(bytes(
                "data: [{\"id\":\"e\",\"creationtime\":\"t\",\"type\":\"update\",\"data\":[{\"id\":\"bad id!\",\"type\":\"light\"}]}]\n\n",
            )),
            Chunk::new(bytes(
                "data: [{\"id\":\"e\",\"creationtime\":\"t\",\"type\":\"update\",\"data\":[{\"id\":\"light-1\",\"type\":\"\"}]}]\n\n",
            )),
            Chunk::new(bytes(
                "data: [{\"id\":\"\",\"creationtime\":\"t\",\"type\":\"update\",\"data\":[]}]\n\n",
            )),
            Chunk::new(bytes(
                "data: [{\"id\":\"e\",\"creationtime\":\"t\",\"type\":\"delete\",\"data\":[{\"id\":\"light-1\",\"type\":\"light\"}]}]\n\n",
            )),
        ];
        let server = MockBridge::start(vec![stream_script(chunks)]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        for _ in 0..6 {
            let error = stream
                .next_batch()
                .await
                .expect_err("malformed frame must error");
            assert_eq!(error.category(), ErrorCategory::Protocol);
            let rendered = format!("{error} {error:?}");
            assert!(!rendered.contains(APP_KEY));
        }
        let batch = stream
            .next_batch()
            .await
            .expect("valid frame after malformed frames")
            .expect("batch present");
        assert_eq!(batch.messages().len(), 1);
        assert_eq!(batch.messages()[0].operation(), EventOperation::Delete);
        assert!(stream.next_batch().await.expect("end").is_none());
        server.stop().await;
    });
}

#[test]
fn event_stream_reports_redacted_unknown_event_type() {
    runtime().block_on(async {
        let bad_variant = format!(
            "[{{\"id\":\"e\",\"creationtime\":\"t\",\"type\":\"{APP_KEY}\",\"data\":[]}}]"
        );
        let chunks = vec![Chunk::new(bytes(&format!("data: {bad_variant}\n\n")))];
        let server = MockBridge::start(vec![stream_script(chunks)]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let error = stream
            .next_batch()
            .await
            .expect_err("unknown event type must error");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(!error.context().contains(APP_KEY));
        assert!(error.context().contains("[REDACTED]"));
        server.stop().await;
    });
}

#[test]
fn event_stream_enforces_sse_buffer_bounds() {
    runtime().block_on(async {
        let mut oversized_line = vec![b'a'; MAX_SSE_LINE_BYTES + 1];
        oversized_line.push(b'\n');
        let server = MockBridge::start(vec![stream_script(vec![Chunk::new(oversized_line)])]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let error = stream
            .next_batch()
            .await
            .expect_err("oversized line must error");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("SSE line exceeds"));
        assert!(stream.next_batch().await.expect("terminated").is_none());
        server.stop().await;

        let line_bytes = MAX_SSE_LINE_BYTES - 16;
        let mut oversized_data = Vec::new();
        let mut produced = 0_usize;
        while produced <= MAX_SSE_DATA_BYTES {
            oversized_data.extend_from_slice(b"data: ");
            oversized_data.extend(std::iter::repeat_n(b'x', line_bytes));
            oversized_data.push(b'\n');
            produced += line_bytes;
        }
        oversized_data.push(b'\n');
        let server = MockBridge::start(vec![stream_script(vec![Chunk::new(oversized_data)])]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let error = stream
            .next_batch()
            .await
            .expect_err("oversized data must error");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("SSE event data exceeds"));
        assert!(stream.next_batch().await.expect("terminated").is_none());
        server.stop().await;

        let server =
            MockBridge::start(vec![stream_script(vec![Chunk::new(vec![
                b'd', b'a', b't', b'a', b':', b' ', b'[', 0xff, b']', b'\n', b'\n',
            ])])])
            .await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let error = stream
            .next_batch()
            .await
            .expect_err("invalid UTF-8 must error");
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("UTF-8"));
        assert!(stream.next_batch().await.expect("terminated").is_none());
        server.stop().await;
    });
}

#[test]
fn event_stream_eof_terminates_cleanly_and_caller_can_reconnect() {
    runtime().block_on(async {
        let first_payload = serde_json::to_string(&json!([{
            "id": "evt-1",
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "update",
            "data": [{"id": "light-1", "type": "light", "on": {"on": true}}]
        }]))
        .expect("payload");
        let second_payload = serde_json::to_string(&json!([{
            "id": "evt-2",
            "creationtime": "2026-12-27T00:00:01Z",
            "type": "update",
            "data": [{"id": "light-1", "type": "light", "on": {"on": false}}]
        }]))
        .expect("payload");
        let scripts = vec![
            stream_script(vec![
                Chunk::new(bytes(&frame(None, None, &first_payload))),
                Chunk::new(bytes("data: [{\"id\":\"partial\"")),
            ]),
            stream_script(vec![Chunk::new(bytes(&frame(
                None,
                None,
                &second_payload,
            )))]),
        ];
        let server = MockBridge::start(scripts).await;
        let client = client_for(&server);

        let mut first_stream = client.event_stream().await.expect("first stream");
        let first = first_stream
            .next_batch()
            .await
            .expect("first batch")
            .expect("first batch present");
        assert_eq!(first.messages()[0].id(), "evt-1");
        assert!(first_stream.next_batch().await.expect("first EOF").is_none());
        assert!(first_stream.next_batch().await.expect("still EOF").is_none());
        drop(first_stream);

        let mut second_stream = client.event_stream().await.expect("second stream");
        let second = second_stream
            .next_batch()
            .await
            .expect("second batch")
            .expect("second batch present");
        assert_eq!(second.messages()[0].id(), "evt-2");
        assert!(second_stream.next_batch().await.expect("second EOF").is_none());

        let requests = server.requests();
        assert_eq!(requests.len(), 2);
        for request in &requests {
            assert_eq!(request.method, "GET");
            assert_eq!(request.target, "/eventstream/clip/v2");
            assert_eq!(request.header("hue-application-key"), Some(APP_KEY));
        }
        server.stop().await;
    });
}

#[test]
fn event_stream_read_can_be_cancelled_and_dropped_cleanly() {
    runtime().block_on(async {
        let payload = serde_json::to_string(&json!([{
            "id": "evt-1",
            "creationtime": "2026-12-27T00:00:00Z",
            "type": "update",
            "data": [{"id": "light-1", "type": "light", "on": {"on": true}}]
        }]))
        .expect("payload");
        let chunks = vec![Chunk::new(bytes(&frame(None, None, &payload)))];
        let server = MockBridge::start(vec![held_stream_script(chunks)]).await;
        let client = client_for(&server);
        let mut stream = client.event_stream().await.expect("event stream");
        let batch = stream
            .next_batch()
            .await
            .expect("batch")
            .expect("batch present");
        assert_eq!(batch.messages()[0].id(), "evt-1");
        let cancelled = tokio::time::timeout(
            Duration::from_millis(50),
            stream.next_batch(),
        )
        .await;
        assert!(cancelled.is_err());
        drop(stream);
        server.stop().await;
    });
}

#[test]
fn event_stream_open_errors_map_status_content_type_and_tls() {
    runtime().block_on(async {
        let body = bytes(&format!("{{\"error\":\"{APP_KEY}\"}}"));
        let server = MockBridge::start(vec![http_script(401, "application/json", body)]).await;
        let client = client_for(&server);
        let error = match client.event_stream().await {
            Ok(_) => panic!("401 must fail"),
            Err(error) => error,
        };
        assert_eq!(error.category(), ErrorCategory::Http);
        assert_eq!(error.status_code(), Some(401));
        assert!(!format!("{error} {error:?}").contains(APP_KEY));
        let requests = server.requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, "/eventstream/clip/v2");
        assert_eq!(requests[0].header("hue-application-key"), Some(APP_KEY));
        server.stop().await;

        let server =
            MockBridge::start(vec![http_script(200, "application/json", bytes("{}"))]).await;
        let client = client_for(&server);
        let error = match client.event_stream().await {
            Ok(_) => panic!("wrong content type must fail"),
            Err(error) => error,
        };
        assert_eq!(error.category(), ErrorCategory::Protocol);
        assert!(error.context().contains("text/event-stream"));
        assert!(!error.to_string().contains(APP_KEY));
        server.stop().await;

        let server = MockBridge::start(vec![stream_script(Vec::new())]).await;
        let trust = BridgeTrustConfig::from_strings(&cert_fingerprint(OTHER_CERT_DER), APP_KEY)
            .expect("trust config");
        let client = HueClient::with_options(server.endpoint.clone(), trust, fast_options())
            .expect("client");
        let error = match client.event_stream().await {
            Ok(_) => panic!("untrusted certificate must fail"),
            Err(error) => error,
        };
        assert_eq!(error.category(), ErrorCategory::Tls);
        assert!(error.context().contains("fingerprint mismatch"));
        assert!(!error.to_string().contains(APP_KEY));
        assert!(server.requests().is_empty());
        server.stop().await;
    });
}
