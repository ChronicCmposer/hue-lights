use super::*;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use libhue::state::DimmingState;
use libhue::{
    ErrorCategory, GroupCreate, GroupMetadataInput, GroupUpdate, HttpTimeouts, RetryPolicy,
    RoomArchetype,
};
use rustls::ServerConfig;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, PrivatePkcs8KeyDer};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Barrier;
use tokio_rustls::TlsAcceptor;

const SERVER_CERT_DER: &[u8] = include_bytes!("fixtures/tls/localhost-cert.der");
const SERVER_KEY_PKCS8_DER: &[u8] = include_bytes!("fixtures/tls/localhost-key.pkcs8.der");
const APP_KEY: &str = "abcdefghijklmnopqrstuvwxyz0123456789ABCDEF";

const BRIDGE_BODY: &str = "{\"errors\":[],\"data\":[{\"id\":\"bridge-1\",\"type\":\"bridge\",\"id_v1\":\"/bridge/1\",\"owner\":{\"rid\":\"device-0\",\"rtype\":\"device\"},\"bridge_id\":\"001788fffe123456\",\"time_zone\":{\"time_zone\":\"UTC\"}}]}";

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
            Duration::from_millis(500),
            Duration::from_secs(2),
            Duration::from_secs(3),
        )
        .expect("timeouts"),
        RetryPolicy::new(1, Duration::ZERO, Duration::ZERO).expect("retry"),
    )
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

struct ServerState {
    requests: Mutex<Vec<RecordedRequest>>,
    active: AtomicUsize,
    max_active: AtomicUsize,
    barrier: Option<Arc<Barrier>>,
}

impl ServerState {
    fn requests(&self) -> Vec<RecordedRequest> {
        self.requests.lock().expect("requests lock").clone()
    }

    fn enter(&self) {
        let active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
        self.max_active.fetch_max(active, Ordering::SeqCst);
    }

    fn leave(&self) {
        self.active.fetch_sub(1, Ordering::SeqCst);
    }
}

struct TestServer {
    endpoint: BridgeEndpoint,
    state: Arc<ServerState>,
    stop: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl TestServer {
    fn start(overlap: usize) -> Self {
        let state = Arc::new(ServerState {
            requests: Mutex::new(Vec::new()),
            active: AtomicUsize::new(0),
            max_active: AtomicUsize::new(0),
            barrier: (overlap > 0).then(|| Arc::new(Barrier::new(overlap))),
        });
        let state_for_thread = state.clone();
        let (address_sender, address_receiver) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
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
            stop,
            join: Some(join),
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        404 => "Not Found",
        _ => "Status",
    }
}

async fn serve_connection(
    socket: TcpStream,
    acceptor: TlsAcceptor,
    state: Arc<ServerState>,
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
            body,
        });
    state.enter();
    if let Some(barrier) = &state.barrier {
        barrier.wait().await;
    }
    let (status, body) = match (method.as_str(), target.as_str()) {
        ("GET", "/clip/v2/resource/bridge") => (200, BRIDGE_BODY.to_owned()),
        ("PUT", path) if path.starts_with("/clip/v2/resource/light/") => {
            let id = path.rsplit('/').next().unwrap_or_default();
            (
                200,
                format!(
                    "{{\"errors\":[],\"data\":[{{\"rid\":\"{id}\",\"rtype\":\"light\"}}]}}"
                ),
            )
        }
        ("POST", "/clip/v2/resource/room") => (
            200,
            "{\"errors\":[],\"data\":[{\"rid\":\"room-new\",\"rtype\":\"room\"}]}"
                .to_owned(),
        ),
        ("POST", "/clip/v2/resource/zone") => (
            200,
            "{\"errors\":[],\"data\":[{\"rid\":\"zone-new\",\"rtype\":\"zone\"}]}"
                .to_owned(),
        ),
        ("PUT", path)
            if path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            let mut segments = path.rsplit('/');
            let id = segments.next().unwrap_or_default();
            let kind = segments.next().unwrap_or_default();
            (
                200,
                format!(
                    "{{\"errors\":[],\"data\":[{{\"rid\":\"{id}\",\"rtype\":\"{kind}\"}}]}}"
                ),
            )
        }
        ("DELETE", path)
            if path.starts_with("/clip/v2/resource/room/")
                || path.starts_with("/clip/v2/resource/zone/") =>
        {
            let mut segments = path.rsplit('/');
            let id = segments.next().unwrap_or_default();
            let kind = segments.next().unwrap_or_default();
            (
                200,
                format!(
                    "{{\"errors\":[],\"data\":[{{\"rid\":\"{id}\",\"rtype\":\"{kind}\"}}]}}"
                ),
            )
        }
        _ => (404, "{\"errors\":[],\"data\":[]}".to_owned()),
    };
    state.leave();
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

fn service_for(server: &TestServer, workers: usize) -> HueService {
    HueService::with_workers(
        server.endpoint.clone(),
        trust_config(),
        client_options(),
        workers,
    )
    .expect("service")
}

fn offline_endpoint() -> BridgeEndpoint {
    BridgeEndpoint::parse("127.0.0.1:1").expect("endpoint")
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

#[test]
fn two_blocked_requests_overlap_across_workers() {
    let server = TestServer::start(2);
    let service = service_for(&server, 2);
    let (first, second) = std::thread::scope(|scope| {
        let first = scope.spawn(|| service.bridge_info());
        let second = scope.spawn(|| service.bridge_info());
        (first.join().expect("first thread"), second.join().expect("second thread"))
    });
    first.expect("first bridge info");
    second.expect("second bridge info");
    let requests = server.state.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method, "GET");
        assert_eq!(request.target, "/clip/v2/resource/bridge");
    }
    assert!(server.state.max_active.load(Ordering::SeqCst) >= 2);
    service.shutdown().expect("shutdown");
}

#[test]
fn sequential_calls_stay_ordered() {
    let server = TestServer::start(0);
    let service = service_for(&server, 4);
    let id = ResourceId::parse("light-1").expect("resource id");
    let first = LightState::new().with_dimming(DimmingState::new(10.0).expect("first dimming"));
    let second = LightState::new().with_dimming(DimmingState::new(20.0).expect("second dimming"));
    service.set_light(id.clone(), first).expect("first set");
    service.set_light(id, second).expect("second set");
    let requests = server.state.requests();
    assert_eq!(requests.len(), 2);
    for request in &requests {
        assert_eq!(request.method, "PUT");
        assert_eq!(request.target, "/clip/v2/resource/light/light-1");
    }
    assert!(requests[0].body.contains("\"brightness\":10.0"));
    assert!(requests[1].body.contains("\"brightness\":20.0"));
    assert_eq!(server.state.max_active.load(Ordering::SeqCst), 1);
    service.shutdown().expect("shutdown");
}

#[test]
fn queue_bound_applies_backpressure_without_extra_workers() {
    let service =
        HueService::with_limits(offline_endpoint(), trust_config(), client_options(), 1, 1)
            .expect("service");
    let (started_sender, started_receiver) = mpsc::channel();
    let (release_sender, release_receiver) = mpsc::channel::<()>();
    service
        .enqueue(Box::new(move |_client, _runtime| {
            let _ = started_sender.send(());
            let _ = release_receiver.recv();
        }))
        .expect("enqueue first");
    started_receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("first started");
    let (second_done_sender, second_done_receiver) = mpsc::channel();
    service
        .enqueue(Box::new(move |_client, _runtime| {
            let _ = second_done_sender.send(());
        }))
        .expect("enqueue second");
    let (third_done_sender, third_done_receiver) = mpsc::channel();
    let (entered_sender, entered_receiver) = mpsc::channel();
    let third_returned = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let service_ref = &service;
        let third_returned_ref = &third_returned;
        let handle = scope.spawn(move || {
            let _ = entered_sender.send(());
            service_ref
                .enqueue(Box::new(move |_client, _runtime| {
                    let _ = third_done_sender.send(());
                }))
                .expect("enqueue third");
            third_returned_ref.store(true, Ordering::SeqCst);
        });
        entered_receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("third entered");
        std::thread::sleep(Duration::from_millis(100));
        assert!(!third_returned.load(Ordering::SeqCst));
        assert_eq!(
            service
                .workers
                .lock()
                .expect("workers lock")
                .as_ref()
                .expect("workers")
                .len(),
            1
        );
        release_sender.send(()).expect("release first");
        handle.join().expect("third thread");
    });
    second_done_receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("second done");
    third_done_receiver
        .recv_timeout(Duration::from_secs(2))
        .expect("third done");
    assert!(third_returned.load(Ordering::SeqCst));
    service.shutdown().expect("shutdown");
}

#[test]
fn job_panics_are_isolated() {
    let service = HueService::with_workers(offline_endpoint(), trust_config(), client_options(), 1)
        .expect("service");
    let error = service
        .call(|_client, _runtime| -> Result<(), HueError> {
            panic!("job panic");
        })
        .expect_err("panic should fail the call");
    assert_eq!(error.category(), ErrorCategory::Protocol);
    let value = service
        .call(|_client, _runtime| Ok::<u32, HueError>(7))
        .expect("worker survives");
    assert_eq!(value, 7);
    service.shutdown().expect("shutdown");
}

#[test]
fn shutdown_stops_accepting_work_and_joins_every_worker() {
    let service = HueService::with_workers(offline_endpoint(), trust_config(), client_options(), 3)
        .expect("service");
    let mut started_receivers = Vec::new();
    let mut release_senders = Vec::new();
    for _ in 0..3 {
        let (started_sender, started_receiver) = mpsc::channel();
        let (release_sender, release_receiver) = mpsc::channel::<()>();
        service
            .enqueue(Box::new(move |_client, _runtime| {
                let _ = started_sender.send(());
                let _ = release_receiver.recv();
            }))
            .expect("enqueue worker job");
        started_receivers.push(started_receiver);
        release_senders.push(release_sender);
    }
    for receiver in &started_receivers {
        receiver
            .recv_timeout(Duration::from_secs(2))
            .expect("worker started");
    }
    let shutdown_returned = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let service_ref = &service;
        let returned_ref = &shutdown_returned;
        let handle = scope.spawn(move || {
            let result = service_ref.shutdown();
            returned_ref.store(true, Ordering::SeqCst);
            result
        });
        wait_until("shutdown to take worker handles", Duration::from_secs(2), || {
            service
                .workers
                .lock()
                .expect("workers lock")
                .is_none()
        });
        assert!(!shutdown_returned.load(Ordering::SeqCst));
        for sender in release_senders {
            let _ = sender.send(());
        }
        handle.join().expect("shutdown thread").expect("shutdown result");
    });
    assert!(shutdown_returned.load(Ordering::SeqCst));
    service.shutdown().expect("second shutdown");
    let error = service
        .call(|_client, _runtime| Ok::<(), HueError>(()))
        .expect_err("closed service rejects work");
    assert_eq!(error.category(), ErrorCategory::Protocol);
}


#[test]
fn group_lifecycle_commands_route_through_workers() {
    let server = TestServer::start(0);
    let service = service_for(&server, 2);
    let metadata = GroupMetadataInput::new("Den").with_archetype(RoomArchetype::Office);
    let create = GroupCreate::new(metadata.clone(), Vec::new());
    let room_id = service
        .create_room(create.clone())
        .expect("create room");
    assert_eq!(room_id, ResourceId::parse("room-new").expect("resource id"));
    let update = GroupUpdate::new().with_metadata(metadata);
    service
        .update_room(room_id.clone(), update.clone())
        .expect("update room");
    service
        .delete_room(room_id)
        .expect("delete room");
    let zone_id = service.create_zone(create).expect("create zone");
    assert_eq!(zone_id, ResourceId::parse("zone-new").expect("resource id"));
    service
        .update_zone(zone_id.clone(), update)
        .expect("update zone");
    service.delete_zone(zone_id).expect("delete zone");
    let requests = server.state.requests();
    assert_eq!(requests.len(), 6);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].target, "/clip/v2/resource/room");
    assert!(requests[0].body.contains("\"name\":\"Den\""));
    assert!(requests[0].body.contains("\"archetype\":\"office\""));
    assert!(requests[0].body.contains("\"children\":[]"));
    assert_eq!(requests[1].method, "PUT");
    assert_eq!(requests[1].target, "/clip/v2/resource/room/room-new");
    assert!(requests[1].body.contains("\"metadata\""));
    assert!(requests[1].body.contains("\"name\":\"Den\""));
    assert!(!requests[1].body.contains("children"));
    assert_eq!(requests[2].method, "DELETE");
    assert_eq!(requests[2].target, "/clip/v2/resource/room/room-new");
    assert_eq!(requests[3].method, "POST");
    assert_eq!(requests[3].target, "/clip/v2/resource/zone");
    assert_eq!(requests[4].method, "PUT");
    assert_eq!(requests[4].target, "/clip/v2/resource/zone/zone-new");
    assert_eq!(requests[5].method, "DELETE");
    assert_eq!(requests[5].target, "/clip/v2/resource/zone/zone-new");
    service.shutdown().expect("shutdown");
}

#[test]
fn construction_rejects_invalid_worker_and_capacity_bounds() {
    let error = HueService::with_workers(offline_endpoint(), trust_config(), client_options(), 0)
        .err()
        .expect("zero workers rejected");
    assert_eq!(error.category(), ErrorCategory::Config);
    let error = HueService::with_workers(
        offline_endpoint(),
        trust_config(),
        client_options(),
        MAX_WORKERS + 1,
    )
    .err()
    .expect("too many workers rejected");
    assert_eq!(error.category(), ErrorCategory::Config);
    let error = HueService::with_limits(offline_endpoint(), trust_config(), client_options(), 1, 0)
        .err()
        .expect("zero capacity rejected");
    assert_eq!(error.category(), ErrorCategory::Config);
}
